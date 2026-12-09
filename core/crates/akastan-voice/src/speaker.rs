//! Empreinte du locuteur : reconnaître la **voix** de Monsieur (pas le mot), pour qu'Alfred ne réponde pas à un
//! collègue dans un bureau partagé.
//!
//! Modèle WeSpeaker ResNet34 (VoxCeleb, licence CC BY 4.0, ≈ 26 Mo), exécuté en Rust pur (`tract`) sur ce Mac.
//! Entrée : 80 bandes de filtres façon Kaldi sur 1,5 s ; sortie : 256 nombres. Calculé seulement quand on en a
//! besoin (mot « Alfred » entendu, interruption candidate) : ≈ 20 à 50 ms, rien en continu. Seule l'empreinte
//! moyenne est gardée, jamais le son.

use std::path::Path;
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use tract_onnx::prelude::*;

use crate::{Error, Result};

/// Taille de l'empreinte.
pub const DIM: usize = 256;
const MELS: usize = 80;
const FRAME: usize = 400; // 25 ms à 16 kHz
const SHIFT: usize = 160; // 10 ms
const N_FFT: usize = 512;
/// Trames par passage du modèle (1,5 s).
const FRAMES: usize = 150;
/// Échantillons couverts par un passage.
const WINDOW: usize = FRAME + (FRAMES - 1) * SHIFT;

type Plan = Arc<TypedRunnableModel>;

pub struct Speaker {
    model: Plan,
    /// Filtres mel de Kaldi : premier bin et poids.
    mel: Vec<(usize, Vec<f32>)>,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
}

fn mel(f: f32) -> f32 {
    1127.0 * (1.0 + f / 700.0).ln()
}

/// Bancs triangulaires de Kaldi (`MelBanks`) : 80 bandes de 20 Hz à 8 kHz, sur l'échelle mel.
fn mel_banks() -> Vec<(usize, Vec<f32>)> {
    let (lo, hi) = (mel(20.0), mel(8000.0));
    let delta = (hi - lo) / (MELS + 1) as f32;
    let bin_hz = 16_000.0 / N_FFT as f32;
    (0..MELS)
        .map(|m| {
            let (l, c, r) = (lo + m as f32 * delta, lo + (m + 1) as f32 * delta, lo + (m + 2) as f32 * delta);
            let mut first = None;
            let mut w = Vec::new();
            for b in 0..N_FFT / 2 {
                let x = mel(b as f32 * bin_hz);
                if x > l && x < r {
                    first.get_or_insert(b);
                    w.push(if x <= c { (x - l) / (c - l) } else { (r - x) / (r - c) });
                }
            }
            (first.unwrap_or(0), w)
        })
        .collect()
}

