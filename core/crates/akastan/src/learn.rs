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

/// Geste d'Alfred dans une app du Mac (savoir-faire refait) : « lire », « cliquer » ou « saisir ».
pub fn act(app: &str, geste: &str, cible: &str, texte: &str) -> Result<Value, String> {
    #[cfg(target_os = "macos")]
    return imp::act(app, geste, cible, texte);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, geste, cible, texte);
        Err("macOS seulement pour l'instant".into())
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
        fn AXUIElementPerformAction(el: Ref, action: Ref) -> i32;
        fn AXUIElementSetAttributeValue(el: Ref, attr: Ref, value: Ref) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, enc: u32) -> Ref;
        fn CFStringGetCString(s: Ref, buf: *mut c_char, size: isize, enc: u32) -> bool;
        fn CFGetTypeID(x: Ref) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFRelease(x: Ref);
        fn CFRetain(x: Ref) -> Ref;
        fn CFArrayGetCount(a: Ref) -> isize;
        fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
        fn CFArrayGetTypeID() -> usize;
        static kCFBooleanTrue: Ref;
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

    fn children(el: Ref) -> Vec<Owned> {
        let Some(arr) = attr(el, "AXChildren") else { return Vec::new() };
        // SAFETY : type vérifié ; chaque enfant est retenu avant d'être possédé.
        unsafe {
            if CFGetTypeID(arr.0) != CFArrayGetTypeID() {
                return Vec::new();
            }
            (0..CFArrayGetCount(arr.0)).map(|i| Owned(CFRetain(CFArrayGetValueAtIndex(arr.0, i)))).collect()
        }
    }

    /// Éléments de la fenêtre au premier plan (rôle, nom, élément), parcours en largeur borné.
    /// (rôle, nom, élément).
    type Element = (String, String, Owned);

    fn window_elements(sys: Ref) -> Result<(String, Vec<Element>), String> {
        let app = attr(sys, "AXFocusedApplication").ok_or("aucune app au premier plan (Accessibilité autorisée ?)")?;
        let name = text(app.0, "AXTitle");
        let win = attr(app.0, "AXFocusedWindow").or_else(|| attr(app.0, "AXMainWindow")).ok_or("aucune fenêtre ouverte")?;
        let mut out = Vec::new();
        let mut queue = std::collections::VecDeque::from([(win, 0u32)]);
        let mut seen = 0;
        while let Some((el, depth)) = queue.pop_front() {
            seen += 1;
            if seen > 4000 {
                break;
            }
            let (role, mut label) = describe(el.0);
            if label.is_empty() && role == "AXStaticText" {
                label = text(el.0, "AXValue").chars().take(100).collect();
            }
            if depth < 30 {
                for c in children(el.0) {
                    queue.push_back((c, depth + 1));
                }
            }
            if !label.is_empty() || matches!(role.as_str(), "AXTextField" | "AXTextArea") {
                out.push((role, label, el));
            }
        }
        Ok((name, out))
    }

    const ACTIONABLE: [&str; 9] = ["AXButton", "AXMenuButton", "AXPopUpButton", "AXCheckBox", "AXRadioButton", "AXLink", "AXMenuItem", "AXCell", "AXRow"];

    pub fn act(app: &str, geste: &str, cible: &str, texte: &str) -> Result<Value, String> {
        if !app.trim().is_empty() {
            let _ = std::process::Command::new("/usr/bin/open").arg("-a").arg(app.trim()).status();
            std::thread::sleep(Duration::from_millis(800));
        }
        // SAFETY : élément système, libéré à la fin.
        let sys = Owned(unsafe { AXUIElementCreateSystemWide() });
        let (front, items) = window_elements(sys.0)?;
        if !app.trim().is_empty() && !front.to_lowercase().contains(&app.trim().to_lowercase()) {
            return Err(format!("{app} n'est pas passée au premier plan (au premier plan : {front})"));
        }
        if geste == "lire" {
            let lines: Vec<String> = items.iter().take(300).map(|(r, n, _)| format!("{} « {n} »", r.trim_start_matches("AX"))).collect();
            return Ok(json!({"app": front, "fenetre": lines.join("\n")}));
        }
        let want = cible.trim().to_lowercase();
        let fields = |r: &str| matches!(r, "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField");
        let fits = |r: &str| if geste == "saisir" { fields(r) } else { ACTIONABLE.contains(&r) || !fields(r) };
        let pick = items.iter().filter(|(r, _, _)| fits(r)).find(|(_, n, _)| n.to_lowercase() == want).or_else(|| items.iter().filter(|(r, _, _)| fits(r)).find(|(_, n, _)| n.to_lowercase().contains(&want)));
        let Some((role, name, el)) = pick else { return Err(format!("« {cible} » introuvable dans {front} : relis la fenêtre avec mac__lire")) };
        if geste == "saisir" {
            if text(el.0, "AXSubrole") == "AXSecureTextField" {
                return Err("champ secret : Monsieur le remplit lui-même".into());
            }
            let (f, v, val) = (cfstr("AXFocused"), cfstr("AXValue"), cfstr(texte));
            // SAFETY : élément valide ; valeurs Core Foundation valides pendant l'appel.
            unsafe {
                AXUIElementSetAttributeValue(el.0, f.0, kCFBooleanTrue);
                if AXUIElementSetAttributeValue(el.0, v.0, val.0) != 0 {
                    return Err(format!("impossible d'écrire dans « {name} »"));
                }
            }
        } else {
            let press = cfstr("AXPress");
            // SAFETY : élément valide, action nommée par une chaîne Core Foundation valide.
            if unsafe { AXUIElementPerformAction(el.0, press.0) } != 0 {
                return Err(format!("« {name} » ne se clique pas ({role})"));
            }
        }
        Ok(json!({"ok": true, "app": front, "element": name}))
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
