//! Mesures de l'écoute pour Alfred Medic : des chiffres seulement, jamais ce qui a été dit.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

#[derive(Debug, Default)]
pub struct VoiceStats {
    /// Extracteur de voix actif (« VoxLock », « GTCRN ») ou vide.
    pub tse: Mutex<&'static str>,
    /// Temps de calcul de l'extracteur par seconde de son (millièmes) : 600 = 60 % d'un cœur.
    tse_load: AtomicU32,
    /// Phrases vérifiées par l'empreinte vocale, et refusées (autre voix).
    pub checked: AtomicU64,
    pub rejected: AtomicU64,
    /// Somme des scores acceptés et refusés (en millièmes), pour les moyennes.
    accepted_sum: AtomicU64,
    rejected_sum: AtomicU64,
    /// Moteur de transcription actif.
    pub engine: Mutex<&'static str>,
    /// Annulation de l'écho du Mac au repos : état et atténuation mesurée (dixièmes de dB).
    pub aec: Mutex<&'static str>,
    erle: AtomicU32,
}

impl VoiceStats {
    /// Un passage de l'extracteur : `spent` de calcul pour `audio` de son.
    pub fn tse(&self, spent: Duration, audio: Duration) {
        let load = (spent.as_secs_f32() / audio.as_secs_f32().max(1e-3) * 1000.0) as u32;
        // moyenne glissante
        let old = self.tse_load.load(Ordering::Relaxed);
        self.tse_load.store(if old == 0 { load } else { (old * 9 + load) / 10 }, Ordering::Relaxed);
    }

    /// État de l'annulation d'écho du Mac, et son atténuation si elle est connue.
    pub fn echo(&self, state: crate::echo::State, erle: Option<f32>) {
        *self.aec.lock().unwrap() = state.label();
        if let Some(db) = erle {
            self.erle.store((db.max(0.0) * 10.0) as u32, Ordering::Relaxed);
        }
    }

    /// Atténuation de l'écho du Mac (dB), une fois mesurée.
    pub fn erle(&self) -> Option<f32> {
        let v = self.erle.load(Ordering::Relaxed);
        (v > 0).then_some(v as f32 / 10.0)
    }

    /// Part d'un cœur prise par l'extracteur (0 à 1).
    pub fn tse_load(&self) -> f32 {
        self.tse_load.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// Une vérification d'empreinte ; le score est décalé de façon à rester positif dans la somme.
    pub fn verdict(&self, ok: bool, score: f32) {
        self.checked.fetch_add(1, Ordering::Relaxed);
        let s = ((score + 10.0).max(0.0) * 1000.0) as u64;
        if ok {
            self.accepted_sum.fetch_add(s, Ordering::Relaxed);
        } else {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            self.rejected_sum.fetch_add(s, Ordering::Relaxed);
        }
    }

    /// Scores moyens (accepté, refusé), s'il y en a.
    pub fn means(&self) -> (Option<f32>, Option<f32>) {
        let (n, r) = (self.checked.load(Ordering::Relaxed), self.rejected.load(Ordering::Relaxed));
        let mean = |sum: u64, k: u64| (k > 0).then(|| sum as f32 / k as f32 / 1000.0 - 10.0);
        (mean(self.accepted_sum.load(Ordering::Relaxed), n - r), mean(self.rejected_sum.load(Ordering::Relaxed), r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn means_and_load() {
        let s = VoiceStats::default();
        assert_eq!(s.means(), (None, None));
        s.verdict(true, 3.0);
        s.verdict(true, 2.0);
        s.verdict(false, -1.0);
        let (a, r) = s.means();
        assert!((a.unwrap() - 2.5).abs() < 0.01 && (r.unwrap() + 1.0).abs() < 0.01);
        s.tse(Duration::from_millis(96), Duration::from_millis(160));
        assert!((s.tse_load() - 0.6).abs() < 0.01);
    }
}
