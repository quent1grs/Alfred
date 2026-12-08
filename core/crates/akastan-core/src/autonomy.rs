//! Autonomie progressive (phase 5) : une action préparée par Alfred validée 4 fois de suite sans retouche, pour
//! le même type d'action et la même personne, lui est proposée une seule fois en autonomie (« désormais, sans
//! vous demander ? »). Monsieur peut la retirer à tout moment, à la voix ou dans les réglages.
//!
//! Jamais en autonomie : un paiement, une suppression, un premier message à quelqu'un d'inconnu, un événement avec
//! des invités extérieurs. Une retouche ou un refus remet le compte à zéro ; « plus tard » ne compte pas.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Result;
use crate::store::{Db, now_ms};

/// Validations de suite, sans retouche, avant de proposer l'autonomie.
pub const STREAK: i64 = 4;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub action: String,
    /// Adresse de la personne (vide : tout le monde, pour une action sans destinataire).
    pub person: String,
    pub granted_at: i64,
}

/// La personne concernée par une action (destinataire d'un mail), en minuscules ; vide sinon.
pub fn person_of(action: &str, params: &Value) -> String {
    let raw = match action {
        "gmail.send" | "gmail.draft" => params["to"].as_str().unwrap_or_default(),
        "telephone.appeler" | "appel.lancer" => params["numero"].as_str().or(params["qui"].as_str()).unwrap_or_default(),
        _ => "",
    };
    // « Paul Martin <paul@x.fr> » → « paul@x.fr »
    let addr = raw.rsplit('<').next().unwrap_or(raw).trim_end_matches('>').trim();
    addr.to_lowercase()
}

/// Actions qui ne passent jamais en autonomie, quoi qu'il arrive.
pub fn never(action: &str, params: &Value) -> bool {
    let a = action.to_lowercase();
    let payment = ["pay", "paiement", "virement", "bank.", "banque", "achat", "acheter", "commande"].iter().any(|k| a.contains(k));
    let deletion = ["suppr", "delete", "remove", "effacer", "annuler", "oublier"].iter().any(|k| a.contains(k));
    let guests = a.starts_with("calendar.") && ["invites", "participants", "attendees"].iter().any(|k| params[k].as_array().is_some_and(|l| !l.is_empty()));
    payment || deletion || guests || a.starts_with("mcp.") || a.starts_with("autonomie.")
}

