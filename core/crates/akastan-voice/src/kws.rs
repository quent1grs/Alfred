//! Détecteur dédié du mot « Alfred », appris sur la voix de Monsieur.
//!
//! Plutôt que de réveiller un modèle Whisper à chaque courte prise de parole (la télé, une conversation…), on
//! compare ce qui vient d'être dit à quelques « Alfred » enregistrés par Monsieur. Les sons sont résumés par les
//! deux petits modèles publics d'openWakeWord (Apache-2.0, ≈ 2,3 Mo) : un spectre mel, puis une empreinte de 96
//! nombres toutes les 80 ms (modèle de Google entraîné sur la parole). La comparaison est un alignement souple
//! (DTW) de ces empreintes : rapide (quelques millisecondes), sans entraînement, en Rust pur (`tract`).
//!
//! Les exemples restent sur ce Mac (dossier de données d'Akastan) ; ils ne contiennent que des empreintes, pas le son.

use std::path::Path;
use std::sync::Arc;

use tract_onnx::prelude::*;

use crate::{Error, Result};

/// Échantillons par trame mel (10 ms à 16 kHz).
const HOP: usize = 160;
/// Trames mel par empreinte (≈ 0,76 s de contexte) et pas entre deux empreintes (80 ms).
const WINDOW: usize = 76;
const STEP: usize = 8;
const MELS: usize = 32;
pub const DIM: usize = 96;
/// Échantillons de son passés au modèle mel à la fois (≈ 2 s ; la fin est complétée par du silence).
const MEL_CHUNK: usize = 32_000;

type Plan = Arc<TypedRunnableModel>;

pub struct Features {
    mel: Plan,
    /// Spectre mel en flux : 80 ms de son neuf et 30 ms de contexte à la fois.
    mel_hop: Plan,
    emb: Plan,
}

/// Son neuf par pas d'écoute en flux (80 ms) et contexte gardé du pas précédent (comme openWakeWord).
const HOP_SAMPLES: usize = STEP * HOP;
const HOP_CONTEXT: usize = 3 * HOP;

fn load(path: &Path, fact: InferenceFact) -> Result<Plan> {
    let err = |e: TractError| Error::Model(format!("détecteur « Alfred » : {e}"));
    tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .with_ignore_value_info(true)
        .model_for_path(path)
        .map_err(err)?
        .with_input_fact(0, fact)
        .map_err(err)?
        .into_optimized()
        .map_err(err)?
        .into_runnable()
        .map_err(err)
}

impl Features {
    pub fn load(mel: &Path, emb: &Path) -> Result<Self> {
        Ok(Self {
            mel: load(mel, f32::fact([1, MEL_CHUNK]).into())?,
            mel_hop: load(mel, f32::fact([1, HOP_SAMPLES + HOP_CONTEXT]).into())?,
            emb: load(emb, f32::fact([1, WINDOW, MELS, 1]).into())?,
        })
    }

    /// Spectre mel du son (16 kHz, de -1 à 1) : `[trame][32]`, à l'échelle d'openWakeWord.
    fn mel(&self, pcm: &[f32]) -> Result<Vec<[f32; MELS]>> {
        let err = |e: TractError| Error::Model(format!("détecteur « Alfred » : {e}"));
        let mut out = Vec::new();
        // morceaux qui se recouvrent un peu, pour que les trames de bord soient complètes
        let overlap = 3 * HOP;
        let mut start = 0;
        while start < pcm.len().max(1) {
            let end = (start + MEL_CHUNK).min(pcm.len());
            let mut buf = vec![0f32; MEL_CHUNK];
            for (i, s) in pcm[start..end].iter().enumerate() {
                // le modèle attend l'échelle des entiers 16 bits
                buf[i] = s * 32767.0;
            }
            let input = tract_ndarray::Array2::from_shape_vec((1, MEL_CHUNK), buf).map_err(|e| Error::Model(e.to_string()))?;
            let res = self.mel.run(tvec!(Tensor::from(input).into())).map_err(err)?;
            let view = res[0].to_plain_array_view::<f32>().map_err(err)?;
            let flat: Vec<f32> = view.iter().copied().collect();
            let frames = flat.len() / MELS;
            // trames utiles de ce morceau (hors complément de silence)
            let useful = (((end - start) / HOP).saturating_sub(if end < pcm.len() { 3 } else { 0 })).min(frames);
            let skip = if start == 0 { 0 } else { overlap / HOP };
            for f in skip..useful {
                let mut row = [0f32; MELS];
                for (m, v) in row.iter_mut().enumerate() {
                    *v = flat[f * MELS + m] / 10.0 + 2.0;
                }
                out.push(row);
            }
            if end >= pcm.len() {
                break;
            }
            start = end - overlap;
        }
        Ok(out)
    }

