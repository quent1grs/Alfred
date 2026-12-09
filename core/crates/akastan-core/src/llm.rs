//! Routeur IA hybride local (Ollama) / cloud, avec garde-fou de confidentialité.
//!
//! Invariant : une requête `Sensitive` n'atteint JAMAIS un modèle cloud en clair sans
//! `CloudMode::Raw` explicite (obtenu après un feu vert humain). La sensibilité vaut `Sensitive`
//! par défaut ; le Vigile et la reconnaissance d'entités sont exclusivement locaux.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::{info, warn};

use crate::anonymizer::{Tokenizer, restore};
use crate::domain::Sensitivity;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Arguments JSON (chaîne, comme dans l'API OpenAI).
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl Message {
    pub fn new(role: &str, content: impl Into<String>) -> Self {
        Self { role: role.into(), content: content.into(), tool_calls: vec![], tool_call_id: None }
    }
    pub fn system(c: impl Into<String>) -> Self {
        Self::new("system", c)
    }
    pub fn user(c: impl Into<String>) -> Self {
        Self::new("user", c)
    }
    pub fn tool(id: &str, c: impl Into<String>) -> Self {
        Self { tool_call_id: Some(id.into()), ..Self::new("tool", c) }
    }
}

/// Outil au format JSON Schema (nom, description, paramètres).
#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    #[default]
    Local,
    Cloud,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloudMode {
    Raw,
    Anonymize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SensitivePolicy {
    #[default]
    Ask,
    Anonymize,
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub json_schema: Option<Value>,
    pub model: Option<String>,
    pub temperature: Option<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub model: String,
}

#[derive(Debug, Clone)]
pub struct LlmResult {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub model: String,
    pub tier: Tier,
    pub anonymized: bool,
    pub note: String,
}

impl LlmResult {
    pub fn assistant_message(&self) -> Message {
        Message { tool_calls: self.tool_calls.clone(), ..Message::new("assistant", self.content.clone()) }
    }
}

/// Un fournisseur de modèle (Ollama local, API compatible OpenAI, Anthropic…).
#[async_trait]
pub trait Backend: Send + Sync {
    async fn chat(&self, req: Request) -> Result<Reply>;
}

static THINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<think>.*?</think>").unwrap());

fn strip_think(s: &str) -> String {
    THINK.replace_all(s, "").trim().to_string()
}

// ------------------------------------------------------------------ Ollama (local)

/// API native d'Ollama : seule à transmettre `think` et à contraindre la sortie JSON au schéma.
pub struct Ollama {
    http: reqwest::Client,
    base: String,
    model: String,
    think: bool,
}

impl Ollama {
    /// Refuse toute adresse qui n'est pas locale (boucle locale ou réseau privé).
    pub fn new(base: &str, model: &str, think: bool, timeout: Duration) -> Result<Self> {
        if !is_local_url(base) {
            return Err(Error::Config(format!("le modèle local doit pointer vers une adresse locale (reçu : {base})")));
        }
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .no_proxy() // jamais de proxy système pour le modèle local
            .build()
            .map_err(|e| Error::Config(e.to_string()))?;
        Ok(Self { http, base: base.trim_end_matches('/').into(), model: model.into(), think })
    }
}

#[async_trait]
impl Backend for Ollama {
    async fn chat(&self, req: Request) -> Result<Reply> {
        let model = req.model.clone().unwrap_or_else(|| self.model.clone());
        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| {
                let mut o = json!({"role": m.role, "content": m.content});
                if !m.tool_calls.is_empty() {
                    o["tool_calls"] = json!(m.tool_calls.iter().map(|t| json!({"function": {
                        "name": t.name,
                        "arguments": serde_json::from_str::<Value>(&t.arguments).unwrap_or(json!({}))
                    }})).collect::<Vec<_>>());
                }
                o
            })
            .collect();
        let structured = req.json_schema.is_some();
        let mut body = json!({
            "model": model, "stream": false, "messages": messages,
            "think": self.think && !structured,
            "options": {"temperature": req.temperature.unwrap_or(if structured { 0.2 } else { 0.6 })},
        });
        if !req.tools.is_empty() {
            body["tools"] = json!(req.tools.iter().map(|t| json!({"type": "function", "function": t})).collect::<Vec<_>>());
        }
        if let Some(schema) = req.json_schema {
            body["format"] = schema;
        }
        let r = self.http.post(format!("{}/api/chat", self.base)).json(&body).send().await?.error_for_status()?;
        let v: Value = r.json().await?;
        let msg = &v["message"];
        let tool_calls = msg["tool_calls"]
            .as_array()
            .map(|a| {
                a.iter()
                    .enumerate()
                    .map(|(i, tc)| ToolCall {
                        id: format!("call_{i}"),
                        name: tc["function"]["name"].as_str().unwrap_or_default().into(),
                        arguments: tc["function"]["arguments"].to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Reply { content: strip_think(msg["content"].as_str().unwrap_or_default()), tool_calls, model })
    }
}

// ------------------------------------------------------------------ API compatible OpenAI (cloud)

pub struct OpenAiCompatible {
    http: reqwest::Client,
    base: String,
    key: String,
    model: String,
}

impl OpenAiCompatible {
    pub fn new(base: &str, key: String, model: &str, timeout: Duration) -> Result<Self> {
        if !base.starts_with("https://") && !is_local_url(base) {
            return Err(Error::Config("un modèle distant doit être joint en HTTPS".into()));
        }
        let http = reqwest::Client::builder().timeout(timeout).build().map_err(|e| Error::Config(e.to_string()))?;
        Ok(Self { http, base: base.trim_end_matches('/').into(), key, model: model.into() })
    }
}

#[async_trait]
impl Backend for OpenAiCompatible {
    async fn chat(&self, req: Request) -> Result<Reply> {
        let model = req.model.clone().unwrap_or_else(|| self.model.clone());
        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| {
                let mut o = json!({"role": m.role, "content": m.content});
                if !m.tool_calls.is_empty() {
                    o["tool_calls"] = json!(m.tool_calls.iter().map(|t| json!({
                        "id": t.id, "type": "function", "function": {"name": t.name, "arguments": t.arguments}
                    })).collect::<Vec<_>>());
                }
                if let Some(id) = &m.tool_call_id {
                    o["tool_call_id"] = json!(id);
                }
                o
            })
            .collect();
        // plafond explicite : sans lui, certaines passerelles réservent 128 000 jetons sur le solde (HTTP 402)
        let mut body = json!({"model": model, "messages": messages, "max_tokens": 4096});
        if let Some(t) = req.temperature {
            body["temperature"] = json!(t);
        }
        if !req.tools.is_empty() {
            body["tools"] = json!(req.tools.iter().map(|t| json!({"type": "function", "function": t})).collect::<Vec<_>>());
        }
        if let Some(schema) = req.json_schema {
            body["response_format"] = json!({"type": "json_schema", "json_schema": {"name": "output", "schema": schema}});
        }
        let r = self
            .http
            .post(format!("{}/chat/completions", self.base))
            .bearer_auth(&self.key)
            .json(&body)
            .send()
            .await?
            .error_for_status()?;
        let v: Value = r.json().await?;
        let msg = &v["choices"][0]["message"];
        let tool_calls = msg["tool_calls"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|tc| ToolCall {
                        id: tc["id"].as_str().unwrap_or_default().into(),
                        name: tc["function"]["name"].as_str().unwrap_or_default().into(),
                        arguments: tc["function"]["arguments"].as_str().unwrap_or("{}").into(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Reply { content: strip_think(msg["content"].as_str().unwrap_or_default()), tool_calls, model })
    }
}

/// Adresse locale : boucle locale, réseau privé, ou nom d'hôte local connu.
pub fn is_local_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")) else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false; // pas d'identifiants dans l'URL (et pas de piège « localhost@evil »)
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, _)| h)
    };
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
            std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
        };
    }
    matches!(host, "localhost" | "ollama" | "host.docker.internal") || host.ends_with(".local")
}

