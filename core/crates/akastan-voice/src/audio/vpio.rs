//! Annulation d'écho d'Apple (unité « Voice Processing IO », celle de FaceTime) : micro et haut-parleur passent
//! par la même unité, qui retire du micro ce qui sort du haut-parleur. Alfred ne s'entend plus lui-même et
//! Monsieur peut lui couper la parole sans casque. Bibliothèque du système, aucun code ajouté au projet.
//!
//! Le haut-parleur ouvre l'unité ; le micro ([`super::Mic::open`]) s'y branche ensuite s'il la trouve active.
//!
//! Cycle de vie : au repos (écoute du mot « Alfred »), aucune unité de traitement de la voix n'existe ; le micro
//! ordinaire (AUHAL en entrée seule, par cpal) écoute sans toucher au son du Mac. L'unité est créée au début d'une
//! conversation et détruite dès la fin du son discret du départ (≈ 0,2 s ; 3 s après une annonce hors conversation)
//! (`Drop` : arrêt, désinitialisation, libération). Avec un casque, il n'y
//! a pas d'écho à retirer : la voix d'Alfred passe par une simple sortie par défaut, sans baisse du son des autres
//! apps et sans ouvrir le micro du casque (un casque Bluetooth resterait sinon en profil d'appel).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::render_callback::{self, data};
use coreaudio::audio_unit::{AudioUnit, Element, IOType, SampleFormat, Scope, StreamFormat};
use objc2_audio_toolbox::{AUVoiceIOOtherAudioDuckingConfiguration, AUVoiceIOOtherAudioDuckingLevel, kAUVoiceIOProperty_BypassVoiceProcessing, kAUVoiceIOProperty_OtherAudioDuckingConfiguration, kAudioOutputUnitProperty_EnableIO};
use tokio::sync::mpsc;

use super::{Buffer, RATE};
use crate::{Error, Result};

/// Fréquence côté application, la même à l'entrée et à la sortie (exigé par l'unité).
const UNIT_RATE: u32 = 48_000;

static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Traitement voulu (conversation ouverte ou Alfred qui parle) : le traitement d'Apple coûte ≈ 20 % d'un cœur,
/// il est court-circuité le reste du temps (l'écoute du mot « Alfred » n'en a pas besoin).
static WANT: AtomicBool = AtomicBool::new(false);
/// Depuis quand le traitement tourne (ms depuis 1970 ; 0 = arrêté).
static SINCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// L'unité tourne. Arrêtée hors conversation : tant qu'elle tourne, macOS baisse le son des autres apps (comme
/// pendant un appel FaceTime) ; l'écoute du mot « Alfred » passe alors par le micro ordinaire.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Après le dernier besoin, l'unité tourne encore un peu (pauses entre deux phrases d'Alfred).
const HOLD: std::time::Duration = std::time::Duration::from_secs(3);
/// Fin de conversation : maintien court, le temps que le son discret du départ finisse de sortir. Avec le maintien
/// de 3 s, le son de la vidéo restait baissé ≈ 3,2 s après le départ d'Alfred (17/12).
const QUICK_HOLD: std::time::Duration = std::time::Duration::from_millis(200);
/// Jusqu'à quand le maintien court vaut (ms depuis 1970 ; 0 = jamais) : 2 s après la fin de la conversation, puis
/// le maintien habituel revient (pauses d'une annonce d'Alfred hors conversation).
static QUICK_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const QUICK_WINDOW_MS: u64 = 2_000;

/// L'unité tourne (micro et haut-parleur passent par elle).
pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Demande (ou non) le traitement de la voix.
pub fn want(on: bool) {
    WANT.store(on, Ordering::Relaxed);
}

/// Fin de conversation (`true`) : l'unité s'arrête dès qu'Alfred se tait (voir [`QUICK_HOLD`]) ; `false` au
/// début d'une conversation.
pub fn release(on: bool) {
    QUICK_UNTIL.store(if on { now_ms() + QUICK_WINDOW_MS } else { 0 }, Ordering::Relaxed);
}

