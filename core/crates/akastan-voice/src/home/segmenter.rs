//! Découpe du flux du micro en prises de parole (détecteur de voix, Smart Turn) et garde de l'interruption.

use std::sync::Arc;
use std::time::Duration;

use crate::audio::RATE;
use crate::stt::{VAD_FRAME, Vad};

pub(super) const PRE_ROLL: f32 = 0.35;
const START_PROB: f32 = 0.6;
const STOP_PROB: f32 = 0.35;
pub(super) const END_SILENCE: Duration = Duration::from_millis(700);
/// Avec Smart Turn : pause minimale avant de demander au modèle si la phrase est finie ; il est ensuite consulté à
/// chaque analyse (toutes les 160 ms) tant que la pause dure.
const MIN_PAUSE: Duration = Duration::from_millis(220);
/// Avec Smart Turn : certitude exigée que la phrase est finie (en dessous, on attend encore).
pub(super) const COMPLETE_PROB: f32 = 0.70;
/// Analyse du détecteur de voix : toutes les 160 ms.
const VAD_STEP: usize = VAD_FRAME * 5;
/// Fenêtres de 32 ms regardées par Silero pour juger « silence » : 224 ms. Une analyse silencieuse veut donc dire
/// au moins 224 ms de silence (≥ [`MIN_PAUSE`]).
const PAUSE_FRAMES: usize = 7;
/// Pendant qu'Alfred parle, il faut au moins cela de parole continue pour l'interrompre (un bruit, un reste
/// d'écho ne suffisent pas).
pub(super) const BARGE_IN_SPEECH: f32 = 0.35;
/// Interruption : la voix doit dépasser le bruit de fond mesuré de 12 dB (proche du micro, pas la télé ni l'écho).
const BARGE_IN_DB: f32 = 12.0;
/// Verrou biométrique (empreinte apprise, ou open space, sans casque) : parole continue exigée pour couper Alfred,
/// authentifiée par ReDimNet2+ ; sinon « Alfred » dit par Monsieur (« Alfred, stop »).
pub const STRICT_BARGE_SPEECH: f32 = 0.6;
/// Verrou biométrique, pendant qu'Alfred parle : seuil de la voix de Monsieur relevé (cosinus brut).
pub(super) const STRICT_VOICE_SHIFT: f32 = 0.06;
/// Zones « actives » du détecteur de voix pour l'empreinte du locuteur.
pub(super) const VOICED_PROB: f32 = 0.6;

/// Garde de l'interruption (phase 6.3) : jamais sur un simple début de parole ; il faut `BARGE_IN_SPEECH` de
/// parole continue (VAD) dont l'essentiel dépasse de 12 dB le bruit de fond mesuré hors parole. L'empreinte de
/// la voix de Monsieur s'ajoutera avec l'enrôlement (phase 6.2).
#[derive(Debug)]
pub struct BargeGate {
    /// Bruit de fond (RMS, moyenne glissante hors parole).
    floor: f32,
    speech: usize,
    loud: usize,
    /// Parole continue exigée (secondes).
    need: f32,
}

impl Default for BargeGate {
    fn default() -> Self {
        Self { floor: 0.0, speech: 0, loud: 0, need: BARGE_IN_SPEECH }
    }
}

impl BargeGate {
    /// Open space sans casque : [`STRICT_BARGE_SPEECH`] de parole continue.
    pub fn strict() -> Self {
        Self { need: STRICT_BARGE_SPEECH, ..Self::default() }
    }

    /// Parole continue exigée : `strict` (open space sans casque) ou habituelle.
    pub fn set_strict(&mut self, strict: bool) {
        self.need = if strict { STRICT_BARGE_SPEECH } else { BARGE_IN_SPEECH };
    }

    /// Un bloc du micro ; `speaking` : une phrase est en cours (VAD). `true` : il faut interrompre.
    pub fn feed(&mut self, block: &[f32], speaking: bool) -> bool {
        let rms = (block.iter().map(|x| x * x).sum::<f32>() / block.len().max(1) as f32).sqrt();
        if !speaking {
            self.floor = if self.floor == 0.0 { rms } else { self.floor * 0.95 + rms * 0.05 };
            self.speech = 0;
            self.loud = 0;
            return false;
        }
        self.speech += block.len();
        if rms >= self.floor.max(1e-4) * 10f32.powf(BARGE_IN_DB / 20.0) {
            self.loud += block.len();
        }
        let need = (self.need * RATE as f32) as usize;
        self.speech >= need && self.loud * 3 >= need * 2
    }

