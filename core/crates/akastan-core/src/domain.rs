//! Modèles du domaine partagés par tous les modules.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Sensibilité d'une donnée. `Sensitive` par défaut : l'appelant doit déclarer `Standard` explicitement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Sensitivity {
    Standard,
    #[default]
    Sensitive,
}

/// Niveaux d'escalade, ordonnés.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Level {
    Silence = 0,
    Dashboard = 1,
    Notify = 2,
    Call = 3,
}

impl Level {
    pub fn from_i64(v: i64) -> Self {
        match v {
            i64::MIN..=0 => Level::Silence,
            1 => Level::Dashboard,
            2 => Level::Notify,
            _ => Level::Call,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Silence => "SILENCE",
            Level::Dashboard => "DASHBOARD",
            Level::Notify => "NOTIFY",
            Level::Call => "CALL",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_uppercase().as_str() {
            "SILENCE" => Level::Silence,
            "DASHBOARD" => Level::Dashboard,
            "NOTIFY" => Level::Notify,
            "CALL" => Level::Call,
            _ => return None,
        })
    }
}

/// Niveau imposé par une règle déterministe d'un connecteur (aucun token LLM consommé).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forced {
    pub level: Level,
    pub reason: String,
}

/// Un fait brut remonté par un capteur.
#[derive(Debug, Clone)]
pub struct Event {
    pub source: String,
    pub kind: String,
    pub external_id: String,
    /// Change quand l'objet est modifié (ex. `updated_at`).
    pub revision: String,
    pub title: String,
    pub body: String,
    pub occurred_at: DateTime<Utc>,
    pub deadline: Option<DateTime<Utc>>,
    pub sensitivity: Sensitivity,
    /// Clé anti-spam ; par défaut `source:kind:external_id`.
    pub topic: Option<String>,
    pub forced: Option<Forced>,
    /// Titre générique pour les canaux externes (Discord, WhatsApp).
    pub public_title: Option<String>,
    /// Signaux transmis au Vigile (expéditeur, dépôt, montant…). Jamais de corps complet.
    pub hints: Map<String, Value>,
    /// Envoi de masse (newsletter, notification automatique).
    pub bulk: bool,
    /// Marqué critique par une règle : autorise un appel même sans échéance proche.
    pub critical: bool,
}

impl Event {
    pub fn new(source: impl Into<String>, kind: impl Into<String>, external_id: impl Into<String>,
               title: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            kind: kind.into(),
            external_id: external_id.into(),
            revision: String::new(),
            title: title.into(),
            body: String::new(),
            occurred_at: Utc::now(),
            deadline: None,
            sensitivity: Sensitivity::Sensitive,
            topic: None,
            forced: None,
            public_title: None,
            hints: Map::new(),
            bulk: false,
            critical: false,
        }
    }

    pub fn fingerprint(&self) -> String {
        let raw = format!("{}|{}|{}|{}", self.source, self.kind, self.external_id, self.revision);
        hex::encode(&Sha256::digest(raw.as_bytes())[..16])
    }

    pub fn topic_key(&self) -> String {
        self.topic.clone().unwrap_or_else(|| format!("{}:{}:{}", self.source, self.kind, self.external_id))
    }

    pub fn force(mut self, level: Level, reason: impl Into<String>) -> Self {
        self.forced = Some(Forced { level, reason: reason.into() });
        self
    }

    pub fn hint(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.hints.insert(key.to_string(), value.into());
        self
    }
}

/// Décision finale à diffuser.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alert {
    pub topic: String,
    pub level: Level,
    pub title: String,
    pub body: String,
    pub source: String,
    pub sensitivity: Sensitivity,
    #[serde(default)]
    pub reason: String,
    /// Version sans détail pour les canaux externes.
    #[serde(default)]
    pub public_title: Option<String>,
    /// `vigile` | `rule:<nom>`
    #[serde(default = "default_origin")]
    pub origin: String,
}

fn default_origin() -> String {
    "vigile".into()
}

impl Alert {
    pub fn new(topic: impl Into<String>, level: Level, source: impl Into<String>, title: impl Into<String>,
               body: impl Into<String>) -> Self {
        Self {
            topic: topic.into(),
            level,
            title: title.into(),
            body: body.into(),
            source: source.into(),
            sensitivity: Sensitivity::Sensitive,
            reason: String::new(),
            public_title: None,
            origin: default_origin(),
        }
    }

    /// Titre prononçable ou envoyable à l'extérieur, sans détail.
    pub fn public(&self) -> String {
        self.public_title.clone().unwrap_or_else(|| format!("un élément important de {}", self.source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_changes_with_revision_only() {
        let a = Event::new("gmail", "email", "42", "Objet");
        let mut b = a.clone();
        b.title = "Autre titre".into();
        assert_eq!(a.fingerprint(), b.fingerprint());
        b.revision = "2".into();
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.fingerprint().len(), 32);
    }

    #[test]
    fn sensitivity_defaults_to_sensitive() {
        assert_eq!(Event::new("x", "y", "z", "t").sensitivity, Sensitivity::Sensitive);
        assert_eq!(Sensitivity::default(), Sensitivity::Sensitive);
    }

    #[test]
    fn levels_are_ordered() {
        assert!(Level::Call > Level::Notify && Level::Notify > Level::Dashboard && Level::Dashboard > Level::Silence);
        assert_eq!(Level::from_i64(2), Level::Notify);
        assert_eq!(Level::parse("call"), Some(Level::Call));
    }
}
