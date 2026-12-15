//! Alfred à la maison : écoute du mot « Alfred », conversation à la voix, HUD synchronisé.
//!
//! Sobriété (audit P1) : le micro n'alimente en permanence que le détecteur de voix Silero (≈ 1 % de CPU) ;
//! le petit modèle Whisper n'est réveillé que sur une courte prise de parole, et le grand seulement pendant une
//! conversation. Interruption (audit B1) : à la détection de voix pendant qu'Alfred parle, le tampon du
//! haut-parleur est vidé et la réponse en cours annulée.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use akastan_brain::Session;
use akastan_brain::tools::ToolBox;
use akastan_core::hud::{HudCommand, Presence};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::audio::{AudioOut, Mic, RATE, Speaker, level};
use crate::stt::{VAD_FRAME, Vad, Whisper};
use crate::text::{Sentences, wake_request};
use crate::tts::ElevenLabs;
use crate::{Error, Result};

/// Amorce donnée à Whisper : jamais le seul mot « Alfred, » (le modèle l'avalerait).
const WAKE_PROMPT: &str = "Alfred, Akastan, Lyon, météo, rappelez-moi, je confirme";
/// Amorce du grand modèle : une phrase (une liste de mots le pousse à répondre par une liste).
pub const STT_PROMPT: &str = "Monsieur s'adresse à Alfred, son majordome, à Lyon.";
const PRE_ROLL: f32 = 0.35;
const START_PROB: f32 = 0.6;
const STOP_PROB: f32 = 0.35;
const END_SILENCE: Duration = Duration::from_millis(700);
/// Avec Smart Turn : silence à partir duquel on demande au modèle si la phrase est finie.
const SEMANTIC_PAUSE: Duration = Duration::from_millis(400);
/// Avec Smart Turn : certitude exigée que la phrase est finie (en dessous, on attend encore).
const COMPLETE_PROB: f32 = 0.7;
/// Pendant qu'Alfred parle, il faut au moins cela de parole continue pour l'interrompre (un bruit, un reste
/// d'écho ne suffisent pas).
const BARGE_IN_SPEECH: f32 = 0.5;
/// Interruption : la voix doit dépasser le bruit de fond mesuré de 12 dB (proche du micro, pas la télé ni l'écho).
const BARGE_IN_DB: f32 = 12.0;
/// Open space sans casque : parole continue exigée pour couper Alfred (reconnue comme celle de Monsieur), sauf
/// « Alfred » dit par lui (« Alfred, stop »).
pub const STRICT_BARGE_SPEECH: f32 = 1.2;
/// Open space sans casque, pendant qu'Alfred parle : seuil de la voix de Monsieur relevé (cosinus brut).
const STRICT_VOICE_SHIFT: f32 = 0.06;
/// Zones « actives » du détecteur de voix pour l'empreinte du locuteur.
const VOICED_PROB: f32 = 0.6;

/// Garde de l'interruption (phase 6.3) : jamais sur un simple début de parole ; il faut `BARGE_IN_SPEECH` de
/// parole continue (VAD) dont l'essentiel dépasse de 12 dB le bruit de fond mesuré hors parole. L'empreinte de
/// la voix de Monsieur s'ajoutera avec l'enrôlement (phase 6.2).
#[derive(Debug)]
pub struct BargeGate {
    /// Bruit de fond (RMS, moyenne glissante hors parole).
    floor: f32,
    speech: usize,
    loud: usize,
    /// Parole continue exigée (secondes).
    need: f32,
}

impl Default for BargeGate {
    fn default() -> Self {
        Self { floor: 0.0, speech: 0, loud: 0, need: BARGE_IN_SPEECH }
    }
}

impl BargeGate {
    /// Open space sans casque : [`STRICT_BARGE_SPEECH`] de parole continue.
    pub fn strict() -> Self {
        Self { need: STRICT_BARGE_SPEECH, ..Self::default() }
    }

    /// Parole continue exigée : `strict` (open space sans casque) ou habituelle.
    pub fn set_strict(&mut self, strict: bool) {
        self.need = if strict { STRICT_BARGE_SPEECH } else { BARGE_IN_SPEECH };
    }

    /// Un bloc du micro ; `speaking` : une phrase est en cours (VAD). `true` : il faut interrompre.
    pub fn feed(&mut self, block: &[f32], speaking: bool) -> bool {
        let rms = (block.iter().map(|x| x * x).sum::<f32>() / block.len().max(1) as f32).sqrt();
        if !speaking {
            self.floor = if self.floor == 0.0 { rms } else { self.floor * 0.95 + rms * 0.05 };
            self.speech = 0;
            self.loud = 0;
            return false;
        }
        self.speech += block.len();
        if rms >= self.floor.max(1e-4) * 10f32.powf(BARGE_IN_DB / 20.0) {
            self.loud += block.len();
        }
        let need = (self.need * RATE as f32) as usize;
        self.speech >= need && self.loud * 3 >= need * 2
    }

    /// La parole en cours dépasse-t-elle le bruit de fond (au moins 2/3 de ses blocs) ?
    pub fn loud(&self) -> bool {
        self.speech > 0 && self.loud * 3 >= self.speech * 2
    }

    pub fn reset(&mut self) {
        self.speech = 0;
        self.loud = 0;
    }
}

/// Avec Smart Turn, en conversation : attente maximale quand Monsieur hésite (phrase jugée inachevée).
pub const PATIENCE: Duration = Duration::from_millis(1800);
const MAX_SEGMENT: f32 = 15.0;
const MAX_WAKE_SEGMENT: f32 = 4.0;
/// En dessous de ce niveau (≈ -50 dBFS), la pièce est silencieuse.
const SILENCE_RMS: f32 = 0.003;

/// Validation à la voix : `true` = « je confirme », `false` = « annulez ». Renvoie la phrase à dire, ou `None`
/// s'il n'y a rien à valider. Décidé par Akastan sur la transcription de Monsieur, jamais par le modèle.
pub type Decider = Arc<dyn Fn(bool) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

pub type Opener = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = std::result::Result<(Box<dyn Session>, ToolBox), String>> + Send>> + Send + Sync>;

