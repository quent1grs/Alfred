//! Chaîne de traitement : capteurs → nouveautés → (règles | pré-filtre | Vigile) → anti-spam → heures calmes →
//! escalade. Le silence est la règle :
//! - IGNORE : rien n'est gardé ;
//! - PASSIF : gardé dans le fil, sans bruit (Alfred en parle si Monsieur le demande) ;
//! - BRIEFING : gardé dans le fil et repris dans le résumé calme du matin ([`Pipeline::briefing_queue`]) ;
//! - URGENT : à la maison, le HUD montre la carte et Alfred la dit sur le Mac ; absent, Alfred appelle
//!   (Linphone puis OVH).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Timelike, Utc};
use chrono_tz::Tz;
use rusqlite::params;

use crate::domain::{Alert, Event, Level, PreparedAction};
use crate::error::Result;
use crate::memory::Memory;
use crate::store::{Db, new_id, now_ms};
use crate::vigile::{Vigile, prefilter};

/// Où Monsieur se trouve. Par défaut « absent » : dans le doute, mieux vaut un appel qu'une alerte
/// dite à une pièce vide.
#[derive(Clone, Default)]
pub struct Presence(Arc<AtomicBool>);

impl Presence {
    pub fn new(home: bool) -> Self {
        Self(Arc::new(AtomicBool::new(home)))
    }
    pub fn is_home(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    pub fn set(&self, home: bool) {
        self.0.store(home, Ordering::Relaxed);
    }
}

/// Diffusion finale d'une alerte.
#[async_trait]
pub trait Escalation: Send + Sync {
    /// Monsieur est à la maison : HUD + voix sur le Mac.
    async fn at_home(&self, alert: &Alert);
    /// Monsieur est absent et c'est grave : appel téléphonique.
    async fn call(&self, alert: &Alert);
    /// Fin d'appel ou de visio : les alertes mises en attente pendant l'appel, en un mini-briefing calme.
    async fn digest(&self, alerts: &[Alert]) {
        for a in alerts {
            self.at_home(a).await;
        }
    }
}

/// Monsieur est en appel ou en visio (vu par le Mac) : les alertes non critiques attendent la fin.
#[derive(Clone, Default)]
pub struct Busy(Arc<AtomicBool>);

impl Busy {
    pub fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Pendant un appel, seule une alerte de note ≥ 9 interrompt (une règle sans note compte pour 8).
pub const CALL_THROUGH_SCORE: f64 = 9.0;
/// Alertes gardées pendant un appel, au plus.
const HELD_MAX: usize = 10;

pub struct Pipeline {
    db: Db,
    memory: Memory,
    vigile: Vigile,
    escalation: Arc<dyn Escalation>,
    presence: Presence,
    /// Réglages partagés du profil : heures calmes et fuseau lus à chaque alerte (un changement s'applique tout
    /// de suite, sans recréer le pipeline).
    settings: Arc<tokio::sync::RwLock<crate::settings::Settings>>,
    /// Réveille le modèle local juste avant que le Vigile ait vraiment à trier (après le tri des doublons).
    wake: Option<Wake>,
    busy: Busy,
    /// Alertes mises en attente pendant un appel.
    held: std::sync::Mutex<Vec<Alert>>,
    /// Invités des réunions du jour (corrélation) : un mail de l'un d'eux pèse plus.
    met: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Contacts clés, déduits du comportement de Monsieur (voir [`crate::people`]).
    keys: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Événements que le Vigile n'a pas pu juger (modèle local absent) : rejugés par [`Pipeline::retry_unjudged`],
    /// avec l'heure du premier essai. Ils restent « non vus » en base : un redémarrage les reprend au relevé.
    unjudged: std::sync::Mutex<Vec<(Event, DateTime<Utc>)>>,
    /// Au-delà, un événement toujours pas jugé est classé PASSIF (repli), pour ne pas attendre indéfiniment.
    retry_for: chrono::Duration,
}

/// Durée pendant laquelle un événement non jugé attend le retour du Vigile.
pub const RETRY_FOR_HOURS: i64 = 6;

pub type Wake = Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send + Sync>;

impl Pipeline {
    pub fn new(db: Db, memory: Memory, vigile: Vigile, escalation: Arc<dyn Escalation>, presence: Presence, settings: Arc<tokio::sync::RwLock<crate::settings::Settings>>) -> Self {
        Self { db, memory, vigile, escalation, presence, settings, wake: None, unjudged: Default::default(), retry_for: chrono::Duration::hours(RETRY_FOR_HOURS), busy: Busy::default(), held: Default::default(), met: Default::default(), keys: Default::default() }
    }

