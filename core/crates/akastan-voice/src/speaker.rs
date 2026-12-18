//! Empreinte du locuteur : reconnaître la **voix** de Monsieur (pas le mot), pour qu'Alfred ne réponde pas à un
//! collègue dans un bureau partagé.
//!
//! Modèle ReDimNet2+ (lab260, licence Apache-2.0, ≈ 51 Mo), exporté en ONNX depuis les poids publiés (spectre
//! compris : le son entre tel quel) et exécuté en Rust pur (`tract`) sur ce Mac. Entrée : 1,4 s de son à 16 kHz ;
//! sortie : 192 nombres, normés. Calculé seulement quand on en a besoin (une phrase close, une interruption
//! candidate), jamais en continu. Seules les empreintes sont gardées, jamais le son.

use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use tract_onnx::prelude::*;

use crate::{Error, Result};

/// Taille de l'empreinte.
pub const DIM: usize = 192;
/// Échantillons couverts par un passage du modèle (1,4 s).
const WINDOW: usize = 22_400;
/// Pas entre deux fenêtres (0,4 s).
const STEP: usize = 6_400;

type Plan = Arc<TypedRunnableModel>;

pub struct Speaker {
    model: Plan,
}

impl Speaker {
    pub fn load(path: &Path) -> Result<Self> {
        let err = |e: TractError| Error::Model(format!("empreinte vocale : {e:#}"));
        let model = tract_onnx::onnx()
            .model_for_path(path)
            .map_err(err)?
            .with_input_fact(0, f32::fact([1, WINDOW]).into())
            .map_err(err)?
            .into_optimized()
            .map_err(err)?
            .into_runnable()
            .map_err(err)?;
        Ok(Self { model })
    }

    /// Empreinte de 1,4 s de son exactement.
    fn run(&self, pcm: &[f32]) -> Result<[f32; DIM]> {
        let err = |e: TractError| Error::Model(format!("empreinte vocale : {e}"));
        let input = tract_ndarray::Array2::from_shape_vec((1, WINDOW), pcm.to_vec()).map_err(|e| Error::Model(e.to_string()))?;
        let res = self.model.run(tvec!(Tensor::from(input).into())).map_err(err)?;
        let v: Vec<f32> = res[0].to_plain_array_view::<f32>().map_err(err)?.iter().copied().collect();
        let mut e = [0f32; DIM];
        e.copy_from_slice(v.get(..DIM).ok_or_else(|| Error::Model("empreinte vocale : sortie trop courte".into()))?);
        Ok(normalize(e))
    }

    /// Empreinte d'une prise de parole (16 kHz, de -1 à 1). Moins de 1,4 s : le son est répété pour remplir la
    /// fenêtre ; plus long : moyenne des fenêtres de 1,4 s (pas de 0,4 s).
    pub fn embed(&self, pcm: &[f32]) -> Result<[f32; DIM]> {
        Ok(self.phrase(pcm)?.whole)
    }