/// Ordres du moteur.
#[derive(Debug, Clone)]
pub enum HomeCommand {
    /// ⌥ Espace : conversation sans mot d'appel.
    Summon,
    /// Effacer le HUD et faire taire Alfred.
    Hush,
    /// Annonce d'un compte rendu (veille, débrief) ; la conversation reste ouverte pour la suite.
    Announce { text: String, context: String },
    /// Alerte du Vigile (URGENT à la maison) : `summary`, la demi-phrase concrète à dire. Son contenu complet est dans
    /// le tampon des alertes récentes, rappelé à la conversation.
    Alert { urgent: bool, summary: String },
    /// Consigne du moteur traitée comme un tour (briefing, rappel) : Alfred répond à voix haute.
    Ask(String),
    /// Comme [`HomeCommand::Ask`], mais en silence (Monsieur devant le Mac, ou open space) : la réponse d'Alfred
    /// devient une carte du HUD intitulée `title`, sans un mot à voix haute.
    AskQuiet { prompt: String, title: String },
    /// Phrase de Monsieur, transcrite sur son appareil ; `wake` : elle commençait par « Alfred ».
    Heard { text: String, wake: bool },
    /// Une alarme sonne : carillon, puis `text` dit à voix haute ; `context` (s'il y en a) est noté pour Alfred.
    Ring { text: String, context: String },
    /// Geste de Monsieur sur le HUD (clic sur un bouton d'Alfred) ; `speak` : Alfred y répond à voix haute,
    /// sinon il en est seulement informé (case cochée).
    Act { text: String, speak: bool },
    /// Monsieur coupe la parole à Alfred (son appareil a déjà vidé le haut-parleur).
    Interrupt,
    /// Phrase fixe dite telle quelle, sans passer par le cerveau (« Débrief annulé. ») ; `note` est notée pour Alfred.
    Say { text: String, note: String },
    Stop,
}

pub struct Models {
    pub vad: std::path::PathBuf,
    pub wake: Arc<Whisper>,
    pub stt: Arc<Whisper>,
}

/// Découpe le flux du micro en prises de parole.
fn samples(d: Duration) -> usize {
    (d.as_secs_f32() * RATE as f32) as usize
}

pub struct Segmenter {
    vad: Vad,
    ring: Vec<f32>,
    current: Option<Vec<f32>>,
    /// Échantillons de silence depuis la dernière voix (temps audio, pas l'horloge : insensible aux retards de calcul).
    silent: usize,
    since_check: usize,
    /// Fin de parole sémantique (facultative).
    pub turn: Option<Arc<crate::turn::SmartTurn>>,
    /// Silence maximal (échantillons) avant de clore une phrase jugée inachevée.
    patience: usize,
    /// Signaler le début de chaque pause ([`Seg::Pause`]) : transcription anticipée.
    pub pauses: bool,
    /// Longueur de la phrase en cours à la dernière trame de voix.
    voice_len: usize,
    paused: bool,
    /// Analyses du détecteur de voix sur la phrase en cours (ou tout juste close) : zone et probabilité.
    steps: Vec<(std::ops::Range<usize>, f32)>,
    /// Son brut (avant extraction de la voix) : derniers instants, et phrase en cours ou tout juste close. Sert à
    /// l'empreinte du locuteur, qui compare les traits de la voix sans lissage.
    raw_ring: Vec<f32>,
    raw: Vec<f32>,
    raw_pushed: bool,
}

pub enum Seg {
    None,
    /// Début de parole (pour l'interruption).
    Started,
    /// Début d'une pause dans la phrase (si [`Segmenter::pauses`]) : tout ce qui a été dit jusque-là.
    Pause(Vec<f32>),
    Done(Vec<f32>),
}

impl Segmenter {
    pub fn new(vad: Vad) -> Self {
        Self { vad, ring: Vec::new(), current: None, silent: 0, since_check: 0, turn: None, patience: samples(END_SILENCE), pauses: false, voice_len: 0, paused: false, steps: Vec::new(), raw_ring: Vec::new(), raw: Vec::new(), raw_pushed: false }
    }

    /// Active Smart Turn : une phrase finie est close dès ~250 ms de silence, une hésitation attend `patience`.
    pub fn with_turn(mut self, turn: Option<Arc<crate::turn::SmartTurn>>) -> Self {
        self.turn = turn;
        self
    }

    /// Attente maximale quand la phrase semble inachevée. Jamais moins que le silence classique : avec
    /// `END_SILENCE` (mot d'appel, phrase secrète), Smart Turn ne peut qu'accélérer.
    pub fn set_patience(&mut self, d: Duration) {
        self.patience = samples(d).max(samples(END_SILENCE));
    }

    /// Le son brut correspondant au prochain bloc de [`Segmenter::push`] (à appeler juste avant). Sans appel, le
    /// son brut est celui qui est poussé.
    pub fn push_raw(&mut self, raw: &[f32]) {
        self.raw_ring.extend_from_slice(raw);
        let keep = (RATE as f32 * 0.6) as usize;
        if self.raw_ring.len() > keep {
            self.raw_ring.drain(..self.raw_ring.len() - keep);
        }
        if self.current.is_some() {
            self.raw.extend_from_slice(raw);
        }
        self.raw_pushed = true;
    }

