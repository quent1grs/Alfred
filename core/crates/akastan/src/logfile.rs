//! Journal du client sur disque (`~/Library/Logs/alfred.log` sur Mac) : horodatages techniques seuls (réveil,
//! fin de parole, voix, HUD), jamais de texte dicté ni généré. Plafonné : au-delà de [`CAP`] octets, le fichier
//! devient `alfred.log.1` (un seul ancien gardé), donc 2 × 5 Mo au plus.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

/// Taille au-delà de laquelle le journal passe en `.1`.
pub const CAP: u64 = 5 * 1024 * 1024;

pub struct CappedLog {
    path: PathBuf,
    cap: u64,
    file: Option<File>,
    size: u64,
}

impl CappedLog {
    pub fn open(path: PathBuf, cap: u64) -> Self {
        let mut l = Self { path, cap, file: None, size: 0 };
        l.reopen();
        if l.size > cap {
            l.rotate();
        }
        l
    }

    /// Chemin habituel du journal : `~/Library/Logs/alfred.log` sur Mac, rien ailleurs (sortie d'erreur seule).
    pub fn default_path() -> Option<PathBuf> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Logs/alfred.log"))
    }

    fn reopen(&mut self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut o = OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        self.file = o.open(&self.path).ok();
        self.size = self.file.as_ref().and_then(|f| f.metadata().ok()).map_or(0, |m| m.len());
    }

    fn rotate(&mut self) {
        self.file = None;
        let mut old = self.path.clone().into_os_string();
        old.push(".1");
        let _ = std::fs::rename(&self.path, old);
        self.reopen();
    }
}

impl Write for CappedLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.size > 0 && self.size + buf.len() as u64 > self.cap {
            self.rotate();
        }
        match &mut self.file {
            Some(f) => {
                let n = f.write(buf)?;
                self.size += n as u64;
                Ok(n)
            }
            // fichier impossible à ouvrir : le journal reste sur la sortie d'erreur, rien ne casse
            None => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Au-delà du plafond, le journal passe en `.1` et repart vide ; jamais plus de deux fichiers.
    #[test]
    fn log_is_capped_and_rotated() {
        let dir = std::env::temp_dir().join(format!("alfred-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("alfred.log");
        let mut l = CappedLog::open(path.clone(), 100);
        for _ in 0..5 {
            l.write_all(&[b'x'; 40]).unwrap();
        }
        l.flush().unwrap();
        let len = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        assert!(len(&path) <= 100, "{}", len(&path));
        assert!(len(&dir.join("alfred.log.1")) <= 100);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
