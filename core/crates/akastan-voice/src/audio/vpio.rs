//! Annulation d'écho d'Apple (unité « Voice Processing IO », celle de FaceTime) : micro et haut-parleur passent
//! par la même unité, qui retire du micro ce qui sort du haut-parleur. Alfred ne s'entend plus lui-même et
//! Monsieur peut lui couper la parole sans casque. Bibliothèque du système, aucun code ajouté au projet.
//!
//! Le haut-parleur ouvre l'unité ; le micro ([`super::Mic::open`]) s'y branche ensuite s'il la trouve active.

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
    // fil temps réel de CoreAudio : jamais d'attente sur un verrou (un bloc perdu vaut mieux qu'une coupure)
    unit.set_input_callback(move |args: Args| {
        if let Some(ch) = args.data.channels().next()
            && let Ok(mic) = MIC.try_lock()
            && let Some(tx) = mic.as_ref()
        {
            let _ = tx.send(super::resample(ch, UNIT_RATE, RATE));
        }
        Ok(())
    })?;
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
    })?;
    // démarrée par l'appelant, seulement quand Alfred parle ou qu'une conversation est ouverte
    Ok(unit)
}

/// Fil dédié à l'unité (elle n'est pas `Send`) ; renvoie le fil et la fréquence de sortie. L'unité n'existe que
/// pendant les conversations : il suffit qu'elle existe, même à l'arrêt, pour que macOS baisse le son des autres
/// apps, et sa création reconfigure la sortie audio (brève coupure du son). Elle est donc créée seulement au
/// premier échange, jamais au lancement, et détruite peu après. Si elle ne peut pas l'être, l'annulation d'écho est
/// abandonnée (le micro ordinaire suffit, avec un casque pour couper la parole à Alfred).
pub fn spawn(buf: Buffer, stop: std::sync::Arc<AtomicBool>) -> Result<(JoinHandle<()>, u32)> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    let thread = std::thread::Builder::new()
        .name("akastan-echo".into())
        .spawn(move || {
            ACTIVE.store(true, Ordering::Relaxed);
            let _ = ready_tx.send(Ok(()));
            let mut unit: Option<AudioUnit> = None;
            let mut last_need = std::time::Instant::now() - HOLD;
            while !stop.load(Ordering::Relaxed) {
                if WANT.load(Ordering::Relaxed) {
                    last_need = std::time::Instant::now();
                }
                let run = last_need.elapsed() < HOLD;
                if run && unit.is_none() {
                    match build(buf.clone()).and_then(|mut u| {
                        let bypass: u32 = 0;
                        let _ = u.set_property(kAUVoiceIOProperty_BypassVoiceProcessing, Scope::Global, Element::Output, Some(&bypass));
                        u.start().map(|_| u)
                    }) {
                        Ok(u) => {
                            unit = Some(u);
                            RUNNING.store(true, Ordering::Relaxed);
                            SINCE.store(now_ms(), Ordering::Relaxed);
                            tracing::debug!("traitement de la voix : en service");
                        }
                        Err(e) => {
                            // l'unité n'existe pas sur ce Mac : on s'en passe pour de bon
                            tracing::warn!(erreur = %e, "annulation d'écho indisponible");
                            ACTIVE.store(false, Ordering::Relaxed);
                            break;
                        }
                    }
                } else if !run && unit.is_some() {
                    RUNNING.store(false, Ordering::Relaxed);
                    SINCE.store(0, Ordering::Relaxed);
                    // la destruction arrête l'unité et rend le son des autres apps
                    unit = None;
                    tracing::debug!("traitement de la voix : arrêté");
                }
                std::thread::park_timeout(std::time::Duration::from_millis(50));
            }
            RUNNING.store(false, Ordering::Relaxed);
            ACTIVE.store(false, Ordering::Relaxed);
            drop(unit);
        })
        .map_err(|e| Error::Audio(e.to_string()))?;
    ready_rx.recv().map_err(|_| Error::Audio("annulation d'écho".into()))??;
    Ok((thread, UNIT_RATE))
}
