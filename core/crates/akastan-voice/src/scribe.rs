//! ElevenLabs Scribe en temps réel (option « ElevenLabs Scribe » des réglages, appels seulement).
//!
//! N'est ouvert qu'**après** la phrase secrète, que Whisper reconnaît toujours en local. Seuls les passages où
//! Monsieur parle sont envoyés (le détecteur de voix local décide), en flux pendant qu'il parle : la transcription
//! est prête presque aussitôt qu'il se tait. Sans conservation côté ElevenLabs (`enable_logging=false`).
//! Toute défaillance (réseau, quota, délai) rend la main à Whisper local pour la phrase concernée.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

use crate::{Error, Result};

const URL: &str = "wss://api.elevenlabs.io/v1/speech-to-text/realtime";
const RATE: usize = 16_000;
/// ElevenLabs ferme la session si l'on valide moins de 0,3 s de son.
const MIN_COMMIT: usize = RATE * 3 / 10;
/// Morceaux de 250 ms au plus.
const CHUNK: usize = RATE / 4;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Mots que Scribe doit privilégier.
pub const KEYTERMS: [&str; 10] = ["Alfred", "Akastan", "Lyon", "météo", "rappelez-moi", "je confirme", "annulez", "prélèvement", "rendez-vous", "courriel"];

pub struct Scribe {
    ws: Ws,
    /// Échantillons envoyés depuis la dernière validation.
    pending: usize,
}

/// Racines du système pour les WebSocket TLS (Scribe, voix en flux).
pub fn tls() -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    for c in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(c);
    }
    Arc::new(rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth())
}

fn ws_err<E: std::fmt::Display>(e: E) -> Error {
    Error::Audio(format!("Scribe : {e}"))
}

impl Scribe {
    /// Ouvre la session (≈ 300 ms). `keyterms` : mots que Scribe doit privilégier (noms propres…).
    pub async fn connect(api_key: &str, keyterms: &[&str]) -> Result<Self> {
        let mut url = format!("{URL}?model_id=scribe_v2_realtime&language_code=fr&audio_format=pcm_16000&commit_strategy=manual&enable_logging=false");
        for k in keyterms {
            url.push_str("&keyterms=");
            url.push_str(&urlencode(k));
        }
        let mut req = url.into_client_request().map_err(ws_err)?;
        req.headers_mut().insert("xi-api-key", api_key.parse().map_err(ws_err)?);
        let fut = tokio_tungstenite::connect_async_tls_with_config(req, None, true, Some(Connector::Rustls(tls())));
        let (ws, _) = tokio::time::timeout(Duration::from_secs(5), fut).await.map_err(|_| Error::Audio("Scribe : connexion trop lente".into()))?.map_err(ws_err)?;
        Ok(Self { ws, pending: 0 })
    }

    async fn send_chunk(&mut self, pcm: &[f32], commit: bool) -> Result<()> {
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let msg = json!({
            "message_type": "input_audio_chunk",
            "audio_base_64": base64::engine::general_purpose::STANDARD.encode(bytes),
            "commit": commit,
            "sample_rate": RATE,
        });
        self.ws.send(Message::text(msg.to_string())).await.map_err(ws_err)
    }

    /// Envoie du son de Monsieur (16 kHz mono), en morceaux.
    pub async fn feed(&mut self, pcm: &[f32]) -> Result<()> {
        for c in pcm.chunks(CHUNK) {
            self.send_chunk(c, false).await?;
            self.pending += c.len();
        }
        Ok(())
    }

    /// Fin de la phrase : valide et attend le texte (au plus `wait`). `Ok(None)` : trop court pour Scribe.
    pub async fn commit(&mut self, wait: Duration) -> Result<Option<String>> {
        if self.pending < MIN_COMMIT {
            self.pending = 0;
            return Ok(None);
        }
        self.pending = 0;
        self.send_chunk(&[], true).await?;
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let msg = tokio::time::timeout_at(deadline, self.ws.next()).await.map_err(|_| Error::Audio("Scribe : pas de réponse à temps".into()))?;
            let Some(msg) = msg else { return Err(Error::Audio("Scribe : session fermée".into())) };
            let Message::Text(t) = msg.map_err(ws_err)? else { continue };
            let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
            match v["message_type"].as_str().unwrap_or_default() {
                "committed_transcript" | "committed_transcript_with_timestamps" => return Ok(Some(crate::stt::clean_hallucinations(v["text"].as_str().unwrap_or_default().trim()))),
                // erreurs connues (liste d'ElevenLabs) : on ne journalise que le type, jamais le texte
                e @ ("error" | "auth_error" | "quota_exceeded" | "transcriber_error" | "input_error" | "invalid_request" | "commit_throttled" | "unaccepted_terms" | "rate_limited" | "queue_overflow" | "resource_exhausted" | "session_time_limit_exceeded" | "chunk_size_exceeded" | "insufficient_audio_activity") => {
                    return Err(Error::Audio(format!("Scribe : {e}")));
                }
                // session_started, partial_transcript, warning… : sans conséquence
                _ => {}
            }
        }
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn encodes_keyterms() {
        assert_eq!(super::urlencode("rendez-vous à Lyon"), "rendez-vous%20%C3%A0%20Lyon");
    }
}
