//! Fichiers de Monsieur : trouver un fichier par son nom (Spotlight, dans son dossier personnel) et le montrer en
//! aperçu Quick Look sur l'appareil, en lecture seule. Rien n'est ouvert pour modification ni exécuté.
//!
//! Coût de confidentialité : les noms et chemins trouvés partent au cerveau (comme le reste de la conversation) ;
//! jamais le contenu des fichiers.

use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::time::Duration;

use akastan_core::actions::ActionSpec;
use akastan_core::error::Error;
use akastan_core::hud::HudCommand;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAX_RESULTS: usize = 12;

fn home() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf())
}

/// Chemin acceptable : un fichier existant du dossier personnel, hors dossiers cachés et Bibliothèque.
pub fn allowed(path: &str) -> Result<PathBuf, String> {
    let home = home().ok_or("dossier personnel introuvable")?;
    let raw = if let Some(rest) = path.strip_prefix("~/") { home.join(rest) } else { PathBuf::from(path) };
    let p = raw.canonicalize().map_err(|_| format!("fichier introuvable : {path}"))?;
    let rel = p.strip_prefix(&home).map_err(|_| "seulement les fichiers du dossier personnel".to_string())?;
    if rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) || rel.starts_with("Library") {
        return Err("dossier caché ou Bibliothèque : refusé".into());
    }
    if !p.exists() {
        return Err(format!("fichier introuvable : {path}"));
    }
    Ok(p)
}

#[cfg(target_os = "macos")]
async fn spotlight(query: &str) -> Result<Vec<Value>, String> {
    let home = home().ok_or("dossier personnel introuvable")?;
    let q: String = query.chars().filter(|c| !c.is_control()).take(120).collect();
    let out = tokio::time::timeout(Duration::from_secs(8), tokio::process::Command::new("/usr/bin/mdfind").arg("-onlyin").arg(&home).arg("-name").arg(&q).output())
        .await
        .map_err(|_| "Spotlight ne répond pas".to_string())?
        .map_err(|e| e.to_string())?;
    let mut found: Vec<(std::time::SystemTime, Value)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| allowed(l).ok())
        .take(200)
        .filter_map(|p| {
            let meta = std::fs::metadata(&p).ok()?;
            let modified = meta.modified().ok()?;
            let when = chrono::DateTime::<chrono::Utc>::from(modified).format("%d/%m/%Y").to_string();
            let short = p.strip_prefix(home.as_path()).map(|r| format!("~/{}", r.display())).unwrap_or_else(|_| p.display().to_string());
            Some((modified, json!({"chemin": short, "dossier": meta.is_dir(), "modifie": when})))
        })
        .collect();
    found.sort_by_key(|x| std::cmp::Reverse(x.0)); // les plus récents d'abord
    Ok(found.into_iter().take(MAX_RESULTS).map(|x| x.1).collect())
}

#[cfg(not(target_os = "macos"))]
async fn spotlight(_: &str) -> Result<Vec<Value>, String> {
    Err("recherche de fichiers : sur Mac seulement pour l'instant".into())
}

pub fn actions(hud: &UnboundedSender<HudCommand>) -> Vec<ActionSpec> {
    let h = hud.clone();
    vec![
        ActionSpec::new(
            "fichiers.chercher",
            "Trouver un fichier de Monsieur par son nom (Spotlight, dans son dossier personnel) : chemins des plus récents d'abord. Le contenu n'est pas lu.",
            json!({"type": "object", "required": ["nom"], "properties": {"nom": {"type": "string", "description": "mots du nom du fichier"}}}),
            |p: Value| async move {
                let r = spotlight(p["nom"].as_str().unwrap_or_default()).await.map_err(Error::Other)?;
                Ok(json!({"fichiers": r}))
            },
        )
        .read_only(),
        ActionSpec::new(
            "apercu.ouvrir",
            "Montrer un fichier de Monsieur en aperçu (Quick Look : documents, images, vidéos, modèles 3D USDZ…), en lecture seule, sur son écran. Chemin donné par fichiers__chercher.",
            json!({"type": "object", "required": ["chemin"], "properties": {"chemin": {"type": "string"}}}),
            move |p: Value| {
                let h = h.clone();
                async move {
                    let path = allowed(p["chemin"].as_str().unwrap_or_default()).map_err(Error::Other)?;
                    let _ = h.send(HudCommand::Preview { path: path.display().to_string() });
                    Ok(json!({"ok": true, "apercu": path.file_name().map(|n| n.to_string_lossy().to_string())}))
                }
            },
        )
        .read_only(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_home_files() {
        assert!(allowed("/etc/hosts").is_err());
        assert!(allowed("~/.ssh/id_rsa").is_err());
        assert!(allowed("~/Library/Keychains").is_err());
        assert!(allowed("~/../../etc/passwd").is_err());
    }
}
