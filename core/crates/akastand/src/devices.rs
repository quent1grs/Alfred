//! Appareils appairés et codes d'appairage (`<données>/core/`).
//!
//! - `devices.json` : empreinte du certificat de chaque appareil, son profil, sa date d'appairage.
//! - `pairing.json` (0600) : code à usage unique en cours, valable 10 minutes, 5 essais au plus. Un client sur la
//!   même machine et le même compte peut le lire : il s'appaire alors sans rien saisir.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use akastan_core::store::now_ms;
use akastan_link::proto::DeviceInfo;
use serde::{Deserialize, Serialize};

const CODE_TTL_MS: i64 = 10 * 60 * 1000;
const MAX_TRIES: u32 = 5;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub fingerprint: String,
    pub profile: String,
    pub paired_at: i64,
    #[serde(default)]
    pub last_seen: i64,
    /// Compte connecté sur cet appareil (vide : personne).
    #[serde(default)]
    pub account: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingFile {
    pub code: String,
    pub expires_at: i64,
    #[serde(default)]
    pub tries: u32,
}

pub struct Devices {
    dir: PathBuf,
    lock: Mutex<()>,
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, path)
}

impl Devices {
    pub fn new(core_dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(core_dir);
        Self { dir: core_dir.to_path_buf(), lock: Mutex::new(()) }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("devices.json")
    }

    /// Passage à la liaison iroh : les anciennes clés d'appareil (certificats) ne servent plus, chaque appareil
    /// s'appaire de nouveau. La liste est gardée à côté (`devices.avant-iroh.json`).
    pub fn forget_all(&self) {
        let _g = self.lock.lock().unwrap();
        let _ = std::fs::rename(self.path(), self.dir.join("devices.avant-iroh.json"));
    }

    pub fn pairing_path(core_dir: &Path) -> PathBuf {
        core_dir.join("pairing.json")
    }

    pub fn list(&self) -> Vec<Device> {
        std::fs::read(self.path()).ok().and_then(|r| serde_json::from_slice(&r).ok()).unwrap_or_default()
    }

    fn save(&self, list: &[Device]) {
        if let Ok(b) = serde_json::to_vec_pretty(list) {
            let _ = write_private(&self.path(), &b);
        }
    }

    pub fn by_fingerprint(&self, fp: &str) -> Option<Device> {
        self.list().into_iter().find(|d| d.fingerprint == fp)
    }

    pub fn add(&self, name: &str, platform: &str, fingerprint: &str, profile: &str) -> Device {
        let _g = self.lock.lock().unwrap();
        let mut list = self.list();
        list.retain(|d| d.fingerprint != fingerprint); // réappairage du même appareil
        let mut b = [0u8; 6];
        getrandom::fill(&mut b).unwrap_or_default();
        let d = Device {
            id: hex::encode(b),
            name: name.chars().take(60).collect(),
            platform: platform.chars().take(20).collect(),
            fingerprint: fingerprint.into(),
            profile: profile.into(),
            paired_at: now_ms(),
            last_seen: now_ms(),
            account: String::new(),
        };
        list.push(d.clone());
        self.save(&list);
        d
    }

    /// Connexion (ou déconnexion, `account` vide) d'un compte sur cet appareil : il passe sur son profil.
    pub fn bind(&self, id: &str, account: &str, profile: &str) {
        let _g = self.lock.lock().unwrap();
        let mut list = self.list();
        if let Some(d) = list.iter_mut().find(|d| d.id == id) {
            d.account = account.into();
            d.profile = profile.into();
        }
        self.save(&list);
    }

    /// Compte retiré ou suspendu : ses appareils sont déconnectés.
    pub fn unbind_account(&self, account: &str) -> Vec<String> {
        let _g = self.lock.lock().unwrap();
        let mut list = self.list();
        let mut ids = Vec::new();
        for d in list.iter_mut().filter(|d| d.account == account) {
            d.account.clear();
            d.profile.clear();
            ids.push(d.id.clone());
        }
        self.save(&list);
        ids
    }

    pub fn revoke(&self, id: &str) -> Option<Device> {
        let _g = self.lock.lock().unwrap();
        let mut list = self.list();
        let gone = list.iter().position(|d| d.id == id).map(|i| list.remove(i));
        self.save(&list);
        gone
    }

    pub fn seen(&self, id: &str) {
        let _g = self.lock.lock().unwrap();
        let mut list = self.list();
        if let Some(d) = list.iter_mut().find(|d| d.id == id) {
            d.last_seen = now_ms();
            self.save(&list);
        }
    }

    pub fn info(&self, profile: &str, online: &[String], current: &str) -> Vec<DeviceInfo> {
        self.list()
            .into_iter()
            .filter(|d| d.profile == profile)
            .map(|d| DeviceInfo { online: online.contains(&d.id), current: d.id == current, id: d.id, name: d.name, platform: d.platform, profile: d.profile, paired_at: d.paired_at, last_seen: d.last_seen })
            .collect()
    }

    /// Nouveau code à 6 chiffres (remplace le précédent).
    pub fn new_code(&self) -> PairingFile {
        let mut b = [0u8; 4];
        getrandom::fill(&mut b).unwrap_or_default();
        let code = format!("{:06}", u32::from_be_bytes(b) % 1_000_000);
        let p = PairingFile { code, expires_at: now_ms() + CODE_TTL_MS, tries: 0 };
        if let Ok(raw) = serde_json::to_vec(&p) {
            let _ = write_private(&Self::pairing_path(&self.dir), &raw);
        }
        p
    }

    /// Vérifie un code (temps constant) ; un code juste est consommé, cinq erreurs l'annulent.
    pub fn check_code(&self, code: &str) -> bool {
        let _g = self.lock.lock().unwrap();
        let path = Self::pairing_path(&self.dir);
        let Some(mut p) = std::fs::read(&path).ok().and_then(|r| serde_json::from_slice::<PairingFile>(&r).ok()) else { return false };
        if p.expires_at < now_ms() || p.tries >= MAX_TRIES {
            let _ = std::fs::remove_file(&path);
            return false;
        }
        let ok = code.len() == p.code.len() && code.bytes().zip(p.code.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0;
        if ok {
            let _ = std::fs::remove_file(&path);
        } else {
            p.tries += 1;
            if let Ok(raw) = serde_json::to_vec(&p) {
                let _ = write_private(&path, &raw);
            }
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_single_use_and_limited() {
        let dir = std::env::temp_dir().join(format!("akastan-devices-{}", std::process::id()));
        let d = Devices::new(&dir);
        let p = d.new_code();
        assert!(d.check_code(&p.code));
        assert!(!d.check_code(&p.code), "usage unique");
        let p = d.new_code();
        for _ in 0..MAX_TRIES {
            assert!(!d.check_code("000000x"));
        }
        assert!(!d.check_code(&p.code), "trop d'essais : code annulé");
        let dev = d.add("Mac", "macos", "ab", "principal");
        assert_eq!(d.by_fingerprint("ab").unwrap().id, dev.id);
        d.revoke(&dev.id);
        assert!(d.by_fingerprint("ab").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