// ------------------------------------------------------------------ routeur

pub struct Router {
    local: Arc<dyn Backend>,
    cloud: Option<Arc<dyn Backend>>,
    policy: SensitivePolicy,
}

/// Paramètres d'une demande au routeur.
#[derive(Debug, Clone)]
pub struct Ask {
    pub purpose: String,
    pub sensitivity: Sensitivity,
    pub tier: Tier,
    pub cloud_mode: Option<CloudMode>,
}

impl Ask {
    pub fn local(purpose: &str) -> Self {
        Self { purpose: purpose.into(), sensitivity: Sensitivity::Sensitive, tier: Tier::Local, cloud_mode: None }
    }
}

const AUTO_CLOUD_CHARS: usize = 12_000;

impl Router {
    pub fn new(local: Arc<dyn Backend>, cloud: Option<Arc<dyn Backend>>, policy: SensitivePolicy) -> Self {
        Self { local, cloud, policy }
    }

    pub async fn complete(&self, ask: &Ask, req: Request) -> Result<LlmResult> {
        let (tier, note) = self.resolve_tier(ask, &req.messages);
        if tier == Tier::Local {
            let r = self.local.chat(req).await?;
            return Ok(LlmResult { content: r.content, tool_calls: r.tool_calls, model: r.model, tier, anonymized: false,
                                  note });
        }
        let cloud = self.cloud.clone().ok_or_else(|| Error::Config("aucun modèle cloud configuré".into()))?;
        let mut mode = ask.cloud_mode;
        if ask.sensitivity == Sensitivity::Sensitive && mode.is_none() {
            if self.policy == SensitivePolicy::Anonymize {
                mode = Some(CloudMode::Anonymize);
            } else {
                warn!(target: "akastan::audit", purpose = %ask.purpose, "envoi cloud bloqué");
                return Err(Error::PrivacyBlocked { purpose: ask.purpose.clone() });
            }
        }
        if ask.sensitivity == Sensitivity::Sensitive && mode == Some(CloudMode::Anonymize) {
            let (req, mapping) = self.anonymize(req).await;
            info!(target: "akastan::audit", purpose = %ask.purpose, tokens = mapping.len(), "cloud, anonymisé");
            let r = cloud.chat(req).await?;
            let tool_calls = r
                .tool_calls
                .into_iter()
                .map(|t| ToolCall { arguments: restore(&t.arguments, &mapping), ..t })
                .collect();
            return Ok(LlmResult { content: restore(&r.content, &mapping), tool_calls, model: r.model, tier,
                                  anonymized: true, note });
        }
        info!(target: "akastan::audit", purpose = %ask.purpose,
              consent = mode == Some(CloudMode::Raw), "cloud, en clair");
        let r = cloud.chat(req).await?;
        Ok(LlmResult { content: r.content, tool_calls: r.tool_calls, model: r.model, tier, anonymized: false, note })
    }

