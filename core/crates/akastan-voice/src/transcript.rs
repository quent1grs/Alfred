//! Transcription d'une phrase en un seul passage : chaque morceau n'est décodé qu'une fois.
//!
//! Parakeet TDT v3 (sherpa-onnx) décode une phrase entière à la fois ; pour ne pas tout redécoder à la fin, la phrase
//! est découpée aux pauses (le détecteur de voix les signale, voir `home.rs`) : chaque morceau clos part aussitôt en
//! fond, et à la fin de la phrase seul le dernier morceau reste à décoder. « Alfred, quelle heure est-il ? » dit
//! d'une traite : le morceau ouvert au réveil continue jusqu'à la fin, un seul décodage.

use crate::asr::Engine;
use crate::audio::RATE;

/// Morceau le plus court qui vaille un décodage à part (en dessous, il attend le suivant).
const MIN_CHUNK: usize = RATE as usize * 4 / 5;
/// Fin trop courte pour un décodage (Parakeet n'en tire rien).
const MIN_TAIL: usize = RATE as usize / 4;

#[derive(Default)]
pub struct Incremental {
    /// Textes des morceaux décodés, dans l'ordre.
    done: Vec<String>,
    /// Échantillons de la phrase déjà décodés ou en cours de décodage.
    committed: usize,
    /// Morceau en cours de décodage (un seul à la fois).
    pending: Option<tokio::task::JoinHandle<String>>,
}

impl Incremental {
    /// Nouvelle phrase (ou début de phrase retiré) : tout repart de zéro, le décodage en cours est abandonné.
    pub fn reset(&mut self) {
        if let Some(t) = self.pending.take() {
            t.abort();
        }
        self.done.clear();
        self.committed = 0;
    }

    /// Échantillons déjà confiés au moteur.
    pub fn committed(&self) -> usize {
        self.committed
    }

    /// Récupère le texte d'un décodage fini, sans attendre.
    fn collect(&mut self) {
        if self.pending.as_ref().is_some_and(|t| t.is_finished())
            && let Some(Ok(text)) = self.pending.take().and_then(futures_util::FutureExt::now_or_never)
        {
            self.done.push(text);
        }
    }

    /// Une pause dans la phrase, après `upto` échantillons : le morceau neuf part en fond s'il est assez long et si
    /// le moteur est libre (sinon il rejoindra le suivant). `true` si un décodage est parti.
    pub fn commit(&mut self, engine: &Engine, phrase: &[f32], upto: usize) -> bool {
        self.collect();
        let upto = upto.min(phrase.len());
        if self.pending.is_some() || upto < self.committed + MIN_CHUNK {
            return false;
        }
        let part = phrase[self.committed..upto].to_vec();
        self.committed = upto;
        self.pending = Some(crate::home::transcribe_part_bg(engine.clone(), part));
        true
    }

    /// Fin de la phrase : attend le morceau en cours, décode le reste, et rend la phrase entière (nettoyée).
    /// Texte de la phrase, nettoyé sans écarter les mots seuls (« merci ») : à l'appelant de le faire si la voix
    /// n'est pas vérifiée ([`crate::stt::noise_word`]).
    pub async fn finish(&mut self, engine: &Engine, phrase: &[f32]) -> String {
        if let Some(t) = self.pending.take() {
            self.done.push(t.await.unwrap_or_default());
        }
        let start = self.committed.min(phrase.len());
        if phrase.len() - start >= MIN_TAIL {
            let tail = phrase[start..].to_vec();
            self.done.push(crate::home::transcribe_part_bg(engine.clone(), tail).await.unwrap_or_default());
        }
        self.committed = phrase.len();
        let joined = self.done.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        self.done.clear();
        self.committed = 0;
        crate::stt::clean_hallucinations_lenient(&joined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Moteur factice : rend la durée de chaque morceau (dixièmes de seconde) et note chaque passage.
    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<usize>>,
    }

    impl crate::asr::StreamingAsrEngine for Fake {
        fn name(&self) -> &'static str {
            "factice"
        }
        fn transcribe(&self, audio: &[f32], _prompt: &str) -> crate::Result<String> {
            self.calls.lock().unwrap().push(audio.len());
            Ok(format!("mot{}", audio.len() * 10 / RATE as usize))
        }
        fn gpu(&self) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn each_sample_is_decoded_once() {
        let fake = Arc::new(Fake::default());
        let engine: Engine = fake.clone();
        let phrase = vec![0.1f32; RATE as usize * 3];
        let mut inc = Incremental::default();
        // pause à 0,5 s : trop court, attend le morceau suivant
        assert!(!inc.commit(&engine, &phrase, RATE as usize / 2));
        // pause à 1,2 s : le premier morceau part
        assert!(inc.commit(&engine, &phrase, RATE as usize * 6 / 5));
        let text = inc.finish(&engine, &phrase).await;
        assert_eq!(text, "mot12 mot18");
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls.iter().sum::<usize>(), phrase.len(), "aucun échantillon décodé deux fois : {calls:?}");
        assert_eq!(inc.committed(), 0, "prêt pour la phrase suivante");
    }

    #[tokio::test]
    async fn a_phrase_said_in_one_go_is_decoded_once() {
        let fake = Arc::new(Fake::default());
        let engine: Engine = fake.clone();
        let phrase = vec![0.1f32; RATE as usize * 2];
        let mut inc = Incremental::default();
        assert_eq!(inc.finish(&engine, &phrase).await, "mot20");
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
        // remise à zéro : le morceau en vol est abandonné, rien n'est mélangé à la phrase suivante
        inc.commit(&engine, &phrase, RATE as usize);
        inc.reset();
        assert_eq!(inc.committed(), 0);
        assert_eq!(inc.finish(&engine, &phrase[..RATE as usize]).await, "mot10");
    }
}
