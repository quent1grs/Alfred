//! Conscience de l'attention (phase 1) : Monsieur est-il occupé ? Vrai en appel ou en visio (une **autre** app que
//! celles d'Akastan se sert du micro, ou une caméra tourne) et pendant une frappe soutenue (flow).
//!
//! - Micro : objets « processus » de CoreAudio (macOS 14+), un par app qui se sert de l'audio, avec son PID et son
//!   état « enregistre ». Exclus : les processus d'Akastan (le client qui écoute « Alfred », le noyau pendant un
//!   appel), pour qu'Alfred ne se croie pas en appel parce qu'il écoute lui-même, et les démons du système
//!   (historique audio, Siri, dictée), sauf ceux qui portent les appels (FaceTime audio, appels de l'iPhone relayés).
//! - Caméra : « en marche quelque part » de chaque caméra (CoreMediaIO). Akastan ne s'en sert jamais.
//! - Sans boucle : des écouteurs CoreAudio / CoreMediaIO sur une file de travail du système ; rien ne tourne entre
//!   deux changements. Aucune permission : seul l'état « en usage » est lu, jamais un son ni une image.
//! - Frappe soutenue : le compteur de touches du système (`CGEventSourceCounterForEventType`, sans permission,
//!   répétitions exclues) lu une fois toutes les 10 s (30 s au repos) : une soustraction, jamais une touche ni son
//!   contenu, rien n'est journalisé sinon l'entrée et la sortie du flow. Aucune API sans permission ne prévient
//!   touche par touche ; ce relevé lent coûte un appel système toutes les 10 s.
//! - Devant le Mac ([`at_desk`]) : secondes depuis la dernière action au clavier, à la souris ou au pavé
//!   (`CGEventSourceSecondsSinceLastEventType`, sans permission), lues seulement quand une alerte part.

use tokio::sync::watch;

/// Démarre la surveillance ; la valeur vaut `true` tant qu'un appel ou une visio semble en cours (sans lissage :
/// au consommateur d'attendre quelques secondes avant d'y croire).
pub fn watch() -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    mac::start(tx);
    #[cfg(target_os = "macos")]
    tokio::spawn(typing());
    rx
}

/// Monsieur a touché le clavier, la souris ou le pavé tactile de ce Mac il y a moins de 2 minutes : il est devant
/// l'écran, une alerte s'y affiche en silence. Un appel système, seulement au moment d'une alerte (aucun relevé).
pub fn at_desk() -> bool {
    idle_secs().is_some_and(|s| s < AT_DESK_SECS)
}

/// En deçà, Monsieur est devant le Mac.
const AT_DESK_SECS: f64 = 120.0;

#[cfg(target_os = "macos")]
fn idle_secs() -> Option<f64> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }
    // 1 = kCGEventSourceStateHIDSystemState (le matériel, pas les événements simulés) ; ~0 = kCGAnyInputEventType
    // SAFETY : fonction de CoreGraphics sans argument pointeur ni effet de bord.
    let s = unsafe { CGEventSourceSecondsSinceLastEventType(1, u32::MAX) };
    (s.is_finite() && s >= 0.0).then_some(s)
}

#[cfg(not(target_os = "macos"))]
fn idle_secs() -> Option<f64> {
    None
}

/// Relevé de la cadence de frappe : flow après 2 min à 2 frappes/s ou plus en moyenne (et au moins 1/s sur 10 des
/// 12 derniers relevés), fin du flow après 30 s de pause.
#[cfg(target_os = "macos")]
async fn typing() {
    let mut last = mac::keys();
    let mut rates: std::collections::VecDeque<f32> = std::collections::VecDeque::with_capacity(12);
    let mut flow = false;
    loop {
        // au repos (aucune frappe au dernier relevé, pas de flow) : un relevé toutes les 30 s seulement
        let idle = !flow && rates.back().is_some_and(|r| *r == 0.0);
        let step = if idle { 30 } else { 10 };
        tokio::time::sleep(std::time::Duration::from_secs(step)).await;
        let now = mac::keys();
        let rate = now.wrapping_sub(last) as f32 / step as f32;
        last = now;
        if rates.len() == 12 {
            rates.pop_front();
        }
        rates.push_back(rate);
        let next = flow_state(flow, &rates);
        if next != flow {
            flow = next;
            tracing::info!(flow, "attention : {}", if flow { "frappe soutenue" } else { "pause" });
            mac::set_flow(flow);
        }
    }
}