impl Speaker {
    pub fn load(path: &Path) -> Result<Self> {
        let err = |e: TractError| Error::Model(format!("empreinte vocale : {e}"));
        let model = tract_onnx::onnx()
            .with_ignore_output_shapes(true)
            .with_ignore_value_info(true)
            .model_for_path(path)
            .map_err(err)?
            .with_input_fact(0, f32::fact([1, FRAMES, MELS]).into())
            .map_err(err)?
            .into_optimized()
            .map_err(err)?
            .into_runnable()
            .map_err(err)?;
        // fenêtre « povey » de Kaldi
        let window = (0..FRAME).map(|i| (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (FRAME - 1) as f32).cos()).powf(0.85)).collect();
        Ok(Self { model, mel: mel_banks(), window, fft: FftPlanner::new().plan_fft_forward(N_FFT) })
    }

    /// Bandes de filtres de Kaldi (sans tremblement, `snip_edges`), moyenne retirée : `[trame][80]`.
    fn fbank(&self, pcm: &[f32]) -> Vec<[f32; MELS]> {
        if pcm.len() < FRAME {
            return Vec::new();
        }
        let n = 1 + (pcm.len() - FRAME) / SHIFT;
        let mut out = Vec::with_capacity(n);
        let mut buf = vec![Complex32::new(0.0, 0.0); N_FFT];
        let mut frame = [0f32; FRAME];
        for f in 0..n {
            // échelle des entiers 16 bits, comme à l'entraînement
            for (d, s) in frame.iter_mut().zip(&pcm[f * SHIFT..f * SHIFT + FRAME]) {
                *d = s * 32768.0;
            }
            let dc = frame.iter().sum::<f32>() / FRAME as f32;
            frame.iter_mut().for_each(|x| *x -= dc);
            for i in (1..FRAME).rev() {
                frame[i] -= 0.97 * frame[i - 1];
            }
            frame[0] -= 0.97 * frame[0];
            for (i, c) in buf.iter_mut().enumerate() {
                *c = Complex32::new(if i < FRAME { frame[i] * self.window[i] } else { 0.0 }, 0.0);
            }
            self.fft.process(&mut buf);
            let mut row = [0f32; MELS];
            for (r, (first, w)) in row.iter_mut().zip(&self.mel) {
                let e: f32 = w.iter().enumerate().map(|(k, w)| w * buf[first + k].norm_sqr()).sum();
                *r = e.max(f32::EPSILON).ln();
            }
            out.push(row);
        }
        let mut mean = [0f32; MELS];
        for row in &out {
            mean.iter_mut().zip(row).for_each(|(m, x)| *m += x / n as f32);
        }
        for row in &mut out {
            row.iter_mut().zip(&mean).for_each(|(x, m)| *x -= m);
        }
        out
    }

    fn run(&self, feats: &[[f32; MELS]]) -> Result<[f32; DIM]> {
        let err = |e: TractError| Error::Model(format!("empreinte vocale : {e}"));
        let flat: Vec<f32> = feats.iter().flatten().copied().collect();
        let input = tract_ndarray::Array3::from_shape_vec((1, FRAMES, MELS), flat).map_err(|e| Error::Model(e.to_string()))?;
        let res = self.model.run(tvec!(Tensor::from(input).into())).map_err(err)?;
        let v: Vec<f32> = res[0].to_plain_array_view::<f32>().map_err(err)?.iter().copied().collect();
        let mut e = [0f32; DIM];
        e.copy_from_slice(v.get(..DIM).ok_or_else(|| Error::Model("empreinte vocale : sortie trop courte".into()))?);
        Ok(normalize(e))
    }

    /// Empreinte d'une prise de parole (16 kHz, de -1 à 1). Moins de 1,5 s : le son est répété pour remplir la
    /// fenêtre ; plus long : moyenne des fenêtres de 1,5 s (qui se recouvrent de moitié).
    pub fn embed(&self, pcm: &[f32]) -> Result<[f32; DIM]> {
        Ok(self.phrase(pcm)?.whole)
    }

    /// Empreinte d'une phrase d'enrôlement : l'ensemble, et chaque fenêtre de 1,5 s (pour caler le seuil sur des
    /// prises de parole aussi courtes que « Alfred, quelle heure est-il ? »).
    pub fn phrase(&self, pcm: &[f32]) -> Result<Phrase> {
        if pcm.len() < FRAME * 4 {
            return Err(Error::Model("empreinte vocale : trop peu de son".into()));
        }
        let looped: Vec<f32>;
        let pcm = if pcm.len() < WINDOW {
            looped = pcm.iter().copied().cycle().take(WINDOW).collect();
            &looped[..]
        } else {
            pcm
        };
        let feats = self.fbank(pcm);
        let mut parts = Vec::new();
        let mut start = 0;
        loop {
            let end = (start + FRAMES).min(feats.len());
            parts.push(self.run(&feats[end - FRAMES..end])?);
            if end == feats.len() {
                break;
            }
            start += FRAMES / 2;
        }
        let mut sum = [0f32; DIM];
        for p in &parts {
            sum.iter_mut().zip(p).for_each(|(s, x)| *s += x);
        }
        Ok(Phrase { whole: normalize(sum), parts })
    }
}

/// Une phrase lue à l'enrôlement : son empreinte et celles de ses fenêtres de 1,5 s.
#[derive(Debug, Clone)]
pub struct Phrase {
    pub whole: [f32; DIM],
    pub parts: Vec<[f32; DIM]>,
}

fn normalize<const N: usize>(mut v: [f32; N]) -> [f32; N] {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
    v.iter_mut().for_each(|x| *x /= n);
    v
}

/// Similarité cosinus de deux empreintes normalisées (1 = même voix).
pub fn similarity(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Seuil quand le calibrage ne dit rien de mieux.
pub const DEFAULT_THRESHOLD: f32 = 0.55;
/// Marge sous le plus bas score d'un extrait de Monsieur contre ses autres phrases.
const MARGIN: f32 = 0.05;
/// Bornes du seuil calibré. Essai sur dix voix de synthèse : une voix contre elle-même entre 0,60 et 0,81 sur
/// « Alfred, quelle heure est-il ? », contre une autre au plus 0,69 (deux voix du même moteur de synthèse),
/// 0,25 à 0,61 sinon.
const MIN_THRESHOLD: f32 = 0.40;
const MAX_THRESHOLD: f32 = 0.65;

/// La voix de Monsieur : empreinte moyenne et seuil, appris ensemble à l'enrôlement.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VoiceId {
    pub mean: Vec<f32>,
    pub threshold: f32,
}

fn mean(of: impl Iterator<Item = [f32; DIM]>) -> [f32; DIM] {
    let mut m = [0f32; DIM];
    for e in of {
        m.iter_mut().zip(e).for_each(|(a, x)| *a += x);
    }
    normalize(m)
}

