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
    /// Alertes arrivées pendant un appel : dites dans l'appel en cours si Monsieur est identifié, sinon
    /// restituées par un nouvel appel (ou à la maison) quand il se termine.
    waiting: std::sync::Mutex<Vec<Alert>>,
    engine: std::sync::OnceLock<std::sync::Weak<Engine>>,
    /// Réveille les boucles du briefing et du débrief quand une heure change.
    pub schedule_changed: tokio::sync::Notify,
}

/// Plusieurs alertes gardées : une seule, pour un seul appel (le titre public reste sans détail personnel).
fn merge(mut alerts: Vec<Alert>) -> Alert {
    if alerts.len() == 1 {
        return alerts.remove(0);
    }
    let body = alerts.iter().map(|a| format!("{} : {}", a.title, a.body.chars().take(600).collect::<String>())).collect::<Vec<_>>().join("\n");
    let mut m = Alert::new(format!("attente:{}", alerts[0].topic), akastan_core::domain::Level::Urgent, "attente", format!("{} alertes", alerts.len()), body);
    m.public_title = Some(format!("{} alertes", alerts.len()));
    m.reason = alerts.iter().map(|a| a.reason.as_str()).filter(|r| !r.is_empty()).collect::<Vec<_>>().join(" ; ");
    m
}

impl Phone {
    pub fn new(settings: Arc<RwLock<Settings>>, vault: Vault, db: Db) -> Self {
        Self { settings, vault, db, busy: Mutex::new(()), waiting: Default::default(), engine: std::sync::OnceLock::new(), schedule_changed: tokio::sync::Notify::new() }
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
            self.hold(alert);
            return;
        };
        let mut alert = alert;
        // un appel, puis au plus deux pour les alertes arrivées entre-temps et pas encore dites
        for _ in 0..3 {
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
            let left = self.take_waiting();
            if left.is_empty() {
                return;
            }
            // Monsieur rentré entre-temps : les alertes repassent par le pipeline (HUD, voix à la maison)
            if let Some(e) = self.engine().filter(|e| e.presence.is_home()) {
                for a in left {
                    let _ = e.pipeline.emit(a, None).await;
                }
                return;
            }
            tracing::info!(nombre = left.len(), "alertes arrivées pendant l'appel : nouvel appel");
            alert = merge(left);
        }
    }

    /// Alerte arrivée pendant un appel : gardée (une par sujet, les dix dernières).
    fn hold(&self, alert: Alert) {
        let mut w = self.waiting.lock().unwrap();
        w.retain(|a| a.topic != alert.topic);
        w.push(alert);
        let n = w.len();
        if n > 10 {
            w.drain(..n - 10);
        }
        tracing::info!(attente = w.len(), "appel déjà en cours : alerte gardée pour la suite");
    }

    /// Alertes gardées pendant l'appel (la file est vidée).
    pub fn take_waiting(&self) -> Vec<Alert> {
        std::mem::take(&mut *self.waiting.lock().unwrap())
    }

    #[cfg(test)]
    fn waiting_len(&self) -> usize {
        self.waiting.lock().unwrap().len()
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

    /// Débrief quotidien à l'heure choisie : à la maison, Alfred le dit à voix haute ; ailleurs, il appelle.
    /// « Ne pas déranger » le fait taire à la maison (il reste dans le fil).
    pub async fn debrief_loop(self: Arc<Self>, engine: Arc<Engine>) {
        loop {
            let (time, tz) = {
                let s = self.settings.read().await;
                (s.phone.debrief_time.clone(), s.tz())
            };
            let at = if time.is_empty() { None } else { next_daily(&time, tz, Utc::now()).ok() };
            let wait = at.map(|t| (t - Utc::now()).to_std().unwrap_or_default()).unwrap_or(Duration::from_secs(3600)).min(Duration::from_secs(3600));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = self.schedule_changed.notified() => continue,
            }
            let Some(at) = at else { continue };
            let now = Utc::now();
            if now < at {
                continue; // réveil d'attente (au plus une heure) : on recalcule
            }
            if now - at > chrono::Duration::minutes(90) {
                tracing::info!("débrief de {time} manqué (Mac en veille ?), sauté");
                continue;
            }
            let snapshot = engine.snapshot().await;
            if engine.presence.is_home() {
                if self.settings.read().await.alarms.silenced(now) {
                    continue;
                }
                if let Some(h) = engine.home.lock().await.as_ref() {
                    let context = format!(
                        "[Note d'Akastan] C'est l'heure du débrief du jour ({time}). Fais-le en quelques phrases : agenda de demain, ce qui reste à faire, mails importants, banque si une anomalie. Données : {}",
                        snapshot.to_string().chars().take(6000).collect::<String>()
                    );
                    let _ = h.send(akastan_voice::home::HomeCommand::Announce { text: "Monsieur, votre débrief du jour.".into(), context });
                }
                continue;
            }
            let mut a = Alert::new(format!("debrief:{}", at.date_naive()), akastan_core::domain::Level::Urgent, "debrief", "Débrief du jour", snapshot.to_string());
            a.reason = "débrief quotidien".into();
            self.alert(a).await;
        }
    }
}