    /// Empreintes du son : une toutes les 80 ms.
    pub fn embeddings(&self, pcm: &[f32]) -> Result<Vec<[f32; DIM]>> {
        self.embeddings_padded(pcm, 2000)
    }

    /// Empreintes d'un mot isolé (un exemple de Monsieur) : silences du début et de la fin retirés, pour qu'il se
    /// retrouve aussi quand une phrase le suit sans pause.
    pub fn word(&self, pcm: &[f32]) -> Result<Vec<[f32; DIM]>> {
        let peak = pcm.iter().fold(0f32, |m, x| m.max(x.abs()));
        let loud = |x: &f32| x.abs() > peak * 0.05;
        let (Some(a), Some(b)) = (pcm.iter().position(loud), pcm.iter().rposition(loud)) else { return Ok(Vec::new()) };
        self.embeddings_padded(&pcm[a.saturating_sub(800)..(b + 800).min(pcm.len())], 0)
    }

    /// Les `STEP` dernières trames mel d'un pas en flux (`HOP_CONTEXT` + `HOP_SAMPLES` échantillons).
    fn mel_step(&self, pcm: &[f32]) -> Result<Vec<[f32; MELS]>> {
        let err = |e: TractError| Error::Model(format!("détecteur « Alfred » : {e}"));
        let buf: Vec<f32> = pcm.iter().map(|s| s * 32767.0).collect();
        let input = tract_ndarray::Array2::from_shape_vec((1, buf.len()), buf).map_err(|e| Error::Model(e.to_string()))?;
        let res = self.mel_hop.run(tvec!(Tensor::from(input).into())).map_err(err)?;
        let flat: Vec<f32> = res[0].to_plain_array_view::<f32>().map_err(err)?.iter().copied().collect();
        let frames = flat.len() / MELS;
        Ok((frames.saturating_sub(STEP)..frames)
            .map(|f| {
                let mut row = [0f32; MELS];
                row.iter_mut().enumerate().for_each(|(m, v)| *v = flat[f * MELS + m] / 10.0 + 2.0);
                row
            })
            .collect())
    }

    /// Empreinte de `WINDOW` trames mel.
    fn embed(&self, mel: &[[f32; MELS]]) -> Result<[f32; DIM]> {
        let err = |e: TractError| Error::Model(format!("détecteur « Alfred » : {e}"));
        let buf: Vec<f32> = mel.iter().flatten().copied().collect();
        let input = tract_ndarray::Array4::from_shape_vec((1, WINDOW, MELS, 1), buf).map_err(|e| Error::Model(e.to_string()))?;
        let res = self.emb.run(tvec!(Tensor::from(input).into())).map_err(err)?;
        let v: Vec<f32> = res[0].to_plain_array_view::<f32>().map_err(err)?.iter().copied().collect();
        let mut e = [0f32; DIM];
        e.copy_from_slice(&v[..DIM]);
        Ok(normalize(e))
    }

    fn embeddings_padded(&self, pcm: &[f32], tail: usize) -> Result<Vec<[f32; DIM]>> {
        // un peu de silence avant : le début du mot tombe dans une fenêtre complète
        let mut padded = vec![0f32; 4000];
        padded.extend_from_slice(pcm);
        padded.extend(std::iter::repeat_n(0f32, tail));
        let mel = self.mel(&padded)?;
        let mut out = Vec::new();
        let mut f = WINDOW;
        while f <= mel.len() {
            out.push(self.embed(&mel[f - WINDOW..f])?);
            f += STEP;
        }
        Ok(out)
    }
}

fn normalize(mut v: [f32; DIM]) -> [f32; DIM] {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
    v.iter_mut().for_each(|x| *x /= n);
    v
}

fn cos_dist(a: &[f32; DIM], b: &[f32; DIM]) -> f32 {
    1.0 - a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>()
}