    pub fn push(&mut self, block: &[f32]) -> Seg {
        if !std::mem::take(&mut self.raw_pushed) {
            let b = block.to_vec();
            self.push_raw(&b);
            self.raw_pushed = false;
        }
        self.ring.extend_from_slice(block);
        let keep = (RATE as f32 * 0.6) as usize;
        if self.ring.len() > keep {
            self.ring.drain(..self.ring.len() - keep);
        }
        if let Some(c) = self.current.as_mut() {
            c.extend_from_slice(block);
        }
        self.since_check += block.len();
        if self.since_check < VAD_FRAME * 8 {
            return Seg::None; // une analyse toutes les ~256 ms
        }
        let step = self.since_check;
        self.since_check = 0;
        // pièce silencieuse : pas d'analyse du tout (Silero ne tourne que s'il y a du son)
        let recent = &self.ring[self.ring.len().saturating_sub(VAD_FRAME * 8)..];
        let rms = (recent.iter().map(|x| x * x).sum::<f32>() / recent.len().max(1) as f32).sqrt();
        if self.current.is_none() && rms < SILENCE_RMS {
            return Seg::None;
        }
        let p = self.vad.speech_prob(&self.ring, 8); // Silero a besoin d'environ 0,6 s de contexte
        if let Some(c) = self.current.as_ref() {
            self.steps.push((c.len().saturating_sub(step)..c.len(), p));
        }
        match self.current.as_ref() {
            None if p >= START_PROB => {
                let pre = (RATE as f32 * PRE_ROLL) as usize;
                self.current = Some(self.ring[self.ring.len().saturating_sub(pre)..].to_vec());
                let len = self.current.as_ref().map_or(0, Vec::len);
                self.raw = self.raw_ring[self.raw_ring.len().saturating_sub(pre)..].to_vec();
                self.steps.clear();
                self.steps.push((len.saturating_sub(step)..len, p));
                self.silent = 0;
                self.voice_len = self.current.as_ref().map_or(0, Vec::len);
                self.paused = false;
                Seg::Started
            }
            None => Seg::None,
            Some(c) => {
                let mut pause = false;
                if p >= STOP_PROB {
                    self.silent = 0;
                    self.voice_len = c.len();
                    self.paused = false;
                } else {
                    self.silent += step;
                    pause = !self.paused;
                    self.paused = true;
                }
                let too_long = c.len() as f32 / RATE as f32 > MAX_SEGMENT;
                let done = too_long
                    || match &self.turn {
                        None => self.silent >= samples(END_SILENCE),
                        Some(t) => {
                            self.silent >= self.patience
                                || (self.silent >= samples(SEMANTIC_PAUSE) && t.complete(c).map(|p| p >= COMPLETE_PROB).unwrap_or(self.silent >= samples(END_SILENCE)))
                        }
                    };
                if done {
                    Seg::Done(self.current.take().unwrap_or_default())
                } else if pause && self.pauses {
                    Seg::Pause(c.clone())
                } else {
                    Seg::None
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.current = None;
        self.steps.clear();
        self.raw.clear();
    }

    /// Son brut de la phrase en cours ou tout juste close.
    pub fn raw(&self) -> &[f32] {
        &self.raw
    }

    /// Oublie le début de la phrase en cours (`n` échantillons) : elle commence alors au mot « Alfred » entendu en
    /// flux, même si un son continu (vidéo mal annulée) la tenait ouverte depuis longtemps.
    pub fn trim_front(&mut self, n: usize) {
        let Some(c) = self.current.as_mut() else { return };
        trim_phrase(c, &mut self.raw, &mut self.steps, &mut self.voice_len, n);
    }

    /// Analyses du détecteur de voix sur la phrase en cours ou tout juste close (zone, probabilité).
    pub fn steps(&self) -> &[(std::ops::Range<usize>, f32)] {
        &self.steps
    }

    /// Longueur (échantillons) de la phrase en cours ou tout juste close à sa dernière trame de voix.
    pub fn voice_len(&self) -> usize {
        self.voice_len
    }

    /// Phrase en cours (pré-enregistrement compris), vide hors parole.
    pub fn current(&self) -> &[f32] {
        self.current.as_deref().unwrap_or_default()
    }
}

/// Un tour de conversation : réflexion, réponse dite phrase par phrase, interruption possible.
/// Commun au Mac et au téléphone (`out`), avec ou sans HUD.
#[allow(clippy::too_many_arguments)]
pub async fn turn(tts: &ElevenLabs, speaker: &dyn AudioOut, hud: Option<&mpsc::UnboundedSender<HudCommand>>, barge_in: bool, session: &mut dyn Session, said: &str, seg: &mut Segmenter, audio: &mut mpsc::UnboundedReceiver<Vec<f32>>) {
    let send = |c: HudCommand| {
        if let Some(h) = hud {
            let _ = h.send(c);
        }
    };
    send(HudCommand::Presence(Presence::Thinking));
    let cancel = CancellationToken::new();
    let (text_tx, mut text_rx) = mpsc::unbounded_channel::<String>();
    let (sent_tx, mut sent_rx) = mpsc::unbounded_channel::<String>();
    // phrases complètes → voix, dans l'ordre
    let splitter = async move {
        let mut s = Sentences::default();
        while let Some(chunk) = text_rx.recv().await {
            for p in s.push(&chunk) {
                let _ = sent_tx.send(p);
            }
        }
        if let Some(p) = s.finish() {
            let _ = sent_tx.send(p);
        }
    };
    let tts = tts.clone();
    let cancel_v = cancel.clone();
    let voice = async {
        let mut spoke = false;
        while let Some(p) = sent_rx.recv().await {
            if cancel_v.is_cancelled() {
                break;
            }
            if !spoke {
                send(HudCommand::Presence(Presence::Speaking));
                spoke = true;
            }
            if let Err(e) = tts.speak(&p, speaker, &cancel_v).await {
                tracing::warn!(erreur = %e, "voix");
            }
        }
    };
    let think = async {
        if let Err(e) = session.say(said, text_tx, cancel.clone()).await {
            tracing::warn!(erreur = %e, "cerveau");
        }
    };
    // pendant la réponse : niveau de l'onde, et interruption si Monsieur reprend la parole
    let watch = async {
        let mut gate = BargeGate::default();
        loop {
            tokio::select! {
                Some(block) = audio.recv() => {
                    // jamais sur un simple début de parole : parole continue, au-dessus du bruit de fond
                    if barge_in {
                        let _ = seg.push(&block);
                        if gate.feed(&block, !seg.current().is_empty()) && speaker.pending_secs() > 0.0 {
                            speaker.flush();
                            cancel.cancel();
                            seg.reset();
                            return;
                        }
                    }
                    let _ = level(&block);
                }
                _ = tokio::time::sleep(Duration::from_millis(80)) => {
                    send(HudCommand::Level(speaker.level()));
                }
            }
        }
    };
    let work = async {
        tokio::join!(think, splitter, voice);
        while speaker.pending_secs() > 0.05 && !cancel.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        _ = work => {}
        _ = watch => {}
    }
    if !barge_in {
        seg.reset(); // Alfred s'est peut-être entendu : on repart d'une écoute propre
        while audio.try_recv().is_ok() {}
    }
}

/// Un seul passage Whisper à la fois sur la carte graphique : une transcription abandonnée (anticipée puis
/// rendue inutile) va quand même au bout de son `spawn_blocking`, la suivante attend qu'elle ait fini.
static GPU: std::sync::LazyLock<Arc<tokio::sync::Mutex<()>>> = std::sync::LazyLock::new(Default::default);

/// Transcription Whisper en fond, sérialisée derrière [`GPU`].
pub fn whisper(w: Arc<Whisper>, audio: Vec<f32>, prompt: &'static str) -> tokio::task::JoinHandle<String> {
    transcribe_bg(w, audio, prompt)
}

/// Transcription en fond par un moteur local ; sérialisée derrière [`GPU`] s'il tourne sur la carte graphique.
pub fn transcribe_bg(engine: crate::asr::Engine, audio: Vec<f32>, prompt: &'static str) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let guard = if engine.gpu() { Some(GPU.clone().lock_owned().await) } else { None };
        tokio::task::spawn_blocking(move || {
            let _gpu = guard; // tenu jusqu'à la fin de l'inférence, même si plus personne n'attend le texte
            engine.transcribe(&audio, prompt).unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    })
}

/// Charge le moteur de transcription (appel bloquant) : au démarrage, et après une libération au repos.
/// Retire les `n` premiers échantillons d'une phrase, de son brut, de ses analyses de voix et de sa longueur parlée.
fn trim_phrase(current: &mut Vec<f32>, raw: &mut Vec<f32>, steps: &mut Vec<(std::ops::Range<usize>, f32)>, voice_len: &mut usize, n: usize) {
    let n = n.min(current.len());
    current.drain(..n);
    raw.drain(..n.min(raw.len()));
    *voice_len = voice_len.saturating_sub(n);
    steps.retain(|(r, _)| r.start >= n);
    steps.iter_mut().for_each(|(r, _)| *r = r.start - n..r.end - n);
}

/// Son pour l'empreinte du locuteur : le son brut de la phrase s'il correspond (extraction de voix active), sinon
/// la phrase telle quelle.
fn voice_of<'a>(seg: &'a Segmenter, rec: &'a [f32]) -> &'a [f32] {
    let raw = seg.raw();
    if !raw.is_empty() && raw.len().abs_diff(rec.len()) <= RATE as usize / 2 { raw } else { rec }
}

pub type EngineLoader = Arc<dyn Fn() -> Result<crate::asr::Engine> + Send + Sync>;

/// Transcription lancée au début d'une pause : `len` échantillons de la phrase.
struct Early {
    len: usize,
    task: tokio::task::JoinHandle<String>,
}

/// Ce que l'écoute de l'appareil transmet au noyau.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// Phrase transcrite sur l'appareil ; `wake` : elle commençait par « Alfred ».
    Utterance { text: String, wake: bool },
    /// Option Scribe : la phrase elle-même, à transcrire par le noyau.
    Audio { pcm: Vec<f32>, wake: bool },
    /// Monsieur reprend la parole pendant qu'Alfred parle (le haut-parleur est déjà vidé).
    Interrupt,
    /// Bruit ambiant continu depuis 5 minutes (dB(A) estimés) : le noyau peut proposer le mode open space.
    Noisy { dba: f32 },
}

/// Écoute de l'appareil : micro → détection de voix → fin de parole (Smart Turn) → « Alfred » (petit modèle)
/// → transcription (grand modèle). Seul le **texte** sort d'ici ; la voix de Monsieur reste sur l'appareil.
pub struct Ears {
    pub vad: std::path::PathBuf,
    pub wake: Arc<Whisper>,
    /// Détecteur dédié du mot « Alfred », appris sur la voix de Monsieur (voir [`crate::kws`]). Sans lui, le mot
    /// est cherché par le petit modèle Whisper.
    pub kws: Option<Arc<crate::kws::Detector>>,
    /// Modèle de transcription (chargé à la demande s'il a été libéré au repos).
    pub stt_load: EngineLoader,
    pub stt: std::sync::Mutex<Option<crate::asr::Engine>>,
    /// Libérer le modèle de transcription après 10 min sans conversation.
    pub unload_idle: Arc<std::sync::atomic::AtomicBool>,
    /// Fin de parole sémantique (Smart Turn) ; sinon au silence.
    pub smart_turn: Arc<std::sync::atomic::AtomicBool>,
    /// Transcription confiée au noyau (ElevenLabs Scribe) au lieu du grand modèle local.
    pub scribe: Arc<std::sync::atomic::AtomicBool>,
    pub speaker: Arc<Speaker>,
    /// Monsieur peut couper Alfred (avec un casque) ; sinon l'écoute se tait pendant qu'Alfred parle.
    pub barge_in: Arc<std::sync::atomic::AtomicBool>,
    /// Le mot « Alfred » est exigé hors conversation.
    pub wake_word: Arc<std::sync::atomic::AtomicBool>,
    /// Empreinte de la voix de Monsieur (Réglages → Voix) : avec elle, « Alfred » dit par une autre voix est ignoré.
    pub voice_id: Arc<std::sync::RwLock<Option<crate::speaker::VoiceId>>>,
    /// Mode open space : sans empreinte, l'interruption n'est permise qu'au casque ; pas de proposition au bruit.
    /// Avec lui, la voix de Monsieur est extraite avant la détection de voix (voir [`crate::tse`]).
    pub open_space: Arc<std::sync::atomic::AtomicBool>,
    /// Mesures pour Alfred Medic.
    pub stats: Arc<crate::stats::VoiceStats>,
}

/// Son passé à l'extracteur de voix à la fois (160 ms : ≈ 60 % d'un cœur, contre 72 % à 80 ms).
const ISO_BLOCK: usize = 2_560;

/// Capture du son du système (référence de l'annulation d'écho) : lancée en fond hors casque, arrêtée au casque ;
/// sans autorisation, nouvel essai toutes les minutes.
#[derive(Default)]
struct SystemCapture {
    reference: crate::echo::Reference,
    #[cfg(target_os = "macos")]
    live: Option<crate::echo::SystemAudio>,
    #[cfg(target_os = "macos")]
    starting: Option<tokio::task::JoinHandle<Result<crate::echo::SystemAudio>>>,
    next_try: Option<std::time::Instant>,
}

impl SystemCapture {
    /// La capture voulue (`want`) : lancée ou arrêtée.
    fn update(&mut self, want: bool) {
        #[cfg(target_os = "macos")]
        {
            if !want {
                if self.live.take().is_some() {
                    tracing::info!("son du système : capture arrêtée (casque)");
                }
                return;
            }
            if self.live.is_some() {
                return;
            }
            if let Some(h) = self.starting.take_if(|h| h.is_finished()) {
                match futures_util::FutureExt::now_or_never(h) {
                    Some(Ok(Ok(a))) => {
                        tracing::info!("son du système : annulation d'écho du Mac au repos");
                        self.live = Some(a);
                    }
                    Some(Ok(Err(e))) => {
                        tracing::warn!(erreur = %e, "son du système indisponible : pas d'annulation d'écho au repos");
                        self.next_try = Some(std::time::Instant::now() + Duration::from_secs(60));
                    }
                    _ => {}
                }
                return;
            }
            if self.starting.is_none() && self.next_try.is_none_or(|t| std::time::Instant::now() >= t) {
                let reference = self.reference.clone();
                reference.lock().unwrap().clear();
                self.starting = Some(tokio::task::spawn_blocking(move || crate::echo::SystemAudio::start(reference)));
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (want, self.next_try);
    }

    fn live(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.live.is_some();
        #[cfg(not(target_os = "macos"))]
        false
    }
}

/// Extracteur de voix de l'écoute : créé quand l'open space s'allume (VoxLock avec l'échantillon de Monsieur,
/// sinon GTCRN), libéré quand il s'éteint.
#[derive(Default)]
struct Isolation {
    iso: Option<crate::tse::Isolator>,
    /// Ce que l'extracteur actuel (ou en préparation) sert : 0 pour GTCRN, sinon la taille de l'échantillon.
    key: Option<usize>,
    loading: Option<tokio::task::JoinHandle<Result<crate::tse::Isolator>>>,
    pending: Vec<f32>,
}

impl Isolation {
    /// L'extracteur voulu maintenant, préparé en fond s'il manque (téléchargement compris).
    fn update(&mut self, open_space: bool, sample: Option<Vec<f32>>, stats: &crate::stats::VoiceStats) {
        let want = open_space.then(|| sample.as_ref().map_or(0, Vec::len));
        if want != self.key {
            self.key = want;
            self.iso = None;
            self.pending.clear();
            *stats.tse.lock().unwrap() = "";
            if let Some(h) = self.loading.take() {
                h.abort();
            }
            if want.is_some() {
                self.loading = Some(tokio::spawn(async move {
                    match sample {
                        Some(pcm) => {
                            let dir = crate::models::ensure_voxlock().await?;
                            tokio::task::spawn_blocking(move || crate::tse::Isolator::voxlock(&dir, &pcm)).await.map_err(|e| Error::Model(e.to_string()))?
                        }
                        None => {
                            let path = crate::models::ensure(crate::models::GTCRN).await?;
                            tokio::task::spawn_blocking(move || crate::tse::Isolator::gtcrn(&path)).await.map_err(|e| Error::Model(e.to_string()))?
                        }
                    }
                }));
            }
        }
        if self.loading.as_ref().is_some_and(|h| h.is_finished()) {
            let h = self.loading.take().unwrap();
            match futures_util::FutureExt::now_or_never(h) {
                Some(Ok(Ok(iso))) => {
                    tracing::info!(extracteur = iso.kind, "extraction de la voix active (open space)");
                    *stats.tse.lock().unwrap() = iso.kind;
                    self.iso = Some(iso);
                }
                Some(Ok(Err(e))) => tracing::warn!(erreur = %e, "extraction de la voix indisponible"),
                _ => {}
            }
        }
    }

    /// Un bloc du micro : `None` tant que le bloc de l'extracteur n'est pas plein ; sinon (son nettoyé, son brut).
    /// Sans extracteur : le bloc tel quel, deux fois.
    fn feed(&mut self, block: Vec<f32>, stats: &crate::stats::VoiceStats) -> Option<(Vec<f32>, Vec<f32>)> {
        let Some(iso) = self.iso.as_ref() else { return Some((block.clone(), block)) };
        self.pending.extend_from_slice(&block);
        if self.pending.len() < ISO_BLOCK {
            return None;
        }
        let raw = std::mem::take(&mut self.pending);
        let t = std::time::Instant::now();
        let clean = iso.process(&raw);
        stats.tse(t.elapsed(), Duration::from_secs_f32(raw.len() as f32 / RATE as f32));
        Some((clean, raw))
    }
}

impl Ears {
    /// Ce son vient-il de Monsieur ? Toujours oui sans empreinte enregistrée (ou modèle indisponible).
    /// Empreintes sur des fenêtres de 1,5 s (pas de 0,5 s) prises dans les zones où le détecteur de voix est sûr
    /// (`steps`, voir [`Segmenter::steps`]) ; la meilleure compte, et le calcul s'arrête à la première qui passe.
    /// `strict` : open space sans casque, pendant qu'Alfred parle (seuil relevé). ≈ 30 ms par fenêtre.
    async fn is_monsieur(&self, rec: &[f32], steps: &[(std::ops::Range<usize>, f32)], why: &'static str, strict: bool) -> bool {
        let Some(id) = self.voice_id.read().unwrap().clone() else { return true };
        let model = match crate::models::speaker().await {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(erreur = %e, "empreinte vocale indisponible : toute voix acceptée");
                return true;
            }
        };
        let windows = crate::speaker::voiced_windows(rec.len(), steps, VOICED_PROB);
        let n = windows.len();
        // au casque, la voix arrive plus nette mais plus basse : seuil abaissé de 0,05
        let shift = if strict { STRICT_VOICE_SHIFT } else { 0.0 } - if crate::headset::on() { 0.05 } else { 0.0 };
        let threshold = id.threshold_with(shift);
        let pcm: Vec<Vec<f32>> = windows.into_iter().map(|r| rec[r].to_vec()).collect();
        let verdict = tokio::task::spawn_blocking(move || id.verify(pcm.iter().filter_map(|w| model.embed(w).ok()), shift)).await;
        let Ok((ok, best)) = verdict else { return true };
        self.stats.verdict(ok, best);
        // les chiffres seuls, pour régler le seuil (jamais ce qui a été dit)
        tracing::info!(score = format!("{best:.2}"), seuil = format!("{threshold:.2}"), fenetres = n, moment = why, "voix de Monsieur ?");
        ok
    }

    /// Le détecteur dédié entend-il « Alfred » au début de `pcm` ? Faux sans détecteur enregistré.
    async fn kws_hit(&self, pcm: &[f32]) -> bool {
        let Some(det) = self.kws.clone() else { return false };
        if pcm.len() as f32 / RATE as f32 > MAX_SEGMENT {
            return false;
        }
        let (pcm, threshold) = (pcm.to_vec(), det.voice.threshold);
        tokio::task::spawn_blocking(move || det.score(&pcm)).await.unwrap_or(f32::INFINITY) <= threshold
    }

    async fn transcribe(w: &Arc<Whisper>, audio: Vec<f32>, prompt: &'static str) -> String {
        let w = w.clone();
        whisper(w, audio, prompt).await.unwrap_or_default()
    }

    /// Le moteur de transcription, rechargé s'il avait été libéré.
    async fn stt(&self) -> Option<crate::asr::Engine> {
        if let Some(w) = self.stt.lock().unwrap().clone() {
            return Some(w);
        }
        let load = self.stt_load.clone();
        let w = tokio::task::spawn_blocking(move || load()).await.ok()?.ok()?;
        *self.stt.lock().unwrap() = Some(w.clone());
        Some(w)
    }

    /// Transcription anticipée : lancée en fond au début d'une pause, sur tout ce qui a été dit jusque-là.
    async fn start_early(&self, audio: Vec<f32>) -> Option<Early> {
        let w = self.stt().await?;
        let len = audio.len();
        let task = transcribe_bg(w, audio, STT_PROMPT);
        Some(Early { len, task })
    }

    /// Texte anticipé s'il couvre toute la phrase (aucune voix après la pause). Attend toujours la tâche : deux
    /// modèles en même temps sur la carte graphique se gênent.
    async fn take_early(early: Option<Early>, voice_len: usize, secs: f32) -> Option<String> {
        let e = early?;
        let t0 = std::time::Instant::now();
        let text = e.task.await.unwrap_or_default();
        if e.len < voice_len {
            return None;
        }
        tracing::info!(parole_s = format!("{secs:.1}"), attente_ms = t0.elapsed().as_millis() as u64, "minutage : transcription anticipée");
        Some(text)
    }

    /// Texte de la phrase close : la transcription anticipée si aucune voix n'a suivi la pause, sinon la complète.
    async fn finish(&self, rec: Vec<f32>, voice_len: usize, early: Option<Early>) -> String {
        match Self::take_early(early, voice_len, rec.len() as f32 / RATE as f32).await {
            Some(t) => t,
            None => self.full(rec).await,
        }
    }

    async fn full(&self, audio: Vec<f32>) -> String {
        let (t0, secs) = (std::time::Instant::now(), audio.len() as f32 / RATE as f32);
        let out = match self.stt().await {
            Some(w) => transcribe_bg(w, audio, STT_PROMPT).await.unwrap_or_default(),
            None => String::new(),
        };
        // durées seulement, jamais ce qui a été dit
        tracing::info!(parole_s = format!("{secs:.1}"), ms = t0.elapsed().as_millis() as u64, "minutage : transcription");
        out
    }

    /// Boucle d'écoute. `conversation` : vrai quand le noyau a une conversation ouverte avec cet appareil.
    pub async fn run(self, out: mpsc::UnboundedSender<Heard>, conversation: tokio::sync::watch::Receiver<bool>) -> Result<()> {
        let (_mic, mut audio) = Mic::open()?;
        let turn = crate::models::turn().await;
        let mut smart = self.smart_turn.load(std::sync::atomic::Ordering::Relaxed);
        let mut seg = Segmenter::new(Vad::load(&self.vad)?).with_turn(if smart { turn.clone() } else { None });
        seg.pauses = true;
        // transcription anticipée de la phrase en cours (conversation ouverte ou écoute sans mot d'appel)
        let mut early: Option<Early> = None;
        let mut last_use = std::time::Instant::now();
        // parole commencée pendant qu'Alfred parlait : elle ne l'interrompt qu'une fois confirmée
        let mut barging = false;
        let mut gate = BargeGate::default();
        // interruption refusée (autre voix que celle de Monsieur) : la phrase en cours est ignorée
        let mut stranger = false;
        // parole exigée pour couper Alfred, pré-enregistrement compris
        let confirm_of = |strict: bool| ((PRE_ROLL + if strict { STRICT_BARGE_SPEECH } else { BARGE_IN_SPEECH }) * RATE as f32) as usize;
        // ⌥ Espace maintenu, et bruit ambiant continu
        let mut hold = crate::ptt::Hold::default();
        let mut ambient = crate::ambient::Ambient::default();
        let mut isolation = Isolation::default();
        // son du Mac retiré du micro au repos (référence : son du système), puis « Alfred » cherché en continu
        let mut system = SystemCapture::default();
        let mut echo = crate::echo::SystemEcho::new(system.reference.clone());
        let mut spotter = self.kws.clone().map(crate::kws::Spotter::new);
        // dernier « Alfred » entendu en flux : instant et distance
        let mut alfred: Option<(std::time::Instant, f32)> = None;
        crate::headset::start();
        tracing::info!("écoute");
        while let Some(block) = audio.recv().await {
            let want = self.smart_turn.load(std::sync::atomic::Ordering::Relaxed);
            if want != smart {
                smart = want;
                seg.turn = if smart { turn.clone() } else { None };
            }
            if self.unload_idle.load(std::sync::atomic::Ordering::Relaxed) && last_use.elapsed() > Duration::from_secs(600) && self.stt.lock().unwrap().take().is_some() {
                tracing::info!("transcription libérée (repos)");
            }
            let _ = level(&block);
            // parler en appuyant : prioritaire sur l'écoute habituelle (ni mot « Alfred », ni détection de voix)
            match hold.feed(&block, crate::ptt::held(), RATE) {
                crate::ptt::Step::Idle => {}
                crate::ptt::Step::Began => {
                    seg.reset();
                    early = None;
                    barging = false;
                    stranger = false;
                    ambient.pause();
                    // geste explicite de Monsieur : Alfred se tait
                    if self.speaker.pending_secs() > 0.05 {
                        self.speaker.flush();
                        let _ = out.send(Heard::Interrupt);
                    }
                    crate::audio::echo_processing(true);
                    continue;
                }
                crate::ptt::Step::Holding | crate::ptt::Step::Tap => continue,
                crate::ptt::Step::Done(rec) => {
                    seg.reset();
                    last_use = std::time::Instant::now();
                    tracing::info!(parole_s = format!("{:.1}", rec.len() as f32 / RATE as f32), "parler en appuyant");
                    // la conversation est déjà ouverte par l'appui ; « Alfred » en tête au cas où elle ne le serait plus
                    if self.scribe.load(std::sync::atomic::Ordering::Relaxed) {
                        let _ = out.send(Heard::Audio { pcm: rec, wake: true });
                    } else {
                        let said = self.full(rec).await;
                        if !said.trim().is_empty() {
                            let text = if wake_request(&said).is_some() { said } else { format!("Alfred, {}", said.trim()) };
                            let _ = out.send(Heard::Utterance { text, wake: true });
                        }
                    }
                    continue;
                }
            }
            let talking = self.speaker.pending_secs() > 0.05;
            let active = *conversation.borrow();
            crate::audio::echo_processing(talking || active);
            let headset = crate::headset::on();
            // avant tout le reste : le son du Mac (vidéo, musique) retiré du micro, sauf au casque ou quand macOS
            // traite déjà la voix (conversation, Alfred qui parle)
            system.update(!headset);
            let bypass = if headset {
                Some(crate::echo::State::Headset)
            } else if talking || active {
                Some(crate::echo::State::Voice)
            } else if !system.live() {
                Some(crate::echo::State::Unavailable)
            } else {
                None
            };
            let block = echo.process(block, bypass);
            self.stats.echo(echo.state, echo.erle());
            if block.is_empty() {
                continue;
            }
            // bruit ambiant : seulement au repos (traitement de la voix coupé, Alfred muet)
            if talking || active {
                ambient.pause();
            } else if ambient.feed(&block, RATE) && !self.open_space.load(std::sync::atomic::Ordering::Relaxed) {
                let dba = ambient.last_dba.unwrap_or_default();
                tracing::info!(dba = format!("{dba:.0}"), "bruit ambiant continu depuis 5 min");
                let _ = out.send(Heard::Noisy { dba });
            }
            // open space sans empreinte : un collègue pourrait couper Alfred ; interruption au casque seulement
            let locked = self.open_space.load(std::sync::atomic::Ordering::Relaxed) && self.voice_id.read().unwrap().is_none() && !headset;
            let barge_in = !locked && (self.barge_in.load(std::sync::atomic::Ordering::Relaxed) || crate::audio::echo_cancelled() || headset);
            // open space sans casque : 1,2 s de voix de Monsieur (seuil relevé), ou « Alfred » dit par lui
            let strict = self.open_space.load(std::sync::atomic::Ordering::Relaxed) && !headset;
            let confirm = confirm_of(strict);
            gate.set_strict(strict);
            if talking && !barge_in {
                seg.reset(); // sans annulation d'écho ni casque, Alfred s'entendrait lui-même
                continue;
            }
            // open space : seule la voix de Monsieur va vers la détection de voix, « Alfred » et la transcription ;
            // le son brut reste pour l'empreinte du locuteur
            let sample = self.voice_id.read().unwrap().as_ref().map(|v| v.sample_pcm()).filter(|p| p.len() >= 3 * RATE as usize);
            isolation.update(self.open_space.load(std::sync::atomic::Ordering::Relaxed), sample, &self.stats);
            let Some((block, raw)) = isolation.feed(block, &self.stats) else { continue };
            if block.is_empty() {
                continue;
            }
            seg.push_raw(&raw);
            seg.set_patience(if active { PATIENCE } else { END_SILENCE });
            // « Alfred » cherché en continu (toutes les 80 ms), sans attendre que la détection de voix close la phrase
            match spotter.as_mut() {
                Some(sp) if !active && !talking && self.wake_word.load(std::sync::atomic::Ordering::Relaxed) => {
                    if let Some(score) = sp.feed(&block, echo.playing()) {
                        tracing::info!(score = format!("{score:.3}"), "mot « Alfred » entendu en flux");
                        alfred = Some((std::time::Instant::now(), score));
                        // phrase tenue ouverte par un son continu : elle repart juste avant le mot
                        let keep = (crate::kws::SPOT_SECONDS + PRE_ROLL) * RATE as f32;
                        let len = seg.current().len() + block.len();
                        if len as f32 > keep + RATE as f32 * 2.0 {
                            seg.trim_front(len - keep as usize);
                        }
                    }
                }
                Some(sp) => sp.reset(),
                None => {}
            }
            let pushed = seg.push(&block);
            gate.feed(&block, !seg.current().is_empty());
            match pushed {
                Seg::Started => {
                    early = None;
                    barging = talking;
                    stranger = false;
                }
                Seg::Pause(so_far) => {
                    let free = !self.scribe.load(std::sync::atomic::Ordering::Relaxed) && !barging && early.as_ref().is_none_or(|e| e.task.is_finished());
                    let open = active || !self.wake_word.load(std::sync::atomic::Ordering::Relaxed);
                    // une seule à la fois ; hors conversation, seulement si le détecteur dédié entend « Alfred »
                    // (quelques ms) : la télé ne réveille pas le grand modèle
                    let heard = alfred.is_some_and(|(t, _)| t.elapsed().as_secs_f32() < so_far.len() as f32 / RATE as f32 + 0.5);
                    let wanted = free
                        && (open || heard || match self.kws.clone() {
                            Some(det) if so_far.len() as f32 / RATE as f32 <= MAX_SEGMENT => {
                                let (pcm, threshold) = (so_far.clone(), det.threshold(echo.playing()));
                                tokio::task::spawn_blocking(move || det.score(&pcm)).await.unwrap_or(f32::INFINITY) <= threshold
                            }
                            _ => false,
                        });
                    if wanted {
                        early = self.start_early(so_far).await;
                    }
                }
                Seg::Done(rec) if barging && rec.len() < confirm => {
                    // parole brève pendant qu'Alfred parlait : un « stop », « chut », « arrête » le fait taire, dit par
                    // Monsieur (empreinte) ; en open space sans casque, seul « Alfred » dit par lui (« Alfred, stop »).
                    // Sinon c'est un bruit, un reste d'écho ou un collègue (ni interruption, ni phrase).
                    barging = false;
                    if self.speaker.pending_secs() > 0.05 {
                        let stop = if strict { self.kws_hit(&rec).await } else { crate::text::is_stop(&self.full(rec.clone()).await) };
                        if stop && self.is_monsieur(voice_of(&seg, &rec), seg.steps(), "arrêt", strict).await {
                            self.speaker.flush();
                            let _ = out.send(Heard::Interrupt);
                        }
                    }
                }
                Seg::Done(_) if stranger => {
                    stranger = false;
                    tracing::info!("phrase d'une autre voix pendant qu'Alfred parlait : ignorée");
                }
                Seg::Done(rec) => {
                    barging = false;
                    last_use = std::time::Instant::now();
                    tracing::info!(parole_s = format!("{:.1}", rec.len() as f32 / RATE as f32), conversation = active, "minutage : fin de parole");
                    if active || !self.wake_word.load(std::sync::atomic::Ordering::Relaxed) {
                        // chaque phrase, pas seulement le mot « Alfred » : la voix d'un collègue est ignorée en silence
                        // (la conversation reste ouverte). L'empreinte tourne sur le processeur pendant que la
                        // transcription occupe la carte graphique.
                        let steps = seg.steps().to_vec();
                        let raw = voice_of(&seg, &rec).to_vec();
                        if self.scribe.load(std::sync::atomic::Ordering::Relaxed) {
                            if self.is_monsieur(&raw, &steps, "phrase", false).await {
                                let _ = out.send(Heard::Audio { pcm: rec, wake: !active });
                            } else {
                                tracing::info!("phrase d'une autre voix : ignorée");
                            }
                            continue;
                        }
                        let (said, mine) = tokio::join!(self.finish(rec.clone(), seg.voice_len(), early.take()), self.is_monsieur(&raw, &steps, "phrase", false));
                        if !mine {
                            tracing::info!("phrase d'une autre voix : ignorée");
                            continue;
                        }
                        if !said.trim().is_empty() {
                            let _ = out.send(Heard::Utterance { text: said, wake: !active });
                        }
                    } else if let Some(det) = self.kws.clone() {
                        // détecteur dédié : quelques millisecondes, aucun modèle Whisper réveillé si ce n'est pas « Alfred »
                        if rec.len() as f32 / RATE as f32 > MAX_SEGMENT {
                            continue;
                        }
                        let threshold = det.threshold(echo.playing());
                        // déjà entendu en flux pendant cette phrase : pas de second calcul
                        let score = match alfred.take() {
                            Some((t, score)) if t.elapsed().as_secs_f32() < rec.len() as f32 / RATE as f32 + 1.0 => score,
                            _ => {
                                let pcm = rec.clone();
                                tokio::task::spawn_blocking(move || det.score(&pcm)).await.unwrap_or(f32::INFINITY)
                            }
                        };
                        // le chiffre seul, pour régler le seuil (jamais ce qui a été dit)
                        tracing::info!(score = format!("{score:.3}"), seuil = format!("{threshold:.3}"), "mot « Alfred »");
                        if score > threshold || !self.is_monsieur(voice_of(&seg, &rec), seg.steps(), "mot", false).await {
                            continue;
                        }
                        // confirmation par le petit modèle, puis transcription complète
                        let head = rec[..rec.len().min(RATE as usize * MAX_WAKE_SEGMENT as usize)].to_vec();
                        if self.scribe.load(std::sync::atomic::Ordering::Relaxed) {
                            if wake_request(&Self::transcribe(&self.wake, head, WAKE_PROMPT).await).is_none() {
                                tracing::info!("mot « Alfred » : non confirmé");
                                continue;
                            }
                            let _ = out.send(Heard::Audio { pcm: rec, wake: true });
                            continue;
                        }
                        // l'un après l'autre : deux modèles en même temps sur la carte graphique se gênent (lents et faux)
                        let ready = Self::take_early(early.take(), seg.voice_len(), rec.len() as f32 / RATE as f32).await;
                        let small = Self::transcribe(&self.wake, head, WAKE_PROMPT).await;
                        if wake_request(&small).is_none() {
                            tracing::info!("mot « Alfred » : non confirmé");
                            continue;
                        }
                        let said = match ready {
                            Some(t) => t,
                            None => self.full(rec).await,
                        };
                        // le noyau cherche « Alfred » dans la phrase : on le remet si la transcription l'a avalé
                        let text = if wake_request(&said).is_some() { said } else { format!("Alfred, {}", said.trim()) };
                        let _ = out.send(Heard::Utterance { text, wake: true });
                    } else if rec.len() as f32 / RATE as f32 <= MAX_WAKE_SEGMENT || *conversation.borrow() {
                        // « Alfred » : petit modèle d'abord ; le grand seulement si une demande suit le mot d'appel
                        let heard = Self::transcribe(&self.wake, rec.clone(), WAKE_PROMPT).await;
                        let Some(rest) = wake_request(&heard) else { continue };
                        if !self.is_monsieur(voice_of(&seg, &rec), seg.steps(), "mot", false).await {
                            continue;
                        }
                        if rest.split_whitespace().count() >= 2 && self.scribe.load(std::sync::atomic::Ordering::Relaxed) {
                            let _ = out.send(Heard::Audio { pcm: rec, wake: true });
                            continue;
                        }
                        let text = if rest.split_whitespace().count() >= 2 { self.full(rec).await } else { heard };
                        let _ = out.send(Heard::Utterance { text, wake: true });
                    } else if rec.len() as f32 / RATE as f32 <= MAX_SEGMENT {
                        // phrase longue : « Alfred, … » suivi d'une vraie demande
                        let heard = Self::transcribe(&self.wake, rec[..(RATE as usize * MAX_WAKE_SEGMENT as usize).min(rec.len())].to_vec(), WAKE_PROMPT).await;
                        if wake_request(&heard).is_some() && self.is_monsieur(voice_of(&seg, &rec), seg.steps(), "mot", false).await {
                            if self.scribe.load(std::sync::atomic::Ordering::Relaxed) {
                                let _ = out.send(Heard::Audio { pcm: rec, wake: true });
                                continue;
                            }
                            let text = self.full(rec).await;
                            let _ = out.send(Heard::Utterance { text, wake: true });
                        }
                    }
                }
                Seg::None => {}
            }
            // interruption : assez de parole continue, et proche du micro (12 dB au-dessus du bruit de fond)
            if barging && seg.current().len() >= confirm && gate.loud() {
                barging = false;
                // avec l'empreinte : seule la voix de Monsieur coupe Alfred (pas un collègue)
                if self.speaker.pending_secs() > 0.05 && !self.is_monsieur(voice_of(&seg, seg.current()), seg.steps(), "interruption", strict).await {
                    stranger = true;
                } else if self.speaker.pending_secs() > 0.05 {
                    self.speaker.flush();
                    let _ = out.send(Heard::Interrupt);
                }
            }
        }
        Err(Error::Audio("micro fermé".into()))
    }
}

#[cfg(test)]
mod barge_tests {
    use super::*;

    #[test]
    fn barge_in_needs_sustained_close_speech() {
        let block = |amp: f32| vec![amp; 1600]; // 100 ms à 16 kHz
        let mut g = BargeGate::default();
        for _ in 0..10 {
            assert!(!g.feed(&block(0.01), false)); // bruit de fond
        }
        // un début de parole ne suffit jamais
        assert!(!g.feed(&block(0.2), true));
        for _ in 0..3 {
            assert!(!g.feed(&block(0.2), true));
        }
        assert!(g.feed(&block(0.2), true), "500 ms de voix proche : interruption");
        // voix lointaine (télé, écho) : à peine au-dessus du fond, jamais d'interruption
        let mut g = BargeGate::default();
        for _ in 0..10 {
            g.feed(&block(0.01), false);
        }
        for _ in 0..20 {
            assert!(!g.feed(&block(0.02), true));
        }
        assert!(!g.loud());
    }

    #[test]
    fn trim_front_restarts_the_phrase_at_the_wake_word() {
        let mut current: Vec<f32> = (0..10_000).map(|i| i as f32).collect();
        let mut raw = current.clone();
        let mut steps = vec![(0..4_096, 0.9), (4_096..8_192, 0.8)];
        let mut voice_len = 9_000;
        trim_phrase(&mut current, &mut raw, &mut steps, &mut voice_len, 4_096);
        assert_eq!((current.len(), current[0], raw.len()), (5_904, 4_096.0, 5_904));
        assert_eq!(steps, vec![(0..4_096, 0.8)]);
        assert_eq!(voice_len, 4_904);
        // plus que la phrase : tout part, rien ne déborde
        trim_phrase(&mut current, &mut raw, &mut steps, &mut voice_len, 99_999);
        assert!(current.is_empty() && raw.is_empty() && steps.is_empty() && voice_len == 0);
    }

    #[test]
    fn strict_barge_in_needs_more_speech() {
        let block = |amp: f32| vec![amp; 1600]; // 100 ms à 16 kHz
        let mut g = BargeGate::strict();
        for _ in 0..10 {
            g.feed(&block(0.01), false);
        }
        // 0,5 s de voix proche : assez à la maison, pas en open space sans casque
        for _ in 0..5 {
            assert!(!g.feed(&block(0.2), true));
        }
        for _ in 0..6 {
            assert!(!g.feed(&block(0.2), true));
        }
        assert!(g.feed(&block(0.2), true), "1,2 s de voix proche : interruption");
        // retour au mode habituel : 0,5 s suffit de nouveau
        g.set_strict(false);
        g.reset();
        for _ in 0..4 {
            assert!(!g.feed(&block(0.2), true));
        }
        assert!(g.feed(&block(0.2), true));
        // un mot bref (« stop », 300 ms) ne suffit jamais, même fort
        let mut g = BargeGate::strict();
        for _ in 0..10 {
            g.feed(&block(0.01), false);
        }
        assert!((0..3).all(|_| !g.feed(&block(0.5), true)));
    }
}