/// « Fais-moi le débrief à 19 h 30 », « le briefing à 7 h » : règle (ou supprime) l'heure du débrief du soir ou du
/// briefing du matin, dans les réglages.
pub fn schedule_action(phone: Arc<Phone>, personal: Arc<crate::personal::Personal>) -> akastan_core::actions::ActionSpec {
    use akastan_core::error::Error;
    use serde_json::{Value, json};
    akastan_core::actions::ActionSpec::new(
        "horaire.programmer",
        "Régler l'heure du débrief quotidien (le soir : dit à voix haute à la maison, par téléphone ailleurs) ou du briefing du matin (à la maison) quand Monsieur la donne. heure vide : arrêté. Ne crée ni veille ni rappel pour ça.",
        json!({"type": "object", "required": ["quoi", "heure"], "properties": {
            "quoi": {"type": "string", "enum": ["debrief", "briefing"]},
            "heure": {"type": "string", "description": "HH:MM (heure de Monsieur), ou vide pour arrêter"}
        }}),
        move |p: Value| {
            let (phone, personal) = (phone.clone(), personal.clone());
            async move {
                let quoi = if p["quoi"].as_str() == Some("briefing") { "briefing" } else { "debrief" };
                let heure = normalize_hhmm(p["heure"].as_str().unwrap_or_default());
                let said = personal.change_undoable(move |s| set_schedule(s, quoi, &heure)).await.map_err(Error::InvalidParams)?;
                // une veille qui faisait office de débrief ou de briefing ferait doublon : retirée
                let mut retirees = Vec::new();
                if let Some(engine) = phone.engine() {
                    let keys: &[&str] = if quoi == "briefing" { &["briefing"] } else { &["débrief", "debrief"] };
                    for w in engine.watches.list().await.unwrap_or_default() {
                        let i = w.instruction.to_lowercase();
                        if keys.iter().any(|k| i.contains(k)) && engine.watches.remove(&w.id).await.unwrap_or(false) {
                            retirees.push(w.instruction.chars().take(80).collect::<String>());
                        }
                    }
                }
                Ok(json!({"ok": true, "veilles_remplacees": retirees, "a_dire": said}))
            }
        },
    )
    .autonomous()
    // arrêter le débrief ou le briefing coupe Alfred de Monsieur : carte Valider d'abord
    .irreversible_when(|p| normalize_hhmm(p["heure"].as_str().unwrap_or_default()).is_empty())
    .summary(|p| {
        let quoi = if p["quoi"].as_str() == Some("briefing") { "le briefing" } else { "le débrief" };
        match normalize_hhmm(p["heure"].as_str().unwrap_or_default()) {
            h if h.is_empty() => format!("Arrêter {quoi}"),
            h => format!("Régler {quoi} à {h}"),
        }
    })
}

