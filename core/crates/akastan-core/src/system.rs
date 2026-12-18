//! Gestes d'Alfred sur le système de l'appareil, comme Siri : appeler, écrire, ouvrir une app, lancer un Raccourci,
//! régler le son, piloter la musique. Le noyau décide (accord de Monsieur selon l'action), l'appareil exécute après
//! avoir tout revérifié : rien de ce qui arrive ici n'est passé tel quel à un interpréteur (AppleScript reçoit ses
//! valeurs en arguments, jamais dans le texte du script), aucune commande n'est composée par le cerveau.
//!
//! Coût : aucun au repos ; chaque geste lance un petit programme du système (`open`, `osascript`, `shortcuts`) le
//! temps de l'exécuter. Messages et Musique demandent une fois l'autorisation « Automatisation » de macOS.

use serde::{Deserialize, Serialize};

/// Ce que l'appareil exécute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum SystemCommand {
    /// Appel par l'iPhone (Continuité) ou FaceTime.
    Call { number: String, via: CallVia },
    /// iMessage, ou SMS (`sms`, par l'iPhone de Monsieur relayé au Mac), envoyé par l'app Messages.
    Message {
        to: String,
        body: String,
        #[serde(default)]
        sms: bool,
    },
    OpenApp { name: String },
    /// Page web dans le navigateur de Monsieur (https seulement).
    OpenUrl { url: String },
    /// Raccourci d'Apple (app Raccourcis), par son nom exact.
    Shortcut { name: String },
    /// Volume de sortie, 0 à 100.
    Volume { percent: u8 },
    Mute { on: bool },
    Media { player: Player, action: MediaAction },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallVia {
    /// Ligne de l'iPhone (ou FaceTime audio si l'iPhone n'est pas relié).
    Phone,
    FacetimeAudio,
    FacetimeVideo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Player {
    Music,
    Spotify,
}

impl Player {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn app(self) -> &'static str {
        match self {
            Self::Music => "Music",
            Self::Spotify => "Spotify",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaAction {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

/// Numéro composable : chiffres, `+` en tête ; espaces, points, tirets et parenthèses retirés. Les numéros
/// français à 10 chiffres sont gardés tels quels (l'iPhone sait les composer).
pub fn phone_number(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    let mut out = String::new();
    for (i, c) in t.chars().enumerate() {
        match c {
            '0'..='9' => out.push(c),
            '+' if i == 0 => out.push(c),
            ' ' | '.' | '-' | '(' | ')' | '\u{a0}' => {}
            _ => return Err(format!("numéro invalide : {t}")),
        }
    }
    let digits = out.trim_start_matches('+').len();
    if !(3..=15).contains(&digits) {
        return Err(format!("numéro invalide : {t}"));
    }
    Ok(out)
}

/// Destinataire d'un message : numéro ou adresse e-mail (iMessage).
pub fn recipient(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.contains('@') {
        let ok = t.len() <= 120 && !t.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '\\') && t.split('@').count() == 2;
        return if ok { Ok(t.to_string()) } else { Err(format!("adresse invalide : {t}")) };
    }
    phone_number(t)
}

/// Adresse web ouvrable : https, sans espace ni caractère de contrôle.
pub fn web_url(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if !t.starts_with("https://") || t.len() > 2000 || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("adresse https:// seulement".into());
    }
    Ok(t.to_string())
}

/// Nom d'app ou de Raccourci : texte simple, sans chemin.
pub fn plain_name(raw: &str) -> Result<String, String> {
    let t = raw.trim().trim_end_matches(".app").trim();
    if t.is_empty() || t.chars().count() > 80 || t.chars().any(|c| c.is_control() || c == '/' || c == '\\') || t.starts_with('.') || t.starts_with('-') {
        return Err(format!("nom invalide : {raw}"));
    }
    Ok(t.to_string())
}

/// Les dossiers où chercher une app (dans cet ordre).
fn app_dirs() -> Vec<std::path::PathBuf> {
    let mut v: Vec<std::path::PathBuf> = ["/Applications", "/System/Applications", "/System/Applications/Utilities", "/Applications/Utilities"].iter().map(Into::into).collect();
    if let Some(d) = directories::BaseDirs::new() {
        v.push(d.home_dir().join("Applications"));
    }
    v
}

/// L'app installée qui porte ce nom (insensible à la casse et aux accents simples), ou rien.
pub fn find_app(name: &str) -> Option<std::path::PathBuf> {
    let want = fold(name);
    for dir in app_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if let Some(stem) = n.strip_suffix(".app")
                && fold(stem) == want
            {
                return Some(e.path());
            }
        }
    }
    None
}

