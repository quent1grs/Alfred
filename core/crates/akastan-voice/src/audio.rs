//! Micro et haut-parleur (cpal : CoreAudio, WASAPI, ALSA/PipeWire).
//!
//! - Le micro livre des blocs mono 16 kHz `f32` (format de Whisper et du détecteur de voix).
//! - Le haut-parleur lit un tampon partagé que [`Speaker::flush`] vide instantanément : une interruption coupe
//!   Alfred sans attendre la fin de ce qui a déjà été produit par ElevenLabs (audit B1).
//!
//! Les flux cpal ne sont pas `Send` sur macOS : ils vivent sur un fil dédié, arrêté quand le handle est détruit.

// serveur sans son : micro et haut-parleur absents, le reste sert encore (rééchantillonnage, niveaux)
#![cfg_attr(not(feature = "device-audio"), allow(dead_code, unused_variables))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[cfg(feature = "device-audio")]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
#[cfg(feature = "device-audio")]
use cpal::{SampleFormat, StreamConfig};
use tokio::sync::mpsc;

use crate::{Error, Result};

pub const RATE: u32 = 16_000;

#[cfg(target_os = "macos")]
mod vpio;
pub mod ring;
pub mod tap;

/// Annulation d'écho du système en service et adaptée : Alfred ne s'entend pas, Monsieur peut lui couper la parole.
pub fn echo_cancelled() -> bool {
    #[cfg(target_os = "macos")]
    return vpio::cancelling();
    #[cfg(not(target_os = "macos"))]
    false
}

/// Annulation d'écho disponible sur cet appareil (Alfred Medic).
pub fn echo_available() -> bool {
    #[cfg(target_os = "macos")]
    return vpio::active();
    #[cfg(not(target_os = "macos"))]
    false
}

/// Traitement de la voix voulu maintenant (conversation, ou Alfred qui parle) ; coûteux, coupé sinon.
pub fn echo_processing(on: bool) {
    #[cfg(target_os = "macos")]
    vpio::want(on);
    #[cfg(not(target_os = "macos"))]
    let _ = on;
}

/// Fin de conversation (`true`) : l'unité de traitement de la voix s'arrête dès qu'Alfred se tait, sans le maintien
/// de 3 s ; le son des autres apps revient aussitôt. `false` au début d'une conversation.
pub fn echo_release(on: bool) {
    #[cfg(target_os = "macos")]
    vpio::release(on);
    #[cfg(not(target_os = "macos"))]
    let _ = on;
}

/// Annulation d'écho voulue (`AKASTAN_AEC=0` la désactive, pour comparer).
#[cfg(target_os = "macos")]
fn want_echo_cancel() -> bool {
    std::env::var("AKASTAN_AEC").as_deref() != Ok("0")
}

/// Rééchantillonnage linéaire avec moyenne sur la fenêtre (anti-repliement suffisant pour la parole).
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let n = (input.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let pos = i as f64 * ratio;
        if ratio > 1.0 {
            // réduction : moyenne des échantillons couverts
            let a = pos.floor() as usize;
            let b = ((pos + ratio).floor() as usize).min(input.len());
            let slice = &input[a..b.max(a + 1).min(input.len())];
            out.push(slice.iter().sum::<f32>() / slice.len() as f32);
        } else {
            let a = pos.floor() as usize;
            let t = (pos - a as f64) as f32;
            let x0 = input[a];
            let x1 = *input.get(a + 1).unwrap_or(&x0);
            out.push(x0 + (x1 - x0) * t);
        }
    }
    out
}

/// Rééchantillonnage en flux (blocs de taille quelconque, aucun échantillon perdu ni compté deux fois entre deux
/// blocs) : moyenne sur la fenêtre en réduction, interpolation linéaire en hausse.
#[derive(Debug, Clone)]
pub struct StreamResampler {
    ratio: f64,
    /// Position de la prochaine sortie dans `carry`.
    pos: f64,
    carry: Vec<f32>,
}

