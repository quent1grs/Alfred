//! Corrélation inter-silos (phase 2) : ce qu'aucune source ne voit seule. Règles déterministes en Rust sur les 48
//! prochaines heures, sans modèle :
//! - **Trajet trop serré** : deux rendez-vous qui se suivent dans des lieux différents, avec moins de temps entre
//!   eux que le trajet (calculé par l'appelant, transports en commun ou à pied).
//! - **Réservation ↔ rendez-vous** : un train, un vol, un hôtel ou une table extraits des mails de confirmation, qui
//!   chevauchent un rendez-vous.
//! - **Personne vue aujourd'hui** : un mail d'un invité d'une réunion du jour pèse plus pour le Vigile.
//!
//! Les réservations sont extraites par le modèle local au tri du mail, seulement pour les mails qui ressemblent à
//! une confirmation (mots-clés), puis gardées dans la base chiffrée.

use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::store::{Db, now_ms};

/// Fenêtre de corrélation.
pub const HORIZON_HOURS: i64 = 48;
/// Au-delà de cet écart, deux rendez-vous ne sont plus « à la suite ».
const MAX_GAP_HOURS: i64 = 3;
/// Marge pour se garer, trouver la salle, saluer.
pub const MARGIN_MIN: i64 = 5;
/// Propositions spontanées par jour hors urgence ; au-delà, elles attendent le briefing.
pub const DAILY_CAP: i64 = 3;

/// Un rendez-vous, vu par le corrélateur (indépendant de la source d'agenda).
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub id: String,
    pub title: String,
    pub location: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Adresses des invités (minuscules).
    pub attendees: Vec<String>,
}

/// Réservation tirée d'un mail de confirmation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reservation {
    /// train, vol, hotel, restaurant, livraison, autre
    pub kind: String,
    #[serde(default)]
    pub reference: String,
    pub start: DateTime<Utc>,
    #[serde(default)]
    pub end: Option<DateTime<Utc>>,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
    /// Mail d'origine.
    #[serde(default)]
    pub mail_id: String,
}

impl Reservation {
    fn label(&self) -> String {
        let what = match self.kind.as_str() {
            "train" => "votre train",
            "vol" => "votre vol",
            "hotel" => "votre hôtel",
            "restaurant" => "votre table",
            "livraison" => "votre livraison",
            _ => "votre réservation",
        };
        if self.to.is_empty() { what.to_string() } else { format!("{what} pour {}", self.to) }
    }
}