/// Maintien après le dernier besoin, selon l'instant `now` (ms) : court juste après une fin de conversation.
fn hold_at(now: u64) -> std::time::Duration {
    if now < QUICK_UNTIL.load(Ordering::Relaxed) { QUICK_HOLD } else { HOLD }
}

/// Dernier besoin du traitement (conversation, Alfred qui parle). Une fois l'unité arrêtée faute de besoin, il est
/// oublié : le maintien qui repasse de 0,2 s à 3 s à la fin de la fenêtre courte ne doit pas la rallumer (elle
/// revenait ≈ 2,7 s après le départ d'Alfred, recoupant le micro et rebaissant le son des autres apps, 18/12).
#[derive(Default)]
struct Need(Option<std::time::Instant>);

impl Need {
    fn mark(&mut self) {
        self.0 = Some(std::time::Instant::now());
    }

    /// L'unité doit-elle tourner, pour un maintien `hold` ?
    fn running(&self, hold: std::time::Duration) -> bool {
        self.0.is_some_and(|t| t.elapsed() < hold)
    }

    /// Unité arrêtée faute de besoin : seul un nouveau besoin la relancera.
    fn spent(&mut self) {
        self.0 = None;
    }
}

/// L'écho est réellement retiré : traitement actif depuis au moins une seconde (le temps qu'il s'adapte).
pub fn cancelling() -> bool {
    let since = SINCE.load(Ordering::Relaxed);
    ACTIVE.load(Ordering::Relaxed) && since > 0 && now_ms().saturating_sub(since) >= 1500
}
static MIC: Mutex<Option<mpsc::UnboundedSender<Vec<f32>>>> = Mutex::new(None);

/// L'annulation d'écho est en service.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Branche (ou débranche) le micro sur l'unité.
pub fn attach_mic(tx: Option<mpsc::UnboundedSender<Vec<f32>>>) {
    *MIC.lock().unwrap() = tx;
}

fn mono_f32(rate: u32) -> StreamFormat {
    StreamFormat { sample_rate: rate as f64, sample_format: SampleFormat::F32, flags: LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED | LinearPcmFlags::IS_NON_INTERLEAVED, channels: 1 }
}

/// Recopie le tampon de la voix d'Alfred vers la sortie (fil temps réel : jamais d'attente sur un verrou).
fn set_render(unit: &mut AudioUnit, buf: Buffer) -> std::result::Result<(), coreaudio::Error> {
    type Args = render_callback::Args<data::NonInterleaved<f32>>;
    unit.set_render_callback(move |args: Args| {
        let mut data = args.data;
        let Ok(mut q) = buf.samples.try_lock() else {
            for ch in data.channels_mut() {
                ch.fill(0.0);
            }
            return Ok(());
        };
        let mut peak = 0.0f32;
        for ch in data.channels_mut() {
            for s in ch.iter_mut() {
                let v = q.pop_front().unwrap_or(0.0);
                peak = peak.max(v.abs());
                *s = v;
            }
        }
        buf.level.store((peak * 1000.0) as u32, Ordering::Relaxed);
        Ok(())
    })
}

/// Sortie simple (sortie par défaut du Mac, qu'elle suit quand elle change), sans micro ni traitement : avec un
/// casque, ou quand l'unité de traitement de la voix manque.
fn build_plain(buf: Buffer) -> std::result::Result<AudioUnit, coreaudio::Error> {
    let mut unit = AudioUnit::new_uninitialized(IOType::DefaultOutput)?;
    unit.set_stream_format(mono_f32(UNIT_RATE), Scope::Input, Element::Output)?;
    unit.initialize()?;
    set_render(&mut unit, buf)?;
    unit.start()?;
    Ok(unit)
}

