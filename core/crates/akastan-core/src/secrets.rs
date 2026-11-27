//! Secrets d'Akastan : rangés dans le trousseau du système, jamais dans un fichier.
//!
//! Tous les secrets tiennent dans **une seule entrée** du trousseau (un coffre JSON) : une seule autorisation au
//! démarrage sur macOS au lieu d'une par clé, et une seule écriture atomique par modification.
//! Trousseau macOS, Gestionnaire d'identifiants Windows, Secret Service sous Linux (crate `keyring`).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use zeroize::{Zeroize, Zeroizing};

use crate::error::{Error, Result};

const SERVICE: &str = "fr.akastan.alfred";
const ACCOUNT: &str = "vault";

/// Valeur secrète : jamais affichée (`Debug`, `Display`), effacée de la mémoire à la destruction.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    /// Accès explicite à la valeur, à n'utiliser qu'au moment de l'envoyer à son destinataire.
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_empty() { "Secret(vide)" } else { "Secret(…)" })
    }
}

/// Noms des secrets connus. Les fournisseurs et serveurs MCP ajoutés dans les réglages utilisent
/// [`provider_key`] et [`mcp_key`].
pub mod names {
    pub const DB_KEY: &str = "db_key";
    pub const ELEVENLABS_API_KEY: &str = "elevenlabs_api_key";
    pub const VOICE_PASSPHRASE: &str = "voice_passphrase";
    pub const OVH_SIP_PASSWORD: &str = "ovh_sip_password";
    pub const GMAIL_APP_PASSWORD: &str = "gmail_app_password";
    pub const CALENDAR_ICS_URL: &str = "calendar_ics_url";
    pub const GITHUB_TOKEN: &str = "github_token";
    pub const GITHUB_WEBHOOK_SECRET: &str = "github_webhook_secret";
    pub const GOCARDLESS_SECRET_ID: &str = "gocardless_secret_id";
    pub const GOCARDLESS_SECRET_KEY: &str = "gocardless_secret_key";
    pub const GOCARDLESS_TOKENS: &str = "gocardless_tokens";

    /// Liste affichée dans les réglages (nom, libellé).
    pub const KNOWN: &[(&str, &str)] = &[
        (ELEVENLABS_API_KEY, "Clé ElevenLabs"),
        (VOICE_PASSPHRASE, "Phrase secrète de l'appel"),
        (OVH_SIP_PASSWORD, "Mot de passe de la ligne OVH"),
        (GMAIL_APP_PASSWORD, "Mot de passe d'application Gmail"),
        (CALENDAR_ICS_URL, "Adresse iCal secrète"),
        (GITHUB_TOKEN, "Jeton GitHub"),
        (GITHUB_WEBHOOK_SECRET, "Secret des webhooks GitHub"),
        (GOCARDLESS_SECRET_ID, "GoCardless : identifiant"),
        (GOCARDLESS_SECRET_KEY, "GoCardless : clé"),
    ];
}

pub fn provider_key(provider_id: &str) -> String {
    format!("provider:{provider_id}")
}

pub fn mcp_key(server: &str, var: &str) -> String {
    format!("mcp:{server}:{var}")
}

/// Stockage brut du coffre (une chaîne JSON).
pub trait Backend: Send + Sync {
    fn load(&self) -> Result<Option<Zeroizing<String>>>;
    fn save(&self, blob: &str) -> Result<()>;
}

/// Le trousseau du système.
pub struct Keyring;

impl Keyring {
    fn entry() -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| Error::Secret(e.to_string()))
    }
}

impl Backend for Keyring {
    fn load(&self) -> Result<Option<Zeroizing<String>>> {
        match Self::entry()?.get_password() {
            Ok(s) => Ok(Some(Zeroizing::new(s))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Secret(e.to_string())),
        }
    }
    fn save(&self, blob: &str) -> Result<()> {
        Self::entry()?.set_password(blob).map_err(|e| Error::Secret(e.to_string()))
    }
}

/// Coffre en mémoire, pour les tests.
#[derive(Default)]
pub struct InMemory(Mutex<Option<String>>);

impl Backend for InMemory {
    fn load(&self) -> Result<Option<Zeroizing<String>>> {
        Ok(self.0.lock().unwrap().clone().map(Zeroizing::new))
    }
    fn save(&self, blob: &str) -> Result<()> {
        *self.0.lock().unwrap() = Some(blob.to_string());
        Ok(())
    }
}

/// Le coffre : chargé une fois, gardé en mémoire, réécrit à chaque modification.
#[derive(Clone)]
pub struct Vault {
    backend: Arc<dyn Backend>,
    items: Arc<Mutex<BTreeMap<String, Secret>>>,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Vault({} secrets)", self.items.lock().unwrap().len())
    }
}

