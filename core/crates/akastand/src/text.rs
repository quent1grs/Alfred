//! Canal écrit, porté par le noyau : Monsieur écrit à Alfred quand il n'est pas devant le Mac.
//!
//! - **iMessage** (noyau Mac) : lecture de la base de Messages (`~/Library/Messages/chat.db`, en lecture seule,
//!   toutes les 3 s), réponse par l'app Messages. ⚠️ Le noyau (`akastand`) a besoin de l'accès complet au disque.
//! - **Telegram** : bot à soi (jeton de @BotFather), réception par interrogation longue, aucun port ouvert.
//!   ⚠️ Pas de chiffrement de bout en bout : les serveurs de Telegram voient les messages.
//!
//! Dans les deux cas : un seul expéditeur écouté, **rien avant la phrase secrète** (la même qu'au téléphone ;
//! 3 essais, puis silence pendant une heure), conversation refermée après 30 min sans message.

use std::sync::Arc;
use std::time::{Duration, Instant};

use akastan_core::secrets::names;
use akastan_voice::text::{PassphraseCheck, Unlock, decision, soft_decision};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::engine::Engine;

/// Marque invisible en tête des réponses d'Alfred : jamais relues comme un message de Monsieur (quand il s'écrit
/// à lui-même depuis le même compte Apple, ses messages et ceux d'Alfred sont dans la même discussion).
const MARK: char = '\u{2063}';
const IDLE: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy)]
pub enum Kind {
    IMessage,
    Telegram,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::IMessage => "iMessage",
            Kind::Telegram => "Telegram",
        }
    }
}

/// Configuration lue dans les réglages : `None` tant que le canal est fermé.
async fn target(engine: &Engine, kind: Kind) -> Option<String> {
    let s = engine.settings.read().await;
    let t = match kind {
        Kind::IMessage => s.text.imessage_from.trim().to_string(),
        Kind::Telegram => {
            engine.vault.get(names::TELEGRAM_BOT_TOKEN)?;
            s.text.telegram_chat.trim().to_string()
        }
    };
    (!t.is_empty() || matches!(kind, Kind::Telegram)).then_some(t)
}

pub async fn run(engine: Arc<Engine>, kind: Kind) {
    let mut link: Option<Link> = None;
    let mut convo = Convo::default();
    loop {
        let Some(who) = target(&engine, kind).await else {
            link = None;
            tokio::time::sleep(Duration::from_secs(60)).await;
            continue;
        };
        if link.as_ref().is_none_or(|l| l.who != who) {
            link = match Link::open(&engine, kind, &who).await {
                Ok(l) => {
                    tracing::info!(canal = kind.label(), "canal écrit ouvert");
                    Some(l)
                }
                Err(e) => {
                    tracing::warn!(canal = kind.label(), erreur = %e, "canal écrit indisponible");
                    tokio::time::sleep(Duration::from_secs(300)).await;
                    continue;
                }
            };
            convo = Convo::default();
        }
        let l = link.as_mut().expect("ouvert ci-dessus");
        let msgs = match l.recv().await {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(canal = kind.label(), erreur = %e, "lecture du canal écrit");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
        };
        for m in msgs {
            if let Some(reply) = convo.handle(&engine, kind, &m).await
                && let Err(e) = l.send(&reply).await
            {
                tracing::warn!(canal = kind.label(), erreur = %e, "réponse écrite");
            }
        }
        convo.expire().await;
    }
}

#[derive(Default)]
struct Convo {
    check: PassphraseCheck,
    locked_until: Option<Instant>,
    session: Option<(Box<dyn akastan_brain::Session>, akastan_brain::tools::ToolBox)>,
    last: Option<Instant>,
    /// Alfred vient de proposer une action en attente : « oui » / « non » y répondent.
    proposed: bool,
}

impl Convo {
    async fn expire(&mut self) {
        if self.last.is_some_and(|t| t.elapsed() > IDLE) {
            if let Some((mut s, _)) = self.session.take() {
                s.close().await;
            }
            *self = Convo { locked_until: self.locked_until, ..Default::default() };
        }
    }

