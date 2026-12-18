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
    /// Gain normalisé : une voix faible après annulation d'écho est remontée au niveau habituel de la parole.
    pub fn score(&self, pcm: &[f32]) -> f32 {
        let head = normalize_gain(&pcm[..pcm.len().min(40_000)]);
        match self.features.embeddings(&head) {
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

/// Un pas compte comme de la parole au-dessus de ce rapport au plancher du son (≈ +10 dB).
const FLOOR_RATIO: f32 = 3.0;
/// Le même rapport quand le Mac joue du son (≈ +6 dB) : le détecteur écoute alors la sortie douce de l'annuleur, où
/// le reste d'écho de la vidéo relève le plancher ; à +10 dB, la voix de Monsieur par-dessus passait pour du
/// silence. Le plancher absolu [`SPOT_SILENCE`] reste, et seule une phrase ouverte par le détecteur de voix (sortie
/// sévère) propose des candidats.
const FLOOR_RATIO_PLAYING: f32 = 2.0;
/// Niveau de parole visé par la normalisation du gain (RMS des passages audibles, ≈ -26 dBFS) et gain maximal.
/// ×3 au plus : à ×8, un reste d'écho d'une vidéo (AEC3 descend le plancher vers 0,0004) devenait de la fausse
/// parole pour le détecteur (cas réel du 16/12, réveils à 0,14–0,20 sur la vidéo seule).
const GAIN_TARGET: f32 = 0.05;
const GAIN_MAX: f32 = 3.0;

/// Gain qui ramène un niveau de parole `level` vers [`GAIN_TARGET`] : jamais d'atténuation, au plus ×3.
fn gain_for(level: f32) -> f32 {
    (GAIN_TARGET / level.max(1e-6)).clamp(1.0, GAIN_MAX)
}

/// Copie de `pcm` au niveau habituel de la parole : le niveau est le RMS des pas de 80 ms audibles (crête
/// bornée à 0,99 : jamais d'écrêtage).
pub fn normalize_gain(pcm: &[f32]) -> Vec<f32> {
    let loud: Vec<f32> = pcm.chunks(HOP_SAMPLES).map(|c| (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt()).filter(|r| *r > SPOT_SILENCE).collect();
    if loud.is_empty() {
        return pcm.to_vec();
    }
    let level = (loud.iter().map(|r| r * r).sum::<f32>() / loud.len() as f32).sqrt();
    let peak = pcm.iter().fold(0f32, |m, x| m.max(x.abs()));
    let g = gain_for(level).min(0.99 / peak.max(1e-6)).max(1.0);
    pcm.iter().map(|x| x * g).collect()
}

/// Fenêtre glissante d'écoute en flux : 1,6 s d'empreintes.
const SPOT_WINDOW: usize = 20;
pub const SPOT_SECONDS: f32 = (SPOT_WINDOW * STEP * HOP) as f32 / 16_000.0;
/// Niveau sous lequel un pas compte comme silence (≈ -48 dBFS) : pas d'empreinte, la fenêtre se vide, et pas de
/// gain. Plancher **absolu**, quel que soit le plancher relatif du reste d'écho (au-dessus du silence normal du
/// micro, ≈ 0,0035) : un résidu ponctuel de 0,0015 dépasse de 10 dB un plancher à 0,0004 sans être de la parole.
pub const SPOT_SILENCE: f32 = 0.004;
/// Après un « Alfred » entendu, pas de nouvelle alerte pendant 1,6 s (le même mot glisse dans la fenêtre).
const SPOT_COOLDOWN: usize = SPOT_WINDOW;

/// Le mot « Alfred » cherché en continu, sans attendre la fin d'une phrase : toutes les 80 ms, le spectre du pas
/// neuf (≈ 1 ms), une empreinte (≈ 1 ms) et l'alignement sur les 1,6 dernières secondes. Le détecteur propose des
/// **candidats** (distance sous un plafond donné) ; la décision revient à [`crate::fusion`], qui appelle
/// [`Spotter::accept`] quand le réveil est accordé.
pub struct Spotter {
    det: Arc<Detector>,
    pending: Vec<f32>,
    context: Vec<f32>,
    mel: std::collections::VecDeque<[f32; MELS]>,
    window: std::collections::VecDeque<[f32; DIM]>,
    cooldown: usize,
    /// Niveau de la parole entendue (suivi lent des pas audibles) : gain normalisé avant le spectre.
    level: f32,
    /// Plancher du son (reste d'écho d'une vidéo, souffle) : un pas ne compte que nettement au-dessus.
    floor: f32,
    /// Meilleure distance vue depuis [`Spotter::take_best`] (tous les pas, même au-dessus du plafond).
    best_seen: f32,
    /// Pas faibles consécutifs : la fenêtre n'est vidée qu'après [`SILENT_HOPS`] (une consonne faible au milieu
    /// d'« Alfred », pendant une vidéo, vidait toute la fenêtre de 1,6 s et le mot était perdu).
    silent_hops: usize,
    /// Rapport au plancher en vigueur ([`FLOOR_RATIO`], ou [`FLOOR_RATIO_PLAYING`] quand le Mac joue du son).
    ratio: f32,
}

/// Pas faibles consécutifs (80 ms chacun) avant de vider la fenêtre : 400 ms de vrai silence.
const SILENT_HOPS: usize = 5;

impl Spotter {
    pub fn new(det: Arc<Detector>) -> Self {
        Self {
            det,
            pending: Vec::new(),
            context: vec![0.0; HOP_CONTEXT],
            mel: std::collections::VecDeque::new(),
            window: std::collections::VecDeque::new(),
            cooldown: 0,
            level: 0.0,
            floor: SPOT_SILENCE / FLOOR_RATIO,
            best_seen: f32::INFINITY,
            silent_hops: 0,
            ratio: FLOOR_RATIO,
        }
    }

    /// Le Mac joue-t-il du son (vidéo, musique) ? Abaisse le rapport au plancher (voir [`FLOOR_RATIO_PLAYING`]).
    pub fn set_playing(&mut self, playing: bool) {
        self.ratio = if playing { FLOOR_RATIO_PLAYING } else { FLOOR_RATIO };
    }

    /// Repart de zéro (micro rouvert, conversation commencée).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.context = vec![0.0; HOP_CONTEXT];
        self.mel.clear();
        self.window.clear();
        self.cooldown = 0;
        self.silent_hops = 0;
    }

    /// Meilleure distance vue depuis le dernier appel (journal : la vraie distance pendant une vidéo).
    pub fn take_best(&mut self) -> Option<f32> {
        let b = std::mem::replace(&mut self.best_seen, f32::INFINITY);
        b.is_finite().then_some(b)
    }

    /// Réveil accordé : pas de nouveau candidat pendant 1,6 s (le même mot glisse dans la fenêtre).
    pub fn accept(&mut self) {
        self.cooldown = SPOT_COOLDOWN;
    }

    /// Un bloc de son (16 kHz). Renvoie la meilleure distance d'un pas si elle passe sous `ceiling` (candidat).
    pub fn feed(&mut self, block: &[f32], ceiling: f32) -> Option<f32> {
        self.pending.extend_from_slice(block);
        let mut hit = None;
        while self.pending.len() >= HOP_SAMPLES {
            let hop: Vec<f32> = self.pending.drain(..HOP_SAMPLES).collect();
            let mut input = std::mem::take(&mut self.context);
            input.extend_from_slice(&hop);
            self.context = input[input.len() - HOP_CONTEXT..].to_vec();
            // gain normalisé : une voix faible après annulation d'écho (≈ 0,006 RMS) est remontée vers le niveau
            // habituel de la parole ; montée rapide, descente lente, jamais d'atténuation
            let r = (hop.iter().map(|x| x * x).sum::<f32>() / hop.len() as f32).sqrt();
            // plancher : descend aussitôt, remonte lentement (≈ 6 s pour doubler) ; la parole, brève, ne le
            // relève pas, le reste d'écho continu d'une vidéo si
            self.floor = if r < self.floor { r.max(1e-5) } else { self.floor * 1.01 };
            let loud = r > SPOT_SILENCE.max(self.floor * self.ratio);
            if loud {
                self.level = if r > self.level { 0.5 * self.level + 0.5 * r } else { 0.95 * self.level + 0.05 * r };
            }
            // jamais de gain sur un pas quasi muet (reste d'écho) : seule la parole audible est remontée
            let g = if loud { gain_for(self.level) } else { 1.0 };
            let peak = input.iter().fold(0f32, |m, x| m.max(x.abs()));
            let g = g.min(0.99 / peak.max(1e-6)).max(1.0);
            if g > 1.0 {
                input.iter_mut().for_each(|x| *x *= g);
            }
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
            // creux bref (1 à 4 pas) : le mot continue, la fenêtre garde son début ; 400 ms de silence : vidée
            self.silent_hops = if loud { 0 } else { self.silent_hops + 1 };
            if self.silent_hops >= SILENT_HOPS {
                self.window.clear();
                continue;
            }
            if self.mel.len() < WINDOW || self.window.is_empty() && !loud {
                continue;
            }
            let mel: Vec<[f32; MELS]> = self.mel.iter().copied().collect();
            let Ok(e) = self.det.features.embed(&mel) else { continue };
            self.window.push_back(e);
            while self.window.len() > SPOT_WINDOW {
                self.window.pop_front();
            }
            // un pas faible ne propose jamais de candidat : il garde seulement la place du son dans le mot
            if self.cooldown > 0 || !loud {
                continue;
            }
            let seq: Vec<[f32; DIM]> = self.window.iter().copied().collect();
            let score = best(&self.det.templates, &seq);
            self.best_seen = self.best_seen.min(score);
            if score <= ceiling {
                hit = Some(hit.map_or(score, |h: f32| h.min(score)));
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
    fn quiet_speech_is_brought_to_the_usual_level() {
        // voix après annulation d'écho : ≈ 0,008 RMS ; remontée ×3 au plus (0,024), sans écrêtage
        let pcm: Vec<f32> = (0..16_000).map(|i| (i as f32 * 0.07).sin() * 0.0113).collect();
        let out = normalize_gain(&pcm);
        let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
        assert!((rms - 0.008 * GAIN_MAX).abs() < 0.001, "{rms}");
        // voix proche de la cible : ramenée à 0,05
        let mid: Vec<f32> = pcm.iter().map(|x| x * 3.0).collect();
        let out = normalize_gain(&mid);
        let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
        assert!((rms - GAIN_TARGET).abs() < 0.005, "{rms}");
        // reste d'écho (0,0015 RMS, sous le plancher absolu) : jamais amplifié
        let residue: Vec<f32> = (0..16_000).map(|i| (i as f32 * 0.07).sin() * 0.0015 * std::f32::consts::SQRT_2).collect();
        assert_eq!(normalize_gain(&residue), residue);
        // parole déjà forte : intacte ; silence : intact
        let loud: Vec<f32> = pcm.iter().map(|x| x * 10.0).collect();
        assert_eq!(normalize_gain(&loud), loud);
        assert_eq!(normalize_gain(&[0.0; 800]), vec![0.0; 800]);
        // jamais plus de ×3
        assert_eq!(gain_for(0.001), 3.0);
        assert_eq!(gain_for(0.2), 1.0);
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
                if let Some(score) = sp.feed(b, det.threshold(false)) {
                    sp.accept();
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

    /// Un creux de 80 à 160 ms au milieu d'« Alfred » (consonne faible pendant une vidéo) ne vide plus la fenêtre :
    /// le mot est toujours trouvé. Modèles d'openWakeWord du dossier d'Alfred (`KWS_MODELS` sinon) et voix de
    /// synthèse du Mac ; sans eux, le test le dit et s'arrête.
    #[test]
    fn a_brief_dip_inside_the_word_keeps_the_window() {
        let dir = std::env::var("KWS_MODELS").map(std::path::PathBuf::from).unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/Application Support/fr.Akastan.Akastan/models")
        });
        let (mel, emb) = (dir.join("oww-melspectrogram-0.5.1.onnx"), dir.join("oww-embedding-0.5.1.onnx"));
        if !mel.exists() || !emb.exists() {
            eprintln!("modèles du mot absents ({}) : test sauté", dir.display());
            return;
        }
        let tmp = std::env::temp_dir().join(format!("alfred-dip-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let say = |text: &str, rate: u32| {
            let out = tmp.join(format!("{}-{rate}.wav", text.len()));
            let ok = std::process::Command::new("say").args(["-v", "Thomas", "-r", &rate.to_string(), "--data-format=LEF32@16000", "-o"]).arg(&out).arg(text).status();
            ok.is_ok_and(|s| s.success()).then(|| read_wav(&out))
        };
        let Some(probe) = say("Alfred", 175) else {
            eprintln!("synthèse vocale indisponible : test sauté");
            return;
        };
        drop(probe);
        let f = Features::load(&mel, &emb).unwrap();
        let samples = [150, 175, 200, 225].iter().map(|r| f.word(&say("Alfred", *r).unwrap()).unwrap()).collect();
        let det = Arc::new(Detector::new(f, Voiceprint::learn(samples).unwrap()));
        let ask = read_wav(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/alfred-16k.wav"));
        // 12 pas de bruit faible avant, le mot aligné sur la grille des pas de 80 ms ; creux de `hops` pas au milieu
        // d'« Alfred » (de 0,16 s à 0,16 s + creux), ramené sous le niveau d'un pas audible
        let run = |hops: usize| {
            let mut x = 3u32;
            let mut hiss = |n: usize| -> Vec<f32> {
                (0..n)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        (x as f32 / u32::MAX as f32 - 0.5) * 0.002
                    })
                    .collect()
            };
            let lead = 12 * HOP_SAMPLES;
            let mut pcm = hiss(lead);
            // la voix de Monsieur après annulation d'écho pendant une vidéo : ≈ 0,008 RMS
            let wr = (ask.iter().map(|v| v * v).sum::<f32>() / ask.len() as f32).sqrt();
            let mut word: Vec<f32> = ask.iter().map(|v| v * 0.008 / wr).collect();
            let dip = 2 * HOP_SAMPLES..(2 + hops) * HOP_SAMPLES;
            // consonne faible : le passage garde son spectre, mais passe juste sous le niveau d'un pas audible
            let r = (word[dip.clone()].iter().map(|v| v * v).sum::<f32>() / dip.len().max(1) as f32).sqrt();
            let k = if r > 0.0 { 0.8 * SPOT_SILENCE / r } else { 1.0 };
            word[dip].iter_mut().for_each(|v| *v *= k);
            pcm.extend(word);
            pcm.extend(hiss(16_000));
            let mut sp = Spotter::new(det.clone());
            let mut best = f32::INFINITY;
            for b in pcm.chunks(512) {
                if let Some(s) = sp.feed(b, det.threshold(false)) {
                    best = best.min(s);
                }
            }
            (best, sp.take_best())
        };
        for hops in [0, 1, 2] {
            let (hit, seen) = run(hops);
            eprintln!("creux de {} ms : candidat {hit:.3}, meilleure distance {seen:?}, seuil {:.3}", hops * 80, det.threshold(false));
            assert!(hit.is_finite(), "creux de {} ms : « Alfred » perdu", hops * 80);
        }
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
