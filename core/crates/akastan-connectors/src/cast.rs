//! Chromecast et enceintes Google Cast du réseau local : les trouver (mDNS), voir ce qu'ils jouent, les piloter
//! (lecture, pause, arrêt, avance, piste suivante, volume, muet, quitter l'application) et y diffuser un lien de
//! média (vidéo, musique, image).
//!
//! Protocole Cast v2 : TLS sur le port 8009, messages protobuf `CastMessage` (encodés ici à la main : six champs)
//! portant du JSON. Le Chromecast présente un certificat auto-signé, comme pour toutes les applications Cast :
//! la liaison est chiffrée mais l'identité de l'appareil n'est pas vérifiée. Elle n'est ouverte que vers une
//! adresse du réseau local trouvée par mDNS.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls;

const SERVICE: &str = "_googlecast._tcp.local.";
const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
const RECEIVER: &str = "receiver-0";
const SENDER: &str = "sender-0";
/// Lecteur multimédia par défaut de Google (vidéo, audio, image par lien).
const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
const TIMEOUT: Duration = Duration::from_secs(6);

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Serialize)]
pub struct Device {
    pub nom: String,
    pub modele: String,
    pub ip: String,
    pub port: u16,
}

fn local(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_link_local(),
        IpAddr::V6(v) => (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// Appareils Cast du réseau local (attente `wait` pour les réponses).
pub async fn discover(wait: Duration) -> Result<Vec<Device>> {
    tokio::task::spawn_blocking(move || {
        let mdns = mdns_sd::ServiceDaemon::new().map_err(|e| e.to_string())?;
        let rx = mdns.browse(SERVICE).map_err(|e| e.to_string())?;
        let deadline = std::time::Instant::now() + wait;
        let mut found: Vec<Device> = Vec::new();
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(mdns_sd::ServiceEvent::ServiceResolved(s)) => {
                    let Some(ip) = s.get_addresses_v4().into_iter().map(IpAddr::V4).find(local) else { continue };
                    let nom = s.get_property_val_str("fn").unwrap_or(&s.fullname).to_string();
                    if found.iter().any(|d| d.nom == nom) {
                        continue;
                    }
                    found.push(Device { nom, modele: s.get_property_val_str("md").unwrap_or_default().to_string(), ip: ip.to_string(), port: s.get_port() });
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let _ = mdns.shutdown();
        found.sort_by(|a, b| a.nom.cmp(&b.nom));
        Ok(found)
    })
    .await
    .map_err(|e| e.to_string())?
}

// --- protobuf CastMessage ---

fn varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn field_str(out: &mut Vec<u8>, field: u64, s: &str) {
    varint(out, field << 3 | 2);
    varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn encode(source: &str, dest: &str, ns: &str, payload: &str) -> Vec<u8> {
    let mut m = Vec::new();
    varint(&mut m, 1 << 3); // protocol_version = CASTV2_1_0
    varint(&mut m, 0);
    field_str(&mut m, 2, source);
    field_str(&mut m, 3, dest);
    field_str(&mut m, 4, ns);
    varint(&mut m, 5 << 3); // payload_type = STRING
    varint(&mut m, 0);
    field_str(&mut m, 6, payload);
    let mut framed = (m.len() as u32).to_be_bytes().to_vec();
    framed.extend(m);
    framed
}

fn read_varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let (mut v, mut shift) = (0u64, 0);
    loop {
        let byte = *b.get(*i)?;
        *i += 1;
        v |= ((byte & 0x7f) as u64) << shift;
        if byte < 0x80 {
            return Some(v);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// (source, espace de noms, charge JSON) d'un message reçu.
fn decode(b: &[u8]) -> Option<(String, String, String)> {
    let (mut source, mut ns, mut payload) = (String::new(), String::new(), String::new());
    let mut i = 0;
    while i < b.len() {
        let key = read_varint(b, &mut i)?;
        match key & 7 {
            0 => {
                read_varint(b, &mut i)?;
            }
            2 => {
                let len = read_varint(b, &mut i)? as usize;
                let s = b.get(i..i + len)?;
                i += len;
                let text = String::from_utf8_lossy(s).into_owned();
                match key >> 3 {
                    2 => source = text,
                    4 => ns = text,
                    6 => payload = text,
                    _ => {}
                }
            }
            _ => return None,
        }
    }
    Some((source, ns, payload))
}

// --- liaison ---

#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &rustls::pki_types::CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &rustls::pki_types::CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

struct Conn {
    tls: TlsStream<TcpStream>,
    next: u64,
}

impl Conn {
    async fn open(d: &Device) -> Result<Self> {
        let ip: IpAddr = d.ip.parse().map_err(|_| "adresse invalide".to_string())?;
        if !local(&ip) {
            return Err("un Chromecast doit être sur le réseau local".into());
        }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
            .with_no_client_auth();
        let tcp = tokio::time::timeout(TIMEOUT, TcpStream::connect((ip, d.port))).await.map_err(|_| format!("{} ne répond pas", d.nom))?.map_err(|e| format!("{} : {e}", d.nom))?;
        let name = rustls::pki_types::ServerName::IpAddress(ip.into());
        let tls = tokio::time::timeout(TIMEOUT, TlsConnector::from(Arc::new(config)).connect(name, tcp)).await.map_err(|_| format!("{} ne répond pas", d.nom))?.map_err(|e| format!("{} : {e}", d.nom))?;
        let mut c = Self { tls, next: 1 };
        c.send(RECEIVER, NS_CONNECTION, json!({"type": "CONNECT"})).await?;
        Ok(c)
    }

    async fn send(&mut self, dest: &str, ns: &str, payload: Value) -> Result<()> {
        let frame = encode(SENDER, dest, ns, &payload.to_string());
        self.tls.write_all(&frame).await.map_err(|e| e.to_string())
    }

    async fn recv(&mut self) -> Result<(String, String, Value)> {
        loop {
            let mut len = [0u8; 4];
            self.tls.read_exact(&mut len).await.map_err(|e| e.to_string())?;
            let n = u32::from_be_bytes(len) as usize;
            if n > 1 << 20 {
                return Err("message Cast trop long".into());
            }
            let mut buf = vec![0u8; n];
            self.tls.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
            let Some((source, ns, payload)) = decode(&buf) else { continue };
            let v: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            if ns == NS_HEARTBEAT && v["type"] == "PING" {
                self.send(&source, NS_HEARTBEAT, json!({"type": "PONG"})).await?;
                continue;
            }
            return Ok((source, ns, v));
        }
    }

    /// Envoie une demande et attend sa réponse (même `requestId`).
    async fn request(&mut self, dest: &str, ns: &str, mut payload: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        payload["requestId"] = json!(id);
        self.send(dest, ns, payload).await?;
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let (_, _, v) = tokio::time::timeout_at(deadline, self.recv()).await.map_err(|_| "pas de réponse de l'appareil".to_string())??;
            if v["requestId"].as_u64() == Some(id) {
                if matches!(v["type"].as_str(), Some("INVALID_REQUEST" | "LOAD_FAILED" | "LAUNCH_ERROR" | "INVALID_PLAYER_STATE")) {
                    return Err(format!("refusé par l'appareil ({})", v["type"].as_str().unwrap_or_default()));
                }
                return Ok(v);
            }
        }
    }

    async fn receiver(&mut self) -> Result<Value> {
        Ok(self.request(RECEIVER, NS_RECEIVER, json!({"type": "GET_STATUS"})).await?["status"].clone())
    }

    /// Application en cours qui sait lire des médias : (transportId, sessionId).
    fn media_app(status: &Value) -> Option<(String, String)> {
        status["applications"].as_array()?.iter().find(|a| a["namespaces"].as_array().is_some_and(|n| n.iter().any(|x| x["name"] == NS_MEDIA))).map(|a| (a["transportId"].as_str().unwrap_or_default().to_string(), a["sessionId"].as_str().unwrap_or_default().to_string()))
    }

    async fn media(&mut self, transport: &str) -> Result<Value> {
        self.send(transport, NS_CONNECTION, json!({"type": "CONNECT"})).await?;
        let v = self.request(transport, NS_MEDIA, json!({"type": "GET_STATUS"})).await?;
        Ok(v["status"].as_array().and_then(|s| s.first()).cloned().unwrap_or(Value::Null))
    }
}

/// Ce que l'appareil fait : application, titre, état de lecture, position, volume.
pub async fn status(d: &Device) -> Result<Value> {
    let mut c = Conn::open(d).await?;
    let r = c.receiver().await?;
    let app = r["applications"].as_array().and_then(|a| a.first());
    let mut out = json!({
        "appareil": d.nom,
        "application": app.and_then(|a| a["displayName"].as_str()),
        "description": app.and_then(|a| a["statusText"].as_str()),
        "volume": r["volume"]["level"].as_f64().map(|l| (l * 100.0).round()),
        "muet": r["volume"]["muted"].as_bool(),
        "au_repos": app.is_none_or(|a| a["isIdleScreen"].as_bool().unwrap_or(false)),
    });
    if let Some((transport, _)) = Conn::media_app(&r) {
        if let Ok(m) = c.media(&transport).await
            && !m.is_null()
        {
            let meta = &m["media"]["metadata"];
            out["lecture"] = json!({
                "etat": match m["playerState"].as_str() { Some("PLAYING") => "lecture", Some("PAUSED") => "pause", Some("BUFFERING") => "chargement", Some("IDLE") => "arrêt", other => other.unwrap_or_default() },
                "titre": meta["title"].as_str(),
                "artiste": meta["artist"].as_str().or(meta["subtitle"].as_str()).or(meta["seriesTitle"].as_str()),
                "album": meta["albumName"].as_str(),
                "position_s": m["currentTime"].as_f64().map(|t| t.round()),
                "duree_s": m["media"]["duration"].as_f64().map(|t| t.round()),
                "image": meta["images"].as_array().and_then(|i| i.first()).and_then(|i| i["url"].as_str()),
            });
        }
    }
    Ok(out)
}

/// Commandes reconnues par [`command`].
pub const COMMANDS: [&str; 11] = ["lecture", "pause", "stop", "avancer", "reculer", "suivant", "precedent", "volume", "muet", "son", "quitter"];

/// Pilote l'appareil. `value` : secondes pour avancer/reculer, 0–100 pour le volume.
pub async fn command(d: &Device, action: &str, value: Option<f64>) -> Result<Value> {
    let mut c = Conn::open(d).await?;
    let r = c.receiver().await?;
    match action {
        "volume" => {
            let level = (value.ok_or("quel volume (0 à 100) ?")? / 100.0).clamp(0.0, 1.0);
            c.request(RECEIVER, NS_RECEIVER, json!({"type": "SET_VOLUME", "volume": {"level": level}})).await?;
        }
        "muet" | "son" => {
            c.request(RECEIVER, NS_RECEIVER, json!({"type": "SET_VOLUME", "volume": {"muted": action == "muet"}})).await?;
        }
        "quitter" => {
            let session = r["applications"].as_array().and_then(|a| a.first()).and_then(|a| a["sessionId"].as_str()).ok_or("aucune application ouverte")?.to_string();
            c.request(RECEIVER, NS_RECEIVER, json!({"type": "STOP", "sessionId": session})).await?;
        }
        _ => {
            let (transport, _) = Conn::media_app(&r).ok_or("rien n'est en lecture sur cet appareil")?;
            let m = c.media(&transport).await?;
            let session = m["mediaSessionId"].as_u64().ok_or("rien n'est en lecture sur cet appareil")?;
            let payload = match action {
                "lecture" => json!({"type": "PLAY"}),
                "pause" => json!({"type": "PAUSE"}),
                "stop" => json!({"type": "STOP"}),
                "avancer" | "reculer" => {
                    let step = value.unwrap_or(30.0).abs() * if action == "avancer" { 1.0 } else { -1.0 };
                    json!({"type": "SEEK", "currentTime": (m["currentTime"].as_f64().unwrap_or(0.0) + step).max(0.0)})
                }
                "suivant" | "precedent" => json!({"type": "QUEUE_UPDATE", "jump": if action == "suivant" { 1 } else { -1 }}),
                other => return Err(format!("commande inconnue : {other}")),
            };
            let mut payload = payload;
            payload["mediaSessionId"] = json!(session);
            c.request(&transport, NS_MEDIA, payload).await?;
        }
    }
    drop(c);
    status(d).await
}

fn content_type(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_lowercase();
    match path.rsplit('.').next().unwrap_or_default() {
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "webm" => "video/webm",
        "m3u8" => "application/x-mpegURL",
        "mpd" => "application/dash+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "video/mp4",
    }
}

/// Diffuse un lien de média (vidéo, musique, image) sur l'appareil, avec le lecteur par défaut de Google.
pub async fn play_url(d: &Device, url: &str, title: Option<&str>) -> Result<Value> {
    let parsed = url::Url::parse(url).map_err(|_| "lien invalide".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("seuls les liens http et https se diffusent".into());
    }
    let mut c = Conn::open(d).await?;
    let launched = c.request(RECEIVER, NS_RECEIVER, json!({"type": "LAUNCH", "appId": DEFAULT_MEDIA_RECEIVER})).await?;
    let mut status = launched["status"].clone();
    // le lecteur met parfois un instant à apparaître
    for _ in 0..10 {
        if Conn::media_app(&status).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        status = c.receiver().await?;
    }
    let (transport, _) = Conn::media_app(&status).ok_or("le lecteur ne s'est pas ouvert")?;
    c.send(&transport, NS_CONNECTION, json!({"type": "CONNECT"})).await?;
    let mut media = json!({"contentId": url, "contentType": content_type(url), "streamType": "BUFFERED"});
    if let Some(t) = title {
        media["metadata"] = json!({"metadataType": 0, "title": t});
    }
    c.request(&transport, NS_MEDIA, json!({"type": "LOAD", "media": media, "autoplay": true})).await?;
    drop(c);
    status_of(d).await
}

async fn status_of(d: &Device) -> Result<Value> {
    tokio::time::sleep(Duration::from_millis(600)).await;
    status(d).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protobuf_roundtrip() {
        let framed = encode("sender-0", "receiver-0", NS_RECEIVER, r#"{"type":"GET_STATUS","requestId":1}"#);
        let n = u32::from_be_bytes([framed[0], framed[1], framed[2], framed[3]]) as usize;
        assert_eq!(n, framed.len() - 4);
        let (source, ns, payload) = decode(&framed[4..]).unwrap();
        assert_eq!((source.as_str(), ns.as_str()), ("sender-0", NS_RECEIVER));
        assert!(payload.contains("GET_STATUS"));
    }

    #[test]
    fn only_local_addresses() {
        assert!(local(&"192.168.1.20".parse().unwrap()));
        assert!(local(&"10.0.0.5".parse().unwrap()));
        assert!(!local(&"8.8.8.8".parse().unwrap()));
    }

    /// Sur le réseau de Monsieur : trouve les appareils et lit leur état (aucune commande).
    #[tokio::test]
    #[ignore]
    async fn live_discover_and_status() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let found = discover(Duration::from_secs(3)).await.unwrap();
        eprintln!("trouvés : {found:?}");
        for d in &found {
            eprintln!("{} : {:?}", d.nom, status(d).await);
        }
    }

    #[test]
    fn media_types() {
        assert_eq!(content_type("https://x.fr/a.mp3?t=1"), "audio/mpeg");
        assert_eq!(content_type("https://x.fr/film"), "video/mp4");
        assert_eq!(content_type("https://x.fr/live.m3u8"), "application/x-mpegURL");
    }
}