    /// Sortie structurée, exclusivement locale (Vigile, reconnaissance d'entités, pré-tri).
    pub async fn structured<T: serde::de::DeserializeOwned>(&self, messages: Vec<Message>, schema: Value,
                                                             model: Option<String>) -> Result<T> {
        let r = self.local.chat(Request { messages, json_schema: Some(schema), model, ..Default::default() }).await?;
        let raw = extract_json(&r.content)?;
        serde_json::from_str(raw).map_err(|e| Error::Llm(format!("JSON invalide : {e}")))
    }

    fn resolve_tier(&self, ask: &Ask, messages: &[Message]) -> (Tier, String) {
        if ask.tier != Tier::Auto {
            return (ask.tier, String::new());
        }
        let size: usize = messages.iter().map(|m| m.content.len()).sum();
        if size < AUTO_CLOUD_CHARS || self.cloud.is_none() {
            return (Tier::Local, String::new());
        }
        if ask.sensitivity == Sensitivity::Sensitive && ask.cloud_mode.is_none() {
            // AUTO ne bloque jamais : il reste local et le signale
            return (Tier::Local, "Traité en local : données sensibles sans consentement cloud.".into());
        }
        (Tier::Cloud, String::new())
    }

    async fn anonymize(&self, mut req: Request) -> (Request, crate::anonymizer::Mapping) {
        let mut tok = Tokenizer::default();
        let idx: Vec<usize> = req.messages.iter().enumerate().filter(|(_, m)| !m.content.is_empty()).map(|(i, _)| i).collect();
        let texts: Vec<String> = idx.iter().map(|&i| tok.regex_pass(&req.messages[i].content)).collect();
        let mut entities = Vec::new();
        for t in &texts {
            entities.extend(self.local_ner(t).await);
        }
        let texts = tok.entity_pass(texts, entities);
        for (i, t) in idx.into_iter().zip(texts) {
            req.messages[i].content = t;
        }
        for m in &mut req.messages {
            for tc in &mut m.tool_calls {
                tc.arguments = tok.regex_pass(&tc.arguments);
            }
        }
        (req, tok.into_mapping())
    }

