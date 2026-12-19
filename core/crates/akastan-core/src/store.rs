//! Persistance : SQLite chiffré (SQLCipher, AES-256). La clé vient du trousseau du système.
//!
//! Toutes les requêtes passent par [`Db::call`], qui exécute la fermeture sur un fil bloquant :
//! la boucle asynchrone n'attend jamais le disque.

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::error::{Error, Result};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS seen_events (
    fingerprint TEXT PRIMARY KEY,
    source      TEXT NOT NULL,
    topic       TEXT NOT NULL,
    first_seen  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS seen_events_source ON seen_events(source);
CREATE TABLE IF NOT EXISTS alert_state (
    topic            TEXT PRIMARY KEY,
    last_level       INTEGER NOT NULL DEFAULT 0,
    last_notified_at INTEGER,
    acked_level      INTEGER NOT NULL DEFAULT 0,
    acked_at         INTEGER,
    count            INTEGER NOT NULL DEFAULT 0,
    title            TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS alert_kinds (
    topic TEXT PRIMARY KEY,
    kind  TEXT NOT NULL,
    at    INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS indifference (
    kind       TEXT PRIMARY KEY,
    streak     INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS people (
    address    TEXT PRIMARY KEY,
    name       TEXT NOT NULL DEFAULT '',
    score      REAL NOT NULL,
    is_key     INTEGER NOT NULL DEFAULT 0,
    last_ms    INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS autonomy (
    action     TEXT NOT NULL,
    person     TEXT NOT NULL DEFAULT '',
    streak     INTEGER NOT NULL DEFAULT 0,
    offered    INTEGER NOT NULL DEFAULT 0,
    granted    INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (action, person)
);
CREATE TABLE IF NOT EXISTS action_edits (
    id         TEXT PRIMARY KEY,
    before     TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS forgotten (
    needle     TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS reservations (
    mail_id TEXT PRIMARY KEY,
    start_at INTEGER NOT NULL,
    data TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS triage_rules (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    text       TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS feed (
    id         TEXT PRIMARY KEY,
    topic      TEXT NOT NULL,
    level      INTEGER NOT NULL,
    source     TEXT NOT NULL,
    title      TEXT NOT NULL,
    body       TEXT NOT NULL DEFAULT '',
    reason     TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    dismissed  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS feed_topic ON feed(topic, dismissed);
CREATE TABLE IF NOT EXISTS pending_actions (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    params      TEXT NOT NULL,
    summary     TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL,
    origin      TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER,
    decided_at  INTEGER,
    decided_via TEXT,
    result      TEXT
);
CREATE INDEX IF NOT EXISTS pending_status ON pending_actions(status, created_at);
CREATE TABLE IF NOT EXISTS tasks (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    due        INTEGER,
    done       INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS kv (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
-- created_at : date d'ingestion ; valid_from : début de validité du fait ; invalidated_at : clôture (expiré, fusionné
-- ou remplacé par superseded_by). Une note close reste pour l'historique, jamais devant le cerveau.
CREATE TABLE IF NOT EXISTS notes (
    id             TEXT PRIMARY KEY,
    text           TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    valid_until    INTEGER,
    valid_from     INTEGER,
    search_text    TEXT,
    invalidated_at INTEGER,
    superseded_by  TEXT,
    source         TEXT NOT NULL DEFAULT 'voix',
    quote          TEXT,
    embedding      BLOB,
    embed_model    TEXT
);
CREATE TABLE IF NOT EXISTS transcripts (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    conv    TEXT NOT NULL,
    channel TEXT NOT NULL,
    at      INTEGER NOT NULL,
    role    TEXT NOT NULL,
    text    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS transcripts_conv ON transcripts(conv, at);
CREATE TABLE IF NOT EXISTS episodes (
    id         TEXT PRIMARY KEY,
    channel    TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    summary    TEXT NOT NULL,
    -- texte plié pour la recherche plein texte (voir `crate::fold::search_terms`)
    search_text TEXT,
    embedding   BLOB,
    embed_model TEXT
);
CREATE TABLE IF NOT EXISTS reminders (
    id      TEXT PRIMARY KEY,
    kind    TEXT NOT NULL,
    topic   TEXT NOT NULL,
    due_at  INTEGER NOT NULL,
    payload TEXT NOT NULL DEFAULT '{}'
);
-- rappels et alarmes déjà passés (gardés 60 jours) : Alfred s'en souvient
CREATE TABLE IF NOT EXISTS reminders_past (
    id      TEXT NOT NULL,
    kind    TEXT NOT NULL,
    topic   TEXT NOT NULL,
    due_at  INTEGER NOT NULL,
    payload TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS reminders_past_due ON reminders_past (due_at);
"#;

/// Déclencheurs qui tiennent l'index plein texte à jour (recréés à chaque ouverture, après le remplissage de
/// `search_text`).
const FTS_TRIGGERS: [&str; 6] = ["notes_fts_ai", "notes_fts_ad", "notes_fts_au", "episodes_fts_ai", "episodes_fts_ad", "episodes_fts_au"];

/// Après les colonnes ajoutées : index des notes actives, et recherche plein texte (FTS5, BM25) des notes et des
/// résumés sur leur colonne `search_text` (texte plié par [`crate::fold::search_terms`], écrit par Akastan),
/// tenue à jour par des déclencheurs. `secure-delete` : un mot effacé (droit à l'oubli) quitte aussi l'index
/// aussitôt, sans attendre une fusion de segments.
const SEARCH_SCHEMA: &str = r#"
CREATE INDEX IF NOT EXISTS notes_active ON notes(invalidated_at, valid_until);
CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(search_text, content='notes', content_rowid='rowid', tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS notes_fts_ai AFTER INSERT ON notes BEGIN
    INSERT INTO notes_fts(rowid, search_text) VALUES (new.rowid, new.search_text);
END;
CREATE TRIGGER IF NOT EXISTS notes_fts_ad AFTER DELETE ON notes BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, search_text) VALUES ('delete', old.rowid, old.search_text);
END;
CREATE TRIGGER IF NOT EXISTS notes_fts_au AFTER UPDATE OF search_text ON notes BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, search_text) VALUES ('delete', old.rowid, old.search_text);
    INSERT INTO notes_fts(rowid, search_text) VALUES (new.rowid, new.search_text);
END;
CREATE VIRTUAL TABLE IF NOT EXISTS episodes_fts USING fts5(search_text, content='episodes', content_rowid='rowid', tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS episodes_fts_ai AFTER INSERT ON episodes BEGIN
    INSERT INTO episodes_fts(rowid, search_text) VALUES (new.rowid, new.search_text);
END;
CREATE TRIGGER IF NOT EXISTS episodes_fts_ad AFTER DELETE ON episodes BEGIN
    INSERT INTO episodes_fts(episodes_fts, rowid, search_text) VALUES ('delete', old.rowid, old.search_text);
END;
CREATE TRIGGER IF NOT EXISTS episodes_fts_au AFTER UPDATE OF search_text ON episodes BEGIN
    INSERT INTO episodes_fts(episodes_fts, rowid, search_text) VALUES ('delete', old.rowid, old.search_text);
    INSERT INTO episodes_fts(rowid, search_text) VALUES (new.rowid, new.search_text);
END;
INSERT INTO notes_fts(notes_fts, rank) VALUES ('secure-delete', 1);
INSERT INTO episodes_fts(episodes_fts, rank) VALUES ('secure-delete', 1);
"#;

/// Remplit `search_text` là où il manque (lignes d'avant la recherche plein texte) ; rend le nombre de lignes.
fn fill_search_text(conn: &Connection, table: &str, column: &str) -> Result<usize> {
    let rows: Vec<(i64, String)> = {
        let mut st = conn.prepare(&format!("SELECT rowid, {column} FROM {table} WHERE search_text IS NULL"))?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?
    };
    for (id, text) in &rows {
        conn.execute(&format!("UPDATE {table} SET search_text = ?1 WHERE rowid = ?2"), params![crate::fold::search_terms(text), id])?;
    }
    Ok(rows.len())
}

/// Index plein texte d'une version précédente (sans `search_text`) : supprimé, il est reconstruit ensuite.
fn drop_old_fts(conn: &Connection, fts: &str) -> Result<()> {
    let sql: Option<String> = conn.query_row("SELECT sql FROM sqlite_master WHERE name = ?1", [fts], |r| r.get(0)).optional()?;
    if sql.is_some_and(|s| !s.contains("search_text")) {
        conn.execute_batch(&format!("DROP TABLE {fts}"))?;
    }
    Ok(())
}

/// Index plein texte qui ne couvre pas toute sa table (base d'avant la recherche), ou textes tout juste remplis : reconstruit depuis la
/// table (la colonne `search_text` fait foi).
fn rebuild_fts(conn: &Connection, fts: &str, table: &str, filled: usize) -> Result<()> {
    // `_docsize` : une ligne par document indexé (le compte de la table FTS5 lirait la table de contenu)
    let indexed: i64 = conn.query_row(&format!("SELECT count(*) FROM {fts}_docsize"), [], |r| r.get(0))?;
    let rows: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
    if filled > 0 || indexed != rows {
        conn.execute_batch(&format!("INSERT INTO {fts}({fts}) VALUES ('rebuild')"))?;
    }
    Ok(())
}

fn add_column(conn: &Connection, table: &str, column: &str, kind: &str) -> Result<()> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let exists = st.query_map([], |r| r.get::<_, String>(1))?.filter_map(std::result::Result::ok).any(|c| c == column);
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
    }
    Ok(())
}

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    /// Vecteurs de la recherche par le sens, en mémoire (voir [`crate::blocks::search`]).
    vectors: Arc<crate::blocks::search::Vectors>,
    /// Noms à masquer avant le cloud, en mémoire (voir [`crate::anonymizer::NameBook`]).
    names: Arc<crate::anonymizer::NameBook>,
}

impl Db {
    /// Ouvre (ou crée) la base chiffrée. `key` : 32 octets aléatoires, conservés dans le trousseau.
    pub fn open(path: &Path, key: &[u8; 32]) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn, Some(key), true)
    }

    /// Base en mémoire, non chiffrée : tests uniquement.
    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None, false)
    }

    fn init(conn: Connection, key: Option<&[u8; 32]>, wal: bool) -> Result<Self> {
        if let Some(key) = key {
            // clé brute (pas de dérivation PBKDF2 : elle est déjà aléatoire), jamais journalisée
            conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex::encode(key)))?;
            // vérifie que la clé ouvre bien la base (sinon « file is not a database »)
            conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
                .map_err(|_| Error::Store("base illisible : clé de chiffrement incorrecte".into()))?;
        }
        if wal {
            conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        }
        // recursive_triggers : un `INSERT OR REPLACE` qui remplace une ligne passe aussi par les déclencheurs de
        // suppression (sinon l'index plein texte garderait l'ancien texte)
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON; PRAGMA recursive_triggers = ON;")?;
        conn.execute_batch(SCHEMA)?;
        // colonnes ajoutées après coup (bases créées par une version précédente)
        add_column(&conn, "notes", "valid_until", "INTEGER")?;
        add_column(&conn, "notes", "valid_from", "INTEGER")?;
        add_column(&conn, "notes", "invalidated_at", "INTEGER")?;
        add_column(&conn, "notes", "superseded_by", "TEXT")?;
        add_column(&conn, "notes", "source", "TEXT NOT NULL DEFAULT 'voix'")?;
        add_column(&conn, "notes", "quote", "TEXT")?;
        add_column(&conn, "notes", "search_text", "TEXT")?;
        add_column(&conn, "episodes", "search_text", "TEXT")?;
        // vecteurs de la recherche par le sens (f32 little-endian normalisés) et modèle qui les a calculés
        for table in ["notes", "episodes"] {
            add_column(&conn, table, "embedding", "BLOB")?;
            add_column(&conn, table, "embed_model", "TEXT")?;
        }
        conn.execute("UPDATE notes SET valid_from = created_at WHERE valid_from IS NULL", [])?;
        // index plein texte : déclencheurs écartés le temps de remplir les textes manquants, puis tout est remis
        // d'aplomb (un index qui ne correspond plus à sa table est reconstruit)
        for t in FTS_TRIGGERS {
            conn.execute_batch(&format!("DROP TRIGGER IF EXISTS {t}"))?;
        }
        drop_old_fts(&conn, "notes_fts")?;
        drop_old_fts(&conn, "episodes_fts")?;
        let notes = fill_search_text(&conn, "notes", "text")?;
        let episodes = fill_search_text(&conn, "episodes", "summary")?;
        conn.execute_batch(SEARCH_SCHEMA)?;
        rebuild_fts(&conn, "notes_fts", "notes", notes)?;
        rebuild_fts(&conn, "episodes_fts", "episodes", episodes)?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)), vectors: Arc::default(), names: Arc::default() })
    }

    /// Exécute `f` avec la connexion, sur un fil bloquant.
    pub async fn call<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().map_err(|_| Error::Store("verrou de la base empoisonné".into()))?;
            f(&mut guard)
        })
        .await
        .map_err(|e| Error::Store(format!("tâche de base interrompue : {e}")))?
    }

    /// Comme [`Db::call`], sur le fil courant : pour l'interface, et seulement pour des requêtes minuscules.
    pub fn blocking<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T>,
    {
        let mut guard = self.conn.lock().map_err(|_| Error::Store("verrou de la base empoisonné".into()))?;
        f(&mut guard)
    }

    /// Vecteurs de la recherche par le sens propres à cette base.
    pub fn names(&self) -> Arc<crate::anonymizer::NameBook> {
        self.names.clone()
    }

    pub fn vectors(&self) -> Arc<crate::blocks::search::Vectors> {
        self.vectors.clone()
    }

    pub async fn kv_get(&self, key: &str) -> Result<Option<Value>> {
        let key = key.to_string();
        self.call(move |c| {
            let raw: Option<String> =
                c.query_row("SELECT value FROM kv WHERE key = ?1", [&key], |r| r.get(0)).optional()?;
            Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
        })
        .await
    }

    pub async fn kv_set(&self, key: &str, value: &Value) -> Result<()> {
        let (key, value) = (key.to_string(), value.to_string());
        self.call(move |c| {
            c.execute(
                "INSERT INTO kv(key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                params![key, value, now_ms()],
            )?;
            Ok(())
        })
        .await
    }
}

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn to_ms(t: DateTime<Utc>) -> i64 {
    t.timestamp_millis()
}

