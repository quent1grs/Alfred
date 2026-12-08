//! Règles financières déterministes (0 token).
//!
//! DSP2 n'expose pas les « prélèvements à venir » : on les reconstruit à partir des opérations `pending`
//! renvoyées par la banque et des prélèvements récurrents détectés dans l'historique
//! (même contrepartie, montant stable, cadence régulière).

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use chrono::{Datelike, Duration, NaiveDate};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::domain::{Alert, Level, Sensitivity};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transaction {
    pub id: String,
    pub booked: NaiveDate,
    /// Négatif = débit.
    pub amount: f64,
    pub label: String,
    pub pending: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecurringDebit {
    pub label: String,
    pub amount: f64,
    pub period_days: i64,
    pub last_date: NaiveDate,
    pub next_date: NaiveDate,
    /// > 0 : cadence calendaire (même jour du mois), sinon période en jours.
    pub months: u32,
}

impl RecurringDebit {
    fn step(&self, d: NaiveDate) -> NaiveDate {
        if self.months > 0 {
            add_months(d, self.months as i32, Some(self.last_date.day()))
        } else {
            d + Duration::days(self.period_days)
        }
    }
}

pub fn add_months(d: NaiveDate, months: i32, day: Option<u32>) -> NaiveDate {
    let m0 = d.month0() as i32 + months;
    let (y, m) = (d.year() + m0.div_euclid(12), (m0.rem_euclid(12) + 1) as u32);
    let last = days_in_month(y, m);
    NaiveDate::from_ymd_opt(y, m, day.unwrap_or(d.day()).min(last)).expect("date valide")
}

fn days_in_month(y: i32, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1).unwrap().pred_opt().unwrap().day()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Upcoming {
    pub date: NaiveDate,
    pub amount: f64,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Projection {
    pub account_id: String,
    pub balance: f64,
    pub balance_includes_pending: bool,
    pub upcoming: Vec<Upcoming>,
    pub threshold: f64,
}

impl Projection {
    pub fn projected(&self) -> f64 {
        self.balance + self.upcoming.iter().map(|u| u.amount).sum::<f64>()
    }

    /// Première date où le solde courant passe sous `limit`.
    pub fn first_breach(&self, limit: f64) -> Option<NaiveDate> {
        let mut running = self.balance;
        for u in &self.upcoming {
            running += u.amount;
            if running < limit {
                return Some(u.date);
            }
        }
        None
    }
}

static NOISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\d/*#.:\-]+|\b(prlv|sepa|cb|carte|ech|prel(?:evement)?|du|le|de)\b").unwrap()
});

pub fn normalize_label(label: &str) -> String {
    let cleaned = NOISE.replace_all(&label.to_lowercase(), " ").into_owned();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(40).collect()
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

pub fn detect_recurring(transactions: &[Transaction], min_occurrences: usize) -> Vec<RecurringDebit> {
    let mut groups: BTreeMap<String, Vec<&Transaction>> = BTreeMap::new();
    for t in transactions.iter().filter(|t| t.amount < 0.0 && !t.pending) {
        let key = normalize_label(&t.label);
        if !key.is_empty() {
            groups.entry(key).or_default().push(t);
        }
    }
    let mut found = Vec::new();
    for (key, mut txs) in groups {
        if txs.len() < min_occurrences {
            continue;
        }
        txs.sort_by_key(|t| t.booked);
        let intervals: Vec<f64> = txs.windows(2).map(|w| (w[1].booked - w[0].booked).num_days() as f64).collect();
        // médiane entière, comme `int(statistics.median(...))`
        let period = median(&mut intervals.clone()).trunc() as i64;
        let p = period as f64;
        if !((6..=8).contains(&period) || (26..=35).contains(&period) || (85..=95).contains(&period)) {
            continue;
        }
        if intervals.iter().any(|i| (i - p).abs() > 3f64.max(p * 0.15)) {
            continue;
        }
        let mut amounts: Vec<f64> = txs.iter().map(|t| t.amount).collect();
        let med = median(&mut amounts.clone());
        if amounts.iter_mut().any(|a| (*a - med).abs() > med.abs() * 0.25) {
            continue;
        }
        let last = txs.last().unwrap();
        let months = if (26..=35).contains(&period) { 1 } else if (85..=95).contains(&period) { 3 } else { 0 };
        let next = if months > 0 { add_months(last.booked, months, None) } else { last.booked + Duration::days(period) };
        found.push(RecurringDebit {
            label: key,
            amount: (med * 100.0).round() / 100.0,
            period_days: period,
            last_date: last.booked,
            next_date: next,
            months: months as u32,
        });
    }
    found
}

pub fn project(account_id: &str, balance: f64, transactions: &[Transaction], today: NaiveDate, horizon_days: i64,
               threshold: f64, balance_includes_pending: bool) -> Projection {
    let mut proj = Projection {
        account_id: account_id.to_string(),
        balance,
        balance_includes_pending,
        upcoming: Vec::new(),
        threshold,
    };
    let end = today + Duration::days(horizon_days);
    let pending: Vec<&Transaction> = transactions.iter().filter(|t| t.pending && t.amount < 0.0).collect();
    if !balance_includes_pending {
        for t in &pending {
            proj.upcoming.push(Upcoming { date: t.booked.max(today), amount: t.amount, label: t.label.clone() });
        }
    }
    let pending_keys: HashSet<String> = pending.iter().map(|t| normalize_label(&t.label)).collect();
    for r in detect_recurring(transactions, 2) {
        if pending_keys.contains(&r.label) {
            continue; // déjà compté via pending
        }
        let mut next = r.next_date;
        while next < today {
            next = r.step(next); // échéance manquée dans l'historique : on décale
        }
        while next <= end {
            proj.upcoming.push(Upcoming { date: next, amount: r.amount, label: format!("{} (récurrent)", r.label) });
            next = r.step(next);
        }
    }
    proj.upcoming.sort_by(|a, b| {
        a.date.cmp(&b.date).then(a.amount.total_cmp(&b.amount)).then_with(|| a.label.cmp(&b.label))
    });
    proj
}

/// solde actuel + échéances à venir < seuil → alerte. Passe sous 0 à ≤ `critical_days` jours → CALL.
pub fn treasury_alert(p: &Projection, today: NaiveDate, currency: &str, critical_days: i64) -> Option<Alert> {
    let projected = p.projected();
    if projected >= p.threshold {
        return None;
    }
    let (level, title) = match p.first_breach(0.0) {
        Some(zero) if (zero - today).num_days() <= critical_days => {
            let when = if zero == today { "aujourd'hui".to_string() } else { format!("le {}", zero.format("%d/%m")) };
            (Level::Urgent, format!("Découvert imminent {when}"))
        }
        _ => (Level::Briefing, "Trésorerie sous le seuil de sécurité".to_string()),
    };
    let mut lines = vec![
        format!("Solde actuel : {:.2} {currency}", p.balance),
        format!("Projeté : {projected:.2} {currency} (seuil {:.0})", p.threshold),
        "Échéances :".to_string(),
    ];
    lines.extend(p.upcoming.iter().take(10).map(|u| format!("- {} {:.2} {}", u.date.format("%d/%m"), u.amount, u.label)));
    Some(Alert {
        topic: format!("bank:treasury:{}", p.account_id),
        level,
        title,
        body: lines.join("\n"),
        source: "bank".into(),
        sensitivity: Sensitivity::Sensitive,
        reason: "rule:treasury".into(),
        public_title: Some("Alerte trésorerie (détails sur le tableau de bord)".into()),
        origin: "rule:treasury".into(),
        details: serde_json::json!({"compte": p.account_id}),
        // découvert imminent : critique, il passe même pendant un appel
        score: (level == Level::Urgent).then_some(9.5),
        prepared: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn tx(id: &str, date: NaiveDate, amount: f64, label: &str, pending: bool) -> Transaction {
        Transaction { id: id.into(), booked: date, amount, label: label.into(), pending }
    }

    #[test]
    fn detects_monthly_debit_with_noisy_labels() {
        let txs = vec![
            tx("1", d(2026, 8, 5), -49.99, "PRLV SEPA FREE MOBILE 08/26", false),
            tx("2", d(2026, 9, 5), -49.99, "PRLV SEPA FREE MOBILE 09/26", false),
            tx("3", d(2026, 10, 6), -51.0, "PRLV SEPA FREE MOBILE 10/26", false),
        ];
        let r = detect_recurring(&txs, 2);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].label, "free mobile");
        assert_eq!(r[0].months, 1);
        assert_eq!(r[0].next_date, d(2026, 11, 6));
    }

    #[test]
    fn irregular_amounts_are_not_recurring() {
        let txs = vec![
            tx("1", d(2026, 8, 5), -20.0, "CARREFOUR", false),
            tx("2", d(2026, 9, 5), -95.0, "CARREFOUR", false),
            tx("3", d(2026, 10, 5), -40.0, "CARREFOUR", false),
        ];
        assert!(detect_recurring(&txs, 2).is_empty());
    }

    #[test]
    fn projection_includes_pending_and_recurring() {
        let today = d(2026, 11, 1);
        let txs = vec![
            tx("1", d(2026, 9, 3), -200.0, "EDF", false),
            tx("2", d(2026, 10, 3), -200.0, "EDF", false),
            tx("3", d(2026, 10, 31), -30.0, "AMAZON", true),
        ];
        let p = project("acc", 100.0, &txs, today, 10, 200.0, false);
        assert_eq!(p.upcoming.len(), 2);
        assert_eq!(p.upcoming[0].date, today); // pending reporté à aujourd'hui
        assert!((p.projected() - (-130.0)).abs() < 1e-9);
        assert_eq!(p.first_breach(0.0), Some(d(2026, 11, 3)));
    }

    #[test]
    fn balance_including_pending_not_double_counted() {
        let txs = vec![tx("3", d(2026, 10, 31), -30.0, "AMAZON", true)];
        let p = project("acc", 100.0, &txs, d(2026, 11, 1), 10, 0.0, true);
        assert!(p.upcoming.is_empty());
    }

    #[test]
    fn alert_levels() {
        let today = d(2026, 11, 1);
        let mut p = Projection { account_id: "a".into(), balance: 150.0, balance_includes_pending: false,
                                 upcoming: vec![], threshold: 200.0 };
        p.upcoming.push(Upcoming { date: d(2026, 11, 9), amount: -100.0, label: "x".into() });
        assert_eq!(treasury_alert(&p, today, "EUR", 3).unwrap().level, Level::Briefing);
        p.upcoming[0].date = d(2026, 11, 2);
        p.upcoming[0].amount = -200.0;
        let a = treasury_alert(&p, today, "EUR", 3).unwrap();
        assert_eq!(a.level, Level::Urgent);
        assert_eq!(a.title, "Découvert imminent le 02/11");
        p.upcoming.clear();
        p.balance = 500.0;
        assert!(treasury_alert(&p, today, "EUR", 3).is_none());
    }

    #[test]
    fn add_months_clamps_day() {
        assert_eq!(add_months(d(2026, 1, 31), 1, None), d(2026, 2, 28));
        assert_eq!(add_months(d(2026, 12, 15), 1, None), d(2027, 1, 15));
        assert_eq!(add_months(d(2026, 2, 28), 1, Some(31)), d(2026, 3, 31));
    }
}