/// Heure du débrief ou du briefing (vide : arrêté) ; la phrase à dire.
fn set_schedule(s: &mut Settings, quoi: &str, heure: &str) -> Result<String, String> {
    if !heure.is_empty() && next_daily(heure, s.tz(), Utc::now()).is_err() {
        return Err(format!("heure invalide : {heure} (HH:MM)"));
    }
    let nom = if quoi == "briefing" { "Briefing" } else { "Débrief" };
    if quoi == "briefing" {
        s.general.briefing_time = heure.into();
    } else {
        s.phone.debrief_time = heure.into();
    }
    Ok(if heure.is_empty() { format!("{nom} arrêté.") } else { format!("{nom} chaque jour à {}.", heure.replacen(':', " h ", 1)) })
}

/// « 19h30 », « 19 h 30 », « 7h », « 7 » → « 19:30 », « 07:00 » ; vide reste vide.
fn normalize_hhmm(raw: &str) -> String {
    let h = raw.trim().to_lowercase().replace('h', ":").replace(' ', "");
    match h.split_once(':') {
        Some((a, b)) if !a.is_empty() => format!("{a:0>2}:{:0>2}", if b.is_empty() { "0" } else { b }),
        _ if h.is_empty() => String::new(),
        _ => format!("{h:0>2}:00"),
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
                let mut a = Alert::new(format!("demande:{}", Utc::now().timestamp()), akastan_core::domain::Level::Urgent, crate::call::REQUEST, "Appel demandé", motif);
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

#[cfg(test)]
mod tests {
    #[test]
    fn hhmm() {
        assert_eq!(super::normalize_hhmm("19h30"), "19:30");
        assert_eq!(super::normalize_hhmm("19 h 30"), "19:30");
        assert_eq!(super::normalize_hhmm("7h"), "07:00");
        assert_eq!(super::normalize_hhmm("7"), "07:00");
        assert_eq!(super::normalize_hhmm(" "), "");
    }
}

#[cfg(test)]
mod waiting_tests {
    use super::*;
    use akastan_core::domain::Level;

    /// Alerte arrivée pendant un appel : gardée (plus perdue), une par sujet, puis restituée en une seule.
    #[tokio::test]
    async fn alerts_during_a_call_are_kept_then_merged() {
        let p = Phone::new(Arc::new(RwLock::new(Settings::default())), Vault::in_memory(), Db::memory().unwrap());
        let _call = p.busy.lock().await; // un appel est en cours
        p.alert_on(Alert::new("banque", Level::Urgent, "bank", "Découvert", "-120 €"), None).await;
        p.alert_on(Alert::new("mail:1", Level::Urgent, "gmail", "Bail à signer", "avant midi"), None).await;
        p.alert_on(Alert::new("banque", Level::Urgent, "bank", "Découvert", "-180 €"), None).await;
        assert_eq!(p.waiting_len(), 2, "une par sujet");
        let m = merge(p.take_waiting());
        assert_eq!(p.waiting_len(), 0);
        assert_eq!(m.public(), "2 alertes");
        assert!(m.body.contains("-180 €") && m.body.contains("Bail à signer") && !m.body.contains("-120 €"), "{}", m.body);
        let one = merge(vec![Alert::new("x", Level::Urgent, "gmail", "Seule", "")]);
        assert_eq!(one.title, "Seule");
    }

    #[test]
    fn waiting_alerts_are_told_in_the_call() {
        let note = crate::call::waiting_note_for_test(&[Alert::new("m", Level::Urgent, "gmail", "Bail à signer", "avant midi")]);
        assert!(note.contains("1 nouvelle(s) alerte(s)") && note.contains("Bail à signer"));
    }
}
