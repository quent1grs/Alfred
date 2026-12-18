//! Son du système par un **tap Core Audio** (macOS 14.2 et plus) : référence de l'annulation d'écho au repos.
//!
//! Un tap global stéréo (mixdown, non muet : le son continue de sortir des haut-parleurs) est rattaché à un
//! périphérique agrégé privé, lu par un rappel (`IOProc`) sur une file dispatch. L'autorisation demandée est
//! « Enregistrement de l'audio du système uniquement » (`NSAudioCaptureUsageDescription`) : plus d'indicateur
//! d'enregistrement de l'écran, contrairement à ScreenCaptureKit, gardé en repli avant macOS 14.2.
//!
//! Temps réel : le rappel ne fait que copier les échantillons (stéréo entrelacée) dans un tampon SPSC sans verrou
//! ([`super::ring`]) ; ni allocation, ni journal, ni verrou. Création et destruction se font sur un fil de
//! contrôle dédié, l'arrêt dans l'ordre strict : `AudioDeviceStop` → `AudioDeviceDestroyIOProcID` →
//! `AudioHardwareDestroyAggregateDevice` → `AudioHardwareDestroyProcessTap`.
//!
//! Sans signature « runtime renforcé », ou sans l'autorisation, le tap ne livre que des zéros : voir [`ZeroWatch`].

/// Le tap ne livre que des zéros alors que le Mac joue un son connu (la voix d'Alfred) : autorisation manquante.
/// Il faut au moins [`ZeroWatch::PROBE`] de son joué pour conclure ; un seul échantillon non nul lève le doute.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// Pas encore de preuve dans un sens ou dans l'autre.
    #[default]
    Unknown,
    /// Le tap a livré du son.
    Granted,
    /// Que des zéros pendant que le Mac jouait : « Enregistrement de l'audio du système » à autoriser.
    Missing,
}

#[derive(Debug, Default)]
pub struct ZeroWatch {
    /// Son joué par le Mac pendant lequel le tap n'a livré que des zéros (échantillons à 16 kHz).
    silent_while_playing: usize,
    pub state: Permission,
}

impl ZeroWatch {
    /// Son joué exigé avant de conclure à une autorisation manquante (1 s).
    pub const PROBE: usize = 16_000;

    /// Un bloc lu du tap (`peak` : plus grand échantillon en valeur absolue, `len` à 16 kHz) et ce que le Mac joue
    /// au même moment (`playing` : la voix d'Alfred sort du haut-parleur).
    pub fn feed(&mut self, peak: f32, len: usize, playing: bool) -> Permission {
        if peak > 0.0 {
            self.silent_while_playing = 0;
            self.state = Permission::Granted;
        } else if playing && self.state != Permission::Granted {
            self.silent_while_playing += len;
            if self.silent_while_playing >= Self::PROBE {
                self.state = Permission::Missing;
            }
        }
        self.state
    }
}

/// Ce qui a été créé, à défaire dans l'ordre strict de Core Audio.
#[derive(Debug, Default)]
pub(crate) struct Parts<P: Copy> {
    pub tap: Option<u32>,
    pub device: Option<u32>,
    pub proc_id: Option<P>,
    pub started: bool,
}

/// Les quatre appels de destruction (abstraits pour vérifier l'ordre sans matériel).
pub(crate) trait Hal<P: Copy> {
    fn stop(&mut self, device: u32, proc_id: P);
    fn destroy_proc(&mut self, device: u32, proc_id: P);
    fn destroy_aggregate(&mut self, device: u32);
    fn destroy_tap(&mut self, tap: u32);
}

/// Défait ce qui existe, dans l'ordre : arrêt, rappel, agrégat, tap. Sans effet la seconde fois.
pub(crate) fn teardown<P: Copy>(p: &mut Parts<P>, hal: &mut impl Hal<P>) {
    if let (Some(dev), Some(proc_id)) = (p.device, p.proc_id) {
        if std::mem::take(&mut p.started) {
            hal.stop(dev, proc_id);
        }
        hal.destroy_proc(dev, proc_id);
        p.proc_id = None;
    }
    if let Some(dev) = p.device.take() {
        hal.destroy_aggregate(dev);
    }
    if let Some(tap) = p.tap.take() {
        hal.destroy_tap(tap);
    }
}

