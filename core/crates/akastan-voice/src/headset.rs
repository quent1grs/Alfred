//! Casque (phase 6.4) : la sortie audio par défaut est-elle un casque ? Bluetooth, USB, ou prise casque du Mac.
//!
//! Sans boucle : un écouteur CoreAudio sur la sortie par défaut, et un sur la source de chaque sortie intégrée
//! (haut-parleurs ↔ prise casque). Rien ne tourne entre deux changements ; aucune permission (seul le type de
//! liaison est lu). Effets : seuil de l'empreinte vocale abaissé, interruption permise même sans annulation d'écho
//! ni empreinte en mode open space.
//!
//! Limite : une enceinte Bluetooth ou USB est vue comme un casque (macOS ne distingue pas les deux).

use std::sync::atomic::{AtomicBool, Ordering};

static ON: AtomicBool = AtomicBool::new(false);

/// Un casque est-il la sortie audio actuelle ?
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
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
    use std::ffi::c_void;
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
    const DEFAULT_OUTPUT: u32 = code(b"dOut");
    const TRANSPORT: u32 = code(b"tran");
    const DATA_SOURCE: u32 = code(b"ssrc");

    type Listener = extern "C" fn(id: u32, n: u32, addrs: *const Addr, data: *mut c_void) -> i32;

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyData(id: u32, addr: *const Addr, qsize: u32, q: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
        fn AudioObjectAddPropertyListener(id: u32, addr: *const Addr, listener: Listener, data: *mut c_void) -> i32;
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

    fn refresh() {
        let Some(dev) = u32_prop(SYSTEM, DEFAULT_OUTPUT, GLOBAL) else { return };
        let transport = u32_prop(dev, TRANSPORT, GLOBAL).unwrap_or(0);
        // prise casque du Mac : la source de la sortie intégrée change sans changer de sortie
        if WATCHED.lock().unwrap().get_or_insert_with(HashSet::new).insert(dev) {
            listen(dev, DATA_SOURCE, OUTPUT);
        }
        let on = super::is_headset(transport, u32_prop(dev, DATA_SOURCE, OUTPUT));
        if super::ON.swap(on, std::sync::atomic::Ordering::Relaxed) != on {
            tracing::info!(casque = on, "sortie audio");
        }
    }

    pub fn start() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            listen(SYSTEM, DEFAULT_OUTPUT, GLOBAL);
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
}
