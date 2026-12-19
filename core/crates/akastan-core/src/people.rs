//! Mémoire structurée (phase 3) : les personnes de Monsieur et leur importance, **déduites de son comportement**,
//! jamais d'une liste à remplir. Recalculée chaque nuit, sans modèle, à partir des en-têtes de mails des 30
//! derniers jours (expéditeur, destinataires, dates, fils ; jamais le texte) et des invités de l'agenda.
//!
//! Note d'une personne : échanges dans les deux sens (ce que Monsieur écrit pèse double), réunions communes, et
//! vitesse à laquelle il lui répond. Les 15 premières sont « clés » : un de leurs mails pèse un peu plus pour le
//! Vigile. Tout reste dans la base chiffrée ; « oublie tout sur X » efface la fiche.

use std::collections::{HashMap, HashSet};

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::store::{Db, now_ms};

/// Nombre de contacts « clés ».
pub const KEY_COUNT: usize = 15;

/// Ce qui a été observé pour une adresse sur 30 jours.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Observed {
    pub name: String,
    pub sent: u32,
    pub received: u32,
    pub meetings: u32,
    /// Délais de réponse de Monsieur (minutes).
    pub replies_min: Vec<i64>,
    pub last_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub address: String,
    pub name: String,
    pub score: f64,
    pub key: bool,
    pub last_ms: i64,
}

/// Note d'importance : échanges (envoyés ×2), réunions ×3, bonus de réponse rapide (médiane).
pub fn score(o: &Observed) -> f64 {
    let mut r = o.replies_min.clone();
    r.sort_unstable();
    let reply = match r.get(r.len() / 2) {
        Some(m) if *m <= 60 => 6.0,
        Some(m) if *m <= 240 => 3.0,
        Some(m) if *m <= 1440 => 1.0,
        _ => 0.0,
    };
    // quelqu'un qui écrit sans jamais recevoir de réponse (prospection, notifications) ne compte presque pas
    let one_way = if o.sent == 0 && o.meetings == 0 { 0.2 } else { 1.0 };
    (2.0 * o.sent as f64 + o.received as f64 + 3.0 * o.meetings as f64 + reply) * one_way
}

/// Adresses automatiques : jamais des personnes.
pub fn automated(addr: &str) -> bool {
    ["no-reply", "noreply", "notification", "newsletter", "mailer-daemon", "donotreply", "ne-pas-repondre", "info@", "news@", "bounce"].iter().any(|k| addr.contains(k))
}

/// Remplace les fiches par le relevé du jour ; renvoie le nombre de contacts clés.
pub async fn rebuild(db: &Db, observed: HashMap<String, Observed>, me: &str) -> Result<usize> {
    let me = me.to_lowercase();
    let forgotten = forgotten(db).await?;
    let mut people: Vec<(String, Observed, f64)> = observed
        .into_iter()
        .filter(|(a, _)| a.contains('@') && *a != me && !automated(a) && !forgotten.iter().any(|f| crate::fold::contains(a, f)))
        .map(|(a, o)| {
            let s = score(&o);
            (a, o, s)
        })
        .filter(|(_, _, s)| *s >= 1.0)
        .collect();
    people.sort_by(|a, b| b.2.total_cmp(&a.2));
    let keys = people.len().min(KEY_COUNT);
    db.call(move |c| {
        let tx = c.transaction()?;
        tx.execute("DELETE FROM people", [])?;
        for (i, (a, o, s)) in people.iter().enumerate() {
            tx.execute(
                "INSERT INTO people (address, name, score, is_key, last_ms, updated_at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![a, o.name, s, (i < KEY_COUNT) as i64, o.last_ms, now_ms()],
            )?;
        }
        tx.commit()?;
        Ok(())
    })
    .await?;
    load_names(db).await?;
    Ok(keys)
}

/// Recharge le carnet des noms à masquer avant le cloud ([`Db::names`]) depuis les fiches.
pub async fn load_names(db: &Db) -> Result<usize> {
    let names: Vec<String> = db
        .call(|c| {
            let mut st = c.prepare("SELECT name FROM people WHERE name <> ''")?;
            let rows = st.query_map([], |r| r.get(0))?.collect::<std::result::Result<Vec<String>, _>>()?;
            Ok(rows)
        })
        .await?;
    let n = names.len();
    db.names().set_people(names);
    Ok(n)
}

pub async fn list(db: &Db, limit: usize) -> Result<Vec<Person>> {
    db.call(move |c| {
        let mut st = c.prepare("SELECT address, name, score, is_key, last_ms FROM people ORDER BY score DESC LIMIT ?1")?;
        let rows = st
            .query_map(params![limit as i64], |r| Ok(Person { address: r.get(0)?, name: r.get(1)?, score: r.get(2)?, key: r.get::<_, i64>(3)? == 1, last_ms: r.get(4)? }))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    })
    .await
}

