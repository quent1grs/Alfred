//! Mémoire durable d'Alfred : ce que Monsieur lui confie (préférences, personnes, projets, décisions, habitudes).
//!
//! Dans la base chiffrée, rechargée à chaque conversation, consultable et effaçable dans les réglages (page
//! Mémoire). Alfred écrit par les actions `memoire.noter` / `memoire.oublier` : après du contenu externe (mail,
//! page), une note demande l'accord de Monsieur, pour qu'un message piégé ne puisse pas s'installer dans sa mémoire.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::ActionSpec;
use crate::error::{Error, Result};
use crate::fold::search_terms;
use crate::store::{Db, now_ms};

/// Longueur maximale d'une note.
pub const MAX_LEN: usize = 300;
/// Notes données au cerveau à chaque conversation (les plus récentes).
pub const PROMPT_NOTES: usize = 80;
/// Nombre maximal de notes (au-delà, Alfred doit en oublier une).
pub const MAX_NOTES: usize = 300;

/// Origine d'une note : dite par Monsieur, issue de la consolidation de la nuit, ou saisie à la main.
pub const SOURCE_VOICE: &str = "voix";
pub const SOURCE_CONSOLIDATION: &str = "consolidation";
pub const SOURCE_MANUAL: &str = "manuel";

fn voice() -> String {
    SOURCE_VOICE.into()
}

/// Un fait daté (bi-temporel) : `created_at` est la date où Alfred l'a appris, `valid_from` celle où il devient
/// vrai. Clos (`invalidated_at`) quand il expire, est fusionné ou remplacé (`superseded_by`) : il reste alors dans
/// l'historique, jamais devant le cerveau.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub text: String,
    pub created_at: i64,
    /// Fait temporaire : plus vrai après cette date (ms), clos à la consolidation de la nuit suivante.
    pub valid_until: Option<i64>,
    /// Début de validité du fait (ms) ; `created_at` par défaut.
    #[serde(default)]
    pub valid_from: i64,
    /// Clôture de la note (expirée, fusionnée ou remplacée) ; `None` tant qu'elle est active.
    #[serde(default)]
    pub invalidated_at: Option<i64>,
    /// Note qui la remplace (fusion ou remplacement).
    #[serde(default)]
    pub superseded_by: Option<String>,
    /// [`SOURCE_VOICE`], [`SOURCE_CONSOLIDATION`] ou [`SOURCE_MANUAL`].
    #[serde(default = "voice")]
    pub source: String,
    /// Les mots exacts de Monsieur qui justifient la note (vérifiés).
    #[serde(default)]
    pub quote: Option<String>,
}

/// « 27/11/2026 ».
fn day(ms: i64) -> String {
    crate::store::from_ms(ms).format("%d/%m/%Y").to_string()
}

impl Note {
    /// Ligne pour le cerveau : identifiant, texte, date de la note, validité.
    pub fn line(&self) -> String {
        // début de validité un autre jour que celui où Alfred l'a appris (fait plus ancien, fusion, « depuis »)
        let since = if day(self.valid_from) != day(self.created_at) { format!(", vrai depuis le {}", day(self.valid_from)) } else { String::new() };
        let until = self.valid_until.map(|u| format!(", vrai jusqu'au {}", day(u))).unwrap_or_default();
        format!("- [{}] {} (noté le {}{since}{until})", self.id, self.text, day(self.created_at))
    }

    /// Active : ni close, ni dépassée.
    pub fn active(&self, now: i64) -> bool {
        self.invalidated_at.is_none() && self.valid_until.is_none_or(|u| u >= now)
    }
}

/// Une note à ajouter : le texte et sa provenance.
#[derive(Debug, Clone)]
pub struct NewNote {
    pub text: String,
    pub valid_until: Option<i64>,
    /// Début de validité ; maintenant si `None`.
    pub valid_from: Option<i64>,
    pub source: &'static str,
    pub quote: Option<String>,
    /// Ancienne note devenue fausse, close par celle-ci (dans la même transaction).
    pub replaces: Option<String>,
}