/// Distance d'alignement entre un exemple et le meilleur passage de `seq` (DTW « sous-séquence » : l'exemple peut
/// commencer et finir n'importe où dans `seq`), moyennée par la longueur de l'exemple.
pub fn subseq_dtw(template: &[[f32; DIM]], seq: &[[f32; DIM]]) -> f32 {
    let (n, m) = (template.len(), seq.len());
    if n == 0 || m == 0 {
        return f32::INFINITY;
    }
    let mut prev = vec![0f32; m + 1]; // ligne 0 : départ libre partout
    let mut cur = vec![f32::INFINITY; m + 1];
    for i in 1..=n {
        cur[0] = f32::INFINITY;
        for j in 1..=m {
            let d = cos_dist(&template[i - 1], &seq[j - 1]);
            cur[j] = d + prev[j - 1].min(prev[j]).min(cur[j - 1]);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[1..].iter().copied().fold(f32::INFINITY, f32::min) / n as f32
}

/// Les « Alfred » de Monsieur et le seuil de déclenchement, appris ensemble.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Voiceprint {
    pub templates: Vec<Vec<Vec<f32>>>,
    pub threshold: f32,
}

/// Le plus grand écart entre un exemple et les autres (chacun comparé aux autres, une fois retiré).
fn spread(templates: &[Vec<[f32; DIM]>]) -> f32 {
    let mut worst = 0f32;
    for (i, t) in templates.iter().enumerate() {
        let best = templates.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, o)| subseq_dtw(o, t)).fold(f32::INFINITY, f32::min);
        if best.is_finite() {
            worst = worst.max(best);
        }
    }
    worst
}

/// Marge au-dessus de l'écart entre les exemples de Monsieur.
const MARGIN: f32 = 1.5;
/// Bornes du seuil. Essai sur neuf voix (synthèse macOS) : « Alfred » seul ou en début de phrase entre 0 et 0,075,
/// mots proches (« Albert », « affreux », « Wilfried », « Alfa »…) jamais sous 0,116.
const MIN_THRESHOLD: f32 = 0.08;
const MAX_THRESHOLD: f32 = 0.15;

impl Voiceprint {
    /// Apprend à partir des empreintes de chaque « Alfred » (au moins 3, voir [`Features::word`]). Le seuil est
    /// l'écart le plus grand entre un exemple et les autres, avec une marge, borné.
    pub fn learn(samples: Vec<Vec<[f32; DIM]>>) -> Result<Self> {
        let samples: Vec<_> = samples.into_iter().filter(|s| !s.is_empty()).collect();
        if samples.len() < 3 {
            return Err(Error::Model("il faut au moins trois « Alfred » bien enregistrés".into()));
        }
        let threshold = (spread(&samples) * MARGIN).clamp(MIN_THRESHOLD, MAX_THRESHOLD);
        Ok(Self { templates: samples.into_iter().map(|s| s.into_iter().map(|e| e.to_vec()).collect()).collect(), threshold })
    }

    /// Les exemples en tableaux de taille fixe (convertis une fois par le [`Detector`], pas à chaque écoute).
    fn templates(&self) -> Vec<Vec<[f32; DIM]>> {
        self.templates
            .iter()
            .map(|t| {
                t.iter()
                    .filter(|e| e.len() == DIM)
                    .map(|e| {
                        let mut a = [0f32; DIM];
                        a.copy_from_slice(e);
                        a
                    })
                    .collect()
            })
            .collect()
    }

    /// Meilleure distance entre les exemples et ce qui a été dit.
    pub fn score(&self, seq: &[[f32; DIM]]) -> f32 {
        best(&self.templates(), seq)
    }

    pub fn matches(&self, seq: &[[f32; DIM]]) -> bool {
        self.score(seq) <= self.threshold
    }

    pub fn path() -> Result<std::path::PathBuf> {
        Ok(crate::models::dir()?.join("alfred-voix.json"))
    }

    pub fn load_saved() -> Option<Self> {
        let p = Self::path().ok()?;
        serde_json::from_slice(&std::fs::read(p).ok()?).ok()
    }

    pub fn save(&self) -> Result<()> {
        let p = Self::path()?;
        std::fs::write(&p, serde_json::to_vec(self).map_err(|e| Error::Model(e.to_string()))?).map_err(|e| Error::Model(e.to_string()))
    }
}

