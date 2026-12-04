//! Gmail par IMAP + mot de passe d'application (aucun projet Google Cloud).
//! Le courrier arrive en temps réel par IMAP IDLE sur une connexion persistante (audit P3) ; aucun relevé
//! périodique. Lecture en `BODY.PEEK` : le capteur ne marque jamais un mail comme lu.
//! Extensions Gmail : X-GM-RAW (recherche), X-GM-MSGID / X-GM-THRID (identifiants stables), X-GM-LABELS.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use akastan_core::actions::ActionSpec;
use akastan_core::domain::{Event, Level, Sensitivity};
use akastan_core::secrets::Secret;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mail_parser::MessageParser;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

use crate::imap::{Imap, quote};
use crate::{Connector, Error, Result};

const HOST: &str = "imap.gmail.com";
const QUERY: &str = "in:inbox is:unread newer_than:2d -category:promotions -category:social";
const PEEK: usize = 65536;

static META: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [r"UID (\d+)", r"X-GM-MSGID (\d+)", r"X-GM-THRID (\d+)", r"X-GM-LABELS \(([^)]*)\)"].map(|p| Regex::new(p).unwrap())
});
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<(script|style)[^>]*>.*?</(script|style)>|<[^>]+>").unwrap());

#[derive(Debug, Clone, PartialEq)]
pub struct Mail {
    pub uid: String,
    pub id: String,
    pub thread_id: String,
    pub labels: String,
    pub from: String,
    pub from_address: String,
    pub subject: String,
    pub date: Option<DateTime<Utc>>,
    pub message_id_header: String,
    pub references: String,
    pub snippet: String,
    pub bulk: bool,
}

/// Analyse une réponse UID FETCH (méta dans la ligne, message dans le littéral).
pub fn parse_fetch(line: &str, raw: &[u8]) -> Option<Mail> {
    let get = |i: usize| META[i].captures(line).map(|c| c[1].to_string()).unwrap_or_default();
    let msg = MessageParser::default().parse(raw)?;
    let from_box = msg.from().and_then(|l| l.first());
    let from_address = from_box.as_ref().and_then(|m| m.address()).unwrap_or_default().to_lowercase();
    let from = from_box.as_ref().map(|m| match m.name() {
        Some(n) => format!("{n} <{}>", m.address().unwrap_or_default()),
        None => m.address().unwrap_or_default().to_string(),
    }).unwrap_or_default();
    let text = msg.body_text(0).map(|t| t.to_string()).or_else(|| msg.body_html(0).map(|h| TAGS.replace_all(&h, " ").to_string())).unwrap_or_default();
    let snippet: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(1500).collect();
    Some(Mail {
        uid: get(0),
        id: get(1),
        thread_id: get(2),
        labels: get(3),
        from,
        from_address,
        subject: msg.subject().unwrap_or("(sans objet)").to_string(),
        date: msg.date().and_then(|d| DateTime::from_timestamp(d.to_timestamp(), 0)),
        message_id_header: msg.message_id().map(|m| format!("<{m}>")).unwrap_or_default(),
        references: msg.references().map(|r| r.iter().map(|x| format!("<{x}>")).collect::<Vec<_>>().join(" ")).unwrap_or_default(),
        snippet,
        // envoi de masse (newsletter, notification automatique) : signal fiable, 0 jeton
        bulk: msg.list_unsubscribe().is_some() || msg.list_id().is_some(),
    })
}

pub struct Gmail {
    address: String,
    password: Secret,
    standard_senders: Vec<String>,
    folders: Mutex<Vec<(String, String)>>,
    unread: Mutex<Vec<Mail>>,
    /// Une seule session de commande à la fois (l'IDLE a sa propre connexion).
    lock: Mutex<()>,
}

impl Gmail {
    pub fn new(address: &str, password: Secret, standard_senders: Vec<String>) -> Arc<Self> {
        Arc::new(Self {
            address: address.trim().into(),
            password: Secret::new(password.expose().replace(' ', "")),
            standard_senders: standard_senders.into_iter().map(|s| s.to_lowercase()).collect(),
            folders: Mutex::new(Vec::new()),
            unread: Mutex::new(Vec::new()),
            lock: Mutex::new(()),
        })
    }

