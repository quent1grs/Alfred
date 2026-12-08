//! Corrélation inter-silos (phase 2), branchée comme un capteur : toutes les 15 minutes (le rythme de l'agenda),
//! elle croise l'agenda des 48 prochaines heures, les trajets et les réservations tirées des mails, puis remonte
//! des événements que le pipeline traite comme les autres (doublons, heures calmes, appel en cours, briefing).
//!
//! - Trajet trop serré entre deux rendez-vous : à pied sous 1 km, sinon en transports en commun (Navitia), en
//!   voiture si aucune clé Navitia. Trajets gardés en mémoire pour la journée : au plus deux requêtes par paire.
//! - Réservation qui chevauche un rendez-vous.
//! - Invités des réunions du jour transmis au pipeline (un de leurs mails pèse plus).
//!
//! Quand un invité peut être prévenu, la proposition est une action prête : un mail court, rédigé ici sans modèle,
//! envoyé seulement après l'accord de Monsieur. Au plus 3 propositions spontanées par jour ; au-delà, briefing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration as StdDuration;

use akastan_connectors::calendar::Calendar;
use akastan_connectors::route::{Mode, Router};
use akastan_connectors::{Connector, Result};
use akastan_core::actions::ActionSpec;
use akastan_core::correlate::{self, Slot};
use akastan_core::domain::{Event, Level, PreparedAction, Sensitivity};
use akastan_core::pipeline::Pipeline;
use akastan_core::store::Db;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};

/// Trajets calculés : (départ, arrivée) → (secondes, mode).
type Trips = HashMap<(String, String), (f64, Mode)>;

pub struct Correlation {
    calendar: Arc<Calendar>,
    maps: Arc<Router>,
    db: Db,
    tz: Tz,
    /// Adresse de Monsieur (jamais prévenu lui-même) ; vide : pas de mail prêt.
    me: String,
    can_mail: bool,
    pipeline: OnceLock<Arc<Pipeline>>,
    /// Trajets du jour : (départ, arrivée) → (secondes, mode).
    travel: Mutex<(String, Trips)>,
}

impl Correlation {
    pub fn new(calendar: Arc<Calendar>, maps: Arc<Router>, db: Db, tz: Tz, me: &str, can_mail: bool) -> Arc<Self> {
        Arc::new(Self { calendar, maps, db, tz, me: me.to_lowercase(), can_mail, pipeline: OnceLock::new(), travel: Mutex::new((String::new(), HashMap::new())) })
    }

    pub fn attach(&self, p: Arc<Pipeline>) {
        let _ = self.pipeline.set(p);
    }

    fn today(&self) -> String {
        Utc::now().with_timezone(&self.tz).format("%Y-%m-%d").to_string()
    }

    /// Durée du trajet : à pied sous 1 km, sinon transports en commun (voiture sans clé Navitia).
    async fn travel(&self, from: &str, to: &str) -> Option<(f64, Mode)> {
        let key = (from.to_string(), to.to_string());
        let day = self.today();
        {
            let mut t = self.travel.lock().unwrap();
            if t.0 != day {
                *t = (day.clone(), HashMap::new());
            }
            if let Some(v) = t.1.get(&key) {
                return Some(*v);
            }
        }
        let foot = self.maps.route(from, to, Mode::Foot).await.ok()?;
        let v = if foot.meters < 1000.0 {
            (foot.seconds, Mode::Foot)
        } else {
            let mode = if self.maps.has_transit() { Mode::Transit } else { Mode::Car };
            let r = self.maps.route(from, to, mode).await.ok()?;
            (r.seconds, mode)
        };
        self.travel.lock().unwrap().1.insert(key, v);
        Some(v)
    }

    fn hour(&self, t: DateTime<Utc>) -> String {
        akastan_connectors::calendar::when_fr(t, Utc::now(), self.tz)
    }

    /// Mail court à un invité du rendez-vous (le premier qui n'est pas Monsieur), prêt à valider.
    fn warn(&self, s: &Slot, body: String) -> Option<PreparedAction> {
        if !self.can_mail {
            return None;
        }
        let to = s.attendees.iter().find(|a| a.contains('@') && **a != self.me)?.clone();
        Some(PreparedAction {
            action: "gmail.send".into(),
            params: json!({"to": to, "subject": format!("{} : léger retard", s.title), "body": body}),
            summary: format!("Prévenir {to}"),
            detail: body,
        })
    }

