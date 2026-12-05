//! Cerveau d'Alfred : fournisseurs de modèles, outils, MCP.
//!
//! Une [`Session`] est une conversation : Monsieur parle, le texte d'Alfred sort en flux (pour être dit dès les
//! premiers mots), les outils sont appelés au passage. Trois fournisseurs : `claude` (abonnement, par défaut),
//! toute API compatible OpenAI, Ollama en local.

pub mod bridge;
pub mod claude;
pub mod mcp;
pub mod mcp_auth;
pub mod openai;
pub mod persona;
pub mod tools;

use akastan_core::secrets::{Vault, provider_key};
use akastan_core::settings::{Provider, ProviderKind};
use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

pub use tokio_util::sync::CancellationToken as Cancel;
use tools::ToolBox;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("fournisseur : {0}")]
    Provider(String),
    #[error("pont MCP : {0}")]
    Bridge(String),
    #[error("MCP : {0}")]
    Mcp(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Consommation d'un tour (ou de plusieurs) : jetons et coût annoncé par le fournisseur (0 s'il ne le dit pas ;
/// avec l'abonnement Claude, c'est une estimation « équivalent API », pas une facture).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
}

impl Usage {
    pub fn add(&mut self, o: Usage) {
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cost_usd += o.cost_usd;
    }
}

#[async_trait]
pub trait Session: Send {
    /// Un tour : `user` est ce qu'a dit Monsieur ; le texte d'Alfred part dans `out` au fil de l'eau.
    /// `cancel` coupe la réponse (Monsieur a interrompu Alfred).
    async fn say(&mut self, user: &str, out: UnboundedSender<String>, cancel: CancellationToken) -> Result<()>;
    /// Information du moteur jointe à la conversation (pas dite par Monsieur).
    async fn note(&mut self, text: &str);
    async fn close(&mut self);
    /// Consommation depuis le dernier appel (remise à zéro).
    fn take_usage(&mut self) -> Usage {
        Usage::default()
    }
}

/// Ouvre une conversation avec le fournisseur choisi.
pub async fn open(provider: &Provider, vault: &Vault, system: String, tools: ToolBox) -> Result<Box<dyn Session>> {
    Ok(match provider.kind {
        ProviderKind::ClaudeCli => Box::new(claude::ClaudeSession::start(&provider.model, &system, tools, vault.get(akastan_core::secrets::names::CLAUDE_TOKEN), &provider.reasoning_effort).await?),
        ProviderKind::OpenAi => {
            let key = vault.get(&provider_key(&provider.id));
            if provider.needs_key() && key.is_none() {
                return Err(Error::Provider(format!("{} : clé d'API manquante (Réglages > Cerveau)", provider.label)));
            }
            Box::new(openai::OpenAiSession::new(&provider.base_url, &provider.model, key, system, tools)?.reasoning(&provider.reasoning_effort))
        }
        ProviderKind::Ollama => {
            let base = format!("{}/v1", provider.base_url.trim_end_matches('/'));
            Box::new(openai::OpenAiSession::new(&base, &provider.model, None, system, tools)?)
        }
    })
}
