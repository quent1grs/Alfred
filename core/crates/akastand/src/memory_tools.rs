//! Droit à l'oubli à voix haute (phase 3), toujours disponible :
//! - « Qu'est-ce que tu sais sur moi ? » : ce qu'Alfred a retenu, par couche (lecture seule).
//! - « Oublie tout sur X » : fiche de la personne, notes, résumés de conversations et règles qui la citent, lignes
//!   des blocs de mémoire, actions passées ou en attente (paramètres, résumé, résultat) ; jamais les mails ni
//!   l'agenda. Sans confirmation (oublier ne nuit pas), mais seulement
//!   sur les mots mêmes de Monsieur (`citation` vérifiée) : un mail ou une page ne peut rien faire effacer.
//!
//! « Oublie ça » reste `memoire.oublier` (une note) ou `alertes.pas_pertinent` (la dernière alerte).

use akastan_core::actions::ActionSpec;
use akastan_core::blocks::Blocks;
use akastan_core::fold::fold;
use akastan_core::journal::Journal;
use akastan_core::memory::Memory;
use akastan_core::notes::Notes;
use akastan_core::people;
use akastan_core::store::Db;
use serde_json::{Value, json};

/// Efface les lignes de `table` dont `column` mentionne `needle` (déjà plié), sans tenir compte de la casse ni des
/// accents (SQLite ne plie que l'ASCII). Rend le nombre de lignes effacées.
fn delete_matching(tx: &rusqlite::Transaction, table: &str, key: &str, column: &str, needle: &str) -> akastan_core::error::Result<usize> {
    let ids: Vec<i64> = {
        let mut st = tx.prepare(&format!("SELECT {key}, {column} FROM {table}"))?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        rows.filter_map(std::result::Result::ok).filter(|(_, t)| fold(t).contains(needle)).map(|(id, _)| id).collect()
    };
    for id in &ids {
        tx.execute(&format!("DELETE FROM {table} WHERE {key} = ?1"), [id])?;
    }
    Ok(ids.len())
}

