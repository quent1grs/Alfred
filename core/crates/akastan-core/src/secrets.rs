//! Secrets d'Akastan : un coffre JSON unique, chiffré, réécrit d'un bloc à chaque modification.
//!
//! - **macOS (décidé le 04/12/2026)** : fichier chiffré `vault.bin` (ChaCha20-Poly1305), clé dans `vault.key`
//!   (0600) à côté. Le trousseau redemandait l'accès à chaque compilation, faute d'identifiant d'équipe Apple.
//!   ⚠️ Compromis accepté par Monsieur : tout programme lancé sous son compte peut lire la clé, sans fenêtre
//!   d'avertissement. Les secrets déjà dans le trousseau sont repris une fois. `AKASTAN_VAULT=keychain` revient
//!   au trousseau.
//! - Windows, Linux de bureau : trousseau du système (crate `keyring`), une seule entrée.
//! - Noyau Linux sans bureau : fichier chiffré, clé de `systemd-creds` (`AKASTAN_VAULT=file`).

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

/// Secret du serveur : réglé par l'administrateur, jamais montré ni modifiable par un membre.
/// Les autres (boîtes, agenda, banque, GitHub, sites, voix) appartiennent à chaque personne.
pub fn is_server(name: &str) -> bool {
    use names::*;
    name.starts_with("provider:")
        || (name.starts_with("mcp:") && !name.starts_with(&format!("mcp:{}", crate::settings::PERSONAL_MCP)))
        || [ELEVENLABS_API_KEY, OVH_SIP_PASSWORD, OVH_API_APP_KEY, OVH_API_APP_SECRET, OVH_API_CONSUMER_KEY, BRAVE_API_KEY, STAAN_API_KEY, NAVITIA_API_KEY, MAPTILER_KEY, CLAUDE_TOKEN, PETKIT_EMAIL, PETKIT_PASSWORD].contains(&name)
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
    /// API OVH (envoi des codes par SMS) : clés d'application et clé client.
    pub const OVH_API_APP_KEY: &str = "ovh_api_app_key";
    pub const OVH_API_APP_SECRET: &str = "ovh_api_app_secret";
    pub const OVH_API_CONSUMER_KEY: &str = "ovh_api_consumer_key";
    pub const GMAIL_APP_PASSWORD: &str = "gmail_app_password";
    /// Jetons Google (Gmail et agenda) du profil, en JSON, accordés par « Continuer avec Google ».
    pub const GOOGLE_OAUTH: &str = "google_oauth";
    pub const CALENDAR_ICS_URL: &str = "calendar_ics_url";
    pub const GITHUB_TOKEN: &str = "github_token";
    pub const GITHUB_WEBHOOK_SECRET: &str = "github_webhook_secret";
    pub const GOCARDLESS_SECRET_ID: &str = "gocardless_secret_id";
    pub const GOCARDLESS_SECRET_KEY: &str = "gocardless_secret_key";
    pub const GOCARDLESS_TOKENS: &str = "gocardless_tokens";
    /// Enable Banking : clé privée de l'application (PEM), session (comptes, fin de l'accès), état d'une
    /// autorisation en cours.
    pub const ENABLEBANKING_KEY: &str = "enablebanking_key";
    pub const ENABLEBANKING_SESSION: &str = "enablebanking_session";
    pub const ENABLEBANKING_STATE: &str = "enablebanking_state";
    /// Recherche sur Internet (Brave Search API).
    pub const BRAVE_API_KEY: &str = "brave_api_key";
    /// Recherche sur Internet (Staan, index européen de Qwant et Ecosia ; prioritaire sur Brave).
    pub const STAAN_API_KEY: &str = "staan_api_key";
    /// Transports en commun (Navitia : SNCF, TCL et la plupart des réseaux français).
    pub const NAVITIA_API_KEY: &str = "navitia_api_key";
    /// Fond de carte sombre du HUD (MapTiler) ; transmise aux appareils appairés, qui dessinent la carte.
    pub const MAPTILER_KEY: &str = "maptiler_key";
    /// Jeton de l'abonnement Claude (`claude setup-token`), pour un noyau sans navigateur (serveur).
    pub const CLAUDE_TOKEN: &str = "claude_oauth_token";
    /// Litière PetKit : compte (de préférence dédié à Alfred, la litière lui étant partagée).
    pub const PETKIT_EMAIL: &str = "petkit_email";
    pub const PETKIT_PASSWORD: &str = "petkit_password";
    /// Empreinte de la voix de Monsieur (JSON : moyenne et seuil ; jamais le son).
    pub const VOICE_ID: &str = "voice_id";

    /// Liste affichée dans les réglages (nom, libellé).
    pub const KNOWN: &[(&str, &str)] = &[
        (ELEVENLABS_API_KEY, "Clé ElevenLabs"),
        (VOICE_PASSPHRASE, "Phrase secrète de l'appel"),
        (OVH_SIP_PASSWORD, "Mot de passe de la ligne OVH"),
        (GMAIL_APP_PASSWORD, "Mot de passe d'application Gmail"),
        (GOOGLE_OAUTH, "Accès Google (Gmail et agenda)"),
        (CALENDAR_ICS_URL, "Adresse iCal secrète"),
        (GITHUB_TOKEN, "Jeton GitHub"),
        (GITHUB_WEBHOOK_SECRET, "Secret des webhooks GitHub"),
        (GOCARDLESS_SECRET_ID, "GoCardless : identifiant"),
        (GOCARDLESS_SECRET_KEY, "GoCardless : clé"),
        (NAVITIA_API_KEY, "Navitia (transports en commun)"),
        (MAPTILER_KEY, "MapTiler (carte sombre)"),
        (PETKIT_EMAIL, "PetKit : e-mail du compte"),
        (PETKIT_PASSWORD, "PetKit : mot de passe"),
    ];
}