    pub fn with_wake(mut self, wake: Wake) -> Self {
        self.wake = Some(wake);
        self
    }

    #[cfg(test)]
    fn with_retry_for(mut self, d: chrono::Duration) -> Self {
        self.retry_for = d;
        self
    }

    /// Événements en attente du Vigile.
    pub fn unjudged(&self) -> usize {
        self.unjudged.lock().unwrap().len()
    }

    /// Rejuge les événements que le Vigile n'a pas pu juger (appelé régulièrement par le moteur ; rien à faire,
    /// et aucun réveil du modèle, si la file est vide).
    pub async fn retry_unjudged(&self) -> Result<Vec<Alert>> {
        let events: Vec<Event> = self.unjudged.lock().unwrap().iter().map(|(e, _)| e.clone()).collect();
        if events.is_empty() {
            return Ok(vec![]);
        }
        tracing::info!(nombre = events.len(), "Vigile : nouvel essai des événements non jugés");
        self.ingest(events).await
    }

    /// Sépare les événements jugés (ou en repli après `retry_for`) de ceux à remettre en attente ; rend aussi
    /// les empreintes à « dé-voir ».
    fn hold_unjudged(&self, judged: Vec<Event>, decisions: &std::collections::HashMap<String, crate::vigile::Decision>, now: DateTime<Utc>) -> (Vec<Event>, Vec<String>) {
        let mut waiting = self.unjudged.lock().unwrap();
        let (mut keep, mut again) = (Vec::new(), Vec::new());
        for e in judged {
            let fp = e.fingerprint();
            let first = waiting.iter().position(|(w, _)| w.fingerprint() == fp).map(|i| waiting.remove(i).1).unwrap_or(now);
            if decisions.get(&fp).is_none_or(|d| d.fallback) && now - first < self.retry_for {
                again.push(fp);
                waiting.push((e, first));
            } else {
                keep.push(e);
            }
        }
        waiting.truncate(500);
        (keep, again)
    }