impl StreamResampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { ratio: from as f64 / to.max(1) as f64, pos: 0.0, carry: Vec::new() }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if (self.ratio - 1.0).abs() < 1e-9 {
            return input.to_vec();
        }
        self.carry.extend_from_slice(input);
        let mut out = Vec::with_capacity((self.carry.len() as f64 / self.ratio) as usize + 1);
        loop {
            let a = self.pos.floor() as usize;
            if self.ratio > 1.0 {
                let b = (self.pos + self.ratio).floor() as usize;
                if b > self.carry.len() {
                    break;
                }
                let s = &self.carry[a..b.max(a + 1)];
                out.push(s.iter().sum::<f32>() / s.len() as f32);
            } else {
                if a + 1 >= self.carry.len() {
                    break;
                }
                let t = (self.pos - a as f64) as f32;
                out.push(self.carry[a] + (self.carry[a + 1] - self.carry[a]) * t);
            }
            self.pos += self.ratio;
        }
        let used = (self.pos.floor() as usize).min(self.carry.len());
        self.carry.drain(..used);
        self.pos -= used as f64;
        out
    }
}

#[cfg(feature = "device-audio")]
fn mono<T: Copy>(data: &[T], channels: usize, conv: impl Fn(T) -> f32) -> Vec<f32> {
    data.chunks(channels.max(1)).map(|f| f.iter().map(|&s| conv(s)).sum::<f32>() / f.len() as f32).collect()
}

/// Niveau RMS d'un bloc (0.0 – 1.0, échelle douce pour l'onde du HUD).
pub fn level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
    (rms * 6.0).min(1.0)
}

/// Sortie audio : haut-parleur du Mac ou ligne téléphonique.
pub trait AudioOut: Send + Sync {
    /// Ajoute de l'audio mono à `rate` Hz.
    fn push(&self, samples: &[f32], rate: u32);
    /// Coupe immédiatement tout ce qui reste à dire.
    fn flush(&self);
    /// Secondes d'audio encore en attente.
    fn pending_secs(&self) -> f32;
    /// Niveau courant (0.0 – 1.0).
    fn level(&self) -> f32;
}

pub struct Mic {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Branché sur l'unité d'annulation d'écho du haut-parleur.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    echo: bool,
}

impl Drop for Mic {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if self.echo {
            vpio::attach_mic(None);
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Le micro ordinaire vers 16 kHz : rééchantillonnage en flux ([`StreamResampler`]), remis à neuf quand le micro
/// se tait (l'unité d'annulation d'écho prend le relais) pour ne pas mêler de vieux restes au son suivant.
struct MicFeed {
    rate: u32,
    resampler: StreamResampler,
    quiet: bool,
    tx: mpsc::UnboundedSender<Vec<f32>>,
}

impl MicFeed {
    fn new(rate: u32, tx: mpsc::UnboundedSender<Vec<f32>>) -> Self {
        Self { rate, resampler: StreamResampler::new(rate, RATE), quiet: false, tx }
    }

    /// Le bloc rééchantillonné, prêt à envoyer (`None` : micro tu, ou rien de complet encore).
    fn convert(&mut self, quiet: bool, block: &[f32]) -> Option<Vec<f32>> {
        if quiet {
            if !self.quiet {
                self.resampler = StreamResampler::new(self.rate, RATE);
            }
            self.quiet = true;
            return None;
        }
        self.quiet = false;
        Some(self.resampler.process(block)).filter(|b| !b.is_empty())
    }

