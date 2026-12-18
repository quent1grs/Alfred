//! Moteurs de transcription locaux, derrière une même interface.
//!
//! - **Parakeet TDT 0.6B v3** (NVIDIA, licence CC BY 4.0) : moteur du quotidien sur le Mac, via sherpa-onnx, sur le
//!   processeur. Français et anglais natifs (25 langues), pas d'invention sur le silence ; la phrase est décodée en
//!   quelques centaines de millisecondes, et dès la première pause (transcription anticipée, voir `home.rs`).
//! - **Whisper large-v3-turbo** (Metal) : moteur de repli, et pour la phrase secrète au téléphone.
//!
//! Rien ne quitte la machine.

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::stt::Whisper;
use crate::{Error, Result};

/// Moteur de transcription local : une phrase (16 kHz mono, de -1 à 1) donne son texte. Appel bloquant, à lancer
/// sur un fil dédié. Le flux se fait par décodages successifs de la phrase en cours (à chaque pause), puis de la
/// phrase close si de la voix a suivi.
pub trait StreamingAsrEngine: Send + Sync {
    /// Nom court, pour Alfred Medic et les journaux.
    fn name(&self) -> &'static str;
    /// Texte de `audio`. `prompt` : amorce (ignorée par les moteurs qui n'en ont pas).
    fn transcribe(&self, audio: &[f32], prompt: &str) -> Result<String>;
    /// Le moteur tourne-t-il sur la carte graphique (un seul passage à la fois) ?
    fn gpu(&self) -> bool;
    /// Texte d'un **morceau** de phrase (voir [`crate::transcript`]) : sans le filtre des mots seuls (« merci »,
    /// « fin »…), appliqué ensuite à la phrase entière.
    fn transcribe_part(&self, audio: &[f32]) -> Result<String> {
        self.transcribe(audio, "")
    }
}

impl StreamingAsrEngine for Whisper {
    fn name(&self) -> &'static str {
        "Whisper large-v3-turbo"
    }

    fn transcribe(&self, audio: &[f32], prompt: &str) -> Result<String> {
        Whisper::transcribe(self, audio, prompt)
    }

    fn gpu(&self) -> bool {
        true
    }
}

/// Parakeet TDT 0.6B v3 (int8) par sherpa-onnx.
pub struct Parakeet {
    rec: Mutex<sherpa_onnx::OfflineRecognizer>,
}

// SAFETY : le décodeur n'est utilisé que derrière le verrou (un passage à la fois).
unsafe impl Send for Parakeet {}
unsafe impl Sync for Parakeet {}

/// Fichiers du modèle dans son dossier.
pub const PARAKEET_FILES: [&str; 4] = ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"];

impl Parakeet {
    pub fn load(dir: &Path) -> Result<Self> {
        let p = |f: &str| Some(dir.join(f).to_string_lossy().to_string());
        let mut config = sherpa_onnx::OfflineRecognizerConfig::default();
        config.model_config.transducer = sherpa_onnx::OfflineTransducerModelConfig { encoder: p(PARAKEET_FILES[0]), decoder: p(PARAKEET_FILES[1]), joiner: p(PARAKEET_FILES[2]) };
        config.model_config.tokens = p(PARAKEET_FILES[3]);
        config.model_config.model_type = Some("nemo_transducer".into());
        config.model_config.num_threads = std::thread::available_parallelism().map(|n| n.get().min(4) as i32).unwrap_or(2);
        config.model_config.debug = false;
        let rec = sherpa_onnx::OfflineRecognizer::create(&config).ok_or_else(|| Error::Model("Parakeet : chargement impossible".into()))?;
        Ok(Self { rec: Mutex::new(rec) })
    }
}

impl StreamingAsrEngine for Parakeet {
    fn name(&self) -> &'static str {
        "Parakeet TDT v3"
    }

    fn transcribe(&self, audio: &[f32], _prompt: &str) -> Result<String> {
        if audio.len() < crate::audio::RATE as usize / 4 {
            return Ok(String::new());
        }
        let rec = self.rec.lock().map_err(|_| Error::Stt("verrou".into()))?;
        let stream = rec.create_stream();
        stream.accept_waveform(crate::audio::RATE as i32, audio);
        rec.decode(&stream);
        let text = stream.get_result().map(|r| r.text).unwrap_or_default();
        Ok(crate::stt::clean_hallucinations(text.trim()))
    }

    fn gpu(&self) -> bool {
        false
    }

    fn transcribe_part(&self, audio: &[f32]) -> Result<String> {
        if audio.len() < crate::audio::RATE as usize / 4 {
            return Ok(String::new());
        }
        let rec = self.rec.lock().map_err(|_| Error::Stt("verrou".into()))?;
        let stream = rec.create_stream();
        stream.accept_waveform(crate::audio::RATE as i32, audio);
        rec.decode(&stream);
        Ok(stream.get_result().map(|r| r.text.trim().to_string()).unwrap_or_default())
    }
}

/// Moteur partagé.
pub type Engine = Arc<dyn StreamingAsrEngine>;

#[cfg(test)]
mod tests {
    use super::*;

    fn read_wav(path: &Path) -> Vec<f32> {
        let b = std::fs::read(path).unwrap();
        let at = b.windows(4).position(|w| w == b"data").unwrap() + 8;
        b[at..].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
    }

    /// Parakeet sur des WAV 16 kHz flottants : `PARAKEET_DIR` (dossier du modèle), `ASR_WAVS` (fichiers séparés par
    /// `:`). Affiche le texte et le temps de décodage.
    #[test]
    #[ignore]
    fn parakeet_runs() {
        let (Ok(dir), Ok(wavs)) = (std::env::var("PARAKEET_DIR"), std::env::var("ASR_WAVS")) else { return };
        let p = Parakeet::load(Path::new(&dir)).unwrap();
        for w in wavs.split(':') {
            let pcm = read_wav(Path::new(w));
            let t = std::time::Instant::now();
            let text = p.transcribe(&pcm, "").unwrap();
            eprintln!("{:.1} s de son en {:?} : {text}", pcm.len() as f32 / 16_000.0, t.elapsed());
        }
        // silence : rien
        assert!(p.transcribe(&vec![0.0; 32_000], "").unwrap().trim().is_empty());
    }
}
