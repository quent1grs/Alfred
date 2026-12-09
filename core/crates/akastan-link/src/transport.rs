//! Liaison pair à pair (iroh : QUIC, Rust pur) : un appareil joint son noyau de partout, sans port ouvert ni
//! réseau privé à installer.
//!
//! - Chaque noyau et chaque appareil a une clé Ed25519, créée une fois ; sa clé publique est son identité
//!   (« empreinte », en hexadécimal). La poignée de main QUIC prouve cette identité des deux côtés.
//! - Chemin : direct sur le réseau local (annonce mDNS), sinon à travers les box (hole punching), sinon par un
//!   relais qui ne voit que des paquets chiffrés. Adresses publiées par DNS (pkarr) : l'identité suffit pour joindre.
//! - Appairage : à la maison, un code court (6 chiffres + début d'empreinte du noyau, trouvé par mDNS) ; de
//!   partout, une invitation qui porte l'empreinte complète. Ensuite le client épingle l'empreinte du noyau.
//! - Le noyau ne parle qu'aux appareils dont il connaît l'empreinte (sauf pour l'appairage lui-même).

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{EndpointAddr, EndpointId, SecretKey};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use n0_future::StreamExt;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::proto::{ALPN, MAX_MESSAGE};

pub use iroh::Endpoint;
pub use iroh::endpoint::{Connection, RecvStream, SendStream};

/// Nom du service annoncé sur le réseau local.
const MDNS_SERVICE: &str = "akastan";
/// Recherche du noyau sur le réseau local pendant l'appairage par code court.
const LAN_SEARCH: Duration = Duration::from_secs(8);

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("liaison : {0}")]
    Io(String),
    #[error("noyau inattendu : empreinte différente")]
    WrongCore,
    #[error("message illisible : {0}")]
    Decode(String),
    #[error("liaison fermée")]
    Closed,
}

pub type Result<T> = std::result::Result<T, LinkError>;

fn io<E: std::fmt::Display>(e: E) -> LinkError {
    LinkError::Io(e.to_string())
}

/// Empreinte SHA-256 (hexadécimal) de données quelconques (tests, anciens certificats).
pub fn fingerprint(der: &[u8]) -> String {
    hex::encode(Sha256::digest(der))
}

/// Empreinte d'une identité iroh : sa clé publique en hexadécimal (64 caractères).
pub fn id_fingerprint(id: &EndpointId) -> String {
    hex::encode(id.as_bytes())
}

fn parse_id(fp_hex: &str) -> Option<EndpointId> {
    let bytes: [u8; 32] = hex::decode(fp_hex).ok()?.try_into().ok()?;
    EndpointId::from_bytes(&bytes).ok()
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Début d'empreinte lisible : 8 caractères base32 (40 bits).
pub fn short_fingerprint(fp_hex: &str) -> String {
    let bytes = hex::decode(fp_hex).unwrap_or_default();
    let mut bits: u64 = 0;
    for b in bytes.iter().take(5) {
        bits = (bits << 8) | *b as u64;
    }
    (0..8).rev().map(|i| CROCKFORD[((bits >> (i * 5)) & 31) as usize] as char).collect()
}

/// Code d'appairage court, pour la maison : « 123456-ABCD2345 » (code à usage unique + début d'empreinte du noyau).
pub fn pairing_code(secret6: &str, core_fp: &str) -> String {
    format!("{secret6}-{}", short_fingerprint(core_fp))
}

/// Invitation, valable de partout : « akastan:123456:<empreinte complète du noyau> ».
pub fn invitation(secret6: &str, core_fp: &str) -> String {
    format!("akastan:{secret6}:{core_fp}")
}

/// Serveur par défaut, fixé à la compilation (`AKASTAN_DEFAULT_SERVER=akastan.exemple.fr`) ; vide : à saisir.
pub const DEFAULT_SERVER: &str = match option_env!("AKASTAN_DEFAULT_SERVER") {
    Some(s) => s,
    None => "",
};

/// Nom de domaine d'un serveur saisi librement (« https://Akastan.fr/ », « akastan.fr:443 ») ; `None` : ce n'en est
/// pas un (code d'appairage, invitation, adresse IP…).
pub fn server_domain(input: &str) -> Option<String> {
    let t = input.trim().to_lowercase();
    let t = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(&t);
    let host = t.split(['/', '?', '#']).next()?.split(':').next()?.trim_end_matches('.');
    let ok = host.contains('.')
        && host.len() <= 253
        && host.parse::<std::net::IpAddr>().is_err()
        && host.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    ok.then(|| host.to_string())
}

/// Empreinte annoncée dans un enregistrement TXT : `id=<64 hexadécimaux>`.
pub fn txt_id(txt: &str) -> Option<String> {
    txt.split_whitespace().find_map(|w| w.strip_prefix("id=")).map(str::to_lowercase).filter(|id| parse_id(id).is_some())
}

/// Empreinte du noyau d'un domaine, lue dans `_akastan.<domaine> TXT "id=…"` (pas de serveur web à tenir). Le DNS
/// n'est pas signé : l'empreinte est ensuite épinglée sur l'appareil (confiance au premier usage).
pub async fn resolve_server(domain: &str) -> std::result::Result<String, String> {
    use hickory_resolver::proto::rr::RData;
    let host = server_domain(domain).ok_or_else(|| format!("adresse de serveur invalide : {domain}"))?;
    let r = hickory_resolver::TokioResolver::builder_tokio().map_err(|e| format!("DNS indisponible : {e}"))?.build().map_err(|e| format!("DNS indisponible : {e}"))?;
    let l = r.txt_lookup(format!("_akastan.{host}.")).await.map_err(|_| format!("Aucun serveur Akastan annoncé à {host} (enregistrement _akastan.{host} introuvable)."))?;
    let mut ids: Vec<String> = l.answers().iter().filter_map(|rec| match &rec.data { RData::TXT(t) => txt_id(&t.to_string()), _ => None }).collect();
    ids.sort();
    ids.dedup();
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err(format!("{host} n'annonce pas d'empreinte de noyau valable.")),
        _ => Err(format!("{host} annonce plusieurs noyaux : enregistrement à corriger.")),
    }
}

