//! QUIC (quinn + rustls, Rust pur) avec authentification mutuelle par **empreinte** de certificat.
//!
//! Pas d'autorité de certification : chaque noyau et chaque appareil a son propre certificat, créé une fois.
//! - Le client épingle l'empreinte du noyau à l'appairage. Le code d'appairage contient le début de cette
//!   empreinte : un intermédiaire sur le réseau ne peut pas se faire passer pour le noyau pendant l'appairage.
//! - Le noyau ne parle qu'aux appareils dont il connaît l'empreinte (sauf pour l'appairage lui-même).

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::proto::{ALPN, MAX_MESSAGE};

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

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Empreinte SHA-256 (hexadécimal) d'un certificat.
pub fn fingerprint(der: &[u8]) -> String {
    hex::encode(Sha256::digest(der))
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

/// Code d'appairage montré par le noyau : « 123456-ABCD2345 » (code à usage unique + début d'empreinte du noyau).
pub fn pairing_code(secret6: &str, core_fp: &str) -> String {
    format!("{secret6}-{}", short_fingerprint(core_fp))
}

/// Sépare un code saisi en (code à 6 chiffres, début d'empreinte attendu). Tolère espaces et minuscules.
pub fn parse_pairing_code(code: &str) -> Option<(String, String)> {
    let c: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    if c.len() != 14 {
        return None;
    }
    let (digits, fp) = c.split_at(6);
    digits.chars().all(|d| d.is_ascii_digit()).then(|| (digits.to_string(), fp.replace(['I', 'L'], "1").replace('O', "0")))
}

/// Certificat et clé d'un noyau ou d'un appareil, gardés dans `dir` (droits 0600).
pub struct Identity {
    pub cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

impl Identity {
    pub fn load_or_create(dir: &Path, name: &str) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(io)?;
        let (cert_path, key_path) = (dir.join(format!("{name}.cert.der")), dir.join(format!("{name}.key.der")));
        if let (Ok(c), Ok(k)) = (std::fs::read(&cert_path), std::fs::read(&key_path)) {
            return Ok(Self { cert: CertificateDer::from(c), key: PrivatePkcs8KeyDer::from(k) });
        }
        let ck = rcgen::generate_simple_self_signed(vec!["akastan".to_string()]).map_err(io)?;
        let cert = ck.cert.der().to_vec();
        let key = ck.signing_key.serialize_der();
        write_private(&key_path, &key)?;
        std::fs::write(&cert_path, &cert).map_err(io)?;
        Ok(Self { cert: CertificateDer::from(cert), key: PrivatePkcs8KeyDer::from(key) })
    }

    pub fn fingerprint(&self) -> String {
        fingerprint(&self.cert)
    }

    fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(self.key.clone_key())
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

fn algorithms() -> WebPkiSupportedAlgorithms {
    provider().signature_verification_algorithms
}

/// Ce que le client attend du noyau.
#[derive(Debug, Clone)]
pub enum Expect {
    /// Empreinte complète (appareil déjà appairé).
    Pinned(String),
    /// Début d'empreinte (pendant l'appairage, tiré du code).
    Prefix(String),
}

#[derive(Debug)]
struct CoreVerifier {
    expect: Expect,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for CoreVerifier {
    fn verify_server_cert(&self, end_entity: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity);
        let ok = match &self.expect {
            Expect::Pinned(p) => &fp == p,
            Expect::Prefix(p) => short_fingerprint(&fp) == *p,
        };
        if ok { Ok(ServerCertVerified::assertion()) } else { Err(rustls::Error::General("empreinte du noyau inattendue".into())) }
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 refusé".into()))
    }
    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// Le noyau accepte tout certificat **bien signé** à la poignée de main ; il décide ensuite d'après son empreinte
/// (appareil connu, ou appairage en cours).
#[derive(Debug)]
struct DeviceVerifier {
    algs: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for DeviceVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> std::result::Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 refusé".into()))
    }
    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(5)));
    t.max_idle_timeout(Some(Duration::from_secs(30).try_into().expect("délai")));
    Arc::new(t)
}

