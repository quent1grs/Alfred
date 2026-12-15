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

/// Détecteur de voix Silero v6.2 (≈ 0,9 Mo, licence MIT). Mesuré le 15/12 sur des voix réelles : même tenue que la
/// v5.1.2 sur la parole (72 % contre 74 % des fenêtres), un peu moins déclenché par une voix lointaine.
pub const VAD: Model = Model { file: "ggml-silero-v6.2.0.bin", url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin", min_bytes: 500_000, sha256: Some("2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987") };
/// Petit modèle pour le mot « Alfred » (≈ 60 Mo), réveillé seulement quand quelqu'un parle.
pub const WAKE: Model = Model { file: "ggml-base-q5_1.bin", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin", min_bytes: 40_000_000, sha256: Some("422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898") };
/// Reconnaissance des demandes et de la phrase secrète (≈ 550 Mo, quantifié : ~4× moins de mémoire que large-v3).
pub const STT: Model = Model { file: "ggml-large-v3-turbo-q5_0.bin", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin", min_bytes: 400_000_000, sha256: Some("394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2") };

/// Transcription sur un appareil sans accélération graphique (≈ 190 Mo, 3 à 4 fois plus rapide sur processeur).
pub const SMALL: Model = Model { file: "ggml-small-q5_1.bin", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin", min_bytes: 150_000_000, sha256: Some("ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb") };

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

/// Détecteur du mot « Alfred » : spectre mel et empreintes de parole d'openWakeWord v0.5.1 (Apache-2.0),
/// révision et empreintes figées.
pub const KWS_MEL: Model = Model {
    file: "oww-melspectrogram-0.5.1.onnx",
    url: "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/melspectrogram.onnx",
    min_bytes: 900_000,
    sha256: Some("ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f"),
};
pub const KWS_EMB: Model = Model {
    file: "oww-embedding-0.5.1.onnx",
    url: "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/embedding_model.onnx",
    min_bytes: 1_200_000,
    sha256: Some("70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f"),
};

/// Empreinte du locuteur : WeSpeaker ResNet34 (VoxCeleb, CC BY 4.0, ≈ 26 Mo), révision et empreinte figées.
pub const SPEAKER: Model = Model {
    file: "wespeaker-resnet34-lm.onnx",
    url: "https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM/resolve/f0c48c298fd835726c27956a5d617bad7115627e/voxceleb_resnet34_LM.onnx",
    min_bytes: 25_000_000,
    sha256: Some("7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068"),
};

static SPEAKER_LOADED: tokio::sync::OnceCell<std::sync::Arc<crate::speaker::Speaker>> = tokio::sync::OnceCell::const_new();

/// Modèle d'empreinte du locuteur, téléchargé si besoin et chargé une fois (≈ 30 Mo de mémoire).
pub async fn speaker() -> Result<std::sync::Arc<crate::speaker::Speaker>> {
    SPEAKER_LOADED
        .get_or_try_init(|| async {
            let path = ensure(SPEAKER).await?;
            let s = tokio::task::spawn_blocking(move || crate::speaker::Speaker::load(&path)).await.map_err(|e| Error::Model(e.to_string()))??;
            Ok(std::sync::Arc::new(s))
        })
        .await
        .cloned()
}

/// Les deux modèles du détecteur « Alfred », téléchargés si besoin.
pub async fn kws_features() -> Result<crate::kws::Features> {
    let (mel, emb) = (ensure(KWS_MEL).await?, ensure(KWS_EMB).await?);
    tokio::task::spawn_blocking(move || crate::kws::Features::load(&mel, &emb)).await.map_err(|e| Error::Model(e.to_string()))?
}

/// Le détecteur « Alfred », si Monsieur a appris sa voix ; sinon `None` (le mot est cherché par Whisper).
pub async fn kws() -> Option<std::sync::Arc<crate::kws::Detector>> {
    let voice = crate::kws::Voiceprint::load_saved()?;
    match kws_features().await {
        Ok(features) => Some(std::sync::Arc::new(crate::kws::Detector::new(features, voice))),
        Err(e) => {
            tracing::warn!(erreur = %e, "détecteur « Alfred » indisponible : le mot est cherché par Whisper");
            None
        }
    }
}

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
