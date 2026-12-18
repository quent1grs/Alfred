//! Canal écrit, porté par le noyau : Monsieur écrit à Alfred quand il n'est pas devant le Mac.
//!
//! **iMessage et SMS** (noyau Mac) : lecture de la base de Messages (`~/Library/Messages/chat.db`, en lecture
//! seule, toutes les 3 s), réponse par l'app Messages, en SMS quand Monsieur a écrit en SMS (« Transfert de SMS »
//! de l'iPhone vers ce Mac). ⚠️ Le noyau (`akastand`) a besoin de l'accès complet au disque.
//!
//! Un seul expéditeur écouté, **rien avant la phrase secrète** (la même qu'au téléphone ; 3 essais, puis silence
//! pendant une heure), conversation refermée après 30 min sans message. En absence, une action qui attend son
//! accord lui est signalée par écrit, sans détail avant la phrase. De même, une question en suspens sur un
//! savoir-faire (phase 6.4) : une par jour au plus, hors heures calmes, sans détail avant la phrase.
//!
//! **SMS** : l'expéditeur d'un SMS peut être usurpé. La conversation reste liée au service de la phrase secrète
//! (un message d'un autre service la referme), et **aucune validation par SMS** : seulement par iMessage
//! (chiffré et authentifié par Apple) ou sur le Mac.

use std::sync::Arc;
use std::time::{Duration, Instant};

use akastan_core::secrets::names;
use akastan_voice::text::{PassphraseCheck, Unlock, decision, soft_decision};
use tokio::sync::mpsc;

use crate::engine::Engine;

/// Marque invisible en tête des réponses d'Alfred : jamais relues comme un message de Monsieur (quand il s'écrit
/// à lui-même depuis le même compte Apple, ses messages et ceux d'Alfred sont dans la même discussion).
const MARK: char = '\u{2063}';
const IDLE: Duration = Duration::from_secs(30 * 60);

const LABEL: &str = "iMessage";

/// Numéro ou adresse de Monsieur : `None` tant que le canal est fermé.
async fn target(engine: &Engine) -> Option<String> {
    let t = engine.settings.read().await.text.imessage_from.trim().to_string();
    (!t.is_empty()).then_some(t)
}

