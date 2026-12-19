//! Avis de Parakeet sur le mot « Alfred », hors de la boucle du micro : file d'attente, fenêtre du mot, essai
//! VoxLock après un refus et capture de diagnostic.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use super::{EngineLoader, transcribe_part_bg};
use crate::audio::RATE;
use crate::text::wake_request;

/// Fenêtre envoyée à Parakeet autour du meilleur pas DTW : marge avant et après, et durée d'« Alfred » avant le pas.
pub(super) const WORD_MARGIN: usize = RATE as usize * 2 / 5;
pub(super) const WORD_SPAN: usize = RATE as usize * 9 / 10;

/// La fenêtre du mot dans le son brut récent : de `end - WORD_SPAN - WORD_MARGIN` à `end + WORD_MARGIN` (positions
/// absolues ; `total` : position de la fin de `recent`). `None` si la marge d'après n'est pas encore arrivée ou si
/// le début est déjà sorti de `recent`.
pub(super) fn word_window(recent: &[f32], total: u64, end: u64) -> Option<Vec<f32>> {
    let stop = end + WORD_MARGIN as u64;
    if total < stop {
        return None;
    }
    let first = total - recent.len() as u64;
    let start = end.saturating_sub((WORD_SPAN + WORD_MARGIN) as u64);
    if start < first {
        return None;
    }
    Some(recent[(start - first) as usize..(stop - first) as usize].to_vec())
}

/// Avis de Parakeet sur un texte transcrit : « Alfred » (ou une des rares graphies admises), ou rien.
fn lexical_of(text: &str) -> crate::fusion::Lexical {
    use crate::fusion::Lexical;
    if wake_request(text).is_some() { Lexical::Heard } else { Lexical::Missed }
}

/// Avis de Parakeet demandé au fil du réveil : le son, et le moteur (ou de quoi le charger s'il a été libéré).
struct LexJob {
    id: u64,
    pcm: Vec<f32>,
    engine: Option<crate::asr::Engine>,
    load: EngineLoader,
    /// Capture de diagnostic : micro avant annulation et référence du tap, sur le même intervalle que `pcm`.
    debug: Option<(Vec<f32>, Vec<f32>)>,
    /// Échantillon de la voix de Monsieur pour l'essai VoxLock après un refus (voir
    /// [`crate::fusion::voxlock_retry`]) ; `None` : pas d'essai.
    isolate: Option<Arc<Vec<f32>>>,
}

/// VoxLock de la tâche de Parakeet : chargé au premier essai, gardé tant que l'échantillon est le même (taille),
/// jamais appelé au fil du micro.
type LexVox = Option<(usize, crate::tse::Isolator)>;

/// L'extrait refusé passé par VoxLock (voix de Monsieur seule), relevé et retranscrit : (texte, avis). Hors de la
/// boucle du micro ; le modèle est rendu dans `vox`.
async fn voxlock_retry(vox: &mut LexVox, sample: Arc<Vec<f32>>, pcm: &[f32], engine: crate::asr::Engine) -> Option<(String, crate::fusion::Lexical)> {
    if vox.as_ref().is_none_or(|(n, _)| *n != sample.len()) {
        *vox = None;
        let dir = match crate::models::ensure_voxlock().await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(erreur = %e, "VoxLock du réveil indisponible");
                return None;
            }
        };
        let s = sample.clone();
        match tokio::task::spawn_blocking(move || crate::tse::Isolator::voxlock(&dir, &s)).await {
            Ok(Ok(iso)) => *vox = Some((sample.len(), iso)),
            Ok(Err(e)) => {
                tracing::warn!(erreur = %e, "VoxLock du réveil indisponible");
                return None;
            }
            Err(_) => return None,
        }
    }
    let (n, iso) = vox.take()?;
    let clip = pcm.to_vec();
    // un extrait entier, d'un état vierge ; 0,1 s de silence en fin pousse le retard du modèle (≈ 24 ms)
    let (iso, clean) = tokio::task::spawn_blocking(move || {
        iso.reset();
        let mut out = iso.process(&clip);
        out.extend(iso.process(&vec![0.0; RATE as usize / 10]));
        (iso, out)
    })
    .await
    .ok()?;
    *vox = Some((n, iso));
    let (clean, _) = crate::wakeclip::level_for_asr(&clean);
    let text = transcribe_part_bg(engine, clean).await.unwrap_or_default();
    let lexical = lexical_of(&text);
    Some((text, lexical))
}