    /// La parole en cours dépasse-t-elle le bruit de fond (au moins 2/3 de ses blocs) ?
    pub fn loud(&self) -> bool {
        self.speech > 0 && self.loud * 3 >= self.speech * 2
    }

    pub fn reset(&mut self) {
        self.speech = 0;
        self.loud = 0;
    }
}

/// Avec Smart Turn, en conversation : attente maximale quand Monsieur hésite (phrase jugée inachevée).
pub const PATIENCE: Duration = Duration::from_millis(1800);
pub(super) const MAX_SEGMENT: f32 = 15.0;
/// En dessous de ce niveau (≈ -50 dBFS), la pièce est silencieuse.
const SILENCE_RMS: f32 = 0.003;

/// Découpe le flux du micro en prises de parole.
fn samples(d: Duration) -> usize {
    (d.as_secs_f32() * RATE as f32) as usize
}

pub struct Segmenter {
    vad: Vad,
    ring: Vec<f32>,
    current: Option<Vec<f32>>,
    /// Échantillons de silence depuis la dernière voix (temps audio, pas l'horloge : insensible aux retards de calcul).
    silent: usize,
    since_check: usize,
    /// Fin de parole sémantique (facultative).
    pub turn: Option<Arc<crate::turn::SmartTurn>>,
    /// Silence maximal (échantillons) avant de clore une phrase jugée inachevée.
    patience: usize,
    /// Signaler le début de chaque pause ([`Seg::Pause`]) : transcription anticipée.
    pub pauses: bool,
    /// Longueur de la phrase en cours à la dernière trame de voix.
    voice_len: usize,
    paused: bool,
    /// Analyses du détecteur de voix sur la phrase en cours (ou tout juste close) : zone et probabilité.
    steps: Vec<(std::ops::Range<usize>, f32)>,
    /// Son brut (avant extraction de la voix) : derniers instants, et phrase en cours ou tout juste close. Sert à
    /// l'empreinte du locuteur, qui compare les traits de la voix sans lissage.
    raw_ring: Vec<f32>,
    raw: Vec<f32>,
    raw_pushed: bool,
    /// Le détecteur de voix écoute le son brut (après annulation d'écho, avant VoxLock) plutôt que le son nettoyé :
    /// au repos, pour que l'extraction de voix ne fasse jamais taire « Alfred » avant le réveil.
    pub vad_raw: bool,
}

pub enum Seg {
    None,
    /// Début de parole (pour l'interruption).
    Started,
    /// Début d'une pause dans la phrase (si [`Segmenter::pauses`]) : tout ce qui a été dit jusque-là.
    Pause(Vec<f32>),
    Done(Vec<f32>),
}

impl Segmenter {
    pub fn new(vad: Vad) -> Self {
        Self { vad, ring: Vec::new(), current: None, silent: 0, since_check: 0, turn: None, patience: samples(END_SILENCE), pauses: false, voice_len: 0, paused: false, steps: Vec::new(), raw_ring: Vec::new(), raw: Vec::new(), raw_pushed: false, vad_raw: false }
    }

    /// Active Smart Turn : une phrase finie est close dès ~250 ms de silence, une hésitation attend `patience`.
    pub fn with_turn(mut self, turn: Option<Arc<crate::turn::SmartTurn>>) -> Self {
        self.turn = turn;
        self
    }

    /// Attente maximale quand la phrase semble inachevée. Jamais moins que le silence classique : avec
    /// `END_SILENCE` (mot d'appel, phrase secrète), Smart Turn ne peut qu'accélérer.
    pub fn set_patience(&mut self, d: Duration) {
        self.patience = samples(d).max(samples(END_SILENCE));
    }

    /// Le son brut correspondant au prochain bloc de [`Segmenter::push`] (à appeler juste avant). Sans appel, le
    /// son brut est celui qui est poussé.
    pub fn push_raw(&mut self, raw: &[f32]) {
        self.raw_ring.extend_from_slice(raw);
        let keep = (RATE as f32 * 0.6) as usize;
        if self.raw_ring.len() > keep {
            self.raw_ring.drain(..self.raw_ring.len() - keep);
        }
        if self.current.is_some() {
            self.raw.extend_from_slice(raw);
        }
        self.raw_pushed = true;
    }