/// Meilleure distance entre des exemples et ce qui a été dit.
fn best(templates: &[Vec<[f32; DIM]>], seq: &[[f32; DIM]]) -> f32 {
    templates.iter().map(|t| subseq_dtw(t, seq)).fold(f32::INFINITY, f32::min)
}

/// Le détecteur prêt à servir : modèles et empreintes de Monsieur (exemples convertis une fois pour toutes).
pub struct Detector {
    pub features: Features,
    pub voice: Voiceprint,
    templates: Vec<Vec<[f32; DIM]>>,
}

impl Detector {
    pub fn new(features: Features, voice: Voiceprint) -> Self {
        let templates = voice.templates();
        Self { features, voice, templates }
    }

    /// Distance entre le début de `pcm` (au plus 2,5 s) et les « Alfred » de Monsieur (plus petit = plus proche).
    pub fn score(&self, pcm: &[f32]) -> f32 {
        let head = &pcm[..pcm.len().min(40_000)];
        match self.features.embeddings(head) {
            Ok(seq) => best(&self.templates, &seq),
            Err(e) => {
                tracing::warn!(erreur = %e, "détecteur « Alfred »");
                f32::INFINITY
            }
        }
    }

    /// Le début de `pcm` contient-il « Alfred » ?
    pub fn heard(&self, pcm: &[f32]) -> bool {
        self.score(pcm) <= self.voice.threshold
    }

    /// Seuil du moment : celui de Monsieur, assoupli (jusqu'à [`RELAXED_CEILING`]) quand du son du Mac reste sous
    /// l'annulation d'écho. L'empreinte vocale et la confirmation par transcription gardent la porte.
    pub fn threshold(&self, residual_noise: bool) -> f32 {
        relaxed(self.voice.threshold, residual_noise)
    }
}

/// Plafond du seuil assoupli.
pub const RELAXED_CEILING: f32 = 0.18;

fn relaxed(base: f32, residual_noise: bool) -> f32 {
    if residual_noise { (base * 1.25).min(RELAXED_CEILING).max(base) } else { base }
}

/// Fenêtre glissante d'écoute en flux : 1,6 s d'empreintes.
const SPOT_WINDOW: usize = 20;
pub const SPOT_SECONDS: f32 = (SPOT_WINDOW * STEP * HOP) as f32 / 16_000.0;
/// Niveau sous lequel un pas compte comme silence (≈ -48 dBFS) : pas d'empreinte, la fenêtre se vide.
const SPOT_SILENCE: f32 = 0.004;
/// Après un « Alfred » entendu, pas de nouvelle alerte pendant 1,6 s (le même mot glisse dans la fenêtre).
const SPOT_COOLDOWN: usize = SPOT_WINDOW;

/// Le mot « Alfred » cherché en continu, sans attendre la fin d'une phrase : toutes les 80 ms, le spectre du pas
/// neuf (≈ 1 ms), une empreinte (≈ 1 ms) et l'alignement sur les 1,6 dernières secondes.
pub struct Spotter {
    det: Arc<Detector>,
    pending: Vec<f32>,
    context: Vec<f32>,
    mel: std::collections::VecDeque<[f32; MELS]>,
    window: std::collections::VecDeque<[f32; DIM]>,
    cooldown: usize,
}

impl Spotter {
    pub fn new(det: Arc<Detector>) -> Self {
        Self { det, pending: Vec::new(), context: vec![0.0; HOP_CONTEXT], mel: std::collections::VecDeque::new(), window: std::collections::VecDeque::new(), cooldown: 0 }
    }