    /// Empreinte d'une phrase d'enrôlement : l'ensemble, et chaque fenêtre de 1,4 s (pour caler le seuil sur des
    /// prises de parole aussi courtes que « Alfred, quelle heure est-il ? »).
    pub fn phrase(&self, pcm: &[f32]) -> Result<Phrase> {
        if pcm.len() < 1_600 {
            return Err(Error::Model("empreinte vocale : trop peu de son".into()));
        }
        let looped: Vec<f32>;
        let pcm = if pcm.len() < WINDOW {
            looped = pcm.iter().copied().cycle().take(WINDOW).collect();
            &looped[..]
        } else {
            pcm
        };
        let mut parts = Vec::new();
        let mut start = 0;
        loop {
            let end = (start + WINDOW).min(pcm.len());
            parts.push(self.run(&pcm[end - WINDOW..end])?);
            if end == pcm.len() {
                break;
            }
            start += STEP;
        }
        Ok(Phrase { whole: mean(parts.iter().copied()), parts })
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

/// Seuil quand le calibrage ne dit rien de mieux (empreinte d'avant AS-Norm).
pub const DEFAULT_THRESHOLD: f32 = 0.55;
/// Marge sous le plus bas score d'un extrait de Monsieur contre ses autres phrases (cosinus brut).
const MARGIN: f32 = 0.05;
/// Bornes du seuil calibré en cosinus brut (empreintes enregistrées avant AS-Norm). Essai sur dix voix de
/// synthèse : une voix contre elle-même entre 0,60 et 0,81 sur « Alfred, quelle heure est-il ? », contre une autre
/// au plus 0,69 (deux voix du même moteur de synthèse), 0,25 à 0,61 sinon.
const MIN_THRESHOLD: f32 = 0.40;
const MAX_THRESHOLD: f32 = 0.65;

/// Cohorte d'AS-Norm : empreintes moyennes de voix réelles (Mini LibriSpeech dev-clean-2, licence CC BY 4.0),
/// calculées avec ce même modèle par le test `build_cohort`. Elle dit à quel point une voix « ressemble à tout le
/// monde » : un score n'est plus lu dans l'absolu, mais par rapport aux voix les plus proches de la cohorte.
static COHORT: LazyLock<Vec<[f32; DIM]>> = LazyLock::new(|| {
    include_bytes!("../assets/speaker-cohort.bin")
        .as_chunks::<{ DIM * 4 }>()
        .0
        .iter()
        .map(|c| {
            let mut e = [0f32; DIM];
            e.iter_mut().zip(c.as_chunks::<4>().0).for_each(|(x, b)| *x = f32::from_le_bytes(*b));
            e
        })
        .collect()
});
/// Voix de la cohorte retenues (les plus proches) pour la moyenne et l'écart.
const TOP_K: usize = 10;
/// Références gardées à l'enrôlement (une par phrase lue).
pub const MAX_REFS: usize = 5;
/// Marge et bornes du seuil normalisé (unités AS-Norm : écarts au-dessus des voix proches de la cohorte).
const NORM_MARGIN: f32 = 0.5;
const NORM_MIN: f32 = 1.5;
const NORM_MAX: f32 = 4.0;
/// Plancher AS-Norm du **réveil** (fenêtre de 1,4 s autour d'« Alfred ») : le seuil de l'enrôlement est le pire
/// extrait de 1,5 s d'une phrase lue, moins une marge (2,01 pour Monsieur), ce qui laisse passer les voix
/// masculines proches d'une vidéo (3,8 le 15/12 à 21:29, 4,7 le 16/12). La voix de Monsieur au réveil fait 7 à
/// 13 : le plancher à 4,5 rejette nettement ces voix et garde une large marge sous la sienne.
pub const WAKE_FLOOR: f32 = 4.5;
/// Plancher du réveil quand le Mac joue du son, pour **consulter** Parakeet seulement (il doit toujours entendre
/// « Alfred ») : en double-talk, le suppresseur non linéaire d'AEC3 tire la voix de Monsieur vers 3 à 4 (3,677 le
/// 16/12 à 14:23:47, annulation à 38 dB). Au calme et en conversation, [`WAKE_FLOOR`] reste.
pub const WAKE_FLOOR_AEC: f32 = 3.0;
/// Voix nettement reconnue au réveil (AS-Norm).
pub const WAKE_CONFIDENT: f32 = 6.5;

/// Plancher AS-Norm du réveil selon que le Mac joue du son ([`WAKE_FLOOR_AEC`]) ou non ([`WAKE_FLOOR`]).
pub fn wake_floor(playing: bool) -> f32 {
    if playing { WAKE_FLOOR_AEC } else { WAKE_FLOOR }
}

/// Moyenne et écart des `TOP_K` scores les plus hauts de la cohorte contre `e`.
fn cohort_stats(e: &[f32]) -> (f32, f32) {
    let mut s: Vec<f32> = COHORT.iter().map(|c| similarity(c, e)).collect();
    if s.is_empty() {
        return (0.0, 1.0);
    }
    s.sort_by(|a, b| b.total_cmp(a));
    s.truncate(TOP_K);
    let m = s.iter().sum::<f32>() / s.len() as f32;
    let sd = (s.iter().map(|x| (x - m).powi(2)).sum::<f32>() / s.len() as f32).sqrt().max(0.01);
    (m, sd)
}

/// Une référence d'enrôlement : l'empreinte d'une phrase lue et la réponse de la cohorte à cette empreinte.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Reference {
    pub e: Vec<f32>,
    pub mu: f32,
    pub sd: f32,
}

impl Reference {
    fn new(e: &[f32; DIM]) -> Self {
        let (mu, sd) = cohort_stats(e);
        Self { e: e.to_vec(), mu, sd }
    }