/// Le format du tap convient-il au rappel (PCM linéaire en flottants 32 bits) ? Sinon, ce qui ne va pas.
pub(crate) fn check_format(id: u32, flags: u32, bits: u32) -> std::result::Result<(), &'static str> {
    const LPCM: u32 = u32::from_be_bytes(*b"lpcm");
    const FLOAT: u32 = 1; // kAudioFormatFlagIsFloat
    if id != LPCM {
        return Err("format du tap : pas du PCM linéaire");
    }
    if flags & FLOAT == 0 || bits != 32 {
        return Err("format du tap : pas des flottants 32 bits");
    }
    Ok(())
}

/// Version de macOS (majeure, mineure), `None` hors macOS ou illisible.
pub fn macos_version() -> Option<(u32, u32)> {
    #[cfg(target_os = "macos")]
    {
        let mut buf = [0u8; 32];
        let mut len = buf.len();
        // SAFETY : tampon et longueur valides, nom terminé par un zéro
        let rc = unsafe { libc::sysctlbyname(c"kern.osproductversion".as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
        if rc != 0 {
            return None;
        }
        parse_version(std::str::from_utf8(&buf[..len.saturating_sub(1)]).ok()?)
    }
    #[cfg(not(target_os = "macos"))]
    None
}

fn parse_version(s: &str) -> Option<(u32, u32)> {
    let mut it = s.trim_end_matches('\0').split('.');
    Some((it.next()?.parse().ok()?, it.next().and_then(|m| m.parse().ok()).unwrap_or(0)))
}

/// Les taps Core Audio existent-ils (macOS 14.2 et plus) ?
pub fn supported() -> bool {
    macos_version().is_some_and(|v| v >= (14, 2))
}

#[cfg(target_os = "macos")]
pub use imp::SystemTap;

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::CStr;
    use std::ptr::NonNull;
    use std::sync::mpsc;

    use block2::RcBlock;
    use objc2::AllocAnyThread;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_core_audio::*;
    use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, kAudioFormatFlagIsNonInterleaved};
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

    use super::super::ring::{Consumer, Producer, ring};
    use super::{Hal, Parts, teardown};
    use crate::{Error, Result};

    fn err(what: &str, status: i32) -> Error {
        Error::Audio(format!("tap du son du système : {what} ({status})"))
    }

    fn address(selector: u32) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress { mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain }
    }

    /// Lit une propriété de taille fixe (`T` : donnée simple, valide à zéro).
    unsafe fn property<T: Copy>(object: u32, selector: u32) -> std::result::Result<T, i32> {
        let mut addr = address(selector);
        // SAFETY : `T` est un entier, un pointeur ou une structure C de nombres : zéro est une valeur valide
        let mut value: T = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<T>() as u32;
        // SAFETY : adresse et tampon valides, taille exacte
        let st = unsafe { AudioObjectGetPropertyData(object, NonNull::from(&mut addr), 0, std::ptr::null(), NonNull::from(&mut size), NonNull::from(&mut value).cast()) };
        if st == 0 { Ok(value) } else { Err(st) }
    }

    /// Une chaîne Core Audio (renvoyée retenue, à libérer : règle « Copy » de Core Audio).
    unsafe fn string_property(object: u32, selector: u32) -> std::result::Result<Retained<NSString>, i32> {
        let ptr: usize = unsafe { property(object, selector)? };
        // SAFETY : CFStringRef retenue par Core Audio, pont sans frais vers NSString
        unsafe { Retained::from_raw(ptr as *mut NSString) }.ok_or(-1)
    }

    fn key(k: &CStr) -> Retained<NSString> {
        NSString::from_str(k.to_str().unwrap_or_default())
    }

    fn any<T: objc2::Message>(r: Retained<T>) -> Retained<AnyObject> {
        // SAFETY : tout objet Objective-C est un AnyObject
        unsafe { Retained::cast_unchecked(r) }
    }

    fn dict(pairs: Vec<(&CStr, Retained<AnyObject>)>) -> Retained<NSDictionary<NSString, AnyObject>> {
        let keys: Vec<Retained<NSString>> = pairs.iter().map(|(k, _)| key(k)).collect();
        let refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let values: Vec<Retained<AnyObject>> = pairs.into_iter().map(|(_, v)| v).collect();
        NSDictionary::from_retained_objects(&refs, &values)
    }

    struct CoreAudio;

    impl Hal<AudioDeviceIOProcID> for CoreAudio {
        fn stop(&mut self, device: u32, proc_id: AudioDeviceIOProcID) {
            // SAFETY : rappel créé sur ce périphérique, pas encore détruit
            unsafe { AudioDeviceStop(device, proc_id) };
        }
        fn destroy_proc(&mut self, device: u32, proc_id: AudioDeviceIOProcID) {
            // SAFETY : idem, arrêté juste avant
            unsafe { AudioDeviceDestroyIOProcID(device, proc_id) };
        }
        fn destroy_aggregate(&mut self, device: u32) {
            // SAFETY : agrégat créé par nous, sans rappel actif
            unsafe { AudioHardwareDestroyAggregateDevice(device) };
        }
        fn destroy_tap(&mut self, tap: u32) {
            // SAFETY : tap créé par nous, plus rattaché à aucun agrégat
            unsafe { AudioHardwareDestroyProcessTap(tap) };
        }
    }

    /// Stéréo entrelacée dans le tampon (gauche, droite), depuis le rappel temps réel : copie seulement. Un tap mono
    /// est dupliqué sur les deux voies ; au-delà de deux voies, seules les deux premières comptent (sortie stéréo du
    /// Mac). AEC3 annule bien mieux deux haut-parleurs avec leurs deux signaux qu'avec leur moyenne.
    fn copy_to_ring(list: NonNull<AudioBufferList>, out: &Producer) {
        // SAFETY : liste valide pendant le rappel ; `mBuffers` est un tableau de `mNumberBuffers` éléments
        let bufs: &[AudioBuffer] = unsafe {
            let l = list.as_ptr();
            std::slice::from_raw_parts(std::ptr::addr_of!((*l).mBuffers).cast::<AudioBuffer>(), (*l).mNumberBuffers as usize)
        };
        let Some(first) = bufs.first() else { return };
        if first.mData.is_null() {
            return;
        }
        let ch0 = first.mNumberChannels.max(1) as usize;
        let frames = first.mDataByteSize as usize / 4 / ch0;
        // entrelacé (un tampon, n voies) ou séparé (un tampon par voie) : voie `c` = (tampon, voie dans le tampon)
        let locate = |c: usize| -> Option<(&AudioBuffer, usize)> {
            let mut c = c;
            for b in bufs {
                let ch = b.mNumberChannels.max(1) as usize;
                if c < ch {
                    return Some((b, c));
                }
                c -= ch;
            }
            None
        };
        let left = locate(0);
        let right = locate(1).or(left);
        let read = |at: Option<(&AudioBuffer, usize)>, i: usize| -> f32 {
            let Some((b, c)) = at else { return 0.0 };
            let ch = b.mNumberChannels.max(1) as usize;
            if b.mData.is_null() || (b.mDataByteSize as usize / 4) < (i + 1) * ch {
                return 0.0;
            }
            // SAFETY : indice dans le tampon (vérifié ci-dessus), flottants 32 bits (format du tap)
            unsafe { *b.mData.cast::<f32>().add(i * ch + c) }
        };
        // nombre pair d'échantillons, tampon de taille paire : une paire n'est jamais coupée
        out.push_with(frames * 2, |j| read(if j % 2 == 0 { left } else { right }, j / 2));
    }

    /// Le tap en marche : son stéréo entrelacé à `rate` Hz dans le tampon. Arrêté et détruit (dans l'ordre) quand il est lâché.
    pub struct SystemTap {
        stop: Option<mpsc::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
        consumer: Consumer,
        pub rate: u32,
        /// Voies du tap et disposition (séparées : un tampon par voie), pour le journal.
        pub channels: u32,
        pub planar: bool,
    }

    impl SystemTap {
        /// Crée le tap, l'agrégat privé et le rappel sur le fil de contrôle ; attend qu'ils tournent.
        pub fn start() -> Result<Self> {
            if !super::supported() {
                return Err(Error::Audio("tap du son du système : macOS 14.2 ou plus requis".into()));
            }
            // 2,7 s de stéréo à 48 kHz : large marge si l'écoute prend du retard
            let (producer, consumer) = ring(1 << 18);
            let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, u32, bool)>>();
            let (stop_tx, stop_rx) = mpsc::channel::<()>();
            let thread = std::thread::Builder::new()
                .name("akastan-tap".into())
                .spawn(move || {
                    let mut parts: Parts<AudioDeviceIOProcID> = Parts::default();
                    // le rappel et sa file vivent jusqu'au démontage complet
                    let mut keep: Option<(IoBlock, dispatch2::DispatchRetained<dispatch2::DispatchQueue>)> = None;
                    // SAFETY : appels Core Audio sur ce fil seul, avec des pointeurs valides ; voir `build`
                    let res = unsafe { build(&mut parts, &mut keep, producer) };
                    let ok = res.is_ok();
                    let _ = ready_tx.send(res);
                    if ok {
                        let _ = stop_rx.recv(); // jusqu'à l'arrêt demandé (ou le handle lâché)
                    }
                    teardown(&mut parts, &mut CoreAudio);
                    drop(keep);
                })
                .map_err(|e| Error::Audio(e.to_string()))?;
            match ready_rx.recv() {
                Ok(Ok((rate, channels, planar))) => Ok(Self { stop: Some(stop_tx), thread: Some(thread), consumer, rate, channels, planar }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => Err(Error::Audio("tap du son du système : fil de contrôle perdu".into())),
            }
        }

        /// Son reçu depuis la dernière lecture (stéréo entrelacée, à [`SystemTap::rate`]).
        pub fn read(&mut self, out: &mut Vec<f32>) -> usize {
            self.consumer.pop_into(out)
        }

        /// Échantillons jetés faute de place (lecteur trop lent) depuis le démarrage.
        pub fn dropped(&self) -> u64 {
            self.consumer.dropped()
        }
    }

    impl Drop for SystemTap {
        fn drop(&mut self) {
            drop(self.stop.take());
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    type IoBlock = RcBlock<dyn Fn(NonNull<AudioTimeStamp>, NonNull<AudioBufferList>, NonNull<AudioTimeStamp>, NonNull<AudioBufferList>, NonNull<AudioTimeStamp>)>;

    /// Tap global (mixdown stéréo, non muet, privé) → agrégat privé (sortie par défaut en horloge) → rappel.
    /// Chaque objet créé est noté dans `parts` aussitôt : une erreur en route laisse `teardown` tout défaire.
    unsafe fn build(parts: &mut Parts<AudioDeviceIOProcID>, keep: &mut Option<(IoBlock, dispatch2::DispatchRetained<dispatch2::DispatchQueue>)>, producer: Producer) -> Result<(u32, u32, bool)> {
        // tap : tout le son du Mac (aucun processus exclu : la voix d'Alfred aussi, retirée si macOS ne la traite pas)
        let none: Retained<NSArray<NSNumber>> = NSArray::new();
        let desc = unsafe { CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &none) };
        unsafe {
            desc.setPrivate(true);
            desc.setMuteBehavior(CATapMuteBehavior::Unmuted);
            desc.setName(&NSString::from_str("Alfred : écho du Mac"));
        }
        let mut tap: AudioObjectID = 0;
        let st = unsafe { AudioHardwareCreateProcessTap(Some(&desc), &mut tap) };
        if st != 0 {
            return Err(err("création du tap", st));
        }
        parts.tap = Some(tap);
        let tap_uid = unsafe { desc.UUID().UUIDString() };
        // format du tap (fréquence d'échantillonnage)
        let format: AudioStreamBasicDescription = unsafe { property(tap, kAudioTapPropertyFormat) }.map_err(|s| err("format du tap", s))?;
        let rate = format.mSampleRate.round() as u32;
        if rate < 8_000 {
            return Err(err("fréquence du tap", rate as i32));
        }
        // le rappel lit des flottants 32 bits : tout autre format donnerait du bruit (ou des zéros) à l'annuleur
        super::check_format(format.mFormatID, format.mFormatFlags, format.mBitsPerChannel).map_err(|what| err(what, format.mFormatFlags as i32))?;
        let planar = format.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0;
        let channels = format.mChannelsPerFrame;
        // agrégat privé : la sortie par défaut donne l'horloge, le tap la source
        let output: AudioObjectID = unsafe { property(kAudioObjectSystemObject as u32, kAudioHardwarePropertyDefaultSystemOutputDevice) }.map_err(|s| err("sortie par défaut", s))?;
        let output_uid = unsafe { string_property(output, kAudioDevicePropertyDeviceUID) }.map_err(|s| err("identifiant de la sortie", s))?;
        let own_uid = NSString::from_str(&format!("fr.akastan.alfred.tap.{}", std::process::id()));
        let sub = dict(vec![(kAudioSubDeviceUIDKey, any(output_uid.clone()))]);
        let sub_tap = dict(vec![(kAudioSubTapUIDKey, any(tap_uid)), (kAudioSubTapDriftCompensationKey, any(NSNumber::numberWithBool(true)))]);
        let description = dict(vec![
            (kAudioAggregateDeviceNameKey, any(NSString::from_str("Alfred (écho du Mac)"))),
            (kAudioAggregateDeviceUIDKey, any(own_uid)),
            (kAudioAggregateDeviceMainSubDeviceKey, any(output_uid)),
            (kAudioAggregateDeviceIsPrivateKey, any(NSNumber::numberWithBool(true))),
            (kAudioAggregateDeviceIsStackedKey, any(NSNumber::numberWithBool(false))),
            (kAudioAggregateDeviceTapAutoStartKey, any(NSNumber::numberWithBool(true))),
            (kAudioAggregateDeviceSubDeviceListKey, any(NSArray::from_retained_slice(&[sub]))),
            (kAudioAggregateDeviceTapListKey, any(NSArray::from_retained_slice(&[sub_tap]))),
        ]);
        let mut device: AudioObjectID = 0;
        // SAFETY : NSDictionary et CFDictionary sont interchangeables (pont sans frais)
        let cf: &objc2_core_foundation::CFDictionary = unsafe { &*(Retained::as_ptr(&description) as *const objc2_core_foundation::CFDictionary) };
        let st = unsafe { AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut device)) };
        if st != 0 {
            return Err(err("création de l'agrégat", st));
        }
        parts.device = Some(device);
        // rappel sur une file dispatch dédiée : copie seulement
        let queue = dispatch2::DispatchQueue::new("fr.akastan.alfred.tap", None);
        let block: IoBlock = RcBlock::new(move |_now: NonNull<AudioTimeStamp>, input: NonNull<AudioBufferList>, _t: NonNull<AudioTimeStamp>, _out: NonNull<AudioBufferList>, _t2: NonNull<AudioTimeStamp>| {
            copy_to_ring(input, &producer);
        });
        let mut proc_id: AudioDeviceIOProcID = None;
        let st = unsafe { AudioDeviceCreateIOProcIDWithBlock(NonNull::from(&mut proc_id), device, Some(&queue), RcBlock::as_ptr(&block)) };
        *keep = Some((block, queue));
        if st != 0 || proc_id.is_none() {
            return Err(err("création du rappel", st));
        }
        parts.proc_id = Some(proc_id);
        let st = unsafe { AudioDeviceStart(device, proc_id) };
        if st != 0 {
            return Err(err("démarrage", st));
        }
        parts.started = true;
        Ok((rate, channels, planar))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);

    impl Hal<u8> for Log {
        fn stop(&mut self, d: u32, p: u8) {
            self.0.push(format!("stop {d} {p}"));
        }
        fn destroy_proc(&mut self, d: u32, p: u8) {
            self.0.push(format!("proc {d} {p}"));
        }
        fn destroy_aggregate(&mut self, d: u32) {
            self.0.push(format!("agrégat {d}"));
        }
        fn destroy_tap(&mut self, t: u32) {
            self.0.push(format!("tap {t}"));
        }
    }

    #[test]
    fn teardown_runs_in_strict_order_once() {
        let mut p = Parts { tap: Some(7), device: Some(3), proc_id: Some(1u8), started: true };
        let mut log = Log::default();
        teardown(&mut p, &mut log);
        assert_eq!(log.0, vec!["stop 3 1", "proc 3 1", "agrégat 3", "tap 7"]);
        teardown(&mut p, &mut log);
        assert_eq!(log.0.len(), 4, "rien à défaire la seconde fois");
        // échec après la création de l'agrégat : seul ce qui existe est défait, toujours dans l'ordre
        let mut p = Parts::<u8> { tap: Some(7), device: Some(3), proc_id: None, started: false };
        let mut log = Log::default();
        teardown(&mut p, &mut log);
        assert_eq!(log.0, vec!["agrégat 3", "tap 7"]);
        // rappel créé mais jamais démarré : pas d'arrêt
        let mut p = Parts { tap: Some(7), device: Some(3), proc_id: Some(2u8), started: false };
        let mut log = Log::default();
        teardown(&mut p, &mut log);
        assert_eq!(log.0, vec!["proc 3 2", "agrégat 3", "tap 7"]);
    }

    #[test]
    fn zeros_while_alfred_speaks_mean_missing_permission() {
        let mut z = ZeroWatch::default();
        // Mac silencieux : des zéros ne prouvent rien
        for _ in 0..100 {
            assert_eq!(z.feed(0.0, 1600, false), Permission::Unknown);
        }
        // Alfred parle, le tap reste à zéro pendant 1 s : autorisation manquante
        for _ in 0..9 {
            assert_eq!(z.feed(0.0, 1600, true), Permission::Unknown);
        }
        assert_eq!(z.feed(0.0, 1600, true), Permission::Missing);
        // un seul son reçu lève le doute pour de bon
        assert_eq!(z.feed(0.01, 1600, false), Permission::Granted);
        for _ in 0..20 {
            assert_eq!(z.feed(0.0, 1600, true), Permission::Granted, "une fois accordée, des zéros = vrai silence");
        }
    }

    #[test]
    fn only_float32_lpcm_is_read() {
        let lpcm = u32::from_be_bytes(*b"lpcm");
        assert!(check_format(lpcm, 1 | 8, 32).is_ok(), "flottants, entrelacés ou non");
        assert!(check_format(lpcm, 1 | 32, 32).is_ok());
        assert!(check_format(lpcm, 4, 16).is_err(), "entiers 16 bits");
        assert!(check_format(lpcm, 1, 64).is_err());
        assert!(check_format(u32::from_be_bytes(*b"aac "), 1, 32).is_err());
    }

    #[test]
    fn version_gate() {
        assert_eq!(parse_version("14.2"), Some((14, 2)));
        assert_eq!(parse_version("26.5.1"), Some((26, 5)));
        assert_eq!(parse_version("15"), Some((15, 0)));
        assert!((14, 1) < (14, 2) && (26, 0) >= (14, 2));
        assert_eq!(parse_version("x"), None);
    }

    /// Tap réel : `cargo test -p akastan-voice real_tap -- --ignored --nocapture` pendant qu'une vidéo joue.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn real_tap() {
        let mut t = SystemTap::start().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        let mut out = Vec::new();
        t.read(&mut out);
        let peak = out.iter().fold(0f32, |m, x| m.max(x.abs()));
        eprintln!("{} échantillons à {} Hz ({} voies, séparées : {}), crête {peak:.4}", out.len(), t.rate, t.channels, t.planar);
        drop(t);
    }
}