    /// Repart de zéro (micro rouvert, conversation commencée).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.context = vec![0.0; HOP_CONTEXT];
        self.mel.clear();
        self.window.clear();
        self.cooldown = 0;
    }

    /// Un bloc de son (16 kHz). Renvoie la meilleure distance si un « Alfred » passe le seuil du moment.
    pub fn feed(&mut self, block: &[f32], residual_noise: bool) -> Option<f32> {
        self.pending.extend_from_slice(block);
        let mut hit = None;
        while self.pending.len() >= HOP_SAMPLES {
            let hop: Vec<f32> = self.pending.drain(..HOP_SAMPLES).collect();
            let mut input = std::mem::take(&mut self.context);
            input.extend_from_slice(&hop);
            self.context = input[input.len() - HOP_CONTEXT..].to_vec();
            match self.det.features.mel_step(&input) {
                Ok(rows) => self.mel.extend(rows),
                Err(e) => {
                    tracing::warn!(erreur = %e, "détecteur « Alfred » en flux");
                    return None;
                }
            }
            while self.mel.len() > WINDOW {
                self.mel.pop_front();
            }
            self.cooldown = self.cooldown.saturating_sub(1);
            let loud = (hop.iter().map(|x| x * x).sum::<f32>() / hop.len() as f32).sqrt() > SPOT_SILENCE;
            if !loud {
                self.window.clear();
                continue;
            }
            if self.mel.len() < WINDOW {
                continue;
            }
            let mel: Vec<[f32; MELS]> = self.mel.iter().copied().collect();
            let Ok(e) = self.det.features.embed(&mel) else { continue };
            self.window.push_back(e);
            while self.window.len() > SPOT_WINDOW {
                self.window.pop_front();
            }
            if self.cooldown > 0 {
                continue;
            }
            let seq: Vec<[f32; DIM]> = self.window.iter().copied().collect();
            let score = best(&self.det.templates, &seq);
            if score <= self.det.threshold(residual_noise) {
                self.cooldown = SPOT_COOLDOWN;
                hit = Some(score);
            }
        }
        hit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: f32) -> [f32; DIM] {
        let mut a = [0f32; DIM];
        a[0] = x.cos();
        a[1] = x.sin();
        a
    }

    #[test]
    fn relaxed_threshold_is_capped() {
        assert_eq!(relaxed(0.12, false), 0.12);
        assert!((relaxed(0.12, true) - 0.15).abs() < 1e-6);
        assert_eq!(relaxed(0.15, true), RELAXED_CEILING);
        // un seuil déjà au-dessus du plafond n'est jamais durci
        assert_eq!(relaxed(0.2, true), 0.2);
    }

    #[test]
    fn dtw_finds_the_word_anywhere() {
        let word: Vec<_> = [0.0, 0.4, 0.8, 1.2].iter().map(|x| v(*x)).collect();
        let mut seq: Vec<_> = [2.5, 2.6].iter().map(|x| v(*x)).collect();
        seq.extend(word.iter().copied());
        seq.extend([2.9, 3.0].iter().map(|x| v(*x)));
        assert!(subseq_dtw(&word, &seq) < 1e-4, "le mot au milieu de la phrase");
        let other: Vec<_> = [2.0, 2.2, 2.4, 2.6, 2.8].iter().map(|x| v(*x)).collect();
        assert!(subseq_dtw(&word, &other) > 0.3);
    }

    /// WAV en flottants 32 bits (sortie de `say --data-format=LEF32@16000`).
    fn read_wav(path: &std::path::Path) -> Vec<f32> {
        let b = std::fs::read(path).unwrap();
        let at = b.windows(4).position(|w| w == b"data").unwrap() + 8;
        b[at..].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
    }

    /// Essai sur de vraies voix (synthèse macOS) : `KWS_DIR` = dossier des deux modèles et des `wav/`.
    /// Pour chaque voix : apprentissage sur 4 « Alfred » à des débits différents, puis le mot seul, le mot en début
    /// de phrase, et des mots proches qui ne doivent pas déclencher.
    /// « Alfred » trouvé en flux au milieu d'une phrase, sur de la « musique » (bruit) ; « Albert » jamais.
    /// Voix de synthèse du Mac (`say`), modèles d'openWakeWord dans `KWS_MODELS` (dossier des modèles d'Alfred).
    #[test]
    #[ignore]
    fn spotter_hears_alfred_in_a_stream() {
        let Ok(dir) = std::env::var("KWS_MODELS") else { return };
        let dir = std::path::PathBuf::from(dir);
        let tmp = std::env::temp_dir().join(format!("alfred-kws-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let say = |text: &str, rate: u32| {
            let out = tmp.join(format!("{}-{rate}.wav", text.len()));
            let ok = std::process::Command::new("say").args(["-v", "Thomas", "-r", &rate.to_string(), "--data-format=LEF32@16000", "-o"]).arg(&out).arg(text).status().unwrap();
            assert!(ok.success());
            read_wav(&out)
        };
        let f = Features::load(&dir.join("oww-melspectrogram-0.5.1.onnx"), &dir.join("oww-embedding-0.5.1.onnx")).unwrap();
        let samples = [150, 175, 200, 225].iter().map(|r| f.word(&say("Alfred", *r)).unwrap()).collect();
        let det = Arc::new(Detector::new(f, Voiceprint::learn(samples).unwrap()));
        let noise = |n: usize| -> Vec<f32> { (0..n).map(|i| ((i as f32 * 0.37).sin() * (i as f32 * 0.011).cos()) * 0.01).collect() };
        let stream = |speech: &[Vec<f32>]| {
            let mut s = noise(16_000);
            for p in speech {
                s.extend_from_slice(p);
                s.extend(noise(8_000));
            }
            s
        };
        let run = |pcm: &[f32]| {
            let mut sp = Spotter::new(det.clone());
            let t = std::time::Instant::now();
            let mut hits = Vec::new();
            for (k, b) in pcm.chunks(512).enumerate() {
                if let Some(score) = sp.feed(b, false) {
                    hits.push(((k * 512) as f32 / 16_000.0, score));
                }
            }
            eprintln!("{:.1} s de son en {:?} ; « Alfred » à {hits:?}", pcm.len() as f32 / 16_000.0, t.elapsed());
            hits
        };
        let (hello, ask) = (say("Bonjour à tous, on commence la réunion.", 190), say("Alfred, quelle heure est-il ?", 190));
        let at = (16_000 + hello.len() + 8_000) as f32 / 16_000.0;
        let hits = run(&stream(&[hello.clone(), ask]));
        assert_eq!(hits.len(), 1, "un seul « Alfred »");
        assert!(hits[0].0 >= at && hits[0].0 <= at + 1.5, "entendu pendant le mot, sans attendre la fin de la phrase");
        assert!(run(&stream(&[hello, say("Albert, quelle heure est-il ?", 190)])).is_empty(), "« Albert » n'est pas « Alfred »");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    #[ignore]
    fn real_voices() {
        let Ok(dir) = std::env::var("KWS_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let f = Features::load(&dir.join("melspectrogram.onnx"), &dir.join("embedding_model.onnx")).unwrap();
        let wav = dir.join("wav");
        let (mut hits, mut pos, mut false_alarms, mut neg) = (0, 0, 0, 0);
        for i in 1..=9 {
            let samples: Vec<_> = [140, 170, 200, 230].iter().map(|r| f.word(&read_wav(&wav.join(format!("e{i}_r{r}.wav")))).unwrap()).collect();
            let vp = Voiceprint::learn(samples).unwrap();
            let mut line = format!("voix {i} seuil {:.3} :", vp.threshold);
            for (w, want) in [("Alfred", true), ("Alfred__quelle_heure_est-il", true), ("Albert", false), ("affreux", false), ("bonjour", false), ("quelle_heure_est-il", false), ("Alfa", false), ("Wilfried", false), ("un_oeuf", false)] {
                let p = wav.join(format!("v{i}_{w}.wav"));
                if !p.exists() {
                    continue;
                }
                let seq = f.embeddings(&read_wav(&p)).unwrap();
                let s = vp.score(&seq);
                let got = s <= vp.threshold;
                line += &format!(" {w}={s:.3}{}", if got == want { "" } else { "✗" });
                if want {
                    pos += 1;
                    hits += got as i32;
                } else {
                    neg += 1;
                    false_alarms += got as i32;
                }
            }
            eprintln!("{line}");
        }
        eprintln!("détectés {hits}/{pos}, fausses alertes {false_alarms}/{neg}");
    }

    #[test]
    fn learning_needs_three_samples() {
        assert!(Voiceprint::learn(vec![vec![v(0.0)], vec![v(0.1)]]).is_err());
        let p = Voiceprint::learn(vec![vec![v(0.0), v(0.5)], vec![v(0.05), v(0.5)], vec![v(0.0), v(0.55)]]).unwrap();
        assert!(p.threshold > 0.0 && p.threshold <= MAX_THRESHOLD);
        assert!(p.matches(&[v(0.02), v(0.52)]));
        assert!(!p.matches(&[v(2.0), v(2.5)]));
    }
}
