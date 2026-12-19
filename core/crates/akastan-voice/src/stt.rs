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
/// À la fin du processus, sortie immédiate avant que ggml/Metal ne se détruise : avec un modèle encore chargé,
/// sa destruction échoue (`GGML_ASSERT([rsets->data count] == 0)`) et le processus plante en quittant.
/// Enregistré après le premier chargement : les fonctions de fin s'exécutent dans l'ordre inverse, celle-ci
/// passe donc avant celle de ggml. Le système libère la mémoire et la carte graphique.
fn exit_before_ggml() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        extern "C" fn quick_exit() {
            unsafe { libc::_exit(0) }
        }
        unsafe {
            libc::atexit(quick_exit);
        }
    });
}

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
        exit_before_ggml();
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
        // pas de nouvel essai « au hasard » quand le modèle doute : c'était l'essentiel du délai (1,1 s → 0,3 à 0,6 s,
        // mesuré le 05/12), pour un texte aussi juste ; le filtre de confiance plus bas reste en garde
        p.set_temperature_inc(0.0);
        // fenêtre ajustée à la durée réelle (50 trames par seconde, plus une marge) au lieu des 30 s fixes : le
        // codeur ne travaille que sur ce qui a été dit. AKASTAN_STT_CTX=0 : fenêtre pleine (comparaison)
        if let Some(ctx) = audio_ctx(audio.len()) {
            p.set_audio_ctx(ctx);
        }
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
                if seg.no_speech_probability() > NO_SPEECH {
                    continue;
                }
                // confiance moyenne des mots (jetons spéciaux exclus) : un bruit, la télé, une voix lointaine
                // donnent une phrase « devinée » à faible confiance
                let probs: Vec<f32> = (0..seg.n_tokens())
                    .filter_map(|j| seg.get_token(j))
                    .filter(|t| t.to_str_lossy().is_ok_and(|s| !s.starts_with("[_") && !s.starts_with("<|")))
                    .map(|t| t.token_probability())
                    .collect();
                let confidence = if probs.is_empty() { 0.0 } else { probs.iter().sum::<f32>() / probs.len() as f32 };
                tracing::debug!(confiance = format!("{confidence:.2}"), "transcription");
                if confidence < MIN_CONFIDENCE {
                    tracing::info!(confiance = format!("{confidence:.2}"), "transcription peu sûre ignorée");
                    continue;
                }
                if let Ok(t) = seg.to_str_lossy() {
                    text.push_str(&t);
                }
            }
        }
        let t = clean_hallucinations(text.trim());
        // l'amorce recrachée telle quelle : le modèle n'a rien entendu
        if !prompt.is_empty() && crate::text::normalize(prompt).contains(&crate::text::normalize(&t)) && t.split_whitespace().count() >= 3 {
            return Ok(String::new());
        }
        Ok(t)
    }

    pub fn shared(self) -> Arc<Self> {
        Arc::new(self)
    }
}

/// Trames du codeur pour `samples` échantillons à 16 kHz : 50 par seconde plus une marge de 128, arrondies au
/// multiple de 128 (peu de tailles différentes pour Metal), plafonnées à 1500 (30 s). `AKASTAN_STT_CTX=0` : fenêtre
/// pleine, pour comparer.
fn audio_ctx(samples: usize) -> Option<i32> {
    if std::env::var("AKASTAN_STT_CTX").is_ok_and(|v| v == "0") {
        return None;
    }
    let n = (samples as f32 / RATE as f32 * 50.0).ceil() as i32 + 128;
    Some(((n + 127) / 128 * 128).min(1500))
}

/// Ce que Whisper invente sur du silence, de la musique ou du bruit (une télé, un film) : annotations entre
/// crochets ou parenthèses (« [Musique] », « (Générique) »), notes de musique, et formules de fin de vidéo tirées
/// des sous-titres qui ont servi à l'entraîner. Rendu vide si rien de parlé ne reste.
/// Au-delà, le passage est jugé sans parole.
const NO_SPEECH: f32 = 0.5;
/// Confiance moyenne des mots en dessous de laquelle la transcription est écartée (devinée dans le bruit).
const MIN_CONFIDENCE: f32 = 0.3;

/// Une même suite de trois mots répétée trois fois : Whisper boucle (hallucination classique).
fn loops(n: &str) -> bool {
    let w: Vec<&str> = n.split(' ').collect();
    if w.len() < 9 {
        return false;
    }
    let mut seen = std::collections::HashMap::new();
    w.windows(3).any(|g| {
        let c = seen.entry(g.join(" ")).or_insert(0);
        *c += 1;
        *c >= 3
    })
}

/// Phrases redites en fin de transcription (« … ce soir ? Merci. Merci. Merci. ») : Whisper boucle parfois sur le
/// silence qui suit la parole. Une phrase identique à la précédente, ou à la fin de la précédente, est retirée.
fn trim_repeats(t: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0;
    let b = t.as_bytes();
    for (i, c) in t.char_indices() {
        if matches!(c, '.' | '?' | '!' | '…') && (i + c.len_utf8() == t.len() || b.get(i + c.len_utf8()) == Some(&b' ')) {
            out.push(t[start..i + c.len_utf8()].trim());
            start = i + c.len_utf8();
        }
    }
    if !t[start..].trim().is_empty() {
        out.push(t[start..].trim());
    }
    let mut kept: Vec<&str> = Vec::new();
    for s in out {
        let n = crate::text::normalize(s);
        let repeat = kept.last().is_some_and(|p| {
            let pn = crate::text::normalize(p);
            !n.is_empty() && (pn == n || pn.ends_with(&format!(" {n}")))
        });
        if !repeat {
            kept.push(s);
        }
    }
    kept.join(" ")
}