impl Vault {
    pub fn open(backend: Arc<dyn Backend>) -> Result<Self> {
        let mut items = BTreeMap::new();
        if let Some(blob) = backend.load()? {
            let map: BTreeMap<String, String> =
                serde_json::from_str(&blob).map_err(|_| Error::Secret("coffre illisible".into()))?;
            items = map.into_iter().map(|(k, v)| (k, Secret(v))).collect();
        }
        Ok(Self { backend, items: Arc::new(Mutex::new(items)) })
    }

    pub fn system() -> Result<Self> {
        Self::open(Arc::new(Keyring))
    }

    pub fn in_memory() -> Self {
        Self::open(Arc::new(InMemory::default())).expect("coffre en mémoire")
    }

    pub fn get(&self, name: &str) -> Option<Secret> {
        self.items.lock().unwrap().get(name).filter(|s| !s.is_empty()).cloned()
    }

    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Enregistre (ou efface si `value` est vide) puis réécrit le coffre.
    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        if value.contains(['\n', '\r']) {
            return Err(Error::InvalidParams("secret sur une seule ligne".into()));
        }
        let mut items = self.items.lock().unwrap();
        let previous = if value.is_empty() { items.remove(name) } else { items.insert(name.into(), Secret::new(value)) };
        if let Err(e) = self.persist(&items) {
            // on revient à l'état précédent : mémoire et trousseau restent cohérents
            match previous {
                Some(p) => items.insert(name.into(), p),
                None => items.remove(name),
            };
            return Err(e);
        }
        Ok(())
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        self.set(name, "")
    }

    /// Supprime tous les secrets dont le nom commence par `prefix` (serveur MCP retiré…).
    pub fn delete_prefix(&self, prefix: &str) -> Result<()> {
        let mut items = self.items.lock().unwrap();
        let before = items.clone();
        items.retain(|k, _| !k.starts_with(prefix));
        if let Err(e) = self.persist(&items) {
            *items = before;
            return Err(e);
        }
        Ok(())
    }

    /// Noms des secrets présents (jamais leurs valeurs).
    pub fn names(&self) -> Vec<String> {
        self.items.lock().unwrap().keys().cloned().collect()
    }

    /// Clé de 32 octets de la base chiffrée, créée au premier lancement.
    pub fn db_key(&self) -> Result<Zeroizing<[u8; 32]>> {
        if let Some(s) = self.get(names::DB_KEY) {
            let mut key = Zeroizing::new([0u8; 32]);
            hex::decode_to_slice(s.expose(), key.as_mut()).map_err(|_| Error::Secret("clé de base invalide".into()))?;
            return Ok(key);
        }
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(key.as_mut()).map_err(|e| Error::Secret(e.to_string()))?;
        self.set(names::DB_KEY, &Zeroizing::new(hex::encode(key.as_ref())))?;
        Ok(key)
    }

    fn persist(&self, items: &BTreeMap<String, Secret>) -> Result<()> {
        let map: BTreeMap<&str, &str> = items.iter().map(|(k, v)| (k.as_str(), v.expose())).collect();
        let blob = Zeroizing::new(serde_json::to_string(&map)?);
        self.backend.save(&blob)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_delete_persist() {
        let backend = Arc::new(InMemory::default());
        let v = Vault::open(backend.clone()).unwrap();
        v.set(names::ELEVENLABS_API_KEY, "sk-123").unwrap();
        v.set(&provider_key("eden"), "k").unwrap();
        assert_eq!(v.get(names::ELEVENLABS_API_KEY).unwrap().expose(), "sk-123");
        // relu depuis le stockage
        let v2 = Vault::open(backend.clone()).unwrap();
        assert!(v2.has(&provider_key("eden")));
        v2.delete_prefix("provider:").unwrap();
        assert!(!Vault::open(backend).unwrap().has(&provider_key("eden")));
        v2.delete(names::ELEVENLABS_API_KEY).unwrap();
        assert!(v2.get(names::ELEVENLABS_API_KEY).is_none());
    }

    #[test]
    fn debug_never_shows_value() {
        let s = Secret::new("motdepasse");
        assert!(!format!("{s:?}").contains("motdepasse"));
    }

    #[test]
    fn db_key_stable() {
        let v = Vault::in_memory();
        let a = v.db_key().unwrap();
        let b = v.db_key().unwrap();
        assert_eq!(*a, *b);
    }

    #[test]
    fn rejects_multiline() {
        assert!(Vault::in_memory().set("x", "a\nb").is_err());
    }
}
