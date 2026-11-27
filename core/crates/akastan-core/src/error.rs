use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("base de données : {0}")]
    Store(String),
    #[error("trousseau : {0}")]
    Secret(String),
    #[error("réglages : {0}")]
    Config(String),
    #[error("envoi bloqué : « {purpose} » contient des données sensibles destinées à un modèle cloud sans \
             anonymisation. Feu vert requis (en clair) ou passage par le filtre local (anonymiser).")]
    PrivacyBlocked { purpose: String },
    #[error("modèle de langage : {0}")]
    Llm(String),
    #[error("action inconnue : {0}")]
    UnknownAction(String),
    #[error("paramètres invalides : {0}")]
    InvalidParams(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Store(e.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Store(e.to_string())
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // sans l'URL : elle peut contenir un jeton (iCal secret, paramètres d'API)
        Error::Llm(e.without_url().to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::InvalidParams(e.to_string())
    }
}