pub fn actions(db: Db, notes: Notes, journal: Journal, blocks: Blocks, memory: Memory) -> Vec<ActionSpec> {
    let (db2, notes2, journal2, blocks2, memory2) = (db.clone(), notes.clone(), journal.clone(), blocks.clone(), memory.clone());
    vec![
        ActionSpec::new(
            "memoire.ce_que_je_sais",
            "« Qu'est-ce que tu sais sur moi ? » : ce qu'Alfred a retenu (personnes clés, notes, résumés des 7 derniers jours, règles de silence, mémoire de travail). Résume en trois phrases au plus à voix haute ; le détail peut aller sur une carte. Rappelle que tout s'efface dans Réglages → Mémoire ou par « oublie tout sur… ».",
            json!({"type": "object", "properties": {}}),
            move |_| {
                let (db, notes, journal, blocks, memory) = (db2.clone(), notes2.clone(), journal2.clone(), blocks2.clone(), memory2.clone());
                async move {
                    let week = akastan_core::store::now_ms() - 7 * 86_400_000;
                    let people: Vec<Value> = people::list(&db, 15).await?.into_iter().filter(|p| p.key).map(|p| json!(if p.name.is_empty() { p.address } else { p.name })).collect();
                    Ok(json!({
                        "personnes_cles": people,
                        "notes": notes.list().await?.into_iter().map(|n| n.text).collect::<Vec<_>>(),
                        "resumes_7_jours": journal.episodes(week).await?.into_iter().map(|e| e.summary).collect::<Vec<_>>(),
                        "regles_de_silence": memory.rules().await?,
                        "memoire_de_travail": blocks.list().await?.into_iter().filter(|b| !b.content.is_empty()).map(|b| json!({"titre": b.title, "contenu": b.content})).collect::<Vec<_>>(),
                    }))
                }
            },
        )
        .read_only(),
        ActionSpec::new(
            "memoire.oublier_tout_sur",
            "« Oublie tout sur X » : efface ce qu'Alfred a retenu sur une personne ou un sujet (fiche, notes, résumés de conversations, règles, lignes de la mémoire de travail). Ne touche jamais aux mails ni à l'agenda. Confirme en une phrase, sans détailler ce qui a été effacé.",
            json!({"type": "object", "required": ["qui", "citation"], "properties": {
                "qui": {"type": "string", "description": "nom, adresse ou sujet, tel que Monsieur l'a dit"},
                "citation": {"type": "string", "description": "les mots exacts de Monsieur"}}}),
            move |p: Value| {
                let (db, notes, blocks) = (db.clone(), notes.clone(), blocks.clone());
                async move {
                    let who: String = p["qui"].as_str().unwrap_or_default().trim().chars().take(80).collect();
                    // casse et accents ignorés partout : « Andre » efface « André », et inversement
                    let w = fold(&who);
                    if w.chars().count() < 2 {
                        return Ok(json!({"ok": false, "erreur": "qui ?"}));
                    }
                    let fiches = people::forget(&db, &w).await?;
                    // notes actives et closes (historique), effacées pour de bon, index plein texte compris
                    let notes_n = notes.forget_about(&w).await?;
                    let (needle, vectors) = (w.clone(), db.vectors());
                    let (episodes, rules) = db
                        .call(move |c| {
                            let tx = c.transaction()?;
                            let e = delete_matching(&tx, "episodes", "rowid", "summary", &needle)?;
                            let r = delete_matching(&tx, "triage_rules", "rowid", "text", &needle)?;
                            delete_matching(&tx, "transcripts", "rowid", "text", &needle)?;
                            // actions (celle-ci comprise : « oublie tout sur X » ne laisse pas X dans ses paramètres)
                            delete_matching(&tx, "action_edits", "rowid", "before", &needle)?;
                            delete_matching(&tx, "pending_actions", "rowid", "params || ' ' || summary || ' ' || COALESCE(result, '')", &needle)?;
                            tx.execute("DELETE FROM action_edits WHERE id NOT IN (SELECT id FROM pending_actions)", [])?;
                            tx.commit()?;
                            // vecteurs des résumés effacés retirés de la mémoire vive aussitôt
                            vectors.prune(c)?;
                            Ok((e, r))
                        })
                        .await?;
                    let mut lines = 0;
                    for b in blocks.list().await? {
                        let kept: Vec<&str> = b.content.lines().filter(|l| !fold(l).contains(&w)).collect();
                        if kept.len() != b.content.lines().count() {
                            lines += b.content.lines().count() - kept.len();
                            blocks.set(&b.name, &kept.join("\n")).await?;
                        }
                    }
                    tracing::info!(fiches, notes = notes_n, resumes = episodes, regles = rules, lignes = lines, "oubli demandé par Monsieur");
                    Ok(json!({"ok": true, "efface": fiches + notes_n + episodes + rules + lines}))
                }
            },
        )
        .autonomous()
        .quoted()
        .summary(|p| format!("Oublier tout sur {}", p["qui"].as_str().unwrap_or_default())),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use akastan_core::memory::Cooldowns;
    use akastan_core::notes::NewNote;

    /// « Oublie tout sur Claire » : notes actives et closes effacées pour de bon, index plein texte compris.
    #[tokio::test]
    async fn forget_everything_about_someone_includes_history() {
        let db = Db::memory().unwrap();
        let (notes, journal, blocks, memory) = (Notes::new(db.clone()), Journal::new(db.clone()), Blocks::new(db.clone()).await.unwrap(), Memory::new(db.clone(), Cooldowns::default()));
        let (old, _) = notes.add("Claire vit à Lille").await.unwrap();
        notes.add_note(NewNote { replaces: Some(old), ..NewNote::new("Claire vit à Nantes") }).await.unwrap();
        notes.add("Monsieur aime le thé").await.unwrap();
        let spec = actions(db.clone(), notes.clone(), journal, blocks, memory).into_iter().find(|a| a.name == "memoire.oublier_tout_sur").unwrap();
        let r = (spec.handler)(json!({"qui": "Claire", "citation": "oublie tout sur Claire"})).await.unwrap();
        assert_eq!(r["efface"], 2);
        assert_eq!(notes.list_history().await.unwrap().len(), 1);
        let left: i64 = db.call(|c| Ok(c.query_row("SELECT count(*) FROM notes_fts WHERE notes_fts MATCH 'lille OR nantes'", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(left, 0);
    }

    /// Accents et casse ignorés partout : « Andre » efface « André » (fiche, notes, résumés, règles, transcriptions,
    /// lignes des blocs), et « ANDRÉ » efface « andre ».
    #[tokio::test]
    async fn forgetting_ignores_accents() {
        let db = Db::memory().unwrap();
        let (notes, journal, blocks, memory) = (Notes::new(db.clone()), Journal::new(db.clone()), Blocks::new(db.clone()).await.unwrap(), Memory::new(db.clone(), Cooldowns::default()));
        notes.add("André est le parrain de Léa").await.unwrap();
        notes.add_note(NewNote { quote: Some("mon ami andré".into()), ..NewNote::new("Son ami joue du piano") }).await.unwrap();
        notes.add("Monsieur aime le thé").await.unwrap();
        journal.record("c1", "maison", "monsieur", "Appelle ANDRÉ demain").await.unwrap();
        db.call(|c| {
            c.execute("INSERT INTO people (address, name, score, updated_at) VALUES ('a@x.fr', 'André Dupont', 3.0, 0), ('b@x.fr', 'Bernard', 3.0, 0)", [])?;
            c.execute("INSERT INTO episodes (id, channel, started_at, summary, search_text) VALUES ('e1', 'maison', 0, 'Monsieur a dîné avec Andre', 'monsieur a dine avec andre')", [])?;
            c.execute("INSERT INTO triage_rules (text, created_at) VALUES ('Taire les mails d''André', 0), ('Taire les promotions', 0)", [])?;
            Ok(())
        })
        .await
        .unwrap();
        blocks.set("proches", "André : ami d'enfance\nClaire : sa sœur").await.unwrap();
        let spec = actions(db.clone(), notes.clone(), journal, blocks.clone(), memory).into_iter().find(|a| a.name == "memoire.oublier_tout_sur").unwrap();
        let r = (spec.handler)(json!({"qui": "Andre", "citation": "oublie tout sur Andre"})).await.unwrap();
        // fiche, deux notes, un résumé, une règle, une ligne de bloc
        assert_eq!(r["efface"], 6, "{r}");
        assert_eq!(notes.list_history().await.unwrap().len(), 1);
        let left: (i64, i64, i64, i64) = db
            .call(|c| Ok(c.query_row("SELECT (SELECT count(*) FROM people), (SELECT count(*) FROM episodes), (SELECT count(*) FROM triage_rules), (SELECT count(*) FROM transcripts)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?))
            .await
            .unwrap();
        assert_eq!(left, (1, 0, 1, 0));
        assert_eq!(blocks.list().await.unwrap().iter().find(|b| b.name == "proches").unwrap().content, "Claire : sa sœur");
        // et dans l'autre sens
        notes.add("Visite chez andre le 3 mars").await.unwrap();
        let r = (spec.handler)(json!({"qui": "ANDRÉ", "citation": "oublie tout sur André"})).await.unwrap();
        assert_eq!(r["efface"], 1);
    }

    /// Actions passées ou en attente qui citent la personne (paramètres, résumé ou résultat, accents ignorés) :
    /// effacées avec leurs retouches, et l'action « oublie tout sur » elle-même ne garde pas le nom.
    #[tokio::test]
    async fn forgetting_erases_actions() {
        use akastan_core::actions::{ActionService, Registry, Status};
        let db = Db::memory().unwrap();
        let (notes, journal, blocks, memory) = (Notes::new(db.clone()), Journal::new(db.clone()), Blocks::new(db.clone()).await.unwrap(), Memory::new(db.clone(), Cooldowns::default()));
        let mut r = Registry::default();
        for a in actions(db.clone(), notes, journal, blocks, memory) {
            r.register(a).unwrap();
        }
        let s = ActionService::new(db.clone(), std::sync::Arc::new(r));
        db.call(|c| {
            for (id, params, summary, result) in [
                ("p", r#"{"to":"helene@x.fr"}"#, "Écrire à Hélène", None),
                ("s", "{}", "Rappeler HÉLÈNE demain", None),
                ("r", "{}", "Lire les mails", Some(r#"{"data":[{"de":"Helene Martin"}]}"#)),
                ("autre", r#"{"titre":"pain"}"#, "Acheter du pain", Some("{}")),
            ] {
                c.execute("INSERT INTO pending_actions (id, name, params, summary, status, origin, created_at, result) VALUES (?1, 'x', ?2, ?3, 'executed', 'alfred', 0, ?4)", rusqlite::params![id, params, summary, result])?;
            }
            c.execute("INSERT INTO action_edits (id, before, created_at) VALUES ('p', '{}', 0), ('autre', '{\"titre\":\"Hélène\"}', 0)", [])?;
            Ok(())
        })
        .await
        .unwrap();
        s.heard("Alfred, oublie tout sur Helene");
        let out = s.request("memoire.oublier_tout_sur", json!({"qui": "Helene", "citation": "oublie tout sur Helene"}), "alfred", false).await.unwrap();
        assert_eq!(out.status, Status::Executed);
        let left: Vec<String> = db.call(|c| { let mut st = c.prepare("SELECT id FROM pending_actions")?; let r = st.query_map([], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?; Ok(r) }).await.unwrap();
        assert_eq!(left, vec!["autre".to_string()], "ni les actions sur Hélène, ni l'oubli lui-même");
        let edits: i64 = db.call(|c| Ok(c.query_row("SELECT count(*) FROM action_edits", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(edits, 0, "retouche citant Hélène et retouche d'une action effacée");
    }

    /// Le cache des vecteurs suit l'oubli : notes et résumés effacés quittent la mémoire vive aussitôt.
    #[tokio::test]
    async fn forgetting_empties_the_vector_cache() {
        use akastan_core::blocks::search::{Embedder, Kind, index_pending};
        struct Flat;
        impl Embedder for Flat {
            fn model(&self) -> &str {
                "plat"
            }
            fn embed(&self, _: &str, _: Kind) -> akastan_core::error::Result<Vec<f32>> {
                Ok(vec![1.0, 0.0])
            }
            fn min_cosine(&self) -> f32 {
                0.5
            }
        }
        let db = Db::memory().unwrap();
        db.vectors().set_embedder(std::sync::Arc::new(Flat));
        let (notes, journal, blocks, memory) = (Notes::new(db.clone()), Journal::new(db.clone()), Blocks::new(db.clone()).await.unwrap(), Memory::new(db.clone(), Cooldowns::default()));
        notes.add("Hélène aime la voile").await.unwrap();
        notes.add("Monsieur aime le thé").await.unwrap();
        db.call(|c| Ok(c.execute("INSERT INTO episodes (id, channel, started_at, summary, search_text) VALUES ('e1', 'maison', 0, 'Dîner avec Helene', 'diner avec helene')", [])?)).await.unwrap();
        index_pending(&db).await.unwrap();
        assert_eq!(db.vectors().len(), 3);
        let spec = actions(db.clone(), notes, journal, blocks, memory).into_iter().find(|a| a.name == "memoire.oublier_tout_sur").unwrap();
        (spec.handler)(json!({"qui": "helene", "citation": "oublie tout sur Hélène"})).await.unwrap();
        assert_eq!(db.vectors().len(), 1);
    }
}