    /// Traite un lot d'événements ; renvoie les alertes diffusées.
    pub async fn ingest(&self, events: Vec<Event>) -> Result<Vec<Alert>> {
        let new = self.memory.filter_new(events).await?;
        if new.is_empty() {
            return Ok(vec![]);
        }
        // pré-filtre déterministe : le bruit évident (rendez-vous lointain ou récurrent sans préparation) ne va pas
        // jusqu'au modèle ; les niveaux imposés par une règle ne lui coûtent rien non plus
        let now = Utc::now();
        // confirmations de réservation : extraites par le modèle local et gardées pour la corrélation
        for e in new.iter().filter(|e| e.source == "gmail" && crate::correlate::looks_like_booking(&e.title, &e.body)) {
            if let Some(w) = &self.wake {
                w().await;
            }
            if let Some(r) = self.vigile.extract_reservation(e).await
                && let Err(err) = crate::correlate::save(&self.db, &r).await
            {
                tracing::warn!(erreur = %err, "réservation non gardée");
            }
        }
        // factures : rapprochées des prélèvements prévus sur le compte (dernier relevé bancaire gardé)
        let mut bills: std::collections::HashMap<String, (crate::correlate::Invoice, Option<String>)> = std::collections::HashMap::new();
        let invoices: Vec<&Event> = new.iter().filter(|e| e.source == "gmail" && !e.bulk && e.hints.get("facture").and_then(|v| v.as_str()) == Some("oui")).collect();
        if !invoices.is_empty() {
            let upcoming: Vec<crate::finance::Upcoming> = self
                .db
                .kv_get("bank:projections")
                .await
                .ok()
                .flatten()
                .and_then(|v| serde_json::from_value::<Vec<crate::finance::Projection>>(v).ok())
                .map(|ps| ps.into_iter().flat_map(|p| p.upcoming).collect())
                .unwrap_or_default();
            for e in invoices {
                if let Some(w) = &self.wake {
                    w().await;
                }
                if let Some(inv) = self.vigile.extract_invoice(e).await {
                    let debit = crate::correlate::debit_for(&inv, &upcoming).map(|u| u.date.format("%d/%m").to_string());
                    bills.insert(e.fingerprint(), (inv, debit));
                }
            }
        }
        let met = self.met.lock().unwrap().clone();
        let keys = self.keys.lock().unwrap().clone();
        let new = new.into_iter().map(|mut e| {
            if let Some((inv, debit)) = bills.get(&e.fingerprint()) {
                match debit {
                    Some(d) => {
                        e.hints.insert("prelevement_prevu".into(), serde_json::json!(format!("le {d}")));
                    }
                    None => {
                        let due = inv.due.map(|d| d.format("%d/%m").to_string()).unwrap_or_else(|| "inconnue".into());
                        e.hints.insert("a_payer".into(), serde_json::json!(format!("{:.2} € à {}, échéance {due}", inv.amount, inv.creditor)));
                    }
                }
            }
            // mail d'une personne vue aujourd'hui en réunion
            if e.source == "gmail"
                && let Some(from) = e.hints.get("from").and_then(|v| v.as_str())
                && met.contains(&crate::correlate::address(from))
            {
                e.hints.insert("vu_aujourdhui".into(), serde_json::json!(true));
            }
            if e.source == "gmail"
                && let Some(from) = e.hints.get("from").and_then(|v| v.as_str())
                && keys.contains(&crate::correlate::address(from))
            {
                e.hints.insert("contact_cle".into(), serde_json::json!(true));
            }
            if e.forced.is_none() {
                e.forced = prefilter(&e, now);
            }
            e
        });
        let (forced, judged): (Vec<_>, Vec<_>) = new.partition(|e| e.forced.is_some());
        let decisions = if judged.is_empty() {
            Default::default()
        } else {
            if let Some(w) = &self.wake {
                w().await;
            }
            let rules = self.memory.rules().await.unwrap_or_default();
            self.vigile.decide(&judged, &self.memory.context(20).await?, &rules).await
        };
        // non jugés (Vigile absent) : remis en attente au lieu d'être classés PASSIF pour toujours ; repli
        // seulement après `retry_for`
        let (judged, again) = self.hold_unjudged(judged, &decisions, now);
        if !again.is_empty() {
            tracing::info!(nombre = again.len(), "Vigile indisponible : événements remis en attente");
            self.memory.unsee(again).await?;
        }
        let mut out = Vec::new();
        for e in forced.iter().chain(judged.iter()) {
            let (level, reason) = match &e.forced {
                Some(f) => (f.level, f.reason.clone()),
                None => decisions.get(&e.fingerprint()).map(|d| (d.level, d.reason.clone())).unwrap_or((Level::Passive, "repli".into())),
            };
            // le titre reste l'objet réel : le modèle ne décide que du niveau
            let mut a = Alert::new(e.topic_key(), level, e.source.clone(), e.title.clone(), e.body.chars().take(2000).collect::<String>());
            a.sensitivity = e.sensitivity;
            a.reason = reason;
            a.public_title = e.public_title.clone();
            // signaux de la source (expéditeur, montant, échéance…) pour la conversation qui suivra l'alerte
            let mut details = serde_json::Value::Object(e.hints.clone());
            if let Some(d) = e.deadline {
                details["echeance"] = serde_json::json!(d.to_rfc3339());
            }
            details["survenu"] = serde_json::json!(e.occurred_at.to_rfc3339());
            a.details = details;
            a.score = e.forced.is_none().then(|| decisions.get(&e.fingerprint()).map(|d| d.score)).flatten();
            a.prepared = e.prepared.clone();
            // type d'alerte que Monsieur laisse passer depuis trois fois : un cran plus bas
            if crate::indifference::tired(&self.db, &crate::indifference::kind_of(&a)).await {
                crate::indifference::soften(&mut a);
            }
            // mail qui demande une action, assez important pour déranger : la réponse est déjà rédigée
            if let Some(d) = decisions.get(&e.fingerprint())
                && e.forced.is_none()
                && level == Level::Urgent
                && d.action_now
                && !d.suspicious
            {
                a.prepared = self.prepare_action(e).await;
            }
            if e.forced.is_some() {
                a.origin = "rule".into();
            }
            if self.emit(a.clone(), None).await? > Level::Ignore {
                out.push(a);
            }
        }
        Ok(out)
    }

