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
    /// Serveur hébergé rejoint par son nom de domaine (vide : appairé par code). Son empreinte est épinglée à la
    /// première connexion : si le DNS en annonce une autre ensuite, l'appareil refuse et prévient.
    #[serde(default)]
    pub server: String,
}

/// Alerte quand le domaine annonce une autre empreinte que celle épinglée.
pub fn identity_changed(domain: &str) -> String {
    format!("L'identité du serveur {domain} a changé. Par sécurité, Akastan ne s'y connecte plus : si l'administrateur l'a réinstallé, reconnectez-vous à ce serveur (Réglages → Compte) ; sinon, n'allez pas plus loin.")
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

    /// Requête et sa réponse. Délai borné : une liaison coupée sans être vue (réseau tombé) ne laisse plus l'appelant
    /// attendre sans fin ; 45 s, 3 min pour le diagnostic et les essais.
    pub async fn call(&self, req: Request) -> Result<Response, String> {
        let wait = if matches!(req, Request::Medic | Request::Try { .. }) { 180 } else { 45 };
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if !self.send(ToCore::Request { id, req }) {
            self.pending.lock().unwrap().remove(&id);
            return Err("noyau injoignable".into());
        }
        // à l'échéance, la requête encore en attente reçoit une erreur ; minuteur Tokio si l'appel tourne dans son
        // runtime, sinon un fil léger (appels depuis l'exécuteur de l'interface)
        let pending = self.pending.clone();
        let expire = move || {
            if let Some(s) = pending.lock().unwrap().remove(&id) {
                let _ = s.send(Err("Le noyau ne répond pas. Vérifiez la connexion, puis réessayez.".into()));
            }
        };
        let after = std::time::Duration::from_secs(wait);
        match tokio::runtime::Handle::try_current() {
            Ok(h) => drop(h.spawn(async move {
                tokio::time::sleep(after).await;
                expire();
            })),
            Err(_) => drop(std::thread::Builder::new().name("akastan-delai".into()).spawn(move || {
                std::thread::sleep(after);
                expire();
            })),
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

/// Connexion par Google ou Discord depuis cet appareil : écoute le retour du navigateur sur
/// `127.0.0.1:SSO_CALLBACK_PORT`, demande l'adresse au noyau, l'ouvre avec `open`, attend le retour (5 min au plus)
/// et le transmet au noyau. `purpose` : « compte » ou « mail ». Rend la réponse finale du noyau.
pub async fn sso(remote: &Remote, provider: &str, purpose: &str, open: impl Fn(&str)) -> Result<Response, String> {
    sso_within(remote, provider, purpose, open, std::time::Duration::from_secs(300)).await
}

/// Comme [`sso`], avec un délai choisi (3 min quand Monsieur l'a demandé à la voix et attend).
pub async fn sso_within(remote: &Remote, provider: &str, purpose: &str, open: impl Fn(&str), within: std::time::Duration) -> Result<Response, String> {
    use crate::proto::SSO_CALLBACK_PORT;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", SSO_CALLBACK_PORT))
        .await
        .map_err(|e| format!("retour de connexion impossible (port {SSO_CALLBACK_PORT} pris ?) : {e}"))?;
    let state = match remote.call(crate::proto::Request::SsoStart { provider: provider.into(), port: SSO_CALLBACK_PORT, purpose: purpose.into() }).await? {
        Response::SsoUrl { url, state } => {
            open(&url);
            state
        }
        _ => return Err("réponse inattendue du noyau".into()),
    };
    let wait = async {
        loop {
            let (mut sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; 8192];
            let n = tokio::time::timeout(std::time::Duration::from_secs(5), sock.read(&mut buf)).await.ok().and_then(|r| r.ok()).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or_default().to_string();
            if !path.starts_with("/callback") {
                let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
                continue;
            }
            let q = query(&path);
            let got_state = q.get("state").cloned().unwrap_or_default();
            let ok = q.contains_key("code") && got_state == state;
            let page = if ok { "Connexion réussie : vous pouvez fermer cette page et revenir à Akastan." } else { "Connexion refusée ou annulée : revenez à Akastan pour réessayer." };
            let body = format!("<!doctype html><meta charset=utf-8><title>Akastan</title><body style=\"font:16px system-ui;background:#1e1e1f;color:#f2f2f4;display:grid;place-items:center;height:90vh\">{page}</body>");
            let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            if got_state != state {
                continue; // retour d'une autre connexion : ignoré
            }
            return match q.get("code") {
                Some(code) => Ok(code.clone()),
                None => Err(match q.get("error").map(String::as_str) {
                    Some("access_denied") => "Connexion annulée.".to_string(),
                    Some(e) => format!("Connexion refusée : {e}"),
                    None => "Connexion refusée.".to_string(),
                }),
            };
        }
    };
    let code = tokio::time::timeout(within, wait).await.map_err(|_| format!("Connexion abandonnée ({} min sans retour du navigateur).", within.as_secs().div_ceil(60)))??;
    remote.call(crate::proto::Request::SsoFinish { state, code }).await
}

/// Paramètres d'une adresse « /callback?a=b&c=d » (décodage des %XX et des +).
fn query(path: &str) -> HashMap<String, String> {
    let q = path.split_once('?').map(|x| x.1).unwrap_or_default();
    q.split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_query() {
        let q = query("/callback?code=4%2F0Ab_x&state=abc&scope=email+openid");
        assert_eq!(q["code"], "4/0Ab_x");
        assert_eq!(q["scope"], "email openid");
        assert_eq!(decode("100%"), "100%");
    }
}
