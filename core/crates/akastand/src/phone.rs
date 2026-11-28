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

/// « Appelle-moi » : Alfred appelle Monsieur à sa demande, tout de suite ou dans quelques minutes, par les mêmes
/// lignes que les alertes (Linphone, puis OVH sans réponse). La phrase secrète reste exigée avant tout détail.
///
/// Un appel différé vit en mémoire : perdu si le noyau redémarre avant l'heure (pour une heure précise, mieux vaut
/// un rappel).
pub fn request_action(phone: Arc<Phone>) -> akastan_core::actions::ActionSpec {
    use akastan_core::error::Error;
    use serde_json::{Value, json};
    akastan_core::actions::ActionSpec::new(
        "appel.lancer",
        "Appelle Monsieur au téléphone quand il le demande (« appelle-moi », « rappelle-moi dans 10 minutes »), par Linphone puis son portable. Après ton annonce, termine la conversation : l'appel part quelques secondes plus tard.",
        json!({"type": "object", "properties": {
            "dans_minutes": {"type": "integer", "description": "0 (défaut) : tout de suite ; jusqu'à 240"},
            "motif": {"type": "string", "description": "ce dont Monsieur veut parler, s'il l'a dit"},
            "ligne": {"type": "string", "enum": ["auto", "linphone", "ovh"], "description": "auto (défaut) : Linphone puis le portable"}
        }}),
        move |p: Value| {
            let phone = phone.clone();
            async move {
                let only = match p["ligne"].as_str().unwrap_or("auto") {
                    "linphone" => Some("linphone"),
                    "ovh" => Some("ovh"),
                    _ => None,
                };
                let lines = phone.lines().await;
                if !lines.iter().any(|l| only.is_none_or(|o| l.name == o)) {
                    return Err(Error::Other("aucune ligne téléphonique configurée (Réglages > Téléphone)".into()));
                }
                if phone.busy.try_lock().is_err() {
                    return Err(Error::Other("un appel est déjà en cours".into()));
                }
                let minutes = p["dans_minutes"].as_u64().unwrap_or(0).min(240);
                let motif: String = p["motif"].as_str().unwrap_or_default().chars().take(500).collect();
                let mut a = Alert::new(format!("demande:{}", Utc::now().timestamp()), akastan_core::domain::Level::Call, crate::call::REQUEST, "Appel demandé", motif);
                a.reason = "appel demandé par Monsieur".into();
                a.public_title = Some("l'appel que vous m'avez demandé".into());
                tokio::spawn(async move {
                    // quelques secondes : Alfred finit sa phrase et la conversation à la maison se ferme
                    tokio::time::sleep(Duration::from_secs(if minutes == 0 { 6 } else { minutes * 60 })).await;
                    phone.alert_on(a, only).await;
                });
                let when = if minutes == 0 { "dans quelques secondes".to_string() } else { format!("dans {minutes} min") };
                Ok(json!({"ok": true, "appel": when, "a_dire": "Annonce l'appel en une phrase, puis termine la conversation."}))
            }
        },
    )
    .autonomous()
}
