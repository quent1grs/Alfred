//! Veilles : des consignes de Monsieur qu'Alfred exécute seul, à intervalles ou à heure fixe (« surveille le prix
//! du billet », « chaque lundi à 8 h, dis-moi ce qui sort au cinéma », « toutes les heures, regarde si le TGV a du
//! retard »). L'équivalent du « heartbeat » d'OpenClaw, en plus sûr : outils en **lecture seule**, contexte
//! contaminé d'office, compte rendu seulement si c'est nouveau ou important (sinon le cerveau répond « RIEN »).
//!
//! Coût signalé : chaque passage est un tour du cerveau (abonnement) ; 30 minutes au moins entre deux passages,
//! 20 veilles et 48 passages par jour au plus.

use chrono::{DateTime, Datelike, Duration, Utc};
use chrono_tz::Tz;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use akastan_core::error::{Error, Result};
use akastan_core::scheduler::next_daily;
use akastan_core::store::{Db, from_ms, new_id, now_ms, to_ms};

pub const MIN_INTERVAL_MIN: u32 = 30;
pub const MAX_WATCHES: usize = 20;
pub const MAX_RUNS_PER_DAY: i64 = 48;
/// Retard au-delà duquel un passage à heure fixe est sauté.
pub const LATE_SKIP: Duration = Duration::minutes(90);

const JOURS: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum Schedule {
    Every { minutes: u32 },
    Daily { at: String },
    /// `day` : 0 = lundi … 6 = dimanche.
    Weekly { day: u8, at: String },
    Once { at: DateTime<Utc> },
}

impl Schedule {
    /// Depuis les paramètres de l'outil : `frequence` (intervalle, quotidienne, hebdomadaire, une_fois), `minutes`,
    /// `heure` (HH:MM), `jour` (lundi…), `quand` (ISO 8601).
    pub fn from_params(p: &Value, tz: Tz) -> Result<Self> {
        let heure = p["heure"].as_str().unwrap_or("08:00").trim().to_string();
        let check = |h: &str| next_daily(h, tz, Utc::now()).map(|_| ());
        match p["frequence"].as_str().unwrap_or("intervalle").trim().to_lowercase().as_str() {
            "quotidienne" | "chaque_jour" | "jour" | "daily" => {
                check(&heure)?;
                Ok(Self::Daily { at: heure })
            }
            "hebdomadaire" | "chaque_semaine" | "semaine" | "weekly" => {
                check(&heure)?;
                let j = p["jour"].as_str().unwrap_or("lundi").trim().to_lowercase();
                let day = JOURS.iter().position(|d| j.starts_with(d)).ok_or_else(|| Error::InvalidParams(format!("jour inconnu : {j}")))? as u8;
                Ok(Self::Weekly { day, at: heure })
            }
            "une_fois" | "once" => {
                let q = p["quand"].as_str().unwrap_or_default();
                let at = DateTime::parse_from_rfc3339(q).map(|d| d.with_timezone(&Utc)).or_else(|_| next_daily(q, tz, Utc::now())).map_err(|_| Error::InvalidParams("quand : ISO 8601 ou HH:MM".into()))?;
                Ok(Self::Once { at })
            }
            _ => {
                let m = p["minutes"].as_u64().unwrap_or(60) as u32;
                if m < MIN_INTERVAL_MIN {
                    return Err(Error::InvalidParams(format!("{MIN_INTERVAL_MIN} minutes au moins entre deux passages (chaque passage coûte un tour du cerveau)")));
                }
                Ok(Self::Every { minutes: m.min(7 * 24 * 60) })
            }
        }
    }

    /// Un passage à heure fixe (quotidien, hebdomadaire, unique) manqué de plus de `LATE_SKIP` (Mac en veille,
    /// noyau arrêté) n'a plus de sens : on le saute au lieu de le faire des heures plus tard. Un intervalle, lui,
    /// est toujours rattrapé.
    pub fn too_late(&self, due: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        !matches!(self, Self::Every { .. }) && now - due > LATE_SKIP
    }