/// Jetons d'un compte Google relié (`google_oauth:<adresse>`, « @ » devenu « : »).
pub fn google_key(email: &str) -> String {
    let id: String = email.trim().to_lowercase().chars().map(|c| if c == '@' { ':' } else if c.is_ascii_alphanumeric() || "_-.".contains(c) { c } else { '_' }).collect();
    format!("{}:{id}", names::GOOGLE_OAUTH)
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
    /// Verrou exclusif entre processus (noyau, commandes `akastand banque-…`), tenu pendant une relecture et sa
    /// réécriture ; relâché quand la valeur rendue est détruite. Aucun par défaut.
    fn lock(&self) -> Result<Option<std::fs::File>> {
        Ok(None)
    }
}

/// Le trousseau du système ; une entrée par profil (`vault` pour le profil principal, `vault:<profil>` sinon).
pub struct Keyring {
    account: String,
}

impl Keyring {
    pub fn for_profile(profile: &str) -> Self {
        Self { account: if profile == crate::profiles::MAIN { ACCOUNT.to_string() } else { format!("{ACCOUNT}:{profile}") } }
    }
    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, &self.account).map_err(|e| Error::Secret(e.to_string()))
    }
}

impl Backend for Keyring {
    fn load(&self) -> Result<Option<Zeroizing<String>>> {
        match self.entry()?.get_password() {
            Ok(s) => Ok(Some(Zeroizing::new(s))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Secret(e.to_string())),
        }
    }
    fn save(&self, blob: &str) -> Result<()> {
        self.entry()?.set_password(blob).map_err(|e| Error::Secret(e.to_string()))
    }
}

/// Coffre dans un fichier chiffré (ChaCha20-Poly1305), pour un noyau Linux sans trousseau de bureau (VPS).
/// La clé de 32 octets vient d'une donnée d'identification systemd (`systemd-creds`, chiffrée par la puce TPM
/// quand elle existe : `$CREDENTIALS_DIRECTORY/akastan-vault-key`), sinon d'un fichier `vault.key` en 0600 à côté.
pub struct FileVault {
    path: std::path::PathBuf,
    key: Zeroizing<[u8; 32]>,
}

