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
    /// Source du son du système : tap Core Audio, ScreenCaptureKit, casque, autorisation requise…
    pub tap: Mutex<&'static str>,
    /// Derniers scores du réveil (`WakeFusion`) : voix, mot (DTW), décision.
    pub wake: Mutex<Option<WakeScores>>,
    /// Bouclier open space (VoxLock) : forcé, auto-actif, veille.
    pub shield: Mutex<&'static str>,
    /// Fin de parole → phrase envoyée au noyau (ms) : dernière, moyenne glissante, et dont pause de fin de tour.
    latency_last: AtomicU32,
    latency_avg: AtomicU32,
    pause_last: AtomicU32,
}

/// Les deux branches du réveil à un instant donné (chiffres seulement).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WakeScores {
    pub bio: Option<f32>,
    pub bio_threshold: Option<f32>,
    pub dtw: Option<f32>,
    pub decision: &'static str,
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

    /// Une phrase envoyée au noyau : `total` depuis la fin de la parole, dont `pause` de silence de fin de tour.
    pub fn sent(&self, total: Duration, pause: Duration) {
        let ms = total.as_millis().min(u32::MAX as u128) as u32;
        self.latency_last.store(ms, Ordering::Relaxed);
        self.pause_last.store(pause.as_millis().min(u32::MAX as u128) as u32, Ordering::Relaxed);
        let old = self.latency_avg.load(Ordering::Relaxed);
        self.latency_avg.store(if old == 0 { ms } else { (old * 4 + ms) / 5 }, Ordering::Relaxed);
    }

    /// Latence (dernière, moyenne, pause de la dernière), en ms, s'il y a eu une phrase.
    pub fn latency(&self) -> Option<(u32, u32, u32)> {
        let last = self.latency_last.load(Ordering::Relaxed);
        (last > 0).then(|| (last, self.latency_avg.load(Ordering::Relaxed), self.pause_last.load(Ordering::Relaxed)))
    }

    /// Ligne « Écoute » d'Alfred Medic (des chiffres et des états, jamais ce qui a été dit).
    pub fn listening_summary(&self) -> String {
        let f = |v: Option<f32>| v.map_or("—".to_string(), |x| format!("{x:.2}"));
        let tap = *self.tap.lock().unwrap();
        let aec = *self.aec.lock().unwrap();
        let aec = match self.erle() {
            Some(db) => format!("annulation d'écho {aec}, {db:.0} dB retirés"),
            None => format!("annulation d'écho {aec}"),
        };
        let wake = match *self.wake.lock().unwrap() {
            Some(w) => format!("réveil : voix {} / seuil {} · mot {} → {}", f(w.bio), f(w.bio_threshold), f(w.dtw), w.decision),
            None => "réveil : pas encore de « Alfred »".to_string(),
        };
        let shield = match (*self.shield.lock().unwrap(), *self.tse.lock().unwrap()) {
            (s, "") => format!("VoxLock {s}"),
            (s, kind) => format!("VoxLock {s} ({kind}, {:.0} % d'un cœur)", self.tse_load() * 100.0),
        };
        let lat = match self.latency() {
            Some((last, avg, pause)) => format!("latence fin de parole → noyau {last} ms (moyenne {avg} ms, dont pause {pause} ms)"),
            None => "latence : pas encore de phrase".to_string(),
        };
        format!("son du système : {tap} · {aec} · {wake} · {shield} · {lat}")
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
        assert_eq!(s.latency(), None);
        s.sent(Duration::from_millis(400), Duration::from_millis(224));
        s.sent(Duration::from_millis(300), Duration::from_millis(224));
        assert_eq!(s.latency(), Some((300, 380, 224)));
        *s.tap.lock().unwrap() = "tap Core Audio actif";
        *s.wake.lock().unwrap() = Some(WakeScores { bio: Some(7.6), bio_threshold: Some(0.92), dtw: Some(0.14), decision: "voix nette" });
        let line = s.listening_summary();
        assert!(line.contains("tap Core Audio actif") && line.contains("voix 7.60") && line.contains("voix nette") && line.contains("300 ms"), "{line}");
    }
}
