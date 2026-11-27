//! Mémoire durable d'Alfred : ce que Monsieur lui confie (préférences, personnes, projets, décisions, habitudes).
//!
//! Dans la base chiffrée, rechargée à chaque conversation, consultable et effaçable dans les réglages (page
//! Mémoire). Alfred écrit par les actions `memoire.noter` / `memoire.oublier` : après du contenu externe (mail,
//! page), une note demande l'accord de Monsieur, pour qu'un message piégé ne puisse pas s'installer dans sa mémoire.

use rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};

use crate::actions::ActionSpec;
use crate::error::{Error, Result};
use crate::store::{Db, now_ms};

/// Longueur maximale d'une note.
pub const MAX_LEN: usize = 300;
/// Nombre maximal de notes (au-delà, Alfred doit en oublier une).
pub const MAX_NOTES: usize = 300;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Note {
    pub id: String,
    pub text: String,
    pub created_at: i64,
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

fn add_sync(c: &mut rusqlite::Connection, text: &str) -> Result<(String, bool)> {
    let t = clean(text)?;
    let existing: Option<String> = c
        .query_row("SELECT id FROM notes WHERE lower(text) = lower(?1)", [&t], |r| r.get(0))
        .ok();
    if let Some(id) = existing {
        return Ok((id, false));
    }
    let n: i64 = c.query_row("SELECT count(*) FROM notes", [], |r| r.get(0))?;
    if n as usize >= MAX_NOTES {
        return Err(Error::InvalidParams("mémoire pleine : oubliez d'abord une note".into()));
    }
    let id = short_id();
    c.execute("INSERT INTO notes (id, text, created_at) VALUES (?1, ?2, ?3)", params![id, t, now_ms()])?;
    Ok((id, true))
}

fn list_sync(c: &mut rusqlite::Connection) -> Result<Vec<Note>> {
    let mut st = c.prepare("SELECT id, text, created_at FROM notes ORDER BY created_at")?;
    let rows = st.query_map([], |r| Ok(Note { id: r.get(0)?, text: r.get(1)?, created_at: r.get(2)? }))?.collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

impl Notes {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// Ajoute une note ; une note identique n'est pas dupliquée. Rend (id, nouvelle).
    pub async fn add(&self, text: &str) -> Result<(String, bool)> {
        let text = text.to_string();
        self.db.call(move |c| add_sync(c, &text)).await
    }

    pub async fn forget(&self, id: &str) -> Result<bool> {
        let id = id.trim().to_string();
        self.db.call(move |c| Ok(c.execute("DELETE FROM notes WHERE id = ?1", [&id])? == 1)).await
    }

    pub async fn list(&self) -> Result<Vec<Note>> {
        self.db.call(list_sync).await
    }

    // version synchrone, pour la fenêtre de réglages (fil de l'interface, requêtes minuscules)
    pub fn list_now(&self) -> Result<Vec<Note>> {
        self.db.blocking(list_sync)
    }
    pub fn forget_now(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.db.blocking(move |c| Ok(c.execute("DELETE FROM notes WHERE id = ?1", [&id])? == 1))
    }
    pub fn clear_now(&self) -> Result<usize> {
        self.db.blocking(|c| Ok(c.execute("DELETE FROM notes", [])?))
    }

    /// Bloc pour le cerveau : une note par ligne, avec son identifiant (pour l'oublier).
    pub async fn prompt(&self) -> String {
        let notes = self.list().await.unwrap_or_default();
        notes.iter().map(|n| format!("- [{}] {}", n.id, n.text)).collect::<Vec<_>>().join("\n")
    }

    /// Actions `memoire.noter` et `memoire.oublier`, sans validation sauf contexte contaminé.
    pub fn actions(&self) -> Vec<ActionSpec> {
        let (a, b) = (self.clone(), self.clone());
        vec![
            ActionSpec::new(
                "memoire.noter",
                "Retenir durablement un fait sur Monsieur : préférence, personne de son entourage, projet, décision, habitude. Une phrase autonome et datée si besoin (pas de « demain »). Jamais de secret.",
                json!({"type": "object", "required": ["texte"], "properties": {"texte": {"type": "string", "maxLength": MAX_LEN}}}),
                move |p: Value| {
                    let a = a.clone();
                    async move {
                        let (id, new) = a.add(p["texte"].as_str().unwrap_or_default()).await?;
                        Ok(json!({"ok": true, "id": id, "deja_connu": !new}))
                    }
                },
            )
            .autonomous()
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
        assert!(n.prompt().await.contains(&format!("[{id}] Monsieur préfère le thé au café")));
        assert!(n.forget(&id).await.unwrap());
        assert!(n.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn refuses_secrets_and_empty() {
        let n = Notes::new(Db::memory().unwrap());
        assert!(n.add("Le mot de passe de la box est 1234").await.is_err());
        assert!(n.add("   ").await.is_err());
        assert!(n.add(&"x".repeat(MAX_LEN + 1)).await.is_err());
    }
}