impl VoiceId {
    /// Apprend à partir d'au moins trois phrases. Seuil : le plus bas score d'un extrait de 1,5 s d'une phrase
    /// contre la moyenne des autres phrases, moins une marge, borné.
    pub fn enroll(phrases: &[Phrase]) -> Result<Self> {
        if phrases.len() < 3 {
            return Err(Error::Model("il faut au moins trois phrases bien enregistrées".into()));
        }
        let worst = (0..phrases.len())
            .flat_map(|i| {
                let others = mean(phrases.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, p)| p.whole));
                phrases[i].parts.iter().map(move |p| similarity(p, &others)).collect::<Vec<_>>()
            })
            .fold(f32::INFINITY, f32::min);
        let threshold = if worst.is_finite() { (worst - MARGIN).clamp(MIN_THRESHOLD, MAX_THRESHOLD) } else { DEFAULT_THRESHOLD };
        Ok(Self { mean: mean(phrases.iter().map(|p| p.whole)).to_vec(), threshold })
    }

    pub fn score(&self, e: &[f32; DIM]) -> f32 {
        similarity(&self.mean, e)
    }

    pub fn matches(&self, e: &[f32; DIM]) -> bool {
        self.score(e) >= self.threshold
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(seed: f32) -> [f32; DIM] {
        let mut a = [0f32; DIM];
        a.iter_mut().enumerate().for_each(|(i, x)| *x = (seed * (i as f32 + 1.0)).sin());
        normalize(a)
    }

    #[test]
    fn mel_banks_cover_the_band() {
        let b = mel_banks();
        assert_eq!(b.len(), MELS);
        assert!(b.iter().all(|(_, w)| !w.is_empty() && w.iter().all(|x| (0.0..=1.0).contains(x))));
        assert!(b[0].0 >= 1 && b[MELS - 1].0 + b[MELS - 1].1.len() <= N_FFT / 2);
    }

    #[test]
    fn enrollment_needs_three_phrases_and_bounds_the_threshold() {
        let ph = |x: f32| Phrase { whole: v(x), parts: vec![v(x)] };
        assert!(VoiceId::enroll(&[ph(0.1), ph(0.1)]).is_err());
        let id = VoiceId::enroll(&[ph(0.10), ph(0.1001), ph(0.1002)]).unwrap();
        assert!((MIN_THRESHOLD..=MAX_THRESHOLD).contains(&id.threshold));
        assert!(id.matches(&v(0.1001)));
        assert!(!id.matches(&v(0.9)));
    }

    /// WAV en flottants 32 bits (sortie de `say --data-format=LEF32@16000`).
    fn read_wav(path: &Path) -> Vec<f32> {
        let b = std::fs::read(path).unwrap();
        let at = b.windows(4).position(|w| w == b"data").unwrap() + 8;
        b[at..].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
    }

    /// Essai sur des voix de synthèse : `SPK_DIR` = dossier du modèle (`resnet34.onnx`) et des `wav/` nommés
    /// `<voix>_<n>.wav`. Chaque voix est enrôlée sur ses phrases 1 à 4, puis comparée à sa phrase 5 et à celles
    /// des autres voix.
    #[test]
    #[ignore]
    fn synthetic_voices() {
        let Ok(dir) = std::env::var("SPK_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let s = Speaker::load(&dir.join("resnet34.onnx")).unwrap();
        let mut voices: Vec<String> = std::fs::read_dir(dir.join("wav"))
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix("_1.wav").map(String::from))
            .collect();
        voices.sort();
        let emb = |v: &str, n: u32| s.embed(&read_wav(&dir.join("wav").join(format!("{v}_{n}.wav")))).unwrap();
        let t = std::time::Instant::now();
        let fifth: Vec<_> = voices.iter().map(|v| emb(v, 5)).collect();
        eprintln!("empreinte : {:?} par phrase", t.elapsed() / voices.len() as u32);
        let (mut ok, mut fa, mut total, mut neg) = (0, 0, 0, 0);
        for (i, v) in voices.iter().enumerate() {
            let id = VoiceId::enroll(&(1..=4).map(|n| s.phrase(&read_wav(&dir.join("wav").join(format!("{v}_{n}.wav")))).unwrap()).collect::<Vec<_>>()).unwrap();
            let own = id.score(&fifth[i]);
            let others: Vec<f32> = fifth.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, e)| id.score(e)).collect();
            let max_other = others.iter().copied().fold(f32::MIN, f32::max);
            eprintln!("{v} : seuil {:.2}, elle-même {own:.2}, autres au plus {max_other:.2}", id.threshold);
            total += 1;
            ok += (own >= id.threshold) as i32;
            neg += others.len();
            fa += others.iter().filter(|x| **x >= id.threshold).count();
        }
        eprintln!("reconnues {ok}/{total}, fausses acceptations {fa}/{neg}");
    }
}