/// Sépare un code ou une invitation en (code à 6 chiffres, noyau attendu). Tolère espaces et minuscules.
pub fn parse_pairing_code(code: &str) -> Option<(String, Expect)> {
    let t = code.trim();
    if let Some(rest) = t.strip_prefix("akastan:") {
        let (digits, fp) = rest.split_once(':')?;
        let fp = fp.trim().to_lowercase();
        return (digits.len() == 6 && digits.chars().all(|d| d.is_ascii_digit()) && parse_id(&fp).is_some()).then(|| (digits.to_string(), Expect::Pinned(fp)));
    }
    let c: String = t.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    if c.len() != 14 {
        return None;
    }
    let (digits, fp) = c.split_at(6);
    digits.chars().all(|d| d.is_ascii_digit()).then(|| (digits.to_string(), Expect::Prefix(fp.replace(['I', 'L'], "1").replace('O', "0"))))
}

/// Clé d'un noyau ou d'un appareil, gardée dans `dir` (droits 0600).
pub struct Identity {
    secret: SecretKey,
}

impl Identity {
    pub fn load_or_create(dir: &Path, name: &str) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(io)?;
        let key_path = dir.join(format!("{name}.key"));
        if let Ok(bytes) = std::fs::read(&key_path)
            && let Ok(b) = <[u8; 32]>::try_from(bytes.as_slice())
        {
            return Ok(Self { secret: SecretKey::from_bytes(&b) });
        }
        let secret = SecretKey::generate();
        write_private(&key_path, &secret.to_bytes())?;
        Ok(Self { secret })
    }

    pub fn id(&self) -> EndpointId {
        self.secret.public()
    }

    pub fn fingerprint(&self) -> String {
        id_fingerprint(&self.id())
    }
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).map_err(io)?;
        f.write_all(data).map_err(io)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, data).map_err(io)
    }
}

/// Ce que le client attend du noyau.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Empreinte complète (appareil déjà appairé, ou invitation).
    Pinned(String),
    /// Début d'empreinte (code court, à la maison) : le noyau est cherché sur le réseau local.
    Prefix(String),
}

/// Point d'accès du noyau : écoute sur `addr` (port fixe, pour les clients de la même machine), annoncé sur le
/// réseau local et joignable de partout par son identité.
pub async fn server(identity: &Identity, addr: SocketAddr) -> Result<Endpoint> {
    Endpoint::builder(presets::N0)
        .secret_key(identity.secret.clone())
        .alpns(vec![ALPN.to_vec()])
        .bind_addr(addr)
        .map_err(io)?
        .address_lookup(MdnsAddressLookup::builder().advertise(true).service_name(MDNS_SERVICE))
        .bind()
        .await
        .map_err(io)
}

/// Point d'accès d'un appareil, gardé pour toute sa vie (les connexions en dépendent).
pub struct ClientEndpoint {
    pub endpoint: Endpoint,
    mdns: Option<MdnsAddressLookup>,
}