    /// AS-Norm : le score brut, ramené à la cohorte côté référence et côté essai (`t`), en moyenne.
    fn score(&self, test: &[f32], t: (f32, f32)) -> f32 {
        let s = similarity(&self.e, test);
        0.5 * ((s - self.mu) / self.sd + (s - t.0) / t.1)
    }
}

/// La voix de Monsieur, apprise à l'enrôlement : une référence par phrase lue (3 à 5, à distance de bureau) et le
/// seuil en score AS-Norm. Sans `refs` (empreinte enregistrée avant AS-Norm) : la moyenne et un seuil en cosinus.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VoiceId {
    pub mean: Vec<f32>,
    pub threshold: f32,
    #[serde(default)]
    pub refs: Vec<Reference>,
    /// Échantillon de la voix de Monsieur (son 16 bits, base64, 3 à 6 s) pour l'extraction de voix en open space.
    /// Gardé chiffré dans le coffre du noyau avec l'empreinte.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sample: String,
}

fn mean(of: impl Iterator<Item = [f32; DIM]>) -> [f32; DIM] {
    let mut m = [0f32; DIM];
    for e in of {
        m.iter_mut().zip(e).for_each(|(a, x)| *a += x);
    }
    normalize(m)
}

impl VoiceId {
    /// Apprend à partir d'au moins trois phrases. Chaque phrase devient une référence ; le seuil est le plus bas
    /// score d'un extrait de 1,5 s d'une phrase contre les références des **autres** phrases, moins une marge, borné.
    pub fn enroll(phrases: &[Phrase]) -> Result<Self> {
        if phrases.len() < 3 {
            return Err(Error::Model("il faut au moins trois phrases bien enregistrées".into()));
        }
        let phrases = &phrases[..phrases.len().min(MAX_REFS)];
        let avg = mean(phrases.iter().map(|p| p.whole)).to_vec();
        if COHORT.is_empty() {
            let worst = (0..phrases.len())
                .flat_map(|i| {
                    let others = mean(phrases.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, p)| p.whole));
                    phrases[i].parts.iter().map(move |p| similarity(p, &others)).collect::<Vec<_>>()
                })
                .fold(f32::INFINITY, f32::min);
            let threshold = if worst.is_finite() { (worst - MARGIN).clamp(MIN_THRESHOLD, MAX_THRESHOLD) } else { DEFAULT_THRESHOLD };
            return Ok(Self { mean: avg, threshold, refs: Vec::new(), sample: String::new() });
        }
        let refs: Vec<Reference> = phrases.iter().map(|p| Reference::new(&p.whole)).collect();
        let worst = (0..phrases.len())
            .flat_map(|i| {
                let refs = &refs;
                phrases[i].parts.iter().map(move |p| {
                    let t = cohort_stats(p);
                    refs.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, r)| r.score(p, t)).fold(f32::MIN, f32::max)
                })
            })
            .fold(f32::INFINITY, f32::min);
        let threshold = if worst.is_finite() { (worst - NORM_MARGIN).clamp(NORM_MIN, NORM_MAX) } else { NORM_MIN };
        Ok(Self { mean: avg, threshold, refs, sample: String::new() })
    }

    /// Banc d'essai : une empreinte faite d'une seule prise de la voix de Monsieur (score AS-Norm contre elle).
    #[cfg(test)]
    pub(crate) fn single(e: &[f32; DIM]) -> Self {
        Self { mean: e.to_vec(), threshold: 0.0, refs: vec![Reference::new(e)], sample: String::new() }
    }

    /// Garde l'échantillon de voix (16 kHz, de -1 à 1) pour l'extraction de voix.
    pub fn set_sample(&mut self, pcm: &[f32]) {
        use base64::Engine as _;
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        self.sample = base64::engine::general_purpose::STANDARD.encode(bytes);
    }

    /// L'échantillon de voix, vide s'il n'y en a pas.
    pub fn sample_pcm(&self) -> Vec<f32> {
        use base64::Engine as _;
        let Ok(b) = base64::engine::general_purpose::STANDARD.decode(&self.sample) else { return Vec::new() };
        b.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as f32 / 32768.0).collect()
    }

    /// L'empreinte vient-elle de ce modèle (même taille) ? Une empreinte d'un ancien modèle est à refaire.
    pub fn compatible(&self) -> bool {
        self.mean.len() == DIM && self.refs.iter().all(|r| r.e.len() == DIM)
    }

    /// Score d'une empreinte : le meilleur AS-Norm contre les références, sinon le cosinus avec la moyenne.
    pub fn score(&self, e: &[f32; DIM]) -> f32 {
        if self.refs.is_empty() {
            return similarity(&self.mean, e);
        }
        let t = cohort_stats(e);
        self.refs.iter().map(|r| r.score(e, t)).fold(f32::MIN, f32::max)
    }

    /// Seuil décalé de `cos` (en unités de cosinus brut : +0,06 plus strict, -0,05 au casque). En AS-Norm, le
    /// décalage est converti par l'écart moyen de la cohorte, puis borné à ± [`NORM_MARGIN`] : l'écart de la
    /// cohorte (≈ 0,046) faisait d'un décalage de 0,05 plus d'une unité entière (2,01 enregistré devenait 0,92 au
    /// casque et 3,1 en verrou strict), bien plus que la marge prise à l'enrôlement.
    pub fn threshold_with(&self, cos: f32) -> f32 {
        if self.refs.is_empty() {
            return self.threshold + cos;
        }
        let sd = self.refs.iter().map(|r| r.sd).sum::<f32>() / self.refs.len() as f32;
        self.threshold + (cos / sd.max(0.01)).clamp(-NORM_MARGIN, NORM_MARGIN)
    }

    /// Seuil du réveil : [`VoiceId::threshold_with`], jamais sous [`WAKE_FLOOR`] en AS-Norm (une empreinte en
    /// cosinus garde son seuil).
    pub fn wake_threshold(&self, cos: f32) -> f32 {
        let t = self.threshold_with(cos);
        if self.refs.is_empty() { t } else { t.max(WAKE_FLOOR) }
    }

    pub fn matches(&self, e: &[f32; DIM]) -> bool {
        self.score(e) >= self.threshold
    }

    /// Vérifie des fenêtres de parole, dans l'ordre, et s'arrête à la première qui passe le seuil (décalé de `cos`).
    /// Renvoie l'accord et le meilleur score vu (`f32::MIN` sans fenêtre).
    pub fn verify(&self, windows: impl IntoIterator<Item = [f32; DIM]>, cos: f32) -> (bool, f32) {
        self.verify_at(windows, self.threshold_with(cos))
    }

    /// Comme [`VoiceId::verify`], avec un seuil donné (en conversation : [`VoiceId::wake_threshold`]).
    pub fn verify_at(&self, windows: impl IntoIterator<Item = [f32; DIM]>, threshold: f32) -> (bool, f32) {
        let mut best = f32::MIN;
        for e in windows {
            best = best.max(self.score(&e));
            if best >= threshold {
                return (true, best);
            }
        }
        (false, best)
    }
}

