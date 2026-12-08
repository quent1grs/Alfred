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
CREATE TABLE IF NOT EXISTS notes (
    id          TEXT PRIMARY KEY,
    text        TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    valid_until INTEGER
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
    summary    TEXT NOT NULL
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
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;")?;
        conn.execute_batch(SCHEMA)?;
        // colonnes ajoutées après coup (bases créées par une version précédente)
        add_column(&conn, "notes", "valid_until", "INTEGER")?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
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
