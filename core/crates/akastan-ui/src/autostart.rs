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
