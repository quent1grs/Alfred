//! Reconnaissance locale (whisper.cpp, Metal sur Mac, CUDA/Vulkan ailleurs) et détection de voix Silero.
//! Rien ne quitte la machine : c'est ici que la phrase secrète est entendue.

use std::path::Path;
use std::sync::{Arc, Mutex};

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperVadContext, WhisperVadContextParams};

use crate::audio::RATE;
use crate::{Error, Result};

/// Fenêtre analysée par Silero (32 ms à 16 kHz).
pub const VAD_FRAME: usize = 512;

pub struct Whisper {
    ctx: Arc<Mutex<WhisperContext>>,
    threads: i32,
}

/// Coupe le journal de whisper.cpp (bavard, et jamais de texte dans nos journaux).
pub fn quiet() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(whisper_rs::install_logging_hooks);
}

impl Whisper {
    pub fn load(model: &Path) -> Result<Self> {
        quiet();
        let mut p = WhisperContextParameters::default();
        p.use_gpu(true);
        let ctx = WhisperContext::new_with_params(model, p).map_err(|e| Error::Model(e.to_string()))?;
        let threads = std::thread::available_parallelism().map(|n| n.get().min(8) as i32).unwrap_or(4);
        Ok(Self { ctx: Arc::new(Mutex::new(ctx)), threads })
    }

    /// Transcrit un enregistrement 16 kHz mono (appel bloquant : à lancer sur un fil dédié).
    pub fn transcribe(&self, audio: &[f32], prompt: &str) -> Result<String> {
        if audio.len() < RATE as usize / 4 {
            return Ok(String::new());
        }
        let ctx = self.ctx.lock().map_err(|_| Error::Stt("verrou".into()))?;
        let mut state = ctx.create_state().map_err(|e| Error::Stt(e.to_string()))?;
        // glouton : aussi juste que la recherche en faisceau sur des phrases courtes, ~15 % plus rapide
        let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        p.set_language(Some("fr"));
        p.set_n_threads(self.threads);
        p.set_no_context(true);
        p.set_no_timestamps(true);
        p.set_single_segment(true);
        p.set_suppress_blank(true);
        p.set_temperature(0.0);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_timestamps(false);
        if !prompt.is_empty() {
            p.set_initial_prompt(prompt);
        }
        state.full(p, audio).map_err(|e| Error::Stt(e.to_string()))?;
        let mut text = String::new();
        for i in 0..state.full_n_segments() {
            if let Some(seg) = state.get_segment(i) {
                if seg.no_speech_probability() > 0.8 {
                    continue;
                }
                if let Ok(t) = seg.to_str_lossy() {
                    text.push_str(&t);
                }
            }
        }
        Ok(clean_hallucinations(text.trim()))
    }

    pub fn shared(self) -> Arc<Self> {
        Arc::new(self)
    }
}

/// Phrases que Whisper invente sur du silence ou du bruit (sous-titres de vidéos d'entraînement).
fn clean_hallucinations(t: &str) -> String {
    let n = crate::text::normalize(t);
    const BOGUS: [&str; 6] = ["sous titres realises par la communaute d amara org", "merci d avoir regarde", "sous titrage st 501", "abonnez vous", "merci", "musique"];
    if BOGUS.iter().any(|b| n == *b || n.starts_with("sous titres")) { String::new() } else { t.to_string() }
}

/// Détecteur de voix : probabilité de parole par fenêtre de 32 ms.
pub struct Vad {
    ctx: WhisperVadContext,
}

// SAFETY : le contexte VAD n'est utilisé que par un seul fil à la fois (propriété exclusive, `&mut self`).
unsafe impl Send for Vad {}

impl Vad {
    pub fn load(model: &Path) -> Result<Self> {
        quiet();
        let mut p = WhisperVadContextParams::new();
        p.set_n_threads(1);
        p.set_use_gpu(false);
        let ctx = WhisperVadContext::new(&model.to_string_lossy(), p).map_err(|e| Error::Model(e.to_string()))?;
        Ok(Self { ctx })
    }

    /// Probabilité maximale de parole sur les dernières fenêtres de `audio` (≈ 0,5 s de contexte conseillé).
    pub fn speech_prob(&mut self, audio: &[f32], last_frames: usize) -> f32 {
        if audio.len() < VAD_FRAME {
            return 0.0;
        }
        if self.ctx.detect_speech(audio).is_err() {
            return 0.0;
        }
        let p = self.ctx.probabilities();
        p.iter().rev().take(last_frames.max(1)).copied().fold(0.0, f32::max)
    }
}