/// Les apps installées (noms), pour qu'Alfred retrouve « l'app des notes ».
pub fn installed_apps() -> Vec<String> {
    let mut v: Vec<String> = app_dirs()
        .into_iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten().filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".app").map(String::from)))
        .collect();
    v.sort_by_key(|n| fold(n));
    v.dedup();
    v
}

fn fold(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// Raccourcis d'Apple de cet appareil (noms).
pub fn shortcuts() -> Result<Vec<String>, String> {
    if !cfg!(target_os = "macos") {
        return Err("Raccourcis : sur Mac seulement".into());
    }
    let out = std::process::Command::new("/usr/bin/shortcuts").arg("list").output().map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).take(300).collect())
}

/// Lance `c` et attend sa fin, `secs` au plus : erreur avec le message du programme s'il échoue. Au-delà du
/// délai, le programme est arrêté et l'erreur le dit.
pub fn run_checked(c: &mut std::process::Command, secs: u64) -> Result<(), String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let t0 = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if status.success() {
                return Ok(());
            }
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = e.read_to_string(&mut err);
            }
            let err: String = err.trim().lines().last().unwrap_or_default().chars().take(300).collect();
            return Err(if err.is_empty() { format!("échec ({status})") } else { err });
        }
        if t0.elapsed() > std::time::Duration::from_secs(secs) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("pas de résultat en {secs} s"));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Gestes dont le résultat compte (message, appel, Raccourci) : exécutés **jusqu'au bout**, l'erreur réelle
/// remonte au noyau. Les autres partent sans attendre ([`execute`]).
pub fn execute_checked(cmd: &SystemCommand) -> Result<(), String> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = cmd;
        Err("gestes du système : sur Mac seulement pour l'instant".into())
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        match cmd {
            SystemCommand::Call { number, via } => run_checked(Command::new("/usr/bin/open").arg(call_url(number, via)?), 15),
            SystemCommand::Message { to, body, sms } => {
                let (script, to, body) = message_script(to, body, *sms)?;
                run_checked(Command::new("/usr/bin/osascript").arg("-e").arg(script).arg("--").arg(&to).arg(&body), 30)
                    .map_err(|e| if *sms { format!("SMS impossible ({e}) : activez sur l'iPhone Réglages > Apps > Messages > Transfert de SMS pour ce Mac") } else { format!("Messages a refusé : {e}") })
            }
            SystemCommand::Shortcut { name } => {
                let n = plain_name(name)?;
                if !shortcuts()?.iter().any(|s| s == &n) {
                    return Err(format!("raccourci introuvable : {n}"));
                }
                run_checked(Command::new("/usr/bin/shortcuts").arg("run").arg(n), 60)
            }
            other => execute(other),
        }
    }
}

/// Adresse qui compose le numéro (téléphone par l'iPhone, ou FaceTime).
fn call_url(number: &str, via: &CallVia) -> Result<String, String> {
    let n = phone_number(number)?;
    Ok(match via {
        CallVia::Phone => format!("tel:{n}"),
        CallVia::FacetimeAudio => format!("facetime-audio:{n}"),
        CallVia::FacetimeVideo => format!("facetime:{n}"),
    })
}

/// Script fixe d'envoi par Messages, destinataire et texte vérifiés (passés par `argv`, jamais dans le script).
fn message_script(to: &str, body: &str, sms: bool) -> Result<(&'static str, String, String), String> {
    let to = recipient(to)?;
    let body: String = body.chars().filter(|c| !c.is_control() || *c == '\n').take(2000).collect();
    if body.trim().is_empty() {
        return Err("message vide".into());
    }
    if sms && to.contains('@') {
        return Err("un SMS part vers un numéro, pas une adresse".into());
    }
    // SMS : exige le « Transfert de SMS » activé sur l'iPhone de Monsieur pour ce Mac
    let script = if sms {
        "on run argv\n tell application \"Messages\"\n  set s to 1st account whose service type = SMS\n  send (item 2 of argv) to participant (item 1 of argv) of s\n end tell\nend run"
    } else {
        "on run argv\n tell application \"Messages\"\n  set s to 1st account whose service type = iMessage\n  send (item 2 of argv) to participant (item 1 of argv) of s\n end tell\nend run"
    };
    Ok((script, to, body))
}

