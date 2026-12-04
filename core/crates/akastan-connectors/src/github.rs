//! GitHub : notifications (requête conditionnelle), webhooks signés (HMAC SHA-256 obligatoire), actions.
//! Écrire sur GitHub (commentaire, issue) demande toujours l'accord de Monsieur.

use std::sync::Arc;
use std::time::Duration;

use akastan_core::actions::ActionSpec;
use akastan_core::domain::{Event, Level, Sensitivity};
use akastan_core::secrets::Secret;
use async_trait::async_trait;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::sync::Mutex;

use crate::{Connector, Error, Result};

const API: &str = "https://api.github.com";
const IMPORTANT: [&str; 6] = ["review_requested", "mention", "assign", "security_alert", "ci_activity", "team_mention"];

/// Vérifie l'en-tête `X-Hub-Signature-256` en temps constant.
pub fn verify_signature(secret: &str, body: &[u8], header: Option<&str>) -> bool {
    let Some(sig) = header.and_then(|h| h.strip_prefix("sha256=")) else { return false };
    let Ok(expected) = hex::decode(sig) else { return false };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else { return false };
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

pub struct Github {
    http: reqwest::Client,
    token: Secret,
    login: String,
    last_modified: Mutex<Option<String>>,
    notifications: Mutex<Vec<Value>>,
}

impl Github {
    pub fn new(http: reqwest::Client, token: Secret, login: &str) -> Arc<Self> {
        Arc::new(Self { http, token, login: login.into(), last_modified: Mutex::new(None), notifications: Mutex::new(Vec::new()) })
    }

    fn req(&self, m: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(m, format!("{API}{path}"))
            .bearer_auth(self.token.expose())
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    fn from_notification(n: &Value) -> Event {
        let repo = &n["repository"];
        let full = repo["full_name"].as_str().unwrap_or("?");
        let reason = n["reason"].as_str().unwrap_or_default();
        let mut e = Event::new("github", "notification", n["id"].as_str().unwrap_or_default(), format!("[{full}] {}", n["subject"]["title"].as_str().unwrap_or_default()));
        e.revision = n["updated_at"].as_str().unwrap_or_default().into();
        e.body = format!("{} — raison : {reason}", n["subject"]["type"].as_str().unwrap_or_default());
        e.sensitivity = if repo["private"].as_bool() == Some(true) { Sensitivity::Sensitive } else { Sensitivity::Standard };
        e.topic = Some(format!("github:{full}:{}", n["subject"]["url"].as_str().or(n["id"].as_str()).unwrap_or_default()));
        e.public_title = Some("Notification GitHub".into());
        e = e.hint("repo", full).hint("reason", reason);
        if !IMPORTANT.contains(&reason) {
            e = e.force(Level::Dashboard, "rule:notification secondaire");
        }
        e
    }

    /// Traduit un webhook utile en événements ; les autres sont ignorés (0 jeton).
    pub fn events_from_webhook(&self, kind: &str, p: &Value) -> Vec<Event> {
        let repo = &p["repository"];
        let full = repo["full_name"].as_str().unwrap_or("?");
        let sens = if repo["private"].as_bool() == Some(true) { Sensitivity::Sensitive } else { Sensitivity::Standard };
        let action = p["action"].as_str().unwrap_or_default();
        let mk = |kind: &str, id: String, title: String, body: &str, topic: String| {
            let mut e = Event::new("github", kind, id, title);
            e.body = body.chars().take(500).collect();
            e.sensitivity = sens;
            e.topic = Some(topic);
            e.public_title = Some("Événement GitHub".into());
            e.hint("repo", full)
        };
        match (kind, action) {
            ("workflow_run", "completed") => {
                let run = &p["workflow_run"];
                if !matches!(run["conclusion"].as_str(), Some("failure" | "timed_out")) {
                    return vec![];
                }
                let branch = run["head_branch"].as_str().unwrap_or("?");
                let e = mk("ci_failure", run["id"].to_string(), format!("[{full}] CI en échec : {} sur {branch}", run["name"].as_str().unwrap_or("")), run["html_url"].as_str().unwrap_or(""), format!("github:{full}:ci:{branch}"));
                let mine = run["actor"]["login"].as_str() == Some(self.login.as_str());
                vec![if mine { e.hint("reason", "ci_failure") } else { e.force(Level::Dashboard, "rule:CI d'un autre") }]
            }
            ("pull_request", "review_requested") if p["requested_reviewer"]["login"].as_str() == Some(self.login.as_str()) => {
                let pr = &p["pull_request"];
                let mut e = mk("review_requested", pr["id"].to_string(), format!("[{full}] Review demandée : {}", pr["title"].as_str().unwrap_or("")), pr["html_url"].as_str().unwrap_or(""), format!("github:{full}:pr:{}", pr["number"]));
                e.revision = pr["updated_at"].as_str().unwrap_or_default().into();
                vec![e.hint("reason", "review_requested")]
            }
            ("issues", "opened" | "assigned") => {
                let i = &p["issue"];
                let mut e = mk(&format!("issue_{action}"), i["id"].to_string(), format!("[{full}] Issue {action} : {}", i["title"].as_str().unwrap_or("")), i["body"].as_str().unwrap_or(""), format!("github:{full}:issue:{}", i["number"]));
                e.revision = i["updated_at"].as_str().unwrap_or_default().into();
                vec![e]
            }
            ("dependabot_alert" | "secret_scanning_alert" | "code_scanning_alert", "created") => {
                let a = &p["alert"];
                vec![mk("security_alert", format!("{kind}:{}", a["number"]), format!("[{full}] Alerte de sécurité ({kind})"), a["html_url"].as_str().unwrap_or(""), format!("github:{full}:security:{}", a["number"])).force(Level::Notify, "rule:alerte de sécurité")]
            }
            _ => vec![],
        }
    }
}

#[async_trait]
impl Connector for Github {
    fn name(&self) -> &'static str {
        "github"
    }
    fn poll_every(&self) -> Option<Duration> {
        Some(Duration::from_secs(10 * 60))
    }

    async fn poll(&self) -> Result<Vec<Event>> {
        let mut req = self.req(reqwest::Method::GET, "/notifications").query(&[("per_page", "50")]);
        if let Some(lm) = self.last_modified.lock().await.clone() {
            req = req.header("If-Modified-Since", lm);
        }
        let r = req.send().await?;
        if r.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(vec![]);
        }
        if r.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Denied("jeton GitHub refusé".into()));
        }
        let r = r.error_for_status()?;
        *self.last_modified.lock().await = r.headers().get("last-modified").and_then(|v| v.to_str().ok()).map(String::from);
        let list: Vec<Value> = r.json().await?;
        let events = list.iter().map(Self::from_notification).collect();
        *self.notifications.lock().await = list;
        Ok(events)
    }

    async fn snapshot(&self) -> Value {
        json!({"notifications": self.notifications.lock().await.iter().take(20).map(|n| json!({
            "id": n["id"], "depot": n["repository"]["full_name"], "titre": n["subject"]["title"], "type": n["subject"]["type"], "raison": n["reason"]
        })).collect::<Vec<_>>()})
    }

    fn actions(self: Arc<Self>) -> Vec<ActionSpec> {
        let repo = json!({"type": "string", "description": "owner/name"});
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        let valid_repo = |r: &str| r.split('/').count() == 2 && r.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
        vec![
            ActionSpec::new("github.comment", "Commenter une issue ou une PR.", json!({"type": "object", "required": ["repo", "number", "body"], "properties": {"repo": repo, "number": {"type": "integer"}, "body": {"type": "string"}}}), move |p: Value| {
                let g = a.clone();
                async move {
                    let r = p["repo"].as_str().unwrap_or_default();
                    if !valid_repo(r) {
                        return Err(akastan_core::error::Error::InvalidParams("dépôt invalide".into()));
                    }
                    let resp: Value = g.req(reqwest::Method::POST, &format!("/repos/{r}/issues/{}/comments", p["number"])).json(&json!({"body": p["body"]})).send().await.map_err(Error::from)?.error_for_status().map_err(Error::from)?.json().await.map_err(Error::from)?;
                    Ok(json!({"url": resp["html_url"]}))
                }
            })
        .irreversible()
            .summary(|p| format!("Commenter {}#{} :\n{}", p["repo"].as_str().unwrap_or(""), p["number"], p["body"].as_str().unwrap_or("").chars().take(400).collect::<String>())),
            ActionSpec::new("github.create_issue", "Créer une issue.", json!({"type": "object", "required": ["repo", "title"], "properties": {"repo": repo, "title": {"type": "string"}, "body": {"type": "string"}}}), move |p: Value| {
                let g = b.clone();
                async move {
                    let r = p["repo"].as_str().unwrap_or_default();
                    if !valid_repo(r) {
                        return Err(akastan_core::error::Error::InvalidParams("dépôt invalide".into()));
                    }
                    let resp: Value = g.req(reqwest::Method::POST, &format!("/repos/{r}/issues")).json(&json!({"title": p["title"], "body": p["body"].as_str().unwrap_or("")})).send().await.map_err(Error::from)?.error_for_status().map_err(Error::from)?.json().await.map_err(Error::from)?;
                    Ok(json!({"url": resp["html_url"]}))
                }
            })
        .irreversible()
            .summary(|p| format!("Créer l'issue « {} » sur {}", p["title"].as_str().unwrap_or(""), p["repo"].as_str().unwrap_or(""))),
            ActionSpec::new("github.mark_read", "Marquer une notification comme lue.", json!({"type": "object", "required": ["thread_id"], "properties": {"thread_id": {"type": "string"}}}), move |p: Value| {
                let g = c.clone();
                async move {
                    let id = p["thread_id"].as_str().unwrap_or_default();
                    if !id.chars().all(|c| c.is_ascii_digit()) {
                        return Err(akastan_core::error::Error::InvalidParams("identifiant invalide".into()));
                    }
                    g.req(reqwest::Method::PATCH, &format!("/notifications/threads/{id}")).send().await.map_err(Error::from)?.error_for_status().map_err(Error::from)?;
                    Ok(json!({"ok": true}))
                }
            })
            .autonomous(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature() {
        // exemple de la documentation GitHub
        let body = b"Hello, World!";
        let sig = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert!(verify_signature("It's a Secret to Everybody", body, Some(sig)));
        assert!(!verify_signature("autre", body, Some(sig)));
        assert!(!verify_signature("It's a Secret to Everybody", body, None));
    }
}
