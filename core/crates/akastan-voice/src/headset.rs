//! Casque (phase 6.4) : la sortie audio par défaut est-elle un casque ? Bluetooth, USB, ou prise casque du Mac.
//!
//! Sans boucle : un écouteur CoreAudio sur la sortie par défaut, et un sur la source de chaque sortie intégrée
//! (haut-parleurs ↔ prise casque). Rien ne tourne entre deux changements ; aucune permission (seul le type de
//! liaison est lu). Effets : seuil de l'empreinte vocale abaissé, interruption permise même sans annulation d'écho
//! ni empreinte en mode open space.
//!
//! Limite : une enceinte Bluetooth ou USB est vue comme un casque (macOS ne distingue pas les deux).
//!
//! Casque Bluetooth : ouvrir **son** micro fait passer macOS en profil d'appel (HFP, 16 kHz mono), ce qui baisse et
//! abîme le son des vidéos et de la musique. Le micro d'Alfred prend alors celui du Mac ([`builtin_mic_uid`]), sauf
//! Mac fermé ; [`route_generation`] change à chaque changement de sortie, d'entrée ou de capot, pour rouvrir le micro.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static ON: AtomicBool = AtomicBool::new(false);
static BLUETOOTH: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Un casque est-il la sortie audio actuelle ?
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// La sortie audio actuelle est-elle en Bluetooth (AirPods, casque, enceinte) ?
pub fn bluetooth_output() -> bool {
    BLUETOOTH.load(Ordering::Relaxed)
}

/// Compteur des changements de sortie, d'entrée, de liste des appareils ou de capot : le micro se rouvre quand il change.
pub fn route_generation() -> u64 {
    #[cfg(target_os = "macos")]
    mac::poll_lid();
    GENERATION.load(Ordering::Relaxed)
}

/// Identifiant CoreAudio (UID) du micro intégré du Mac, à prendre à la place du micro d'un casque Bluetooth ;
/// `None` sans micro intégré ou Mac fermé (le micro intégré est alors muet).
pub fn builtin_mic_uid() -> Option<String> {
    #[cfg(target_os = "macos")]
    return mac::builtin_mic_uid();
    #[cfg(not(target_os = "macos"))]
    None
}

/// Liaison Bluetooth (classique ou basse consommation) ?
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_bluetooth(transport: u32) -> bool {
    transport == u32::from_be_bytes(*b"blue") || transport == u32::from_be_bytes(*b"blea")
}

/// Démarre la surveillance (une seule fois par processus).
pub fn start() {
    #[cfg(target_os = "macos")]
    mac::start();
}