    async fn handle(&mut self, engine: &Arc<Engine>, kind: Kind, msg: &str) -> Option<String> {
        let msg = msg.trim();
        if msg.is_empty() || self.locked_until.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        self.expire().await;
        self.last = Some(Instant::now());
        if !self.check.unlocked {
            let Some(secret) = engine.vault.get(names::VOICE_PASSPHRASE) else {
                return Some("Aucune phrase secrète n'est configurée : je ne puis rien vous dire par écrit.".into());
            };
            return match self.check.hear(msg, secret.expose()) {
                Unlock::Ok => match engine.open_text_session(kind.label()).await {
                    Ok(s) => {
                        self.session = Some(s);
                        Some("Je vous écoute, Monsieur.".into())
                    }
                    Err(e) => {
                        tracing::warn!(erreur = %e, "cerveau indisponible (canal écrit)");
                        self.check = PassphraseCheck::default();
                        Some("Mon cerveau est indisponible pour l'instant, Monsieur.".into())
                    }
                },
                Unlock::Ignore => Some("La phrase convenue, je vous prie.".into()),
                Unlock::Bad => Some("Je ne reconnais pas cette phrase.".into()),
                Unlock::Locked => {
                    self.locked_until = Some(Instant::now() + Duration::from_secs(3600));
                    self.check = PassphraseCheck::default();
                    Some("Je ne puis aller plus loin.".into())
                }
            };
        }
        // accord ou refus d'une action en attente
        let d = decision(msg).or_else(|| self.proposed.then(|| soft_decision(msg)).flatten());
        if let Some(ok) = d
            && let Some(r) = engine.decider()(ok).await
        {
            self.proposed = false;
            return Some(r);
        }
        let (session, _) = self.session.as_mut()?;
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let r = session.say(msg, tx, tokio_util::sync::CancellationToken::new()).await;
        let mut said = String::new();
        while let Ok(c) = rx.try_recv() {
            said.push_str(&c);
        }
        if let Err(e) = r {
            tracing::warn!(erreur = %e, "tour écrit");
            if said.trim().is_empty() {
                return Some("Je n'ai pas pu traiter cela, Monsieur.".into());
            }
        }
        self.proposed = engine.actions.pending().await.map(|p| !p.is_empty()).unwrap_or(false);
        let said = said.trim().to_string();
        (!said.is_empty()).then_some(said)
    }
}

struct Link {
    who: String,
    kind: Kind,
    /// iMessage : dernier message lu (ROWID). Telegram : prochain `update_id`.
    cursor: i64,
    http: reqwest::Client,
    token: String,
}

impl Link {
    async fn open(engine: &Engine, kind: Kind, who: &str) -> Result<Self, String> {
        let mut l = Link { who: who.to_string(), kind, cursor: 0, http: akastan_connectors::http_client(), token: String::new() };
        match kind {
            Kind::IMessage => {
                if !cfg!(target_os = "macos") {
                    return Err("iMessage : noyau Mac seulement".into());
                }
                // on part du dernier message existant : rien d'ancien n'est relu
                l.cursor = tokio::task::spawn_blocking(imessage::max_rowid).await.map_err(|e| e.to_string())?.inspect_err(|_| {
                    let _ = engine.hud.send(akastan_core::hud::HudCommand::Show(
                        akastan_core::hud::Card::new("imessage-acces", akastan_core::hud::CardKind::Alert, "iMessage : accès complet au disque")
                            .meta("Réglages Système > Confidentialité > Accès complet au disque > akastand"),
                    ));
                })?;
            }
            Kind::Telegram => {
                l.token = engine.vault.get(names::TELEGRAM_BOT_TOKEN).ok_or("jeton Telegram manquant")?.expose().to_string();
                // messages en attente ignorés : on repart du plus récent
                let v = l.tg("getUpdates", serde_json::json!({"offset": -1, "timeout": 0})).await?;
                l.cursor = v["result"].as_array().and_then(|a| a.last()).and_then(|u| u["update_id"].as_i64()).map_or(0, |i| i + 1);
            }
        }
        Ok(l)
    }

    async fn recv(&mut self) -> Result<Vec<String>, String> {
        match self.kind {
            Kind::IMessage => {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let (who, cursor) = (self.who.clone(), self.cursor);
                let (last, msgs) = tokio::task::spawn_blocking(move || imessage::since(cursor, &who)).await.map_err(|e| e.to_string())??;
                self.cursor = last;
                Ok(msgs)
            }
            Kind::Telegram => {
                let v = self.tg("getUpdates", serde_json::json!({"offset": self.cursor, "timeout": 25, "allowed_updates": ["message"]})).await?;
                let mut out = Vec::new();
                for u in v["result"].as_array().into_iter().flatten() {
                    if let Some(id) = u["update_id"].as_i64() {
                        self.cursor = self.cursor.max(id + 1);
                    }
                    let chat = u["message"]["chat"]["id"].as_i64().map(|c| c.to_string()).unwrap_or_default();
                    let Some(text) = u["message"]["text"].as_str() else { continue };
                    if self.who.is_empty() || chat != self.who {
                        // discussion inconnue : on lui donne seulement son numéro, à saisir dans les réglages
                        tracing::info!(discussion = %chat, "Telegram : discussion non autorisée");
                        let _ = self.tg("sendMessage", serde_json::json!({"chat_id": chat, "text": format!("Numéro de cette discussion : {chat}. À saisir dans Akastan, Réglages > Téléphone > Par écrit.")})).await;
                        continue;
                    }
                    out.push(text.to_string());
                }
                Ok(out)
            }
        }
    }

    async fn send(&self, text: &str) -> Result<(), String> {
        match self.kind {
            Kind::IMessage => {
                let cmd = akastan_core::system::SystemCommand::Message { to: self.who.clone(), body: format!("{MARK}{text}"), sms: false };
                tokio::task::spawn_blocking(move || akastan_core::system::execute(&cmd)).await.map_err(|e| e.to_string())?
            }
            Kind::Telegram => self.tg("sendMessage", serde_json::json!({"chat_id": self.who, "text": text})).await.map(drop),
        }
    }

