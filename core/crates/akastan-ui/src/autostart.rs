//! Ouverture d'Akastan à l'ouverture de session : LaunchAgent (macOS), entrée « Run » (Windows), fichier
//! `autostart` (Linux). Réglage propre à l'appareil.

use std::path::PathBuf;

#[cfg(unix)]
fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default()
}

fn exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn path() -> PathBuf {
    home().join("Library/LaunchAgents/fr.akastan.client.plist")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn path() -> PathBuf {
    home().join(".config/autostart/akastan.desktop")
}

pub fn enabled() -> bool {
    #[cfg(unix)]
    {
        path().exists()
    }
    #[cfg(windows)]
    {
        std::process::Command::new("reg").args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "Akastan"]).output().is_ok_and(|o| o.status.success())
    }
}

pub fn set(on: bool) -> Result<(), String> {
    let exe = exe()?;
    #[cfg(target_os = "macos")]
    {
        let p = path();
        if !on {
            return std::fs::remove_file(&p).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(|e| e.to_string());
        }
        std::fs::create_dir_all(p.parent().unwrap_or(&p)).map_err(|e| e.to_string())?;
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n    <key>Label</key><string>fr.akastan.client</string>\n    <key>ProgramArguments</key><array><string>{}</string></array>\n    <key>RunAtLoad</key><true/>\n    <key>ProcessType</key><string>Interactive</string>\n</dict>\n</plist>\n",
            exe.display()
        );
        std::fs::write(p, plist).map_err(|e| e.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let p = path();
        if !on {
            return std::fs::remove_file(&p).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(|e| e.to_string());
        }
        std::fs::create_dir_all(p.parent().unwrap_or(&p)).map_err(|e| e.to_string())?;
        std::fs::write(p, format!("[Desktop Entry]\nType=Application\nName=Akastan\nExec={}\nX-GNOME-Autostart-enabled=true\n", exe.display())).map_err(|e| e.to_string())
    }
    #[cfg(windows)]
    {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let ok = if on {
            std::process::Command::new("reg").args(["add", key, "/v", "Akastan", "/t", "REG_SZ", "/d", &format!("\"{}\"", exe.display()), "/f"]).status()
        } else {
            std::process::Command::new("reg").args(["delete", key, "/v", "Akastan", "/f"]).status()
        };
        ok.map_err(|e| e.to_string()).map(|_| ())
    }
}

/// Noyau installable sur cet appareil (macOS, Linux) : `akastand` livré à côté d'`akastan`.
pub fn bundled_core() -> Option<PathBuf> {
    if cfg!(windows) {
        return None; // le noyau ne tourne jamais sous Windows
    }
    let p = exe().ok()?.with_file_name("akastand");
    p.exists().then_some(p)
}

/// Installe le noyau livré comme service (`akastand service install`).
pub fn install_core() -> Result<String, String> {
    let core = bundled_core().ok_or("noyau introuvable à côté d'Akastan")?;
    let out = std::process::Command::new(core).args(["service", "install"]).output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(if out.status.success() { &out.stdout } else { &out.stderr }).trim().to_string();
    if out.status.success() { Ok(text) } else { Err(text) }
}

/// Passage d'`Akastan.app` à `Alfred.app` (macOS), au premier lancement du nouveau bundle : les deux LaunchAgents
/// (client, noyau) qui pointent encore dans l'ancien bundle sont réécrits vers celui-ci, puis l'ancien bundle part à
/// la corbeille (récupérable), seulement s'il porte bien l'identifiant d'Alfred et que plus rien n'y renvoie.
/// Renvoie ce qui a été fait (à journaliser) ; une erreur laisse le reste en place, réessayé au lancement suivant.
pub fn migrate_bundle() -> Result<Vec<&'static str>, String> {
    #[cfg(target_os = "macos")]
    {
        let exe = exe()?;
        match exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")) {
            Some(bundle) => migrate_mac(bundle, std::path::Path::new(OLD_BUNDLE), &home().join("Library/LaunchAgents"), &home().join(".Trash")),
            None => Ok(Vec::new()),
        }
    }
    #[cfg(not(target_os = "macos"))]
    Ok(Vec::new())
}