/// Ce que Parakeet a reçu : RMS, crête, durée (ms) et gain appliqué (voir [`crate::wakeclip`]).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct LexInput {
    pub(super) rms: f32,
    pub(super) peak: f32,
    pub(super) ms: u32,
    pub(super) gain: f32,
}

/// Horodatage UTC lisible et triable pour les fichiers de diagnostic : `2026-12-16T11-23-22.862`.
fn file_stamp() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let (secs, ms) = (d.as_secs() as i64, d.subsec_millis());
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // jours depuis 1970 → date civile (algorithme de H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}-{:02}-{:02}.{ms:03}", rem / 3600, rem / 60 % 60, rem % 60)
}

/// Le même intervalle que la fenêtre du mot dans la capture de diagnostic : `end` (position dans le son brut,
/// comme `raw_total`) et `len` échantillons. `lag` : son sorti de l'annuleur mais pas encore de l'extraction de voix.
/// La phrase `rec` (finie à la position `end` du son brut) dans la sortie douce, ou `rec` elle-même si la sortie
/// douce ne la couvre plus en entier.
pub(super) fn gentle_phrase(gentle: &[f32], gentle_total: u64, raw_total: u64, end: u64, rec: &[f32]) -> Vec<f32> {
    let soft = aligned(gentle, gentle_total, raw_total, end, rec.len());
    if soft.len() == rec.len() { soft } else { rec.to_vec() }
}

pub(super) fn debug_clip(trace: &(Vec<f32>, Vec<f32>), trace_total: u64, raw_total: u64, end: u64, len: usize) -> (Vec<f32>, Vec<f32>) {
    (aligned(&trace.0, trace_total, raw_total, end, len), aligned(&trace.1, trace_total, raw_total, end, len))
}

/// Avis rendu : verdict, texte brut, durée du calcul et du son, et le moteur s'il a fallu le charger.
pub(super) struct LexDone {
    pub(super) id: u64,
    pub(super) lexical: crate::fusion::Lexical,
    pub(super) text: String,
    pub(super) input: LexInput,
    pub(super) ms: u64,
    pub(super) secs: f32,
    pub(super) loaded: Option<crate::asr::Engine>,
}

/// Phrase close qui attend l'avis de Parakeet pour être transmise.
pub(super) struct Held {
    pub(super) rec: Vec<f32>,
    pub(super) ended: std::time::Instant,
    pub(super) pause: Duration,
    /// Position de sa fin dans le son brut (pour retrouver la phrase dans la sortie douce).
    pub(super) end: u64,
}

/// Les `len` échantillons d'un tampon `buf` (sa fin à la position `buf_total` de son propre flux) qui finissent à la
/// position `end` du son brut (dont la fin est à `raw_total`) : la sortie douce de l'annulation d'écho et la capture
/// de diagnostic sortent de l'annuleur, le son brut après l'extraction de voix (décalage `lag`).
pub(super) fn aligned(buf: &[f32], buf_total: u64, raw_total: u64, end: u64, len: usize) -> Vec<f32> {
    let lag = buf_total.saturating_sub(raw_total);
    let first = buf_total - buf.len() as u64;
    let stop = (end + lag).min(buf_total);
    let start = stop.saturating_sub(len as u64).max(first);
    buf[(start - first) as usize..(stop.max(start) - first) as usize].to_vec()
}

/// Avis attendu : la phrase concernée, les entrées de la fusion, et la phrase close si elle attend.
pub(super) struct Pending {
    pub(super) id: u64,
    pub(super) phrase: u64,
    pub(super) inputs: crate::fusion::WakeInputs,
    pub(super) held: Option<Held>,
    /// Seconde écoute (la phrase entière) : son refus est définitif.
    pub(super) second: bool,
}

/// Parakeet pour le réveil, hors de la boucle du micro : une tâche dédiée, un avis à la fois (canal borné à un),
/// un seul en réserve. La boucle (et l'annulation d'écho) ne l'attend jamais : un avis bloquait le micro 0,2 à 1,5 s
/// (732 ms le 16/12 à 07:55:51), assez pour décaler la référence de l'annulation d'écho.
pub(super) struct LexicalQueue {
    tx: mpsc::Sender<LexJob>,
    rx: mpsc::UnboundedReceiver<LexDone>,
    in_flight: Option<Pending>,
    queued: Option<(Pending, LexJob)>,
    next_id: u64,
    /// Échantillon de la voix de Monsieur (au moins 3 s), pour l'essai VoxLock ; `None` sans échantillon.
    pub(super) sample: Option<Arc<Vec<f32>>>,
}

