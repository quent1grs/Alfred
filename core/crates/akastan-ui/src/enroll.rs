//! Enrôlement réel de la voix de Monsieur (étape « Votre voix » de l'accueil, Réglages → Voix) : chaque phrase lue
//! devient une empreinte de locuteur sur ce Mac ([`akastan_voice::speaker`]). À la fin, les empreintes, leur seuil et
//! un échantillon de 6 s de la voix (pour l'extraction de voix en open space) vont dans le coffre chiffré du noyau ;
//! le reste du son est oublié. L'écoute de l'appareil relit le tout.

use std::sync::{Arc, LazyLock, Mutex};

use akastan_core::secrets::names;
use akastan_link::Remote;
use akastan_link::proto::Request;
use akastan_voice::speaker::{Phrase, VoiceId};

use crate::services::{Pending, PhraseCheck, VoiceEnrollment};

/// Exécuteur du modèle (téléchargement compris) : un fil, réveillé seulement pendant l'enrôlement.
static RUNTIME: LazyLock<Option<tokio::runtime::Runtime>> =
    LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("akastan-voix").enable_all().build().ok());

fn on_runtime<T: Send + 'static>(fut: impl std::future::Future<Output = Result<T, String>> + Send + 'static) -> Pending<T> {
    Box::pin(async move {
        let Some(rt) = RUNTIME.as_ref() else { return Err("exécuteur indisponible".into()) };
        rt.spawn(fut).await.unwrap_or_else(|_| Err("calcul interrompu".into()))
    })
}

pub struct LocalEnrollment {
    remote: Remote,
    phrases: Arc<Mutex<Vec<Phrase>>>,
    /// Son des phrases réussies, gardé jusqu'à la fin de l'enrôlement : l'échantillon de voix de l'extraction en
    /// open space (6 s au plus) en est tiré, puis il est oublié.
    audio: Arc<Mutex<Vec<Vec<f32>>>>,
}

impl LocalEnrollment {
    pub fn new(remote: Remote) -> Self {
        Self { remote, phrases: Arc::default(), audio: Arc::default() }
    }
}

impl VoiceEnrollment for LocalEnrollment {
    fn reset(&self) {
        self.phrases.lock().unwrap().clear();
        self.audio.lock().unwrap().clear();
    }

    fn check_phrase(&self, pcm: Vec<f32>, voiced: f32, noise: f32) -> Pending<PhraseCheck> {
        if noise > 0.35 {
            return Box::pin(async { Ok(PhraseCheck::Noisy) });
        }
        if voiced < 1.0 {
            return Box::pin(async { Ok(PhraseCheck::TooShort) });
        }
        let (phrases, audio) = (self.phrases.clone(), self.audio.clone());
        on_runtime(async move {
            let model = akastan_voice::models::speaker().await.map_err(|e| format!("Modèle de voix indisponible : {e}"))?;
            let (phrase, pcm) = tokio::task::spawn_blocking(move || (model.phrase(&pcm), pcm)).await.map_err(|e| e.to_string())?;
            match phrase {
                Ok(p) => {
                    phrases.lock().unwrap().push(p);
                    audio.lock().unwrap().push(pcm);
                    Ok(PhraseCheck::Good)
                }
                Err(_) => Ok(PhraseCheck::TooShort),
            }
        })
    }

    fn finish(&self) -> Pending<()> {
        let id = VoiceId::enroll(&self.phrases.lock().unwrap()).map(|mut id| {
            id.set_sample(&akastan_voice::tse::voice_sample(&std::mem::take(&mut *self.audio.lock().unwrap())));
            id
        });
        let remote = self.remote.clone();
        Box::pin(async move {
            let id = id.map_err(|e| e.to_string())?;
            let value = serde_json::to_string(&id).map_err(|e| e.to_string())?;
            remote.call(Request::SetSecret { name: names::VOICE_ID.into(), value }).await.map_err(|e| format!("Empreinte non enregistrée : {e}"))?;
            // l'écoute de cet appareil la reprend à la réponse
            let _ = remote.call(Request::VoiceId).await;
            Ok(())
        })
    }
}