/// Point d'écoute du noyau.
pub fn server(identity: &Identity, addr: SocketAddr) -> Result<quinn::Endpoint> {
    let verifier = Arc::new(DeviceVerifier { algs: algorithms() });
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert.clone()], identity.key())
        .map_err(io)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = QuicServerConfig::try_from(tls).map_err(io)?;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    cfg.transport_config(transport());
    quinn::Endpoint::server(cfg, addr).map_err(io)
}

/// Connexion d'un client au noyau. Le point d'accès (`Endpoint`) est rendu avec la connexion et doit vivre aussi
/// longtemps qu'elle : sans lui, plus rien n'est reçu (ni messages, ni maintien de la liaison).
pub async fn connect(identity: &Identity, addr: SocketAddr, expect: Expect) -> Result<(quinn::Endpoint, quinn::Connection)> {
    let verifier = Arc::new(CoreVerifier { expect, algs: algorithms() });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert.clone()], identity.key())
        .map_err(io)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = QuicClientConfig::try_from(tls).map_err(io)?;
    let mut cfg = quinn::ClientConfig::new(Arc::new(crypto));
    cfg.transport_config(transport());
    let bind: SocketAddr = if addr.is_ipv6() { "[::]:0".parse().expect("adresse") } else { "0.0.0.0:0".parse().expect("adresse") };
    let mut ep = quinn::Endpoint::client(bind).map_err(io)?;
    ep.set_default_client_config(cfg);
    let conn = ep.connect(addr, "akastan").map_err(io)?.await.map_err(|e| {
        if e.to_string().contains("empreinte") { LinkError::WrongCore } else { io(e) }
    })?;
    Ok((ep, conn))
}

/// Empreinte du certificat présenté par l'autre bout.
pub fn peer_fingerprint(conn: &quinn::Connection) -> Option<String> {
    let id = conn.peer_identity()?;
    let certs = id.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    certs.first().map(|c| fingerprint(c))
}

/// Envoi d'un message de contrôle (longueur sur 4 octets + JSON).
pub async fn send<T: Serialize>(stream: &mut quinn::SendStream, msg: &T) -> Result<()> {
    let body = serde_json::to_vec(msg).map_err(|e| LinkError::Decode(e.to_string()))?;
    stream.write_all(&(body.len() as u32).to_be_bytes()).await.map_err(io)?;
    stream.write_all(&body).await.map_err(io)
}

/// Lecture d'un message de contrôle ; `Ok(None)` : flux terminé proprement.
pub async fn recv<T: DeserializeOwned>(stream: &mut quinn::RecvStream) -> Result<Option<T>> {
    let mut len = [0u8; 4];
    match stream.read_exact(&mut len).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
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
    fn pairing_codes() {
        let fp = fingerprint(b"noyau");
        let code = pairing_code("042917", &fp);
        assert_eq!(code.len(), 15);
        let (d, p) = parse_pairing_code(&code.to_lowercase().replace('-', " ")).unwrap();
        assert_eq!((d.as_str(), p.as_str()), ("042917", short_fingerprint(&fp).as_str()));
        assert!(parse_pairing_code("12345-ABCD").is_none());
    }

    #[tokio::test]
    async fn mutual_auth_over_quic() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = std::env::temp_dir().join(format!("akastan-link-test-{}", std::process::id()));
        let core = Identity::load_or_create(&dir, "core").unwrap();
        let device = Identity::load_or_create(&dir, "device").unwrap();
        let ep = server(&core, "127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = ep.local_addr().unwrap();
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
        // mauvais noyau : refusé
        let wrong = connect(&device, addr, Expect::Pinned("00".repeat(32))).await;
        assert!(wrong.is_err());
        // appairage par début d'empreinte, puis échange
        let (_ep, conn) = connect(&device, addr, Expect::Prefix(short_fingerprint(&core.fingerprint()))).await.unwrap();
        let (mut tx, mut rx) = conn.open_bi().await.unwrap();
        send(&mut tx, &ToCore::Hello { version: 1, device: "test".into(), platform: "macos".into() }).await.unwrap();
        let r: ToClient = recv(&mut rx).await.unwrap().unwrap();
        assert!(matches!(r, ToClient::Conversation { active: true }));
        conn.close(0u32.into(), b"fin");
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(dir);
    }
}
