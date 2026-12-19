//! Son du système (référence de l'annulation d'écho : tap Core Audio ou ScreenCaptureKit) et extraction de la
//! voix (VoxLock, GTCRN).

use std::time::Duration;

use crate::audio::RATE;
use crate::{Error, Result};

/// Son passé à l'extracteur de voix à la fois (160 ms : ≈ 60 % d'un cœur, contre 72 % à 80 ms).
const ISO_BLOCK: usize = 2_560;

/// Source du son du système (macOS).
#[cfg(target_os = "macos")]
enum Source {
    /// Tap Core Audio (macOS 14.2+) : mono à sa propre fréquence, ramené à 16 kHz par [`SystemCapture::pump`].
    Tap(crate::audio::tap::SystemTap),
    /// ScreenCaptureKit (avant 14.2) : déjà à 16 kHz dans la référence.
    Sck(#[allow(dead_code, reason = "gardé vivant : la capture s'arrête quand il est lâché")] crate::echo::SystemAudio),
}

/// Capture du son du système (référence de l'annulation d'écho) : lancée en fond hors casque, arrêtée au casque ;
/// sans autorisation, nouvel essai toutes les minutes. Le tap suit la sortie par défaut : relancé si elle change.
#[derive(Default)]
pub(super) struct SystemCapture {
    pub(super) reference: crate::echo::Reference,
    #[cfg(target_os = "macos")]
    live: Option<Source>,
    #[cfg(target_os = "macos")]
    starting: Option<tokio::task::JoinHandle<Result<Source>>>,
    next_try: Option<std::time::Instant>,
    /// Rééchantillonnage du tap, une voie après l'autre (gauche, droite) : même état de départ, mêmes longueurs.
    resampler: Option<[crate::audio::StreamResampler; 2]>,
    scratch: Vec<f32>,
    /// Voies séparées avant rééchantillonnage.
    split: [Vec<f32>; 2],
    zeros: crate::audio::tap::ZeroWatch,
    route: u64,
    /// Échantillons trouvés dans le tampon du tap à la dernière lecture (son de la fréquence du tap).
    ring_depth: usize,
}

impl SystemCapture {
    /// La capture voulue (`want`) : lancée ou arrêtée.
    pub(super) fn update(&mut self, want: bool) {
        #[cfg(target_os = "macos")]
        {
            if !want {
                if self.live.take().is_some() {
                    tracing::info!("son du système : capture arrêtée (casque)");
                }
                return;
            }
            let route = crate::headset::route_generation();
            if route != self.route {
                self.route = route;
                if matches!(self.live, Some(Source::Tap(_))) {
                    tracing::info!("son du système : sortie changée, tap relancé");
                    self.live = None;
                    self.next_try = None;
                }
            }
            if self.live.is_some() {
                return;
            }
            if let Some(h) = self.starting.take_if(|h| h.is_finished()) {
                match futures_util::FutureExt::now_or_never(h) {
                    Some(Ok(Ok(src))) => {
                        match &src {
                            Source::Tap(t) => {
                                tracing::info!(hz = t.rate, voies = t.channels, separees = t.planar, "son du système : tap Core Audio (annulation d'écho du Mac au repos)");
                                self.resampler = Some([crate::audio::StreamResampler::new(t.rate, RATE), crate::audio::StreamResampler::new(t.rate, RATE)]);
                            }
                            Source::Sck(_) => tracing::info!("son du système : ScreenCaptureKit (macOS antérieur à 14.2)"),
                        }
                        self.live = Some(src);
                    }
                    Some(Ok(Err(e))) => {
                        tracing::warn!(erreur = %e, "son du système indisponible : pas d'annulation d'écho au repos");
                        self.next_try = Some(std::time::Instant::now() + Duration::from_secs(60));
                    }
                    _ => {}
                }
                return;
            }
            if self.starting.is_none() && self.next_try.is_none_or(|t| std::time::Instant::now() >= t) {
                let reference = self.reference.clone();
                reference.lock().unwrap().clear();
                self.starting = Some(tokio::task::spawn_blocking(move || {
                    if crate::audio::tap::supported() {
                        crate::audio::tap::SystemTap::start().map(Source::Tap)
                    } else {
                        crate::echo::SystemAudio::start(reference).map(Source::Sck)
                    }
                }));
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (want, self.next_try, self.route);
    }

    /// Le son du tap reçu depuis le dernier bloc, ramené à 16 kHz dans la référence. `playing` : la voix d'Alfred
    /// sort du haut-parleur (sert à repérer un tap muet faute d'autorisation).
    pub(super) fn pump(&mut self, playing: bool) {
        #[cfg(target_os = "macos")]
        if let Some(Source::Tap(t)) = self.live.as_mut() {
            self.scratch.clear();
            // trames stéréo (deux échantillons chacune)
            self.ring_depth = t.read(&mut self.scratch) / 2;
            if self.ring_depth == 0 {
                return;
            }
            let peak = self.scratch.iter().fold(0f32, |m, x| m.max(x.abs()));
            // stéréo entrelacée : chaque voie rééchantillonnée à part
            for (c, v) in self.split.iter_mut().enumerate() {
                v.clear();
                v.extend(self.scratch.iter().skip(c).step_by(2));
            }
            let [l, r] = match self.resampler.as_mut() {
                Some([a, b]) => [a.process(&self.split[0]), b.process(&self.split[1])],
                None => self.split.clone(),
            };
            if self.zeros.feed(peak, l.len(), playing) == crate::audio::tap::Permission::Missing {
                // un seul avertissement par démarrage d'Alfred suffit au journal ; Alfred Medic le montre en continu
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| tracing::warn!("tap du son du système : que des zéros pendant qu'Alfred parlait, autorisation « Enregistrement de l'audio du système » requise"));
            }
            let mut q = self.reference.lock().unwrap();
            q.extend(l.into_iter().zip(r).map(|(a, b)| [a, b]));
            if q.len() > RATE as usize * 2 {
                let drop = q.len() - RATE as usize;
                q.drain(..drop);
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (playing, &self.resampler, &self.scratch, &self.split, &self.zeros);
    }

    /// Tampon du tap : (échantillons à la dernière lecture, jetés depuis le démarrage).
    pub(super) fn ring(&self) -> (usize, u64) {
        #[cfg(target_os = "macos")]
        if let Some(Source::Tap(t)) = self.live.as_ref() {
            return (self.ring_depth, t.dropped());
        }
        (0, 0)
    }

    pub(super) fn live(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.live.is_some();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// État pour Alfred Medic.
    pub(super) fn label(&self, headset: bool) -> &'static str {
        if headset {
            return "coupé (casque)";
        }
        #[cfg(target_os = "macos")]
        {
            match &self.live {
                Some(Source::Tap(_)) => match self.zeros.state {
                    crate::audio::tap::Permission::Missing => "autorisation requise (Réglages Système › Confidentialité › Enregistrement de l'audio du système : Alfred)",
                    _ => "tap Core Audio actif",
                },
                Some(Source::Sck(_)) => "ScreenCaptureKit (macOS antérieur à 14.2)",
                None if self.starting.is_some() => "démarrage",
                None => "indisponible",
            }
        }
        #[cfg(not(target_os = "macos"))]
        "indisponible"
    }
}

/// Extracteur de voix de l'écoute : créé quand le bouclier s'allume (VoxLock avec l'échantillon de Monsieur,
/// sinon GTCRN), libéré quand il s'éteint.
#[derive(Default)]
pub(super) struct Isolation {
    iso: Option<crate::tse::Isolator>,
    /// Ce que l'extracteur actuel (ou en préparation) sert : 0 pour GTCRN, sinon la taille de l'échantillon.
    key: Option<usize>,
    loading: Option<tokio::task::JoinHandle<Result<crate::tse::Isolator>>>,
    pending: Vec<f32>,
    /// Au repos, l'extracteur est laissé de côté (voir [`Isolation::idle`]) : à la reprise, il repart d'un état propre.
    idle: bool,
}

impl Isolation {
    /// L'extracteur voulu maintenant, préparé en fond s'il manque (téléchargement compris).
    pub(super) fn update(&mut self, on: bool, sample: Option<Vec<f32>>, stats: &crate::stats::VoiceStats) {
        let want = on.then(|| sample.as_ref().map_or(0, Vec::len));
        if want != self.key {
            self.key = want;
            self.iso = None;
            self.pending.clear();
            *stats.tse.lock().unwrap() = "";
            if let Some(h) = self.loading.take() {
                h.abort();
            }
            if want.is_some() {
                self.loading = Some(tokio::spawn(async move {
                    match sample {
                        Some(pcm) => {
                            let dir = crate::models::ensure_voxlock().await?;
                            tokio::task::spawn_blocking(move || crate::tse::Isolator::voxlock(&dir, &pcm)).await.map_err(|e| Error::Model(e.to_string()))?
                        }
                        None => {
                            let path = crate::models::ensure(crate::models::GTCRN).await?;
                            tokio::task::spawn_blocking(move || crate::tse::Isolator::gtcrn(&path)).await.map_err(|e| Error::Model(e.to_string()))?
                        }
                    }
                }));
            }
        }
        if self.loading.as_ref().is_some_and(|h| h.is_finished()) {
            let h = self.loading.take().unwrap();
            match futures_util::FutureExt::now_or_never(h) {
                Some(Ok(Ok(iso))) => {
                    tracing::info!(extracteur = iso.kind, "extraction de la voix active");
                    *stats.tse.lock().unwrap() = iso.kind;
                    self.iso = Some(iso);
                }
                Some(Ok(Err(e))) => tracing::warn!(erreur = %e, "extraction de la voix indisponible"),
                _ => {}
            }
        }
    }

    /// L'extracteur est-il entre le micro et la détection de voix / Parakeet (conversation, bouclier allumé) ?
    pub(super) fn active(&self) -> bool {
        self.iso.is_some() && !self.idle
    }

    /// Au repos (pas de conversation) : le bloc après annulation d'écho passe tel quel, sans découpage de 160 ms ni
    /// calcul. Silero, le détecteur du mot, l'empreinte et Parakeet lisent tous le son brut au repos ; VoxLock y
    /// bloquait la boucle ≈ 100 ms par bloc (retard du micro au-delà de 160 ms, secondes écartées par l'annulation
    /// d'écho) et ≈ 60 % d'un cœur pour rien. L'extracteur reste chargé pour la conversation.
    pub(super) fn idle(&mut self, block: Vec<f32>) -> (Vec<f32>, Vec<f32>) {
        if !self.idle {
            self.idle = true;
            self.pending.clear();
        }
        (block.clone(), block)
    }

    /// Un bloc du micro : `None` tant que le bloc de l'extracteur n'est pas plein ; sinon (son nettoyé, son brut).
    /// Sans extracteur : le bloc tel quel, deux fois.
    pub(super) fn feed(&mut self, block: Vec<f32>, stats: &crate::stats::VoiceStats) -> Option<(Vec<f32>, Vec<f32>)> {
        let Some(iso) = self.iso.as_ref() else { return Some((block.clone(), block)) };
        if self.idle {
            self.idle = false;
            iso.reset();
        }
        self.pending.extend_from_slice(&block);
        if self.pending.len() < ISO_BLOCK {
            return None;
        }
        let raw = std::mem::take(&mut self.pending);
        let t = std::time::Instant::now();
        let clean = iso.process(&raw);
        stats.tse(t.elapsed(), Duration::from_secs_f32(raw.len() as f32 / RATE as f32));
        Some((clean, raw))
    }
}
