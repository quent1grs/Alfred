//! Chaîne de traitement : capteurs → nouveautés → (règles | Vigile) → anti-spam → heures calmes → escalade.
//!
//! L'escalade dépend de la présence de Monsieur :
//! - à la maison : le HUD montre la carte et Alfred la dit sur le Mac (NOTIFY et CALL) ;
//! - absent : un CALL déclenche l'appel téléphonique (Linphone puis OVH) ; un NOTIFY attend son retour
//!   ou le débrief du soir. DASHBOARD reste dans le fil, pour le briefing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Timelike, Utc};
use chrono_tz::Tz;
use rusqlite::params;

use crate::domain::{Alert, Event, Level};
use crate::error::Result;
use crate::memory::Memory;
use crate::store::{Db, new_id, now_ms};
use crate::vigile::Vigile;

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
}

pub struct Pipeline {
    db: Db,
    memory: Memory,
    vigile: Vigile,
    escalation: Arc<dyn Escalation>,
    presence: Presence,
    tz: Tz,
    quiet: (u8, u8),
    /// Réveille le modèle local juste avant que le Vigile ait vraiment à trier (après le tri des doublons).
    wake: Option<Wake>,
}

pub type Wake = Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send + Sync>;

impl Pipeline {
    pub fn new(db: Db, memory: Memory, vigile: Vigile, escalation: Arc<dyn Escalation>, presence: Presence, tz: Tz, quiet: (u8, u8)) -> Self {
        Self { db, memory, vigile, escalation, presence, tz, quiet, wake: None }
    }

    pub fn with_wake(mut self, wake: Wake) -> Self {
        self.wake = Some(wake);
        self
    }

    /// Traite un lot d'événements ; renvoie les alertes diffusées.
    pub async fn ingest(&self, events: Vec<Event>) -> Result<Vec<Alert>> {
        let new = self.memory.filter_new(events).await?;
        if new.is_empty() {
            return Ok(vec![]);
        }
        // les niveaux imposés par une règle ne coûtent aucun appel au modèle
        let (forced, judged): (Vec<_>, Vec<_>) = new.into_iter().partition(|e| e.forced.is_some());
        let decisions = if judged.is_empty() {
            Default::default()
        } else {
            if let Some(w) = &self.wake {
                w().await;
            }
            self.vigile.decide(&judged, &self.memory.context(20).await?).await
        };
        let mut out = Vec::new();
        for e in forced.iter().chain(judged.iter()) {
            let (level, reason) = match &e.forced {
                Some(f) => (f.level, f.reason.clone()),
                None => decisions.get(&e.fingerprint()).map(|d| (d.level, d.reason.clone())).unwrap_or((Level::Dashboard, "repli".into())),
            };
            // le titre reste l'objet réel : le modèle ne décide que du niveau
            let mut a = Alert::new(e.topic_key(), level, e.source.clone(), e.title.clone(), e.body.chars().take(2000).collect::<String>());
            a.sensitivity = e.sensitivity;
            a.reason = reason;
            a.public_title = e.public_title.clone();
            if e.forced.is_some() {
                a.origin = "rule".into();
            }
            if self.emit(a.clone(), None).await? > Level::Silence {
                out.push(a);
            }
        }
        Ok(out)
    }

    /// Anti-spam, heures calmes, puis escalade selon la présence.
    pub async fn emit(&self, alert: Alert, now: Option<DateTime<Utc>>) -> Result<Level> {
        let level = self.memory.gate(&alert, now).await?;
        let level = self.quiet_hours(level, now.unwrap_or_else(Utc::now));
        if level == Level::Silence {
            return Ok(level);
        }
        let mut a = alert;
        a.level = level;
        self.store_feed(&a).await?;
        match (level, self.presence.is_home()) {
            (Level::Dashboard, _) => {}
            (Level::Notify | Level::Call, true) => self.escalation.at_home(&a).await,
            (Level::Call, false) => self.escalation.call(&a).await,
            (Level::Notify, false) => {} // attend le retour ou le débrief : rien n'est perdu (fil)
            (Level::Silence, _) => unreachable!(),
        }
        Ok(level)
    }

