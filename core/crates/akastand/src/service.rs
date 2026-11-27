//! `akastand service install|uninstall` : le noyau démarre avec la session (macOS : LaunchAgent) ou avec la
//! machine (Linux : service systemd de l'utilisateur ; pour un serveur, voir `packaging/akastand.service`).

use std::path::PathBuf;

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn unit_path() -> PathBuf {
    home().join("Library/LaunchAgents/fr.akastan.akastand.plist")
}

#[cfg(not(target_os = "macos"))]
fn unit_path() -> PathBuf {
    home().join(".config/systemd/user/akastand.service")
}

fn run(cmd: &str, args: &[&str]) -> bool {
    std::process::Command::new(cmd).args(args).status().is_ok_and(|s| s.success())
}

pub fn install() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = unit_path();
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        let log = home().join("Library/Logs/akastand.log");
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>fr.akastan.akastand</string>
    <key>ProgramArguments</key><array><string>{}</string></array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
    <key>ProcessType</key><string>Background</string>
    <key>StandardOutPath</key><string>{}</string>
    <key>StandardErrorPath</key><string>{}</string>
</dict>
</plist>
"#,
            exe.display(),
            log.display(),
            log.display()
        );
        std::fs::write(&path, plist).map_err(|e| e.to_string())?;
        let uid = unsafe { libc::getuid() };
        let domain = format!("gui/{uid}");
        let _ = run("launchctl", &["bootout", &domain, &path.to_string_lossy()]);
        if !run("launchctl", &["bootstrap", &domain, &path.to_string_lossy()]) {
            return Err("launchctl a refusé le service".into());
        }
        Ok(format!("Noyau installé : il démarre avec votre session. Journal : {}", log.display()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let unit = format!(
            "[Unit]\nDescription=Akastan — noyau d'Alfred\nAfter=network-online.target\n\n[Service]\nExecStart={}\nRestart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n",
            exe.display()
        );
        std::fs::write(&path, unit).map_err(|e| e.to_string())?;
        let ok = run("systemctl", &["--user", "daemon-reload"]) && run("systemctl", &["--user", "enable", "--now", "akastand.service"]);
        if !ok {
            return Err("systemctl --user a échoué".into());
        }
        Ok("Noyau installé (systemd utilisateur). Sur un serveur sans session : « loginctl enable-linger », ou packaging/akastand.service.".into())
    }
}

pub fn uninstall() -> Result<String, String> {
    let path = unit_path();
    #[cfg(target_os = "macos")]
    {
        let uid = unsafe { libc::getuid() };
        let _ = run("launchctl", &["bootout", &format!("gui/{uid}"), &path.to_string_lossy()]);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = run("systemctl", &["--user", "disable", "--now", "akastand.service"]);
    }
    let _ = std::fs::remove_file(&path);
    Ok("Service du noyau retiré.".into())
}