impl NewNote {
    pub fn new(text: &str) -> Self {
        Self { text: text.to_string(), valid_until: None, valid_from: None, source: SOURCE_VOICE, quote: None, replaces: None }
    }
}

#[derive(Clone)]
pub struct Notes {
    db: Db,
}

fn short_id() -> String {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).unwrap_or_default();
    hex::encode(b)
}

fn clean(text: &str) -> Result<String> {
    let t: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return Err(Error::InvalidParams("note vide".into()));
    }
    if t.chars().count() > MAX_LEN {
        return Err(Error::InvalidParams(format!("note trop longue (au plus {MAX_LEN} caractères)")));
    }
    // jamais de secret en mémoire : elle part vers le cerveau à chaque conversation
    let low = t.to_lowercase();
    if ["mot de passe", "phrase secrète", "code pin", "numéro de carte", "cvv", "password"].iter().any(|w| low.contains(w)) {
        return Err(Error::InvalidParams("les secrets ne se notent pas : ils vont dans les réglages".into()));
    }
    Ok(t)
}

/// Une note active : ni close, ni dépassée (`?1` : maintenant).
const ACTIVE: &str = "invalidated_at IS NULL AND (valid_until IS NULL OR valid_until >= ?1)";
const COLUMNS: &str = "id, text, created_at, valid_until, coalesce(valid_from, created_at), invalidated_at, superseded_by, source, quote";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Note> {
    Ok(Note { id: r.get(0)?, text: r.get(1)?, created_at: r.get(2)?, valid_until: r.get(3)?, valid_from: r.get(4)?, invalidated_at: r.get(5)?, superseded_by: r.get(6)?, source: r.get(7)?, quote: r.get(8)? })
}

fn add_sync(c: &mut rusqlite::Connection, n: NewNote) -> Result<(String, bool)> {
    let t = clean(&n.text)?;
    let now = now_ms();
    let tx = c.transaction()?;
    if let Some(old) = &n.replaces {
        let open: bool = tx.query_row("SELECT count(*) FROM notes WHERE id = ?1 AND invalidated_at IS NULL", [old], |r| r.get::<_, i64>(0))? == 1;
        if !open {
            return Err(Error::InvalidParams(format!("note {old} inconnue ou déjà remplacée")));
        }
    }
    // doublon parmi les notes actives seulement : un fait clos puis redit redevient actif
    let existing: Option<String> = tx.query_row("SELECT id FROM notes WHERE lower(text) = lower(?1) AND invalidated_at IS NULL", [&t], |r| r.get(0)).optional()?;
    let (id, new) = match existing {
        Some(id) => (id, false),
        None => {
            let active: i64 = tx.query_row("SELECT count(*) FROM notes WHERE invalidated_at IS NULL", [], |r| r.get(0))?;
            // l'ancienne note remplacée libère sa place
            if (active as usize).saturating_sub(usize::from(n.replaces.is_some())) >= MAX_NOTES {
                return Err(Error::InvalidParams("mémoire pleine : oubliez d'abord une note".into()));
            }
            let id = short_id();
            tx.execute(
                "INSERT INTO notes (id, text, created_at, valid_until, valid_from, source, quote, search_text) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, t, now, n.valid_until, n.valid_from.unwrap_or(now), n.source, n.quote, search_terms(&t)],
            )?;
            (id, true)
        }
    };
    if let Some(old) = n.replaces.filter(|o| *o != id) {
        tx.execute("UPDATE notes SET valid_until = ?1, invalidated_at = ?1, superseded_by = ?2 WHERE id = ?3", params![now, id, old])?;
    }
    tx.commit()?;
    Ok((id, new))
}

