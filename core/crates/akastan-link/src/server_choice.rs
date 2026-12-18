//! Quel serveur rejoindre au premier lancement, tant que l'appareil n'est pas relié. Priorité :
//!
//! 1. préférence gérée (MDM, déploiement par le service informatique) : clé `server`, et `lock_server` pour
//!    interdire d'en changer ;
//! 2. lien d'invitation `akastan://server/<domaine>` : pré-remplit le champ, la connexion attend un clic ;
//! 3. saisie à la main (« Serveur personnalisé ») ;
//! 4. serveur par défaut fixé à la compilation (`AKASTAN_DEFAULT_SERVER`), pour le grand public.
//!
//! Les étapes 2 et 3 se jouent dans l'accueil ; ce module lit la 1 et décode la 2.

use crate::transport::server_domain;

/// Identifiant de l'app : nom de ses préférences gérées.
pub const BUNDLE_ID: &str = "fr.akastan.alfred";

/// Serveur imposé par le service informatique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Managed {
    /// Domaine du serveur de l'entreprise.
    pub server: String,
    /// Interdit d'en choisir un autre (lien ou saisie).
    pub locked: bool,
}

/// Préférence gérée : profil MDM de l'utilisateur d'abord, puis celui de la machine.
pub fn managed() -> Option<Managed> {
    #[cfg(target_os = "macos")]
    {
        let user = std::env::var("USER")
            .ok()
            .or_else(|| std::env::var("HOME").ok().and_then(|h| std::path::Path::new(&h).file_name().map(|n| n.to_string_lossy().into_owned())))
            .filter(|u| !u.is_empty() && !u.contains('/') && u != "." && u != "..");
        return managed_in(std::path::Path::new("/Library/Managed Preferences"), user.as_deref());
    }
    #[allow(unreachable_code)]
    None
}

/// Préférences gérées sous `base` : `base/<user>/` d'abord, puis `base/`.
#[cfg(target_os = "macos")]
fn managed_in(base: &std::path::Path, user: Option<&str>) -> Option<Managed> {
    let file = format!("{BUNDLE_ID}.plist");
    let paths = user.map(|u| base.join(u).join(&file)).into_iter().chain([base.join(&file)]);
    for p in paths {
        if let Ok(v) = plist::Value::from_file(&p) {
            match read(&v) {
                Some(m) => return Some(m),
                None => tracing::warn!(fichier = %p.display(), "préférence gérée sans serveur valide : ignorée"),
            }
        }
    }
    None
}

/// `server` (domaine) et `lock_server` d'un dictionnaire de préférences.
#[cfg(target_os = "macos")]
fn read(v: &plist::Value) -> Option<Managed> {
    let d = v.as_dictionary()?;
    let server = domain_only(d.get("server")?.as_string()?)?;
    let locked = d.get("lock_server").and_then(plist::Value::as_boolean).unwrap_or(false);
    Some(Managed { server, locked })
}

/// Un domaine nu (« akastan.boite.fr ») ; `https://` toléré, rien d'autre (ni chemin, ni port).
fn domain_only(input: &str) -> Option<String> {
    let t = input.trim().to_lowercase();
    let bare = t.strip_prefix("https://").unwrap_or(&t).trim_end_matches('/');
    server_domain(bare).filter(|d| d == bare)
}

/// Domaine d'un lien `alfred://server/<domaine>` (ou l'ancien `akastan://server/<domaine>`) ; tout autre lien : rien.
pub fn server_link(url: &str) -> Option<String> {
    let t = url.trim();
    ["alfred://server/", "akastan://server/"].into_iter().find_map(|prefix| {
        let n = prefix.len();
        t.get(..n).filter(|p| p.eq_ignore_ascii_case(prefix)).and(t.get(n..)).and_then(domain_only)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_give_a_bare_domain_only() {
        assert_eq!(server_link("akastan://server/Akastan.Boite.fr").as_deref(), Some("akastan.boite.fr"));
        assert_eq!(server_link("alfred://server/boite.fr").as_deref(), Some("boite.fr"));
        assert_eq!(server_link("ALFRED://SERVER/Boite.fr").as_deref(), Some("boite.fr"));
        assert!(server_link("alfred://server/boite.fr:443").is_none());
        assert!(server_link("alfred://autre/boite.fr").is_none());
        assert_eq!(server_link("AKASTAN://server/boite.fr/").as_deref(), Some("boite.fr"));
        for bad in ["akastan://server/", "akastan://server/boite", "akastan://server/boite.fr/x", "akastan://server/boite.fr:443", "akastan://server/1.2.3.4", "akastan://pair/boite.fr", "https://boite.fr"] {
            assert_eq!(server_link(bad), None, "{bad}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn managed_user_profile_wins_over_machine() {
        let base = std::env::temp_dir().join(format!("akastan-mdm-{}", std::process::id()));
        std::fs::create_dir_all(base.join("ana")).unwrap();
        let write = |path: std::path::PathBuf, server: &str, lock: bool| {
            let mut d = plist::Dictionary::new();
            d.insert("server".into(), server.into());
            d.insert("lock_server".into(), lock.into());
            plist::Value::Dictionary(d).to_file_xml(path).unwrap();
        };
        let file = format!("{BUNDLE_ID}.plist");
        // rien : pas de préférence gérée
        assert_eq!(managed_in(&base, Some("ana")), None);
        // machine seule
        write(base.join(&file), "machine.boite.fr", true);
        assert_eq!(managed_in(&base, Some("ana")), Some(Managed { server: "machine.boite.fr".into(), locked: true }));
        // l'utilisateur l'emporte
        write(base.join("ana").join(&file), "user.boite.fr", false);
        assert_eq!(managed_in(&base, Some("ana")), Some(Managed { server: "user.boite.fr".into(), locked: false }));
        // un autre utilisateur : la machine
        assert_eq!(managed_in(&base, Some("bob")).map(|m| m.server), Some("machine.boite.fr".into()));
        // préférence utilisateur invalide (port) : ignorée, la machine s'applique
        write(base.join("ana").join(&file), "user.boite.fr:8443", false);
        assert_eq!(managed_in(&base, Some("ana")).map(|m| m.server), Some("machine.boite.fr".into()));
        std::fs::remove_dir_all(&base).ok();
    }

    // `plist` et `read` n'existent que sur macOS
    #[cfg(target_os = "macos")]
    #[test]
    fn managed_preferences_need_a_domain() {
        let mut d = plist::Dictionary::new();
        d.insert("server".into(), "https://akastan.boite.fr".into());
        assert_eq!(read(&d.clone().into()), Some(Managed { server: "akastan.boite.fr".into(), locked: false }));
        d.insert("lock_server".into(), true.into());
        assert!(read(&d.clone().into()).is_some_and(|m| m.locked));
        d.insert("server".into(), "boite.fr/chemin".into());
        assert_eq!(read(&d.into()), None);
    }
}
