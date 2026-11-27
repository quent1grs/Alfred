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
}