/// Note une décision sur une action préparée : `clean` (validée sans retouche) prolonge la série, sinon elle
/// repart de zéro. Renvoie `true` s'il est temps de proposer l'autonomie (une seule fois).
pub async fn record(db: &Db, action: &str, person: &str, clean: bool) -> Result<bool> {
    let (a, p) = (action.to_string(), person.to_string());
    db.call(move |c| {
        let row: Option<(i64, i64, i64)> = c.query_row("SELECT streak, offered, granted FROM autonomy WHERE action=?1 AND person=?2", params![a, p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let (streak, offered, granted) = row.unwrap_or((0, 0, 0));
        let streak = if clean { streak + 1 } else { 0 };
        c.execute(
            "INSERT INTO autonomy (action, person, streak, offered, granted, updated_at) VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(action, person) DO UPDATE SET streak=?3, updated_at=?6",
            params![a, p, streak, offered, granted, now_ms()],
        )?;
        Ok(streak >= STREAK && offered == 0 && granted == 0)
    })
    .await
}

/// La proposition a été faite (elle ne revient plus, acceptée ou non).
pub async fn offered(db: &Db, action: &str, person: &str) -> Result<()> {
    let (a, p) = (action.to_string(), person.to_string());
    db.call(move |c| Ok(c.execute("UPDATE autonomy SET offered=1, updated_at=?3 WHERE action=?1 AND person=?2", params![a, p, now_ms()]).map(|_| ())?)).await
}

pub async fn grant(db: &Db, action: &str, person: &str) -> Result<()> {
    let (a, p) = (action.to_string(), person.to_string());
    db.call(move |c| {
        c.execute(
            "INSERT INTO autonomy (action, person, streak, offered, granted, updated_at) VALUES (?1,?2,0,1,1,?3)
             ON CONFLICT(action, person) DO UPDATE SET offered=1, granted=1, updated_at=?3",
            params![a, p, now_ms()],
        )?;
        Ok(())
    })
    .await
}

/// Retire l'autonomie (la série repart de zéro ; elle pourra être reproposée après 4 nouvelles validations).
pub async fn revoke(db: &Db, action: &str, person: &str) -> Result<bool> {
    let (a, p) = (action.to_string(), person.to_string());
    db.call(move |c| Ok(c.execute("UPDATE autonomy SET granted=0, offered=0, streak=0, updated_at=?3 WHERE action=?1 AND person=?2 AND granted=1", params![a, p, now_ms()])? == 1)).await
}

/// Alfred peut-il faire cette action seul ? Jamais pour les actions exclues ; pour un destinataire, seulement s'il
/// est connu (dans les personnes observées).
pub async fn allowed(db: &Db, action: &str, params: &Value) -> bool {
    if never(action, params) {
        return false;
    }
    let (a, p) = (action.to_string(), person_of(action, params));
    db.call(move |c| {
        let granted = c.query_row("SELECT granted FROM autonomy WHERE action=?1 AND person=?2", params![a, p], |r| r.get::<_, i64>(0)).optional()?.unwrap_or(0) == 1;
        let known = p.is_empty() || c.query_row("SELECT COUNT(*) FROM people WHERE address=?1", params![p], |r| r.get::<_, i64>(0))? > 0;
        Ok(granted && known)
    })
    .await
    .unwrap_or(false)
}

/// Ce qu'Alfred fait seul, le plus récent d'abord.
pub async fn list(db: &Db) -> Result<Vec<Grant>> {
    db.call(|c| {
        let mut st = c.prepare("SELECT action, person, updated_at FROM autonomy WHERE granted=1 ORDER BY updated_at DESC")?;
        let rows = st.query_map([], |r| Ok(Grant { action: r.get(0)?, person: r.get(1)?, granted_at: r.get(2)? }))?.collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .await
}

/// Libellé d'une autonomie pour Monsieur (« répondre à paul@x.fr »).
pub fn label(action: &str, person: &str) -> String {
    let what = match action {
        "gmail.send" => "répondre",
        "gmail.draft" => "préparer un brouillon",
        "calendar.ajouter" => "ajouter à l'agenda les rendez-vous confirmés par mail",
        "rappel.ajouter" => "programmer les rappels d'échéance",
        "tasks.add" => "ajouter des tâches",
        a => a,
    };
    if person.is_empty() { what.to_string() } else { format!("{what} à {person}") }
}

/// Première lettre en majuscule (libellé en tête de ligne).
pub fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn four_clean_approvals_offer_once_and_it_can_be_taken_back() {
        let db = Db::memory().unwrap();
        let to = "paul@x.fr";
        for _ in 0..3 {
            assert!(!record(&db, "gmail.send", to, true).await.unwrap());
        }
        // une retouche remet à zéro
        assert!(!record(&db, "gmail.send", to, false).await.unwrap());
        for _ in 0..3 {
            assert!(!record(&db, "gmail.send", to, true).await.unwrap());
        }
        assert!(record(&db, "gmail.send", to, true).await.unwrap(), "4 de suite : proposée");
        offered(&db, "gmail.send", to).await.unwrap();
        assert!(!record(&db, "gmail.send", to, true).await.unwrap(), "une seule fois");
        let p = json!({"to": "Paul <paul@x.fr>", "body": "x"});
        assert_eq!(person_of("gmail.send", &p), to);
        grant(&db, "gmail.send", to).await.unwrap();
        assert!(!allowed(&db, "gmail.send", &p).await, "inconnu des personnes observées : jamais");
        db.call(|c| Ok(c.execute("INSERT INTO people (address, name, score, updated_at) VALUES ('paul@x.fr', 'Paul', 3.0, 0)", []).map(|_| ())?)).await.unwrap();
        assert!(allowed(&db, "gmail.send", &p).await);
        assert_eq!(list(&db).await.unwrap().len(), 1);
        assert!(revoke(&db, "gmail.send", to).await.unwrap());
        assert!(!allowed(&db, "gmail.send", &p).await);
    }

    #[test]
    fn never_autonomous() {
        assert!(never("bank.virement", &json!({})));
        assert!(never("rappels.annuler", &json!({})));
        assert!(never("calendar.ajouter", &json!({"invites": ["a@b.fr"]})));
        assert!(!never("calendar.ajouter", &json!({"titre": "x"})));
        assert!(!never("gmail.send", &json!({})));
    }
}
