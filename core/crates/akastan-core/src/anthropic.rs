//! API Messages d'Anthropic, en direct (clé d'API, `x-api-key`) : la couche compatible OpenAI d'Anthropic n'est
//! prévue que pour des essais. Conversion de l'historique commun, schémas stricts, client sans flux (la
//! conversation en flux est dans `akastan-brain`).

use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::llm::{Backend, Message, Reply, Request, ToolCall, ToolSpec};

/// Version d'API envoyée dans `anthropic-version`.
pub const API_VERSION: &str = "2026-10-21";
/// Adresse par défaut.
pub const DEFAULT_URL: &str = "https://api.anthropic.com/v1";
/// Plafond de réponse (obligatoire chez Anthropic).
pub const MAX_TOKENS: u32 = 4096;

/// Historique commun vers le format d'Anthropic : consignes à part, appels d'outils en blocs `tool_use`, résultats
/// en blocs `tool_result` d'un message de l'utilisateur ; deux messages de suite du même rôle sont fusionnés (les
/// rôles doivent alterner).
pub fn messages(history: &[Message]) -> (String, Vec<Value>) {
    let mut system = Vec::new();
    let mut out: Vec<(String, Vec<Value>)> = Vec::new();
    for m in history {
        let (role, blocks) = match m.role.as_str() {
            "system" => {
                system.push(m.content.clone());
                continue;
            }
            "assistant" => {
                let mut b = Vec::new();
                if !m.content.trim().is_empty() {
                    b.push(json!({"type": "text", "text": m.content}));
                }
                for t in &m.tool_calls {
                    let input: Value = serde_json::from_str(&t.arguments).ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
                    b.push(json!({"type": "tool_use", "id": t.id, "name": t.name, "input": input}));
                }
                ("assistant", b)
            }
            "tool" => ("user", vec![json!({"type": "tool_result", "tool_use_id": m.tool_call_id.clone().unwrap_or_default(), "content": m.content})]),
            _ => ("user", vec![json!({"type": "text", "text": m.content})]),
        };
        if blocks.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some((r, b)) if r == role => b.extend(blocks),
            _ => out.push((role.to_string(), blocks)),
        }
    }
    let msgs = out.into_iter().map(|(role, content)| json!({"role": role, "content": content})).collect();
    (system.join("\n\n"), msgs)
}

/// Outil au format d'Anthropic.
pub fn tool(spec: &ToolSpec) -> Value {
    json!({"name": spec.name, "description": spec.description, "input_schema": spec.parameters})
}

/// Schéma accepté par les sorties structurées : tout objet ferme ses propriétés (`additionalProperties: false`).
pub fn strict_schema(mut v: Value) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(o) => {
                if o.get("type").and_then(Value::as_str) == Some("object") {
                    o.insert("additionalProperties".into(), Value::Bool(false));
                }
                for x in o.values_mut() {
                    walk(x);
                }
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut v);
    v
}

/// Requête vers `{base}/messages`, avec les en-têtes d'Anthropic.
pub fn post(http: &reqwest::Client, base: &str, key: &str) -> reqwest::RequestBuilder {
    http.post(format!("{}/messages", base.trim_end_matches('/'))).header("x-api-key", key).header("anthropic-version", API_VERSION)
}

/// Consignes en un bloc mis en cache (elles reviennent à chaque tour).
pub fn system_blocks(system: &str) -> Value {
    json!([{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}])
}

pub struct AnthropicApi {
    http: reqwest::Client,
    base: String,
    key: String,
    model: String,
}

impl AnthropicApi {
    pub fn new(base: &str, key: String, model: &str, timeout: Duration) -> Result<Self> {
        let base = if base.trim().is_empty() { DEFAULT_URL } else { base.trim() };
        if !base.starts_with("https://") {
            return Err(Error::Config("Anthropic se joint en HTTPS".into()));
        }
        let http = reqwest::Client::builder().timeout(timeout).build().map_err(|e| Error::Config(e.to_string()))?;
        Ok(Self { http, base: base.trim_end_matches('/').into(), key, model: model.into() })
    }
}

#[async_trait]
impl Backend for AnthropicApi {
    async fn chat(&self, req: Request) -> Result<Reply> {
        let model = req.model.clone().unwrap_or_else(|| self.model.clone());
        let (system, msgs) = messages(&req.messages);
        let mut body = json!({"model": model, "max_tokens": MAX_TOKENS, "messages": msgs});
        if !system.is_empty() {
            body["system"] = json!(system);
        }
        if let Some(t) = req.temperature {
            body["temperature"] = json!(t);
        }
        if !req.tools.is_empty() {
            body["tools"] = json!(req.tools.iter().map(tool).collect::<Vec<_>>());
        }
        if let Some(schema) = req.json_schema {
            body["output_config"] = json!({"format": {"type": "json_schema", "schema": strict_schema(schema)}});
        }
        let r = post(&self.http, &self.base, &self.key).json(&body).send().await?;
        if !r.status().is_success() {
            let code = r.status();
            let text: String = r.text().await.unwrap_or_default().chars().take(300).collect();
            return Err(Error::Llm(format!("Anthropic HTTP {code} : {text}")));
        }
        let v: Value = r.json().await?;
        let mut content = String::new();
        let mut tool_calls = Vec::new();
        for b in v["content"].as_array().into_iter().flatten() {
            match b["type"].as_str() {
                Some("text") => content.push_str(b["text"].as_str().unwrap_or_default()),
                Some("tool_use") => tool_calls.push(ToolCall { id: b["id"].as_str().unwrap_or_default().into(), name: b["name"].as_str().unwrap_or_default().into(), arguments: b["input"].to_string() }),
                _ => {}
            }
        }
        Ok(Reply { content, tool_calls, model })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_to_anthropic() {
        let h = vec![
            Message::system("Tu es Alfred."),
            Message::user("Quel temps ?"),
            Message { tool_calls: vec![ToolCall { id: "t1".into(), name: "meteo".into(), arguments: "{\"ville\":\"Lyon\"}".into() }, ToolCall { id: "t2".into(), name: "heure".into(), arguments: "".into() }], ..Message::new("assistant", "") },
            Message::tool("t1", "12 °C"),
            Message::tool("t2", "14 h"),
            Message::user("Merci"),
        ];
        let (system, m) = messages(&h);
        assert_eq!(system, "Tu es Alfred.");
        assert_eq!(m.len(), 3);
        assert_eq!(m[1]["content"][0]["input"]["ville"], "Lyon");
        assert_eq!(m[1]["content"][1]["input"], json!({}));
        // les deux résultats et la phrase suivante : un seul message de l'utilisateur (les rôles alternent)
        assert_eq!(m[2]["role"], "user");
        assert_eq!(m[2]["content"].as_array().unwrap().len(), 3);
        assert_eq!(m[2]["content"][0]["type"], "tool_result");
        assert_eq!(m[2]["content"][2]["text"], "Merci");
        let s = strict_schema(json!({"type": "object", "properties": {"a": {"type": "object", "properties": {}}}}));
        assert_eq!(s["additionalProperties"], false);
        assert_eq!(s["properties"]["a"]["additionalProperties"], false);
    }
}
