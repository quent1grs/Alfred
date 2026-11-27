//! Profils : une personne = un profil (surnom, réglages, mémoire, journal, connecteurs, lignes téléphoniques,
//! phrase secrète, coffre). Le noyau en sert plusieurs ; chaque appareil appartient à un profil.
//!
//! Rangement (aucun déplacement pour l'installation existante) :
//! - profil principal (`principal`) : réglages et base aux emplacements d'origine, coffre `vault` du trousseau ;
//! - autres profils : `<données>/profiles/<id>/` (`settings.toml`, `akastan.db`), coffre `vault:<id>` ;
//! - état du noyau : `<données>/core/` (identité, appareils, profils, code d'appairage).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::settings::Settings;

pub const MAIN: &str = "principal";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileInfo {
    pub id: String,
    /// Comment Alfred s'adresse à la personne (« Monsieur », un prénom…).
    pub nickname: String,
    pub created_at: i64,
    /// Assistant de démarrage terminé.
    #[serde(default)]
    pub onboarded: bool,
}

#[derive(Debug, Clone)]
pub struct Layout {
    data: PathBuf,
    main_settings: PathBuf,
}

impl Layout {
    pub fn system() -> Result<Self> {
        Ok(Self { data: Settings::data_dir()?, main_settings: Settings::default_path()? })
    }

    /// Rangement dans un dossier donné (tests, noyau Linux avec `AKASTAN_DATA`).
    pub fn at(root: &Path) -> Self {
        Self { data: root.to_path_buf(), main_settings: root.join("settings.toml") }
    }

    pub fn core_dir(&self) -> PathBuf {
        self.data.join("core")
    }

    pub fn profile_dir(&self, id: &str) -> PathBuf {
        if id == MAIN { self.data.clone() } else { self.data.join("profiles").join(id) }
    }

    pub fn settings_path(&self, id: &str) -> PathBuf {
        if id == MAIN { self.main_settings.clone() } else { self.profile_dir(id).join("settings.toml") }
    }

    pub fn db_path(&self, id: &str) -> PathBuf {
        self.profile_dir(id).join("akastan.db")
    }

    fn index(&self) -> PathBuf {
        self.core_dir().join("profiles.json")
    }

    /// Profils connus. Le profil principal existe toujours (créé à la première lecture, surnom repris des réglages).
    pub fn list(&self) -> Result<Vec<ProfileInfo>> {
        let mut list: Vec<ProfileInfo> = match std::fs::read(self.index()) {
            Ok(raw) => serde_json::from_slice(&raw).map_err(|e| Error::Config(format!("profils illisibles : {e}")))?,
            Err(_) => Vec::new(),
        };
        if !list.iter().any(|p| p.id == MAIN) {
            let settings = Settings::load(&self.main_settings).unwrap_or_default();
            // une installation déjà réglée (version précédente) n'a pas besoin de l'assistant
            let onboarded = self.main_settings.exists();
            list.insert(0, ProfileInfo { id: MAIN.into(), nickname: settings.general.user_name.clone(), created_at: crate::store::now_ms(), onboarded });
            self.save(&list)?;
        }
        Ok(list)
    }

    pub fn get(&self, id: &str) -> Result<Option<ProfileInfo>> {
        Ok(self.list()?.into_iter().find(|p| p.id == id))
    }

    fn save(&self, list: &[ProfileInfo]) -> Result<()> {
        std::fs::create_dir_all(self.core_dir())?;
        let tmp = self.index().with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(list).map_err(|e| Error::Config(e.to_string()))?)?;
        std::fs::rename(tmp, self.index())?;
        Ok(())
    }

    /// Nouveau profil ; son identifiant est tiré du surnom (« Madame Durand » → `madame-durand`).
    pub fn create(&self, nickname: &str) -> Result<ProfileInfo> {
        let nickname = nickname.trim();
        if nickname.is_empty() || nickname.chars().count() > 40 {
            return Err(Error::InvalidParams("surnom de 1 à 40 caractères".into()));
        }
        let mut list = self.list()?;
        let base: String = slug(nickname);
        let base = if base.is_empty() { "profil".to_string() } else { base };
        let id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|c| !list.iter().any(|p| &p.id == c)).unwrap_or(base);
        let p = ProfileInfo { id: id.clone(), nickname: nickname.into(), created_at: crate::store::now_ms(), onboarded: false };
        std::fs::create_dir_all(self.profile_dir(&id))?;
        let mut settings = Settings::default();
        settings.general.user_name = nickname.into();
        settings.save(&self.settings_path(&id))?;
        list.push(p.clone());
        self.save(&list)?;
        Ok(p)
    }

    pub fn update(&self, id: &str, f: impl FnOnce(&mut ProfileInfo)) -> Result<()> {
        let mut list = self.list()?;
        let p = list.iter_mut().find(|p| p.id == id).ok_or_else(|| Error::InvalidParams(format!("profil inconnu : {id}")))?;
        f(p);
        self.save(&list)
    }
}

fn slug(s: &str) -> String {
    let folded: String = s
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect();
    let s: String = folded.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-").chars().take(24).collect();
    if s.is_empty() || s.chars().next().is_some_and(|c| c.is_ascii_lowercase()) { s } else { format!("p-{s}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_profile_and_new_profiles() {
        let dir = std::env::temp_dir().join(format!("akastan-profiles-{}", std::process::id()));
        let l = Layout::at(&dir);
        let list = l.list().unwrap();
        assert_eq!(list[0].id, MAIN);
        assert_eq!(l.settings_path(MAIN), dir.join("settings.toml"));
        let a = l.create("Madame Durand").unwrap();
        let b = l.create("Madame Durand").unwrap();
        assert_eq!((a.id.as_str(), b.id.as_str()), ("madame-durand", "madame-durand-2"));
        assert_eq!(Settings::load(&l.settings_path(&a.id)).unwrap().general.user_name, "Madame Durand");
        assert_eq!(l.db_path(&a.id), dir.join("profiles/madame-durand/akastan.db"));
        l.update(&a.id, |p| p.onboarded = true).unwrap();
        assert!(l.get(&a.id).unwrap().unwrap().onboarded);
        assert!(l.create("  ").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