/// Décision du flow d'après les derniers relevés (frappes par seconde, du plus ancien au plus récent).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn flow_state(flow: bool, rates: &std::collections::VecDeque<f32>) -> bool {
    if flow {
        // pause : les 3 derniers relevés (30 s) presque sans frappe
        return !(rates.len() >= 3 && rates.iter().rev().take(3).all(|r| *r < 0.2));
    }
    rates.len() == 12 && rates.iter().sum::<f32>() / 12.0 >= 2.0 && rates.iter().filter(|r| **r >= 1.0).count() >= 10
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::sync::{Mutex, OnceLock};

    use block2::RcBlock;
    use tokio::sync::watch;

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
    const PROCESSES: u32 = code(b"prs#");
    const PID: u32 = code(b"ppid");
    const RUNNING_INPUT: u32 = code(b"piri");
    const CAMERAS: u32 = code(b"dev#");
    const RUNNING_SOMEWHERE: u32 = code(b"gone");

    type Listener = block2::Block<dyn Fn(u32, *const c_void)>;

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyDataSize(id: u32, addr: *const Addr, qsize: u32, q: *const c_void, size: *mut u32) -> i32;
        fn AudioObjectGetPropertyData(id: u32, addr: *const Addr, qsize: u32, q: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
        fn AudioObjectAddPropertyListenerBlock(id: u32, addr: *const Addr, queue: *mut c_void, block: &Listener) -> i32;
    }
    #[link(name = "CoreMediaIO", kind = "framework")]
    unsafe extern "C" {
        fn CMIOObjectGetPropertyDataSize(id: u32, addr: *const Addr, qsize: u32, q: *const c_void, size: *mut u32) -> i32;
        fn CMIOObjectGetPropertyData(id: u32, addr: *const Addr, qsize: u32, q: *const c_void, size: u32, used: *mut u32, data: *mut c_void) -> i32;
        fn CMIOObjectAddPropertyListenerBlock(id: u32, addr: *const Addr, queue: *mut c_void, block: &Listener) -> i32;
    }
    unsafe extern "C" {
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
    }

    /// Démons système qui portent de vrais appels (FaceTime audio, appels de l'iPhone relayés sur le Mac) : ils
    /// comptent, contrairement aux autres démons (Siri, dictée, historique audio…).
    const CALL_DAEMONS: [&str; 2] = ["avconferenced", "callservicesd"];

    static TX: OnceLock<watch::Sender<bool>> = OnceLock::new();
    /// En appel (micro d'une autre app ou caméra) ; en frappe soutenue.
    static CALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static FLOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceCounterForEventType(state: i32, event: u32) -> u32;
    }

    /// Nombre de frappes depuis le démarrage du Mac (état matériel, répétitions exclues) ; aucune touche n'est lue.
    pub fn keys() -> u32 {
        // SAFETY : fonction sans argument pointeur ; 1 = kCGEventSourceStateHIDSystemState, 10 = kCGEventKeyDown.
        unsafe { CGEventSourceCounterForEventType(1, 10) }
    }

    pub fn set_flow(flow: bool) {
        FLOW.store(flow, std::sync::atomic::Ordering::Relaxed);
        publish();
    }

    /// Occupé = en appel ou en flow.
    fn publish() {
        use std::sync::atomic::Ordering::Relaxed;
        if let Some(tx) = TX.get() {
            let busy = CALL.load(Relaxed) || FLOW.load(Relaxed);
            tx.send_if_modified(|v| std::mem::replace(v, busy) != busy);
        }
    }
    /// Objets déjà écoutés (0 : CoreAudio, 1 : CoreMediaIO).
    static WATCHED: Mutex<Option<HashSet<(u8, u32)>>> = Mutex::new(None);
    static LISTENER: OnceLock<usize> = OnceLock::new();

    fn addr(selector: u32) -> Addr {
        Addr { selector, scope: GLOBAL, element: 0 }
    }

    fn audio_ids(id: u32, selector: u32) -> Vec<u32> {
        let a = addr(selector);
        let mut size = 0u32;
        // SAFETY : tailles et tampons fournis à CoreAudio cohérents (u32 par objet).
        unsafe {
            if AudioObjectGetPropertyDataSize(id, &a, 0, std::ptr::null(), &mut size) != 0 || size == 0 {
                return Vec::new();
            }
            let mut ids = vec![0u32; size as usize / 4];
            if AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, ids.as_mut_ptr().cast()) != 0 {
                return Vec::new();
            }
            ids.truncate(size as usize / 4);
            ids
        }
    }

    fn audio_u32(id: u32, selector: u32) -> Option<u32> {
        let a = addr(selector);
        let (mut v, mut size) = (0u32, 4u32);
        // SAFETY : propriété scalaire de 4 octets.
        (unsafe { AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, (&mut v as *mut u32).cast()) } == 0).then_some(v)
    }

    fn camera_ids() -> Vec<u32> {
        let a = addr(CAMERAS);
        let mut size = 0u32;
        // SAFETY : comme `audio_ids`, côté CoreMediaIO.
        unsafe {
            if CMIOObjectGetPropertyDataSize(SYSTEM, &a, 0, std::ptr::null(), &mut size) != 0 || size == 0 {
                return Vec::new();
            }
            let mut ids = vec![0u32; size as usize / 4];
            let mut used = 0u32;
            if CMIOObjectGetPropertyData(SYSTEM, &a, 0, std::ptr::null(), size, &mut used, ids.as_mut_ptr().cast()) != 0 {
                return Vec::new();
            }
            ids.truncate(used as usize / 4);
            ids
        }
    }

    fn camera_running(id: u32) -> bool {
        let a = addr(RUNNING_SOMEWHERE);
        let (mut v, mut used) = (0u32, 0u32);
        // SAFETY : propriété scalaire de 4 octets.
        unsafe { CMIOObjectGetPropertyData(id, &a, 0, std::ptr::null(), 4, &mut used, (&mut v as *mut u32).cast()) == 0 && v != 0 }
    }

    /// Nom de l'exécutable d'un processus (rien d'autre n'est lu).
    fn exe(pid: i32) -> String {
        let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY : tampon de la taille maximale documentée.
        let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf8_lossy(&buf[..n as usize]).into_owned()
    }

    /// Processus d'Akastan (client, noyau) ou démon du système qui ne porte pas d'appel : ne compte pas. Les apps
    /// (y compris FaceTime, dans /System/Applications) comptent.
    fn ignored(pid: i32) -> bool {
        if pid as u32 == std::process::id() {
            return true;
        }
        let path = exe(pid);
        let name = path.rsplit('/').next().unwrap_or_default();
        let daemon = path.starts_with("/System/Library/") || path.starts_with("/usr/") || path.starts_with("/Library/Apple/");
        let lower = name.to_ascii_lowercase();
        path.contains("/Akastan.app/") || path.contains("/Alfred.app/") || lower.starts_with("akastan") || lower == "alfred" || (daemon && !CALL_DAEMONS.contains(&name)) || path.is_empty()
    }

    fn listen(kind: u8, id: u32, selector: u32) {
        let mut w = WATCHED.lock().unwrap();
        let set = w.get_or_insert_with(HashSet::new);
        if !set.insert((kind, id)) {
            return;
        }
        let Some(&block) = LISTENER.get() else { return };
        let a = addr(selector);
        // SAFETY : bloc vivant pour toute la durée du processus (`start` l'oublie volontairement) ; file globale.
        unsafe {
            let q = dispatch_get_global_queue(0, 0);
            let block = &*(block as *const Listener);
            let _ = if kind == 0 { AudioObjectAddPropertyListenerBlock(id, &a, q, block) } else { CMIOObjectAddPropertyListenerBlock(id, &a, q, block) };
        }
    }

    /// Recalcule l'état ; écoute au passage les nouveaux processus et caméras.
    fn refresh() {
        let mut who = None;
        let processes = audio_ids(SYSTEM, PROCESSES);
        let cameras = camera_ids();
        // objets disparus oubliés : un identifiant réutilisé plus tard par macOS sera de nouveau écouté
        if let Some(set) = WATCHED.lock().unwrap().as_mut() {
            set.retain(|(kind, id)| *id == SYSTEM || if *kind == 0 { processes.contains(id) } else { cameras.contains(id) });
        }
        for p in processes {
            listen(0, p, RUNNING_INPUT);
            if who.is_none() && audio_u32(p, RUNNING_INPUT) == Some(1) {
                let pid = audio_u32(p, PID).map(|v| v as i32).unwrap_or(-1);
                if pid > 0 && !ignored(pid) {
                    who = Some(exe(pid).rsplit('/').next().unwrap_or("?").to_string());
                }
            }
        }
        for c in cameras {
            listen(1, c, RUNNING_SOMEWHERE);
            if who.is_none() && camera_running(c) {
                who = Some("caméra".into());
            }
        }
        let call = who.is_some();
        if CALL.swap(call, std::sync::atomic::Ordering::Relaxed) != call {
            // le nom de l'app seulement (jamais ce qu'elle capte)
            tracing::info!(appel = call, source = who.as_deref().unwrap_or("-"), "attention");
        }
        publish();
    }

    pub fn start(tx: watch::Sender<bool>) {
        if TX.set(tx).is_err() {
            return;
        }
        let block: RcBlock<dyn Fn(u32, *const c_void)> = RcBlock::new(|_n: u32, _a: *const c_void| refresh());
        let raw = &*block as *const Listener as usize;
        std::mem::forget(block); // les écouteurs vivent aussi longtemps que le noyau
        let _ = LISTENER.set(raw);
        // listes des processus audio et des caméras : un nouveau venu est écouté à son tour
        listen(0, SYSTEM, PROCESSES);
        listen(1, SYSTEM, CAMERAS);
        refresh();
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    pub fn start(_: tokio::sync::watch::Sender<bool>) {}
}

#[cfg(test)]
mod tests {
    use super::flow_state;
    use std::collections::VecDeque;

    #[test]
    fn flow_needs_two_sustained_minutes_and_ends_after_a_pause() {
        let q = |v: &[f32]| v.iter().copied().collect::<VecDeque<f32>>();
        assert!(!flow_state(false, &q(&[3.0; 6]))); // une minute ne suffit pas
        assert!(flow_state(false, &q(&[3.0; 12])));
        let mut bursty = vec![6.0; 12];
        bursty[..4].fill(0.0);
        assert!(!flow_state(false, &q(&bursty))); // rafales entrecoupées : pas de flow
        assert!(flow_state(true, &q(&[3.0, 3.0, 0.1, 3.0, 0.0]))); // courte hésitation : toujours en flow
        assert!(!flow_state(true, &q(&[3.0, 0.1, 0.0, 0.1]))); // 30 s de pause : fin
    }
}