    async fn store_feed(&self, a: &Alert) -> Result<()> {
        let (topic, level, source, title, body, reason) =
            (a.topic.clone(), a.level as i64, a.source.clone(), a.title.clone(), a.body.clone(), a.reason.clone());
        self.db
            .call(move |c| {
                c.execute(
                    "INSERT INTO feed (id, topic, level, source, title, body, reason, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![new_id(), topic, level, source, title, body, reason, now_ms()],
                )?;
                Ok(())
            })
            .await
    }

    /// Pendant les heures calmes, un NOTIFY devient DASHBOARD et un CALL devient NOTIFY : personne n'est réveillé
    /// la nuit pour une alerte (découvert, mail, veille), qui attend le retour ou le débrief. Les alarmes et les
    /// appels demandés par Monsieur ne passent pas par ici et sonnent toujours.
    pub fn quiet_hours(&self, level: Level, now: DateTime<Utc>) -> Level {
        let (start, end) = self.quiet;
        let h = now.with_timezone(&self.tz).hour() as u8;
        let quiet = if start > end { h >= start || h < end } else { h >= start && h < end };
        match level {
            Level::Notify if quiet => Level::Dashboard,
            Level::Call if quiet => Level::Notify,
            l => l,
        }
    }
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
        let db = Db::memory().unwrap();
        let rec = Arc::new(Rec::default());
        let router = Arc::new(Router::new(Arc::new(Down), None, Default::default()));
        let p = Pipeline::new(
            db.clone(),
            Memory::new(db, Cooldowns::default()),
            Vigile::new(router, None),
            rec.clone(),
            Presence::new(home),
            chrono_tz::Europe::Paris,
            quiet,
        );
        (p, rec)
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
        let ev = || Event::new("calendar", "agenda", "rdv-1", "Dentiste");
        p.ingest(vec![ev()]).await.unwrap();
        assert_eq!(woken.load(std::sync::atomic::Ordering::Relaxed), 1);
        // le même événement au relevé suivant : déjà vu, le modèle n'est pas réveillé
        p.ingest(vec![ev()]).await.unwrap();
        assert_eq!(woken.load(std::sync::atomic::Ordering::Relaxed), 1);
        // une règle décide seule : pas de modèle non plus
        p.ingest(vec![Event::new("bank", "treasury", "t", "Découvert").force(Level::Notify, "rule:treasury")]).await.unwrap();
        assert_eq!(woken.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn routes_by_presence() {
        let (p, rec) = pipeline(false, (0, 0)); // pas d'heures calmes : test indépendant de l'heure
        let call = Event::new("bank", "treasury", "a", "Découvert").force(Level::Call, "rule:treasury");
        let notify = Event::new("gmail", "mail", "b", "Contrat à signer").force(Level::Notify, "rule:test");
        p.ingest(vec![call, notify]).await.unwrap();
        let got = rec.0.lock().unwrap().clone();
        assert!(got.contains(&"call:Découvert".to_string()));
        assert!(!got.iter().any(|g| g.contains("Contrat"))); // absent : le NOTIFY attend
        p.presence.set(true);
        let n2 = Event::new("gmail", "mail", "c", "Réponse attendue").force(Level::Notify, "rule:test");
        p.ingest(vec![n2]).await.unwrap();
        assert!(rec.0.lock().unwrap().contains(&"home:Réponse attendue".to_string()));
    }

    #[tokio::test]
    async fn quiet_hours_and_fallback() {
        let (p, _) = pipeline(true, (23, 7));
        let night = Utc.with_ymd_and_hms(2026, 11, 26, 23, 30, 0).unwrap(); // 0 h 30 à Paris
        assert_eq!(p.quiet_hours(Level::Notify, night), Level::Dashboard);
        assert_eq!(p.quiet_hours(Level::Call, night), Level::Notify); // jamais réveillé par une alerte
        let noon_call = Utc.with_ymd_and_hms(2026, 11, 26, 11, 0, 0).unwrap();
        assert_eq!(p.quiet_hours(Level::Call, noon_call), Level::Call);
        let noon = Utc.with_ymd_and_hms(2026, 11, 26, 11, 0, 0).unwrap();
        assert_eq!(p.quiet_hours(Level::Notify, noon), Level::Notify);
        // Vigile hors ligne : DASHBOARD, jamais de dérangement
        let out = p.ingest(vec![Event::new("gmail", "mail", "x", "Bonjour")]).await.unwrap();
        assert_eq!(out[0].level, Level::Dashboard);
    }
}
