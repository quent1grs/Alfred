//! Alarmes et rappels : ce que Monsieur garde en main.
//!
//! - Interrupteur général et « Ne pas déranger jusqu'à… » (Réglages, ou à la voix) : rien ne sonne, les rappels
//!   sont gardés pour le débrief.
//! - Chaque alarme s'active, se désactive ou saute sa prochaine occurrence (« pas d'alarme demain »).
//! - Une alarme **sonne** : carillon et voix, répétés chaque minute, carte urgente au centre du HUD avec
//!   « Arrêter » et « Reporter » ; sans réponse, Alfred appelle. Monsieur qui parle l'arrête.

use std::path::PathBuf;
use std::sync::Arc;

use akastan_core::hud::HudCommand;
use akastan_core::scheduler::{Reminder, Reminders};
use akastan_core::settings::Settings;
use akastan_core::ui::UiMessage;
use chrono::{DateTime, Utc};
use serde_json::json;
use tokio::sync::{Mutex, Notify, RwLock, mpsc};
use tokio_util::sync::CancellationToken;

/// Retard au-delà duquel une alarme échue n'a plus de sens (Mac éteint ou en veille à l'heure dite) : elle ne
/// sonne pas et n'appelle pas, Monsieur en est averti en silence.
pub const MISSED_AFTER: chrono::Duration = chrono::Duration::minutes(15);

/// Attente la plus longue d'une boucle d'échéances. L'horloge des attentes s'arrête pendant la veille du Mac :
/// des paliers courts, comparés à l'heure réelle, rattrapent un réveil en moins d'une minute.
pub const STEP: std::time::Duration = std::time::Duration::from_secs(60);