/// Échantillons d'une fenêtre d'empreinte (1,4 s) et pas entre deux fenêtres (0,4 s).
pub const WINDOW_SAMPLES: usize = WINDOW;
pub const WINDOW_STEP: usize = STEP;
/// Fenêtres examinées au plus par phrase (≈ 75 ms de processeur chacune).
pub const MAX_WINDOWS: usize = 6;

/// Fenêtres de 1,4 s (pas de 0,4 s) où la parole est sûre. `steps` : chaque analyse du détecteur de voix (zone,
/// probabilité) ; une fenêtre compte si les deux tiers au moins de sa durée sont dans des zones au-dessus de
/// `min_prob`. Aucune : la zone active entière (empreinte sur moins de 1,5 s). Sans analyse : tout le son.
/// Au plus [`MAX_WINDOWS`], réparties sur la phrase.
pub fn voiced_windows(len: usize, steps: &[(Range<usize>, f32)], min_prob: f32) -> Vec<Range<usize>> {
    if steps.is_empty() {
        return if len > 0 { std::iter::once(0..len).collect() } else { Vec::new() };
    }
    let active: Vec<Range<usize>> = steps.iter().filter(|(_, p)| *p > min_prob).map(|(r, _)| r.start.min(len)..r.end.min(len)).filter(|r| !r.is_empty()).collect();
    // durée active dans `r` (zones fusionnées : jamais comptée deux fois)
    let covered = |r: &Range<usize>| {
        let mut parts: Vec<Range<usize>> = active.iter().map(|a| a.start.max(r.start)..a.end.min(r.end)).filter(|a| !a.is_empty()).collect();
        parts.sort_by_key(|a| a.start);
        let (mut total, mut reach) = (0, r.start);
        for a in parts {
            let start = a.start.max(reach);
            if a.end > start {
                total += a.end - start;
                reach = a.end;
            }
        }
        total
    };
    let mut out = Vec::new();
    let mut s = 0;
    while s + WINDOW <= len {
        let r = s..s + WINDOW;
        if covered(&r) * 3 >= WINDOW * 2 {
            out.push(r);
        }
        s += STEP;
    }
    if out.is_empty() {
        if let (Some(a), Some(b)) = (active.iter().map(|a| a.start).min(), active.iter().map(|a| a.end).max()) {
            out.push(a..b);
        }
    } else if out.len() > MAX_WINDOWS {
        let n = out.len();
        out = (0..MAX_WINDOWS).map(|i| out[i * (n - 1) / (MAX_WINDOWS - 1)].clone()).collect();
    }
    out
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
    fn enrollment_needs_three_phrases_and_bounds_the_threshold() {
        let ph = |x: f32| Phrase { whole: v(x), parts: vec![v(x)] };
        assert!(VoiceId::enroll(&[ph(0.1), ph(0.1)]).is_err());
        let id = VoiceId::enroll(&[ph(0.10), ph(0.1001), ph(0.1002)]).unwrap();
        // seuil AS-Norm borné (cohorte embarquée), ou cosinus brut sans cohorte
        let bounds = if COHORT.is_empty() { MIN_THRESHOLD..=MAX_THRESHOLD } else { NORM_MIN..=NORM_MAX };
        assert!(bounds.contains(&id.threshold));
        assert_eq!(id.refs.len(), if COHORT.is_empty() { 0 } else { 3 });
        assert!(id.matches(&v(0.1001)));
        assert!(!id.matches(&v(0.9)));
    }

    #[test]
    fn verify_keeps_the_best_window_and_stops_early() {
        let ph = |x: f32| Phrase { whole: v(x), parts: vec![v(x)] };
        let id = VoiceId::enroll(&[ph(0.10), ph(0.1001), ph(0.1002)]).unwrap();
        // une seule fenêtre de Monsieur parmi des voix étrangères suffit
        let (ok, best) = id.verify([v(0.9), v(0.7), v(0.1001), v(0.5)], 0.0);
        assert!(ok && best >= id.threshold);
        // que des voix étrangères : refusé, meilleur score sous le seuil
        let (ok, best) = id.verify([v(0.9), v(0.7)], 0.0);
        assert!(!ok && best < id.threshold);
        // aucune fenêtre : refusé
        assert!(!id.verify([], 0.0).0);
        // échantillon de voix : aller-retour en 16 bits
        let mut id = id;
        id.set_sample(&[0.5, -0.25, 0.0]);
        let back = id.sample_pcm();
        assert!(back.len() == 3 && (back[0] - 0.5).abs() < 1e-3 && (back[1] + 0.25).abs() < 1e-3);
        // seuil plus strict (pendant la voix d'Alfred) : plus haut, jamais plus bas
        assert!(id.threshold_with(0.06) > id.threshold && id.threshold_with(-0.05) < id.threshold);
        if !id.refs.is_empty() {
            assert!(id.threshold_with(0.06) - id.threshold <= NORM_MARGIN + 1e-6, "décalage AS-Norm borné");
            assert!(id.threshold - id.threshold_with(-0.05) <= NORM_MARGIN + 1e-6);
        }
    }

    /// Le cas réel du 15/12 : empreinte AS-Norm enrôlée à 2,01. Au réveil, le seuil monte au plancher de 4,5 :
    /// la voix de la vidéo (3,80) est rejetée, celle de Monsieur (7 à 13) passe largement.
    #[test]
    fn wake_threshold_has_a_floor_in_as_norm_only() {
        let r = Reference { e: vec![0.0; DIM], mu: 0.3, sd: 0.046 };
        let id = VoiceId { mean: vec![0.0; DIM], threshold: 2.01, refs: vec![r], sample: String::new() };
        assert_eq!(id.wake_threshold(0.0), WAKE_FLOOR);
        assert!(3.80 < id.wake_threshold(0.0) && 7.0 > id.wake_threshold(0.0));
        assert_eq!(id.wake_threshold(-0.05), WAKE_FLOOR, "au casque non plus, jamais sous le plancher");
        // seuil d'enrôlement déjà plus haut : gardé
        let high = VoiceId { threshold: 4.0, ..id.clone() };
        assert_eq!(high.wake_threshold(0.06), high.threshold_with(0.06).max(WAKE_FLOOR));
        // empreinte d'avant AS-Norm (cosinus) : seuil inchangé
        let legacy = VoiceId { refs: Vec::new(), threshold: 0.55, ..id };
        assert_eq!(legacy.wake_threshold(0.0), 0.55);
    }

    #[test]
    fn as_norm_reference_matches_itself_best() {
        if COHORT.is_empty() {
            return;
        }
        let ph = |e: [f32; DIM]| Phrase { whole: e, parts: vec![e] };
        // trois phrases de la même « voix » (une voix de la cohorte légèrement bougée), puis une autre voix
        let jitter = |e: &[f32; DIM], k: f32| {
            let mut x = *e;
            x.iter_mut().enumerate().for_each(|(i, a)| *a += k * ((i as f32 * 0.37).sin()) * 0.02);
            normalize(x)
        };
        let me = COHORT[0];
        let id = VoiceId::enroll(&[ph(jitter(&me, 1.0)), ph(jitter(&me, -1.0)), ph(jitter(&me, 0.5))]).unwrap();
        assert!(!id.refs.is_empty() && (NORM_MIN..=NORM_MAX).contains(&id.threshold));
        assert!(id.score(&jitter(&me, 0.2)) > id.score(&COHORT[1]));
    }

    #[test]
    fn voiced_windows_follow_the_detector() {
        let sec = 16_000;
        let step = 4_096;
        let steps = |len: usize, p: &dyn Fn(usize) -> f32| (0..len / step).map(|k| (k * step..(k + 1) * step, p(k * step))).collect::<Vec<_>>();
        // 3 s de parole : une fenêtre toutes les 0,4 s (la dernière doit tenir dans le son)
        let w = voiced_windows(3 * sec, &steps(3 * sec, &|_| 0.9), 0.6);
        assert_eq!(w.iter().map(|r| r.start).collect::<Vec<_>>(), vec![0, 6_400, 12_800, 19_200, 25_600]);
        assert!(w.iter().all(|r| r.len() == WINDOW_SAMPLES && r.end <= 3 * sec));
        // silence au milieu (1 à 2,5 s) : aucune fenêtre ne le chevauche plus d'un tiers
        let w = voiced_windows(4 * sec, &steps(4 * sec, &|at| if (sec..5 * sec / 2).contains(&at) { 0.1 } else { 0.9 }), 0.6);
        let silent = |r: &Range<usize>| r.end.min(5 * sec / 2).saturating_sub(r.start.max(sec));
        assert!(!w.is_empty() && w.iter().all(|r| silent(r) * 3 <= WINDOW_SAMPLES + 3 * step), "{w:?}");
        assert!(!w.iter().any(|r| r.start == 12_800), "la fenêtre posée sur le silence est écartée");
        // phrase courte (0,8 s) : la zone active entière
        let w = voiced_windows(sec, &[(0..4_000, 0.2), (4_000..16_000, 0.8)], 0.6);
        assert_eq!(w, vec![4_000..16_000]);
        // pas d'analyse (parler en appuyant) : tout le son
        assert_eq!(voiced_windows(sec, &[], 0.6), vec![0..sec]);
        // phrase longue : jamais plus de MAX_WINDOWS
        assert!(voiced_windows(15 * sec, &steps(15 * sec, &|_| 0.9), 0.6).len() <= MAX_WINDOWS);
    }

    /// Fichiers `<voix>_<n>.wav` d'un dossier, par voix (n croissant).
    fn by_speaker(dir: &Path) -> std::collections::BTreeMap<String, Vec<std::path::PathBuf>> {
        let mut m: std::collections::BTreeMap<String, Vec<(u32, std::path::PathBuf)>> = Default::default();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some((spk, n)) = name.strip_suffix(".wav").and_then(|x| x.rsplit_once('_')) {
                m.entry(spk.to_string()).or_default().push((n.parse().unwrap_or(0), e.path()));
            }
        }
        m.into_iter()
            .map(|(k, mut v)| {
                v.sort();
                (k, v.into_iter().map(|(_, p)| p).collect())
            })
            .collect()
    }

    /// Le modèle exécuté par `tract` redonne les empreintes de PyTorch : `SPK_MODEL`, `SPK_REF` (fichier `.ref` de
    /// l'export : chemin du WAV et empreinte de ses 3 premières secondes, en fenêtre unique de 1,4 s ici).
    #[test]
    #[ignore]
    fn matches_pytorch() {
        let (Ok(model), Ok(reff)) = (std::env::var("SPK_MODEL"), std::env::var("SPK_REF")) else { return };
        let s = Speaker::load(Path::new(&model)).unwrap();
        let b = std::fs::read(reff).unwrap();
        let mut at = 0;
        while at < b.len() {
            let n = u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
            let path = std::str::from_utf8(&b[at + 4..at + 4 + n]).unwrap().to_string();
            at += 4 + n;
            let r: Vec<f32> = b[at..at + DIM * 4].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect();
            at += DIM * 4;
            let pcm = read_wav(Path::new(&path));
            let t = std::time::Instant::now();
            let e = s.run(&pcm[..WINDOW]).unwrap();
            eprintln!("{path} : cosinus avec PyTorch {:.4} ({:?})", similarity(&e, &r), t.elapsed());
        }
    }

    /// Construit la cohorte : `SPK_MODEL` (modèle WeSpeaker), `COHORT_DIR` (WAV 16 kHz flottants par voix),
    /// `COHORT_OUT` (fichier écrit : une empreinte moyenne par voix, 256 flottants LE).
    #[test]
    #[ignore]
    fn build_cohort() {
        let (Ok(model), Ok(dir), Ok(out)) = (std::env::var("SPK_MODEL"), std::env::var("COHORT_DIR"), std::env::var("COHORT_OUT")) else { return };
        let s = Speaker::load(Path::new(&model)).unwrap();
        let mut bytes = Vec::new();
        for (spk, files) in by_speaker(Path::new(&dir)) {
            let m = mean(files.iter().filter_map(|f| s.embed(&read_wav(f)).ok()));
            m.iter().for_each(|x| bytes.extend_from_slice(&x.to_le_bytes()));
            eprintln!("{spk} : {} phrases", files.len());
        }
        std::fs::write(out, bytes).unwrap();
    }

    /// Taux d'erreur égal (fausses acceptations = faux refus) d'un jeu de scores.
    fn eer(genuine: &[f32], impostor: &[f32]) -> f32 {
        let mut all: Vec<f32> = genuine.iter().chain(impostor).copied().collect();
        all.sort_by(f32::total_cmp);
        let mut best = 1.0f32;
        for t in all {
            let frr = genuine.iter().filter(|x| **x < t).count() as f32 / genuine.len() as f32;
            let far = impostor.iter().filter(|x| **x >= t).count() as f32 / impostor.len() as f32;
            best = best.min(frr.max(far));
        }
        best
    }

    /// Mesure sur des voix réelles hors cohorte : `SPK_MODEL`, `EVAL_DIR` (WAV par voix, au moins 6 phrases).
    /// Enrôlement sur les phrases 1 à 4, essais sur des extraits de 1,5 s des suivantes ; ancienne méthode
    /// (cosinus avec la moyenne) contre AS-Norm à références multiples, et taux au seuil calibré.
    #[test]
    #[ignore]
    fn cohort_eval() {
        let (Ok(model), Ok(dir)) = (std::env::var("SPK_MODEL"), std::env::var("EVAL_DIR")) else { return };
        let s = Speaker::load(Path::new(&model)).unwrap();
        let voices = by_speaker(Path::new(&dir));
        let mut ids = Vec::new();
        let mut tests: Vec<Vec<[f32; DIM]>> = Vec::new();
        for files in voices.values() {
            let enroll: Vec<Phrase> = files[..4].iter().filter_map(|f| s.phrase(&read_wav(f)).ok()).collect();
            ids.push(VoiceId::enroll(&enroll).unwrap());
            tests.push(files[4..].iter().filter_map(|f| s.phrase(&read_wav(f)).ok()).flat_map(|p| p.parts).collect());
        }
        let (mut g_old, mut i_old, mut g_new, mut i_new) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut frr, mut far, mut nf, mut ni) = (0, 0, 0, 0);
        for (a, id) in ids.iter().enumerate() {
            for (b, parts) in tests.iter().enumerate() {
                for e in parts.iter().step_by(if a == b { 1 } else { 3 }) {
                    let (old, new) = (similarity(&id.mean, e), id.score(e));
                    if a == b {
                        g_old.push(old);
                        g_new.push(new);
                        nf += 1;
                        frr += (new < id.threshold) as i32;
                    } else {
                        i_old.push(old);
                        i_new.push(new);
                        ni += 1;
                        far += (new >= id.threshold) as i32;
                    }
                }
            }
        }
        eprintln!("{} voix, {} essais de la voix, {} d'autres voix", ids.len(), g_new.len(), i_new.len());
        eprintln!("EER cosinus moyenne : {:.1} %", 100.0 * eer(&g_old, &i_old));
        eprintln!("EER AS-Norm multi-références : {:.1} %", 100.0 * eer(&g_new, &i_new));
        eprintln!("au seuil calibré : faux refus {:.1} %, fausses acceptations {:.2} %", 100.0 * frr as f32 / nf as f32, 100.0 * far as f32 / ni as f32);
        let th: Vec<f32> = ids.iter().map(|i| i.threshold).collect();
        eprintln!("seuils : {:.2} à {:.2}", th.iter().copied().fold(f32::MAX, f32::min), th.iter().copied().fold(f32::MIN, f32::max));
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