    async fn tg(&self, method: &str, body: Value) -> Result<Value, String> {
        let url = format!("https://api.telegram.org/bot{}/{method}", self.token);
        let r = self.http.post(url).timeout(Duration::from_secs(40)).json(&body).send().await.map_err(|e| e.without_url().to_string())?;
        let v: Value = r.json().await.map_err(|e| e.without_url().to_string())?;
        if v["ok"].as_bool() != Some(true) {
            return Err(format!("Telegram : {}", v["description"].as_str().unwrap_or("erreur")));
        }
        Ok(v)
    }
}

/// Base de l'app Messages, en lecture seule.
mod imessage {
    use rusqlite::{Connection, OpenFlags, params};

    fn open() -> Result<Connection, String> {
        let home = std::env::var("HOME").map_err(|e| e.to_string())?;
        let path = format!("{home}/Library/Messages/chat.db");
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(denied)
    }

    fn denied(e: rusqlite::Error) -> String {
        let s = e.to_string();
        if s.contains("authorization denied") || s.contains("unable to open") {
            "accès complet au disque refusé au noyau (Réglages Système > Confidentialité > Accès complet au disque > akastand)".into()
        } else {
            s
        }
    }

    pub fn max_rowid() -> Result<i64, String> {
        open()?.query_row("SELECT IFNULL(MAX(ROWID), 0) FROM message", [], |r| r.get(0)).map_err(denied)
    }

    /// Même personne ? Adresse : à la casse près ; numéro : les 9 derniers chiffres (06…, +336…).
    pub fn same_handle(a: &str, b: &str) -> bool {
        if a.contains('@') || b.contains('@') {
            return a.trim().eq_ignore_ascii_case(b.trim());
        }
        let d = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
        let (x, y) = (d(a), d(b));
        x.len() >= 9 && y.len() >= 9 && x[x.len() - 9..] == y[y.len() - 9..]
    }

    /// Messages arrivés après `cursor` dans la discussion avec `who` (sans les réponses d'Alfred).
    pub fn since(cursor: i64, who: &str) -> Result<(i64, Vec<String>), String> {
        let c = open()?;
        let mut st = c
            .prepare(
                "SELECT m.ROWID, m.text, m.attributedBody, IFNULL(ch.chat_identifier, '') FROM message m \
                 JOIN chat_message_join j ON j.message_id = m.ROWID JOIN chat ch ON ch.ROWID = j.chat_id \
                 WHERE m.ROWID > ?1 ORDER BY m.ROWID LIMIT 50",
            )
            .map_err(denied)?;
        let rows = st
            .query_map(params![cursor], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<Vec<u8>>>(2)?, r.get::<_, String>(3)?)))
            .map_err(denied)?;
        let mut last = cursor;
        let mut out = Vec::new();
        for row in rows {
            let (id, text, body, chat) = row.map_err(denied)?;
            last = last.max(id);
            if !same_handle(&chat, who) {
                continue;
            }
            let Some(t) = text.filter(|t| !t.trim().is_empty()).or_else(|| body.as_deref().and_then(attributed_text)) else { continue };
            if t.contains(super::MARK) {
                continue;
            }
            out.push(t.replace('\u{fffc}', "").trim().to_string());
        }
        Ok((last, out))
    }

    /// Texte d'un message récent, rangé seulement dans `attributedBody` (NSAttributedString archivée) : la chaîne
    /// suit le nom de classe `NSString`, précédée de sa longueur.
    pub fn attributed_text(b: &[u8]) -> Option<String> {
        let at = b.windows(8).position(|w| w == b"NSString")? + 8 + 5;
        let (len, start) = match *b.get(at)? {
            0x81 => (u16::from_le_bytes([*b.get(at + 1)?, *b.get(at + 2)?]) as usize, at + 3),
            0x82 => (u32::from_le_bytes([*b.get(at + 1)?, *b.get(at + 2)?, *b.get(at + 3)?, 0]) as usize, at + 4),
            n => (n as usize, at + 1),
        };
        let s = String::from_utf8_lossy(b.get(start..start + len)?).into_owned();
        (!s.trim().is_empty()).then_some(s)
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn handles() {
            assert!(super::same_handle("+33612345678", "06 12 34 56 78"));
            assert!(super::same_handle("Moi@Icloud.com", "moi@icloud.com"));
            assert!(!super::same_handle("+33612345678", "+33612345679"));
            assert!(!super::same_handle("", "06"));
        }

        #[test]
        fn reads_attributed_body() {
            let mut b = b"streamtyped\x81\xe8\x03\x84\x01@\x84\x84\x84\x12NSAttributedString\x00\x84\x84\x08NSObject\x00\x85\x92\x84\x84\x84\x08NSString\x01\x94\x84\x01+".to_vec();
            let text = "Alfred, quel temps demain ?";
            b.push(text.len() as u8);
            b.extend_from_slice(text.as_bytes());
            b.extend_from_slice(b"\x86\x84\x02iI");
            assert_eq!(super::attributed_text(&b).as_deref(), Some(text));
        }
    }
}
