//! Modèles locaux (whisper.cpp) : téléchargés une fois depuis le dépôt officiel, en HTTPS, dans le dossier de
//! données d'Akastan. L'empreinte SHA-256 est enregistrée au premier téléchargement puis vérifiée à chaque
//! chargement : un fichier modifié ensuite est refusé.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::{Error, Result};

#[derive(Debug, Clone, Copy)]
pub struct Model {
    pub file: &'static str,
    pub url: &'static str,
    /// Taille minimale attendue (garde-fou contre une page d'erreur enregistrée comme modèle).
    pub min_bytes: u64,
    /// Empreinte SHA-256 connue d'avance (sinon : enregistrée au premier téléchargement).
    pub sha256: Option<&'static str>,
}

/// Détecteur de voix Silero v5 (≈ 0,9 Mo).
pub const VAD: Model = Model { file: "ggml-silero-v5.1.2.bin", url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin", min_bytes: 500_000, sha256: None };
/// Petit modèle pour le mot « Alfred » (≈ 60 Mo), réveillé seulement quand quelqu'un parle.
pub const WAKE: Model = Model { file: "ggml-base-q5_1.bin", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin", min_bytes: 40_000_000, sha256: None };
/// Reconnaissance des demandes et de la phrase secrète (≈ 550 Mo, quantifié : ~4× moins de mémoire que large-v3).
pub const STT: Model = Model { file: "ggml-large-v3-turbo-q5_0.bin", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin", min_bytes: 400_000_000, sha256: None };

/// Transcription sur un appareil sans accélération graphique (≈ 190 Mo, 3 à 4 fois plus rapide sur processeur).
pub const SMALL: Model = Model { file: "ggml-small-q5_1.bin", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin", min_bytes: 150_000_000, sha256: None };

/// Modèle de transcription de l'appareil selon le réglage : `turbo`, `small`, ou `auto` (grand modèle avec Metal,
/// petit sinon).
pub fn device_stt(choice: &str) -> Model {
    match choice {
        "turbo" => STT,
        "small" | "scribe" => SMALL,
        _ if cfg!(all(target_os = "macos", target_arch = "aarch64")) => STT,
        _ => SMALL,
    }
}

/// Fin de parole sémantique Smart Turn v3.2 (≈ 31 Mo), révision et empreinte figées. Version non quantifiée :
/// la version int8 (8 Mo) donne des résultats faux avec `tract` ; celle-ci reproduit la référence au millième,
/// en ≈ 17 ms par jugement, pour ≈ 19 Mo de mémoire en plus.
pub const TURN: Model = Model {
    file: "smart-turn-v3.2.onnx",
    url: "https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/f766f81d3cfdf7737ac64aad813d91bbfd56bf93/smart-turn-v3.2-gpu.onnx",
    min_bytes: 25_000_000,
    sha256: Some("ab8dc64b88713f90b571c15b714bd1330e6c883cad8763dacf65c9376dc539be"),
};

pub fn dir() -> Result<PathBuf> {
    let d = akastan_core::settings::Settings::data_dir().map_err(|e| Error::Model(e.to_string()))?.join("models");
    std::fs::create_dir_all(&d).map_err(|e| Error::Model(e.to_string()))?;
    Ok(d)
}

fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| Error::Model(e.to_string()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| Error::Model(e.to_string()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Chemin du modèle, téléchargé si besoin, empreinte vérifiée.
pub async fn ensure(m: Model) -> Result<PathBuf> {
    let d = dir()?;
    let path = d.join(m.file);
    let sum = d.join(format!("{}.sha256", m.file));
    if path.exists() {
        let expected = m.sha256.map(String::from).unwrap_or_else(|| std::fs::read_to_string(&sum).unwrap_or_default());
        let p = path.clone();
        let actual = tokio::task::spawn_blocking(move || sha256_file(&p)).await.map_err(|e| Error::Model(e.to_string()))??;
        if expected.trim().is_empty() {
            std::fs::write(&sum, &actual).map_err(|e| Error::Model(e.to_string()))?;
            return Ok(path);
        }
        if expected.trim() == actual {
            return Ok(path);
        }
        return Err(Error::Model(format!("{} a été modifié depuis son téléchargement : supprimez-le pour le retélécharger", m.file)));
    }
    tracing::info!(modele = m.file, "téléchargement du modèle");
    let http = reqwest::Client::builder().build().map_err(|e| Error::Model(e.to_string()))?;
    let resp = http.get(m.url).send().await.map_err(|e| Error::Model(e.without_url().to_string()))?.error_for_status().map_err(|e| Error::Model(e.without_url().to_string()))?;
    let tmp = d.join(format!("{}.part", m.file));
    let mut f = tokio::fs::File::create(&tmp).await.map_err(|e| Error::Model(e.to_string()))?;
    let mut h = Sha256::new();
    let mut size = 0u64;
    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| Error::Model(e.to_string()))?;
        h.update(&chunk);
        size += chunk.len() as u64;
        f.write_all(&chunk).await.map_err(|e| Error::Model(e.to_string()))?;
    }
    f.flush().await.map_err(|e| Error::Model(e.to_string()))?;
    drop(f);
    if size < m.min_bytes {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Model(format!("{} : fichier incomplet ({size} octets)", m.file)));
    }
    let digest = hex::encode(h.finalize());
    if let Some(pin) = m.sha256
        && pin != digest {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Model(format!("{} : empreinte inattendue, fichier refusé", m.file)));
        }
    std::fs::write(&sum, &digest).map_err(|e| Error::Model(e.to_string()))?;
    std::fs::rename(&tmp, &path).map_err(|e| Error::Model(e.to_string()))?;
    Ok(path)
}

type Loaded = (PathBuf, std::sync::Arc<crate::stt::Whisper>, std::sync::Arc<crate::stt::Whisper>);
static LOADED: tokio::sync::Mutex<Option<Loaded>> = tokio::sync::Mutex::const_new(None);

/// Modèles vocaux chargés une seule fois pour tout le processus (maison et téléphone) :
/// (chemin du détecteur de voix, Whisper « Alfred », Whisper complet).
pub async fn loaded() -> Result<Loaded> {
    let mut g = LOADED.lock().await;
    if let Some(l) = g.as_ref() {
        return Ok(l.clone());
    }
    let vad = ensure(VAD).await?;
    let (wake, stt) = (ensure(WAKE).await?, ensure(STT).await?);
    let load = |p: PathBuf| tokio::task::spawn_blocking(move || crate::stt::Whisper::load(&p));
    let w = load(wake).await.map_err(|e| Error::Model(e.to_string()))??;
    let s = load(stt).await.map_err(|e| Error::Model(e.to_string()))??;
    let l = (vad, w.shared(), s.shared());
    *g = Some(l.clone());
    Ok(l)
}

static TURN_LOADED: tokio::sync::OnceCell<Option<std::sync::Arc<crate::turn::SmartTurn>>> = tokio::sync::OnceCell::const_new();

/// Smart Turn, chargé une fois. `None` s'il est indisponible : la fin de parole se juge alors au silence seul.
pub async fn turn() -> Option<std::sync::Arc<crate::turn::SmartTurn>> {
    TURN_LOADED
        .get_or_init(|| async {
            let path = match ensure(TURN).await {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(erreur = %e, "Smart Turn indisponible : fin de parole au silence");
                    return None;
                }
            };
            match tokio::task::spawn_blocking(move || crate::turn::SmartTurn::load(&path)).await {
                Ok(Ok(t)) => Some(std::sync::Arc::new(t)),
                Ok(Err(e)) => {
                    tracing::warn!(erreur = %e, "Smart Turn indisponible : fin de parole au silence");
                    None
                }
                Err(_) => None,
            }
        })
        .await
        .clone()
}

/// Libère les modèles (GPU compris) avant la fin du processus : ggml/Metal refuse d'être détruit au moment
/// de `exit` avec des ressources encore allouées.
pub fn unload() {
    if let Ok(mut g) = LOADED.try_lock() {
        g.take();
    }
}