    /// Passages par mois (pour estimer le coût d'une veille), plafonnés par la limite quotidienne.
    pub fn runs_per_month(&self) -> f64 {
        match self {
            Self::Every { minutes } => (24.0 * 60.0 / f64::from((*minutes).max(1))).min(MAX_RUNS_PER_DAY as f64) * 30.0,
            Self::Daily { .. } => 30.0,
            Self::Weekly { .. } => 4.3,
            Self::Once { .. } => 1.0,
        }
    }

    /// Prochain passage strictement après `now`.
    pub fn next(&self, now: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
        match self {
            Self::Every { minutes } => Some(now + Duration::minutes(*minutes as i64)),
            Self::Daily { at } => next_daily(at, tz, now).ok(),
            Self::Weekly { day, at } => {
                let mut t = now;
                for _ in 0..8 {
                    let n = next_daily(at, tz, t).ok()?;
                    if n.with_timezone(&tz).weekday().num_days_from_monday() as u8 == *day {
                        return Some(n);
                    }
                    t = n;
                }
                None
            }
            Self::Once { at } => (*at > now).then_some(*at),
        }
    }

    pub fn label(&self, tz: Tz) -> String {
        match self {
            Self::Every { minutes } if minutes % 60 == 0 => format!("toutes les {} h", minutes / 60),
            Self::Every { minutes } => format!("toutes les {minutes} min"),
            Self::Daily { at } => format!("chaque jour à {at}"),
            Self::Weekly { day, at } => format!("chaque {} à {at}", JOURS[*day as usize % 7]),
            Self::Once { at } => format!("le {}", at.with_timezone(&tz).format("%d/%m à %H:%M")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Watch {
    pub id: String,
    pub instruction: String,
    pub schedule: Schedule,
    pub next_at: DateTime<Utc>,
    pub last_at: Option<DateTime<Utc>>,
    pub last_said: String,
    /// Prévenir même hors de la maison (alerte), au lieu de garder pour le débrief.
    pub urgent: bool,
    pub active: bool,
}

#[derive(Clone)]
pub struct Watches {
    db: Db,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Watch> {
    Ok(Watch {
        id: r.get(0)?,
        instruction: r.get(1)?,
        schedule: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or(Schedule::Every { minutes: 60 }),
        next_at: from_ms(r.get(3)?),
        last_at: r.get::<_, Option<i64>>(4)?.map(from_ms),
        last_said: r.get(5)?,
        urgent: r.get::<_, i64>(6)? == 1,
        active: r.get::<_, i64>(7)? == 1,
    })
}

const COLS: &str = "id, instruction, schedule, next_at, last_at, last_said, urgent, active";

impl Watches {
    pub fn db(&self) -> &Db {
        &self.db
    }

    pub async fn new(db: Db) -> Result<Self> {
        db.call(|c| {
            c.execute_batch(
                "CREATE TABLE IF NOT EXISTS watches (id TEXT PRIMARY KEY, instruction TEXT NOT NULL, schedule TEXT NOT NULL, next_at INTEGER NOT NULL, last_at INTEGER, last_said TEXT NOT NULL DEFAULT '', urgent INTEGER NOT NULL DEFAULT 0, active INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL)",
            )?;
            Ok(())
        })
        .await?;
        Ok(Self { db })
    }

    pub async fn add(&self, instruction: &str, schedule: Schedule, urgent: bool, tz: Tz) -> Result<Watch> {
        if self.list().await?.len() >= MAX_WATCHES {
            return Err(Error::InvalidParams(format!("{MAX_WATCHES} veilles au plus : retirez-en une")));
        }
        let instruction: String = instruction.trim().chars().take(500).collect();
        if instruction.is_empty() {
            return Err(Error::InvalidParams("consigne vide".into()));
        }
        // première fois : bientôt pour un intervalle (Monsieur voit tout de suite le résultat), sinon à l'heure dite
        let next_at = match &schedule {
            Schedule::Every { .. } => Utc::now() + Duration::minutes(1),
            s => s.next(Utc::now(), tz).ok_or_else(|| Error::InvalidParams("aucune échéance".into()))?,
        };
        let w = Watch { id: new_id(), instruction, schedule, next_at, last_at: None, last_said: String::new(), urgent, active: true };
        let (i, t, s, n, u) = (w.id.clone(), w.instruction.clone(), serde_json::to_string(&w.schedule).unwrap_or_default(), to_ms(w.next_at), urgent as i64);
        self.db
            .call(move |c| {
                c.execute("INSERT INTO watches (id, instruction, schedule, next_at, urgent, active, created_at) VALUES (?1,?2,?3,?4,?5,1,?6)", params![i, t, s, n, u, now_ms()])?;
                Ok(())
            })
            .await?;
        Ok(w)
    }

    pub async fn list(&self) -> Result<Vec<Watch>> {
        self.db
            .call(|c| {
                let mut st = c.prepare(&format!("SELECT {COLS} FROM watches ORDER BY created_at"))?;
                let v = st.query_map([], row)?.collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(v)
            })
            .await
    }

    /// Par identifiant ou son début (6 caractères au moins).
    async fn resolve(&self, id: &str) -> Result<Option<String>> {
        let id = id.trim().to_string();
        if id.len() < 6 {
            return Ok(None);
        }
        let hits: Vec<String> = self.list().await?.into_iter().filter(|w| w.id.starts_with(&id)).map(|w| w.id).collect();
        Ok((hits.len() == 1).then(|| hits[0].clone()))
    }

    pub async fn remove(&self, id: &str) -> Result<bool> {
        let Some(id) = self.resolve(id).await? else { return Ok(false) };
        self.db.call(move |c| Ok(c.execute("DELETE FROM watches WHERE id = ?1", params![id])? == 1)).await
    }

    pub async fn set_active(&self, id: &str, active: bool, tz: Tz) -> Result<bool> {
        let Some(id) = self.resolve(id).await? else { return Ok(false) };
        let w = self.list().await?.into_iter().find(|w| w.id == id);
        let next = w.and_then(|w| w.schedule.next(Utc::now(), tz)).map(to_ms).unwrap_or_else(now_ms);
        self.db.call(move |c| Ok(c.execute("UPDATE watches SET active = ?2, next_at = ?3 WHERE id = ?1", params![id, active as i64, next])? == 1)).await
    }

    pub async fn next_due(&self) -> Result<Option<DateTime<Utc>>> {
        self.db.call(|c| Ok(c.query_row("SELECT MIN(next_at) FROM watches WHERE active = 1", [], |r| r.get::<_, Option<i64>>(0))?.map(from_ms))).await
    }

    pub async fn due(&self, now: DateTime<Utc>) -> Result<Vec<Watch>> {
        self.db
            .call(move |c| {
                let mut st = c.prepare(&format!("SELECT {COLS} FROM watches WHERE active = 1 AND next_at <= ?1 ORDER BY next_at"))?;
                let v = st.query_map(params![to_ms(now)], row)?.collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(v)
            })
            .await
    }

    /// Après un passage : prochaine échéance (une veille unique s'éteint), dernier compte rendu s'il y en a un.
    pub async fn done(&self, w: &Watch, said: Option<&str>, tz: Tz) -> Result<()> {
        let now = Utc::now();
        let next = w.schedule.next(now, tz);
        let (id, last) = (w.id.clone(), said.map(|s| s.chars().take(600).collect::<String>()));
        let (next_ms, active) = (next.map(to_ms).unwrap_or_else(now_ms), next.is_some() as i64);
        self.db
            .call(move |c| {
                match last {
                    Some(l) => c.execute("UPDATE watches SET last_at = ?2, last_said = ?3, next_at = ?4, active = ?5 WHERE id = ?1", params![id, to_ms(now), l, next_ms, active])?,
                    None => c.execute("UPDATE watches SET last_at = ?2, next_at = ?3, active = ?4 WHERE id = ?1", params![id, to_ms(now), next_ms, active])?,
                };
                Ok(())
            })
            .await
    }

    /// Passages du jour, compteur borné (coût de l'abonnement).
    pub async fn take_run(&self, tz: Tz) -> Result<bool> {
        let today = Utc::now().with_timezone(&tz).date_naive().to_string();
        let cur = self.db.kv_get("veilles_jour").await?.unwrap_or(Value::Null);
        let n = if cur["jour"].as_str() == Some(today.as_str()) { cur["n"].as_i64().unwrap_or(0) } else { 0 };
        if n >= MAX_RUNS_PER_DAY {
            return Ok(false);
        }
        self.db.kv_set("veilles_jour", &json!({"jour": today, "n": n + 1})).await?;
        Ok(true)
    }
}

/// « RIEN » (ou vide) : rien de nouveau à dire.
pub fn nothing(said: &str) -> bool {
    let t = said.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_uppercase();
    t.is_empty() || t == "RIEN" || t.starts_with("RIEN ") || t.starts_with("RIEN.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn schedules() {
        let paris = chrono_tz::Europe::Paris;
        let now = Utc.with_ymd_and_hms(2026, 11, 28, 9, 0, 0).unwrap(); // samedi 10 h à Paris
        let w = Schedule::from_params(&json!({"frequence": "hebdomadaire", "jour": "lundi", "heure": "08:00"}), paris).unwrap();
        assert_eq!(w.next(now, paris), Some(Utc.with_ymd_and_hms(2026, 11, 30, 7, 0, 0).unwrap()));
        assert_eq!(w.label(paris), "chaque lundi à 08:00");
        let d = Schedule::from_params(&json!({"frequence": "quotidienne", "heure": "09:30"}), paris).unwrap();
        assert_eq!(d.next(now, paris), Some(Utc.with_ymd_and_hms(2026, 11, 29, 8, 30, 0).unwrap()));
        assert!(Schedule::from_params(&json!({"frequence": "intervalle", "minutes": 5}), paris).is_err(), "trop fréquent");
        assert_eq!(Schedule::from_params(&json!({"minutes": 120}), paris).unwrap().label(paris), "toutes les 2 h");
        assert!(Schedule::from_params(&json!({"frequence": "hebdomadaire", "jour": "blurp"}), paris).is_err());
        let once = Schedule::Once { at: now };
        assert_eq!(once.next(now, paris), None);
        // Mac en veille : un passage à heure fixe très en retard est sauté, un intervalle est rattrapé
        assert!(d.too_late(now, now + Duration::hours(4)) && !d.too_late(now, now + Duration::minutes(20)));
        assert!(!Schedule::Every { minutes: 60 }.too_late(now, now + Duration::hours(4)));
        assert!(nothing("RIEN") && nothing(" rien. ") && nothing("") && !nothing("Le prix a baissé : 89 €."));
    }

    #[tokio::test]
    async fn store_cycle() {
        let paris = chrono_tz::Europe::Paris;
        let w = Watches::new(Db::memory().unwrap()).await.unwrap();
        let a = w.add("Surveille le prix du billet Lyon-Paris", Schedule::Every { minutes: 60 }, false, paris).await.unwrap();
        assert!(w.due(Utc::now() + Duration::minutes(2)).await.unwrap().len() == 1);
        w.done(&a, Some("89 €"), paris).await.unwrap();
        let l = w.list().await.unwrap();
        assert_eq!(l[0].last_said, "89 €");
        assert!(l[0].next_at > Utc::now() + Duration::minutes(50));
        assert!(w.set_active(&a.id[..8], false, paris).await.unwrap());
        assert!(w.next_due().await.unwrap().is_none());
        assert!(w.remove(&a.id[..8]).await.unwrap());
        assert!(w.list().await.unwrap().is_empty());
        assert!(w.take_run(paris).await.unwrap());
    }
}