pub async fn client(identity: &Identity) -> Result<ClientEndpoint> {
    let endpoint = Endpoint::builder(presets::N0).secret_key(identity.secret.clone()).bind().await.map_err(io)?;
    // recherche des noyaux du réseau local (sans s'annoncer soi-même) ; un réseau sans multicast s'en passe
    let mdns = MdnsAddressLookup::builder().advertise(false).service_name(MDNS_SERVICE).build(endpoint.id()).ok();
    if let (Some(m), Ok(services)) = (&mdns, endpoint.address_lookup()) {
        services.add(m.clone());
    }
    Ok(ClientEndpoint { endpoint, mdns })
}

impl ClientEndpoint {
    /// Connexion au noyau. `hint` : une adresse directe connue (noyau sur cette machine), essayée en plus.
    pub async fn connect(&self, expect: &Expect, hint: Option<SocketAddr>) -> Result<Connection> {
        let id = match expect {
            Expect::Pinned(fp) => parse_id(fp).ok_or(LinkError::WrongCore)?,
            Expect::Prefix(prefix) => self.find_on_lan(prefix).await?,
        };
        let mut addr = EndpointAddr::new(id);
        if let Some(h) = hint {
            addr = addr.with_ip_addr(h);
        }
        let conn = self.endpoint.connect(addr, ALPN).await.map_err(io)?;
        // la poignée de main a prouvé l'identité : vérification de principe
        if conn.remote_id() != id {
            return Err(LinkError::WrongCore);
        }
        Ok(conn)
    }

    /// Noyau du réseau local dont l'empreinte commence par `prefix` (annonce mDNS).
    async fn find_on_lan(&self, prefix: &str) -> Result<EndpointId> {
        let mdns = self.mdns.as_ref().ok_or_else(|| LinkError::Io("réseau local sans recherche (mDNS) : utilisez une invitation".into()))?;
        let mut events = mdns.subscribe().await;
        let search = async {
            while let Some(ev) = events.next().await {
                if let DiscoveryEvent::Discovered { endpoint_info, .. } = ev
                    && short_fingerprint(&id_fingerprint(&endpoint_info.endpoint_id)) == prefix
                {
                    return Some(endpoint_info.endpoint_id);
                }
            }
            None
        };
        tokio::time::timeout(LAN_SEARCH, search)
            .await
            .ok()
            .flatten()
            .ok_or_else(|| LinkError::Io("noyau introuvable sur ce réseau : même Wi-Fi ? Sinon, utilisez une invitation".into()))
    }
}

/// Empreinte de l'autre bout (sa clé publique, prouvée par la poignée de main).
pub fn peer_fingerprint(conn: &Connection) -> Option<String> {
    Some(id_fingerprint(&conn.remote_id()))
}

/// Envoi d'un message de contrôle (longueur sur 4 octets + JSON).
pub async fn send<T: Serialize>(stream: &mut SendStream, msg: &T) -> Result<()> {
    let body = serde_json::to_vec(msg).map_err(|e| LinkError::Decode(e.to_string()))?;
    stream.write_all(&(body.len() as u32).to_be_bytes()).await.map_err(io)?;
    stream.write_all(&body).await.map_err(io)
}