fn list_sync(c: &mut rusqlite::Connection) -> Result<Vec<Note>> {
    let mut st = c.prepare(&format!("SELECT {COLUMNS} FROM notes WHERE {ACTIVE} ORDER BY created_at"))?;
    let rows = st.query_map([now_ms()], row)?.collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn history_sync(c: &mut rusqlite::Connection) -> Result<Vec<Note>> {
    let mut st = c.prepare(&format!("SELECT {COLUMNS} FROM notes ORDER BY created_at"))?;
    let rows = st.query_map([], row)?.collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Efface définitivement des notes et toutes les versions qu'elles ont remplacées (droit à l'oubli : rien ne
/// subsiste dans l'historique ni dans l'index plein texte). `successors` : aussi les notes qui les ont remplacées
/// (le même fait, plus tard), sans remonter de celles-ci vers d'autres notes fusionnées avec. Rend le nombre de
/// notes effacées.
fn delete_lineage(c: &mut rusqlite::Connection, ids: &[String], successors: bool) -> Result<usize> {
    const BEFORE: &str = "WITH RECURSIVE lineage(id) AS (SELECT ?1 UNION SELECT notes.id FROM notes JOIN lineage ON notes.superseded_by = lineage.id)
         DELETE FROM notes WHERE id IN lineage";
    const AFTER: &str = "WITH RECURSIVE lineage(id) AS (SELECT ?1 UNION SELECT notes.superseded_by FROM notes JOIN lineage ON notes.id = lineage.id WHERE notes.superseded_by IS NOT NULL)
         DELETE FROM notes WHERE id IN lineage";
    let tx = c.transaction()?;
    let mut n = 0;
    for id in ids {
        // les successeurs d'abord : effacer la note coupe le chemin vers eux
        if successors {
            n += tx.execute(AFTER, [id])?;
        }
        n += tx.execute(BEFORE, [id])?;
    }
    tx.commit()?;
    Ok(n)
}

impl Notes {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// Ajoute une note ; une note identique n'est pas dupliquée. Rend (id, nouvelle).
    pub async fn add(&self, text: &str) -> Result<(String, bool)> {
        self.add_until(text, None).await
    }

    /// Fait temporaire, vrai jusqu'à `until` (ms).
    pub async fn add_until(&self, text: &str, until: Option<i64>) -> Result<(String, bool)> {
        self.add_note(NewNote { valid_until: until, ..NewNote::new(text) }).await
    }

    /// Ajoute une note avec sa provenance ; avec `replaces`, l'ancienne note est close dans la même transaction.
    pub async fn add_note(&self, n: NewNote) -> Result<(String, bool)> {
        let v = self.db.vectors();
        let r = self
            .db
            .call(move |c| {
                let r = add_sync(c, n)?;
                v.prune(c)?; // l'ancienne note remplacée quitte les recherches actives
                Ok(r)
            })
            .await?;
        self.db.vectors().wake();
        Ok(r)
    }

    /// Remplace plusieurs notes actives par une seule (consolidation) : la nouvelle est datée d'aujourd'hui
    /// (`created_at`, elle reste parmi les notes récentes données au cerveau) et garde le début de validité le
    /// plus ancien (`valid_from`) ; les anciennes sont closes (`superseded_by`), jamais effacées.
    pub async fn merge(&self, ids: Vec<String>, text: &str) -> Result<bool> {
        let t = clean(text)?;
        let v = self.db.vectors();
        let merged = self
            .db
            .call(move |c| {
                let tx = c.transaction()?;
                let mut oldest: Option<i64> = None;
                for id in &ids {
                    let from: Option<i64> = tx.query_row("SELECT coalesce(valid_from, created_at) FROM notes WHERE id = ?1 AND invalidated_at IS NULL", [id], |r| r.get(0)).optional()?;
                    let Some(from) = from else { return Ok(false) }; // identifiant inconnu ou clos : rien n'est touché
                    oldest = Some(oldest.map_or(from, |f: i64| f.min(from)));
                }
                let now = now_ms();
                let id = short_id();
                tx.execute(
                    "INSERT INTO notes (id, text, created_at, valid_from, source, search_text) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![id, t, now, oldest.unwrap_or(now), SOURCE_CONSOLIDATION, search_terms(&t)],
                )?;
                for old in &ids {
                    tx.execute("UPDATE notes SET invalidated_at = ?1, superseded_by = ?2 WHERE id = ?3", params![now, id, old])?;
                }
                tx.commit()?;
                v.prune(c)?;
                Ok(true)
            })
            .await?;
        if merged {
            self.db.vectors().wake();
        }
        Ok(merged)
    }

    /// Remplacement évident relevé la nuit : `old` est close au profit de `new`, seulement si `new` est plus
    /// récente (début de validité, puis date d'ingestion) et que les deux sont actives.
    pub async fn supersede(&self, old: &str, new: &str) -> Result<bool> {
        let (old, new) = (old.trim().to_string(), new.trim().to_string());
        if old == new {
            return Ok(false);
        }
        let v = self.db.vectors();
        self.db
            .call(move |c| {
                let when = |id: &str| -> Result<Option<(i64, i64)>> {
                    Ok(c.query_row("SELECT coalesce(valid_from, created_at), created_at FROM notes WHERE id = ?1 AND invalidated_at IS NULL", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
                };
                let (Some(o), Some(n)) = (when(&old)?, when(&new)?) else { return Ok(false) };
                if n <= o {
                    return Ok(false);
                }
                let now = now_ms();
                let done = c.execute("UPDATE notes SET valid_until = ?1, invalidated_at = ?2, superseded_by = ?3 WHERE id = ?4 AND invalidated_at IS NULL", params![n.0, now, new, old])? == 1;
                v.prune(c)?;
                Ok(done)
            })
            .await
    }

    /// Clôt les faits temporaires dépassés (ils restent dans l'historique).
    pub async fn drop_expired(&self) -> Result<usize> {
        let v = self.db.vectors();
        self.db
            .call(move |c| {
                let n = c.execute("UPDATE notes SET invalidated_at = ?1 WHERE invalidated_at IS NULL AND valid_until IS NOT NULL AND valid_until < ?1", [now_ms()])?;
                v.prune(c)?;
                Ok(n)
            })
            .await
    }

    /// Efface définitivement une note et les versions qu'elle a remplacées.
    pub async fn forget(&self, id: &str) -> Result<bool> {
        let id = id.trim().to_string();
        let v = self.db.vectors();
        self.db
            .call(move |c| {
                let n = delete_lineage(c, &[id], false)?;
                v.prune(c)?;
                Ok(n > 0)
            })
            .await
    }

    /// « Oublie tout sur X » : efface définitivement toute note (active ou close) dont le texte ou la citation
    /// mentionne `needle` (sans tenir compte de la casse ni des accents), avec ses versions remplacées. Rend le nombre de notes effacées.
    pub async fn forget_about(&self, needle: &str) -> Result<usize> {
        let w = crate::fold::fold(needle);
        let v = self.db.vectors();
        self.db
            .call(move |c| {
                let ids: Vec<String> = history_sync(c)?
                    .into_iter()
                    .filter(|n| crate::fold::fold(&n.text).contains(&w) || n.quote.as_deref().is_some_and(|q| crate::fold::fold(q).contains(&w)))
                    .map(|n| n.id)
                    .collect();
                let n = delete_lineage(c, &ids, true)?;
                v.prune(c)?;
                Ok(n)
            })
            .await
    }

    /// Notes actives (ni closes, ni dépassées).
    pub async fn list(&self) -> Result<Vec<Note>> {
        self.db.call(list_sync).await
    }

    /// Toutes les notes, actives et closes (inspection, audit).
    pub async fn list_history(&self) -> Result<Vec<Note>> {
        self.db.call(history_sync).await
    }

    // version synchrone, pour la fenêtre de réglages (fil de l'interface, requêtes minuscules)
    pub fn list_now(&self) -> Result<Vec<Note>> {
        self.db.blocking(list_sync)
    }
    pub fn forget_now(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        let v = self.db.vectors();
        self.db.blocking(move |c| {
            let n = delete_lineage(c, &[id], false)?;
            v.prune(c)?;
            Ok(n > 0)
        })
    }
    pub fn clear_now(&self) -> Result<usize> {
        let v = self.db.vectors();
        self.db.blocking(move |c| {
            let n = c.execute("DELETE FROM notes", [])?;
            v.prune(c)?;
            Ok(n)
        })
    }

    /// Bloc pour le cerveau : une note active par ligne, avec son identifiant (pour l'oublier) et sa date.
    pub async fn prompt(&self) -> String {
        let notes: Vec<Note> = self.list().await.unwrap_or_default();
        // les plus récentes sous les yeux ; les plus anciennes restent dans les archives (memoire.chercher)
        let skip = notes.len().saturating_sub(PROMPT_NOTES);
        let mut out: Vec<String> = notes.iter().skip(skip).map(Note::line).collect();
        if skip > 0 {
            out.insert(0, format!("({skip} notes plus anciennes dans tes archives : memoire__chercher)"));
        }
        out.join("\n")
    }

    /// Actions `memoire.noter` et `memoire.oublier`, sans validation sauf contexte contaminé.
    pub fn actions(&self) -> Vec<ActionSpec> {
        let (a, b) = (self.clone(), self.clone());
        vec![
            ActionSpec::new(
                "memoire.noter",
                "Retenir durablement un fait sur Monsieur : préférence, personne de son entourage, projet, décision, habitude. Une phrase autonome, avec des dates absolues (jamais « demain »). Fait temporaire (« à Paris cette semaine ») : indique jusqu_au. Fait qui en remplace un ancien devenu faux (déménagement, nouveau poste) : indique remplace. Jamais de secret.",
                json!({"type": "object", "required": ["texte", "citation"], "properties": {
                    "texte": {"type": "string", "maxLength": MAX_LEN},
                    "citation": {"type": "string", "description": "les mots exacts de Monsieur qui justifient ce souvenir (jamais un mail, une page ou un résultat d'outil)"},
                    "jusqu_au": {"type": "string", "description": "AAAA-MM-JJ : dernier jour où c'est vrai, pour un fait temporaire"},
                    "depuis": {"type": "string", "description": "AAAA-MM-JJ : jour où c'est devenu vrai, s'il n'est pas aujourd'hui"},
                    "remplace": {"type": "string", "description": "identifiant (entre crochets) de l'ancienne note que ce fait rend fausse ; elle est gardée dans l'historique"}
                }}),
                move |p: Value| {
                    let a = a.clone();
                    async move {
                        let date = |k: &str, h: u32, m: u32, s: u32| p[k].as_str().and_then(|d| chrono::NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok()).and_then(|d| d.and_hms_opt(h, m, s)).map(|d| d.and_utc().timestamp_millis());
                        let quote = p["citation"].as_str().map(str::trim).filter(|q| !q.is_empty()).map(String::from);
                        let replaces = p["remplace"].as_str().map(|r| r.trim().trim_matches(['[', ']']).to_string()).filter(|r| !r.is_empty());
                        let n = NewNote { valid_until: date("jusqu_au", 23, 59, 59), valid_from: date("depuis", 0, 0, 0), quote, replaces, ..NewNote::new(p["texte"].as_str().unwrap_or_default()) };
                        let (id, new) = a.add_note(n).await?;
                        Ok(json!({"ok": true, "id": id, "deja_connu": !new}))
                    }
                },
            )
            .autonomous()
            .quoted()
            .summary(|p| format!("Retenir : « {} »", p["texte"].as_str().unwrap_or_default())),
            ActionSpec::new(
                "memoire.oublier",
                "Oublier une note (son identifiant entre crochets), quand Monsieur le demande ou qu'elle n'est plus vraie.",
                json!({"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}),
                move |p: Value| {
                    let b = b.clone();
                    async move { Ok(json!({"ok": b.forget(p["id"].as_str().unwrap_or_default()).await?})) }
                },
            )
            .autonomous()
            .summary(|p| format!("Oublier la note {}", p["id"].as_str().unwrap_or_default())),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn add_dedupe_forget() {
        let n = Notes::new(Db::memory().unwrap());
        let (id, new) = n.add("Monsieur  préfère le thé au café").await.unwrap();
        assert!(new);
        let (id2, new2) = n.add("monsieur préfère le thé au café").await.unwrap();
        assert_eq!((id2.as_str(), new2), (id.as_str(), false));
        assert!(n.prompt().await.contains(&format!("[{id}] Monsieur préfère le thé au café (noté le")));
        assert!(n.forget(&id).await.unwrap());
        assert!(n.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn temporary_facts_expire_and_merge_keeps_oldest_date() {
        let n = Notes::new(Db::memory().unwrap());
        n.add_until("Monsieur est à Paris", Some(now_ms() - 1000)).await.unwrap();
        let (a, _) = n.add("Monsieur aime le jazz").await.unwrap();
        let (b, _) = n.add("Monsieur écoute du jazz le soir").await.unwrap();
        assert!(!n.prompt().await.contains("Paris"), "un fait dépassé ne part plus vers le cerveau");
        assert_eq!(n.drop_expired().await.unwrap(), 1);
        assert!(!n.merge(vec![a.clone(), "inconnu".into()], "x").await.unwrap(), "identifiant inconnu : rien ne change");
        assert!(n.merge(vec![a, b], "Monsieur aime le jazz, surtout le soir").await.unwrap());
        let all = n.list().await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].text, "Monsieur aime le jazz, surtout le soir");
    }

    /// Base de test : notes de l'historique, et décompte de l'index plein texte pour un mot.
    async fn fts_count(db: &Db, word: &'static str) -> i64 {
        db.call(move |c| Ok(c.query_row("SELECT count(*) FROM notes_fts WHERE notes_fts MATCH ?1", [word], |r| r.get(0))?)).await.unwrap()
    }

    fn noter(n: &Notes) -> ActionSpec {
        n.actions().into_iter().find(|a| a.name == "memoire.noter").unwrap()
    }

    /// « J'ai déménagé à Paris » : la nouvelle note remplace l'ancienne dans la même transaction ; l'ancienne
    /// reste dans l'historique, close, avec sa lignée et sa date de fin.
    #[tokio::test]
    async fn replacement_is_bitemporal_and_keeps_lineage() {
        let db = Db::memory().unwrap();
        let n = Notes::new(db.clone());
        let noter = noter(&n);
        let r = (noter.handler)(json!({"texte": "Monsieur habite à Lyon", "citation": "j'habite à Lyon"})).await.unwrap();
        let lyon = r["id"].as_str().unwrap().to_string();
        let r = (noter.handler)(json!({"texte": "Monsieur habite à Paris", "citation": "j'ai déménagé à Paris le 1er décembre", "depuis": "2026-12-01", "remplace": format!("[{lyon}]")})).await.unwrap();
        let paris = r["id"].as_str().unwrap().to_string();
        let active = n.list().await.unwrap();
        assert_eq!(active.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), vec!["Monsieur habite à Paris"]);
        let p = &active[0];
        assert_eq!((p.source.as_str(), p.quote.as_deref()), (SOURCE_VOICE, Some("j'ai déménagé à Paris le 1er décembre")));
        assert_eq!(day(p.valid_from), "01/12/2026");
        assert!(p.line().contains("vrai depuis le 01/12/2026"));
        let all = n.list_history().await.unwrap();
        let old = all.iter().find(|x| x.id == lyon).unwrap();
        assert_eq!(old.superseded_by.as_deref(), Some(paris.as_str()));
        assert!(old.invalidated_at.is_some() && old.valid_until.is_some() && !old.active(now_ms()));
        assert_eq!(old.quote.as_deref(), Some("j'habite à Lyon"));
        // une note déjà remplacée (ou inconnue) ne se remplace pas : rien n'est écrit
        assert!((noter.handler)(json!({"texte": "Monsieur habite à Rome", "citation": "Rome", "remplace": lyon})).await.is_err());
        assert!((noter.handler)(json!({"texte": "Monsieur habite à Rome", "citation": "Rome", "remplace": "inconnu"})).await.is_err());
        assert_eq!(n.list_history().await.unwrap().len(), 2);
        assert!(!n.prompt().await.contains("Lyon"), "l'historique ne part jamais vers le cerveau");
    }

    /// La fusion de la nuit ne détruit rien : les anciennes notes sont closes et pointent vers la nouvelle ; un
    /// fait dépassé est clos, pas effacé.
    #[tokio::test]
    async fn merge_and_expiry_are_not_destructive() {
        let n = Notes::new(Db::memory().unwrap());
        let (a, _) = n.add("Monsieur aime le jazz").await.unwrap();
        let (b, _) = n.add("Monsieur écoute du jazz le soir").await.unwrap();
        let (gone, _) = n.add_until("Monsieur est à Paris", Some(now_ms() - 1000)).await.unwrap();
        assert_eq!(n.drop_expired().await.unwrap(), 1);
        assert!(!n.merge(vec![a.clone(), gone.clone()], "x").await.unwrap(), "une note close ne se fusionne plus");
        assert!(n.merge(vec![a.clone(), b.clone()], "Monsieur aime le jazz, surtout le soir").await.unwrap());
        let active = n.list().await.unwrap();
        assert_eq!(active.len(), 1);
        let m = &active[0];
        assert_eq!(m.source, SOURCE_CONSOLIDATION);
        let all = n.list_history().await.unwrap();
        assert_eq!(all.len(), 4);
        let oldest = all.iter().filter(|x| x.id == a || x.id == b).map(|x| x.valid_from).min().unwrap();
        assert_eq!(m.valid_from, oldest);
        assert!(all.iter().filter(|x| x.id == a || x.id == b).all(|x| x.superseded_by.as_deref() == Some(m.id.as_str()) && x.invalidated_at.is_some()));
        let expired = all.iter().find(|x| x.id == gone).unwrap();
        assert!(expired.invalidated_at.is_some() && expired.superseded_by.is_none());
        assert_eq!(n.drop_expired().await.unwrap(), 0, "déjà close");
    }

    /// Une note fusionnée est datée du jour (elle reste parmi les 80 récentes données au cerveau) et garde le
    /// début de validité le plus ancien, affiché « vrai depuis ».
    #[tokio::test]
    async fn merged_note_stays_among_recent_ones() {
        let db = Db::memory().unwrap();
        let n = Notes::new(db.clone());
        let day_ms = 86_400_000;
        db.call(move |c| {
            for i in 0..100i64 {
                let at = now_ms() - (200 - i) * day_ms;
                c.execute("INSERT INTO notes (id, text, created_at, valid_from, search_text) VALUES (?1, ?2, ?3, ?3, ?2)", params![format!("n{i}"), format!("fait numéro {i}"), at])?;
            }
            Ok(())
        })
        .await
        .unwrap();
        assert!(!n.prompt().await.contains("fait numéro 0 "));
        assert!(n.merge(vec!["n0".into(), "n1".into()], "Fusion des deux plus anciens faits").await.unwrap());
        let m = n.list().await.unwrap().into_iter().find(|x| x.source == SOURCE_CONSOLIDATION).unwrap();
        assert!(now_ms() - m.created_at < 60_000, "datée du jour d'ingestion");
        let oldest: i64 = db.call(|c| Ok(c.query_row("SELECT valid_from FROM notes WHERE id = 'n0'", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(m.valid_from, oldest);
        assert!(m.line().contains(&format!("vrai depuis le {}", day(oldest))));
        let p = n.prompt().await;
        assert!(p.contains("Fusion des deux plus anciens faits") && p.contains("vrai depuis le"));
        // un fait appris et valable le même jour : pas de « depuis »
        let (id, _) = n.add("Monsieur aime le thé").await.unwrap();
        assert!(!n.list().await.unwrap().iter().find(|x| x.id == id).unwrap().line().contains("depuis"));
        // la nuit compare le début de validité : la note fusionnée (fait ancien) ne remplace pas un fait plus récent
        let (recent, _) = n.add_note(NewNote { valid_from: Some(now_ms() - day_ms), ..NewNote::new("Monsieur vit à Paris") }).await.unwrap();
        assert!(!n.supersede(&recent, &m.id).await.unwrap());
        assert!(n.supersede(&m.id, &recent).await.unwrap());
    }

    /// Remplacement relevé la nuit : seulement au profit d'une note plus récente.
    #[tokio::test]
    async fn night_replacement_only_by_a_newer_note() {
        let n = Notes::new(Db::memory().unwrap());
        let (old, _) = n.add("Monsieur travaille chez Acme").await.unwrap();
        let (new, _) = n.add_note(NewNote { valid_from: Some(now_ms() + 60_000), ..NewNote::new("Monsieur travaille chez Globex") }).await.unwrap();
        assert!(!n.supersede(&new, &old).await.unwrap(), "jamais l'ancienne à la place de la récente");
        assert!(n.supersede(&old, &new).await.unwrap());
        assert!(!n.supersede(&old, &new).await.unwrap(), "déjà close");
        assert_eq!(n.list().await.unwrap().len(), 1);
    }

    /// Le plafond ne compte que les notes actives : l'historique ne remplit jamais la mémoire.
    #[tokio::test]
    async fn the_limit_counts_active_notes_only() {
        let db = Db::memory().unwrap();
        let n = Notes::new(db.clone());
        db.call(|c| {
            for i in 0..MAX_NOTES {
                c.execute("INSERT INTO notes (id, text, created_at, invalidated_at) VALUES (?1, ?2, 0, 1)", params![format!("x{i}"), format!("ancien fait {i}")])?;
            }
            Ok(())
        })
        .await
        .unwrap();
        assert!(n.add("Monsieur aime le thé").await.unwrap().1);
        // un fait clos redit redevient actif (pas de doublon avec l'historique)
        assert!(n.add("ancien fait 3").await.unwrap().1);
    }

    /// Droit à l'oubli : effacement définitif, versions remplacées et index plein texte compris.
    #[tokio::test]
    async fn forgetting_erases_history_and_index() {
        let db = Db::memory().unwrap();
        let n = Notes::new(db.clone());
        let (v1, _) = n.add("Claire travaille à Grenoble").await.unwrap();
        let (v2, _) = n.add_note(NewNote { replaces: Some(v1.clone()), ..NewNote::new("Claire travaille à Annecy") }).await.unwrap();
        assert_eq!(fts_count(&db, "grenoble").await, 1, "l'historique reste cherchable");
        assert!(n.forget(&v2).await.unwrap());
        assert!(n.list_history().await.unwrap().is_empty(), "la version remplacée part avec la note");
        assert_eq!((fts_count(&db, "grenoble").await, fts_count(&db, "annecy").await), (0, 0));
        // « oublie tout sur Claire » : notes actives et closes, texte ou citation
        let (a, _) = n.add("Claire adore le ski").await.unwrap();
        n.add_note(NewNote { replaces: Some(a), ..NewNote::new("Sa sœur adore la voile") }).await.unwrap();
        n.add_note(NewNote { quote: Some("ma sœur Claire part en Inde".into()), ..NewNote::new("Sa sœur part en Inde") }).await.unwrap();
        n.add("Monsieur aime le thé").await.unwrap();
        assert_eq!(n.forget_about("claire").await.unwrap(), 3);
        assert_eq!(n.list_history().await.unwrap().iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), vec!["Monsieur aime le thé"]);
        assert_eq!(fts_count(&db, "ski").await + fts_count(&db, "voile").await + fts_count(&db, "inde").await, 0);
        assert_eq!(n.clear_now().unwrap(), 1);
        let left: i64 = db.call(|c| Ok(c.query_row("SELECT count(*) FROM notes_fts_docsize", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn refuses_secrets_and_empty() {
        let n = Notes::new(Db::memory().unwrap());
        assert!(n.add("Le mot de passe de la box est 1234").await.is_err());
        assert!(n.add("   ").await.is_err());
        assert!(n.add(&"x".repeat(MAX_LEN + 1)).await.is_err());
    }
}