/// Revérifie puis exécute, sur l'appareil. Erreur lisible si refusé ou impossible.
pub fn execute(cmd: &SystemCommand) -> Result<(), String> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = cmd;
        Err("gestes du système : sur Mac seulement pour l'instant".into())
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        let spawn = |c: &mut Command| c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(drop).map_err(|e| e.to_string());
        // AppleScript fixe ; les valeurs arrivent par `argv`, jamais dans le texte du script
        let osa = |script: &str, args: &[&str]| spawn(Command::new("/usr/bin/osascript").arg("-e").arg(script).arg("--").args(args));
        match cmd {
            SystemCommand::Call { number, via } => spawn(Command::new("/usr/bin/open").arg(call_url(number, via)?)),
            SystemCommand::Message { to, body, sms } => {
                let (script, to, body) = message_script(to, body, *sms)?;
                osa(script, &[&to, &body]).map_err(|e| if *sms { format!("SMS impossible ({e}) : activez sur l'iPhone Réglages > Apps > Messages > Transfert de SMS pour ce Mac") } else { e })
            }
            SystemCommand::OpenApp { name } => {
                let path = find_app(&plain_name(name)?).ok_or_else(|| format!("app introuvable : {name}"))?;
                spawn(Command::new("/usr/bin/open").arg("-a").arg(path))
            }
            SystemCommand::OpenUrl { url } => spawn(Command::new("/usr/bin/open").arg(web_url(url)?)),
            SystemCommand::Shortcut { name } => {
                let n = plain_name(name)?;
                if !shortcuts()?.iter().any(|s| s == &n) {
                    return Err(format!("raccourci introuvable : {n}"));
                }
                spawn(Command::new("/usr/bin/shortcuts").arg("run").arg(n))
            }
            SystemCommand::Volume { percent } => osa("on run argv\n set volume output volume ((item 1 of argv) as integer) without output muted\nend run", &[&percent.min(&100).to_string()]),
            SystemCommand::Mute { on } => osa("on run argv\n set volume output muted ((item 1 of argv) as boolean)\nend run", &[if *on { "true" } else { "false" }]),
            SystemCommand::Media { player, action } => {
                let verb = match action {
                    MediaAction::Play => "play",
                    MediaAction::Pause => "pause",
                    MediaAction::Toggle => "playpause",
                    MediaAction::Next => "next track",
                    MediaAction::Previous => "previous track",
                };
                // deux scripts fixes par lecteur : le nom de l'app ne vient pas du cerveau
                let script = format!("tell application \"{}\" to {verb}", player.app());
                spawn(Command::new("/usr/bin/osascript").arg("-e").arg(script))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le résultat réel du programme remonte : succès, échec avec son message, délai dépassé.
    #[cfg(unix)]
    #[test]
    fn checked_runs_report_the_real_outcome() {
        use std::process::Command;
        assert!(run_checked(Command::new("/bin/sh").args(["-c", "exit 0"]), 5).is_ok());
        let e = run_checked(Command::new("/bin/sh").args(["-c", "echo 'execution error: Messages got an error: Can’t get account (-1728)' >&2; exit 1"]), 5).unwrap_err();
        assert!(e.contains("-1728"), "{e}");
        let t = std::time::Instant::now();
        let e = run_checked(Command::new("/bin/sh").args(["-c", "sleep 5"]), 1).unwrap_err();
        assert!(e.contains("pas de résultat") && t.elapsed() < std::time::Duration::from_secs(3), "{e}");
        assert!(message_script("06 12 34 56 78", "  ", false).is_err(), "message vide refusé avant tout envoi");
    }

    #[test]
    fn numbers() {
        assert_eq!(phone_number("06 12 34 56 78").unwrap(), "0612345678");
        assert_eq!(phone_number("+33 (0)6.12.34.56.78").unwrap(), "+330612345678");
        assert!(phone_number("06; rm -rf").is_err());
        assert!(phone_number("12").is_err());
        assert!(phone_number("0612+34").is_err());
    }

    #[test]
    fn recipients_and_names() {
        assert!(recipient("a@b.fr").is_ok());
        assert!(recipient("a b@c.fr").is_err());
        assert!(recipient("a\"@b.fr").is_err());
        assert_eq!(plain_name("Notes.app").unwrap(), "Notes");
        assert!(plain_name("../../bin/sh").is_err());
        assert!(plain_name("-a").is_err());
    }

    #[test]
    fn command_wire_format() {
        let c = SystemCommand::Call { number: "0612345678".into(), via: CallVia::Phone };
        let s = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<SystemCommand>(&s).unwrap(), c);
    }
}