/// Lecture d'un message de contrôle ; `Ok(None)` : flux terminé proprement.
pub async fn recv<T: DeserializeOwned>(stream: &mut RecvStream) -> Result<Option<T>> {
    let mut len = [0u8; 4];
    match stream.read_exact(&mut len).await {
        Ok(()) => {}
        Err(iroh::endpoint::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(e) => return Err(io(e)),
    }
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_MESSAGE {
        return Err(LinkError::Decode(format!("message trop long ({n} octets)")));
    }
    let mut buf = vec![0u8; n];
    stream.read_exact(&mut buf).await.map_err(io)?;
    serde_json::from_slice(&buf).map(Some).map_err(|e| LinkError::Decode(e.to_string()))
}

/// Lecture d'un paquet de voix ([`crate::proto::VoiceFrame`]) : (génération, Opus).
pub async fn recv_voice<R: AsyncReadExt + Unpin>(r: &mut R) -> Result<Option<(u32, Vec<u8>)>> {
    let mut head = [0u8; 6];
    if r.read_exact(&mut head).await.is_err() {
        return Ok(None);
    }
    let generation = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let n = u16::from_be_bytes([head[4], head[5]]) as usize;
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await.map_err(io)?;
    Ok(Some((generation, buf)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{ToClient, ToCore};

    #[test]
    fn server_domains_and_txt() {
        assert_eq!(server_domain(" https://Akastan.Exemple.fr:443/x ").as_deref(), Some("akastan.exemple.fr"));
        assert_eq!(server_domain("akastan.fr.").as_deref(), Some("akastan.fr"));
        for bad in ["123456-ABCD2345", "akastan:123456:ab", "192.168.1.2", "localhost", "a..b", "-a.fr", "a b.fr"] {
            assert_eq!(server_domain(bad), None, "{bad}");
        }
        let id = Identity { secret: SecretKey::from_bytes(&[5u8; 32]) }.fingerprint();
        assert_eq!(txt_id(&format!("v=1 id={}", id.to_uppercase())), Some(id.clone()));
        assert_eq!(txt_id("id=1234"), None);
    }

    #[test]
    fn pairing_codes() {
        let fp = hex::encode([7u8; 32]);
        let code = pairing_code("042917", &fp);
        assert_eq!(code.len(), 15);
        let (d, e) = parse_pairing_code(&code.to_lowercase().replace('-', " ")).unwrap();
        assert_eq!(d, "042917");
        assert_eq!(e, Expect::Prefix(short_fingerprint(&fp)));
        assert!(parse_pairing_code("12345-ABCD").is_none());
        let id = Identity { secret: SecretKey::from_bytes(&[3u8; 32]) };
        let inv = invitation("123456", &id.fingerprint());
        assert_eq!(parse_pairing_code(&inv).unwrap(), ("123456".into(), Expect::Pinned(id.fingerprint())));
        assert!(parse_pairing_code("akastan:123456:zz").is_none());
    }

    #[tokio::test]
    async fn mutual_auth_over_quic() {
        let dir = std::env::temp_dir().join(format!("akastan-link-test-{}", std::process::id()));
        let core = Identity::load_or_create(&dir, "core").unwrap();
        assert_eq!(Identity::load_or_create(&dir, "core").unwrap().fingerprint(), core.fingerprint()); // relue
        let device = Identity::load_or_create(&dir, "device").unwrap();
        let ep = server(&core, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let port = ep.bound_sockets()[0].port();
        let hint: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let device_fp = device.fingerprint();
        let srv = tokio::spawn(async move {
            // les poignées de main ratées (mauvais noyau attendu) sont ignorées, comme dans le vrai noyau
            let conn = loop {
                if let Ok(c) = ep.accept().await.unwrap().await {
                    break c;
                }
            };
            assert_eq!(peer_fingerprint(&conn).unwrap(), device_fp);
            let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
            let m: ToCore = recv(&mut rx).await.unwrap().unwrap();
            assert!(matches!(m, ToCore::Hello { version: 1, .. }));
            send(&mut tx, &ToClient::Conversation { active: true }).await.unwrap();
            conn.closed().await;
        });
        let me = client(&device).await.unwrap();
        // mauvais noyau : refusé
        let other = Identity { secret: SecretKey::from_bytes(&[9u8; 32]) };
        let wrong = tokio::time::timeout(Duration::from_secs(5), me.connect(&Expect::Pinned(other.fingerprint()), Some(hint))).await;
        assert!(!matches!(wrong, Ok(Ok(_))));
        let conn = me.connect(&Expect::Pinned(core.fingerprint()), Some(hint)).await.unwrap();
        let (mut tx, mut rx) = conn.open_bi().await.unwrap();
        send(&mut tx, &ToCore::Hello { version: 1, device: "test".into(), platform: "macos".into() }).await.unwrap();
        let r: ToClient = recv(&mut rx).await.unwrap().unwrap();
        assert!(matches!(r, ToClient::Conversation { active: true }));
        conn.close(0u32.into(), b"fin");
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(dir);
    }
    /// Joint un noyau par sa seule empreinte (relais et DNS d'iroh, comme hors de la maison). Réseau requis.
    #[tokio::test]
    #[ignore]
    async fn joins_by_identity_alone() {
        let dir = std::env::temp_dir().join(format!("akastan-link-id-{}", std::process::id()));
        let core = Identity::load_or_create(&dir, "core").unwrap();
        let device = Identity::load_or_create(&dir, "device").unwrap();
        let ep = server(&core, "0.0.0.0:0".parse().unwrap()).await.unwrap();
        ep.online().await;
        let srv = tokio::spawn(async move {
            let conn = ep.accept().await.unwrap().await.unwrap();
            let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
            let m: ToCore = recv(&mut rx).await.unwrap().unwrap();
            send(&mut tx, &m).await.unwrap();
            conn.closed().await;
        });
        let me = client(&device).await.unwrap();
        let t0 = std::time::Instant::now();
        let conn = tokio::time::timeout(Duration::from_secs(30), me.connect(&Expect::Pinned(core.fingerprint()), None)).await.unwrap().unwrap();
        let (mut tx, mut rx) = conn.open_bi().await.unwrap();
        send(&mut tx, &ToCore::Interrupt).await.unwrap();
        assert!(matches!(recv::<ToCore>(&mut rx).await.unwrap(), Some(ToCore::Interrupt)));
        eprintln!("joint par l'empreinte seule en {} ms", t0.elapsed().as_millis());
        conn.close(0u32.into(), b"fin");
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(dir);
    }
}
