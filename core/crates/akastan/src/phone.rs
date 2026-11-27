//! Alfred au téléphone, quand Monsieur n'est pas à la maison : Linphone (HD) d'abord ; sans réponse, ligne OVH
//! vers le portable. Rien de personnel avant la phrase secrète (vérifiée en local) ; débrief quotidien.

use std::sync::Arc;
use std::time::Duration;

use akastan_core::domain::Alert;
use akastan_core::scheduler::next_daily;
use akastan_core::secrets::{Vault, names};
use akastan_core::settings::Settings;
use akastan_core::store::Db;
use chrono::Utc;
use tokio::sync::{Mutex, RwLock};

use crate::engine::Engine;

pub struct Phone {
    settings: Arc<RwLock<Settings>>,
    vault: Vault,
    db: Db,
    busy: Mutex<()>,
    engine: std::sync::OnceLock<std::sync::Weak<Engine>>,
}

impl Phone {
    pub fn new(settings: Arc<RwLock<Settings>>, vault: Vault, db: Db) -> Self {
        Self { settings, vault, db, busy: Mutex::new(()), engine: std::sync::OnceLock::new() }
    }

    /// Lignes configurées, dans l'ordre d'essai.
    pub async fn lines(&self) -> Vec<akastan_voice::sip::Line> {
        let s = self.settings.read().await;
        let mut out = Vec::new();
        if !s.phone.linphone_to.trim().is_empty() {
            out.push(akastan_voice::sip::Line::linphone(&s.phone.linphone_to));
        }
        if let (Some(pw), false) = (self.vault.get(names::OVH_SIP_PASSWORD), s.phone.ovh_login.is_empty() || s.phone.ovh_domain.is_empty() || s.phone.mobile_to.is_empty()) {
            out.push(akastan_voice::sip::Line::ovh(&s.phone.ovh_login, pw, &s.phone.ovh_domain, &s.phone.ovh_proxy, &s.phone.mobile_to));
        }
        out
    }

    /// Alerte grave pendant l'absence de Monsieur : appel.
    pub async fn alert(&self, alert: Alert) {
        self.alert_on(alert, None).await;
    }

    /// Comme `alert`, en limitant éventuellement à une ligne (`linphone` ou `ovh`) : appel de test.
    pub async fn alert_on(&self, alert: Alert, only: Option<&str>) {
        let Ok(_g) = self.busy.try_lock() else {
            tracing::info!("appel déjà en cours : alerte gardée pour la suite");
            return;
        };
        let mut lines = self.lines().await;
        if let Some(name) = only {
            lines.retain(|l| l.name == name);
        }
        if lines.is_empty() {
            tracing::warn!("aucune ligne téléphonique configurée (Réglages > Téléphone)");
            return;
        }
        if let Err(e) = crate::call::run(self, lines, alert).await {
            tracing::warn!(erreur = %e, "appel");
        }
    }

    pub fn set_engine(&self, e: &Arc<Engine>) {
        let _ = self.engine.set(Arc::downgrade(e));
    }
    pub fn engine(&self) -> Option<Arc<Engine>> {
        self.engine.get().and_then(std::sync::Weak::upgrade)
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }
    pub fn settings(&self) -> &Arc<RwLock<Settings>> {
        &self.settings
    }
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Débrief quotidien à l'heure choisie, uniquement si Monsieur n'est pas à la maison.
    pub async fn debrief_loop(self: Arc<Self>, engine: Arc<Engine>) {
        loop {
            let (time, tz) = {
                let s = self.settings.read().await;
                (s.phone.debrief_time.clone(), s.tz())
            };
            if time.is_empty() {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                continue;
            }
            let Ok(at) = next_daily(&time, tz, Utc::now()) else { return };
            tokio::time::sleep((at - Utc::now()).to_std().unwrap_or_default()).await;
            if engine.presence.is_home() {
                continue; // à la maison, rien ne sonne
            }
            let snapshot = engine.snapshot().await;
            let mut a = Alert::new(format!("debrief:{}", at.date_naive()), akastan_core::domain::Level::Call, "debrief", "Débrief du jour", snapshot.to_string());
            a.reason = "débrief quotidien".into();
            self.alert(a).await;
        }
    }
}
