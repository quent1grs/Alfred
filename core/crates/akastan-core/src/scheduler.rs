//! Planification : horaires quotidiens (briefing, débrief) dans le fuseau de Monsieur, et rappels enregistrés en
//! base pour survivre à un redémarrage (audit B3). Pas de sondage : le moteur dort jusqu'à la prochaine échéance.

use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use rusqlite::params;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::store::{Db, from_ms, new_id, to_ms};

/// Prochaine occurrence de « HH:MM » dans le fuseau `tz`, strictement après `now`.
pub fn next_daily(hhmm: &str, tz: Tz, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let t = NaiveTime::parse_from_str(hhmm, "%H:%M").map_err(|_| Error::Config(format!("heure invalide : {hhmm}")))?;
    let local = now.with_timezone(&tz);
    for days in 0..3 {
        let date = local.date_naive() + Duration::days(days);
        // changement d'heure : une heure absente glisse à la suivante, une heure double prend la première
        let candidate = tz.from_local_datetime(&date.and_time(t)).earliest().or_else(|| tz.from_local_datetime(&date.and_time(t + Duration::hours(1))).earliest());
        if let Some(c) = candidate {
            let c = c.with_timezone(&Utc);
            if c > now {
                return Ok(c);
            }
        }
    }
    Err(Error::Config("aucune échéance trouvée".into()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reminder {
    pub id: String,
    pub kind: String,
    pub topic: String,
    pub due_at: DateTime<Utc>,
    pub payload: Value,
}

#[derive(Clone)]
pub struct Reminders {
    db: Db,
}

impl Reminders {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn add(&self, kind: &str, topic: &str, due_at: DateTime<Utc>, payload: Value) -> Result<String> {
        let id = new_id();
        let (i, k, t, p) = (id.clone(), kind.to_string(), topic.to_string(), payload.to_string());
        self.db
            .call(move |c| {
                c.execute("INSERT INTO reminders (id, kind, topic, due_at, payload) VALUES (?1,?2,?3,?4,?5)", params![i, k, t, to_ms(due_at), p])?;
                Ok(())
            })
            .await?;
        Ok(id)
    }

    /// Retire et renvoie les rappels échus (une seule fois chacun).
    pub async fn take_due(&self, now: DateTime<Utc>) -> Result<Vec<Reminder>> {
        self.db
            .call(move |c| {
                let tx = c.transaction()?;
                let rows = {
                    let mut st = tx.prepare("SELECT id, kind, topic, due_at, payload FROM reminders WHERE due_at <= ?1 ORDER BY due_at")?;
                    st.query_map(params![to_ms(now)], |r| {
                        Ok(Reminder {
                            id: r.get(0)?,
                            kind: r.get(1)?,
                            topic: r.get(2)?,
                            due_at: from_ms(r.get(3)?),
                            payload: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
                        })
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?
                };
                // gardés en mémoire (60 jours) avant d'être retirés des échéances
                tx.execute("INSERT INTO reminders_past (id, kind, topic, due_at, payload) SELECT id, kind, topic, due_at, payload FROM reminders WHERE due_at <= ?1", params![to_ms(now)])?;
                tx.execute("DELETE FROM reminders_past WHERE due_at < ?1", params![to_ms(now - Duration::days(60))])?;
                tx.execute("DELETE FROM reminders WHERE due_at <= ?1", params![to_ms(now)])?;
                tx.commit()?;
                Ok(rows)
            })
            .await
    }

    /// Rappels et alarmes passés depuis `since` (les `kind` donnés), du plus récent au plus ancien.
    pub async fn past(&self, kinds: &[&str], since: DateTime<Utc>) -> Result<Vec<Reminder>> {
        let kinds: Vec<String> = kinds.iter().map(|k| k.to_string()).collect();
        self.db
            .call(move |c| {
                let mut st = c.prepare("SELECT id, kind, topic, due_at, payload FROM reminders_past WHERE due_at >= ?1 ORDER BY due_at DESC LIMIT 200")?;
                let rows = st
                    .query_map(params![to_ms(since)], |r| {
                        Ok(Reminder {
                            id: r.get(0)?,
                            kind: r.get(1)?,
                            topic: r.get(2)?,
                            due_at: from_ms(r.get(3)?),
                            payload: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
                        })
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows.into_iter().filter(|r| kinds.contains(&r.kind)).collect())
            })
            .await
    }

    /// Prochaine échéance, pour dormir jusque-là.
    pub async fn next_due(&self) -> Result<Option<DateTime<Utc>>> {
        self.db
            .call(|c| Ok(c.query_row("SELECT MIN(due_at) FROM reminders", [], |r| r.get::<_, Option<i64>>(0))?.map(from_ms)))
            .await
    }

    /// Rappels et alarmes à venir (les `kind` donnés), du plus proche au plus lointain.
    pub async fn upcoming(&self, kinds: &[&str]) -> Result<Vec<Reminder>> {
        let kinds: Vec<String> = kinds.iter().map(|k| k.to_string()).collect();
        self.db
            .call(move |c| {
                let mut st = c.prepare("SELECT id, kind, topic, due_at, payload FROM reminders ORDER BY due_at")?;
                let rows = st
                    .query_map([], |r| {
                        Ok(Reminder {
                            id: r.get(0)?,
                            kind: r.get(1)?,
                            topic: r.get(2)?,
                            due_at: from_ms(r.get(3)?),
                            payload: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
                        })
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows.into_iter().filter(|r| kinds.contains(&r.kind)).collect())
            })
            .await
    }

    /// Retire un rappel par son identifiant (ou le début de celui-ci, au moins 6 caractères).
    pub async fn cancel(&self, id: &str) -> Result<bool> {
        let id = id.trim().to_string();
        if id.len() < 6 {
            return Ok(false);
        }
        self.db.call(move |c| Ok(c.execute("DELETE FROM reminders WHERE id LIKE ?1 || '%'", params![id])? >= 1)).await
    }

    /// Un rappel par son identifiant (ou le début de celui-ci, au moins 6 caractères).
    pub async fn get(&self, id: &str) -> Result<Option<Reminder>> {
        let id = id.trim().to_string();
        if id.len() < 6 {
            return Ok(None);
        }
        self.db
            .call(move |c| {
                let mut st = c.prepare("SELECT id, kind, topic, due_at, payload FROM reminders WHERE id LIKE ?1 || '%' LIMIT 2")?;
                let rows = st
                    .query_map(params![id], |r| {
                        Ok(Reminder { id: r.get(0)?, kind: r.get(1)?, topic: r.get(2)?, due_at: from_ms(r.get(3)?), payload: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null) })
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(if rows.len() == 1 { rows.into_iter().next() } else { None }) // ambigu : rien
            })
            .await
    }

    /// Modifie l'échéance et le contenu d'un rappel existant.
    pub async fn update(&self, id: &str, due_at: DateTime<Utc>, payload: Value) -> Result<bool> {
        let (i, p) = (id.to_string(), payload.to_string());
        self.db.call(move |c| Ok(c.execute("UPDATE reminders SET due_at = ?2, payload = ?3 WHERE id = ?1", params![i, to_ms(due_at), p])? == 1)).await
    }

    pub async fn cancel_topic(&self, topic: &str) -> Result<usize> {
        let t = topic.to_string();
        self.db.call(move |c| Ok(c.execute("DELETE FROM reminders WHERE topic = ?1", params![t])?)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fired_reminders_are_remembered() {
        let r = Reminders::new(Db::memory().unwrap());
        let now = Utc::now();
        r.add("alarme", "reveil", now - Duration::minutes(5), serde_json::json!({"texte": "Réveil"})).await.unwrap();
        r.add("rappel", "pain", now + Duration::hours(2), serde_json::json!({"texte": "Pain"})).await.unwrap();
        assert_eq!(r.take_due(now).await.unwrap().len(), 1);
        assert!(r.take_due(now).await.unwrap().is_empty(), "une seule fois");
        let past = r.past(&["rappel", "alarme"], now - Duration::days(1)).await.unwrap();
        assert_eq!(past.len(), 1);
        assert_eq!(past[0].payload["texte"], "Réveil");
        assert_eq!(r.upcoming(&["rappel"]).await.unwrap().len(), 1, "l'à-venir reste");
    }

    #[test]
    fn daily_in_timezone() {
        let paris = chrono_tz::Europe::Paris;
        let now = Utc.with_ymd_and_hms(2026, 11, 26, 6, 0, 0).unwrap(); // 7 h à Paris
        assert_eq!(next_daily("07:30", paris, now).unwrap(), Utc.with_ymd_and_hms(2026, 11, 26, 6, 30, 0).unwrap());
        let later = Utc.with_ymd_and_hms(2026, 11, 26, 7, 0, 0).unwrap();
        assert_eq!(next_daily("07:30", paris, later).unwrap(), Utc.with_ymd_and_hms(2026, 11, 27, 6, 30, 0).unwrap());
        // passage à l'heure d'été : 2 h 30 n'existe pas le 29/03/2026
        let spring = Utc.with_ymd_and_hms(2026, 3, 28, 23, 0, 0).unwrap();
        assert_eq!(next_daily("02:30", paris, spring).unwrap(), Utc.with_ymd_and_hms(2026, 3, 29, 1, 30, 0).unwrap());
        assert!(next_daily("25:00", paris, now).is_err());
    }

    #[tokio::test]
    async fn reminders_survive_and_fire_once() {
        let r = Reminders::new(Db::memory().unwrap());
        let now = Utc::now();
        r.add("callback", "gmail:mail:1", now - Duration::minutes(1), serde_json::json!({"x": 1})).await.unwrap();
        r.add("callback", "gmail:mail:2", now + Duration::hours(1), Value::Null).await.unwrap();
        assert_eq!(r.next_due().await.unwrap().map(|d| d.timestamp() / 60), Some((now - Duration::minutes(1)).timestamp() / 60));
        let due = r.take_due(now).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].payload["x"], 1);
        assert!(r.take_due(now).await.unwrap().is_empty());
        assert_eq!(r.cancel_topic("gmail:mail:2").await.unwrap(), 1);
    }
}