    /// Contacts clés (recalculés chaque nuit).
    pub fn set_key_contacts(&self, keys: std::collections::HashSet<String>) {
        *self.keys.lock().unwrap() = keys;
    }

    /// Invités des réunions du jour (tenu à jour par la corrélation).
    pub fn set_met_today(&self, met: std::collections::HashSet<String>) {
        *self.met.lock().unwrap() = met;
    }

    /// Ce qu'appelle un mail, prêt à valider (rien ne part sans l'accord de Monsieur) : réponse, rendez-vous ou
    /// rappel. Un paiement n'est jamais préparé pour être exécuté.
    async fn prepare_action(&self, e: &Event) -> Option<PreparedAction> {
        if e.source != "gmail" || e.bulk {
            return None;
        }
        let to = e.hints.get("from")?.as_str()?.to_string();
        let who = to.split('<').next().unwrap_or(&to).trim().trim_matches('"').to_string();
        let who = if who.is_empty() { to.clone() } else { who };
        Some(match self.vigile.draft_action(e).await? {
            crate::vigile::Draft::Reply(body) => {
                let subject = if e.title.to_lowercase().starts_with("re:") { e.title.clone() } else { format!("Re: {}", e.title) };
                PreparedAction {
                    action: "gmail.send".into(),
                    params: serde_json::json!({"to": to, "subject": subject, "body": body, "reply_to_message_id": e.external_id}),
                    summary: format!("Répondre à {who}"),
                    detail: body,
                }
            }
            crate::vigile::Draft::Event { title, start, end } => {
                let mut p = serde_json::json!({"titre": title, "debut": start, "notes": format!("D'après le mail de {who} : « {} »", e.title.chars().take(120).collect::<String>())});
                if let Some(f) = end {
                    p["fin"] = f.into();
                }
                let when = chrono::DateTime::parse_from_rfc3339(&start).map(|d| d.format("%d/%m à %H:%M").to_string()).unwrap_or_default();
                PreparedAction { action: "calendar.ajouter".into(), params: p, summary: format!("Ajouter « {title} » le {when}"), detail: String::new() }
            }
            crate::vigile::Draft::Reminder { text, at } => {
                let when = chrono::DateTime::parse_from_rfc3339(&at).map(|d| d.format("%d/%m à %H:%M").to_string()).unwrap_or_default();
                PreparedAction { action: "rappel.ajouter".into(), params: serde_json::json!({"texte": text, "quand": at}), summary: format!("Me rappeler « {text} » le {when}"), detail: String::new() }
            }
        })
    }

    /// Anti-spam, heures calmes, puis escalade selon la présence.
    pub async fn emit(&self, alert: Alert, now: Option<DateTime<Utc>>) -> Result<Level> {
        let level = self.memory.gate(&alert, now).await?;
        let level = self.quiet_hours(level, now.unwrap_or_else(Utc::now)).await;
        if level == Level::Ignore {
            return Ok(level);
        }
        let mut a = alert;
        a.level = level;
        self.store_feed(&a).await?;
        match (level, self.presence.is_home()) {
            // gardés dans le fil : PASSIF si Monsieur demande, BRIEFING au résumé du matin ; aucune notification
            (Level::Passive | Level::Briefing, _) => {}
            // en appel ou en visio : une alerte non critique attend la fin (mini-briefing)
            (Level::Urgent, true) if self.busy.get() && a.score.unwrap_or(8.0) < CALL_THROUGH_SCORE => {
                let mut held = self.held.lock().unwrap();
                held.retain(|h| h.topic != a.topic);
                held.push(a);
                let n = held.len();
                if n > HELD_MAX {
                    held.drain(..n - HELD_MAX);
                }
                tracing::info!(attente = held.len(), "alerte gardée pendant l'appel");
            }
            (Level::Urgent, true) => self.escalation.at_home(&a).await,
            (Level::Urgent, false) => self.escalation.call(&a).await,
            (Level::Ignore, _) => unreachable!(),
        }
        Ok(level)
    }

    async fn store_feed(&self, a: &Alert) -> Result<()> {
        record_feed(&self.db, a).await
    }