impl FileVault {
    pub fn open(path: std::path::PathBuf) -> Result<Self> {
        let key = Self::key(&path)?;
        Ok(Self { path, key })
    }

    fn key(path: &std::path::Path) -> Result<Zeroizing<[u8; 32]>> {
        let mut key = Zeroizing::new([0u8; 32]);
        if let Some(dir) = std::env::var_os("CREDENTIALS_DIRECTORY") {
            let file = std::path::Path::new(&dir).join("akastan-vault-key");
            let raw = Zeroizing::new(std::fs::read(&file).map_err(|e| Error::Secret(format!("clé systemd-creds illisible ({}) : {e}", file.display())))?);
            let hex_text = String::from_utf8_lossy(&raw).trim().to_string();
            hex::decode_to_slice(&hex_text, key.as_mut()).map_err(|_| Error::Secret("clé systemd-creds invalide (64 caractères hexadécimaux)".into()))?;
            return Ok(key);
        }
        let key_path = path.with_file_name("vault.key");
        match std::fs::read(&key_path) {
            Ok(raw) if raw.len() == 32 => key.copy_from_slice(&raw),
            Ok(_) => return Err(Error::Secret("vault.key invalide".into())),
            // coffre déjà écrit mais clé introuvable (commande lancée hors du service systemd-creds) : ne jamais en
            // créer une autre, le coffre deviendrait illisible
            Err(_) if path.exists() => return Err(Error::Secret("clé du coffre introuvable : lancez la commande par « akastand-admin » (même clé que le service)".into())),
            Err(_) => {
                getrandom::fill(key.as_mut()).map_err(|e| Error::Secret(e.to_string()))?;
                write_private(&key_path, key.as_ref())?;
                if cfg!(target_os = "linux") {
                    tracing::warn!("coffre : clé dans un fichier local (préférez systemd-creds, voir packaging/akastand.service)");
                }
            }
        }
        Ok(key)
    }
}

fn write_private(path: &std::path::Path, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl Backend for FileVault {
    fn load(&self) -> Result<Option<Zeroizing<String>>> {
        use chacha20poly1305::aead::{Aead, KeyInit};
        let raw = match std::fs::read(&self.path) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if raw.len() < 12 {
            return Err(Error::Secret("coffre illisible".into()));
        }
        let cipher = chacha20poly1305::ChaCha20Poly1305::new_from_slice(self.key.as_ref()).map_err(|_| Error::Secret("clé du coffre".into()))?;
        let nonce = chacha20poly1305::Nonce::try_from(&raw[..12]).map_err(|_| Error::Secret("coffre illisible".into()))?;
        let plain = cipher.decrypt(&nonce, &raw[12..]).map_err(|_| Error::Secret("coffre illisible : mauvaise clé".into()))?;
        Ok(Some(Zeroizing::new(String::from_utf8(plain).map_err(|_| Error::Secret("coffre illisible".into()))?)))
    }
    fn lock(&self) -> Result<Option<std::fs::File>> {
        let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.path.with_file_name("vault.lock"))?;
        f.lock()?;
        Ok(Some(f))
    }
    fn save(&self, blob: &str) -> Result<()> {
        use chacha20poly1305::aead::{Aead, KeyInit};
        let cipher = chacha20poly1305::ChaCha20Poly1305::new_from_slice(self.key.as_ref()).map_err(|_| Error::Secret("clé du coffre".into()))?;
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| Error::Secret(e.to_string()))?;
        let n = chacha20poly1305::Nonce::try_from(&nonce[..]).map_err(|_| Error::Secret("nonce".into()))?;
        let sealed = cipher.encrypt(&n, blob.as_bytes()).map_err(|_| Error::Secret("chiffrement du coffre".into()))?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&sealed);
        write_private(&self.path, &out)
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

/// Coffres ouverts par ce processus, un par emplacement (fichier ou entrée du trousseau) : deux parties du noyau
/// (moteur, recopie des réglages du serveur, SMS…) partagent le même, au lieu de s'écraser l'une l'autre.
static OPEN: std::sync::LazyLock<Mutex<std::collections::HashMap<String, Vault>>> = std::sync::LazyLock::new(Default::default);

