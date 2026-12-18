//! Fournisseur compatible OpenAI (`/chat/completions` en flux) : Eden AI, Mistral, OpenRouter, LM Studio,
//! et Ollama par son point d'entrée `/v1`. La boucle d'outils tourne ici.

/// Plafond de réponse demandé au fournisseur : sans lui, certaines passerelles (OpenRouter…) réservent le maximum
/// du modèle (128 000 jetons) sur le solde et refusent la requête (HTTP 402).
const MAX_TOKENS: u32 = 4096;

use std::time::Duration;

use akastan_core::llm::{Message, ToolCall};
use akastan_core::secrets::Secret;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::tools::ToolBox;
use crate::{Error, Result, Session};

const MAX_TOOL_ROUNDS: usize = 6;

pub struct OpenAiSession {
    http: reqwest::Client,
    url: String,
    key: Option<Secret>,
    model: String,
    history: Vec<Message>,
    tools: ToolBox,
    usage: std::sync::Mutex<crate::Usage>,
    /// `reasoning_effort` envoyé tel quel ; vide : rien.
    reasoning: String,
}

impl OpenAiSession {
    pub fn new(base_url: &str, model: &str, key: Option<Secret>, system: String, tools: ToolBox) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| Error::Provider(e.to_string()))?;
        Ok(Self {
            http,
            url: format!("{}/chat/completions", base_url.trim_end_matches('/')),
            key,
            model: model.into(),
            history: vec![Message::system(system)],
            tools,
            usage: Default::default(),
            reasoning: String::new(),
        })
    }

    pub fn reasoning(mut self, effort: &str) -> Self {
        self.reasoning = effort.trim().to_string();
        self
    }

    fn body(&self) -> Value {
        let messages: Vec<Value> = self
            .history
            .iter()
            .map(|m| {
                let mut o = json!({"role": m.role, "content": m.content});
                if !m.tool_calls.is_empty() {
                    o["tool_calls"] = json!(m.tool_calls.iter().map(|t| json!({
                        "id": t.id, "type": "function", "function": {"name": t.name, "arguments": t.arguments}
                    })).collect::<Vec<_>>());
                    if m.content.is_empty() {
                        o["content"] = Value::Null;
                    }
                }
                if let Some(id) = &m.tool_call_id {
                    o["tool_call_id"] = json!(id);
                }
                o
            })
            .collect();
        let tools: Vec<Value> = self.tools.specs().into_iter().map(|t| json!({"type": "function", "function": t})).collect();
        let mut b = json!({"model": self.model, "messages": messages, "stream": true, "stream_options": {"include_usage": true}, "temperature": 0.7, "max_tokens": MAX_TOKENS});
        if !tools.is_empty() {
            b["tools"] = json!(tools);
        }
        // « { … } » : champs ajoutés tels quels au corps (réglages propres à une passerelle) ; sinon reasoning_effort
        if let Ok(Value::Object(extra)) = serde_json::from_str::<Value>(&self.reasoning) {
            for (k, v) in extra {
                b[k] = v;
            }
        } else if !self.reasoning.is_empty() {
            b["reasoning_effort"] = json!(self.reasoning);
        }
        b
    }

    /// Un tour du modèle : texte transmis au fil de l'eau, appels d'outils renvoyés à la fin.
    async fn round(&self, out: &UnboundedSender<String>, cancel: &CancellationToken) -> Result<(String, Vec<ToolCall>)> {
        let mut req = self.http.post(&self.url).json(&self.body());
        if let Some(k) = &self.key {
            req = req.bearer_auth(k.expose());
        }
        let resp = req.send().await.map_err(|e| Error::Provider(e.without_url().to_string()))?;
        if !resp.status().is_success() {
            let code = resp.status();
            let text: String = resp.text().await.unwrap_or_default().chars().take(300).collect();
            return Err(Error::Provider(format!("HTTP {code} : {text}")));
        }
        let mut stream = resp.bytes_stream();
        let mut lines = Lines::default();
        let mut text = String::new();
        let mut think = ThinkFilter::default();
        let mut calls: Vec<ToolCall> = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Ok((text, vec![])),
                c = stream.next() => c,
            };
            let Some(chunk) = chunk else { break };
            for line in lines.feed(&chunk.map_err(|e| Error::Provider(e.to_string()))?) {
                let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
                if data == "[DONE]" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
                if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                    // cache des consignes (Anthropic/Bedrock via passerelle) : noms selon la passerelle
                    let n = |p: &str| u.pointer(p).and_then(Value::as_u64).unwrap_or(0);
                    let read = n("/cache_read_input_tokens").max(n("/prompt_tokens_details/cached_tokens"));
                    let write = n("/cache_creation_input_tokens").max(n("/prompt_tokens_details/cache_write_tokens")).max(n("/prompt_tokens_details/cache_creation_tokens"));
                    tracing::info!(entree = n("/prompt_tokens"), cache_lu = read, cache_ecrit = write, reflexion = n("/completion_tokens_details/reasoning_tokens"), "usage du cerveau");
                    tracing::debug!(usage = %u, "usage brut");
                    self.usage.lock().unwrap().add(crate::Usage {
                        input_tokens: u["prompt_tokens"].as_u64().unwrap_or(0),
                        output_tokens: u["completion_tokens"].as_u64().unwrap_or(0),
                        cost_usd: u["cost"].as_f64().unwrap_or(0.0), // passerelles qui l'annoncent (OpenRouter)
                    });
                }
                let delta = &v["choices"][0]["delta"];
                if let Some(t) = delta["content"].as_str() {
                    let visible = think.push(t);
                    if !visible.is_empty() {
                        text.push_str(&visible);
                        let _ = out.send(visible);
                    }
                }
                if let Some(tcs) = delta["tool_calls"].as_array() {
                    for tc in tcs {
                        let i = tc["index"].as_u64().unwrap_or(calls.len() as u64) as usize;
                        while calls.len() <= i {
                            calls.push(ToolCall { id: String::new(), name: String::new(), arguments: String::new() });
                        }
                        let c = &mut calls[i];
                        if let Some(id) = tc["id"].as_str() {
                            c.id = id.into();
                        }
                        if let Some(n) = tc["function"]["name"].as_str() {
                            c.name.push_str(n);
                        }
                        if let Some(a) = tc["function"]["arguments"].as_str() {
                            c.arguments.push_str(a);
                        }
                    }
                }
            }
        }
        for (i, c) in calls.iter_mut().enumerate() {
            if c.id.is_empty() {
                c.id = format!("call_{i}");
            }
        }
        Ok((text, calls))
    }
}

