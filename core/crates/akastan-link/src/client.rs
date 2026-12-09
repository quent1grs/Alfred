//! Côté appareil : configuration (empreinte du noyau), appairage local, requêtes au noyau.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use crate::proto::{Request, Response, ToCore};
use crate::transport::invitation;

/// `client.toml` : à quel noyau cet appareil appartient.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ClientConfig {
    /// Adresse directe du noyau (« hôte:port »), essayée en plus : noyau sur cette machine. Vide : le noyau est
    /// joint par son empreinte seule (réseau local, à travers les box ou par relais).
    #[serde(default)]
    pub core: String,
    /// Empreinte complète du noyau (sa clé publique), épinglée à l'appairage.
    pub core_fingerprint: String,
    pub profile: String,
    pub device_name: String,
    /// Version de la liaison (2 : iroh). Une configuration plus ancienne ne joint plus rien : nouvel appairage.
    #[serde(default)]
    pub link: u32,
}

/// Version de la liaison écrite dans `client.toml`.
pub const LINK_VERSION: u32 = 2;

impl ClientConfig {
    pub fn load(path: &Path) -> Option<Self> {
        let c: Self = toml::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        (c.link == LINK_VERSION && c.core_fingerprint.len() == 64).then_some(c)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, path)
    }
}

#[derive(Deserialize)]
struct PairingFile {
    code: String,
    expires_at: i64,
    #[serde(default)]
    tries: u32,
}

/// Fichier public où le noyau écrit son empreinte (clé publique).
pub const CORE_ID_FILE: &str = "core.id";

/// Noyau sur cette même machine, même compte : invitation en cours, lue directement (aucune saisie).
pub fn local_pairing_code(core_dir: &Path) -> Option<String> {
    let p: PairingFile = serde_json::from_slice(&std::fs::read(core_dir.join("pairing.json")).ok()?).ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
    if p.expires_at < now || p.tries >= 5 {
        return None;
    }
    let id = std::fs::read_to_string(core_dir.join(CORE_ID_FILE)).ok()?;
    Some(invitation(&p.code, id.trim()))
}

/// Dossier du noyau local (même rangement que `akastand`).
pub fn local_core_dir() -> Option<PathBuf> {
    akastan_core::profiles::Layout::system().ok().map(|l| l.core_dir())
}

type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Response, String>>>>;

/// Requêtes de l'appareil vers le noyau ; utilisable depuis n'importe quel exécuteur (interface GPUI comprise).
#[derive(Clone, Default)]
pub struct Remote {
    tx: Arc<Mutex<Option<mpsc::UnboundedSender<ToCore>>>>,
    next: Arc<AtomicU64>,
    pending: Arc<Pending>,
}

impl Remote {
    /// Branché par la liaison quand elle est établie, débranché quand elle tombe.
    pub fn set_link(&self, tx: Option<mpsc::UnboundedSender<ToCore>>) {
        let down = tx.is_none();
        *self.tx.lock().unwrap() = tx;
        if down {
            for (_, s) in self.pending.lock().unwrap().drain() {
                let _ = s.send(Err("noyau injoignable".into()));
            }
        }
    }

    pub fn connected(&self) -> bool {
        self.tx.lock().unwrap().is_some()
    }

    /// Message sans réponse ; `false` si le noyau est injoignable.
    pub fn send(&self, msg: ToCore) -> bool {
        self.tx.lock().unwrap().as_ref().is_some_and(|t| t.send(msg).is_ok())
    }

    pub async fn call(&self, req: Request) -> Result<Response, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if !self.send(ToCore::Request { id, req }) {
            self.pending.lock().unwrap().remove(&id);
            return Err("noyau injoignable".into());
        }
        rx.await.unwrap_or_else(|_| Err("noyau injoignable".into()))
    }

    /// Réponse reçue du noyau.
    pub fn resolve(&self, id: u64, result: Result<Response, String>) {
        if let Some(s) = self.pending.lock().unwrap().remove(&id) {
            let _ = s.send(result);
        }
    }
}
