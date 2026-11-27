//! Voix d'Alfred : ElevenLabs en flux (PCM 24 kHz), phrase par phrase dès que le cerveau l'a écrite.
//! Seul le texte à dire part chez ElevenLabs ; il passe d'abord par [`crate::text::to_spoken`].

use std::time::Duration;

use akastan_core::secrets::Secret;
use futures_util::StreamExt;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::audio::AudioOut;
use crate::{Error, Result};

pub const RATE: u32 = 24_000;

#[derive(Clone)]
pub struct ElevenLabs {
    http: reqwest::Client,
    key: Secret,
    voice: String,
    model: String,
}

impl ElevenLabs {
    pub fn new(key: Secret, voice: &str, model: &str) -> Result<Self> {
        if voice.trim().is_empty() {
            return Err(Error::Tts("voix ElevenLabs non configurée (Réglages > Voix)".into()));
        }
        if !voice.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(Error::Tts("identifiant de voix invalide".into()));
        }
        let http = reqwest::Client::builder().connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(60)).build().map_err(|e| Error::Tts(e.to_string()))?;
        Ok(Self { http, key, voice: voice.trim().into(), model: model.into() })
    }

    /// Dit une phrase : l'audio part dans le haut-parleur au fil de sa réception. `cancel` coupe net.
    pub async fn speak(&self, sentence: &str, out: &dyn AudioOut, cancel: &CancellationToken) -> Result<()> {
        let text = crate::text::to_spoken(sentence);
        if text.trim().is_empty() {
            return Ok(());
        }
        let url = format!("https://api.elevenlabs.io/v1/text-to-speech/{}/stream?output_format=pcm_24000&optimize_streaming_latency=3", self.voice);
        let resp = self
            .http
            .post(url)
            .header("xi-api-key", self.key.expose())
            .json(&json!({"text": text, "model_id": self.model, "language_code": "fr", "voice_settings": {"stability": 0.5, "similarity_boost": 0.8}}))
            .send()
            .await
            .map_err(|e| Error::Tts(e.without_url().to_string()))?;
        if !resp.status().is_success() {
            return Err(Error::Tts(format!("ElevenLabs HTTP {}", resp.status())));
        }
        let mut stream = resp.bytes_stream();
        let mut carry: Option<u8> = None;
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                c = stream.next() => c,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| Error::Tts(e.to_string()))?;
            let mut bytes: Vec<u8> = carry.take().into_iter().chain(chunk.iter().copied()).collect();
            if bytes.len() % 2 == 1 {
                carry = bytes.pop();
            }
            let samples: Vec<f32> = bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
            out.push(&samples, RATE);
        }
        Ok(())
    }

    /// Voix en flux continu sur **une seule** connexion (WebSocket `stream-input`) pour toute une réponse : plus
    /// de connexion HTTP par phrase, la première syllabe arrive plus tôt. Chaque phrase envoyée est dite aussitôt
    /// (`flush`). En cas d'échec d'ouverture, l'appelant revient à [`ElevenLabs::speak`] phrase par phrase.
    pub async fn stream(&self, out: std::sync::Arc<dyn AudioOut>, cancel: CancellationToken) -> Result<TtsStream> {
        use base64::Engine as _;
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::Message;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let url = format!(
            "wss://api.elevenlabs.io/v1/text-to-speech/{}/stream-input?model_id={}&output_format=pcm_24000&language_code=fr&inactivity_timeout=30",
            self.voice, self.model
        );
        let mut req = url.into_client_request().map_err(|e| Error::Tts(e.to_string()))?;
        req.headers_mut().insert("xi-api-key", self.key.expose().parse().map_err(|_| Error::Tts("clé ElevenLabs invalide".into()))?);
        let connector = tokio_tungstenite::Connector::Rustls(crate::scribe::tls());
        let (mut ws, _) = tokio::time::timeout(Duration::from_secs(5), tokio_tungstenite::connect_async_tls_with_config(req, None, true, Some(connector)))
            .await
            .map_err(|_| Error::Tts("ElevenLabs : connexion trop lente".into()))?
            .map_err(|e| Error::Tts(e.to_string()))?;
        let init = json!({"text": " ", "voice_settings": {"stability": 0.5, "similarity_boost": 0.8}, "generation_config": {"chunk_length_schedule": [50, 90, 140, 200]}});
        ws.send(Message::text(init.to_string())).await.map_err(|e| Error::Tts(e.to_string()))?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let task = tokio::spawn(async move {
            let mut closing = false;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = ws.close(None).await;
                        return Ok(());
                    }
                    t = rx.recv(), if !closing => match t {
                        Some(sentence) => {
                            let text = crate::text::to_spoken(&sentence);
                            if !text.trim().is_empty() {
                                let m = json!({"text": format!("{} ", text.trim()), "flush": true});
                                ws.send(Message::text(m.to_string())).await.map_err(|e| Error::Tts(e.to_string()))?;
                            }
                        }
                        None => {
                            closing = true;
                            ws.send(Message::text(json!({"text": ""}).to_string())).await.map_err(|e| Error::Tts(e.to_string()))?;
                        }
                    },
                    m = ws.next() => {
                        let Some(m) = m else { return Ok(()) };
                        let m = m.map_err(|e| Error::Tts(e.to_string()))?;
                        let Message::Text(t) = m else {
                            if matches!(m, Message::Close(_)) { return Ok(()) }
                            continue;
                        };
                        let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                        if let Some(a) = v["audio"].as_str().filter(|a| !a.is_empty())
                            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(a) {
                                let samples: Vec<f32> = bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
                                out.push(&samples, RATE);
                            }
                        if v["isFinal"].as_bool() == Some(true) {
                            return Ok(());
                        }
                        if let Some(err) = v["error"].as_str() {
                            return Err(Error::Tts(format!("ElevenLabs : {err}")));
                        }
                    }
                }
            }
        });
        Ok(TtsStream { tx: Some(tx), task })
    }
}

/// Une réponse d'Alfred en cours de lecture (voir [`ElevenLabs::stream`]).
pub struct TtsStream {
    tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    task: tokio::task::JoinHandle<Result<()>>,
}

impl TtsStream {
    /// Une phrase de plus à dire.
    pub fn say(&self, sentence: String) -> bool {
        self.tx.as_ref().is_some_and(|t| t.send(sentence).is_ok())
    }

    /// Fin du texte : attend que tout l'audio soit arrivé.
    pub async fn finish(mut self) -> Result<()> {
        self.tx.take();
        self.task.await.map_err(|e| Error::Tts(e.to_string()))?
    }
}