/// Adresses des contacts clés.
pub async fn keys(db: &Db) -> Result<HashSet<String>> {
    Ok(list(db, KEY_COUNT).await?.into_iter().filter(|p| p.key).map(|p| p.address).collect())
}

/// « Oublie tout sur X » : efface les fiches qui correspondent (nom ou adresse, sans tenir compte de la casse ni
/// des accents) et retient de ne plus les recréer.
pub async fn forget(db: &Db, who: &str) -> Result<usize> {
    let w = crate::fold::fold(who.trim());
    if w.chars().count() < 2 {
        return Ok(0);
    }
    // le carnet des noms en mémoire est purgé tout de suite, avant même la base
    db.names().forget(&w);
    let n = db.call(move |c| {
        let tx = c.transaction()?;
        let hits: Vec<String> = {
            let mut st = tx.prepare("SELECT address, name FROM people")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.filter_map(std::result::Result::ok).filter(|(a, n)| crate::fold::fold(a).contains(&w) || crate::fold::fold(n).contains(&w)).map(|(a, _)| a).collect()
        };
        for a in &hits {
            tx.execute("DELETE FROM people WHERE address = ?1", [a])?;
        }
        tx.execute("INSERT OR IGNORE INTO forgotten (needle, created_at) VALUES (?1, ?2)", params![w, now_ms()])?;
        tx.commit()?;
        Ok(hits.len())
    })
    .await?;
    // fiches oubliées par leur adresse : leur nom quitte aussi le carnet en mémoire
    load_names(db).await?;
    Ok(n)
}

/// Ce que Monsieur a demandé d'oublier (jamais réappris).
pub async fn forgotten(db: &Db) -> Result<Vec<String>> {
    db.call(|c| {
        let mut st = c.prepare("SELECT needle FROM forgotten")?;
        let rows = st.query_map([], |r| r.get(0))?.collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(rows)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(sent: u32, received: u32, meetings: u32, replies: &[i64]) -> Observed {
        Observed { name: String::new(), sent, received, meetings, replies_min: replies.to_vec(), last_ms: 1 }
    }

    #[test]
    fn real_exchanges_outweigh_one_way_mail() {
        let colleague = score(&obs(4, 6, 2, &[20, 40, 90]));
        let prospect = score(&obs(0, 12, 0, &[]));
        assert!(colleague > 20.0);
        assert!(prospect < 3.0);
        assert!(automated("no-reply@sncf.fr"));
    }

    /// Noms des fiches masqués avant le cloud sans aucun modèle, en moins de 5 ms, avec IBAN et courriels ;
    /// une fiche oubliée quitte aussitôt le carnet en mémoire.
    #[tokio::test]
    async fn people_names_are_masked_instantly() {
        let db = Db::memory().unwrap();
        let mut o = HashMap::new();
        o.insert("andre@x.fr".to_string(), Observed { name: "André Lefèvre".into(), ..obs(5, 5, 1, &[30]) });
        rebuild(&db, o, "moi@x.fr").await.unwrap();
        let text = "Andre LEFEVRE demande un virement sur FR76 3000 6000 0112 3456 7890 189, réponse à andre@x.fr. Lefèvre attend.";
        let t = std::time::Instant::now();
        let mut tok = crate::anonymizer::Tokenizer::default();
        let out = tok.regex_pass(text);
        let out = tok.names_pass(&out, &db.names().index());
        let took = t.elapsed();
        assert_eq!(out, "[PERSON_1] demande un virement sur [IBAN_1], réponse à [EMAIL_1]. [PERSON_2] attend.");
        assert!(took < std::time::Duration::from_millis(5), "{took:?}");
        forget(&db, "andre@x.fr").await.unwrap();
        assert!(db.names().index().is_empty(), "fiche oubliée par son adresse : nom retiré de la mémoire");
    }

    #[tokio::test]
    async fn rebuild_ranks_and_forgets() {
        let db = Db::memory().unwrap();
        let mut o = HashMap::new();
        o.insert("claire@x.fr".to_string(), Observed { name: "Claire".into(), ..obs(5, 5, 1, &[30]) });
        o.insert("paul@x.fr".to_string(), obs(1, 1, 0, &[]));
        o.insert("moi@x.fr".to_string(), obs(9, 9, 9, &[]));
        o.insert("noreply@x.fr".to_string(), obs(0, 50, 0, &[]));
        assert_eq!(rebuild(&db, o.clone(), "moi@x.fr").await.unwrap(), 2);
        let l = list(&db, 10).await.unwrap();
        assert_eq!(l.iter().map(|p| p.address.as_str()).collect::<Vec<_>>(), vec!["claire@x.fr", "paul@x.fr"]);
        assert!(keys(&db).await.unwrap().contains("claire@x.fr"));
        assert_eq!(forget(&db, "Claire").await.unwrap(), 1);
        rebuild(&db, o, "moi@x.fr").await.unwrap();
        assert!(!keys(&db).await.unwrap().contains("claire@x.fr")); // jamais réapprise
    }
}
