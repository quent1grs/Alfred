//! Coût du cerveau : chaque tour (conversation, veille, téléphone) est compté par mois, en base. Sert à Alfred
//! Medic (coût du jour et du mois, par veille), au coût estimé d'une veille et au plafond mensuel.
//!
//! Avec l'abonnement Claude, le coût est une estimation « équivalent API » annoncée par `claude`, pas une
//! facture ; avec une clé d'API, c'est le coût annoncé par le fournisseur quand il le donne (sinon 0, jetons seuls).

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};

use crate::error::Result;
use crate::store::Db;

/// Un tour enregistré.
#[derive(Debug, Clone, Copy, Default)]
pub struct Turn {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
}

fn month_key(now: DateTime<Utc>, tz: Tz) -> String {
    format!("usage:{}", now.with_timezone(&tz).format("%Y-%m"))
}

fn bump(slot: &mut Value, t: Turn) {
    let n = |v: &Value, k: &str| v[k].as_f64().unwrap_or(0.0);
    *slot = json!({
        "tours": n(slot, "tours") + 1.0,
        "entree": n(slot, "entree") + t.input_tokens as f64,
        "sortie": n(slot, "sortie") + t.output_tokens as f64,
        "usd": n(slot, "usd") + t.cost_usd,
    });
}

/// Enregistre un tour : `origin` (conversation, telephone, veille…), `key` (identifiant de la veille).
pub async fn record(db: &Db, tz: Tz, origin: &str, key: Option<&str>, t: Turn) -> Result<()> {
    if t.input_tokens == 0 && t.output_tokens == 0 && t.cost_usd == 0.0 {
        return Ok(());
    }
    let now = Utc::now();
    let k = month_key(now, tz);
    let mut m = db.kv_get(&k).await?.unwrap_or_else(|| json!({}));
    let day = now.with_timezone(&tz).format("%Y-%m-%d").to_string();
    bump(&mut m["total"], t);
    bump(&mut m["jours"][&day], t);
    bump(&mut m["origines"][origin], t);
    if let Some(key) = key {
        bump(&mut m["veilles"][key], t);
    }
    db.kv_set(&k, &m).await
}

/// Mois en cours (vide s'il n'y a rien).
pub async fn month(db: &Db, tz: Tz) -> Result<Value> {
    Ok(db.kv_get(&month_key(Utc::now(), tz)).await?.unwrap_or_else(|| json!({})))
}

/// Coût moyen d'un passage de veille ce mois-ci (toutes veilles confondues), pour estimer une nouvelle veille.
pub fn average_watch_run(m: &Value) -> Option<f64> {
    let v = &m["origines"]["veille"];
    let runs = v["tours"].as_f64()?;
    (runs > 0.0).then(|| v["usd"].as_f64().unwrap_or(0.0) / runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn counts_by_month_origin_and_watch() {
        let db = Db::memory().unwrap();
        let tz = chrono_tz::Europe::Paris;
        record(&db, tz, "conversation", None, Turn { input_tokens: 1000, output_tokens: 50, cost_usd: 0.02 }).await.unwrap();
        record(&db, tz, "veille", Some("abc"), Turn { input_tokens: 500, output_tokens: 20, cost_usd: 0.01 }).await.unwrap();
        record(&db, tz, "veille", Some("abc"), Turn { input_tokens: 500, output_tokens: 20, cost_usd: 0.03 }).await.unwrap();
        record(&db, tz, "veille", None, Turn::default()).await.unwrap(); // rien : ignoré
        let m = month(&db, tz).await.unwrap();
        assert_eq!(m["total"]["tours"], 3.0);
        assert!((m["total"]["usd"].as_f64().unwrap() - 0.06).abs() < 1e-9);
        assert_eq!(m["veilles"]["abc"]["tours"], 2.0);
        assert!((average_watch_run(&m).unwrap() - 0.02).abs() < 1e-9);
    }
}