    fn push(&mut self, quiet: bool, block: &[f32]) {
        if let Some(b) = self.convert(quiet, block) {
            let _ = self.tx.send(b);
        }
    }
}

impl Mic {
    /// Ouvre le micro par défaut ; les blocs (≈ 20 ms) arrivent dans le canal renvoyé.
    pub fn open() -> Result<(Self, mpsc::UnboundedReceiver<Vec<f32>>)> {
        #[cfg(not(feature = "device-audio"))]
        return Err(Error::Audio("pas de micro sur ce serveur".into()));
        #[cfg(feature = "device-audio")]
        {
        let (tx, rx) = mpsc::unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        // avec l'annulation d'écho, le micro passe par elle quand elle tourne, et par le micro ordinaire sinon
        #[cfg(target_os = "macos")]
        let echo = vpio::active();
        #[cfg(not(target_os = "macos"))]
        let echo = false;
        #[cfg(target_os = "macos")]
        if echo {
            vpio::attach_mic(Some(tx.clone()));
            tracing::info!("micro : annulation d'écho du Mac pendant les conversations, micro ordinaire sinon");
        }
        // le micro ordinaire se tait quand l'unité d'annulation d'écho fournit le son
        let quiet = move || {
            #[cfg(target_os = "macos")]
            return echo && vpio::running();
            #[cfg(not(target_os = "macos"))]
            false
        };
        crate::headset::start();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("akastan-micro".into())
            .spawn(move || {
                let run = || -> Result<cpal::Stream> {
                    let tx = tx.clone();
                    let host = cpal::default_host();
                    let dev = input_device(&host)?;
                    let cfg = dev.default_input_config().map_err(|e| Error::Audio(e.to_string()))?;
                    let format = cfg.sample_format();
                    let config: StreamConfig = cfg.into();
                    let (rate, ch) = (config.sample_rate, config.channels as usize);
                    let err = |e| tracing::warn!(erreur = %e, "micro");
                    // rééchantillonnage en flux, un par flux d'entrée : `resample` sans état jetait 2 échantillons
                    // sur chaque bloc de 512 à 48 kHz (512 / 3 = 170,67 → 170), soit 3 906 ppm de « dérive »
                    // apparente face au tap et 94 discontinuités par seconde dans le micro (16/12)
                    let mut feed = MicFeed::new(rate, tx.clone());
                    let mut feed16 = MicFeed::new(rate, tx.clone());
                    let stream = match format {
                        SampleFormat::F32 => dev.build_input_stream::<f32, _, _>(config, move |d, _| feed.push(quiet(), &mono(d, ch, |x| x)), err, None),
                        SampleFormat::I16 => dev.build_input_stream::<i16, _, _>(config, move |d, _| feed16.push(quiet(), &mono(d, ch, |x| x as f32 / 32768.0)), err, None),
                        f => return Err(Error::Audio(format!("format de micro non pris en charge : {f:?}"))),
                    }
                    .map_err(|e| Error::Audio(e.to_string()))?;
                    stream.play().map_err(|e| Error::Audio(e.to_string()))?;
                    Ok(stream)
                };
                let mut route = crate::headset::route_generation();
                let mut stream = match run() {
                    Ok(stream) => {
                        let _ = ready_tx.send(Ok(()));
                        Some(stream)
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                while !s.load(Ordering::Relaxed) {
                    std::thread::park_timeout(std::time::Duration::from_millis(200));
                    // sortie, entrée ou capot changés (casque Bluetooth branché…) : le micro est choisi de nouveau
                    let now = crate::headset::route_generation();
                    if now != route || stream.is_none() {
                        route = now;
                        drop(stream.take());
                        match run() {
                            Ok(st) => stream = Some(st),
                            Err(e) => tracing::warn!(erreur = %e, "micro : réouverture"),
                        }
                    }
                }
                drop(stream);
            })
            .map_err(|e| Error::Audio(e.to_string()))?;
        ready_rx.recv().map_err(|_| Error::Audio("micro".into()))??;
        Ok((Self { stop, thread: Some(thread), echo }, rx))
        }
    }
}

/// Micro à ouvrir : celui du Mac quand la sortie est un casque Bluetooth (ouvrir le micro du casque le ferait passer
/// en profil d'appel, son des vidéos et de la musique baissé et abîmé), sinon le micro par défaut.
#[cfg(feature = "device-audio")]
fn input_device(host: &cpal::Host) -> Result<cpal::Device> {
    if crate::headset::bluetooth_output()
        && let Some(uid) = crate::headset::builtin_mic_uid()
        && let Some(dev) = host.input_devices().ok().and_then(|mut it| it.find(|d| d.id().is_ok_and(|id| id.id() == uid)))
    {
        tracing::info!("micro du Mac : le casque Bluetooth garde son profil musique");
        return Ok(dev);
    }
    host.default_input_device().ok_or_else(|| Error::Audio("aucun micro".into()))
}

/// Tampon de lecture partagé avec le fil audio.
#[derive(Clone, Default)]
struct Buffer {
    samples: Arc<Mutex<VecDeque<f32>>>,
    /// Niveau courant × 1000 (pour l'onde du HUD).
    level: Arc<AtomicU32>,
}

pub struct Speaker {
    buf: Buffer,
    rate: u32,
    gain: f32,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Speaker {
    pub fn open(gain: f32) -> Result<Self> {
        #[cfg(not(feature = "device-audio"))]
        return Err(Error::Audio("pas de haut-parleur sur ce serveur".into()));
        #[cfg(feature = "device-audio")]
        {
        let buf = Buffer::default();
        let stop = Arc::new(AtomicBool::new(false));
        #[cfg(target_os = "macos")]
        if want_echo_cancel() {
            match vpio::spawn(buf.clone(), stop.clone()) {
                Ok((thread, rate)) => return Ok(Self { buf, rate, gain: gain.clamp(0.0, 1.0), stop, thread: Some(thread) }),
                Err(e) => tracing::warn!(erreur = %e, "annulation d'écho indisponible : interruption au casque seulement"),
            }
        }
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32>>();
        let (b, s) = (buf.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("akastan-haut-parleur".into())
            .spawn(move || {
                let run = || -> Result<(cpal::Stream, u32)> {
                    let host = cpal::default_host();
                    let dev = host.default_output_device().ok_or_else(|| Error::Audio("aucune sortie audio".into()))?;
                    let cfg = dev.default_output_config().map_err(|e| Error::Audio(e.to_string()))?;
                    let format = cfg.sample_format();
                    let config: StreamConfig = cfg.into();
                    let (rate, ch) = (config.sample_rate, config.channels as usize);
                    let err = |e| tracing::warn!(erreur = %e, "haut-parleur");
                    let fill = move |out: &mut dyn FnMut(usize, f32), frames: usize| {
                        let mut q = b.samples.lock().unwrap();
                        let mut peak = 0.0f32;
                        for i in 0..frames {
                            let v = q.pop_front().unwrap_or(0.0);
                            peak = peak.max(v.abs());
                            out(i, v);
                        }
                        b.level.store((peak * 1000.0) as u32, Ordering::Relaxed);
                    };
                    let stream = match format {
                        SampleFormat::F32 => dev.build_output_stream::<f32, _, _>(config, move |d, _| {
                            let frames = d.len() / ch;
                            fill(&mut |i, v| d[i * ch..(i + 1) * ch].fill(v), frames);
                        }, err, None),
                        SampleFormat::I16 => dev.build_output_stream::<i16, _, _>(config, move |d, _| {
                            let frames = d.len() / ch;
                            fill(&mut |i, v| d[i * ch..(i + 1) * ch].fill((v.clamp(-1.0, 1.0) * 32767.0) as i16), frames);
                        }, err, None),
                        f => return Err(Error::Audio(format!("format de sortie non pris en charge : {f:?}"))),
                    }
                    .map_err(|e| Error::Audio(e.to_string()))?;
                    stream.play().map_err(|e| Error::Audio(e.to_string()))?;
                    Ok((stream, rate))
                };
                match run() {
                    Ok((stream, rate)) => {
                        let _ = ready_tx.send(Ok(rate));
                        while !s.load(Ordering::Relaxed) {
                            std::thread::park_timeout(std::time::Duration::from_millis(200));
                        }
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| Error::Audio(e.to_string()))?;
        let rate = ready_rx.recv().map_err(|_| Error::Audio("haut-parleur".into()))??;
        Ok(Self { buf, rate, gain: gain.clamp(0.0, 1.0), stop, thread: Some(thread) })
        }
    }

}

impl AudioOut for Speaker {
    /// Ajoute de l'audio mono à `rate` Hz.
    fn push(&self, samples: &[f32], rate: u32) {
        let s = resample(samples, rate, self.rate);
        self.buf.samples.lock().unwrap().extend(s.into_iter().map(|x| x * self.gain));
    }

    /// Coupe immédiatement tout ce qui reste à dire.
    fn flush(&self) {
        self.buf.samples.lock().unwrap().clear();
    }

    /// Secondes d'audio encore en attente.
    fn pending_secs(&self) -> f32 {
        self.buf.samples.lock().unwrap().len() as f32 / self.rate as f32
    }

    fn level(&self) -> f32 {
        (self.buf.level.load(Ordering::Relaxed) as f32 / 1000.0 * 2.5).min(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_lengths() {
        let x: Vec<f32> = (0..48_000).map(|i| (i as f32 / 10.0).sin()).collect();
        assert_eq!(resample(&x, 48_000, 16_000).len(), 16_000);
        assert_eq!(resample(&x[..24_000], 24_000, 48_000).len(), 48_000);
        assert_eq!(mono(&[1.0f32, 0.0, 1.0, 0.0], 2, |v| v), vec![0.5, 0.5]);
    }

    /// Blocs Core Audio de 512 trames à 48 kHz : `resample` bloc par bloc perdait 2 échantillons sur 512
    /// (3 906 ppm, la fausse dérive mesurée face au tap) ; le flux du micro rend exactement 16 000 échantillons
    /// par seconde, identiques au son rééchantillonné d'un seul tenant.
    #[test]
    fn mic_blocks_of_512_lose_nothing() {
        let x: Vec<f32> = (0..48_000 * 4).map(|i| (i as f32 * 0.003).sin()).collect();
        let lossy: usize = x.chunks(512).map(|b| resample(b, 48_000, 16_000).len()).sum();
        assert_eq!(lossy, 375 * 170, "l'ancien chemin : 170 au lieu de 170,67 par bloc");
        assert_eq!(4 * 16_000 - lossy, 250, "62,5 échantillons perdus par seconde : 3 906 ppm");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut feed = MicFeed::new(48_000, tx);
        for b in x.chunks(512) {
            feed.push(false, b);
        }
        let mut out = Vec::new();
        while let Ok(b) = rx.try_recv() {
            out.extend(b);
        }
        assert_eq!(out.len(), 4 * 16_000, "aucun échantillon perdu");
        assert_eq!(out, resample(&x, 48_000, 16_000), "même son qu'en un seul bloc");
        // micro tu puis repris : on repart de zéro, sans reste du son d'avant
        feed.push(false, &[1.0; 4]);
        feed.push(true, &[0.0; 512]);
        assert!(rx.try_recv().unwrap().len() == 1 && rx.try_recv().is_err());
        feed.push(false, &[3.0; 3]);
        assert_eq!(rx.try_recv().unwrap(), vec![3.0]);
    }

    #[test]
    fn stream_resampler_keeps_time_across_blocks() {
        for (from, to) in [(48_000, 16_000), (44_100, 16_000), (16_000, 24_000)] {
            let x: Vec<f32> = (0..from as usize).map(|i| (i as f32 * 0.01).sin()).collect();
            let mut r = StreamResampler::new(from, to);
            let mut out = Vec::new();
            // blocs de tailles irrégulières, comme ceux du tap
            let mut at = 0;
            for k in 0.. {
                let n = [471, 512, 37, 1024, 9][k % 5];
                if at >= x.len() {
                    break;
                }
                let end = (at + n).min(x.len());
                out.extend(r.process(&x[at..end]));
                at = end;
            }
            assert!((out.len() as i64 - to as i64).abs() <= 2, "{from} → {to} : {} échantillons pour 1 s", out.len());
        }
        // 48 → 16 kHz : chaque sortie est la moyenne de trois entrées, même à cheval sur deux blocs
        let mut r = StreamResampler::new(48_000, 16_000);
        let mut out = r.process(&[1.0, 2.0]);
        out.extend(r.process(&[3.0, 4.0, 5.0, 6.0]));
        assert_eq!(out, vec![2.0, 5.0]);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod echo_tests {
    use super::*;

    /// Diagnostic : le micro pendant repos → conversation → fin de conversation (départ d'Alfred). Trous dans
    /// le flux (aucun bloc pendant > 60 ms) et débit par fenêtre de 100 ms (1 600 échantillons attendus).
    /// `cargo test -p akastan-voice -- --ignored --nocapture mic_across_conversation_end`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn mic_across_conversation_end() {
        let _ = tracing_subscriber::fmt().with_env_filter("info").with_test_writer().try_init();
        let _sp = Speaker::open(0.5).unwrap();
        let (_mic, mut rx) = Mic::open().unwrap();
        let t0 = std::time::Instant::now();
        let ms = |t: std::time::Instant| t.duration_since(t0).as_millis() as u64;
        let mut events = Vec::new();
        let mut blocks: Vec<(u64, usize, bool, u64)> = Vec::new();
        let mut phase = 0;
        let route0 = crate::headset::route_generation();
        loop {
            let now = std::time::Instant::now();
            let el = ms(now);
            if phase == 0 && el >= 2000 {
                echo_release(false);
                echo_processing(true);
                events.push((el, "conversation : VPIO voulu"));
                phase = 1;
            }
            if phase == 1 && el >= 5000 {
                echo_processing(false);
                echo_release(true);
                events.push((el, "fin de conversation"));
                phase = 2;
            }
            if el >= 9000 {
                break;
            }
            if let Ok(Some(b)) = tokio::time::timeout(std::time::Duration::from_millis(10), rx.recv()).await {
                blocks.push((ms(std::time::Instant::now()), b.len(), vpio::running(), crate::headset::route_generation() - route0));
            }
        }
        for (t, e) in &events {
            eprintln!("{t:>5} ms  {e}");
        }
        let mut last = 0;
        let mut running = false;
        for &(t, _, r, g) in &blocks {
            if r != running {
                eprintln!("{t:>5} ms  vpio::running = {r}");
                running = r;
            }
            if t.saturating_sub(last) > 60 && last > 0 {
                eprintln!("{t:>5} ms  TROU de {} ms (routage +{g})", t - last);
            }
            last = t;
        }
        // l'unité ne revient pas après la fin de la conversation (elle revenait ≈ 2,7 s plus tard)
        let end = events.iter().find(|(_, e)| e.starts_with("fin")).unwrap().0;
        let stopped = blocks.iter().find(|(t, _, r, _)| *t > end && !r).map(|b| b.0).unwrap_or(end);
        assert!(!blocks.iter().any(|(t, _, r, _)| *t > stopped + 50 && *r), "traitement de la voix relancé après le départ d'Alfred");
        for w in (0..90).map(|i| i * 100) {
            let n: usize = blocks.iter().filter(|(t, ..)| *t >= w && *t < w + 100).map(|b| b.1).sum();
            if !(1200..=2000).contains(&n) && w >= 200 {
                eprintln!("{w:>5} ms  débit {n} échantillons / 100 ms");
            }
        }
    }

    /// Unité d'annulation d'écho : démarre, joue et reçoit le micro.
    #[tokio::test]
    #[ignore]
    async fn voice_processing_io() {
        let sp = Speaker::open(0.5).unwrap();
        assert!(echo_available(), "annulation d'écho active");
        echo_processing(true);
        let tone: Vec<f32> = (0..24_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 24_000.0).sin() * 0.3).collect();
        sp.push(&tone, 24_000);
        let (_mic, mut rx) = Mic::open().unwrap();
        let mut n = 0;
        let mut loud = 0.0f32;
        while n < 16_000 {
            let b = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
            loud = loud.max(level(&b));
            n += b.len();
        }
        eprintln!("micro reçu : {n} échantillons, niveau max {loud:.3} pendant le son");
    }
}