    /// Pendant les heures calmes, un URGENT devient BRIEFING : personne n'est réveillé la nuit pour une alerte
    /// (découvert, mail, veille), qui attend le résumé du matin. Les alarmes et les appels demandés par Monsieur ne
    /// passent pas par ici et sonnent toujours.
    pub async fn quiet_hours(&self, level: Level, now: DateTime<Utc>) -> Level {
        let (start, end, tz) = {
            let s = self.settings.read().await;
            (s.general.quiet_start, s.general.quiet_end, s.tz())
        };
        Self::quiet_level(level, now, tz, start, end)
    }

    /// Niveau après les heures calmes `start`–`end` (heures locales dans `tz`, à cheval sur minuit si
    /// `start > end`).
    fn quiet_level(level: Level, now: DateTime<Utc>, tz: Tz, start: u8, end: u8) -> Level {
        let h = now.with_timezone(&tz).hour() as u8;
        let quiet = if start > end { h >= start || h < end } else { h >= start && h < end };
        match level {
            Level::Urgent if quiet => Level::Briefing,
            l => l,
        }
    }

    /// Début ou fin d'un appel (déjà lissé par l'appelant). À la fin, les alertes gardées sont dites en un
    /// mini-briefing si Monsieur est là ; sinon elles restent dans le fil.
    pub async fn set_busy(&self, busy: bool) {
        self.busy.0.store(busy, Ordering::Relaxed);
        if busy {
            return;
        }
        let held = std::mem::take(&mut *self.held.lock().unwrap());
        if !held.is_empty() && self.presence.is_home() {
            self.escalation.digest(&held).await;
        }
    }