    /// Personnes, organisations et adresses du texte, trouvées par le modèle local (vide s'il ne répond pas).
    pub async fn entities(&self, text: &str) -> Vec<(String, String)> {
        self.local_ner(text).await
    }

    async fn local_ner(&self, text: &str) -> Vec<(String, String)> {
        #[derive(Deserialize)]
        struct Entity {
            text: String,
            #[serde(rename = "type")]
            kind: String,
        }
        #[derive(Deserialize)]
        struct Out {
            entities: Vec<Entity>,
        }
        if text.chars().count() < 20 {
            return vec![];
        }
        let schema = json!({"type": "object", "required": ["entities"], "properties": {"entities": {"type": "array",
            "items": {"type": "object", "required": ["text", "type"], "properties": {
                "text": {"type": "string"}, "type": {"type": "string", "enum": ["PERSON", "ORG", "ADDRESS"]}}}}}});
        let msgs = vec![
            Message::system("Extrais les noms de personnes (PERSON), organisations privées (ORG) et adresses postales \
                             (ADDRESS) du texte. Ignore les jetons entre crochets. JSON uniquement."),
            Message::user(text.chars().take(6000).collect::<String>()),
        ];
        match self.structured::<Out>(msgs, schema, None).await {
            Ok(o) => o.entities.into_iter().map(|e| (e.text, e.kind)).collect(),
            Err(e) => {
                warn!("reconnaissance d'entités locale indisponible : {e}"); // les expressions régulières restent
                vec![]
            }
        }
    }
}

