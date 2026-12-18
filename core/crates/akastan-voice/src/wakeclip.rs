//! L'extrait envoyé à Parakeet pour juger « Alfred » : niveau ramené vers celui d'une voix normale, et capture de
//! diagnostic.
//!
//! Le 16/12 à 11:23, pendant une vidéo, Parakeet a rendu un texte vide sur un « Alfred » de Monsieur : après
//! l'annulation d'écho, la voix ne pèse que 0,004 à 0,009 RMS, loin du niveau sur lequel le modèle a appris. Le
//! gain est relevé doucement ([`level_for_asr`]) ; un passage sans voix (bruit, reste d'écho) n'est jamais amplifié.
//!
//! `ALFRED_DEBUG_AUDIO=1` : les [`KEEP`] dernières tentatives sont écrites dans [`DIR`], trois WAV 16 kHz mono
//! (flottants) chacune : le micro avant annulation d'écho, la référence du tap (le son du Mac) et exactement ce que
//! Parakeet a reçu.

use std::path::{Path, PathBuf};

const RATE: u32 = 16_000;
/// Niveau visé (RMS) et crête maximale après le gain, gain maximal.
pub const TARGET_RMS: f32 = 0.05;
pub const PEAK_MAX: f32 = 0.8;
pub const GAIN_MAX: f32 = 6.0;
/// Trame de mesure : 20 ms.
const FRAME: usize = RATE as usize / 50;
/// Une voix doit dépasser ce niveau (le plancher de la parole après annulation, voir `home::SPEECH_FLOOR`) et
/// dépasser le fond de l'extrait de 6 dB : sinon c'est du bruit, laissé tel quel.
const VOICE_FLOOR: f32 = 0.0035;
const VOICE_OVER_NOISE: f32 = 2.0;

/// Dossier de la capture de diagnostic, et nombre de tentatives gardées.
pub const DIR: &str = "/tmp/alfred-debug";
pub const KEEP: usize = 5;

/// RMS et crête.
pub fn stats(pcm: &[f32]) -> (f32, f32) {
    if pcm.is_empty() {
        return (0.0, 0.0);
    }
    let rms = (pcm.iter().map(|x| x * x).sum::<f32>() / pcm.len() as f32).sqrt();
    (rms, pcm.iter().fold(0f32, |m, x| m.max(x.abs())))
}

/// Gain à appliquer avant Parakeet : vers [`TARGET_RMS`], crête sous [`PEAK_MAX`], au plus [`GAIN_MAX`], jamais
/// sous 1 ; 1 si l'extrait n'a pas de voix (trames fortes sous [`VOICE_FLOOR`] ou à moins de 6 dB du fond).
pub fn gain_for(pcm: &[f32]) -> f32 {
    let mut frames: Vec<f32> = pcm.chunks(FRAME).filter(|c| c.len() == FRAME).map(|c| stats(c).0).collect();
    if frames.len() < 5 {
        return 1.0;
    }
    frames.sort_by(f32::total_cmp);
    let noise = frames[frames.len() / 5];
    let loud = &frames[frames.len() * 7 / 10..];
    let voice = loud.iter().sum::<f32>() / loud.len() as f32;
    if voice < VOICE_FLOOR || voice < noise * VOICE_OVER_NOISE {
        return 1.0;
    }
    let (rms, peak) = stats(pcm);
    (TARGET_RMS / rms.max(1e-9)).min(PEAK_MAX / peak.max(1e-9)).clamp(1.0, GAIN_MAX)
}

/// L'extrait au niveau de Parakeet (voir [`gain_for`]), et le gain appliqué.
pub fn level_for_asr(pcm: &[f32]) -> (Vec<f32>, f32) {
    let g = gain_for(pcm);
    (pcm.iter().map(|x| x * g).collect(), g)
}

/// Capture de diagnostic demandée (`ALFRED_DEBUG_AUDIO=1`) ?
pub fn debug_enabled() -> bool {
    std::env::var("ALFRED_DEBUG_AUDIO").is_ok_and(|v| v == "1")
}

/// WAV mono 16 kHz en flottants 32 bits (les échantillons exacts).
pub fn write_wav(path: &Path, pcm: &[f32]) -> std::io::Result<()> {
    let data = (pcm.len() * 4) as u32;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&3u16.to_le_bytes()); // flottant IEEE
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for x in pcm {
        b.extend_from_slice(&x.to_le_bytes());
    }
    std::fs::write(path, b)
}

/// Échantillons d'un WAV flottant écrit par [`write_wav`] (ou `afconvert -d LEF32@16000`).
pub fn read_wav(path: &Path) -> std::io::Result<Vec<f32>> {
    let b = std::fs::read(path)?;
    let at = b.windows(4).position(|w| w == b"data").ok_or_else(|| std::io::Error::other("pas de données"))? + 8;
    Ok(b[at..].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect())
}