fn build(buf: Buffer) -> std::result::Result<AudioUnit, coreaudio::Error> {
    let mut unit = AudioUnit::new_uninitialized(IOType::VoiceProcessingIO)?;
    let on: u32 = 1;
    unit.set_property(kAudioOutputUnitProperty_EnableIO, Scope::Input, Element::Input, Some(&on))?;
    unit.set_property(kAudioOutputUnitProperty_EnableIO, Scope::Output, Element::Output, Some(&on))?;
    unit.set_stream_format(mono_f32(UNIT_RATE), Scope::Output, Element::Input)?;
    unit.set_stream_format(mono_f32(UNIT_RATE), Scope::Input, Element::Output)?;
    // ne pas baisser le son des autres apps plus que nécessaire (macOS 14 et suivants ; ignoré avant)
    let duck = AUVoiceIOOtherAudioDuckingConfiguration { mEnableAdvancedDucking: 1, mDuckingLevel: AUVoiceIOOtherAudioDuckingLevel::Min };
    let _ = unit.set_property(kAUVoiceIOProperty_OtherAudioDuckingConfiguration, Scope::Global, Element::Output, Some(&duck));
    unit.initialize()?;
    type Args = render_callback::Args<data::NonInterleaved<f32>>;
    // fil temps réel de CoreAudio : jamais d'attente sur un verrou (un bloc perdu vaut mieux qu'une coupure).
    // Rééchantillonnage en flux : `resample` bloc par bloc perdait 2 échantillons sur 512 (3 906 ppm)
    let mut resampler = super::StreamResampler::new(UNIT_RATE, RATE);
    unit.set_input_callback(move |args: Args| {
        if let Some(ch) = args.data.channels().next() {
            let pcm = resampler.process(ch);
            if let Ok(mic) = MIC.try_lock()
                && let Some(tx) = mic.as_ref()
                && !pcm.is_empty()
            {
                let _ = tx.send(pcm);
            }
        }
        Ok(())
    })?;
    set_render(&mut unit, buf)?;
    // démarrée par l'appelant, seulement quand Alfred parle ou qu'une conversation est ouverte
    Ok(unit)
}

