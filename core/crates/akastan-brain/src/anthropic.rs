//! Conversation par l'API Messages d'Anthropic (clé d'API, flux SSE), sans le programme `claude`. La boucle
//! d'outils tourne ici ; les consignes sont mises en cache (elles reviennent à chaque tour).

use std::time::Duration;

use akastan_core::anthropic::{self as api, MAX_TOKENS};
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

pub struct AnthropicSession {
    http: reqwest::Client,
    base: String,
    key: Secret,
    model: String,
    system: String,
    history: Vec<Message>,
    tools: ToolBox,
    usage: std::sync::Mutex<crate::Usage>,
}

impl AnthropicSession {
    pub fn new(base_url: &str, model: &str, key: Secret, system: String, tools: ToolBox) -> Result<Self> {
        let base = if base_url.trim().is_empty() { api::DEFAULT_URL } else { base_url.trim() };
        if !base.starts_with("https://") {
            return Err(Error::Provider("Anthropic se joint en HTTPS".into()));
        }
        let http = reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(120)).build().map_err(|e| Error::Provider(e.to_string()))?;
        Ok(Self { http, base: base.into(), key, model: model.into(), system, history: Vec::new(), tools, usage: Default::default() })
    }

    fn body(&self) -> Value {
        let (_, messages) = api::messages(&self.history);
        let tools: Vec<Value> = self.tools.specs().iter().map(api::tool).collect();
        let mut b = json!({"model": self.model, "max_tokens": MAX_TOKENS, "stream": true, "system": api::system_blocks(&self.system), "messages": messages});
        if !tools.is_empty() {
            b["tools"] = json!(tools);
        }
        b
    }

    /// Un tour du modèle : texte transmis au fil de l'eau, appels d'outils rendus à la fin.
    async fn round(&self, out: &UnboundedSender<String>, cancel: &CancellationToken) -> Result<(String, Vec<ToolCall>)> {
        let resp = api::post(&self.http, &self.base, self.key.expose()).json(&self.body()).send().await.map_err(|e| Error::Provider(e.without_url().to_string()))?;
        if !resp.status().is_success() {
            let code = resp.status();
            let text: String = resp.text().await.unwrap_or_default().chars().take(300).collect();
            return Err(Error::Provider(format!("Anthropic HTTP {code} : {text}")));
        }
        let mut stream = resp.bytes_stream();
        let mut parser = Parser::default();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Ok((parser.text, vec![])),
                c = stream.next() => c,
            };
            let Some(chunk) = chunk else { break };
            for piece in parser.feed(&chunk.map_err(|e| Error::Provider(e.to_string()))?)? {
                let _ = out.send(piece);
            }
        }
        let (read, write) = (parser.cache_read, parser.cache_write);
        tracing::info!(entree = parser.input, cache_lu = read, cache_ecrit = write, sortie = parser.output, "usage du cerveau");
        self.usage.lock().unwrap().add(crate::Usage { input_tokens: parser.input + read + write, output_tokens: parser.output, cost_usd: 0.0 });
        let calls = parser.calls();
        Ok((parser.text, calls))
    }
}

/// Lecture du flux SSE d'Anthropic (lignes `data: {…}`).
#[derive(Default)]
struct Parser {
    /// Octets reçus pas encore lus : une lettre accentuée peut être coupée entre deux morceaux.
    buf: Vec<u8>,
    text: String,
    /// Blocs d'appel d'outil par indice : identifiant, nom, morceaux du JSON d'entrée.
    tools: Vec<(usize, String, String, String)>,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

impl Parser {
    /// Ajoute un morceau ; rend le texte nouveau à dire.
    fn feed(&mut self, chunk: &[u8]) -> Result<Vec<String>> {
        self.buf.extend_from_slice(chunk);
        let mut said = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(&self.buf[..pos]).trim().to_string();
            self.buf.drain(..=pos);
            let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
            let n = |p: &str| v.pointer(p).and_then(Value::as_u64);
            match v["type"].as_str() {
                Some("message_start") => {
                    self.input = n("/message/usage/input_tokens").unwrap_or(0);
                    self.cache_read = n("/message/usage/cache_read_input_tokens").unwrap_or(0);
                    self.cache_write = n("/message/usage/cache_creation_input_tokens").unwrap_or(0);
                }
                Some("content_block_start") if v["content_block"]["type"] == "tool_use" => {
                    let i = n("/index").unwrap_or(0) as usize;
                    let b = &v["content_block"];
                    self.tools.push((i, b["id"].as_str().unwrap_or_default().into(), b["name"].as_str().unwrap_or_default().into(), String::new()));
                }
                Some("content_block_delta") => {
                    let d = &v["delta"];
                    match d["type"].as_str() {
                        Some("text_delta") => {
                            let t = d["text"].as_str().unwrap_or_default();
                            if !t.is_empty() {
                                self.text.push_str(t);
                                said.push(t.to_string());
                            }
                        }
                        Some("input_json_delta") => {
                            let i = n("/index").unwrap_or(0) as usize;
                            if let Some(t) = self.tools.iter_mut().find(|t| t.0 == i) {
                                t.3.push_str(d["partial_json"].as_str().unwrap_or_default());
                            }
                        }
                        _ => {}
                    }
                }
                // cumulatif
                Some("message_delta") => self.output = n("/usage/output_tokens").unwrap_or(self.output),
                Some("error") => return Err(Error::Provider(format!("Anthropic : {}", v["error"]["message"].as_str().unwrap_or("erreur")))),
                _ => {}
            }
        }
        Ok(said)
    }

    fn calls(&self) -> Vec<ToolCall> {
        self.tools.iter().map(|(_, id, name, args)| ToolCall { id: id.clone(), name: name.clone(), arguments: if args.trim().is_empty() { "{}".into() } else { args.clone() } }).collect()
    }
}

#[async_trait]
impl Session for AnthropicSession {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_text_tools_and_usage() {
        let mut p = Parser::default();
        let stream = [
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"cache_read_input_tokens\":2000,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Très bien, je regarde\"}}\ndata: {\"type\":\"ping\"}\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"meteo\",\"input\":{}}}\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"ville\\\":\"}}\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"Lyon\\\"}\"}}\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":89}}\ndata: {\"type\":\"message_stop\"}\n",
        ];
        let mut said = Vec::new();
        // coupé n'importe où (au milieu d'une ligne, d'une lettre accentuée) : la suite arrive au morceau suivant
        for chunk in stream.concat().as_bytes().chunks(7) {
            said.extend(p.feed(chunk).unwrap());
        }
        assert_eq!(said.concat(), "Très bien, je regarde");
        assert_eq!(p.calls(), vec![ToolCall { id: "toolu_1".into(), name: "meteo".into(), arguments: "{\"ville\":\"Lyon\"}".into() }]);
        assert_eq!((p.input, p.cache_read, p.output), (25, 2000, 89));
        assert!(Parser::default().feed(b"data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n").is_err());
    }
}