pub fn extract_json(text: &str) -> Result<&str> {
    let (start, end) = (text.find('{'), text.rfind('}'));
    match (start, end) {
        (Some(s), Some(e)) if e > s => Ok(&text[s..=e]),
        _ => Err(Error::Llm("pas de JSON dans la réponse".into())),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Fournisseur factice : enregistre les requêtes reçues, renvoie des réponses prédéfinies.
    pub struct Fake {
        pub seen: Mutex<Vec<Request>>,
        pub replies: Mutex<Vec<Result<Reply>>>,
    }

    impl Fake {
        pub fn new(replies: Vec<Result<Reply>>) -> Arc<Self> {
            Arc::new(Self { seen: Mutex::new(vec![]), replies: Mutex::new(replies) })
        }
        pub fn text(s: &str) -> Result<Reply> {
            Ok(Reply { content: s.into(), ..Default::default() })
        }
    }

    #[async_trait]
    impl Backend for Fake {
        async fn chat(&self, req: Request) -> Result<Reply> {
            self.seen.lock().unwrap().push(req);
            let mut r = self.replies.lock().unwrap();
            if r.is_empty() { Ok(Reply { content: "{\"entities\": []}".into(), ..Default::default() }) } else { r.remove(0) }
        }
    }

    fn ask(sens: Sensitivity, tier: Tier, mode: Option<CloudMode>) -> Ask {
        Ask { purpose: "test".into(), sensitivity: sens, tier, cloud_mode: mode }
    }

    fn req(text: &str) -> Request {
        Request { messages: vec![Message::user(text)], ..Default::default() }
    }

    #[tokio::test]
    async fn sensitive_cloud_is_blocked_by_default() {
        let cloud = Fake::new(vec![]);
        let r = Router::new(Fake::new(vec![]), Some(cloud.clone()), SensitivePolicy::Ask);
        let err = r.complete(&ask(Sensitivity::Sensitive, Tier::Cloud, None), req("solde")).await.unwrap_err();
        assert!(matches!(err, Error::PrivacyBlocked { .. }));
        assert!(cloud.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn standard_goes_to_cloud() {
        let cloud = Fake::new(vec![Fake::text("ok")]);
        let r = Router::new(Fake::new(vec![]), Some(cloud.clone()), SensitivePolicy::Ask);
        let res = r.complete(&ask(Sensitivity::Standard, Tier::Cloud, None), req("bonjour")).await.unwrap();
        assert_eq!((res.content.as_str(), res.tier), ("ok", Tier::Cloud));
    }

    #[tokio::test]
    async fn anonymize_mode_strips_then_restores() {
        let cloud = Fake::new(vec![Fake::text("Écrivez à [EMAIL_1]")]);
        let r = Router::new(Fake::new(vec![]), Some(cloud.clone()), SensitivePolicy::Ask);
        let res = r
            .complete(&ask(Sensitivity::Sensitive, Tier::Cloud, Some(CloudMode::Anonymize)),
                      req("Contact : paul.martin@exemple.fr, merci de répondre"))
            .await
            .unwrap();
        let sent = cloud.seen.lock().unwrap()[0].messages[0].content.clone();
        assert!(!sent.contains("paul.martin@exemple.fr"), "{sent}");
        assert_eq!(res.content, "Écrivez à paul.martin@exemple.fr");
        assert!(res.anonymized);
    }

    #[tokio::test]
    async fn raw_mode_requires_explicit_consent() {
        let cloud = Fake::new(vec![Fake::text("ok")]);
        let r = Router::new(Fake::new(vec![]), Some(cloud.clone()), SensitivePolicy::Ask);
        let res = r.complete(&ask(Sensitivity::Sensitive, Tier::Cloud, Some(CloudMode::Raw)), req("x")).await.unwrap();
        assert!(!res.anonymized);
        assert_eq!(cloud.seen.lock().unwrap()[0].messages[0].content, "x");
    }

    #[tokio::test]
    async fn auto_never_blocks_and_stays_local_for_sensitive() {
        let local = Fake::new(vec![Fake::text("local")]);
        let cloud = Fake::new(vec![]);
        let r = Router::new(local, Some(cloud.clone()), SensitivePolicy::Ask);
        let big = "a".repeat(AUTO_CLOUD_CHARS + 1);
        let res = r.complete(&ask(Sensitivity::Sensitive, Tier::Auto, None), req(&big)).await.unwrap();
        assert_eq!(res.tier, Tier::Local);
        assert!(!res.note.is_empty());
        assert!(cloud.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn local_url_check() {
        assert!(is_local_url("http://localhost:11434"));
        assert!(is_local_url("http://127.0.0.1:11434/"));
        assert!(is_local_url("http://192.168.1.20:11434"));
        assert!(is_local_url("http://[::1]:11434"));
        assert!(!is_local_url("https://api.example.com"));
        assert!(!is_local_url("http://localhost@evil.com"));
        assert!(!is_local_url("http://8.8.8.8"));
        assert!(Ollama::new("https://api.example.com", "qwen3:8b", false, Duration::from_secs(1)).is_err());
    }

    #[test]
    fn json_extraction() {
        assert_eq!(extract_json("```json\n{\"a\": 1}\n```").unwrap(), "{\"a\": 1}");
        assert!(extract_json("rien").is_err());
    }
}
