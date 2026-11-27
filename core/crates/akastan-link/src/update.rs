//! Mises à jour **signées** (Ed25519) du noyau et des clients.
//!
//! Un manifeste JSON (version, notes, fichiers par système avec leur SHA-256) est signé avec la clé privée de
//! Monsieur (`akastand update sign`). Akastan ne fait confiance qu'à la clé publique livrée avec lui
//! (`packaging/update-key.pub`, vide = mises à jour désactivées) : un manifeste ou un fichier modifié est refusé.
//! L'installation reste un geste de Monsieur : Akastan vérifie, télécharge et prévient.

use base64::Engine as _;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Clé publique de signature (base64), livrée avec Akastan.
pub const PUBLIC_KEY: &str = include_str!("../../../packaging/update-key.pub");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub files: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileEntry {
    /// `macos`, `windows`, `linux`, `linux-core`…
    pub platform: String,
    pub url: String,
    pub sha256: String,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// Nouvelle paire de clés : (privée, publique), en base64.
pub fn keygen() -> Result<(String, String), String> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| e.to_string())?;
    let sk = SigningKey::from_bytes(&seed);
    Ok((b64().encode(sk.to_bytes()), b64().encode(sk.verifying_key().to_bytes())))
}

pub fn sign(manifest: &[u8], secret_b64: &str) -> Result<String, String> {
    let raw: [u8; 32] = b64().decode(secret_b64.trim()).map_err(|e| e.to_string())?.try_into().map_err(|_| "clé privée invalide")?;
    Ok(b64().encode(SigningKey::from_bytes(&raw).sign(manifest).to_bytes()))
}

/// Vérifie la signature d'un manifeste avec la clé publique donnée.
pub fn verify(manifest: &[u8], signature_b64: &str, public_b64: &str) -> Result<Manifest, String> {
    let pk: [u8; 32] = b64().decode(public_b64.trim()).map_err(|_| "clé publique invalide")?.try_into().map_err(|_| "clé publique invalide")?;
    let key = VerifyingKey::from_bytes(&pk).map_err(|_| "clé publique invalide")?;
    let sig: [u8; 64] = b64().decode(signature_b64.trim()).map_err(|_| "signature illisible")?.try_into().map_err(|_| "signature illisible")?;
    key.verify(manifest, &Signature::from_bytes(&sig)).map_err(|_| "signature invalide : manifeste refusé")?;
    serde_json::from_slice(manifest).map_err(|e| format!("manifeste illisible : {e}"))
}

/// `a` plus récente que `b` (versions « x.y.z »).
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| v.trim_start_matches('v').split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parse(a) > parse(b)
}

/// Fichier téléchargé conforme au manifeste.
pub fn check_file(bytes: &[u8], entry: &FileEntry) -> bool {
    hex::encode(Sha256::digest(bytes)) == entry.sha256.to_lowercase()
}

/// Mise à jour disponible à `url` (manifeste et `url.sig`), signée par la clé livrée. `None` : à jour, ou
/// mises à jour non configurées.
pub async fn available(url: &str) -> Result<Option<Manifest>, String> {
    if PUBLIC_KEY.trim().is_empty() || url.trim().is_empty() {
        return Ok(None);
    }
    if !url.starts_with("https://") {
        return Err("adresse de mise à jour : HTTPS obligatoire".into());
    }
    let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    let get = async |u: String| -> Result<Vec<u8>, String> {
        let r = http.get(u).send().await.map_err(|e| e.without_url().to_string())?.error_for_status().map_err(|e| e.without_url().to_string())?;
        Ok(r.bytes().await.map_err(|e| e.to_string())?.to_vec())
    };
    let manifest = get(url.to_string()).await?;
    let sig = get(format!("{url}.sig")).await?;
    let m = verify(&manifest, &String::from_utf8_lossy(&sig), PUBLIC_KEY)?;
    Ok(newer(&m.version, env!("CARGO_PKG_VERSION")).then_some(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_manifest_roundtrip_and_tamper() {
        let (sk, pk) = keygen().unwrap();
        let m = serde_json::to_vec(&Manifest { version: "0.3.0".into(), notes: String::new(), files: vec![FileEntry { platform: "macos".into(), url: "https://x/a.dmg".into(), sha256: hex::encode(Sha256::digest(b"app")) }] }).unwrap();
        let sig = sign(&m, &sk).unwrap();
        let got = verify(&m, &sig, &pk).unwrap();
        assert!(check_file(b"app", &got.files[0]));
        assert!(!check_file(b"piege", &got.files[0]));
        let mut bad = m.clone();
        bad[5] ^= 1;
        assert!(verify(&bad, &sig, &pk).is_err(), "manifeste modifié : refusé");
        let (_, other) = keygen().unwrap();
        assert!(verify(&m, &sig, &other).is_err(), "autre clé : refusé");
        assert!(newer("0.10.0", "0.9.9") && !newer("0.2.0", "0.2.0"));
    }
}
