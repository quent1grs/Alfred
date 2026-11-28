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
/// Depuis quand le traitement tourne (ms depuis 1970 ; 0 = court-circuité).
static SINCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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
    ACTIVE.load(Ordering::Relaxed) && since > 0 && now_ms().saturating_sub(since) >= 1000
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
    unit.set_input_callback(move |args: Args| {
        if let Some(ch) = args.data.channels().next()
            && let Some(tx) = MIC.lock().unwrap().as_ref()
        {
            let _ = tx.send(super::resample(ch, UNIT_RATE, RATE));
        }
        Ok(())
    })?;
    unit.set_render_callback(move |args: Args| {
        let mut data = args.data;
        let mut q = buf.samples.lock().unwrap();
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
    unit.start()?;
    Ok(unit)
}

/// Démarre l'unité sur un fil dédié (elle n'est pas `Send`) ; renvoie le fil et la fréquence de sortie.
pub fn spawn(buf: Buffer, stop: std::sync::Arc<AtomicBool>) -> Result<(JoinHandle<()>, u32)> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    let thread = std::thread::Builder::new()
        .name("akastan-echo".into())
        .spawn(move || match build(buf) {
            Ok(mut unit) => {
                ACTIVE.store(true, Ordering::Relaxed);
                let _ = ready_tx.send(Ok(()));
                let mut applied: Option<bool> = None;
                while !stop.load(Ordering::Relaxed) {
                    let want = WANT.load(Ordering::Relaxed);
                    if applied != Some(want) {
                        let bypass: u32 = if want { 0 } else { 1 };
                        match unit.set_property(kAUVoiceIOProperty_BypassVoiceProcessing, Scope::Global, Element::Output, Some(&bypass)) {
                            Ok(()) => {
                                SINCE.store(if want { now_ms() } else { 0 }, Ordering::Relaxed);
                                applied = Some(want);
                                tracing::debug!(actif = want, "traitement de la voix");
                            }
                            Err(e) => {
                                tracing::warn!(erreur = %e, "traitement de la voix : bascule refusée");
                                applied = Some(want); // pas de nouvel essai en boucle
                            }
                        }
                    }
                    std::thread::park_timeout(std::time::Duration::from_millis(100));
                }
                ACTIVE.store(false, Ordering::Relaxed);
                let _ = unit.stop();
            }
            Err(e) => {
                let _ = ready_tx.send(Err(Error::Audio(format!("annulation d'écho : {e}"))));
            }
        })
        .map_err(|e| Error::Audio(e.to_string()))?;
    ready_rx.recv().map_err(|_| Error::Audio("annulation d'écho".into()))??;
    Ok((thread, UNIT_RATE))
}