    /// Urgent si l'échéance est proche et le quota du jour le permet ; sinon au briefing.
    async fn level(&self, until: Duration, soon: Duration) -> Level {
        if until < soon && correlate::take_daily_slot(&self.db, &self.today()).await { Level::Urgent } else { Level::Briefing }
    }
}

#[async_trait]
impl Connector for Correlation {
    fn name(&self) -> &'static str {
        "correlation"
    }
    fn poll_every(&self) -> Option<StdDuration> {
        Some(StdDuration::from_secs(15 * 60))
    }

    async fn poll(&self) -> Result<Vec<Event>> {
        let now = Utc::now();
        let local = now.with_timezone(&self.tz).date_naive();
        let day_start = chrono::TimeZone::from_local_datetime(&self.tz, &local.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|d| d.with_timezone(&Utc)).unwrap_or(now);
        let items = self.calendar.list(day_start, now + Duration::hours(correlate::HORIZON_HOURS)).await?;
        let slots: Vec<Slot> = items
            .iter()
            .filter(|e| !e.all_day && e.busy)
            .map(|e| Slot { id: e.id.clone(), title: e.title.clone(), location: e.location.clone().unwrap_or_default(), start: e.start, end: e.end, attendees: e.attendees.clone() })
            .collect();
        if let Some(p) = self.pipeline.get() {
            p.set_met_today(correlate::met_today(&slots, now, day_start));
        }
        let mut out = Vec::new();
        for (a, b) in correlate::consecutive(&slots, now) {
            let Some((secs, mode)) = self.travel(&a.location, &b.location).await else { continue };
            let Some(late) = correlate::lateness(b.start - a.end, secs) else { continue };
            let gap = (b.start - a.end).num_minutes();
            let title = format!("Trajet trop court avant « {} »", b.title);
            let body = format!("{} min {} entre « {} » et « {} », {gap} min entre les deux : environ {late} min de retard.", (secs / 60.0).ceil() as i64, mode.label(), a.title, b.title);
            let mut e = Event::new("correlation", "trajet", format!("{}>{}", a.id, b.id), title);
            e.body = body;
            e.deadline = Some(b.start);
            e.sensitivity = Sensitivity::Sensitive;
            e.public_title = Some("Trajet à prévoir".into());
            e.prepared = self.warn(&b, format!("Bonjour,\n\nJe sors d'un rendez-vous juste avant « {} » et risque d'arriver avec {} de retard. Je fais au plus vite.\n\nBien à vous", b.title, approx(late)));
            let level = self.level(b.start - now, Duration::hours(3)).await;
            out.push(e.force(level, "corrélation : trajet trop court"));
        }
        let res = correlate::upcoming(&self.db).await.unwrap_or_default();
        for (r, s, why) in correlate::reservation_conflicts(&res, &slots, now) {
            let mut e = Event::new("correlation", "reservation", format!("{}>{}", r.mail_id, s.id), capitalize(&why));
            e.body = format!("« {} » {} ; {}.", s.title, self.hour(s.start), why);
            e.deadline = Some(s.start);
            e.sensitivity = Sensitivity::Sensitive;
            e.public_title = Some("Réservation et agenda à concilier".into());
            if let Some(end) = r.end.filter(|_| matches!(r.kind.as_str(), "train" | "vol")) {
                e.prepared = self.warn(&s, format!("Bonjour,\n\nMon {} n'arrive qu'{} : je rejoindrai « {} » avec du retard. Désolé pour ce contretemps.\n\nBien à vous", if r.kind == "vol" { "vol" } else { "train" }, self.hour(end), s.title));
            }
            let level = self.level(s.start - now, Duration::hours(12)).await;
            out.push(e.force(level, "corrélation : réservation et rendez-vous"));
        }
        Ok(out)
    }

    async fn snapshot(&self) -> Value {
        json!({"reservations": correlate::upcoming(&self.db).await.unwrap_or_default()})
    }

    fn actions(self: Arc<Self>) -> Vec<ActionSpec> {
        Vec::new()
    }
}

/// Retard en mots, pour un message humain (« une quinzaine de minutes »).
fn approx(min: i64) -> &'static str {
    match min {
        ..=7 => "quelques minutes",
        8..=12 => "une dizaine de minutes",
        13..=20 => "une quinzaine de minutes",
        21..=40 => "une demi-heure",
        _ => "plus d'une demi-heure",
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_in_words() {
        assert_eq!(approx(5), "quelques minutes");
        assert_eq!(approx(15), "une quinzaine de minutes");
        assert_eq!(approx(30), "une demi-heure");
        assert_eq!(capitalize("votre train"), "Votre train");
    }
}
