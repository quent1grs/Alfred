//! Fin de parole « sémantique » : Smart Turn v3 (Pipecat, BSD-2, 23 langues dont le français ; 94 % justes en français) dit si
//! Monsieur a fini sa phrase ou s'il hésite, d'après le son (intonation, rythme), sans transcription.
//!
//! Exécuté en Rust pur (`tract`), sur ce Mac, seulement aux pauses (≈ 17 ms) : jamais en continu.
//! Entrée : les 8 dernières secondes, en spectre mel façon Whisper (80 bandes × 800 trames).

use std::path::Path;
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use tract_onnx::prelude::*;

use crate::{Error, Result};

const RATE: usize = 16_000;
const SECONDS: usize = 8;
const N_FFT: usize = 400;
const HOP: usize = 160;
const MELS: usize = 80;
const FRAMES: usize = SECONDS * RATE / HOP; // 800
const BINS: usize = N_FFT / 2 + 1; // 201

type Plan = Arc<TypedRunnableModel>;

pub struct SmartTurn {
    model: Plan,
    /// Bancs de filtres mel (Slaney), `[mel][bin]`.
    mel: Vec<[f32; BINS]>,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
}

fn hz_to_mel(f: f64) -> f64 {
    // échelle de Slaney (celle de Whisper)
    if f < 1000.0 { 3.0 * f / 200.0 } else { 15.0 + (f / 1000.0).ln() * 27.0 / 6.4f64.ln() }
}

fn mel_to_hz(m: f64) -> f64 {
    if m < 15.0 { 200.0 * m / 3.0 } else { 1000.0 * ((m - 15.0) * 6.4f64.ln() / 27.0).exp() }
}

/// Bancs triangulaires normalisés « slaney », comme `transformers.audio_utils.mel_filter_bank`.
fn mel_filters() -> Vec<[f32; BINS]> {
    let (lo, hi) = (hz_to_mel(0.0), hz_to_mel(8000.0));
    let pts: Vec<f64> = (0..MELS + 2).map(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (MELS + 1) as f64)).collect();
    let fft_freqs: Vec<f64> = (0..BINS).map(|i| 8000.0 * i as f64 / (BINS - 1) as f64).collect();
    (0..MELS)
        .map(|m| {
            let (l, c, r) = (pts[m], pts[m + 1], pts[m + 2]);
            let norm = 2.0 / (r - l);
            let mut row = [0f32; BINS];
            for (b, &f) in fft_freqs.iter().enumerate() {
                let down = (f - l) / (c - l);
                let up = (r - f) / (r - c);
                row[b] = (down.min(up).max(0.0) * norm) as f32;
            }
            row
        })
        .collect()
}

