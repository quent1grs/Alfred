//! Mode apprentissage : sur **tout le Mac**, le client relève les gestes de Monsieur et les envoie au noyau.
//! Pendant la période d'apprentissage du début (en continu, barre de chargement dans le menu, pause possible), ou
//! quand Monsieur montre une tâche (« regarde-moi faire »).
//!
//! Relevé : app et fenêtre au premier plan ; à chaque clic, l'élément visé (rôle et nom d'accessibilité) ; le
//! texte d'un champ quand Monsieur le quitte (jamais un champ secret : mot de passe) ; l'adresse de la page dans
//! un navigateur. Ni capture d'écran, ni frappe touche par touche.
//!
//! Coût : rien hors de ce mode. Pendant : un fil qui regarde le bouton de la souris 20 fois par seconde et
//! interroge l'accessibilité de macOS 4 fois par seconde (moins d'une milliseconde) ; dans un navigateur,
//! `osascript` toutes les 5 s pour l'adresse ; quelques octets par geste vers le noyau. ⚠️ Le texte des champs
//! ordinaires est relevé (il faut les valeurs pour comprendre la tâche) ; jamais celui d'un champ secret.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Relève les gestes jusqu'à ce que `stop` passe à vrai ; chaque lot part par `send`.
pub fn record(stop: std::sync::Arc<std::sync::atomic::AtomicBool>, send: impl Fn(Vec<Value>)) {
    #[cfg(target_os = "macos")]
    imp::record(stop, send);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (stop, send);
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::sync::atomic::Ordering;

    type Ref = *const c_void;

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXUIElementCreateSystemWide() -> Ref;
        fn AXUIElementCopyAttributeValue(el: Ref, attr: Ref, out: *mut Ref) -> i32;
        fn AXUIElementCopyElementAtPosition(app: Ref, x: f32, y: f32, out: *mut Ref) -> i32;
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
        fn CGEventCreate(source: Ref) -> Ref;
        fn CGEventGetLocation(ev: Ref) -> CGPoint;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, enc: u32) -> Ref;
        fn CFStringGetCString(s: Ref, buf: *mut c_char, size: isize, enc: u32) -> bool;
        fn CFGetTypeID(x: Ref) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFRelease(x: Ref);
    }
    const UTF8: u32 = 0x0800_0100;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    /// Objet Core Foundation possédé : libéré à la fin.
    struct Owned(Ref);
    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY : objet obtenu par une fonction « Copy » ou « Create », libéré une seule fois.
                unsafe { CFRelease(self.0) }
            }
        }
    }

    fn cfstr(s: &str) -> Owned {
        let c = CString::new(s).unwrap_or_default();
        // SAFETY : chaîne C valide pendant l'appel.
        Owned(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
    }

    fn attr(el: Ref, name: &str) -> Option<Owned> {
        let key = cfstr(name);
        let mut out: Ref = std::ptr::null();
        // SAFETY : élément d'accessibilité valide, sortie possédée par l'appelant.
        let r = unsafe { AXUIElementCopyAttributeValue(el, key.0, &mut out) };
        (r == 0 && !out.is_null()).then_some(Owned(out))
    }

    fn text(el: Ref, name: &str) -> String {
        let Some(v) = attr(el, name) else {
            return String::new();
        };
        // SAFETY : type vérifié avant lecture ; tampon borné.
        unsafe {
            if CFGetTypeID(v.0) != CFStringGetTypeID() {
                return String::new();
            }
            let mut buf = vec![0 as c_char; 4096];
            if !CFStringGetCString(v.0, buf.as_mut_ptr(), buf.len() as isize, UTF8) {
                return String::new();
            }
            CStr::from_ptr(buf.as_ptr())
                .to_string_lossy()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        }
    }

    /// Rôle et nom lisible d'un élément (titre, description, aide, texte d'exemple).
    fn describe(el: Ref) -> (String, String) {
        let role = text(el, "AXRole");
        let name = ["AXTitle", "AXDescription", "AXPlaceholderValue", "AXHelp"]
            .iter()
            .map(|a| text(el, a))
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        (role, name.chars().take(100).collect())
    }

    fn front(sys: Ref) -> (String, String) {
        let Some(app) = attr(sys, "AXFocusedApplication") else {
            return Default::default();
        };
        let name = text(app.0, "AXTitle");
        let win = attr(app.0, "AXFocusedWindow")
            .map(|w| text(w.0, "AXTitle"))
            .unwrap_or_default();
        (name, win.chars().take(120).collect())
    }

    /// Champ de saisie ouvert : (rôle, nom, valeur) ; rien pour un champ secret.
    fn focused_field(sys: Ref) -> Option<(String, String, String)> {
        let el = attr(sys, "AXFocusedUIElement")?;
        let (role, name) = describe(el.0);
        if !matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox")
            || text(el.0, "AXSubrole") == "AXSecureTextField"
        {
            return None;
        }
        Some((
            role,
            name,
            text(el.0, "AXValue").chars().take(500).collect(),
        ))
    }

    pub fn record(stop: std::sync::Arc<std::sync::atomic::AtomicBool>, send: impl Fn(Vec<Value>)) {
        // SAFETY : élément système, libéré à la fin.
        let sys = Owned(unsafe { AXUIElementCreateSystemWide() });
        let mut batch = Vec::new();
        let mut last_flush = Instant::now();
        let mut was_down = false;
        let mut place = (String::new(), String::new());
        let mut field: Option<(String, String, String)> = None;
        let mut last_url = String::new();
        let mut url_check = Instant::now();
        let mut tick = 0u32;
        while !stop.load(Ordering::Relaxed) {
            tick = tick.wrapping_add(1);
            // souris 20 fois par seconde ; app, fenêtre et champ 4 fois par seconde
            if tick.is_multiple_of(5) {
                let (app, win) = front(sys.0);
                if (app.clone(), win.clone()) != place && !app.is_empty() {
                    place = (app.clone(), win.clone());
                    batch.push(
                        json!({"t": now_ms(), "geste": "fenetre", "app": app, "fenetre": win}),
                    );
                }
                // texte d'un champ : relevé quand Monsieur le quitte (pas touche par touche)
                let f = focused_field(sys.0);
                if let Some((role, name, value)) = &field
                    && f.as_ref().is_none_or(|(r, n, _)| r != role || n != name)
                    && !value.is_empty()
                {
                    batch.push(json!({"t": now_ms(), "geste": "saisie", "app": place.0, "champ": name, "texte": value}));
                }
                field = f;
            }
            // SAFETY : fonctions de macOS sans état partagé ; l'évènement créé est libéré.
            let down = unsafe { CGEventSourceButtonState(0, 0) };
            if down && !was_down {
                let at = unsafe {
                    let ev = Owned(CGEventCreate(std::ptr::null()));
                    CGEventGetLocation(ev.0)
                };
                let mut hit: Ref = std::ptr::null();
                // SAFETY : sortie possédée par l'appelant (Owned).
                if unsafe {
                    AXUIElementCopyElementAtPosition(sys.0, at.x as f32, at.y as f32, &mut hit)
                } == 0
                    && !hit.is_null()
                {
                    let hit = Owned(hit);
                    let (role, name) = describe(hit.0);
                    if !role.is_empty() {
                        batch.push(json!({"t": now_ms(), "geste": "clic", "app": place.0, "role": role.trim_start_matches("AX"), "nom": name}));
                    }
                }
            }
            was_down = down;
            // adresse de la page : toutes les 2 s, seulement dans un navigateur
            if url_check.elapsed() > Duration::from_secs(5)
                && [
                    "Safari",
                    "Google Chrome",
                    "Arc",
                    "Brave Browser",
                    "Microsoft Edge",
                    "Chromium",
                ]
                .contains(&place.0.as_str())
            {
                url_check = Instant::now();
                if let Ok(v) = crate::screen_read::glance()
                    && let Some(u) = v["url"].as_str()
                    && u != last_url
                {
                    last_url = u.to_string();
                    batch.push(json!({"t": now_ms(), "geste": "page", "app": place.0, "url": u, "titre": v["titre"]}));
                }
            }
            if !batch.is_empty() && last_flush.elapsed() > Duration::from_secs(2) {
                send(std::mem::take(&mut batch));
                last_flush = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Some((_, name, value)) = field
            && !value.is_empty()
        {
            batch.push(json!({"t": now_ms(), "geste": "saisie", "app": place.0, "champ": name, "texte": value}));
        }
        if !batch.is_empty() {
            send(batch);
        }
    }
}
