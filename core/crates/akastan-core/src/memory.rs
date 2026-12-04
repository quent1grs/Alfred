//! Mémoire du Vigile : delta des événements + anti-spam (cooldown, acquittement, ré-alerte si aggravation).
//!
//! - Un événement (empreinte) n'est traité qu'une fois : le LLM ne voit que les nouveautés.
//! - Un sujet acquitté au niveau N reste silencieux tant que le niveau ne dépasse pas N.
//! - Même niveau dans la fenêtre de cooldown : rétrogradé en DASHBOARD (visible, sans sonnerie).

use chrono::{DateTime, Duration, Utc};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::domain::{Alert, Event, Level};
use crate::error::Result;
use crate::store::{Db, from_ms, now_ms, to_ms};

#[derive(Debug, Clone, Copy)]
pub struct Cooldowns {
    pub notify: Duration,
    pub call: Duration,
}

impl Default for Cooldowns {
    fn default() -> Self {
        Self { notify: Duration::minutes(120), call: Duration::minutes(30) }
    }
}

#[derive(Clone)]
pub struct Memory {
    db: Db,
    cooldowns: Cooldowns,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopicSummary {
    pub topic: String,
    pub title: String,
    pub level: &'static str,
    pub acknowledged: bool,
}

impl Memory {
    pub fn new(db: Db, cooldowns: Cooldowns) -> Self {
        Self { db, cooldowns }
    }

    /// Renvoie uniquement les événements jamais vus, et les marque comme vus (atomiquement).
    pub async fn filter_new(&self, events: Vec<Event>) -> Result<Vec<Event>> {
        if events.is_empty() {
            return Ok(events);
        }
        self.db
            .call(move |c| {
                let tx = c.transaction()?;
                let mut new = Vec::new();
                let mut seen_now = std::collections::HashSet::new();
                {
                    let mut ins = tx.prepare(
                        "INSERT OR IGNORE INTO seen_events(fingerprint, source, topic, first_seen) VALUES (?1,?2,?3,?4)",
                    )?;
                    let now = now_ms();
                    for e in events {
                        let fp = e.fingerprint();
                        if !seen_now.insert(fp.clone()) {
                            continue; // doublon dans le même lot
                        }
                        if ins.execute(params![fp, e.source, e.topic_key(), now])? == 1 {
                            new.push(e);
                        }
                    }
                }
                tx.commit()?;
                Ok(new)
            })
            .await
    }

    /// Un état qui dure (trésorerie : le même découvert revu à chaque relevé) ne redérange qu'une fois par jour ;
    /// un événement ponctuel garde les délais ordinaires.
    fn cooldown(&self, level: Level, topic: &str) -> Duration {
        if topic.starts_with("bank:treasury") {
            return Duration::hours(20);
        }
        if level >= Level::Call { self.cooldowns.call } else { self.cooldowns.notify }
    }

