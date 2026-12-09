//! Parler en appuyant (phase 6.4) : ⌥ Espace maintenu. Le raccourci global (barre de menu) note ici l'appui et le
//! relâchement ; l'écoute de l'appareil garde tout ce qui est dit entre les deux, sans mot « Alfred » ni
//! détection de voix, et l'envoie au relâchement. Aucune permission : le raccourci global reçoit déjà les deux.
//! Un appui bref (moins de [`MIN_HOLD`]) reste un simple « Parler à Alfred ».

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// En dessous, c'est un appui bref : la conversation s'ouvre, rien n'est envoyé.
pub const MIN_HOLD: Duration = Duration::from_millis(400);
/// Au-delà, l'enregistrement s'arrête (la transcription en ligne refuse plus de 30 s).
pub const MAX_HOLD: Duration = Duration::from_secs(30);

static HELD: AtomicBool = AtomicBool::new(false);

/// ⌥ Espace enfoncé.
pub fn press() {
    HELD.store(true, Ordering::Relaxed);
}

/// ⌥ Espace relâché.
pub fn release() {
    HELD.store(false, Ordering::Relaxed);
}

/// La touche est-elle tenue ? Lu à chaque bloc du micro (une lecture atomique).
pub fn held() -> bool {
    HELD.load(Ordering::Relaxed)
}

/// Une prise de parole en appuyant : le son gardé et sa durée.
#[derive(Default)]
pub struct Hold {
    pcm: Option<Vec<f32>>,
}

/// Ce que [`Hold::feed`] décide pour ce bloc.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Touche libre, rien en cours : écoute habituelle.
    Idle,
    /// La touche vient d'être enfoncée (Alfred doit se taire s'il parlait).
    Began,
    /// Touche tenue : le bloc est gardé.
    Holding,
    /// Touche relâchée après un appui assez long : la phrase à transcrire.
    Done(Vec<f32>),
    /// Appui trop bref : rien à envoyer.
    Tap,
}

impl Hold {
    /// Un bloc du micro (16 kHz), avec l'état de la touche.
    pub fn feed(&mut self, block: &[f32], held: bool, rate: u32) -> Step {
        let max = (MAX_HOLD.as_secs_f32() * rate as f32) as usize;
        match (self.pcm.as_mut(), held) {
            (None, false) => Step::Idle,
            (None, true) => {
                self.pcm = Some(block.to_vec());
                Step::Began
            }
            (Some(p), true) => {
                if p.len() < max {
                    p.extend_from_slice(block);
                }
                Step::Holding
            }
            (Some(_), false) => {
                let p = self.pcm.take().unwrap_or_default();
                if (p.len() as f32) < MIN_HOLD.as_secs_f32() * rate as f32 { Step::Tap } else { Step::Done(p) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_press_is_a_tap_long_press_sends_everything() {
        let b = vec![0.1f32; 1600]; // 100 ms
        let mut h = Hold::default();
        assert_eq!(h.feed(&b, false, 16_000), Step::Idle);
        assert_eq!(h.feed(&b, true, 16_000), Step::Began);
        assert_eq!(h.feed(&b, true, 16_000), Step::Holding);
        assert_eq!(h.feed(&b, false, 16_000), Step::Tap, "200 ms : appui bref");
        assert_eq!(h.feed(&b, true, 16_000), Step::Began);
        for _ in 0..9 {
            h.feed(&b, true, 16_000);
        }
        match h.feed(&b, false, 16_000) {
            Step::Done(p) => assert_eq!(p.len(), 16_000),
            other => panic!("attendu Done, reçu {other:?}"),
        }
        assert_eq!(h.feed(&b, false, 16_000), Step::Idle);
    }

    #[test]
    fn recording_is_capped() {
        let b = vec![0.0f32; 16_000];
        let mut h = Hold::default();
        for _ in 0..40 {
            h.feed(&b, true, 16_000);
        }
        match h.feed(&b, false, 16_000) {
            Step::Done(p) => assert!(p.len() <= 31 * 16_000),
            other => panic!("{other:?}"),
        }
    }
}
