//! Décroissance par indifférence (phase 3, mémoire procédurale) : quand Monsieur ferme ou laisse passer trois fois
//! de suite le même type d'alerte sans s'y intéresser, ce type dérange moins, sans qu'il ait à cliquer sur « Pas
//! pertinent ».
//!
//! - Type d'alerte : source + expéditeur (mail) ou dépôt (GitHub), sinon la source seule.
//! - 3 indifférences de suite : −2 points de note et un niveau de moins (URGENT → BRIEFING → PASSIF, jamais en
//!   dessous). Une alerte critique (note ≥ 9) n'est jamais concernée.
//! - Un signe d'intérêt (carte regardée, épinglée, ouverte, question à Alfred) remet tout à zéro ; sans nouvelle
//!   indifférence, la pénalité tombe d'elle-même après 30 jours.

use rusqlite::{OptionalExtension, params};

use crate::domain::{Alert, Level};
use crate::error::Result;
use crate::store::{Db, now_ms};

/// Indifférences de suite avant la baisse.
pub const STREAK: i64 = 3;
/// Points de note retirés.
pub const PENALTY: f64 = 2.0;
/// Durée de la pénalité sans nouvelle indifférence.
const EXPIRY_MS: i64 = 30 * 86_400_000;

/// Type d'une alerte (clé de l'apprentissage).
pub fn kind_of(a: &Alert) -> String {
    let d = &a.details;
    if let Some(from) = d["from"].as_str() {
        return format!("{}:{}", a.source, crate::correlate::address(from));
    }
    if let Some(repo) = d["repo"].as_str() {
        return format!("{}:{repo}", a.source);
    }
    a.source.clone()
}

/// Retient le type d'une alerte affichée (pour la relier aux gestes sur sa carte).
pub async fn shown(db: &Db, a: &Alert) -> Result<()> {
    let (topic, kind) = (a.topic.clone(), kind_of(a));
    db.call(move |c| Ok(c.execute("INSERT OR REPLACE INTO alert_kinds (topic, kind, at) VALUES (?1,?2,?3)", params![topic, kind, now_ms()]).map(|_| ())?)).await
}

/// Geste sur une carte d'alerte : `false` = indifférence (fermée, expirée sans regard), `true` = intérêt.
pub async fn felt(db: &Db, topic: &str, interested: bool) -> Result<()> {
    let topic = topic.to_string();
    db.call(move |c| {
        let Some(kind) = c.query_row("SELECT kind FROM alert_kinds WHERE topic = ?1", params![topic], |r| r.get::<_, String>(0)).optional()? else { return Ok(()) };
        if interested {
            c.execute("DELETE FROM indifference WHERE kind = ?1", params![kind])?;
        } else {
            c.execute(
                "INSERT INTO indifference (kind, streak, updated_at) VALUES (?1, 1, ?2)
                 ON CONFLICT(kind) DO UPDATE SET streak = streak + 1, updated_at = ?2",
                params![kind, now_ms()],
            )?;
        }
        Ok(())
    })
    .await
}

/// Le type a-t-il lassé Monsieur ? (3 indifférences de suite, moins de 30 jours)
pub async fn tired(db: &Db, kind: &str) -> bool {
    let k = kind.to_string();
    db.call(move |c| {
        Ok(c.query_row("SELECT streak, updated_at FROM indifference WHERE kind = ?1", params![k], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).optional()?)
    })
    .await
    .ok()
    .flatten()
    .is_some_and(|(s, at)| s >= STREAK && now_ms() - at < EXPIRY_MS)
}

/// Applique la baisse à une alerte (note et niveau), sauf alerte critique.
pub fn soften(a: &mut Alert) {
    if a.score.is_some_and(|s| s >= 9.0) {
        return;
    }
    a.score = a.score.map(|s| (s - PENALTY).max(0.0));
    a.level = match a.level {
        Level::Urgent => Level::Briefing,
        Level::Briefing | Level::Passive => Level::Passive,
        Level::Ignore => Level::Ignore,
    };
    tracing::debug!(sujet = %a.topic, "alerte adoucie : type ignoré plusieurs fois");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn three_dismissals_soften_and_interest_resets() {
        let db = Db::memory().unwrap();
        let mut a = Alert::new("gmail:thread:1", Level::Urgent, "gmail", "Promo", "");
        a.details = serde_json::json!({"from": "Boutique <promo@shop.fr>"});
        a.score = Some(8.5);
        assert_eq!(kind_of(&a), "gmail:promo@shop.fr");
        shown(&db, &a).await.unwrap();
        for _ in 0..2 {
            felt(&db, "gmail:thread:1", false).await.unwrap();
        }
        assert!(!tired(&db, "gmail:promo@shop.fr").await);
        felt(&db, "gmail:thread:1", false).await.unwrap();
        assert!(tired(&db, "gmail:promo@shop.fr").await);
        soften(&mut a);
        assert_eq!((a.level, a.score), (Level::Briefing, Some(6.5)));
        felt(&db, "gmail:thread:1", true).await.unwrap();
        assert!(!tired(&db, "gmail:promo@shop.fr").await);
        let mut critical = Alert::new("bank:x", Level::Urgent, "bank", "Découvert", "");
        critical.score = Some(9.5);
        soften(&mut critical);
        assert_eq!(critical.level, Level::Urgent);
    }
}