/// Attente jusqu'à `at` (ou `idle` sans échéance), coupée en paliers de [`STEP`] au plus.
pub fn step_until(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> std::time::Duration {
    at.map(|t| (t - now).to_std().unwrap_or_default()).unwrap_or(STEP).min(STEP)
}

/// L'alarme échue à `due` a-t-elle été manquée (plus de [`MISSED_AFTER`] de retard) ?
pub fn missed(due: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now - due > MISSED_AFTER
}

/// Prochaine occurrence d'une alarme quotidienne, strictement après `after`, à son heure locale (« heure ») dans
/// `tz` : juste au changement d'heure, sans rattraper les jours où le Mac était éteint. Sans heure enregistrée
/// (ancienne alarme) : même heure locale que l'échéance précédente.
pub fn next_daily_alarm(r: &Reminder, tz: chrono_tz::Tz, after: DateTime<Utc>) -> DateTime<Utc> {
    let hhmm = r.payload["heure"].as_str().map(String::from).unwrap_or_else(|| r.due_at.with_timezone(&tz).format("%H:%M").to_string());
    akastan_core::scheduler::next_daily(&hhmm, tz, after.max(r.due_at)).unwrap_or(r.due_at + chrono::Duration::days(1))
}

pub struct Alarms {
    pub reminders: Reminders,
    hud: mpsc::UnboundedSender<HudCommand>,
    settings: Arc<RwLock<Settings>>,
    settings_path: PathBuf,
    /// Un rappel a été ajouté, modifié ou retiré : la boucle des échéances se recale.
    pub changed: Notify,
    /// L'alarme qui sonne, et de quoi l'arrêter.
    ringing: Mutex<Option<(Reminder, CancellationToken)>>,
    /// La dernière alarme qui a sonné (pour « reporte-la »).
    last: Mutex<Option<Reminder>>,
}

/// Carillon (24 kHz) : trois notes cristallines, deux fois.
pub fn chime() -> Vec<f32> {
    let rate = 24_000.0;
    let mut out = Vec::new();
    for _ in 0..2 {
        for (f, len) in [(1318.5f32, 0.32f32), (1046.5, 0.32), (1568.0, 0.6)] {
            let n = (len * rate) as usize;
            for i in 0..n {
                let t = i as f32 / rate;
                let env = (-t * 5.5).exp() * (1.0 - (-t * 400.0).exp());
                let s = (t * f * std::f32::consts::TAU).sin() * 0.8 + (t * f * 2.0 * std::f32::consts::TAU).sin() * 0.15;
                out.push(s * env * 0.32);
            }
        }
        out.extend(std::iter::repeat_n(0.0, (0.35 * rate) as usize));
    }
    out
}

impl Alarms {
    pub fn new(reminders: Reminders, hud: mpsc::UnboundedSender<HudCommand>, settings: Arc<RwLock<Settings>>, settings_path: PathBuf) -> Arc<Self> {
        Arc::new(Self { reminders, hud, settings, settings_path, changed: Notify::new(), ringing: Mutex::new(None), last: Mutex::new(None) })
    }

    /// Les réglages des alarmes, modifiés et enregistrés (fichier relu : une modification faite dans la fenêtre
    /// des réglages n'est pas écrasée).
    pub async fn edit(&self, f: impl FnOnce(&mut akastan_core::settings::Alarms)) -> Result<(), String> {
        let mut s = Settings::load(&self.settings_path).map_err(|e| e.to_string())?;
        f(&mut s.alarms);
        s.save(&self.settings_path).map_err(|e| e.to_string())?;
        *self.settings.write().await = s;
        self.changed.notify_one();
        Ok(())
    }

    /// Suspend jusqu'à `until` ; sans date, coupe tout (jusqu'à « reprends les alarmes »).
    pub async fn pause(&self, until: Option<DateTime<Utc>>) -> Result<(), String> {
        self.stop().await;
        self.edit(|a| match until {
            Some(t) => {
                a.enabled = true;
                a.paused_until = t.to_rfc3339();
            }
            None => {
                a.enabled = false;
                a.paused_until.clear();
            }
        })
        .await
    }

    pub async fn resume(&self) -> Result<(), String> {
        self.edit(|a| {
            a.enabled = true;
            a.paused_until.clear();
        })
        .await
    }

    pub async fn set_active(&self, id: &str, active: bool) -> Result<bool, String> {
        let Some(mut r) = self.reminders.get(id).await.map_err(|e| e.to_string())? else { return Ok(false) };
        r.payload["actif"] = json!(active);
        let ok = self.reminders.update(&r.id, r.due_at, r.payload).await.map_err(|e| e.to_string())?;
        self.changed.notify_one();
        Ok(ok)
    }

    /// Saute la prochaine occurrence (une alarme quotidienne sonnera le jour suivant ; une alarme unique est
    /// retirée).
    pub async fn skip(&self, id: &str) -> Result<Option<DateTime<Utc>>, String> {
        let Some(r) = self.reminders.get(id).await.map_err(|e| e.to_string())? else { return Ok(None) };
        let out = if r.payload["tous_les_jours"].as_bool() == Some(true) {
            let tz = self.settings.read().await.tz();
            let next = next_daily_alarm(&r, tz, r.due_at);
            self.reminders.update(&r.id, next, r.payload).await.map_err(|e| e.to_string())?;
            Some(next)
        } else {
            self.reminders.cancel(&r.id).await.map_err(|e| e.to_string())?;
            None
        };
        self.changed.notify_one();
        Ok(out)
    }

    /// Copie dans Rappels d'Apple (option ; une alarme quotidienne n'est pas copiée).
    pub async fn mirror(&self, id: &str, title: &str, due: DateTime<Utc>) {
        if !self.settings.read().await.alarms.apple_reminders {
            return;
        }
        if !akastan_connectors::reminders_mac::request().await {
            tracing::warn!("Rappels d'Apple : accès refusé (Réglages Système > Confidentialité > Rappels)");
            return;
        }
        match akastan_connectors::reminders_mac::add(title, due).await {
            Ok(apple) => {
                if let Ok(Some(mut r)) = self.reminders.get(id).await {
                    r.payload["apple_id"] = json!(apple);
                    let _ = self.reminders.update(&r.id, r.due_at, r.payload).await;
                }
            }
            Err(e) => tracing::warn!(erreur = %e, "Rappels d'Apple"),
        }
    }

    /// Supprime un rappel (et sa copie dans Rappels d'Apple).
    pub async fn cancel(&self, id: &str) -> Result<bool, String> {
        let copy = self.reminders.get(id).await.ok().flatten().and_then(|r| r.payload["apple_id"].as_str().map(String::from));
        let ok = self.reminders.cancel(id).await.map_err(|e| e.to_string())?;
        if let Some(a) = copy {
            let _ = akastan_connectors::reminders_mac::remove(&a).await;
        }
        self.changed.notify_one();
        Ok(ok)
    }

    /// Une alarme commence à sonner ; celle qui sonnait encore s'arrête.
    pub async fn start(&self, r: Reminder) -> CancellationToken {
        let token = CancellationToken::new();
        if let Some((_, old)) = self.ringing.lock().await.replace((r.clone(), token.clone())) {
            old.cancel();
        }
        *self.last.lock().await = Some(r);
        token
    }

    pub async fn is_ringing(&self) -> bool {
        self.ringing.lock().await.is_some()
    }

    /// Arrête l'alarme qui sonne (et retire sa carte).
    pub async fn stop(&self) -> Option<Reminder> {
        let r = self.ringing.lock().await.take();
        let _ = self.hud.send(HudCommand::Ui(UiMessage::Delete { surface_id: "alarme".into() }));
        r.map(|(r, t)| {
            t.cancel();
            r
        })
    }

    /// Reporte l'alarme qui sonne (ou la dernière qui a sonné) de `minutes`.
    pub async fn snooze(&self, minutes: Option<u32>) -> Result<Option<DateTime<Utc>>, String> {
        let stopped = self.stop().await;
        let Some(r) = stopped.or(self.last.lock().await.clone()) else { return Ok(None) };
        let min = minutes.unwrap_or(self.settings.read().await.alarms.snooze_min).clamp(1, 240);
        let due = Utc::now() + chrono::Duration::minutes(min as i64);
        let tz = self.settings.read().await.tz();
        let mut payload = r.payload.clone();
        payload["tous_les_jours"] = json!(false);
        payload["heure"] = json!(due.with_timezone(&tz).format("%H:%M").to_string());
        payload["report"] = json!(true);
        payload["actif"] = json!(true);
        self.reminders.add("alarme", "alarme", due, payload).await.map_err(|e| e.to_string())?;
        self.changed.notify_one();
        Ok(Some(due))
    }

    /// Carte urgente de l'alarme qui sonne, avec ses boutons.
    pub fn ringing_surface(hour: &str, text: &str, snooze_min: u32) -> Option<UiMessage> {
        let msg = json!({"version": "1.0", "createSurface": {"surfaceId": "alarme", "hud": {"zone": "centre", "largeur": 440, "importance": "urgent", "garder": true},
            "components": [
                {"id": "root", "component": "Column", "align": "center", "children": ["k", "h", "t", "b", "aide"]},
                {"id": "k", "component": "Text", "text": "Alarme", "variant": "label"},
                {"id": "h", "component": "Text", "text": hour, "variant": "clock"},
                {"id": "t", "component": "Text", "text": if text.is_empty() { "C'est l'heure." } else { text }, "variant": "subhead"},
                {"id": "b", "component": "Row", "justify": "center", "children": ["rep", "stop"]},
                {"id": "aide", "component": "Text", "text": "Dites « stop » ou « encore dix minutes »", "variant": "muted"},
                {"id": "rep", "component": "Button", "child": "rep_t", "action": {"event": {"name": "akastan.alarme.reporter", "context": {"minutes": snooze_min}}}},
                {"id": "rep_t", "component": "Text", "text": format!("Reporter {snooze_min} min")},
                {"id": "stop", "component": "Button", "variant": "primary", "child": "stop_t", "action": {"event": {"name": "akastan.alarme.arreter"}}},
                {"id": "stop_t", "component": "Text", "text": "Arrêter"}
            ]}});
        UiMessage::from_a2ui(&msg).ok()
    }
}

/// « 09:00 », « demain », « 2026-11-29T08:00:00+01:00 », ou un nombre d'heures : fin d'une pause.
pub fn until(q: &str, tz: chrono_tz::Tz, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(&q) {
        return Some(d.with_timezone(&Utc));
    }
    if q == "demain" || q == "demain matin" {
        return akastan_core::scheduler::next_daily("07:00", tz, now).ok(); // prochain 7 h
    }
    if let Some(h) = q.strip_suffix('h').and_then(|h| h.trim().parse::<i64>().ok()) {
        return Some(now + chrono::Duration::hours(h.clamp(1, 24 * 30)));
    }
    akastan_core::scheduler::next_daily(&q, tz, now).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn pause_ends_and_chime() {
        let paris = chrono_tz::Europe::Paris;
        let now = Utc.with_ymd_and_hms(2026, 11, 28, 21, 0, 0).unwrap(); // 22 h à Paris
        assert_eq!(until("07:30", paris, now), Some(Utc.with_ymd_and_hms(2026, 11, 29, 6, 30, 0).unwrap()));
        assert_eq!(until("demain", paris, now), Some(Utc.with_ymd_and_hms(2026, 11, 29, 6, 0, 0).unwrap()));
        assert_eq!(until("3h", paris, now), Some(now + chrono::Duration::hours(3)));
        assert_eq!(until("", paris, now), None);
        let c = chime();
        assert!(c.len() > 24_000 && c.iter().all(|s| s.abs() <= 0.5));
        assert!(Alarms::ringing_surface("07:30", "Réveil", 10).is_some());
    }

    /// Alarme quotidienne de 7 h 30 : reste à 7 h 30 au changement d'heure, dans les deux sens (et non 6 h 30 ou
    /// 8 h 30 comme avec « + 24 h ») ; après un arrêt de plusieurs jours, la suivante est la prochaine à venir.
    #[test]
    fn daily_alarms_keep_their_hour_across_dst() {
        let paris = chrono_tz::Europe::Paris;
        let r = |due| Reminder { id: "a".into(), kind: "alarme".into(), topic: "alarme".into(), due_at: due, payload: json!({"heure": "07:30", "tous_les_jours": true}) };
        let local = |d: DateTime<Utc>| d.with_timezone(&paris).format("%d/%m %H:%M").to_string();
        // hiver → été : nuit du 28 au 29 mars 2026
        let sat = paris.with_ymd_and_hms(2026, 3, 28, 7, 30, 0).unwrap().with_timezone(&Utc);
        assert_eq!(local(next_daily_alarm(&r(sat), paris, sat)), "29/03 07:30");
        assert_eq!(next_daily_alarm(&r(sat), paris, sat) - sat, chrono::Duration::hours(23));
        // été → hiver : nuit du 24 au 25 octobre 2026
        let sat = paris.with_ymd_and_hms(2026, 10, 24, 7, 30, 0).unwrap().with_timezone(&Utc);
        assert_eq!(local(next_daily_alarm(&r(sat), paris, sat)), "25/10 07:30");
        assert_eq!(next_daily_alarm(&r(sat), paris, sat) - sat, chrono::Duration::hours(25));
        // Mac éteint trois jours : pas d'occurrences en retard, la prochaine à venir
        let back = sat + chrono::Duration::days(3) + chrono::Duration::hours(2);
        assert_eq!(local(next_daily_alarm(&r(sat), paris, back)), "28/10 07:30");
        // ancienne alarme sans « heure » : même heure locale
        let mut old = r(sat);
        old.payload = json!({"tous_les_jours": true});
        assert_eq!(local(next_daily_alarm(&old, paris, sat)), "25/10 07:30");
    }

    /// Plus de 15 min de retard : manquée. Attentes coupées en paliers d'une minute.
    #[test]
    fn missed_alarms_and_short_steps() {
        let due = Utc.with_ymd_and_hms(2026, 12, 18, 6, 30, 0).unwrap();
        assert!(!missed(due, due + chrono::Duration::minutes(2)));
        assert!(!missed(due, due + chrono::Duration::minutes(15)));
        assert!(missed(due, due + chrono::Duration::minutes(16)));
        assert!(missed(due, due + chrono::Duration::hours(9)));
        assert_eq!(step_until(Some(due + chrono::Duration::hours(8)), due), STEP);
        assert_eq!(step_until(Some(due + chrono::Duration::seconds(20)), due), std::time::Duration::from_secs(20));
        assert_eq!(step_until(Some(due - chrono::Duration::seconds(5)), due), std::time::Duration::ZERO);
        assert_eq!(step_until(None, due), STEP);
    }

    #[tokio::test]
    async fn active_skip_snooze() {
        let dir = std::env::temp_dir().join(format!("akastan-alarmes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        Settings::default().save(&path).unwrap();
        let r = Reminders::new(akastan_core::store::Db::memory().unwrap());
        let (tx, _rx) = mpsc::unbounded_channel();
        let a = Alarms::new(r.clone(), tx, Arc::new(RwLock::new(Settings::default())), path.clone());
        let due = Utc::now() + chrono::Duration::hours(1);
        let id = r.add("alarme", "alarme", due, json!({"heure": "07:30", "tous_les_jours": true})).await.unwrap();
        assert!(a.set_active(&id[..8], false).await.unwrap());
        assert_eq!(r.get(&id).await.unwrap().unwrap().payload["actif"], json!(false));
        let tz = Settings::default().tz();
        let expected = akastan_core::scheduler::next_daily("07:30", tz, due).unwrap();
        assert_eq!(a.skip(&id).await.unwrap().map(|t| t.timestamp_millis()), Some(expected.timestamp_millis()));
        a.pause(None).await.unwrap();
        assert!(a.settings.read().await.alarms.silenced(Utc::now()));
        assert!(!Settings::load(&path).unwrap().alarms.enabled, "enregistré");
        a.resume().await.unwrap();
        assert!(!a.settings.read().await.alarms.silenced(Utc::now()));
        // report de la dernière alarme qui a sonné
        let rang = r.get(&id).await.unwrap().unwrap();
        let t = a.start(rang).await;
        assert!(a.is_ringing().await);
        let next = a.snooze(Some(5)).await.unwrap().unwrap();
        assert!(t.is_cancelled() && !a.is_ringing().await);
        assert!((next - Utc::now()).num_minutes() >= 4);
        assert_eq!(r.upcoming(&["alarme"]).await.unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }
}