impl LexicalQueue {
    pub(super) fn start() -> Self {
        let (tx, mut jobs) = mpsc::channel::<LexJob>(1);
        let (done, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut vox: LexVox = None;
            while let Some(job) = jobs.recv().await {
                let t = std::time::Instant::now();
                let secs = job.pcm.len() as f32 / RATE as f32;
                let (engine, loaded) = match job.engine {
                    Some(e) => (Some(e), None),
                    None => {
                        let load = job.load;
                        match tokio::task::spawn_blocking(move || load()).await {
                            Ok(Ok(e)) => (Some(e.clone()), Some(e)),
                            _ => (None, None),
                        }
                    }
                };
                // voix faible après l'annulation d'écho : niveau relevé (jamais un passage sans voix)
                let (pcm, gain) = crate::wakeclip::level_for_asr(&job.pcm);
                let (rms, peak) = crate::wakeclip::stats(&pcm);
                let input = LexInput { rms, peak, ms: (pcm.len() as u64 * 1000 / RATE as u64) as u32, gain };
                if let Some((mic, tap)) = job.debug {
                    let given = pcm.clone();
                    tokio::task::spawn_blocking(move || {
                        if let Err(e) = crate::wakeclip::dump(std::path::Path::new(crate::wakeclip::DIR), &file_stamp(), &mic, &tap, &given) {
                            tracing::warn!(erreur = %e, "capture de diagnostic du réveil");
                        }
                    });
                }
                let text = match engine.clone() {
                    Some(e) => transcribe_part_bg(e, pcm).await.unwrap_or_default(),
                    None => String::new(),
                };
                let mut lexical = lexical_of(&text);
                let mut text = text;
                // refus pendant une vidéo, voix et mot de Monsieur : VoxLock sur le même extrait, puis Parakeet
                if lexical != crate::fusion::Lexical::Heard
                    && let (Some(sample), Some(e)) = (job.isolate, engine)
                {
                    let v = std::time::Instant::now();
                    if let Some((again, heard)) = voxlock_retry(&mut vox, sample, &job.pcm, e).await {
                        tracing::info!(texte_avant_car = text.chars().count(), texte_car = again.chars().count(), ms = v.elapsed().as_millis() as u64, entendu = heard == crate::fusion::Lexical::Heard, "mot « Alfred » : essai VoxLock après un refus");
                        if heard == crate::fusion::Lexical::Heard {
                            (text, lexical) = (again, heard);
                        }
                    }
                }
                if done.send(LexDone { id: job.id, lexical, text, input, ms: t.elapsed().as_millis() as u64, secs, loaded }).is_err() {
                    break;
                }
            }
        });
        Self { tx, rx, in_flight: None, queued: None, next_id: 0, sample: None }
    }

    /// Demande un avis ; s'il y en a déjà un en cours, celui-ci attend (et remplace la réserve).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn submit(&mut self, phrase: u64, inputs: crate::fusion::WakeInputs, pcm: Vec<f32>, held: Option<Held>, engine: Option<crate::asr::Engine>, load: EngineLoader, debug: Option<(Vec<f32>, Vec<f32>)>) {
        self.send(Pending { id: 0, phrase, inputs, held, second: false }, pcm, engine, load, debug);
    }

    /// Seconde écoute de la phrase entière (voir [`crate::fusion::second_chance`]).
    pub(super) fn submit_second(&mut self, phrase: u64, inputs: crate::fusion::WakeInputs, pcm: Vec<f32>, held: Option<Held>, engine: Option<crate::asr::Engine>, load: EngineLoader) {
        tracing::info!(phrase_s = format!("{:.1}", pcm.len() as f32 / RATE as f32), "mot « Alfred » : seconde écoute de la phrase entière");
        self.send(Pending { id: 0, phrase, inputs, held, second: true }, pcm, engine, load, None);
    }

    fn send(&mut self, mut pending: Pending, pcm: Vec<f32>, engine: Option<crate::asr::Engine>, load: EngineLoader, debug: Option<(Vec<f32>, Vec<f32>)>) {
        self.next_id += 1;
        let id = self.next_id;
        pending.id = id;
        let isolate = self.sample.clone().filter(|_| crate::fusion::voxlock_retry(&pending.inputs));
        let job = LexJob { id, pcm, engine, load, debug, isolate };
        if self.in_flight.is_none() {
            if self.tx.try_send(job).is_ok() {
                self.in_flight = Some(pending);
            }
        } else {
            self.queued = Some((pending, job));
        }
    }

    /// Un avis est-il attendu pour un pic de cette phrase (pas encore close) ?
    pub(super) fn waiting_for(&self, phrase: u64) -> bool {
        let open = |p: &Pending| p.phrase == phrase && p.held.is_none();
        self.in_flight.as_ref().is_some_and(open) || self.queued.as_ref().is_some_and(|(p, _)| open(p))
    }

    /// La phrase close attend l'avis de son pic (voir [`LexicalQueue::waiting_for`]).
    pub(super) fn hold(&mut self, phrase: u64, held: Held) {
        let open = |p: &Pending| p.phrase == phrase && p.held.is_none();
        if let Some(p) = self.in_flight.as_mut().filter(|p| open(p)) {
            p.held = Some(held);
        } else if let Some((p, _)) = self.queued.as_mut().filter(|(p, _)| open(p)) {
            p.held = Some(held);
        }
    }

    /// L'avis rendu, s'il y en a un (jamais d'attente) ; la réserve part aussitôt.
    pub(super) fn poll(&mut self) -> Option<(Pending, LexDone)> {
        let done = self.rx.try_recv().ok()?;
        let pending = self.in_flight.take().filter(|p| p.id == done.id);
        if let Some((p, job)) = self.queued.take()
            && self.tx.try_send(job).is_ok()
        {
            self.in_flight = Some(p);
        }
        pending.map(|p| (p, done))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La sortie douce sort de l'annuleur avant l'extraction de voix (décalage de 2 560 échantillons après une
    /// conversation) : la phrase retrouvée est bien la même, sinon la phrase elle-même.
    #[test]
    pub(super) fn gentle_output_is_found_at_the_same_place_as_the_raw_sound() {
        let gentle: Vec<f32> = (0..10_000).map(|i| i as f32).collect();
        let lag = 2_560u64;
        let (gentle_total, raw_total) = (10_000u64, 10_000 - lag);
        // son brut de position p = sortie douce de position p + lag
        let rec: Vec<f32> = (0..1_000).map(|i| -(i as f32)).collect();
        let soft = super::gentle_phrase(&gentle, gentle_total, raw_total, raw_total, &rec);
        assert_eq!(soft.len(), 1_000);
        assert_eq!(soft[0], (raw_total - 1_000 + lag) as f32);
        assert_eq!(*soft.last().unwrap(), (raw_total - 1 + lag) as f32);
        // phrase plus longue que la sortie douce gardée : la phrase elle-même
        let long = vec![0.5f32; 20_000];
        assert_eq!(super::gentle_phrase(&gentle, gentle_total, raw_total, raw_total, &long), long);
        // fenêtre du mot : la sortie douce finit à la position `raw_total` du son brut
        assert_eq!(super::aligned(&gentle, gentle_total, raw_total, raw_total - 100, 10)[9], (raw_total - 101 + lag) as f32);
    }

    #[test]
    pub(super) fn parakeet_hears_the_whole_word_with_margins() {
        // 4 s gardées, de 10 s à 14 s d'écoute ; meilleur pas DTW à 13,5 s
        let rate = RATE as u64;
        let recent: Vec<f32> = (0..4 * RATE as usize).map(|i| i as f32).collect();
        let end = 13 * rate + rate / 2;
        assert!(word_window(&recent, end + rate / 5, end).is_none(), "attend 0,4 s de son après le pas");
        let w = word_window(&recent, 14 * rate, end).unwrap();
        assert_eq!(w.len(), WORD_SPAN + 2 * WORD_MARGIN);
        assert_eq!(*w.last().unwrap() as u64 + 1, end - 10 * rate + WORD_MARGIN as u64);
        assert_eq!(w[0] as u64, end - 10 * rate - (WORD_SPAN + WORD_MARGIN) as u64);
        // début déjà sorti du son gardé
        assert!(word_window(&recent, 14 * rate, 10 * rate + rate / 2).is_none());
    }
}