    async fn open(&self) -> Result<Imap> {
        let mut c = Imap::connect(HOST, 993).await?;
        c.login(&self.address, self.password.expose()).await?;
        let mut f = self.folders.lock().await;
        if f.is_empty() {
            *f = c.special_folders().await?;
        }
        Ok(c)
    }

    async fn folder(&self, use_: &str, default: &str) -> String {
        self.folders.lock().await.iter().find(|(u, _)| u == use_).map(|(_, n)| n.clone()).unwrap_or_else(|| default.into())
    }

    /// Ouvre une session sur « Tous les messages », exécute `f`, ferme.
    async fn with<T, F>(&self, readonly: bool, f: F) -> Result<T>
    where
        F: for<'a> FnOnce(&'a mut Imap) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + 'a>>,
    {
        let _g = self.lock.lock().await;
        let mut c = self.open().await?;
        let all = self.folder("\\All", "\"[Gmail]/All Mail\"").await;
        c.command(&format!("{} {all}", if readonly { "EXAMINE" } else { "SELECT" })).await?;
        let r = f(&mut c).await;
        c.logout().await;
        r
    }

    async fn search_in(c: &mut Imap, query: &str, limit: usize) -> Result<Vec<Mail>> {
        let uids = c.uid_search(&format!("X-GM-RAW {}", quote(query))).await?;
        let uids: Vec<String> = uids.iter().rev().take(limit).map(u32::to_string).collect();
        if uids.is_empty() {
            return Ok(vec![]);
        }
        let resp = c.command(&format!("UID FETCH {} (UID X-GM-MSGID X-GM-THRID X-GM-LABELS BODY.PEEK[]<0.{PEEK}>)", uids.join(","))).await?;
        let mut out: Vec<Mail> = resp.iter().filter(|u| u.line.contains("FETCH")).filter_map(|u| parse_fetch(&u.line, u.literals.first()?)).collect();
        out.sort_by_key(|m| std::cmp::Reverse(m.uid.parse::<u64>().unwrap_or(0)));
        Ok(out)
    }

    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<Mail>> {
        let q = query.to_string();
        self.with(true, move |c| Box::pin(async move { Self::search_in(c, &q, limit).await })).await
    }

    async fn uid_for(c: &mut Imap, msgid: &str) -> Result<String> {
        if msgid.is_empty() || !msgid.chars().all(|ch| ch.is_ascii_digit()) {
            return Err(Error::Remote("identifiant de message invalide".into()));
        }
        c.uid_search(&format!("X-GM-MSGID {msgid}")).await?.first().map(u32::to_string).ok_or_else(|| Error::Remote(format!("message {msgid} introuvable")))
    }

    /// Connexion IDLE persistante : envoie les nouveaux mails au pipeline dès leur arrivée.
    pub async fn watch(self: Arc<Self>, tx: mpsc::Sender<Vec<Event>>) {
        let mut backoff = Duration::from_secs(5);
        loop {
            let r: Result<()> = async {
                let mut c = self.open().await?;
                c.command("SELECT INBOX").await?;
                tx.send(self.poll().await?).await.ok();
                backoff = Duration::from_secs(5);
                loop {
                    if c.idle(Duration::from_secs(25 * 60)).await? {
                        tx.send(self.poll().await?).await.ok();
                    } else {
                        c.command("NOOP").await?; // garde la connexion vivante
                    }
                }
            }
            .await;
            if let Err(e) = r {
                if matches!(e, Error::Denied(_)) {
                    tracing::warn!("Gmail : identifiants refusés, surveillance arrêtée");
                    return;
                }
                tracing::info!(erreur = %e, "Gmail : reconnexion");
            }
            if tx.is_closed() {
                return;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(600));
        }
    }

    fn build(&self, p: &Value, original: Option<&Mail>) -> Result<lettre::Message> {
        use lettre::message::header::ContentType;
        let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let mut b = lettre::Message::builder()
            .from(self.address.parse().map_err(|e: lettre::address::AddressError| Error::Remote(e.to_string()))?)
            .to(s("to").parse().map_err(|e: lettre::address::AddressError| Error::Remote(format!("destinataire invalide : {e}")))?)
            .subject(s("subject"));
        if let Some(o) = original.filter(|o| !o.message_id_header.is_empty()) {
            b = b.in_reply_to(o.message_id_header.clone()).references(format!("{} {}", o.references, o.message_id_header).trim().to_string());
        }
        b.header(ContentType::TEXT_PLAIN).body(s("body")).map_err(|e| Error::Remote(e.to_string()))
    }

    async fn original(&self, p: &Value) -> Result<Option<Mail>> {
        let Some(id) = p["reply_to_message_id"].as_str().filter(|s| !s.is_empty()).map(String::from) else { return Ok(None) };
        self.with(true, move |c| {
            Box::pin(async move {
                let uid = Self::uid_for(c, &id).await?;
                let resp = c.command(&format!("UID FETCH {uid} (UID X-GM-MSGID X-GM-THRID X-GM-LABELS BODY.PEEK[]<0.{PEEK}>)")).await?;
                Ok(resp.iter().find_map(|u| parse_fetch(&u.line, u.literals.first()?)))
            })
        })
        .await
    }
}