impl SmartTurn {
    pub fn load(path: &Path) -> Result<Self> {
        let err = |e: TractError| Error::Model(format!("Smart Turn : {e}"));
        let model = tract_onnx::onnx()
            .with_ignore_output_shapes(true)
            .with_ignore_value_info(true)
            .model_for_path(path)
            .map_err(err)?
            .with_input_fact(0, f32::fact([1, MELS, FRAMES]).into())
            .map_err(err)?
            .into_optimized()
            .map_err(err)?
            .into_runnable()
            .map_err(err)?;
        // fenêtre de Hann « périodique »
        let window = (0..N_FFT).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N_FFT as f32).cos()).collect();
        let fft = FftPlanner::new().plan_fft_forward(N_FFT);
        Ok(Self { model, mel: mel_filters(), window, fft })
    }

    /// Spectre log-mel de Whisper (`WhisperFeatureExtractor`, normalisation comprise), `[mel][trame]` aplati.
    fn features(&self, audio: &[f32]) -> Vec<f32> {
        // 8 dernières secondes, complétées de silence au début
        let n = SECONDS * RATE;
        let mut x = vec![0f32; n];
        let tail = &audio[audio.len().saturating_sub(n)..];
        x[n - tail.len()..].copy_from_slice(tail);
        // moyenne nulle, variance unité (sur les 8 s, comme la référence)
        let mean = x.iter().sum::<f32>() / n as f32;
        let var = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n as f32;
        let sd = (var + 1e-7).sqrt();
        x.iter_mut().for_each(|v| *v = (*v - mean) / sd);
        // centrage : réflexion de N_FFT/2 de chaque côté
        let pad = N_FFT / 2;
        let mut p = Vec::with_capacity(n + 2 * pad);
        p.extend((1..=pad).rev().map(|i| x[i]));
        p.extend_from_slice(&x);
        p.extend((n - 1 - pad..n - 1).rev().map(|i| x[i]));

        let mut out = vec![0f32; MELS * FRAMES];
        let mut buf = vec![Complex32::new(0.0, 0.0); N_FFT];
        let mut power = [0f32; BINS];
        for t in 0..FRAMES {
            let start = t * HOP;
            for (i, c) in buf.iter_mut().enumerate() {
                *c = Complex32::new(p[start + i] * self.window[i], 0.0);
            }
            self.fft.process(&mut buf);
            for (b, pw) in power.iter_mut().enumerate() {
                *pw = buf[b].norm_sqr();
            }
            for (m, filt) in self.mel.iter().enumerate() {
                let e: f32 = filt.iter().zip(power.iter()).map(|(f, p)| f * p).sum();
                out[m * FRAMES + t] = e.max(1e-10).log10();
            }
        }
        let max = out.iter().cloned().fold(f32::MIN, f32::max);
        out.iter_mut().for_each(|v| *v = ((*v).max(max - 8.0) + 4.0) / 4.0);
        out
    }

    /// Probabilité que la phrase soit terminée (0–1), sur le son de la phrase en cours (16 kHz).
    pub fn complete(&self, audio: &[f32]) -> Result<f32> {
        let feats = self.features(audio);
        let input: Tensor = tract_ndarray::Array3::from_shape_vec((1, MELS, FRAMES), feats).map_err(|e| Error::Model(e.to_string()))?.into();
        let out = self.model.run(tvec!(input.into())).map_err(|e| Error::Model(format!("Smart Turn : {e}")))?;
        let v = out[0].to_plain_array_view::<f32>().map_err(|e| Error::Model(e.to_string()))?;
        Ok(v.iter().next().copied().unwrap_or(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mel_scale_roundtrip_and_filters() {
        for f in [0.0, 440.0, 1000.0, 4000.0, 8000.0] {
            assert!((mel_to_hz(hz_to_mel(f)) - f).abs() < 1e-6);
        }
        let m = mel_filters();
        assert_eq!(m.len(), MELS);
        assert!(m.iter().all(|row| row.iter().any(|&v| v > 0.0)), "chaque bande couvre au moins une fréquence");
    }

    /// `AKASTAN_SMART_TURN=chemin/modele.onnx cargo test -p akastan-voice smart_turn_runs -- --ignored`
    #[test]
    #[ignore]
    fn smart_turn_runs() {
        let path = std::env::var("AKASTAN_SMART_TURN").expect("AKASTAN_SMART_TURN");
        let st = SmartTurn::load(Path::new(&path)).unwrap();
        let silence = vec![0f32; RATE];
        let p = st.complete(&silence).unwrap();
        assert!((0.0..=1.0).contains(&p));
        let t = std::time::Instant::now();
        let _ = st.complete(&vec![0.01f32; RATE * 3]).unwrap();
        eprintln!("inférence : {:?}", t.elapsed());
    }
}

#[cfg(test)]
mod compare {
    use super::*;

    /// `AKASTAN_SMART_TURN=… AKASTAN_TURN_WAV=… cargo test -p akastan-voice compare_reference -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn compare_reference() {
        let st = SmartTurn::load(Path::new(&std::env::var("AKASTAN_SMART_TURN").unwrap())).unwrap();
        let raw = std::fs::read(std::env::var("AKASTAN_TURN_WAV").unwrap()).unwrap();
        let pos = raw.windows(4).position(|w| w == b"data").unwrap();
        let a: Vec<f32> = raw[pos + 8..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
        let f = st.features(&a);
        let at = |m: usize, t: usize| f[m * FRAMES + t];
        eprintln!("entier {:.3} feat[0,-3:] {:.4} {:.4} {:.4} feat[40,400] {:.4}", st.complete(&a).unwrap(), at(0, 797), at(0, 798), at(0, 799), at(40, 400));
    }
}