/// Type de liaison (code CoreAudio) et source de données de la sortie intégrée : casque ?
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_headset(transport: u32, source: Option<u32>) -> bool {
    const fn code(s: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*s)
    }
    match transport {
        t if t == code(b"blue") || t == code(b"blea") || t == code(b"usb ") => true,
        t if t == code(b"bltn") => source == Some(code(b"hdpn")),
        _ => false,
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashSet;
    use std::ffi::{c_char, c_void};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Mutex, Once};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Addr {
        selector: u32,
        scope: u32,
        element: u32,
    }

    const fn code(s: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*s)
    }
    const SYSTEM: u32 = 1;
    const GLOBAL: u32 = code(b"glob");
    const OUTPUT: u32 = code(b"outp");
    const INPUT: u32 = code(b"inpt");
    const DEFAULT_OUTPUT: u32 = code(b"dOut");
    const DEFAULT_INPUT: u32 = code(b"dIn ");
    const DEVICES: u32 = code(b"dev#");
    const STREAMS: u32 = code(b"stm#");
    const UID: u32 = code(b"uid ");
    const TRANSPORT: u32 = code(b"tran");
    const DATA_SOURCE: u32 = code(b"ssrc");
    const UTF8: u32 = 0x0800_0100;

    type Listener = extern "C" fn(id: u32, n: u32, addrs: *const Addr, data: *mut c_void) -> i32;

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyData(id: u32, addr: *const Addr, qsize: u32, q: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
        fn AudioObjectGetPropertyDataSize(id: u32, addr: *const Addr, qsize: u32, q: *const c_void, size: *mut u32) -> i32;
        fn AudioObjectAddPropertyListener(id: u32, addr: *const Addr, listener: Listener, data: *mut c_void) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringGetCString(s: *const c_void, buf: *mut c_char, len: isize, encoding: u32) -> u8;
        fn CFStringCreateWithCString(alloc: *const c_void, s: *const c_char, encoding: u32) -> *const c_void;
        fn CFBooleanGetValue(b: *const c_void) -> u8;
        fn CFRelease(p: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
        fn IORegistryEntryCreateCFProperty(entry: u32, key: *const c_void, alloc: *const c_void, options: u32) -> *const c_void;
        fn IOObjectRelease(obj: u32) -> i32;
    }

    /// Dernier état du capot (vrai : Mac fermé), relu au plus toutes les 2 s.
    static LID_CLOSED: AtomicBool = AtomicBool::new(false);
    static LID_READ_MS: AtomicU64 = AtomicU64::new(0);

    /// `AppleClamshellState` du gestionnaire d'énergie (IOPMrootDomain) : le Mac est-il fermé ?
    fn lid_closed() -> bool {
        // SAFETY : appels IOKit et CoreFoundation documentés ; chaque objet créé est libéré une fois.
        unsafe {
            let matching = IOServiceMatching(c"IOPMrootDomain".as_ptr());
            if matching.is_null() {
                return false;
            }
            // consomme `matching`
            let svc = IOServiceGetMatchingService(0, matching);
            if svc == 0 {
                return false;
            }
            let key = CFStringCreateWithCString(std::ptr::null(), c"AppleClamshellState".as_ptr(), UTF8);
            let v = if key.is_null() { std::ptr::null() } else { IORegistryEntryCreateCFProperty(svc, key, std::ptr::null(), 0) };
            let closed = !v.is_null() && CFBooleanGetValue(v) != 0;
            if !v.is_null() {
                CFRelease(v);
            }
            if !key.is_null() {
                CFRelease(key);
            }
            IOObjectRelease(svc);
            closed
        }
    }

    /// Relit le capot (au plus toutes les 2 s) ; un changement fait rouvrir le micro.
    pub fn poll_lid() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        if now.saturating_sub(LID_READ_MS.load(Ordering::Relaxed)) < 2000 {
            return;
        }
        LID_READ_MS.store(now, Ordering::Relaxed);
        let closed = lid_closed();
        if LID_CLOSED.swap(closed, Ordering::Relaxed) != closed {
            // le capot ne compte que pour le micro du Mac pris à la place d'un casque Bluetooth ; sinon le micro par
            // défaut ne change pas, et le rouvrir pendant que le tap relance son agrégat bloquait `AudioOutputUnitStart`
            // pour de bon dans Core Audio (micro muet après fermeture puis réouverture du capot, 18/12)
            let reopen = super::bluetooth_output();
            tracing::info!(ferme = closed, micro_rouvert = reopen, "capot du Mac");
            if reopen {
                super::GENERATION.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn list(id: u32, selector: u32, scope: u32) -> Vec<u32> {
        let a = Addr { selector, scope, element: 0 };
        let mut size = 0u32;
        // SAFETY : taille demandée d'abord, puis tableau de `u32` de cette taille.
        if unsafe { AudioObjectGetPropertyDataSize(id, &a, 0, std::ptr::null(), &mut size) } != 0 || size == 0 {
            return Vec::new();
        }
        let mut v = vec![0u32; size as usize / 4];
        if unsafe { AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, v.as_mut_ptr().cast()) } != 0 {
            return Vec::new();
        }
        v.truncate(size as usize / 4);
        v
    }

    fn uid(id: u32) -> Option<String> {
        let a = Addr { selector: UID, scope: GLOBAL, element: 0 };
        let mut s: *const c_void = std::ptr::null();
        let mut size = std::mem::size_of::<*const c_void>() as u32;
        // SAFETY : la propriété rend une CFString créée pour nous (libérée ci-dessous).
        if unsafe { AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, (&mut s as *mut *const c_void).cast()) } != 0 || s.is_null() {
            return None;
        }
        let mut buf = [0 as c_char; 512];
        let ok = unsafe { CFStringGetCString(s, buf.as_mut_ptr(), buf.len() as isize, UTF8) } != 0;
        unsafe { CFRelease(s) };
        // SAFETY : chaîne terminée par zéro écrite par CFStringGetCString.
        ok.then(|| unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned())
    }

    pub fn builtin_mic_uid() -> Option<String> {
        poll_lid();
        if LID_CLOSED.load(Ordering::Relaxed) {
            return None;
        }
        list(SYSTEM, DEVICES, GLOBAL)
            .into_iter()
            .find(|&d| u32_prop(d, TRANSPORT, GLOBAL) == Some(code(b"bltn")) && !list(d, STREAMS, INPUT).is_empty())
            .and_then(uid)
    }

    /// Sorties dont la source est déjà écoutée.
    static WATCHED: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

    fn u32_prop(id: u32, selector: u32, scope: u32) -> Option<u32> {
        let a = Addr { selector, scope, element: 0 };
        let (mut v, mut size) = (0u32, 4u32);
        // SAFETY : propriété scalaire de 4 octets.
        (unsafe { AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, (&mut v as *mut u32).cast()) } == 0).then_some(v)
    }

    extern "C" fn changed(_id: u32, _n: u32, _addrs: *const Addr, _data: *mut c_void) -> i32 {
        refresh();
        0
    }

    fn listen(id: u32, selector: u32, scope: u32) {
        let a = Addr { selector, scope, element: 0 };
        // SAFETY : fonction de rappel statique, sans données.
        let _ = unsafe { AudioObjectAddPropertyListener(id, &a, changed, std::ptr::null_mut()) };
    }

    /// Dernier routage vu : sortie par défaut, entrée par défaut, source de la sortie (prise casque).
    static ROUTE: Mutex<Option<(u32, u32, u32)>> = Mutex::new(None);

    /// Le routage a-t-il vraiment changé ? Un périphérique ajouté ou retiré sans toucher l'entrée ni la sortie par
    /// défaut (l'agrégat privé du tap du son du système, par exemple) ne rouvre pas le micro : le rouvrir pendant
    /// que l'agrégat démarre bloque `AudioOutputUnitStart` dans Core Audio.
    pub(super) fn route_changed(route: (u32, u32, u32)) -> bool {
        ROUTE.lock().unwrap().replace(route) != Some(route)
    }

    fn refresh() {
        let Some(dev) = u32_prop(SYSTEM, DEFAULT_OUTPUT, GLOBAL) else { return };
        let input = u32_prop(SYSTEM, DEFAULT_INPUT, GLOBAL).unwrap_or(0);
        if route_changed((dev, input, u32_prop(dev, DATA_SOURCE, OUTPUT).unwrap_or(0))) {
            super::GENERATION.fetch_add(1, Ordering::Relaxed);
        }
        let transport = u32_prop(dev, TRANSPORT, GLOBAL).unwrap_or(0);
        let bt = super::is_bluetooth(transport);
        if super::BLUETOOTH.swap(bt, Ordering::Relaxed) != bt {
            tracing::info!(bluetooth = bt, "sortie audio");
        }
        // prise casque du Mac : la source de la sortie intégrée change sans changer de sortie
        if WATCHED.lock().unwrap().get_or_insert_with(HashSet::new).insert(dev) {
            listen(dev, DATA_SOURCE, OUTPUT);
        }
        let on = super::is_headset(transport, u32_prop(dev, DATA_SOURCE, OUTPUT));
        if super::ON.swap(on, Ordering::Relaxed) != on {
            tracing::info!(casque = on, "sortie audio");
        }
    }

    pub fn start() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            listen(SYSTEM, DEFAULT_OUTPUT, GLOBAL);
            listen(SYSTEM, DEFAULT_INPUT, GLOBAL);
            listen(SYSTEM, DEVICES, GLOBAL);
            refresh();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::is_headset;

    #[test]
    fn headset_kinds() {
        let c = |s: &[u8; 4]| u32::from_be_bytes(*s);
        assert!(is_headset(c(b"blue"), None), "AirPods");
        assert!(is_headset(c(b"usb "), None));
        assert!(is_headset(c(b"bltn"), Some(c(b"hdpn"))), "prise casque");
        assert!(!is_headset(c(b"bltn"), Some(c(b"ispk"))), "haut-parleurs du Mac");
        assert!(!is_headset(c(b"hdmi"), None));
        assert!(!is_headset(c(b"airp"), None));
    }

    /// Un agrégat privé ajouté (liste des périphériques changée, routage identique) ne rouvre pas le micro.
    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_real_route_change_reopens_the_mic() {
        assert!(super::mac::route_changed((41, 82, 0)), "premier routage vu");
        assert!(!super::mac::route_changed((41, 82, 0)), "même entrée, même sortie : rien à rouvrir");
        assert!(super::mac::route_changed((96, 82, 0)), "casque branché : sortie changée");
        assert!(super::mac::route_changed((96, 82, 1)), "source de la sortie changée (prise casque)");
    }

    #[test]
    fn bluetooth_kinds() {
        let c = |s: &[u8; 4]| u32::from_be_bytes(*s);
        assert!(super::is_bluetooth(c(b"blue")));
        assert!(super::is_bluetooth(c(b"blea")));
        assert!(!super::is_bluetooth(c(b"usb ")));
        assert!(!super::is_bluetooth(c(b"bltn")));
    }
}