pub fn clean_hallucinations(t: &str) -> String {
    let t = clean_hallucinations_lenient(t);
    if noise_word(&t) { String::new() } else { t }
}

/// Mots seuls que la transcription sort sur du bruit (« merci », « bonne journée »…) : jetés seulement si la voix
/// n'a pas été vérifiée ; dits par Monsieur, voix confirmée, ce sont de vraies réponses.
pub fn noise_word(t: &str) -> bool {
    const ALONE: [&str; 9] = ["merci", "merci beaucoup", "musique", "applaudissements", "rires", "silence", "bruit", "fin", "bonne journee"];
    ALONE.contains(&crate::text::normalize(t).as_str())
}

/// Comme [`clean_hallucinations`], sans écarter les mots seuls ([`noise_word`]).
pub fn clean_hallucinations_lenient(t: &str) -> String {
    // annotations : [Musique], (Applaudissements), *rires*, ♪ …
    static NOTES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\[[^\]]*\]|\([^)]*\)|\*[^*]*\*|[♪♫🎵🎶]").unwrap());
    let t = NOTES.replace_all(t, " ");
    let t = trim_repeats(&t.split_whitespace().collect::<Vec<_>>().join(" "));
    let n = crate::text::normalize(&t);
    if n.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
        return String::new();
    }
    // formules de vidéos (n'importe où dans la phrase)
    const ANYWHERE: [&str; 12] = [
        "sous titre", "amara", "merci d avoir regarde", "merci de votre attention", "abonnez vous", "n oubliez pas de vous abonner",
        "generique", "st 501", "radio canada", "a la prochaine pour une nouvelle video", "like et abonne", "cliquez sur la cloche",
    ];
    if ANYWHERE.iter().any(|b| n.contains(b)) || loops(&n) {
        return String::new();
    }
    t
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
        exit_before_ggml();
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

#[cfg(test)]
mod vad_compare {
    use super::*;

    fn read_wav(path: &std::path::Path) -> Vec<f32> {
        let b = std::fs::read(path).unwrap();
        let at = b.windows(4).position(|w| w == b"data").unwrap() + 8;
        b[at..].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
    }

    /// Part des fenêtres de 32 ms jugées « parole » (> 0,6) : `VAD_MODELS` (chemins séparés par `:`), `VAD_WAVS`
    /// (dossier de WAV 16 kHz flottants). Parole seule, bruit blanc, et parole mêlée à une autre voix à -12 dB.
    #[test]
    #[ignore]
    fn compare() {
        let (Ok(models), Ok(dir)) = (std::env::var("VAD_MODELS"), std::env::var("VAD_WAVS")) else { return };
        let mut wavs: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
        wavs.sort();
        let speech: Vec<f32> = wavs.iter().step_by(23).take(8).flat_map(|p| read_wav(p)).collect();
        let other: Vec<f32> = wavs.iter().skip(11).step_by(23).take(8).flat_map(|p| read_wav(p)).collect();
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..speech.len())
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed as f32 / u32::MAX as f32 - 0.5) * 0.05
            })
            .collect();
        let babble_only: Vec<f32> = other.iter().map(|x| x * 0.25).collect();
        for m in models.split(':') {
            let mut v = Vad::load(std::path::Path::new(m)).unwrap();
            let mut share = |a: &[f32]| {
                let mut n = 0;
                let mut yes = 0;
                for chunk in a.chunks(VAD_FRAME * 16) {
                    if chunk.len() < VAD_FRAME * 16 {
                        break;
                    }
                    v.speech_prob(chunk, 1);
                    let p = v.ctx.probabilities().to_vec();
                    n += p.len();
                    yes += p.iter().filter(|x| **x > 0.6).count();
                }
                100.0 * yes as f32 / n.max(1) as f32
            };
            let t = std::time::Instant::now();
            let s = share(&speech);
            let dt = t.elapsed();
            eprintln!("{m}\n  parole {s:.1} % ({dt:?}), bruit blanc {:.1} %, voix lointaine seule (-12 dB) {:.1} %", share(&noise), share(&babble_only));
        }
    }
}

#[cfg(test)]
mod hallucination_tests {
    use super::{clean_hallucinations, trim_repeats};

    #[test]
    fn repeated_tail_is_trimmed() {
        assert_eq!(trim_repeats("Rappelle-moi le pain ce soir ? Merci. Merci. Merci."), "Rappelle-moi le pain ce soir ? Merci.");
        assert_eq!(trim_repeats("Vérifie qu'il est parti, merci. Merci."), "Vérifie qu'il est parti, merci.");
        assert_eq!(trim_repeats("Oui. Non. Oui."), "Oui. Non. Oui.");
        assert_eq!(trim_repeats("Il fait 3,5 degrés."), "Il fait 3,5 degrés.");
    }

    #[test]
    fn noise_phrases_are_dropped_and_speech_kept() {
        for bogus in ["[Musique]", "(Générique de fin)", "♪ ♪ ♪", "Sous-titres réalisés par la communauté d'Amara.org", "Merci d'avoir regardé cette vidéo !", "Générique", "Merci.", "..."] {
            assert_eq!(clean_hallucinations(bogus), "", "{bogus}");
        }
        assert_eq!(clean_hallucinations("Quelle heure est-il ?"), "Quelle heure est-il ?");
        assert_eq!(clean_hallucinations("[Musique] allume la lumière"), "allume la lumière");
        assert_eq!(clean_hallucinations("merci Alfred, c'est parfait"), "merci Alfred, c'est parfait");
        assert_eq!(clean_hallucinations("je vais je vais je vais je vais je vais je vais je vais"), "", "boucle de Whisper");
    }
}
