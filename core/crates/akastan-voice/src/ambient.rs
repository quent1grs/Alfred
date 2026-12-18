//! Bruit ambiant continu (phase 6.4), mesuré par l'écoute du mot « Alfred » déjà en cours : aucun coût en plus
//! qu'une somme de carrés par bloc.
//!
//! - Une fenêtre de 10 s : niveau médian des blocs (la voix de Monsieur, intermittente, ne compte pas ; le brouhaha
//!   d'un open space, continu, si).
//! - Niveau estimé en dB(A) : dBFS + [`SPL_OFFSET`]. Estimation, sans étalonnage du micro : sert seulement à
//!   proposer le mode open space, jamais à décider seul.
//! - Bruyant : 30 fenêtres de suite (5 min) au-dessus de [`NOISY_DBA`].

/// Décalage dBFS → dB(A) estimé pour le micro d'un Mac (–50 dBFS ≈ 40 dB(A), pièce calme).
pub const SPL_OFFSET: f32 = 90.0;
/// Seuil du bruit ambiant continu.
pub const NOISY_DBA: f32 = 55.0;
const WINDOW_SECS: f32 = 10.0;
const WINDOWS: u32 = 30;

#[derive(Debug, Default)]
pub struct Ambient {
    rms: Vec<f32>,
    samples: usize,
    /// Fenêtres bruyantes de suite.
    loud: u32,
    /// Dernier niveau mesuré (dB(A) estimés).
    pub last_dba: Option<f32>,
    /// Fenêtres de 10 s mesurées depuis le début (pour repérer une mesure neuve).
    pub windows: u64,
}

impl Ambient {
    /// Un bloc du micro hors conversation (Alfred muet, traitement de la voix coupé). `true` : le bruit vient
    /// de durer 5 minutes (signalé une fois, puis de nouveau après un retour au calme).
    pub fn feed(&mut self, block: &[f32], rate: u32) -> bool {
        if block.is_empty() {
            return false;
        }
        self.rms.push((block.iter().map(|x| x * x).sum::<f32>() / block.len() as f32).sqrt());
        self.samples += block.len();
        if (self.samples as f32) < WINDOW_SECS * rate as f32 {
            return false;
        }
        self.samples = 0;
        let mut v = std::mem::take(&mut self.rms);
        v.sort_by(|a, b| a.total_cmp(b));
        let median = v[v.len() / 2].max(1e-6);
        let dba = 20.0 * median.log10() + SPL_OFFSET;
        self.last_dba = Some(dba);
        self.windows += 1;
        if dba >= NOISY_DBA {
            self.loud += 1;
            self.loud == WINDOWS
        } else {
            self.loud = 0;
            false
        }
    }

    /// Pendant une conversation, l'écoute change (traitement de la voix) : la mesure reprend de zéro.
    pub fn pause(&mut self) {
        self.rms.clear();
        self.samples = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amp_for(dba: f32) -> f32 {
        10f32.powf((dba - SPL_OFFSET) / 20.0)
    }

    #[test]
    fn five_minutes_of_noise_trigger_once() {
        let mut a = Ambient::default();
        let block = vec![amp_for(60.0); 1600];
        let mut fired = 0;
        for _ in 0..(10 * 10 * 40) {
            if a.feed(&block, 16_000) {
                fired += 1;
            }
        }
        assert_eq!(fired, 1, "une seule fois après 5 min, pas à chaque fenêtre");
    }

    #[test]
    fn voice_bursts_in_a_quiet_room_do_not_count() {
        let mut a = Ambient::default();
        let (quiet, voice) = (vec![amp_for(35.0); 1600], vec![amp_for(70.0); 1600]);
        for i in 0..(10 * 10 * 40) {
            // un bloc sur trois de voix forte : la médiane reste celle de la pièce
            assert!(!a.feed(if i % 3 == 0 { &voice } else { &quiet }, 16_000));
        }
        assert!(a.last_dba.unwrap() < NOISY_DBA);
    }
}