#[cfg(target_os = "macos")]
const OLD_BUNDLE: &str = "/Applications/Akastan.app";

/// Le LaunchAgent lance encore un programme de l'ancien bundle.
#[cfg(target_os = "macos")]
fn points_into(agent: &std::path::Path, bundle: &std::path::Path) -> bool {
    std::fs::read_to_string(agent).is_ok_and(|s| s.contains(&format!("{}/", bundle.display())))
}

#[cfg(target_os = "macos")]
fn migrate_mac(bundle: &std::path::Path, old: &std::path::Path, agents: &std::path::Path, trash: &std::path::Path) -> Result<Vec<&'static str>, String> {
    let mut done = Vec::new();
    if bundle == old {
        return Ok(done); // encore l'ancienne app : rien à faire
    }
    let client = agents.join("fr.akastan.client.plist");
    if points_into(&client, old) {
        set(true)?;
        done.push("ouverture de session : Alfred.app");
    }
    let core = agents.join("fr.akastan.akastand.plist");
    if points_into(&core, old) {
        install_core()?;
        done.push("noyau de ce Mac : lancé depuis Alfred.app");
    }
    let ours = std::fs::read_to_string(old.join("Contents/Info.plist")).is_ok_and(|s| s.contains("<string>fr.akastan.alfred</string>"));
    if old.exists() && ours && !points_into(&client, old) && !points_into(&core, old) {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default();
        std::fs::create_dir_all(trash).map_err(|e| e.to_string())?;
        std::fs::rename(old, trash.join(format!("Akastan {stamp}.app"))).map_err(|e| format!("ancienne app : {e}"))?;
        done.push("Akastan.app mise à la corbeille");
    }
    Ok(done)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn bundle(dir: &std::path::Path, name: &str, id: &str) -> std::path::PathBuf {
        let b = dir.join(name);
        std::fs::create_dir_all(b.join("Contents/MacOS")).unwrap();
        std::fs::write(b.join("Contents/Info.plist"), format!("<key>CFBundleIdentifier</key><string>{id}</string>")).unwrap();
        b
    }

    #[test]
    fn old_bundle_goes_to_trash_only_when_ours_and_unused() {
        let dir = std::env::temp_dir().join(format!("alfred-migration-{}", std::process::id()));
        let (agents, trash) = (dir.join("agents"), dir.join("trash"));
        std::fs::create_dir_all(&agents).unwrap();
        let new = bundle(&dir, "Alfred.app", "fr.akastan.alfred");
        // une autre app au même nom : jamais touchée
        let other = bundle(&dir, "Akastan.app", "com.exemple.autre");
        assert!(migrate_mac(&new, &other, &agents, &trash).unwrap().is_empty());
        assert!(other.exists());
        std::fs::remove_dir_all(&other).unwrap();
        // l'ancienne app d'Alfred, plus rien n'y renvoie : à la corbeille
        let old = bundle(&dir, "Akastan.app", "fr.akastan.alfred");
        assert!(!points_into(&agents.join("absent.plist"), &old));
        std::fs::write(agents.join("autre.plist"), "<string>/Applications/Akastan.application/x</string>").unwrap();
        assert_eq!(migrate_mac(&new, &old, &agents, &trash).unwrap(), vec!["Akastan.app mise à la corbeille"]);
        assert!(!old.exists());
        assert_eq!(std::fs::read_dir(&trash).unwrap().count(), 1);
        // lancé depuis l'ancienne app : rien à faire
        let old = bundle(&dir, "Akastan.app", "fr.akastan.alfred");
        assert!(migrate_mac(&old, &old, &agents, &trash).unwrap().is_empty());
        assert!(old.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn agent_pointing_into_old_bundle_is_seen() {
        let dir = std::env::temp_dir().join(format!("alfred-agent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("fr.akastan.akastand.plist");
        std::fs::write(&p, "<string>/Applications/Akastan.app/Contents/MacOS/akastand</string>").unwrap();
        assert!(points_into(&p, std::path::Path::new("/Applications/Akastan.app")));
        assert!(!points_into(&p, std::path::Path::new("/Applications/Alfred.app")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
