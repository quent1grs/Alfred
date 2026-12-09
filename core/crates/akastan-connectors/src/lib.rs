//! Connecteurs d'Akastan : ce qu'Alfred sait du monde (mail, agenda, banque, GitHub, météo).
//!
//! Un seul client HTTP partagé (connexions réutilisées, audit P7). Chaque connecteur remonte des
//! [`Event`]s au pipeline et déclare ses actions (lecture autonome, écriture soumise à validation).

pub mod calendar;
pub mod cast;
pub mod calendar_mac;
pub mod contacts_mac;
pub mod fiche;
pub mod github;
pub mod gmail;
pub mod google;
pub mod enablebanking;
pub mod gocardless;
pub mod ics;
pub mod imap;
pub mod markets;
pub mod petkit;
pub mod reminders_mac;
pub mod route;
pub mod weather;
pub mod web;

pub use reqwest;

use std::sync::Arc;
use std::time::Duration;

use akastan_core::actions::ActionSpec;
use akastan_core::domain::Event;
use async_trait::async_trait;
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("réseau : {0}")]
    Http(String),
    #[error("{0}")]
    Remote(String),
    #[error("accès refusé : {0}")]
    Denied(String),
    #[error("IMAP : {0}")]
    Imap(String),
    #[error("réglage manquant : {0}")]
    Missing(&'static str),
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Error::Http(e.without_url().to_string()) // l'URL peut contenir un secret (iCal)
    }
}

impl From<Error> for akastan_core::error::Error {
    fn from(e: Error) -> Self {
        akastan_core::error::Error::Other(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Client HTTP commun : TLS rustls, délais bornés, jamais de redirection vers un autre hôte (audit S8).
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("Akastan/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let same_host = attempt.previous().first().and_then(|u| u.host_str()) == attempt.url().host_str();
            if attempt.previous().len() < 5 && same_host && attempt.url().scheme() == "https" {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .expect("client HTTP")
}

#[async_trait]
pub trait Connector: Send + Sync {
    fn name(&self) -> &'static str;
    /// Fréquence de relevé ; `None` pour un connecteur poussé (Gmail IDLE, webhooks).
    fn poll_every(&self) -> Option<Duration>;
    async fn poll(&self) -> Result<Vec<Event>>;
    /// État résumé pour le briefing et le débrief.
    async fn snapshot(&self) -> Value;
    /// Actions proposées à Alfred.
    fn actions(self: Arc<Self>) -> Vec<ActionSpec>;
}

/// Nouvel essai avec délai croissant (audit B2) : 3 tentatives, 1 s puis 3 s.
pub async fn retry<T, F, Fut>(mut f: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    let mut delay = Duration::from_secs(1);
    let mut last = None;
    for _ in 0..3 {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e @ Error::Denied(_)) => return Err(e),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(delay).await;
        delay *= 3;
    }
    Err(last.unwrap_or(Error::Remote("échec".into())))
}