/// Le coffre de l'emplacement `key`, ouvert une fois par processus.
fn shared(key: String, open: impl FnOnce() -> Result<Vault>) -> Result<Vault> {
    let mut m = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = m.get(&key) {
        return Ok(v.clone());
    }
    let v = open()?;
    m.insert(key, v.clone());
    Ok(v)
}

fn parse(blob: &str) -> Result<BTreeMap<String, Secret>> {
    let map: BTreeMap<String, String> = serde_json::from_str(blob).map_err(|_| Error::Secret("coffre illisible".into()))?;
    Ok(map.into_iter().map(|(k, v)| (k, Secret(v))).collect())
}

/// Le coffre : chargé une fois, gardé en mémoire. Chaque modification relit le coffre sous verrou, y applique le
/// changement et le réécrit : un autre écrivain (autre processus) n'est jamais écrasé.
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
        let items = match backend.load()? {
            Some(blob) => parse(&blob)?,
            None => BTreeMap::new(),
        };
        Ok(Self { backend, items: Arc::new(Mutex::new(items)) })
    }

    /// Coffre du profil principal dans le trousseau du système.
    pub fn system() -> Result<Self> {
        Self::open(Arc::new(Keyring::for_profile(crate::profiles::MAIN)))
    }

    /// Coffre d'un profil : fichier chiffré sur macOS (ou si `AKASTAN_VAULT=file`, noyau Linux sans bureau),
    /// trousseau du système ailleurs (ou si `AKASTAN_VAULT=keychain`). Sur macOS, un coffre encore dans le
    /// trousseau est repris une fois dans le fichier (une dernière autorisation) ; l'entrée du trousseau reste
    /// en copie de secours.
    pub fn for_profile(layout: &crate::profiles::Layout, profile: &str) -> Result<Self> {
        let file = match std::env::var("AKASTAN_VAULT").as_deref() {
            Ok("file") => true,
            Ok("keychain") => false,
            _ => cfg!(any(target_os = "macos", target_os = "linux")),
        };
        if !file {
            let k = Keyring::for_profile(profile);
            return shared(format!("trousseau:{}", k.account), || Self::open(Arc::new(k)));
        }
        let path = layout.profile_dir(profile).join("vault.bin");
        shared(format!("fichier:{}", path.display()), || Self::open_file(path, profile))
    }

    fn open_file(path: std::path::PathBuf, profile: &str) -> Result<Self> {
        let fv = FileVault::open(path)?;
        if cfg!(target_os = "macos") && fv.load()?.is_none() {
            match Keyring::for_profile(profile).load() {
                Ok(Some(blob)) => {
                    fv.save(&blob)?;
                    tracing::info!(profil = profile, "coffre repris du trousseau dans un fichier chiffré");
                }
                Ok(None) => {}
                Err(e) => return Err(Error::Secret(format!("reprise du trousseau impossible : {e}"))),
            }
        }
        Self::open(Arc::new(fv))
    }

    pub fn in_memory() -> Self {
        Self::open(Arc::new(InMemory::default())).expect("coffre en mémoire")
    }

    /// Noms des secrets renseignés (jamais leurs valeurs), hors clé interne de la base.
    pub fn names(&self) -> Vec<String> {
        self.items.lock().unwrap().iter().filter(|(k, v)| !v.is_empty() && k.as_str() != names::DB_KEY).map(|(k, _)| k.clone()).collect()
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
        self.update(|items| {
            if value.is_empty() {
                items.remove(name);
            } else {
                items.insert(name.into(), Secret::new(value));
            }
        })
    }

    /// Relit le coffre sous verrou, applique `change`, le réécrit, puis prend cet état en mémoire. En cas d'échec,
    /// la mémoire ne change pas.
    fn update(&self, change: impl FnOnce(&mut BTreeMap<String, Secret>)) -> Result<()> {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        let _lock = self.backend.lock()?;
        // un autre écrivain a pu changer le coffre depuis la dernière lecture : on part de son état
        let mut fresh = match self.backend.load()? {
            Some(blob) => parse(&blob)?,
            None => BTreeMap::new(),
        };
        change(&mut fresh);
        self.persist(&fresh)?;
        *items = fresh;
        Ok(())
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        self.set(name, "")
    }

    /// Supprime tous les secrets dont le nom commence par `prefix` (serveur MCP retiré…).
    pub fn delete_prefix(&self, prefix: &str) -> Result<()> {
        self.update(|items| items.retain(|k, _| !k.starts_with(prefix)))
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
    fn server_secrets_are_told_apart() {
        for n in ["provider:anthropic", "mcp:notion:token", names::MAPTILER_KEY, names::OVH_API_APP_SECRET, names::BRAVE_API_KEY] {
            assert!(is_server(n), "{n}");
        }
        for n in [names::GOOGLE_OAUTH, names::GMAIL_APP_PASSWORD, names::GITHUB_TOKEN, names::VOICE_ID, "site:impots.gouv.fr:password", "mcp:moi-linear:__oauth"] {
            assert!(!is_server(n), "{n}");
        }
    }

    #[test]
    fn google_keys_are_valid_personal_names() {
        assert_eq!(google_key(" Quent+pro@Gmail.com "), "google_oauth:quent_pro:gmail.com");
        assert!(!is_server(&google_key("a@b.fr")));
    }

    #[test]
    fn file_vault_roundtrip_and_wrong_key() {
        let dir = std::env::temp_dir().join(format!("akastan-vault-{}", std::process::id()));
        let path = dir.join("vault.bin");
        let v = Vault::open(Arc::new(FileVault::open(path.clone()).unwrap())).unwrap();
        v.set("cle", "valeur secrète").unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("valeur"), "rien en clair sur le disque");
        let again = Vault::open(Arc::new(FileVault::open(path.clone()).unwrap())).unwrap();
        assert_eq!(again.get("cle").unwrap().expose(), "valeur secrète");
        std::fs::write(dir.join("vault.key"), [7u8; 32]).unwrap();
        assert!(Vault::open(Arc::new(FileVault::open(path.clone()).unwrap())).is_err(), "mauvaise clé : refus");
        std::fs::remove_file(dir.join("vault.key")).unwrap();
        assert!(FileVault::open(path).is_err(), "coffre sans clé : jamais une nouvelle clé");
        assert!(!dir.join("vault.key").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Deux écrivains sur le même coffre (le noyau et une commande `akastand banque-…`, chacun avec sa copie en
    /// mémoire), en même temps : aucune clé perdue.
    #[test]
    fn concurrent_writers_lose_nothing() {
        let dir = std::env::temp_dir().join(format!("akastan-vault-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("vault.bin");
        let a = Vault::open(Arc::new(FileVault::open(path.clone()).unwrap())).unwrap();
        a.set("commune", "0").unwrap();
        let b = Vault::open(Arc::new(FileVault::open(path.clone()).unwrap())).unwrap();
        let threads: Vec<_> = [("a", a.clone()), ("b", b.clone())]
            .into_iter()
            .map(|(who, v)| std::thread::spawn(move || (0..40).for_each(|i| v.set(&format!("{who}{i}"), "x").unwrap())))
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        let after = Vault::open(Arc::new(FileVault::open(path).unwrap())).unwrap();
        assert_eq!(after.names().len(), 81, "{:?}", after.names());
        // chaque copie voit aussi ce que l'autre a écrit, dès sa propre écriture suivante
        a.set("fin", "1").unwrap();
        assert!(a.get("b39").is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Un seul coffre par emplacement dans le processus : ce qu'une partie du noyau écrit, l'autre le lit.
    #[test]
    fn one_vault_per_place() {
        let backend = Arc::new(InMemory::default());
        let key = format!("test:{}", std::process::id());
        let a = shared(key.clone(), || Vault::open(backend.clone())).unwrap();
        let b = shared(key, || panic!("jamais rouvert")).unwrap();
        a.set("cle", "v").unwrap();
        assert_eq!(b.get("cle").unwrap().expose(), "v");
    }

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