    pub fn push(&mut self, block: &[f32]) -> Seg {
        if !std::mem::take(&mut self.raw_pushed) {
            let b = block.to_vec();
            self.push_raw(&b);
            self.raw_pushed = false;
        }
        self.ring.extend_from_slice(block);
        let keep = (RATE as f32 * 0.6) as usize;
        if self.ring.len() > keep {
            self.ring.drain(..self.ring.len() - keep);
        }
        if let Some(c) = self.current.as_mut() {
            c.extend_from_slice(block);
        }
        self.since_check += block.len();
        if self.since_check < VAD_STEP {
            return Seg::None; // une analyse toutes les 160 ms
        }
        let step = self.since_check;
        self.since_check = 0;
        // pièce silencieuse : pas d'analyse du tout (Silero ne tourne que s'il y a du son)
        let heard = if self.vad_raw && self.raw_ring.len() >= self.ring.len() { &self.raw_ring } else { &self.ring };
        let recent = &heard[heard.len().saturating_sub(VAD_FRAME * PAUSE_FRAMES)..];
        let rms = (recent.iter().map(|x| x * x).sum::<f32>() / recent.len().max(1) as f32).sqrt();
        if self.current.is_none() && rms < SILENCE_RMS {
            return Seg::None;
        }
        let p = self.vad.speech_prob(heard, PAUSE_FRAMES); // Silero a besoin d'environ 0,6 s de contexte
        if let Some(c) = self.current.as_ref() {
            self.steps.push((c.len().saturating_sub(step)..c.len(), p));
        }
        match self.current.as_ref() {
            None if p >= START_PROB => {
                let pre = (RATE as f32 * PRE_ROLL) as usize;
                self.current = Some(self.ring[self.ring.len().saturating_sub(pre)..].to_vec());
                let len = self.current.as_ref().map_or(0, Vec::len);
                self.raw = self.raw_ring[self.raw_ring.len().saturating_sub(pre)..].to_vec();
                self.steps.clear();
                self.steps.push((len.saturating_sub(step)..len, p));
                self.silent = 0;
                self.voice_len = self.current.as_ref().map_or(0, Vec::len);
                self.paused = false;
                Seg::Started
            }
            None => Seg::None,
            Some(c) => {
                let mut pause = false;
                if p >= STOP_PROB {
                    self.silent = 0;
                    self.voice_len = c.len();
                    self.paused = false;
                } else {
                    // première analyse silencieuse : Silero n'a rien entendu sur ses 224 dernières ms
                    self.silent = if self.paused { self.silent + step } else { VAD_FRAME * PAUSE_FRAMES };
                    pause = !self.paused;
                    self.paused = true;
                }
                let too_long = c.len() as f32 / RATE as f32 > MAX_SEGMENT;
                let done = too_long
                    || match &self.turn {
                        None => self.silent >= samples(END_SILENCE),
                        Some(t) => {
                            self.silent >= self.patience
                                || (self.silent >= samples(MIN_PAUSE) && t.complete(c).map(|p| p >= COMPLETE_PROB).unwrap_or(self.silent >= samples(END_SILENCE)))
                        }
                    };
                if done {
                    Seg::Done(self.current.take().unwrap_or_default())
                } else if pause && self.pauses {
                    Seg::Pause(c.clone())
                } else {
                    Seg::None
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.current = None;
        self.steps.clear();
        self.raw.clear();
    }

    /// Son brut de la phrase en cours ou tout juste close.
    pub fn raw(&self) -> &[f32] {
        &self.raw
    }

    /// Oublie le début de la phrase en cours (`n` échantillons) : elle commence alors au mot « Alfred » entendu en
    /// flux, même si un son continu (vidéo mal annulée) la tenait ouverte depuis longtemps.
    pub fn trim_front(&mut self, n: usize) {
        let Some(c) = self.current.as_mut() else { return };
        trim_phrase(c, &mut self.raw, &mut self.steps, &mut self.voice_len, n);
    }

    /// Analyses du détecteur de voix sur la phrase en cours ou tout juste close (zone, probabilité).
    pub fn steps(&self) -> &[(std::ops::Range<usize>, f32)] {
        &self.steps
    }

    /// Silence en fin de phrase (échantillons), tel que compté par l'analyse.
    pub fn silence(&self) -> usize {
        self.silent
    }

    /// Longueur (échantillons) de la phrase en cours ou tout juste close à sa dernière trame de voix.
    pub fn voice_len(&self) -> usize {
        self.voice_len
    }

    /// Phrase en cours (pré-enregistrement compris), vide hors parole.
    pub fn current(&self) -> &[f32] {
        self.current.as_deref().unwrap_or_default()
    }
}

/// Retire les `n` premiers échantillons d'une phrase, de son brut, de ses analyses de voix et de sa longueur parlée.
fn trim_phrase(current: &mut Vec<f32>, raw: &mut Vec<f32>, steps: &mut Vec<(std::ops::Range<usize>, f32)>, voice_len: &mut usize, n: usize) {
    let n = n.min(current.len());
    current.drain(..n);
    raw.drain(..n.min(raw.len()));
    *voice_len = voice_len.saturating_sub(n);
    steps.retain(|(r, _)| r.start >= n);
    steps.iter_mut().for_each(|(r, _)| *r = r.start - n..r.end - n);
}

/// Son pour l'empreinte du locuteur : le son brut de la phrase s'il correspond (extraction de voix active), sinon
/// la phrase telle quelle.
pub(super) fn voice_of<'a>(seg: &'a Segmenter, rec: &'a [f32]) -> &'a [f32] {
    let raw = seg.raw();
    if !raw.is_empty() && raw.len().abs_diff(rec.len()) <= RATE as usize / 2 { raw } else { rec }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_analysis_means_the_minimal_pause_has_passed() {
        // Silero juge sur ses 224 dernières ms : une analyse silencieuse couvre déjà la pause minimale
        assert!(VAD_FRAME * PAUSE_FRAMES >= samples(MIN_PAUSE));
        assert_eq!(VAD_STEP * 1000 / RATE as usize, 160, "une analyse (et un avis de Smart Turn en pause) toutes les 160 ms");
        // verrou biométrique : jamais sous 0,6 s (empreinte peu fiable plus court, 19/12), toujours plus exigeant que sans
        const { assert!(COMPLETE_PROB >= 0.70 && STRICT_BARGE_SPEECH >= 0.6 && STRICT_BARGE_SPEECH > BARGE_IN_SPEECH) };
    }

    #[test]
    fn barge_in_needs_sustained_close_speech() {
        let block = |amp: f32| vec![amp; 1600]; // 100 ms à 16 kHz
        let mut g = BargeGate::default();
        for _ in 0..10 {
            assert!(!g.feed(&block(0.01), false)); // bruit de fond
        }
        // un début de parole ne suffit jamais
        assert!(!g.feed(&block(0.2), true));
        for _ in 0..2 {
            assert!(!g.feed(&block(0.2), true));
        }
        assert!(g.feed(&block(0.2), true), "400 ms de voix proche (≥ 0,35 s) : interruption");
        // voix lointaine (télé, écho) : à peine au-dessus du fond, jamais d'interruption
        let mut g = BargeGate::default();
        for _ in 0..10 {
            g.feed(&block(0.01), false);
        }
        for _ in 0..20 {
            assert!(!g.feed(&block(0.02), true));
        }
        assert!(!g.loud());
    }

    #[test]
    fn trim_front_restarts_the_phrase_at_the_wake_word() {
        let mut current: Vec<f32> = (0..10_000).map(|i| i as f32).collect();
        let mut raw = current.clone();
        let mut steps = vec![(0..4_096, 0.9), (4_096..8_192, 0.8)];
        let mut voice_len = 9_000;
        trim_phrase(&mut current, &mut raw, &mut steps, &mut voice_len, 4_096);
        assert_eq!((current.len(), current[0], raw.len()), (5_904, 4_096.0, 5_904));
        assert_eq!(steps, vec![(0..4_096, 0.8)]);
        assert_eq!(voice_len, 4_904);
        // plus que la phrase : tout part, rien ne déborde
        trim_phrase(&mut current, &mut raw, &mut steps, &mut voice_len, 99_999);
        assert!(current.is_empty() && raw.is_empty() && steps.is_empty() && voice_len == 0);
    }

    #[test]
    fn strict_barge_in_needs_more_speech() {
        let block = |amp: f32| vec![amp; 1600]; // 100 ms à 16 kHz
        let mut g = BargeGate::strict();
        for _ in 0..10 {
            g.feed(&block(0.01), false);
        }
        // 0,4 s de voix proche : assez sans verrou biométrique, pas avec
        for _ in 0..4 {
            assert!(!g.feed(&block(0.2), true));
        }
        assert!(!g.feed(&block(0.2), true));
        assert!(g.feed(&block(0.2), true), "0,6 s de voix proche : interruption");
        // retour au mode habituel : 0,4 s suffit de nouveau
        g.set_strict(false);
        g.reset();
        for _ in 0..3 {
            assert!(!g.feed(&block(0.2), true));
        }
        assert!(g.feed(&block(0.2), true));
        // un mot bref (« stop », 300 ms) ne suffit jamais, même fort
        let mut g = BargeGate::strict();
        for _ in 0..10 {
            g.feed(&block(0.01), false);
        }
        assert!((0..3).all(|_| !g.feed(&block(0.5), true)));
    }
}
