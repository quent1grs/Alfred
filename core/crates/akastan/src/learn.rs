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
//! ordinaires est relevé (il faut les valeurs pour comprendre la tâche) ; jamais celui d'un champ secret. Les
//! longues suites de chiffres (carte, IBAN, numéro de sécurité sociale) y sont masquées, et l'adresse des pages est
//! gardée sans sa partie après « ? » ou « # » (jetons de connexion, liens de réinitialisation).

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Adresse sans paramètres ni ancre (`?…`, `#…`) : là que vivent jetons et codes de connexion.
pub fn clean_url(u: &str) -> String {
    u.split(['?', '#']).next().unwrap_or_default().to_string()
}

/// Masque les suites d'au moins 8 chiffres (espaces, tirets et points permis entre eux) : carte bancaire, IBAN,
/// numéro de sécurité sociale, code reçu.
pub fn redact(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let (mut j, mut digits, mut end) = (i, 0, i);
            while j < chars.len() && (chars[j].is_ascii_digit() || (matches!(chars[j], ' ' | '-' | '.') && chars.get(j + 1).is_some_and(char::is_ascii_digit))) {
                if chars[j].is_ascii_digit() {
                    digits += 1;
                    end = j + 1;
                }
                j += 1;
            }
            if digits >= 8 {
                out.push_str("[numéro]");
            } else {
                out.extend(&chars[i..end]);
            }
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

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
        fn AXUIElementGetPid(el: Ref, pid: *mut i32) -> i32;
        fn AXUIElementSetMessagingTimeout(el: Ref, secs: f32) -> i32;
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> Ref;
        fn CGRectMakeWithDictionaryRepresentation(dict: Ref, rect: *mut CGRect) -> bool;
        static kCGWindowOwnerPID: Ref;
        static kCGWindowBounds: Ref;
        fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayBounds(display: u32) -> CGRect;
    }
    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_sync_f(queue: *const c_void, ctx: *mut c_void, work: extern "C" fn(*mut c_void));
        fn pthread_main_np() -> i32;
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
        fn CFDictionaryGetValue(d: Ref, key: Ref) -> Ref;
        fn CFNumberGetValue(n: Ref, ty: isize, out: *mut c_void) -> bool;
        static kCFBooleanTrue: Ref;
    }
    const UTF8: u32 = 0x0800_0100;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    /// Exécute `f` sur le fil principal et attend le résultat. Une requête d'accessibilité qui vise Akastan
    /// lui-même (sa fenêtre, son icône de la barre des menus) est servie par AppKit dans notre processus, sur le
    /// fil appelant : hors du fil principal, AppKit corrompt sa mémoire (plantage du 06/12, `malloc` : « pointer
    /// being freed was not allocated »).
    fn on_main<F: FnOnce() -> R, R>(f: F) -> R {
        struct Job<F, R> {
            f: Option<F>,
            r: Option<R>,
        }
        extern "C" fn run<F: FnOnce() -> R, R>(ctx: *mut c_void) {
            // SAFETY : `ctx` pointe sur le `Job` de l'appelant, bloqué jusqu'à la fin de cet appel.
            let job = unsafe { &mut *(ctx as *mut Job<F, R>) };
            if let Some(f) = job.f.take() {
                job.r = Some(f());
            }
        }
        // SAFETY : fonction sans argument.
        if unsafe { pthread_main_np() } != 0 {
            return f();
        }
        let mut job = Job { f: Some(f), r: None };
        // SAFETY : file principale de libdispatch ; `dispatch_sync_f` ne rend la main qu'après `run`, donc `job`
        // vit assez longtemps. Jamais appelé depuis le fil principal (vérifié plus haut), donc pas d'interblocage.
        unsafe {
            dispatch_sync_f(&raw const _dispatch_main_q, (&raw mut job).cast(), run::<F, R>);
        }
        job.r.expect("tâche du fil principal exécutée")
    }

    /// Processus de l'élément d'accessibilité.
    fn pid_of(el: Ref) -> i32 {
        let mut pid = 0;
        // SAFETY : élément valide, sortie locale.
        unsafe { AXUIElementGetPid(el, &mut pid) };
        pid
    }

    /// Élément d'accessibilité passé au fil principal : l'appelant reste bloqué pendant l'usage et le garde
    /// vivant.
    #[derive(Clone, Copy)]
    struct SendRef(Ref);
    // SAFETY : un élément d'accessibilité est un objet Core Foundation immuable, utilisable d'un autre fil.
    unsafe impl Send for SendRef {}
    impl SendRef {
        fn get(self) -> Ref {
            self.0
        }
    }

    fn me() -> i32 {
        std::process::id() as i32
    }

    /// La fenêtre la plus en avant sous ce point est-elle à Akastan ? (Propriétaire et cadre des fenêtres : lisibles
    /// sans l'autorisation d'enregistrement d'écran.)
    fn own_window_at(x: f64, y: f64) -> bool {
        // fenêtres à l'écran, de l'avant vers l'arrière, sans le bureau
        // SAFETY : liste possédée (Copy), valeurs lues avec leur type vérifié par Core Foundation.
        unsafe {
            let list = Owned(CGWindowListCopyWindowInfo(1 | 16, 0));
            if list.0.is_null() {
                return false;
            }
            for i in 0..CFArrayGetCount(list.0) {
                let d = CFArrayGetValueAtIndex(list.0, i);
                let mut rect = CGRect::default();
                let b = CFDictionaryGetValue(d, kCGWindowBounds);
                if b.is_null() || !CGRectMakeWithDictionaryRepresentation(b, &mut rect) {
                    continue;
                }
                if x < rect.x || y < rect.y || x >= rect.x + rect.w || y >= rect.y + rect.h {
                    continue;
                }
                let n = CFDictionaryGetValue(d, kCGWindowOwnerPID);
                let mut pid = 0i32;
                // kCFNumberSInt32Type ; toutes les fenêtres au point, pas seulement la première : dans la barre des
                // menus, celle de macOS passe devant notre icône, et une requête d'accessibilité sur l'icône hors du
                // fil principal corrompt le cache d'AppKit pendant l'ouverture du menu (plantage du 08/12)
                if !n.is_null() && CFNumberGetValue(n, 3, (&raw mut pid).cast()) && pid == me() {
                    return true;
                }
            }
        }
        false
    }

    /// Le point est-il dans la barre des menus d'un écran ? L'icône d'Alfred y vit, et la liste des fenêtres ne
    /// la montre pas toujours comme une fenêtre d'Alfred : la requête d'accessibilité y passe alors par le fil
    /// principal (plantages du 10/12 en cliquant l'icône).
    fn in_menu_bar(x: f64, y: f64) -> bool {
        // barre des menus : 24 pt, jusqu'à 38 pt sous l'encoche ; marge gardée
        const BAND: f64 = 44.0;
        let mut ids = [0u32; 16];
        let mut n = 0u32;
        // SAFETY : tableau de 16 places donné avec sa taille ; CGDisplayBounds lit un écran actif.
        unsafe {
            if CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) != 0 {
                return true; // dans le doute, le fil principal
            }
            ids[..n as usize].iter().any(|&d| {
                let r = CGDisplayBounds(d);
                x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + BAND
            })
        }
    }

    /// Akastan est-il l'app au premier plan ?
    fn own_front(sys: Ref) -> bool {
        attr(sys, "AXFocusedApplication").is_some_and(|a| pid_of(a.0) == me())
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
        if pid_of(app.0) == me() {
            return Err("Akastan est au premier plan : passez d'abord à l'app voulue".into());
        }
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
        // une app qui ne répond pas ne bloque pas la boucle (ni le fil principal) plus d'une demi-seconde
        // SAFETY : élément valide.
        unsafe { AXUIElementSetMessagingTimeout(sys.0, 0.5) };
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
                let own = own_front(sys.0);
                let s = SendRef(sys.0);
                let (app, win) = if own { on_main(move || front(s.get())) } else { front(sys.0) };
                if (app.clone(), win.clone()) != place && !app.is_empty() {
                    place = (app.clone(), win.clone());
                    batch.push(
                        json!({"t": now_ms(), "geste": "fenetre", "app": app, "fenetre": win}),
                    );
                }
                // texte d'un champ : relevé quand Monsieur le quitte (pas touche par touche)
                let f = if own { on_main(move || focused_field(s.get())) } else { focused_field(sys.0) };
                if let Some((role, name, value)) = &field
                    && f.as_ref().is_none_or(|(r, n, _)| r != role || n != name)
                    && !value.is_empty()
                {
                    batch.push(json!({"t": now_ms(), "geste": "saisie", "app": place.0, "champ": name, "texte": super::redact(value)}));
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
                let s = SendRef(sys.0);
                let probe = move || {
                    let mut hit: Ref = std::ptr::null();
                    // SAFETY : sortie possédée par l'appelant (Owned).
                    let ok = unsafe {
                        AXUIElementCopyElementAtPosition(s.get(), at.x as f32, at.y as f32, &mut hit)
                    } == 0
                        && !hit.is_null();
                    ok.then(|| describe(Owned(hit).0))
                };
                let described = if in_menu_bar(at.x, at.y) || own_window_at(at.x, at.y) { on_main(probe) } else { probe() };
                if let Some((role, name)) = described
                    && !role.is_empty()
                {
                    batch.push(json!({"t": now_ms(), "geste": "clic", "app": place.0, "role": role.trim_start_matches("AX"), "nom": name}));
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
                    batch.push(json!({"t": now_ms(), "geste": "page", "app": place.0, "url": super::clean_url(u), "titre": v["titre"]}));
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
            batch.push(json!({"t": now_ms(), "geste": "saisie", "app": place.0, "champ": name, "texte": super::redact(&value)}));
        }
        if !batch.is_empty() {
            send(batch);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn numbers_and_tokens_are_hidden() {
        assert_eq!(super::redact("Carte 4970 1012 3456 7890, exp 12/27"), "Carte [numéro], exp 12/27");
        assert_eq!(super::redact("IBAN FR76 3000 6000 0112 3456 7890 189"), "IBAN FR[numéro]");
        assert_eq!(super::redact("Rendez-vous le 12 à 15 h, 3 personnes"), "Rendez-vous le 12 à 15 h, 3 personnes");
        assert_eq!(super::redact("06 12 34 56 78"), "[numéro]");
        assert_eq!(super::clean_url("https://site.fr/reset?token=abc#x"), "https://site.fr/reset");
        assert_eq!(super::clean_url("https://site.fr/a"), "https://site.fr/a");
    }
}
