//! Cerveau d'Alfred : fournisseurs de modèles, outils, MCP.
//!
//! Une [`Session`] est une conversation : Monsieur parle, le texte d'Alfred sort en flux (pour être dit dès les
//! premiers mots), les outils sont appelés au passage. Trois fournisseurs : `claude` (abonnement, par défaut),
//! toute API compatible OpenAI, Ollama en local.

pub mod bridge;
pub mod claude;
pub mod guard;
pub mod mcp;
pub mod mcp_auth;
pub mod rest;
pub mod anthropic;
mod openai;
pub mod persona;
pub mod tools;
mod turns;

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

/// Ouvre une conversation avec le fournisseur choisi. Fournisseur cloud : les résultats sensibles des outils et les
/// notes du moteur sont pseudonymisés en local, les phrases d'Alfred restaurées (voir [`tools`]).
pub async fn open(provider: &Provider, vault: &Vault, system: String, tools: ToolBox) -> Result<Box<dyn Session>> {
    if !(provider.kind == ProviderKind::Ollama || provider.local) {
        tools.protect_for_cloud();
    }
    let system = tools.protect_quick(&system);
    let inner = open_raw(provider, vault, system, tools.clone()).await?;
    Ok(Box::new(Guarded { inner, tools }))
}

async fn open_raw(provider: &Provider, vault: &Vault, system: String, tools: ToolBox) -> Result<Box<dyn Session>> {
    Ok(match provider.kind {
        ProviderKind::ClaudeCli => Box::new(claude::ClaudeSession::start(&provider.model, &system, tools, vault.get(akastan_core::secrets::names::CLAUDE_TOKEN), &provider.reasoning_effort).await?),
        ProviderKind::OpenAi => {
            let key = vault.get(&provider_key(&provider.id));
            if provider.needs_key() && key.is_none() {
                return Err(Error::Provider(format!("{} : clé d'API manquante (Réglages > Cerveau)", provider.label)));
            }
            Box::new(openai::OpenAiSession::new(&provider.base_url, &provider.model, key, system, tools)?.reasoning(&provider.reasoning_effort))
        }
        ProviderKind::Anthropic => {
            let key = vault.get(&provider_key(&provider.id)).ok_or_else(|| Error::Provider(format!("{} : clé d'API manquante (Réglages > Cerveau)", provider.label)))?;
            Box::new(anthropic::AnthropicSession::new(&provider.base_url, &provider.model, key, system, tools)?)
        }
        ProviderKind::Ollama => {
            let base = format!("{}/v1", provider.base_url.trim_end_matches('/'));
            Box::new(openai::OpenAiSession::new(&base, &provider.model, None, system, tools)?)
        }
    })
}

/// Au plus long, un jeton (`[ADDRESS_12]`) ; un « [ » plus ancien sans « ] » n'en est pas un.
const MAX_TOKEN: usize = 24;

/// Session enveloppée : notes pseudonymisées à l'aller, jetons restaurés dans les phrases d'Alfred au retour (un
/// jeton coupé entre deux morceaux du flux attend le suivant).
struct Guarded {
    inner: Box<dyn Session>,
    tools: ToolBox,
}

/// Coupe le flux avant un « [ » encore ouvert, qui peut être le début d'un jeton.
fn split_open_token(text: &str) -> usize {
    match text.rfind('[') {
        Some(i) if !text[i..].contains(']') && text.len() - i < MAX_TOKEN => i,
        _ => text.len(),
    }
}

#[async_trait]
impl Session for Guarded {
    async fn say(&mut self, user: &str, out: UnboundedSender<String>, cancel: CancellationToken) -> Result<()> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let tools = self.tools.clone();
        let forward = tokio::spawn(async move {
            let mut held = String::new();
            while let Some(piece) = rx.recv().await {
                held.push_str(&piece);
                let cut = split_open_token(&held);
                if cut > 0 {
                    let _ = out.send(tools.restore(&held[..cut]));
                    held.drain(..cut);
                }
            }
            if !held.is_empty() {
                let _ = out.send(tools.restore(&held));
            }
        });
        let r = self.inner.say(user, tx, cancel).await;
        // le fournisseur a lâché son envoyeur : la suite du flux arrive aussitôt
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), forward).await;
        r
    }

    async fn note(&mut self, text: &str) {
        let safe = self.tools.protect(text).await;
        self.inner.note(&safe).await
    }

    async fn close(&mut self) {
        self.inner.close().await
    }

    fn take_usage(&mut self) -> Usage {
        self.inner.take_usage()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_tokens_wait_for_their_end() {
        assert_eq!(split_open_token("Écrivez à [EMA"), "Écrivez à ".len());
        assert_eq!(split_open_token("Écrivez à [EMAIL_1]"), "Écrivez à [EMAIL_1]".len());
        assert_eq!(split_open_token("sans crochet"), "sans crochet".len());
        let long = format!("[{}", "x".repeat(40));
        assert_eq!(split_open_token(&long), long.len());
    }
}
