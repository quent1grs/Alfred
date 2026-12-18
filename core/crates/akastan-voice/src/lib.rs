//! Voix d'Alfred : micro et haut-parleur, détection de voix, mot « Alfred », reconnaissance Whisper locale,
//! voix ElevenLabs, phrase secrète, conversation à la maison.

pub mod audio;
pub mod text;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("audio : {0}")]
    Audio(String),
    #[error("modèle : {0}")]
    Model(String),
    #[error("reconnaissance : {0}")]
    Stt(String),
    #[error("voix : {0}")]
    Tts(String),
}

pub type Result<T> = std::result::Result<T, Error>;
pub mod home;
pub mod models;
pub mod mouth;
pub mod stt;
pub mod asr;
pub mod tse;
pub mod stats;
pub mod echo;
pub mod tts;
pub mod turn;
pub mod kws;
pub mod speaker;
pub mod media;
pub mod scribe;
pub mod sip;
pub mod ptt;
pub mod headset;
pub mod ambient;
pub mod fusion;
pub mod shield;
pub mod transcript;
pub mod wakeclip;