#[async_trait]
impl Connector for Gmail {
    fn name(&self) -> &'static str {
        "gmail"
    }
    fn poll_every(&self) -> Option<Duration> {
        None // IMAP IDLE
    }

    async fn poll(&self) -> Result<Vec<Event>> {
        let msgs = self.search(QUERY, 25).await?;
        let events = msgs
            .iter()
            .map(|m| {
                let mut e = Event::new("gmail", "email", m.id.clone(), m.subject.clone());
                e.body = m.snippet.chars().take(800).collect();
                e.sensitivity = if self.standard_senders.contains(&m.from_address) { Sensitivity::Standard } else { Sensitivity::Sensitive };
                e.topic = Some(format!("gmail:thread:{}", m.thread_id));
                if let Some(d) = m.date {
                    e.occurred_at = d;
                }
                e.bulk = m.bulk;
                e.public_title = Some("Nouveau mail important".into());
                e = e.hint("from", m.from.clone());
                if m.bulk && !m.labels.contains("Important") {
                    e = e.force(Level::Silence, "envoi de masse non important (Gmail)");
                }
                e
            })
            .collect();
        *self.unread.lock().await = msgs;
        Ok(events)
    }

    async fn snapshot(&self) -> Value {
        json!({"unread": self.unread.lock().await.iter().take(15).map(|m| json!({"id": m.id, "de": m.from, "objet": m.subject})).collect::<Vec<_>>()})
    }

    fn actions(self: Arc<Self>) -> Vec<ActionSpec> {
        let mail_params = json!({"type": "object", "required": ["to", "subject", "body"], "properties": {
            "to": {"type": "string"}, "subject": {"type": "string"}, "body": {"type": "string"},
            "reply_to_message_id": {"type": "string", "description": "id Gmail du mail auquel on répond (même fil)"}}});
        let msg_id = json!({"type": "object", "required": ["message_id"], "properties": {"message_id": {"type": "string"}}});
        let (a, b, c, d, e) = (self.clone(), self.clone(), self.clone(), self.clone(), self.clone());
        vec![
            ActionSpec::new("gmail.search", "Chercher des mails (syntaxe de recherche Gmail).", json!({"type": "object", "required": ["query"], "properties": {"query": {"type": "string"}}}), move |p: Value| {
                let g = a.clone();
                async move {
                    let msgs = g.search(p["query"].as_str().unwrap_or("in:inbox"), 10).await?;
                    Ok(json!(msgs.iter().map(|m| json!({"id": m.id, "fil": m.thread_id, "de": m.from, "objet": m.subject, "date": m.date, "extrait": m.snippet.chars().take(400).collect::<String>()})).collect::<Vec<_>>()))
                }
            })
            .read_only(),
            ActionSpec::new("gmail.label", "Appliquer un label (et archiver si demandé).", json!({"type": "object", "required": ["message_id", "label"], "properties": {"message_id": {"type": "string"}, "label": {"type": "string"}, "archive": {"type": "boolean"}}}), move |p: Value| {
                let g = b.clone();
                async move {
                    let (id, label, archive) = (p["message_id"].as_str().unwrap_or_default().to_string(), p["label"].as_str().unwrap_or_default().to_string(), p["archive"].as_bool().unwrap_or(false));
                    g.with(false, move |c| Box::pin(async move {
                        let uid = Gmail::uid_for(c, &id).await?;
                        c.command(&format!("UID STORE {uid} +X-GM-LABELS ({})", quote(&label))).await?;
                        if archive {
                            c.command(&format!("UID STORE {uid} -X-GM-LABELS (\\Inbox)")).await?;
                        }
                        Ok(())
                    })).await?;
                    Ok(json!({"ok": true}))
                }
            })
            .autonomous()
            .summary(|p| format!("Label « {} » sur un mail{}", p["label"].as_str().unwrap_or(""), if p["archive"].as_bool() == Some(true) { " et archivage" } else { "" })),
            ActionSpec::new("gmail.mark_read", "Marquer un mail comme lu.", msg_id, move |p: Value| {
                let g = c.clone();
                async move {
                    let id = p["message_id"].as_str().unwrap_or_default().to_string();
                    g.with(false, move |c| Box::pin(async move {
                        let uid = Gmail::uid_for(c, &id).await?;
                        c.command(&format!("UID STORE {uid} +FLAGS (\\Seen)")).await?;
                        Ok(())
                    })).await?;
                    Ok(json!({"ok": true}))
                }
            })
            .autonomous(),
            ActionSpec::new("gmail.draft", "Créer un brouillon (non envoyé).", mail_params.clone(), move |p: Value| {
                let g = d.clone();
                async move {
                    let original = g.original(&p).await?;
                    let msg = g.build(&p, original.as_ref())?.formatted();
                    let drafts = g.folder("\\Drafts", "\"[Gmail]/Drafts\"").await;
                    g.with(false, move |c| Box::pin(async move { c.append(&drafts, "\\Draft", &msg).await })).await?;
                    Ok(json!({"ok": true}))
                }
            })
            .autonomous()
            .summary(|p| format!("Brouillon à {} : {}", p["to"].as_str().unwrap_or(""), p["subject"].as_str().unwrap_or(""))),
            ActionSpec::new("gmail.send", "Envoyer un mail (toujours soumis à l'accord de Monsieur).", mail_params, move |p: Value| {
                let g = e.clone();
                async move {
                    use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor, transport::smtp::authentication::Credentials};
                    let original = g.original(&p).await?;
                    let msg = g.build(&p, original.as_ref())?;
                    let smtp = AsyncSmtpTransport::<Tokio1Executor>::relay("smtp.gmail.com")
                        .map_err(|e| Error::Remote(e.to_string()))?
                        .credentials(Credentials::new(g.address.clone(), g.password.expose().to_string()))
                        .timeout(Some(Duration::from_secs(30)))
                        .build();
                    smtp.send(msg).await.map_err(|e| Error::Remote(e.to_string()))?; // Gmail range une copie dans « Envoyés »
                    Ok(json!({"ok": true}))
                }
            })
        .outward()
            .summary(|p| format!("Envoyer à {} : « {} »\n\n{}", p["to"].as_str().unwrap_or(""), p["subject"].as_str().unwrap_or(""), p["body"].as_str().unwrap_or("").chars().take(500).collect::<String>())),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fetch_response() {
        let line = "* 12 FETCH (UID 345 X-GM-MSGID 1789 X-GM-THRID 1700 X-GM-LABELS (\\Inbox \"\\\\Important\") BODY[]<0> {120}";
        let raw = b"From: Claire <claire@example.com>\r\nSubject: =?UTF-8?Q?Contrat_=C3=A0_signer?=\r\nList-Unsubscribe: <mailto:x@y>\r\nMessage-ID: <abc@x>\r\n\r\nBonjour,\r\n  merci de signer.\r\n";
        let m = parse_fetch(line, raw).unwrap();
        assert_eq!((m.uid.as_str(), m.id.as_str(), m.thread_id.as_str()), ("345", "1789", "1700"));
        assert_eq!(m.subject, "Contrat à signer");
        assert_eq!(m.from_address, "claire@example.com");
        assert_eq!(m.snippet, "Bonjour, merci de signer.");
        assert!(m.bulk);
        assert_eq!(m.message_id_header, "<abc@x>");
    }
}