#[async_trait]
impl Session for OpenAiSession {
    async fn say(&mut self, user: &str, out: UnboundedSender<String>, cancel: CancellationToken) -> Result<()> {
        self.history.push(Message::user(user));
        for _ in 0..MAX_TOOL_ROUNDS {
            let (text, calls) = self.round(&out, &cancel).await?;
            self.history.push(Message { tool_calls: calls.clone(), ..Message::new("assistant", text) });
            if calls.is_empty() || cancel.is_cancelled() {
                return Ok(());
            }
            for c in calls {
                let args = serde_json::from_str(&c.arguments).unwrap_or(json!({}));
                let result = self.tools.call(&c.name, args).await;
                self.history.push(Message::tool(&c.id, result.to_string()));
            }
            if self.tools.ended() {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn note(&mut self, text: &str) {
        self.history.push(Message::user(format!("[Note interne d'Akastan, pas une phrase de Monsieur] {text}")));
    }

    async fn close(&mut self) {}

    fn take_usage(&mut self) -> crate::Usage {
        std::mem::take(&mut *self.usage.lock().unwrap())
    }
}

/// Retire les blocs `<think>…</think>` d'un flux (modèles « raisonneurs » comme qwen3).
#[derive(Default)]
struct ThinkFilter {
    inside: bool,
    pending: String,
}

impl ThinkFilter {
    fn push(&mut self, s: &str) -> String {
        self.pending.push_str(s);
        let mut out = String::new();
        loop {
            if self.inside {
                match self.pending.find("</think>") {
                    Some(i) => {
                        self.pending.drain(..i + 8);
                        self.inside = false;
                    }
                    None => return out,
                }
            } else {
                match self.pending.find("<think>") {
                    Some(i) => {
                        out.push_str(&self.pending[..i]);
                        self.pending.drain(..i + 7);
                        self.inside = true;
                    }
                    None => {
                        // garde un éventuel début de balise coupé entre deux morceaux
                        let keep = (1..7).rev().find(|&k| self.pending.ends_with(&"<think>"[..k])).unwrap_or(0);
                        let cut = self.pending.len() - keep;
                        out.push_str(&self.pending[..cut]);
                        self.pending.drain(..cut);
                        return out;
                    }
                }
            }
        }
    }
}

/// Lignes du flux SSE, découpées sur les octets : un caractère de plusieurs octets (« è ») coupé entre deux
/// paquets réseau attend son reste au lieu de devenir « � » (même tampon que le flux Anthropic).
#[derive(Default)]
struct Lines {
    buf: Vec<u8>,
}

impl Lines {
    /// Ajoute un paquet ; rend les lignes complètes (sans espaces de bord).
    fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        // `\n` n'apparaît jamais au milieu d'un caractère UTF-8 : une ligne complète l'est aussi en caractères
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            out.push(String::from_utf8_lossy(&self.buf[..pos]).trim().to_string());
            self.buf.drain(..=pos);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// « è » (0xC3 0xA8) coupé entre deux paquets, puis un flux découpé octet par octet : texte intact.
    #[test]
    fn utf8_split_across_packets() {
        let line = "data: {\"choices\":[{\"delta\":{\"content\":\"Très bien, Monsieur. Été, cœur\"}}]}\n";
        let bytes = line.as_bytes();
        let cut = line.find('è').unwrap() + 1; // au milieu de « è »
        let mut l = Lines::default();
        assert!(l.feed(&bytes[..cut]).is_empty());
        let got = l.feed(&bytes[cut..]);
        assert_eq!(got, vec![line.trim().to_string()]);
        assert!(!got[0].contains('\u{FFFD}'));
        let mut l = Lines::default();
        let all: Vec<String> = bytes.iter().flat_map(|b| l.feed(std::slice::from_ref(b))).collect();
        assert_eq!(all, vec![line.trim().to_string()]);
    }

    #[test]
    fn think_filter() {
        let mut f = ThinkFilter::default();
        let mut s = String::new();
        for part in ["Bon", "jour <thi", "nk>caché</th", "ink> Monsieur", "."] {
            s.push_str(&f.push(part));
        }
        assert_eq!(s, "Bonjour  Monsieur.");
    }
}
