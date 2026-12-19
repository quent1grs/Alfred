//! Bouclier open space adaptatif : l'extraction de la voix de Monsieur (VoxLock, ≈ 60 % d'un cœur) ne tourne que
//! lorsqu'elle sert. Pièce calme : coupée, l'empreinte ReDimNet2+ suffit (calculée seulement sur une phrase ou un
//! « Alfred » candidat). Brouhaha continu ou voix étrangère entendue : allumée, sur la branche qui va vers la
//! détection de voix et la transcription ; l'empreinte garde le son brut (après annulation d'écho).
//!
//! Hystérésis : allumé, il reste allumé [`HOLD`] après la dernière raison de l'être (pas de va-et-vient).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Brouhaha : niveau médian d'une fenêtre de 10 s au-dessus de ceci (dB(A) estimés ; voir [`crate::ambient`]).
pub const BABBLE_DBA: f32 = 52.0;
/// Voix étrangères (phrases ou « Alfred » refusés par l'empreinte) prises en compte sur cette durée.
const STRANGER_WINDOW: Duration = Duration::from_secs(120);
/// Refus d'empreinte repris quand la voix de Monsieur est confirmée juste après (sa propre voix, de peu sous le
/// seuil : 19/12, 13:25:05, 4,44 pour 4,50, puis réveil accordé à 6,68 une demi-seconde plus tard).
pub const RECANT: Duration = Duration::from_secs(15);
/// Maintien après la dernière raison d'être allumé.
pub const HOLD: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Mode open space choisi par Monsieur : toujours allumé.
    Forced,
    /// Allumé seul : brouhaha.
    AutoNoise,
    /// Allumé seul : voix étrangère.
    AutoStranger,
    /// Coupé (pièce calme).
    Standby,
}

impl Mode {
    pub fn on(self) -> bool {
        self != Mode::Standby
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Forced => "forcé (open space)",
            Mode::AutoNoise => "auto-actif (brouhaha)",
            Mode::AutoStranger => "auto-actif (voix extérieure)",
            Mode::Standby => "veille (pièce calme)",
        }
    }
}

#[derive(Debug, Default)]
pub struct Shield {
    strangers: VecDeque<Instant>,
    /// Dernier brouhaha mesuré, et dernière voix étrangère.
    last_noise: Option<Instant>,
    last_stranger: Option<Instant>,
    /// Dernier niveau mesuré (dB(A) estimés).
    pub last_dba: Option<f32>,
}

impl Shield {
    /// Une fenêtre de bruit ambiant mesurée (Alfred muet, hors conversation).
    pub fn noise(&mut self, dba: f32, now: Instant) {
        self.last_dba = Some(dba);
        if dba >= BABBLE_DBA {
            self.last_noise = Some(now);
        }
    }

    /// Une voix refusée par l'empreinte (collègue, télévision).
    pub fn stranger(&mut self, now: Instant) {
        self.strangers.push_back(now);
        self.last_stranger = Some(now);
    }

    /// La voix de Monsieur vient d'être confirmée (réveil accordé, phrase vérifiée) : les refus des [`RECANT`]
    /// dernières secondes étaient sans doute lui, ils n'allument plus le bouclier.
    pub fn monsieur(&mut self, now: Instant) {
        self.strangers.retain(|t| now.duration_since(*t) > RECANT);
        if self.last_stranger.is_some_and(|t| now.duration_since(t) <= RECANT) {
            self.last_stranger = self.strangers.back().copied();
        }
    }

    /// Le mode du moment ; `forced` : réglage open space.
    pub fn mode(&mut self, forced: bool, now: Instant) -> Mode {
        while self.strangers.front().is_some_and(|t| now.duration_since(*t) > STRANGER_WINDOW) {
            self.strangers.pop_front();
        }
        if forced {
            return Mode::Forced;
        }
        let recent = |t: Option<Instant>| t.is_some_and(|t| now.duration_since(t) < HOLD);
        if recent(self.last_stranger) {
            Mode::AutoStranger
        } else if recent(self.last_noise) {
            Mode::AutoNoise
        } else {
            Mode::Standby
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calm_room_keeps_voxlock_off_and_babble_turns_it_on_for_a_while() {
        let t0 = Instant::now();
        let mut s = Shield::default();
        s.noise(42.0, t0);
        assert_eq!(s.mode(false, t0), Mode::Standby);
        assert!(!s.mode(false, t0).on());
        s.noise(58.0, t0 + Duration::from_secs(10));
        assert_eq!(s.mode(false, t0 + Duration::from_secs(10)), Mode::AutoNoise);
        // le calme revient : allumé encore 3 min (pas de va-et-vient), puis veille
        s.noise(40.0, t0 + Duration::from_secs(20));
        assert!(s.mode(false, t0 + Duration::from_secs(150)).on());
        assert_eq!(s.mode(false, t0 + Duration::from_secs(10) + HOLD + Duration::from_secs(1)), Mode::Standby);
    }

    /// Refus de justesse puis réveil accordé dans la foulée : c'était Monsieur, le bouclier reste en veille ; une
    /// vraie voix étrangère plus ancienne compte toujours.
    #[test]
    fn monsieur_confirmed_right_after_recants_the_refusal() {
        let t0 = Instant::now();
        let mut s = Shield::default();
        s.stranger(t0);
        s.monsieur(t0 + Duration::from_millis(600));
        assert_eq!(s.mode(false, t0 + Duration::from_secs(50)), Mode::Standby);
        s.stranger(t0 + Duration::from_secs(60));
        s.monsieur(t0 + Duration::from_secs(90));
        assert_eq!(s.mode(false, t0 + Duration::from_secs(91)), Mode::AutoStranger, "voix étrangère d'il y a 30 s : gardée");
    }

    #[test]
    fn a_stranger_or_the_setting_turns_it_on() {
        let t0 = Instant::now();
        let mut s = Shield::default();
        s.stranger(t0);
        assert_eq!(s.mode(false, t0 + Duration::from_secs(5)), Mode::AutoStranger);
        assert_eq!(s.mode(true, t0), Mode::Forced);
        assert_eq!(s.mode(false, t0 + HOLD + Duration::from_secs(1)), Mode::Standby);
        assert_eq!(Shield::default().mode(true, t0), Mode::Forced);
    }
}
