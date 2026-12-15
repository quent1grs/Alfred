//! Extraction de la voix de Monsieur (open space) : seule sa voix passe vers la détection de voix, le mot
//! « Alfred » et la transcription ; les collègues sont retirés **avant** d'être entendus.
//!
//! - **VoxLock** (Apache-2.0, 27 M paramètres, causal) : garde une voix donnée par un échantillon de Monsieur (≈ 3 à
//!   6 s, pris à l'enrôlement), retard ≈ 24 ms. Via sherpa-onnx, sur le processeur.
//! - **GTCRN** (MIT, 48 k paramètres) : débruiteur général, quand aucun échantillon de voix n'existe encore.
//!
//! Le son brut n'est pas modifié : l'empreinte du locuteur (`speaker.rs`) le reçoit tel quel, pour ne pas lisser
//! les traits de la voix qu'elle compare. Rien ne quitte la machine ; l'échantillon de voix n'existe sur le disque
//! que le temps de créer l'extracteur (fichier privé, effacé aussitôt).

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::{Error, Result};

const RATE: i32 = 16_000;

/// Extracteur en flux : un bloc du micro entre, le son nettoyé sort (avec le retard du modèle).
pub struct Isolator {
    d: sherpa_onnx::OnlineSpeechDenoiser,
    /// `VoxLock` ou `GTCRN`, pour Alfred Medic.
    pub kind: &'static str,
}

fn threads() -> i32 {
    1
}

/// WAV 16 kHz mono en flottants 32 bits.
fn wav_bytes(pcm: &[f32]) -> Vec<u8> {
    let data = pcm.len() * 4;
    let mut b = Vec::with_capacity(44 + data);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((36 + data) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&3u16.to_le_bytes()); // flottants IEEE
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&(RATE as u32).to_le_bytes());
    b.extend_from_slice(&(RATE as u32 * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data as u32).to_le_bytes());
    pcm.iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
    b
}

impl Isolator {
    /// VoxLock conditionné par `sample` (au moins 3 s de la voix de Monsieur).
    pub fn voxlock(dir: &Path, sample: &[f32]) -> Result<Self> {
        if sample.len() < 3 * RATE as usize {
            return Err(Error::Model("échantillon de voix trop court (3 s au moins)".into()));
        }
        // fichier privé le temps de la création : sherpa-onnx lit l'échantillon une fois, puis il est effacé
        let tmp = std::env::temp_dir().join(format!("alfred-voix-{}.wav", std::process::id()));
        {
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| Error::Model(e.to_string()))?;
            f.write_all(&wav_bytes(sample)).map_err(|e| Error::Model(e.to_string()))?;
        }
        let mut c = sherpa_onnx::OnlineSpeechDenoiserConfig::default();
        c.model.voxlock.enroll_model = Some(dir.join("enroll.onnx").to_string_lossy().to_string());
        c.model.voxlock.chunk_model = Some(dir.join("chunk_int8.onnx").to_string_lossy().to_string());
        c.model.voxlock.voice_sample = Some(tmp.to_string_lossy().to_string());
        c.model.num_threads = threads();
        c.model.provider = Some("cpu".into());
        let d = sherpa_onnx::OnlineSpeechDenoiser::create(&c);
        let _ = std::fs::remove_file(&tmp);
        Ok(Self { d: d.ok_or_else(|| Error::Model("VoxLock : chargement impossible".into()))?, kind: "VoxLock" })
    }

    /// Débruiteur GTCRN (aucune voix privilégiée).
    pub fn gtcrn(model: &Path) -> Result<Self> {
        let mut c = sherpa_onnx::OnlineSpeechDenoiserConfig::default();
        c.model.gtcrn.model = Some(model.to_string_lossy().to_string());
        c.model.num_threads = threads();
        c.model.provider = Some("cpu".into());
        let d = sherpa_onnx::OnlineSpeechDenoiser::create(&c).ok_or_else(|| Error::Model("GTCRN : chargement impossible".into()))?;
        Ok(Self { d, kind: "GTCRN" })
    }

    /// Un bloc de son (16 kHz) : le son nettoyé prêt (parfois vide, parfois plus long, selon le découpage du modèle).
    pub fn process(&self, block: &[f32]) -> Vec<f32> {
        self.d.run(block, RATE).samples
    }

    /// Repart d'un état vierge (après une coupure du micro).
    pub fn reset(&self) {
        self.d.reset();
    }
}

/// Échantillon de voix pour VoxLock tiré des phrases d'enrôlement : les plus longues d'abord, jusqu'à 6 s.
pub fn voice_sample(phrases: &[Vec<f32>]) -> Vec<f32> {
    let mut by_len: Vec<&Vec<f32>> = phrases.iter().collect();
    by_len.sort_by_key(|p| std::cmp::Reverse(p.len()));
    let mut out = Vec::new();
    for p in by_len {
        if out.len() >= 6 * RATE as usize {
            break;
        }
        out.extend_from_slice(p);
    }
    out.truncate(6 * RATE as usize);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_wav16(path: &Path) -> Vec<f32> {
        let b = std::fs::read(path).unwrap();
        let at = b.windows(4).position(|w| w == b"data").unwrap() + 8;
        b[at..].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as f32 / 32768.0).collect()
    }

    #[test]
    fn sample_takes_the_longest_phrases_up_to_six_seconds() {
        let s = voice_sample(&[vec![0.1; 16_000], vec![0.2; 64_000], vec![0.3; 48_000]]);
        assert_eq!(s.len(), 96_000);
        assert_eq!(s[0], 0.2);
        assert_eq!(s[70_000], 0.3);
        assert!(voice_sample(&[]).is_empty());
    }

    #[test]
    fn wav_header_is_valid() {
        let b = wav_bytes(&[0.5; 10]);
        assert_eq!(&b[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), 40);
        assert_eq!(b.len(), 84);
    }

    /// VoxLock en flux sur le mélange fourni avec le modèle : `VOXLOCK_DIR` (dossier du modèle et de `test_wavs/`).
    /// Mesure le temps par bloc de 40 ms (doit rester très en dessous de 40 ms).
    #[test]
    #[ignore]
    fn voxlock_streams_in_real_time() {
        let Ok(dir) = std::env::var("VOXLOCK_DIR") else { return };
        let dir = Path::new(&dir);
        let sample = read_wav16(&dir.join("test_wavs/en-voice-sample-f.wav"));
        let mix = read_wav16(&dir.join("test_wavs/en-combined.wav"));
        let iso = Isolator::voxlock(dir, &sample).unwrap();
        let block: usize = std::env::var("VOXLOCK_BLOCK").ok().and_then(|b| b.parse().ok()).unwrap_or(640);
        eprintln!("pas du modèle : {} échantillons", iso.d.frame_shift_in_samples());
        let t = std::time::Instant::now();
        let mut out = Vec::new();
        for c in mix.chunks(block) {
            out.extend(iso.process(c));
        }
        let per = t.elapsed() * 640 / mix.len().max(1) as u32;
        let rms = |a: &[f32]| (a.iter().map(|x| x * x).sum::<f32>() / a.len().max(1) as f32).sqrt();
        eprintln!("{} blocs de 40 ms, {per:?} par bloc ; niveau entrée {:.3}, sortie {:.3}", mix.len() / 640, rms(&mix), rms(&out));
        assert!(per < std::time::Duration::from_millis(40));
    }
}