pub fn from_ms(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_default()
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn kv_roundtrip() {
        let db = Db::memory().unwrap();
        assert!(db.kv_get("a").await.unwrap().is_none());
        db.kv_set("a", &serde_json::json!({"x": 1})).await.unwrap();
        db.kv_set("a", &serde_json::json!({"x": 2})).await.unwrap();
        assert_eq!(db.kv_get("a").await.unwrap().unwrap()["x"], 2);
    }

    /// Base d'une version précédente (notes sans les colonnes bi-temporelles, ni index plein texte) : ouverte
    /// sans perte, colonnes ajoutées, `valid_from` repris de `created_at`, index FTS5 reconstruit.
    #[test]
    fn old_database_is_migrated_and_indexed() {
        let dir = std::env::temp_dir().join(format!("akastan-test-{}", new_id()));
        let path = dir.join("t.db");
        let key = [9u8; 32];
        std::fs::create_dir_all(&dir).unwrap();
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex::encode(key))).unwrap();
            c.execute_batch(
                "CREATE TABLE notes (id TEXT PRIMARY KEY, text TEXT NOT NULL, created_at INTEGER NOT NULL);
                 CREATE TABLE episodes (id TEXT PRIMARY KEY, channel TEXT NOT NULL, started_at INTEGER NOT NULL, summary TEXT NOT NULL);
                 INSERT INTO notes VALUES ('a1', 'Monsieur part à Séville en mars', 1000), ('b2', 'Monsieur préfère le thé', 2000);
                 INSERT INTO episodes VALUES ('e1', 'maison', 3000, 'Monsieur a parlé de son élection au conseil');",
            )
            .unwrap();
        }
        let db = Db::open(&path, &key).unwrap();
        let c = db.conn.lock().unwrap();
        let (from, source, gone): (i64, String, Option<i64>) = c.query_row("SELECT valid_from, source, invalidated_at FROM notes WHERE id = 'a1'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!((from, source.as_str(), gone), (1000, "voix", None));
        let hit: String = c.query_row("SELECT n.id FROM notes_fts JOIN notes n ON n.rowid = notes_fts.rowid WHERE notes_fts MATCH 'seville'", [], |r| r.get(0)).unwrap();
        assert_eq!(hit, "a1", "index reconstruit, accents ignorés");
        let ep: i64 = c.query_row("SELECT count(*) FROM episodes_fts WHERE episodes_fts MATCH 'election'", [], |r| r.get(0)).unwrap();
        assert_eq!(ep, 1);
        // une seconde ouverture ne reconstruit rien de travers (pas de doublon)
        drop(c);
        drop(db);
        let db = Db::open(&path, &key).unwrap();
        let n: i64 = db.conn.lock().unwrap().query_row("SELECT count(*) FROM notes_fts_docsize", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Base de la version précédente (index FTS5 sur `text`, sans `search_text`) : l'index est remplacé et
    /// reconstruit sur le texte plié, termes techniques compris.
    #[test]
    fn previous_fts_index_is_replaced() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (id TEXT PRIMARY KEY, text TEXT NOT NULL, created_at INTEGER NOT NULL, valid_until INTEGER);
             CREATE TABLE episodes (id TEXT PRIMARY KEY, channel TEXT NOT NULL, started_at INTEGER NOT NULL, summary TEXT NOT NULL);
             CREATE VIRTUAL TABLE notes_fts USING fts5(text, content='notes', content_rowid='rowid');
             CREATE TRIGGER notes_fts_ai AFTER INSERT ON notes BEGIN INSERT INTO notes_fts(rowid, text) VALUES (new.rowid, new.text); END;
             INSERT INTO notes (id, text, created_at) VALUES ('a', 'Monsieur apprend le C++', 1);",
        )
        .unwrap();
        let db = Db::init(conn, None, false).unwrap();
        let c = db.conn.lock().unwrap();
        let sql: String = c.query_row("SELECT sql FROM sqlite_master WHERE name = 'notes_fts'", [], |r| r.get(0)).unwrap();
        assert!(sql.contains("search_text"));
        let hit: String = c.query_row("SELECT n.id FROM notes_fts JOIN notes n ON n.rowid = notes_fts.rowid WHERE notes_fts MATCH 'cpp'", [], |r| r.get(0)).unwrap();
        assert_eq!(hit, "a");
        c.execute("DELETE FROM notes", []).unwrap();
        let left: i64 = c.query_row("SELECT count(*) FROM notes_fts_docsize", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "déclencheurs en place");
    }

    #[test]
    fn encrypted_db_refuses_wrong_key() {
        let dir = std::env::temp_dir().join(format!("akastan-test-{}", new_id()));
        let path = dir.join("t.db");
        let key = [7u8; 32];
        {
            let db = Db::open(&path, &key).unwrap();
            db.conn.lock().unwrap().execute("INSERT INTO kv VALUES ('k', '1', 0)", []).unwrap();
        }
        // le fichier ne contient pas la donnée en clair
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(15).any(|w| w == b"SQLite format 3"));
        assert!(Db::open(&path, &[8u8; 32]).is_err());
        assert!(Db::open(&path, &key).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }
}