/// Fil dédié à l'unité (elle n'est pas `Send`) ; renvoie le fil et la fréquence de sortie. L'unité n'existe que
/// pendant les conversations : il suffit qu'elle existe, même à l'arrêt, pour que macOS baisse le son des autres
/// apps, et sa création reconfigure la sortie audio (brève coupure du son). Elle est donc créée seulement au
/// premier échange, jamais au lancement, et détruite peu après. Si elle ne peut pas l'être, l'annulation d'écho est
/// abandonnée (le micro ordinaire suffit, avec un casque pour couper la parole à Alfred).
pub fn spawn(buf: Buffer, stop: std::sync::Arc<AtomicBool>) -> Result<(JoinHandle<()>, u32)> {
    // casque branché ou non : décide entre traitement de la voix et sortie simple
    crate::headset::start();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    let thread = std::thread::Builder::new()
        .name("akastan-echo".into())
        .spawn(move || {
            ACTIVE.store(true, Ordering::Relaxed);
            let _ = ready_tx.send(Ok(()));
            // `Some((unité, traitement de la voix ?))`
            let mut unit: Option<(AudioUnit, bool)> = None;
            let mut need = Need::default();
            // unité de traitement de la voix absente de ce Mac : sortie simple pour de bon
            let mut voice_ok = true;
            let mut retry_at = std::time::Instant::now();
            while !stop.load(Ordering::Relaxed) {
                if WANT.load(Ordering::Relaxed) {
                    need.mark();
                }
                let now = now_ms();
                let hold = hold_at(now);
                let run = need.running(hold);
                // juste après une fin de conversation (unité de traitement déjà arrêtée), un son court (reste du son
                // de départ, accusé) passe par la sortie simple : jamais de nouvelle baisse du son des autres apps
                let quick = now < QUICK_UNTIL.load(Ordering::Relaxed);
                let processing = matches!(unit, Some((_, true)));
                // casque : pas d'écho à retirer
                let voice = voice_ok && !crate::headset::on() && !(quick && !processing);
                let wanted = run.then_some(voice);
                if unit.as_ref().map(|(_, v)| *v) != wanted {
                    if let Some((u, v)) = unit.take() {
                        RUNNING.store(false, Ordering::Relaxed);
                        SINCE.store(0, Ordering::Relaxed);
                        // `Drop` : AudioOutputUnitStop, AudioUnitUninitialize, AudioComponentInstanceDispose ; le son
                        // des autres apps revient
                        drop(u);
                        tracing::info!(traitement = v, maintien_ms = hold.as_millis() as u64, voulu = WANT.load(Ordering::Relaxed), "sortie de la voix : arrêtée (AudioOutputUnitStop)");
                    }
                    if !run {
                        need.spent();
                    }
                    match wanted {
                        Some(true) => match build(buf.clone()).and_then(|mut u| {
                            let bypass: u32 = 0;
                            let _ = u.set_property(kAUVoiceIOProperty_BypassVoiceProcessing, Scope::Global, Element::Output, Some(&bypass));
                            u.start().map(|_| u)
                        }) {
                            Ok(u) => {
                                unit = Some((u, true));
                                RUNNING.store(true, Ordering::Relaxed);
                                SINCE.store(now_ms(), Ordering::Relaxed);
                                tracing::info!(maintien_ms = hold.as_millis() as u64, "traitement de la voix : en service (AudioOutputUnitStart)");
                            }
                            Err(e) => {
                                // l'unité n'existe pas sur ce Mac : sortie simple désormais
                                tracing::warn!(erreur = %e, "annulation d'écho indisponible");
                                ACTIVE.store(false, Ordering::Relaxed);
                                voice_ok = false;
                            }
                        },
                        Some(false) if retry_at <= std::time::Instant::now() => match build_plain(buf.clone()) {
                            Ok(u) => {
                                unit = Some((u, false));
                                tracing::info!(apres_conversation = quick, "sortie simple de la voix (AudioOutputUnitStart, sans traitement)");
                            }
                            Err(e) => {
                                tracing::warn!(erreur = %e, "sortie audio");
                                retry_at = std::time::Instant::now() + std::time::Duration::from_secs(1);
                            }
                        },
                        _ => {}
                    }
                }
                std::thread::park_timeout(std::time::Duration::from_millis(20));
            }
            RUNNING.store(false, Ordering::Relaxed);
            ACTIVE.store(false, Ordering::Relaxed);
            drop(unit);
        })
        .map_err(|e| Error::Audio(e.to_string()))?;
    ready_rx.recv().map_err(|_| Error::Audio("annulation d'écho".into()))??;
    Ok((thread, UNIT_RATE))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fin de conversation : maintien court pendant 2 s, puis le maintien habituel ; une nouvelle conversation
    /// l'annule.
    /// Unité arrêtée après le maintien court : le maintien habituel (plus long) qui revient ne la rallume pas ;
    /// un nouveau besoin, si.
    #[test]
    fn a_stopped_unit_is_not_revived_by_a_longer_hold() {
        let mut need = Need::default();
        assert!(!need.running(HOLD), "au repos");
        need.mark();
        std::thread::sleep(QUICK_HOLD + std::time::Duration::from_millis(20));
        assert!(!need.running(QUICK_HOLD), "fin de conversation : arrêt après le maintien court");
        need.spent();
        assert!(!need.running(HOLD), "fenêtre courte finie : maintien de 3 s revenu, l'unité reste arrêtée");
        need.mark();
        assert!(need.running(HOLD), "Alfred reparle : relancée");
    }

    #[test]
    fn conversation_end_releases_the_unit_quickly() {
        release(true);
        let now = now_ms();
        assert_eq!(hold_at(now), QUICK_HOLD);
        assert_eq!(hold_at(now + QUICK_WINDOW_MS + 10), HOLD, "annonce plus tard : pauses entre phrases gardées");
        release(false);
        assert_eq!(hold_at(now), HOLD);
    }
}