    /// Points mis de côté pour le résumé calme (BRIEFING), depuis le dernier résumé (36 h au plus), un par sujet.
    pub async fn briefing_queue(&self) -> Result<Vec<serde_json::Value>> {
        let since = self.db.kv_get("briefing_last").await?.and_then(|v| v.as_i64()).unwrap_or(0).max(now_ms() - 36 * 3_600_000);
        self.db
            .call(move |c| {
                let mut st = c.prepare(
                    "SELECT source, title, reason FROM feed WHERE level = ?1 AND created_at > ?2 AND dismissed = 0
                     GROUP BY topic ORDER BY MAX(created_at) DESC LIMIT 12",
                )?;
                let rows = st
                    .query_map(params![Level::Briefing as i64, since], |r| {
                        Ok(serde_json::json!({"source": r.get::<_, String>(0)?, "titre": r.get::<_, String>(1)?, "a_dire": r.get::<_, String>(2)?}))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    /// Le résumé a été fait : ces points ne seront plus repris.
    pub async fn briefing_done(&self) -> Result<()> {
        self.db.kv_set("briefing_last", &serde_json::json!(now_ms())).await
    }

    /// Monsieur juge une alerte « pas pertinente » : une règle personnelle est retenue (le Vigile la lira), le sujet
    /// est acquitté. `rule` : la règle déjà formulée (par la conversation) ; sinon le Vigile l'écrit. Rend la règle.
    pub async fn not_relevant(&self, topic: &str, rule: Option<String>) -> Result<String> {
        let rule = match rule.filter(|r| !r.trim().is_empty()) {
            Some(r) => r,
            None => {
                let (source, title, reason) = self.memory.feed_entry(topic).await?.unwrap_or_default();
                self.vigile.learn_rule(&source, &title, &reason).await
            }
        };
        self.memory.add_rule(&rule).await?;
        self.memory.ack(topic).await?;
        tracing::info!(sujet = %topic, regle = %rule, "Vigile : règle personnelle retenue");
        Ok(rule)
    }
}

/// Inscrit une alerte dans le fil (consulté par le briefing et la conversation).
pub async fn record_feed(db: &Db, a: &Alert) -> Result<()> {
    let (topic, level, source, title, body, reason) =
        (a.topic.clone(), a.level as i64, a.source.clone(), a.title.clone(), a.body.clone(), a.reason.clone());
    db.call(move |c| {
        c.execute(
            "INSERT INTO feed (id, topic, level, source, title, body, reason, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![new_id(), topic, level, source, title, body, reason, now_ms()],
        )?;
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Backend, Reply, Request, Router};
    use crate::memory::Cooldowns;
    use chrono::TimeZone;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Rec(Mutex<Vec<String>>);
    #[async_trait]
    impl Escalation for Rec {
        async fn at_home(&self, a: &Alert) {
            self.0.lock().unwrap().push(format!("home:{}", a.title));
        }
        async fn call(&self, a: &Alert) {
            self.0.lock().unwrap().push(format!("call:{}", a.title));
        }
    }
    struct Down;
    #[async_trait]
    impl Backend for Down {
        async fn chat(&self, _: Request) -> Result<Reply> {
            Err(crate::error::Error::Llm("hors ligne".into()))
        }
    }

    fn pipeline(home: bool, quiet: (u8, u8)) -> (Pipeline, Arc<Rec>) {
        let (p, rec, _) = pipeline_with(home, quiet);
        (p, rec)
    }

    fn pipeline_with(home: bool, quiet: (u8, u8)) -> (Pipeline, Arc<Rec>, Arc<tokio::sync::RwLock<crate::settings::Settings>>) {
        let mut s = crate::settings::Settings::default();
        s.general.timezone = "Europe/Paris".into();
        (s.general.quiet_start, s.general.quiet_end) = quiet;
        let settings = Arc::new(tokio::sync::RwLock::new(s));
        let db = Db::memory().unwrap();
        let rec = Arc::new(Rec::default());
        let router = Arc::new(Router::new(Arc::new(Down), None, Default::default()));
        let p = Pipeline::new(
            db.clone(),
            Memory::new(db, Cooldowns::default()),
            Vigile::new(router, None),
            rec.clone(),
            Presence::new(home),
            settings.clone(),
        );
        (p, rec, settings)
    }

    #[tokio::test]
    async fn local_model_woken_only_for_new_events() {
        let (p, _) = pipeline(true, (0, 0));
        let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let w = woken.clone();
        let p = p.with_wake(Arc::new(move || {
            w.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Box::pin(async { true })
        }));
        let p = p.with_retry_for(chrono::Duration::zero()); // Vigile hors ligne : repli tout de suite
        let ev = || Event::new("calendar", "agenda", "rdv-1", "Dentiste");
        p.ingest(vec![ev()]).await.unwrap();
        assert_eq!(woken.load(std::sync::atomic::Ordering::Relaxed), 1);
        // le même événement au relevé suivant : déjà vu, le modèle n'est pas réveillé
        p.ingest(vec![ev()]).await.unwrap();
        assert_eq!(woken.load(std::sync::atomic::Ordering::Relaxed), 1);
        // une règle décide seule : pas de modèle non plus
        p.ingest(vec![Event::new("bank", "treasury", "t", "Découvert").force(Level::Briefing, "rule:treasury")]).await.unwrap();
        assert_eq!(woken.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn routes_by_presence() {
        let (p, rec) = pipeline(false, (0, 0)); // pas d'heures calmes : test indépendant de l'heure
        let call = Event::new("bank", "treasury", "a", "Découvert").force(Level::Urgent, "rule:treasury");
        let notify = Event::new("gmail", "mail", "b", "Contrat à signer").force(Level::Briefing, "rule:test");
        p.ingest(vec![call, notify]).await.unwrap();
        let got = rec.0.lock().unwrap().clone();
        assert!(got.contains(&"call:Découvert".to_string()));
        assert!(!got.iter().any(|g| g.contains("Contrat"))); // BRIEFING : attend le résumé du matin
        p.presence.set(true);
        let n2 = Event::new("gmail", "mail", "c", "Réponse attendue").force(Level::Briefing, "rule:test");
        let u = Event::new("calendar", "conflict", "d", "Conflit").force(Level::Urgent, "rule:test");
        p.ingest(vec![n2, u]).await.unwrap();
        let got = rec.0.lock().unwrap().clone();
        assert!(!got.iter().any(|g| g.contains("Réponse attendue"))); // même à la maison, aucune interruption
        assert!(got.contains(&"home:Conflit".to_string()));
        // le résumé du matin reprend le BRIEFING, une seule fois
        let q = p.briefing_queue().await.unwrap();
        assert!(q.iter().any(|x| x["titre"] == "Réponse attendue") && q.iter().any(|x| x["titre"] == "Contrat à signer"));
        p.briefing_done().await.unwrap();
        assert!(p.briefing_queue().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn non_critical_alerts_wait_for_the_end_of_a_call() {
        let (p, rec) = pipeline(true, (0, 0));
        p.set_busy(true).await;
        let minor = Event::new("calendar", "conflict", "a", "Conflit").force(Level::Urgent, "rule:test");
        p.ingest(vec![minor]).await.unwrap();
        let mut critical = Alert::new("bank:treasury:x", Level::Urgent, "bank", "Découvert imminent", "");
        critical.score = Some(9.5);
        p.emit(critical, None).await.unwrap();
        let got = rec.0.lock().unwrap().clone();
        assert_eq!(got, vec!["home:Découvert imminent".to_string()]); // seule l'alerte critique passe
        p.set_busy(false).await;
        assert!(rec.0.lock().unwrap().contains(&"home:Conflit".to_string())); // dite à la fin de l'appel
        assert!(p.held.lock().unwrap().is_empty());
    }

    /// Heures calmes changées dans les réglages : appliquées dès l'alerte suivante, même pipeline.
    #[tokio::test]
    async fn quiet_hours_follow_settings_live() {
        let (p, _, settings) = pipeline_with(true, (23, 7));
        let lunch = Utc.with_ymd_and_hms(2026, 11, 26, 12, 30, 0).unwrap(); // 13 h 30 à Paris
        assert_eq!(p.quiet_hours(Level::Urgent, lunch).await, Level::Urgent);
        {
            let mut s = settings.write().await;
            (s.general.quiet_start, s.general.quiet_end) = (13, 15); // sieste
        }
        assert_eq!(p.quiet_hours(Level::Urgent, lunch).await, Level::Briefing);
        settings.write().await.general.timezone = "America/New_York".into(); // 7 h 30 là-bas
        assert_eq!(p.quiet_hours(Level::Urgent, lunch).await, Level::Urgent);
    }

    #[tokio::test]
    async fn quiet_hours_and_fallback() {
        let (p, _) = pipeline(true, (23, 7));
        let night = Utc.with_ymd_and_hms(2026, 11, 26, 23, 30, 0).unwrap(); // 0 h 30 à Paris
        assert_eq!(p.quiet_hours(Level::Briefing, night).await, Level::Briefing);
        assert_eq!(p.quiet_hours(Level::Urgent, night).await, Level::Briefing); // jamais réveillé par une alerte
        let noon_call = Utc.with_ymd_and_hms(2026, 11, 26, 11, 0, 0).unwrap();
        assert_eq!(p.quiet_hours(Level::Urgent, noon_call).await, Level::Urgent);
        let noon = Utc.with_ymd_and_hms(2026, 11, 26, 11, 0, 0).unwrap();
        assert_eq!(p.quiet_hours(Level::Briefing, noon).await, Level::Briefing);
        // Vigile hors ligne au-delà du délai d'attente : PASSIF, jamais de dérangement
        let p = p.with_retry_for(chrono::Duration::zero());
        let out = p.ingest(vec![Event::new("gmail", "mail", "x", "Bonjour")]).await.unwrap();
        assert_eq!(out[0].level, Level::Passive);
    }

    /// Vigile absent : le mail n'est ni classé PASSIF ni marqué vu ; il attend, et un relevé suivant le reprend.
    #[tokio::test]
    async fn unjudged_events_wait_for_the_vigile() {
        let (p, _) = pipeline(true, (0, 0));
        let mail = || Event::new("gmail", "mail", "m-1", "Urgent : signature du bail avant midi");
        assert!(p.ingest(vec![mail()]).await.unwrap().is_empty(), "rien de diffusé tant qu'il n'est pas jugé");
        assert_eq!(p.unjudged(), 1);
        // pas marqué vu : le même mail revient au relevé suivant (redémarrage compris), sans doublon en attente
        assert_eq!(p.memory.filter_new(vec![mail()]).await.unwrap().len(), 1);
        p.memory.unsee(vec![mail().fingerprint()]).await.unwrap();
        assert!(p.retry_unjudged().await.unwrap().is_empty());
        assert_eq!(p.unjudged(), 1);
        // au-delà du délai : repli PASSIF, la file se vide
        let p = p.with_retry_for(chrono::Duration::zero());
        let out = p.retry_unjudged().await.unwrap();
        assert_eq!((out.len(), out[0].level, p.unjudged()), (1, Level::Passive, 0));
        assert!(p.memory.filter_new(vec![mail()]).await.unwrap().is_empty(), "jugé (repli) : vu pour de bon");
    }
}