/// Rendez-vous consécutifs (même jour, écart de 0 à 3 h) dans deux lieux différents connus.
pub fn consecutive(slots: &[Slot], now: DateTime<Utc>) -> Vec<(Slot, Slot)> {
    let mut s: Vec<&Slot> = slots.iter().filter(|s| s.start > now && s.start < now + Duration::hours(HORIZON_HOURS)).collect();
    s.sort_by_key(|x| x.start);
    s.windows(2)
        .filter_map(|w| {
            let (a, b) = (w[0], w[1]);
            let gap = b.start - a.end;
            let (la, lb) = (norm(&a.location), norm(&b.location));
            (gap >= Duration::zero() && gap <= Duration::hours(MAX_GAP_HOURS) && !la.is_empty() && !lb.is_empty() && la != lb && !online(&la) && !online(&lb))
                .then(|| (a.clone(), b.clone()))
        })
        .collect()
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Visio : pas de trajet.
fn online(l: &str) -> bool {
    ["zoom", "meet.google", "teams", "visio", "webex", "http://", "https://", "facetime"].iter().any(|k| l.contains(k))
}

/// Retard prévisible en minutes (trajet + marge au-delà de l'écart), ou `None` si ça passe.
pub fn lateness(gap: Duration, travel_secs: f64) -> Option<i64> {
    let need = (travel_secs / 60.0).ceil() as i64 + MARGIN_MIN;
    let late = need - gap.num_minutes();
    (late > 0).then_some(late)
}

/// Réservation qui chevauche un rendez-vous : arrivée après son début, ou départ avant sa fin (trains et vols,
/// restaurants) ; renvoie la phrase concrète.
pub fn reservation_conflicts(res: &[Reservation], slots: &[Slot], now: DateTime<Utc>) -> Vec<(Reservation, Slot, String)> {
    let mut out = Vec::new();
    for r in res.iter().filter(|r| r.start > now - Duration::hours(12) && r.start < now + Duration::hours(HORIZON_HOURS)) {
        let (r_start, r_end) = (r.start, r.end.unwrap_or(r.start + Duration::hours(1)));
        if matches!(r.kind.as_str(), "hotel" | "livraison") {
            continue; // une nuit d'hôtel ou un colis ne bloque pas un rendez-vous
        }
        for s in slots.iter().filter(|s| s.start > now) {
            if r_start < s.end && r_end > s.start {
                let why = if r_end > s.start && r_start <= s.start {
                    format!("{} arrive après le début de « {} »", r.label(), s.title)
                } else {
                    format!("{} part pendant « {} »", r.label(), s.title)
                };
                out.push((r.clone(), s.clone(), why));
            }
        }
    }
    out
}

/// Invités des rendez-vous du jour (déjà commencés ou passés) : un mail de l'un d'eux pèse plus.
pub fn met_today(slots: &[Slot], now: DateTime<Utc>, day_start: DateTime<Utc>) -> HashSet<String> {
    slots.iter().filter(|s| s.start >= day_start && s.start <= now).flat_map(|s| s.attendees.iter().cloned()).collect()
}

/// Facture lue dans un mail (montant, échéance, créancier, prélèvement annoncé ou non).
#[derive(Debug, Clone, PartialEq)]
pub struct Invoice {
    pub amount: f64,
    pub due: Option<chrono::NaiveDate>,
    pub creditor: String,
    pub direct_debit: bool,
}

/// Le prélèvement prévu sur le compte qui règle cette facture : même montant (à 1 € ou 2 % près) et date à
/// 10 jours au plus de l'échéance (n'importe quelle date à venir si l'échéance est inconnue).
pub fn debit_for<'a>(inv: &Invoice, upcoming: &'a [crate::finance::Upcoming]) -> Option<&'a crate::finance::Upcoming> {
    let tol = (inv.amount.abs() * 0.02).max(1.0);
    upcoming.iter().filter(|u| u.amount < 0.0 && (u.amount.abs() - inv.amount.abs()).abs() <= tol).find(|u| inv.due.is_none_or(|d| (u.date - d).num_days().abs() <= 10))
}

/// Adresse d'un en-tête « Nom <adresse> ».
pub fn address(from: &str) -> String {
    let f = from.trim();
    match (f.rfind('<'), f.rfind('>')) {
        (Some(a), Some(b)) if b > a => f[a + 1..b].trim().to_lowercase(),
        _ => f.to_lowercase(),
    }
}

/// Le mail ressemble-t-il à une confirmation de réservation ? (filtre avant le modèle local, pour l'économiser)
pub fn looks_like_booking(title: &str, body: &str) -> bool {
    let t = format!("{} {}", title, body.chars().take(600).collect::<String>()).to_lowercase();
    ["billet", "réservation", "reservation", "confirmation de", "e-ticket", "eticket", "pnr", "carte d'embarquement", "boarding pass", "votre voyage", "votre vol", "votre train", "booking", "check-in"]
        .iter()
        .any(|k| t.contains(k))
}

/// Garde une réservation (une par mail) ; 7 jours après sa date, elle est oubliée.
pub async fn save(db: &Db, r: &Reservation) -> Result<()> {
    let (mail, v) = (r.mail_id.clone(), serde_json::to_string(r)?);
    let at = r.start.timestamp_millis();
    db.call(move |c| {
        c.execute("DELETE FROM reservations WHERE start_at < ?1", params![now_ms() - 7 * 86_400_000])?;
        c.execute("INSERT OR REPLACE INTO reservations (mail_id, start_at, data, created_at) VALUES (?1,?2,?3,?4)", params![mail, at, v, now_ms()])?;
        Ok(())
    })
    .await
}

/// Réservations des prochaines 48 h (et des 12 dernières).
pub async fn upcoming(db: &Db) -> Result<Vec<Reservation>> {
    let (from, to) = (now_ms() - 12 * 3_600_000, now_ms() + HORIZON_HOURS * 3_600_000);
    db.call(move |c| {
        let mut st = c.prepare("SELECT data FROM reservations WHERE start_at BETWEEN ?1 AND ?2 ORDER BY start_at")?;
        let rows = st.query_map(params![from, to], |r| r.get::<_, String>(0))?.filter_map(|r| r.ok()).filter_map(|s| serde_json::from_str(&s).ok()).collect();
        Ok(rows)
    })
    .await
}