/// Écrit une tentative (`<horodatage>_micro_avant.wav`, `_tap_ref.wav`, `_parakeet_in.wav`) dans `dir` et ne
/// garde que les [`KEEP`] dernières.
pub fn dump(dir: &Path, stamp: &str, mic: &[f32], tap: &[f32], input: &[f32]) -> std::io::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut written = Vec::new();
    for (name, pcm) in [("micro_avant", mic), ("tap_ref", tap), ("parakeet_in", input)] {
        let p = dir.join(format!("{stamp}_{name}.wav"));
        write_wav(&p, pcm)?;
        written.push(p);
    }
    let mut stamps: Vec<String> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| n.strip_suffix("_parakeet_in.wav").map(str::to_string))
        .collect();
    stamps.sort();
    if stamps.len() > KEEP {
        for old in &stamps[..stamps.len() - KEEP] {
            for name in ["micro_avant", "tap_ref", "parakeet_in"] {
                let _ = std::fs::remove_file(dir.join(format!("{old}_{name}.wav")));
            }
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<f32> {
        read_wav(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/alfred-16k.wav")).unwrap()
    }

    /// « Alfred, quelle heure est-il ? » ramené à `rms`, sur un fond de bruit faible (reste d'écho).
    fn quiet_alfred(rms: f32) -> Vec<f32> {
        let mut pcm = fixture();
        let (r, _) = stats(&pcm);
        let mut x = 11u32;
        for v in pcm.iter_mut() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *v = *v * rms / r + (x as f32 / u32::MAX as f32 - 0.5) * 0.0008;
        }
        pcm
    }

    #[test]
    fn a_quiet_voice_is_raised_noise_is_not() {
        let pcm = quiet_alfred(0.006);
        let (out, g) = level_for_asr(&pcm);
        let (rms, peak) = stats(&out);
        assert!((5.9..=6.0).contains(&g), "voix à 0,006 : gain {g}");
        assert!(rms > 0.03 && peak <= PEAK_MAX + 1e-4, "rms {rms}, crête {peak}");
        // voix déjà forte : crête plafonnée, jamais atténuée
        let loud: Vec<f32> = pcm.iter().map(|x| x * 60.0).collect();
        assert!((1.0..=PEAK_MAX / stats(&loud).1 + 1e-4).contains(&gain_for(&loud)) || gain_for(&loud) == 1.0);
        // reste d'écho seul (0,0005 RMS) ou bruit régulier : jamais amplifié
        let mut x = 5u32;
        let hiss: Vec<f32> = (0..27_200)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.0017
            })
            .collect();
        assert_eq!(gain_for(&hiss), 1.0, "reste d'écho");
        let steady: Vec<f32> = hiss.iter().map(|x| x * 10.0).collect();
        assert_eq!(gain_for(&steady), 1.0, "bruit régulier à 0,005 : pas de voix au-dessus du fond");
        assert_eq!(gain_for(&[0.0; 100]), 1.0);
    }

    #[test]
    fn debug_dump_keeps_the_last_five_attempts() {
        let dir = std::env::temp_dir().join(format!("alfred-debug-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for k in 0..7 {
            dump(&dir, &format!("2026-12-16T11-23-2{k}"), &[0.1; 10], &[0.2; 10], &[0.3, -0.3]).unwrap();
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names.len(), KEEP * 3);
        assert!(names[0].starts_with("2026-12-16T11-23-22_"), "{names:?}");
        assert_eq!(read_wav(&dir.join("2026-12-16T11-23-26_parakeet_in.wav")).unwrap(), vec![0.3, -0.3]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Parakeet entend « Alfred » dans une voix à 0,006 RMS une fois le gain relevé. Il faut le modèle installé
    /// (`PARAKEET_DIR`, sinon le dossier d'Alfred) ; sans lui, le test le dit et s'arrête.
    #[test]
    fn parakeet_hears_alfred_in_a_quiet_voice() {
        let dir = std::env::var("PARAKEET_DIR").map(PathBuf::from).unwrap_or_else(|_| {
            dirs_home().join("Library/Application Support/fr.Akastan.Akastan/models/parakeet-tdt-0.6b-v3")
        });
        if !dir.join("tokens.txt").exists() {
            eprintln!("modèle Parakeet absent ({}) : test sauté", dir.display());
            return;
        }
        let p = crate::asr::Parakeet::load(&dir).unwrap();
        use crate::asr::StreamingAsrEngine;
        let pcm = quiet_alfred(0.006);
        let (input, g) = level_for_asr(&pcm);
        let text = p.transcribe_part(&input).unwrap();
        eprintln!("gain {g:.1} : « {text} » ; sans gain : « {} »", p.transcribe_part(&pcm).unwrap_or_default());
        assert!(crate::text::wake_request(&text).is_some(), "Parakeet a entendu « {text} »");
    }

    fn dirs_home() -> PathBuf {
        PathBuf::from(std::env::var("HOME").unwrap_or_default())
    }
}