    /// Niveau effectif après anti-spam ; met à jour l'état du sujet.
    pub async fn gate(&self, alert: &Alert, now: Option<DateTime<Utc>>) -> Result<Level> {
        let level = alert.level;
        if level == Level::Silence {
            return Ok(level);
        }
        let now = now.unwrap_or_else(Utc::now);
        let cooldown = self.cooldown(level, &alert.topic);
        let (topic, title) = (alert.topic.clone(), alert.title.clone());
        self.db
            .call(move |c| {
                let tx = c.transaction()?;
                let row: Option<(i64, Option<i64>, i64)> = tx
                    .query_row(
                        "SELECT last_level, last_notified_at, acked_level FROM alert_state WHERE topic = ?1",
                        [&topic],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                let (last_level, last_at, acked) = row.unwrap_or((0, None, 0));
                if acked > 0 && (level as i64) <= acked {
                    tx.execute(
                        "INSERT OR IGNORE INTO alert_state(topic, title) VALUES (?1, ?2)",
                        params![topic, title],
                    )?;
                    tx.commit()?;
                    return Ok(Level::Silence);
                }
                let recent = last_at.is_some_and(|t| now - from_ms(t) < cooldown);
                let effective = if level >= Level::Notify && recent && last_level >= level as i64 {
                    Level::Dashboard
                } else {
                    level
                };
                let new_last = if recent { last_level.max(effective as i64) } else { effective as i64 };
                let notified = if effective >= Level::Notify { Some(to_ms(now)) } else { last_at };
                tx.execute(
                    "INSERT INTO alert_state(topic, last_level, last_notified_at, count, title)
                     VALUES (?1, ?2, ?3, 1, ?4)
                     ON CONFLICT(topic) DO UPDATE SET last_level = ?2, last_notified_at = ?3,
                        count = count + 1, title = ?4",
                    params![topic, new_last, notified, title],
                )?;
                tx.commit()?;
                Ok(effective)
            })
            .await
    }

    pub async fn ack(&self, topic: &str) -> Result<bool> {
        let topic = topic.to_string();
        self.db
            .call(move |c| {
                let n = c.execute(
                    "UPDATE alert_state SET acked_level = max(last_level, acked_level, ?2), acked_at = ?3
                     WHERE topic = ?1",
                    params![topic, Level::Dashboard as i64, now_ms()],
                )?;
                Ok(n == 1)
            })
            .await
    }

    pub async fn is_acked(&self, topic: &str) -> Result<bool> {
        let topic = topic.to_string();
        self.db
            .call(move |c| {
                let acked: Option<i64> = c
                    .query_row("SELECT acked_level FROM alert_state WHERE topic = ?1", [&topic], |r| r.get(0))
                    .optional()?;
                Ok(acked.unwrap_or(0) > 0)
            })
            .await
    }

    /// La situation est revenue à la normale : on oublie l'état (une prochaine dégradation ré-alertera).
    pub async fn resolve(&self, topic: &str) -> Result<()> {
        let topic = topic.to_string();
        self.db.call(move |c| Ok(c.execute("DELETE FROM alert_state WHERE topic = ?1", [&topic]).map(|_| ())?)).await
    }

    /// Résumé compact des sujets actifs, donné au Vigile pour éviter les doublons sémantiques.
    pub async fn context(&self, limit: usize) -> Result<Vec<TopicSummary>> {
        self.db
            .call(move |c| {
                let mut st = c.prepare(
                    "SELECT topic, title, last_level, acked_level FROM alert_state
                     ORDER BY last_notified_at IS NULL, last_notified_at DESC LIMIT ?1",
                )?;
                let rows = st
                    .query_map([limit as i64], |r| {
                        let title: String = r.get(1)?;
                        Ok(TopicSummary {
                            topic: r.get(0)?,
                            title: title.chars().take(120).collect(),
                            level: Level::from_i64(r.get(2)?).name(),
                            acknowledged: r.get::<_, i64>(3)? > 0,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Memory {
        Memory::new(Db::memory().unwrap(), Cooldowns::default())
    }

    fn alert(level: Level) -> Alert {
        Alert::new("bank:treasury:1", level, "bank", "Trésorerie", "")
    }

    #[tokio::test]
    async fn delta_only_returns_unseen() {
        let m = mem();
        let e = Event::new("gmail", "email", "1", "a");
        let new = m.filter_new(vec![e.clone(), e.clone(), Event::new("gmail", "email", "2", "b")]).await.unwrap();
        assert_eq!(new.len(), 2);
        assert!(m.filter_new(vec![e]).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn cooldown_downgrades_repeat_to_dashboard() {
        let m = mem();
        let t0 = Utc::now();
        assert_eq!(m.gate(&alert(Level::Notify), Some(t0)).await.unwrap(), Level::Notify);
        assert_eq!(m.gate(&alert(Level::Notify), Some(t0 + Duration::minutes(10))).await.unwrap(), Level::Dashboard);
        // trésorerie : le même découvert revu à chaque relevé ne redérange qu'une fois par jour
        assert_eq!(m.gate(&alert(Level::Notify), Some(t0 + Duration::minutes(200))).await.unwrap(), Level::Dashboard);
        assert_eq!(m.gate(&alert(Level::Notify), Some(t0 + Duration::hours(21))).await.unwrap(), Level::Notify);
        let mut call = alert(Level::Call);
        assert_eq!(m.gate(&call, Some(t0 + Duration::hours(22))).await.unwrap(), Level::Call);
        assert_eq!(m.gate(&call, Some(t0 + Duration::hours(23))).await.unwrap(), Level::Dashboard);
        // un sujet ordinaire garde les délais courts
        call.topic = "gmail:x".into();
        assert_eq!(m.gate(&call, Some(t0)).await.unwrap(), Level::Call);
        assert_eq!(m.gate(&call, Some(t0 + Duration::minutes(40))).await.unwrap(), Level::Call);
    }

    #[tokio::test]
    async fn ack_silences_until_escalation() {
        let m = mem();
        m.gate(&alert(Level::Notify), None).await.unwrap();
        assert!(m.ack("bank:treasury:1").await.unwrap());
        assert_eq!(m.gate(&alert(Level::Notify), None).await.unwrap(), Level::Silence);
        assert_eq!(m.gate(&alert(Level::Call), None).await.unwrap(), Level::Call);
    }

    #[tokio::test]
    async fn escalation_bypasses_cooldown() {
        let m = mem();
        let t0 = Utc::now();
        m.gate(&alert(Level::Notify), Some(t0)).await.unwrap();
        assert_eq!(m.gate(&alert(Level::Call), Some(t0 + Duration::minutes(1))).await.unwrap(), Level::Call);
    }

    #[tokio::test]
    async fn resolve_resets_state() {
        let m = mem();
        m.gate(&alert(Level::Notify), None).await.unwrap();
        m.ack("bank:treasury:1").await.unwrap();
        m.resolve("bank:treasury:1").await.unwrap();
        assert_eq!(m.gate(&alert(Level::Notify), None).await.unwrap(), Level::Notify);
        assert_eq!(m.context(5).await.unwrap().len(), 1);
    }
}