/// Une proposition spontanée de plus aujourd'hui est-elle permise ? (compte au passage)
pub async fn take_daily_slot(db: &Db, day: &str) -> bool {
    let key = format!("correlation:count:{day}");
    let n = db.kv_get(&key).await.ok().flatten().and_then(|v| v.as_i64()).unwrap_or(0);
    if n >= DAILY_CAP {
        return false;
    }
    let _ = db.kv_set(&key, &serde_json::json!(n + 1)).await;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(id: &str, loc: &str, h: i64, m: i64, dur_min: i64, now: DateTime<Utc>) -> Slot {
        let start = now + Duration::hours(h) + Duration::minutes(m);
        Slot { id: id.into(), title: id.into(), location: loc.into(), start, end: start + Duration::minutes(dur_min), attendees: vec![format!("{id}@x.fr")] }
    }

    #[test]
    fn invoices_meet_their_direct_debit() {
        use crate::finance::Upcoming;
        let d = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let up = vec![Upcoming { date: d("2026-12-15"), amount: -54.9, label: "EDF (récurrent)".into() }, Upcoming { date: d("2026-12-20"), amount: 1200.0, label: "Salaire".into() }];
        let inv = Invoice { amount: 54.0, due: Some(d("2026-12-12")), creditor: "EDF".into(), direct_debit: true };
        assert_eq!(debit_for(&inv, &up).unwrap().label, "EDF (récurrent)");
        assert!(debit_for(&Invoice { amount: 80.0, ..inv.clone() }, &up).is_none(), "autre montant");
        assert!(debit_for(&Invoice { due: Some(d("2027-01-30")), ..inv }, &up).is_none(), "trop loin de l'échéance");
    }

    #[test]
    fn tight_travel_between_two_places() {
        let now = Utc::now();
        let a = slot("a", "10 rue de la Ré, Lyon", 2, 0, 60, now);
        let b = slot("b", "Part-Dieu, Lyon", 3, 15, 60, now); // 15 min d'écart
        let visio = slot("c", "https://meet.google.com/xyz", 4, 30, 30, now);
        let pairs = consecutive(&[b.clone(), a.clone(), visio], now);
        assert_eq!(pairs, vec![(a, b)]);
        assert_eq!(lateness(Duration::minutes(15), 25.0 * 60.0), Some(15));
        assert_eq!(lateness(Duration::minutes(40), 25.0 * 60.0), None);
    }

    #[test]
    fn train_arriving_after_a_meeting() {
        let now = Utc::now();
        let meeting = slot("Comité", "Paris", 5, 0, 60, now);
        let train = Reservation { kind: "train".into(), reference: "ABC".into(), start: now + Duration::hours(3), end: Some(now + Duration::hours(5) + Duration::minutes(20)), from: "Lyon".into(), to: "Paris".into(), mail_id: "m".into() };
        let c = reservation_conflicts(&[train], &[meeting], now);
        assert_eq!(c.len(), 1);
        assert!(c[0].2.contains("votre train pour Paris arrive après le début de « Comité »"));
        assert!(looks_like_booking("Votre billet Lyon → Paris", ""));
        assert!(!looks_like_booking("Réunion de demain", "ordre du jour"));
        assert_eq!(address("Claire Dupont <Claire@Ex.fr>"), "claire@ex.fr");
    }

    #[tokio::test]
    async fn reservations_are_kept_and_capped_daily() {
        let db = Db::memory().unwrap();
        let r = Reservation { kind: "vol".into(), reference: "".into(), start: Utc::now() + Duration::hours(10), end: None, from: "".into(), to: "Nice".into(), mail_id: "m1".into() };
        save(&db, &r).await.unwrap();
        save(&db, &r).await.unwrap();
        assert_eq!(upcoming(&db).await.unwrap(), vec![r]);
        for _ in 0..DAILY_CAP {
            assert!(take_daily_slot(&db, "2026-12-08").await);
        }
        assert!(!take_daily_slot(&db, "2026-12-08").await);
    }
}
