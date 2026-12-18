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

/// Parakeet TDT 0.6B v3 (NVIDIA, licence CC BY 4.0), version int8 de sherpa-onnx (≈ 640 Mo) : quatre fichiers.
pub const PARAKEET: [Model; 4] = [
    Model { file: "parakeet-tdt-0.6b-v3/encoder.int8.onnx", url: parakeet_url::ENCODER, min_bytes: 600_000_000, sha256: Some("269c3819b33395c9a85b68afa6378d76cb52ccb2f38cb9e657285c23e0a1ebe8") },
    Model { file: "parakeet-tdt-0.6b-v3/decoder.int8.onnx", url: parakeet_url::DECODER, min_bytes: 10_000_000, sha256: Some("0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5") },
    Model { file: "parakeet-tdt-0.6b-v3/joiner.int8.onnx", url: parakeet_url::JOINER, min_bytes: 5_000_000, sha256: Some("cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98") },
    Model { file: "parakeet-tdt-0.6b-v3/tokens.txt", url: parakeet_url::TOKENS, min_bytes: 80_000, sha256: Some("d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d") },
];
mod parakeet_url {
    pub const ENCODER: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/encoder.int8.onnx";
    pub const DECODER: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/decoder.int8.onnx";
    pub const JOINER: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/joiner.int8.onnx";
    pub const TOKENS: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/tokens.txt";
}

/// Dossier de Parakeet, ses quatre fichiers téléchargés si besoin et vérifiés.
pub async fn ensure_parakeet() -> Result<PathBuf> {
    let mut dir = None;
    for m in PARAKEET {
        dir = ensure(m).await?.parent().map(Path::to_path_buf);
    }
    dir.ok_or_else(|| Error::Model("Parakeet : dossier introuvable".into()))
}

/// VoxLock (Apache-2.0), version int8 convertie par sherpa-onnx : modèle d'enrôlement et modèle en flux (≈ 79 Mo).
/// Hébergés avec les versions du dépôt d'Alfred (sherpa-onnx ne les publie qu'en archive).
pub const VOXLOCK: [Model; 2] = [
    Model { file: "voxlock-int8/enroll.onnx", url: "https://github.com/quent1grs/Alfred/releases/download/modeles-voix-1/voxlock-enroll.onnx", min_bytes: 10_000_000, sha256: Some("5d06048c156bb8cd422d29848e6d38fb26a7b39f6f7fd92eccf2a6ed1ce003c6") },
    Model { file: "voxlock-int8/chunk_int8.onnx", url: "https://github.com/quent1grs/Alfred/releases/download/modeles-voix-1/voxlock-chunk_int8.onnx", min_bytes: 60_000_000, sha256: Some("df61a9d0062b0adbcf1182302b1eb8b815f15ac47ea4923e8e164c1aff64121d") },
];

/// Débruiteur GTCRN (MIT, ≈ 0,5 Mo).
pub const GTCRN: Model = Model { file: "gtcrn_simple.onnx", url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speech-enhancement-models/gtcrn_simple.onnx", min_bytes: 400_000, sha256: Some("e77603ac0c23dac3227dd2d7135b3a585cbee2679048aecfa886657d3ae1b534") };

/// Dossier de VoxLock, ses deux fichiers téléchargés si besoin et vérifiés.
pub async fn ensure_voxlock() -> Result<PathBuf> {
    let mut dir = None;
    for m in VOXLOCK {
        dir = ensure(m).await?.parent().map(Path::to_path_buf);
    }
    dir.ok_or_else(|| Error::Model("VoxLock : dossier introuvable".into()))
}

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

/// Empreinte du locuteur : ReDimNet2+ (lab260, licence Apache-2.0, ≈ 51 Mo), exporté en ONNX depuis les poids
/// publiés (spectre compris), vérifié identique à PyTorch. Hébergé avec les versions du dépôt d'Alfred.
pub const SPEAKER: Model = Model {
    file: "redimnet2-plus-b6.onnx",
    url: "https://github.com/quent1grs/Alfred/releases/download/modeles-voix-1/redimnet2-plus-b6.onnx",
    min_bytes: 45_000_000,
    sha256: Some("f822c513fbc13a426baa8f44b8e984c0c66b555b6ac605432c54d161dc7c3fdc"),
};

static SPEAKER_LOADED: tokio::sync::OnceCell<std::sync::Arc<crate::speaker::Speaker>> = tokio::sync::OnceCell::const_new();

/// Modèle d'empreinte du locuteur, téléchargé si besoin et chargé une fois (≈ 60 Mo de mémoire).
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
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::Model(e.to_string()))?;
    }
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
