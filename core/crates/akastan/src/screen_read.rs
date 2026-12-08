//! Ce que Monsieur regarde, lu **seulement pendant qu'Alfred est éveillé** (conversation en cours), jamais
//! quand il dort : app au premier plan, titre de la fenêtre, texte sélectionné, document ouvert, adresse et titre
//! de la page (Safari, navigateurs Chromium) ; texte d'un PDF (PDFKit) seulement à la demande d'Alfred.
//!
//! Coût : rien au repos ; pendant une conversation, un coup d'œil toutes les 2 s lance `osascript` (JavaScript
//! for Automation, quelques dizaines de millisecondes de processeur). Autorisations demandées par macOS au
//! premier usage : Accessibilité (fenêtre de macOS ouverte par [`ask_accessibility`]) et Automatisation
//! (System Events, navigateur).

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Texte d'un PDF gardé au plus (caractères) : le reste n'est pas envoyé au noyau.
const MAX_TEXT: usize = 20_000;

const SCRIPT: &str = r#"
function run() {
  var out = {};
  var se = Application('System Events');
  var p = se.applicationProcesses.whose({frontmost: true})[0];
  out.app = p.name();
  try {
    var w = p.windows[0];
    out.fenetre = w.name();
    try { var d = w.attributes.byName('AXDocument').value(); if (d) out.document = d; } catch (e) {}
  } catch (e) {}
  try {
    var f = p.attributes.byName('AXFocusedUIElement').value();
    var s = f.attributes.byName('AXSelectedText').value();
    if (s) out.selection = ObjC.unwrap(s).toString().slice(0, MAX);
  } catch (e) {}
  var a = out.app;
  try {
    if (a === 'Safari') {
      var d0 = Application('Safari').documents[0];
      out.url = d0.url(); out.titre = d0.name();
    } else if (['Google Chrome', 'Brave Browser', 'Microsoft Edge', 'Arc', 'Chromium', 'Vivaldi'].indexOf(a) >= 0) {
      var t = Application(a).windows[0].activeTab();
      out.url = t.url(); out.titre = t.title();
    }
  } catch (e) {}
  if (WANT_TEXT && out.document && /\.pdf$/i.test(out.document)) {
    try {
      ObjC.import('PDFKit');
      var doc = $.PDFDocument.alloc.initWithURL($.NSURL.URLWithString(out.document));
      if (doc && !doc.isNil()) { var txt = doc.string; if (txt && !txt.isNil()) out.texte = ObjC.unwrap(txt).slice(0, MAX); }
    } catch (e) {}
  }
  return JSON.stringify(out);
}
"#;

/// Lecture complète, à la demande d'Alfred (texte du PDF compris).
pub fn read() -> Result<serde_json::Value, String> {
    run(true)
}

/// Coup d'œil pendant la conversation : sans le texte du PDF (plus léger).
pub fn glance() -> Result<serde_json::Value, String> {
    run(false)
}

/// Ouvre la fenêtre de macOS qui propose d'autoriser Akastan (Accessibilité), une fois ; `true` si déjà autorisé.
#[cfg(target_os = "macos")]
pub fn ask_accessibility() -> bool {
    use std::ffi::c_void;
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        static kAXTrustedCheckOptionPrompt: *const c_void;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFDictionaryCreate(a: *const c_void, k: *const *const c_void, v: *const *const c_void, n: isize, kc: *const c_void, vc: *const c_void) -> *const c_void;
        fn CFRelease(x: *const c_void);
    }
    // SAFETY : constantes et fonctions de macOS ; le dictionnaire créé ici est libéré ici.
    unsafe {
        let (k, v) = (kAXTrustedCheckOptionPrompt, kCFBooleanTrue);
        let d = CFDictionaryCreate(std::ptr::null(), &k, &v, 1, &kCFTypeDictionaryKeyCallBacks as *const _ as _, &kCFTypeDictionaryValueCallBacks as *const _ as _);
        let ok = AXIsProcessTrustedWithOptions(d) != 0;
        if !d.is_null() {
            CFRelease(d);
        }
        ok
    }
}

#[cfg(not(target_os = "macos"))]
pub fn ask_accessibility() -> bool {
    false
}

fn run(want_text: bool) -> Result<serde_json::Value, String> {
    if !cfg!(target_os = "macos") {
        return Err("lecture de l'écran : macOS seulement pour l'instant".into());
    }
    let script = SCRIPT.replace("MAX", &MAX_TEXT.to_string()).replace("WANT_TEXT", if want_text { "true" } else { "false" });
    let mut child = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    // borné : une autorisation en attente ne bloque pas Alfred
    let t0 = Instant::now();
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(_) => break,
            None if t0.elapsed() > Duration::from_secs(6) => {
                let _ = child.kill();
                return Err("lecture de l'écran trop longue (autorisation en attente ?)".into());
            }
            None => std::thread::sleep(Duration::from_millis(30)),
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(if err.contains("-1743") || err.contains("-25211") || err.contains("assistive") {
            "Accès refusé : autorisez Akastan dans Réglages Système > Confidentialité et sécurité > Accessibilité (et Automatisation)".into()
        } else {
            format!("lecture de l'écran impossible : {}", err.trim().chars().take(200).collect::<String>())
        });
    }
    let mut v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    // fichier local : seulement son nom (le chemin complet ne sert pas à Alfred)
    if let Some(d) = v["document"].as_str().map(str::to_string) {
        let name = d.rsplit('/').next().unwrap_or_default();
        v["document"] = serde_json::Value::String(percent_decode(name));
    }
    Ok(v)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(x) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(x);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn decodes_file_names() {
        assert_eq!(super::percent_decode("Contrat%20de%20bail.pdf"), "Contrat de bail.pdf");
        assert_eq!(super::percent_decode("caf%C3%A9.pdf"), "café.pdf");
    }
}
