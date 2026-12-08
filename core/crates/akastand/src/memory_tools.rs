//! Droit à l'oubli à voix haute (phase 3), toujours disponible :
//! - « Qu'est-ce que tu sais sur moi ? » : ce qu'Alfred a retenu, par couche (lecture seule).
//! - « Oublie tout sur X » : fiche de la personne, notes, résumés de conversations et règles qui la citent, lignes
//!   des blocs de mémoire ; jamais les mails ni l'agenda. Sans confirmation (oublier ne nuit pas), mais seulement
//!   sur les mots mêmes de Monsieur (`citation` vérifiée) : un mail ou une page ne peut rien faire effacer.
//!
//! « Oublie ça » reste `memoire.oublier` (une note) ou `alertes.pas_pertinent` (la dernière alerte).

use akastan_core::actions::ActionSpec;
use akastan_core::blocks::Blocks;
use akastan_core::journal::Journal;
use akastan_core::memory::Memory;
use akastan_core::notes::Notes;
use akastan_core::people;
use akastan_core::store::Db;
use rusqlite::params;
use serde_json::{Value, json};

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
                    let w = who.to_lowercase();
                    if w.chars().count() < 2 {
                        return Ok(json!({"ok": false, "erreur": "qui ?"}));
                    }
                    let fiches = people::forget(&db, &w).await?;
                    let mut notes_n = 0;
                    for n in notes.list().await?.into_iter().filter(|n| n.text.to_lowercase().contains(&w)) {
                        notes_n += notes.forget(&n.id).await? as usize;
                    }
                    let like = format!("%{w}%");
                    let (episodes, rules) = db
                        .call(move |c| {
                            let e = c.execute("DELETE FROM episodes WHERE lower(summary) LIKE ?1", params![like])?;
                            let r = c.execute("DELETE FROM triage_rules WHERE lower(text) LIKE ?1", params![like])?;
                            c.execute("DELETE FROM transcripts WHERE lower(text) LIKE ?1", params![like])?;
                            Ok((e, r))
                        })
                        .await?;
                    let mut lines = 0;
                    for b in blocks.list().await? {
                        let kept: Vec<&str> = b.content.lines().filter(|l| !l.to_lowercase().contains(&w)).collect();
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