pub async fn run(engine: Arc<Engine>) {
    let mut link: Option<Link> = None;
    let mut convo = Convo::default();
    let mut notified: Vec<String> = Vec::new();
    loop {
        let Some(who) = target(&engine).await else {
            link = None;
            tokio::time::sleep(Duration::from_secs(60)).await;
            continue;
        };
        if link.as_ref().is_none_or(|l| l.who != who) {
            link = match Link::open(&engine, &who).await {
                Ok(l) => {
                    tracing::info!(canal = LABEL, "canal écrit ouvert");
                    Some(l)
                }
                Err(e) => {
                    tracing::warn!(canal = LABEL, erreur = %e, "canal écrit indisponible");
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
                tracing::warn!(canal = LABEL, erreur = %e, "lecture du canal écrit");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
        };
        // en absence : une action attend son accord → un mot, sans détail avant la phrase secrète
        if !engine.presence.is_home()
            && let Ok(p) = engine.actions.pending().await
        {
            let ids: Vec<String> = p.iter().map(|(id, _)| id.clone()).collect();
            if ids.iter().any(|id| !notified.contains(id)) {
                let text = if convo.check.unlocked && convo.sms == Some(true) {
                    format!("Une action attend votre accord. {NO_SMS_APPROVAL}")
                } else if convo.check.unlocked {
                    convo.proposed = true;
                    format!("Une action attend votre accord : {}. Oui ou non ?", p.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(" ; "))
                } else {
                    "Monsieur, une décision vous attend. Votre phrase convenue, je vous prie.".to_string()
                };
                if let Err(e) = l.send(&text).await {
                    tracing::warn!(canal = LABEL, erreur = %e, "accord par écrit");
                }
            }
            notified = ids;
        }
        // en absence : une question en suspens sur un savoir-faire, une par jour, hors heures calmes
        if !engine.presence.is_home()
            && convo.question.is_none()
            && let Some(q) = question_due(&engine).await
        {
            let text = match convo.session.as_mut() {
                Some((s, _)) if convo.check.unlocked => {
                    s.note(&ask_note(&q)).await;
                    format!("Une question, Monsieur, quand vous aurez un instant : {}", q.split_once(" : ").map_or(q.as_str(), |(_, x)| x))
                }
                _ => {
                    convo.question = Some(q);
                    "Monsieur, j'ai une question pour vous quand vous aurez un instant. Votre phrase convenue, je vous prie.".to_string()
                }
            };
            if let Err(e) = l.send(&text).await {
                tracing::warn!(canal = LABEL, erreur = %e, "question par écrit");
            }
        }
        for (m, sms) in msgs {
            if let Some(reply) = convo.handle(&engine, &m, sms).await
                && let Err(e) = l.send(&reply).await
            {
                tracing::warn!(canal = LABEL, erreur = %e, "réponse écrite");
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
    /// Question annoncée, posée après la phrase secrète.
    question: Option<String>,
    /// Service de la phrase secrète (vrai : SMS) : un message d'un autre service referme la conversation.
    sms: Option<bool>,
    /// Dernière alerte d'Alfred déjà rappelée à cette conversation (voir `Engine::recent_alerts`).
    alerts_seen: u64,
}

const NO_SMS_APPROVAL: &str = "Par SMS, je ne valide rien : répondez depuis iMessage ou sur le Mac, Monsieur.";

/// Une question en suspens à poser aujourd'hui (hors heures calmes et « Ne pas déranger », une par jour au plus,
/// aucune décision en attente) ; elle est comptée comme posée.
async fn question_due(engine: &Engine) -> Option<String> {
    let s = engine.settings.read().await.clone();
    let now = chrono::Utc::now();
    let local = now.with_timezone(&s.tz());
    let h = chrono::Timelike::hour(&local) as u8;
    let (qs, qe) = (s.general.quiet_start, s.general.quiet_end);
    let quiet = if qs > qe { h >= qs || h < qe } else { h >= qs && h < qe };
    if quiet || s.alarms.silenced(now) || engine.actions.pending().await.map(|p| !p.is_empty()).unwrap_or(true) {
        return None;
    }
    let today = local.format("%Y-%m-%d").to_string();
    if engine.db.kv_get("question_ecrit").await.ok().flatten().and_then(|v| v.as_str().map(str::to_string)).as_deref() == Some(today.as_str()) {
        return None;
    }
    let q = crate::learn::questions(&engine.db).await.into_iter().next()?;
    let _ = engine.db.kv_set("question_ecrit", &serde_json::json!(today)).await;
    Some(q)
}

fn ask_note(q: &str) -> String {
    format!("[Consigne d'Akastan] Tu viens de lui poser par écrit cette question sur un savoir-faire : « {q} ». Sa réponse suit : enregistre-la avec savoir_faire__enregistrer (et retire la question).")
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

    async fn handle(&mut self, engine: &Arc<Engine>, msg: &str, sms: bool) -> Option<String> {
        let msg = msg.trim();
        if msg.is_empty() || self.locked_until.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        self.expire().await;
        // un autre service que celui de la phrase secrète : on referme, la phrase est redemandée
        if self.check.unlocked && self.sms.is_some_and(|s| s != sms) {
            if let Some((mut s, _)) = self.session.take() {
                s.close().await;
            }
            *self = Convo { locked_until: self.locked_until, ..Default::default() };
        }
        self.last = Some(Instant::now());
        if !self.check.unlocked {
            let Some(secret) = engine.vault.get(names::VOICE_PASSPHRASE) else {
                return Some("Aucune phrase secrète n'est configurée : je ne puis rien vous dire par écrit.".into());
            };
            return match self.check.hear(msg, secret.expose()) {
                Unlock::Ok => match engine.open_text_session(LABEL).await {
                    Ok(mut s) => {
                        self.sms = Some(sms);
                        // une question annoncée, s'il n'y a pas de décision en attente
                        if let Some(q) = self.question.take()
                            && engine.actions.pending().await.map(|p| p.is_empty()).unwrap_or(false)
                        {
                            s.0.note(&ask_note(&q)).await;
                            self.session = Some(s);
                            return Some(format!("Ma question, Monsieur : {}", q.split_once(" : ").map_or(q.as_str(), |(_, x)| x)));
                        }
                        self.session = Some(s);
                        // une décision attendait : elle d'abord
                        match engine.actions.pending().await {
                            Ok(p) if !p.is_empty() && sms => Some(format!("Une action attend votre accord ({}). {NO_SMS_APPROVAL}", p.len())),
                            Ok(p) if !p.is_empty() => {
                                self.proposed = true;
                                Some(format!("Une action attend votre accord : {}. Oui ou non ?", p.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(" ; ")))
                            }
                            _ => Some("Je vous écoute, Monsieur.".into()),
                        }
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
        if d.is_some() && sms {
            return Some(NO_SMS_APPROVAL.into());
        }
        if let Some(ok) = d
            && let Some(r) = engine.decider()(ok).await
        {
            self.proposed = false;
            return Some(r);
        }
        let (session, tools) = self.session.as_mut()?;
        // alertes récentes d'Alfred : « Lequel ? » par écrit trouve aussi sa réponse
        let now = chrono::Utc::now();
        let recent = engine.recent_alerts.relevant(self.alerts_seen, now).await;
        self.alerts_seen = engine.recent_alerts.last_seq();
        if !recent.is_empty() {
            tools.taint();
            session.note(&akastan_core::proactive::context_block(&recent, now)).await;
        }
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
    /// Dernier message lu (ROWID).
    cursor: i64,
    /// Monsieur a écrit en SMS en dernier : la réponse part en SMS.
    sms: bool,
}

impl Link {
    async fn open(engine: &Engine, who: &str) -> Result<Self, String> {
        if !cfg!(target_os = "macos") {
            return Err("iMessage : noyau Mac seulement".into());
        }
        // on part du dernier message existant : rien d'ancien n'est relu
        let cursor = tokio::task::spawn_blocking(imessage::max_rowid).await.map_err(|e| e.to_string())?.inspect_err(|_| {
            let _ = engine.hud.send(akastan_core::hud::HudCommand::Show(
                akastan_core::hud::Card::new("imessage-acces", akastan_core::hud::CardKind::Alert, "iMessage : accès complet au disque")
                    .meta("Activez akastand dans la fenêtre qui vient de s'ouvrir"),
            ));
            // macOS n'a pas de fenêtre de demande pour cet accès : on ouvre le bon panneau, une fois par lancement
            static OPENED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !OPENED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                let _ = std::process::Command::new("/usr/bin/open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles").spawn().map(|mut c| std::thread::spawn(move || c.wait()));
            }
        })?;
        Ok(Link { who: who.to_string(), cursor, sms: false })
    }

    async fn recv(&mut self) -> Result<Vec<(String, bool)>, String> {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let (who, cursor) = (self.who.clone(), self.cursor);
        let (last, msgs) = tokio::task::spawn_blocking(move || imessage::since(cursor, &who)).await.map_err(|e| e.to_string())??;
        self.cursor = last;
        if let Some((_, sms)) = msgs.last() {
            self.sms = *sms;
        }
        Ok(msgs)
    }

    async fn send(&self, text: &str) -> Result<(), String> {
        let cmd = akastan_core::system::SystemCommand::Message { to: self.who.clone(), body: format!("{MARK}{text}"), sms: self.sms };
        // envoi mené jusqu'au bout : l'erreur réelle de Messages remonte
        tokio::task::spawn_blocking(move || akastan_core::system::execute_checked(&cmd)).await.map_err(|e| e.to_string())?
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

    /// Messages arrivés après `cursor` dans la discussion avec `who` (sans les réponses d'Alfred) : (texte, SMS ?).
    pub fn since(cursor: i64, who: &str) -> Result<(i64, Vec<(String, bool)>), String> {
        let c = open()?;
        let mut st = c
            .prepare(
                "SELECT m.ROWID, m.text, m.attributedBody, IFNULL(ch.chat_identifier, ''), IFNULL(m.service, '') FROM message m \
                 JOIN chat_message_join j ON j.message_id = m.ROWID JOIN chat ch ON ch.ROWID = j.chat_id \
                 WHERE m.ROWID > ?1 ORDER BY m.ROWID LIMIT 50",
            )
            .map_err(denied)?;
        let rows = st
            .query_map(params![cursor], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<Vec<u8>>>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))
            .map_err(denied)?;
        let mut last = cursor;
        let mut out = Vec::new();
        for row in rows {
            let (id, text, body, chat, service) = row.map_err(denied)?;
            last = last.max(id);
            if !same_handle(&chat, who) {
                continue;
            }
            let Some(t) = text.filter(|t| !t.trim().is_empty()).or_else(|| body.as_deref().and_then(attributed_text)) else { continue };
            if t.contains(super::MARK) {
                continue;
            }
            out.push((t.replace('\u{fffc}', "").trim().to_string(), service.eq_ignore_ascii_case("SMS")));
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
