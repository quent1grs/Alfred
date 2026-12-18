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

/// Amorce du grand modèle : une phrase (une liste de mots le pousse à répondre par une liste).
pub const STT_PROMPT: &str = "Monsieur s'adresse à Alfred, son majordome, à Lyon.";
const PRE_ROLL: f32 = 0.35;
const START_PROB: f32 = 0.6;
const STOP_PROB: f32 = 0.35;
const END_SILENCE: Duration = Duration::from_millis(700);
/// Avec Smart Turn : pause minimale avant de demander au modèle si la phrase est finie ; il est ensuite consulté à
/// chaque analyse (toutes les 160 ms) tant que la pause dure.
const MIN_PAUSE: Duration = Duration::from_millis(220);
/// Avec Smart Turn : certitude exigée que la phrase est finie (en dessous, on attend encore).
const COMPLETE_PROB: f32 = 0.70;
/// Analyse du détecteur de voix : toutes les 160 ms.
const VAD_STEP: usize = VAD_FRAME * 5;
/// Fenêtres de 32 ms regardées par Silero pour juger « silence » : 224 ms. Une analyse silencieuse veut donc dire
/// au moins 224 ms de silence (≥ [`MIN_PAUSE`]).
const PAUSE_FRAMES: usize = 7;
/// Pendant qu'Alfred parle, il faut au moins cela de parole continue pour l'interrompre (un bruit, un reste
/// d'écho ne suffisent pas).
const BARGE_IN_SPEECH: f32 = 0.5;
/// Interruption : la voix doit dépasser le bruit de fond mesuré de 12 dB (proche du micro, pas la télé ni l'écho).
const BARGE_IN_DB: f32 = 12.0;
/// Verrou biométrique (empreinte apprise, ou open space, sans casque) : parole continue exigée pour couper Alfred,
/// authentifiée par ReDimNet2+ ; sinon « Alfred » dit par Monsieur (« Alfred, stop »).
pub const STRICT_BARGE_SPEECH: f32 = 1.0;
/// Verrou biométrique, pendant qu'Alfred parle : seuil de la voix de Monsieur relevé (cosinus brut).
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
    /// Le détecteur de voix écoute le son brut (après annulation d'écho, avant VoxLock) plutôt que le son nettoyé :
    /// au repos, pour que l'extraction de voix ne fasse jamais taire « Alfred » avant le réveil.
    pub vad_raw: bool,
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
        Self { vad, ring: Vec::new(), current: None, silent: 0, since_check: 0, turn: None, patience: samples(END_SILENCE), pauses: false, voice_len: 0, paused: false, steps: Vec::new(), raw_ring: Vec::new(), raw: Vec::new(), raw_pushed: false, vad_raw: false }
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
        if self.since_check < VAD_STEP {
            return Seg::None; // une analyse toutes les 160 ms
        }
        let step = self.since_check;
        self.since_check = 0;
        // pièce silencieuse : pas d'analyse du tout (Silero ne tourne que s'il y a du son)
        let heard = if self.vad_raw && self.raw_ring.len() >= self.ring.len() { &self.raw_ring } else { &self.ring };
        let recent = &heard[heard.len().saturating_sub(VAD_FRAME * PAUSE_FRAMES)..];
        let rms = (recent.iter().map(|x| x * x).sum::<f32>() / recent.len().max(1) as f32).sqrt();
        if self.current.is_none() && rms < SILENCE_RMS {
            return Seg::None;
        }
        let p = self.vad.speech_prob(heard, PAUSE_FRAMES); // Silero a besoin d'environ 0,6 s de contexte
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
                    // première analyse silencieuse : Silero n'a rien entendu sur ses 224 dernières ms
                    self.silent = if self.paused { self.silent + step } else { VAD_FRAME * PAUSE_FRAMES };
                    pause = !self.paused;
                    self.paused = true;
                }
                let too_long = c.len() as f32 / RATE as f32 > MAX_SEGMENT;
                let done = too_long
                    || match &self.turn {
                        None => self.silent >= samples(END_SILENCE),
                        Some(t) => {
                            self.silent >= self.patience
                                || (self.silent >= samples(MIN_PAUSE) && t.complete(c).map(|p| p >= COMPLETE_PROB).unwrap_or(self.silent >= samples(END_SILENCE)))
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

    /// Silence en fin de phrase (échantillons), tel que compté par l'analyse.
    pub fn silence(&self) -> usize {
        self.silent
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

/// Morceau de phrase transcrit en fond (voir [`crate::transcript`]), sérialisé derrière [`GPU`] si besoin.
pub fn transcribe_part_bg(engine: crate::asr::Engine, audio: Vec<f32>) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let guard = if engine.gpu() { Some(GPU.clone().lock_owned().await) } else { None };
        tokio::task::spawn_blocking(move || {
            let _gpu = guard;
            engine.transcribe_part(&audio).unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    })
}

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

/// Écoute de l'appareil (voie rapide, temps réel) : micro → annulation de l'écho du Mac → détection de voix → fin
/// de parole (Smart Turn, toutes les 160 ms pendant une pause) → réveil par fusion de la voix et du mot « Alfred »
/// ([`crate::fusion`]) → transcription en un seul passage (Parakeet TDT v3, [`crate::transcript`]). Seul le
/// **texte** sort d'ici ; la voix de Monsieur reste sur l'appareil. Le raisonnement (cerveau, outils) vit dans le
/// noyau, jamais dans cette boucle.
pub struct Ears {
    pub vad: std::path::PathBuf,
    /// Détecteur dédié du mot « Alfred », appris sur la voix de Monsieur (voir [`crate::kws`]). Sans lui, le mot
    /// est cherché par Parakeet au début de la phrase.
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
    /// Mode open space forcé : extraction de la voix toujours active (sinon automatique, voir [`crate::shield`]) ;
    /// sans empreinte, l'interruption n'est permise qu'au casque ; pas de proposition au bruit.
    pub open_space: Arc<std::sync::atomic::AtomicBool>,
    /// Mesures pour Alfred Medic.
    pub stats: Arc<crate::stats::VoiceStats>,
}

/// Son passé à l'extracteur de voix à la fois (160 ms : ≈ 60 % d'un cœur, contre 72 % à 80 ms).
const ISO_BLOCK: usize = 2_560;
/// Son brut (après annulation d'écho, sans extraction de voix) gardé pour le réveil : voix et fenêtre du mot.
const BIO_KEEP: usize = RATE as usize * 4;
/// Sortie douce de l'annulation d'écho gardée pour le réveil (voix et Parakeet), jusqu'à la seconde écoute.
const GENTLE_KEEP: usize = RATE as usize * 10;
/// Un score de voix sert encore pendant ce temps après son calcul, strictement (jamais prolongé par une
/// réutilisation) : au plus quatre empreintes par seconde dans la boucle du micro, et un bruit refusé ne masque
/// pas la voix de Monsieur plus de 250 ms.
const BIO_REUSE: Duration = Duration::from_millis(250);
/// Fenêtre envoyée à Parakeet autour du meilleur pas DTW : marge avant et après, et durée d'« Alfred » avant le pas.
const WORD_MARGIN: usize = RATE as usize * 2 / 5;
const WORD_SPAN: usize = RATE as usize * 9 / 10;
/// Début de phrase transcrit pour chercher « Alfred » (fenêtre glissante, ou début de la phrase close).
const HEAD: usize = RATE as usize * 5 / 2;
/// Seconde écoute de Parakeet (voir [`crate::fusion::second_chance`]) : la phrase entière, jusqu'à 8 s.
const SECOND_SPAN: usize = RATE as usize * 8;

/// Source du son du système (macOS).
#[cfg(target_os = "macos")]
enum Source {
    /// Tap Core Audio (macOS 14.2+) : mono à sa propre fréquence, ramené à 16 kHz par [`SystemCapture::pump`].
    Tap(crate::audio::tap::SystemTap),
    /// ScreenCaptureKit (avant 14.2) : déjà à 16 kHz dans la référence.
    Sck(#[allow(dead_code, reason = "gardé vivant : la capture s'arrête quand il est lâché")] crate::echo::SystemAudio),
}

/// Capture du son du système (référence de l'annulation d'écho) : lancée en fond hors casque, arrêtée au casque ;
/// sans autorisation, nouvel essai toutes les minutes. Le tap suit la sortie par défaut : relancé si elle change.
#[derive(Default)]
struct SystemCapture {
    reference: crate::echo::Reference,
    #[cfg(target_os = "macos")]
    live: Option<Source>,
    #[cfg(target_os = "macos")]
    starting: Option<tokio::task::JoinHandle<Result<Source>>>,
    next_try: Option<std::time::Instant>,
    /// Rééchantillonnage du tap, une voie après l'autre (gauche, droite) : même état de départ, mêmes longueurs.
    resampler: Option<[crate::audio::StreamResampler; 2]>,
    scratch: Vec<f32>,
    /// Voies séparées avant rééchantillonnage.
    split: [Vec<f32>; 2],
    zeros: crate::audio::tap::ZeroWatch,
    route: u64,
    /// Échantillons trouvés dans le tampon du tap à la dernière lecture (son de la fréquence du tap).
    ring_depth: usize,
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
            let route = crate::headset::route_generation();
            if route != self.route {
                self.route = route;
                if matches!(self.live, Some(Source::Tap(_))) {
                    tracing::info!("son du système : sortie changée, tap relancé");
                    self.live = None;
                    self.next_try = None;
                }
            }
            if self.live.is_some() {
                return;
            }
            if let Some(h) = self.starting.take_if(|h| h.is_finished()) {
                match futures_util::FutureExt::now_or_never(h) {
                    Some(Ok(Ok(src))) => {
                        match &src {
                            Source::Tap(t) => {
                                tracing::info!(hz = t.rate, voies = t.channels, separees = t.planar, "son du système : tap Core Audio (annulation d'écho du Mac au repos)");
                                self.resampler = Some([crate::audio::StreamResampler::new(t.rate, RATE), crate::audio::StreamResampler::new(t.rate, RATE)]);
                            }
                            Source::Sck(_) => tracing::info!("son du système : ScreenCaptureKit (macOS antérieur à 14.2)"),
                        }
                        self.live = Some(src);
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
                self.starting = Some(tokio::task::spawn_blocking(move || {
                    if crate::audio::tap::supported() {
                        crate::audio::tap::SystemTap::start().map(Source::Tap)
                    } else {
                        crate::echo::SystemAudio::start(reference).map(Source::Sck)
                    }
                }));
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (want, self.next_try, self.route);
    }

    /// Le son du tap reçu depuis le dernier bloc, ramené à 16 kHz dans la référence. `playing` : la voix d'Alfred
    /// sort du haut-parleur (sert à repérer un tap muet faute d'autorisation).
    fn pump(&mut self, playing: bool) {
        #[cfg(target_os = "macos")]
        if let Some(Source::Tap(t)) = self.live.as_mut() {
            self.scratch.clear();
            // trames stéréo (deux échantillons chacune)
            self.ring_depth = t.read(&mut self.scratch) / 2;
            if self.ring_depth == 0 {
                return;
            }
            let peak = self.scratch.iter().fold(0f32, |m, x| m.max(x.abs()));
            // stéréo entrelacée : chaque voie rééchantillonnée à part
            for (c, v) in self.split.iter_mut().enumerate() {
                v.clear();
                v.extend(self.scratch.iter().skip(c).step_by(2));
            }
            let [l, r] = match self.resampler.as_mut() {
                Some([a, b]) => [a.process(&self.split[0]), b.process(&self.split[1])],
                None => self.split.clone(),
            };
            if self.zeros.feed(peak, l.len(), playing) == crate::audio::tap::Permission::Missing {
                // un seul avertissement par démarrage d'Alfred suffit au journal ; Alfred Medic le montre en continu
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| tracing::warn!("tap du son du système : que des zéros pendant qu'Alfred parlait, autorisation « Enregistrement de l'audio du système » requise"));
            }
            let mut q = self.reference.lock().unwrap();
            q.extend(l.into_iter().zip(r).map(|(a, b)| [a, b]));
            if q.len() > RATE as usize * 2 {
                let drop = q.len() - RATE as usize;
                q.drain(..drop);
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (playing, &self.resampler, &self.scratch, &self.split, &self.zeros);
    }

    /// Tampon du tap : (échantillons à la dernière lecture, jetés depuis le démarrage).
    fn ring(&self) -> (usize, u64) {
        #[cfg(target_os = "macos")]
        if let Some(Source::Tap(t)) = self.live.as_ref() {
            return (self.ring_depth, t.dropped());
        }
        (0, 0)
    }

    fn live(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.live.is_some();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// État pour Alfred Medic.
    fn label(&self, headset: bool) -> &'static str {
        if headset {
            return "coupé (casque)";
        }
        #[cfg(target_os = "macos")]
        {
            match &self.live {
                Some(Source::Tap(_)) => match self.zeros.state {
                    crate::audio::tap::Permission::Missing => "autorisation requise (Réglages Système › Confidentialité › Enregistrement de l'audio du système : Alfred)",
                    _ => "tap Core Audio actif",
                },
                Some(Source::Sck(_)) => "ScreenCaptureKit (macOS antérieur à 14.2)",
                None if self.starting.is_some() => "démarrage",
                None => "indisponible",
            }
        }
        #[cfg(not(target_os = "macos"))]
        "indisponible"
    }
}

/// Extracteur de voix de l'écoute : créé quand le bouclier s'allume (VoxLock avec l'échantillon de Monsieur,
/// sinon GTCRN), libéré quand il s'éteint.
#[derive(Default)]
struct Isolation {
    iso: Option<crate::tse::Isolator>,
    /// Ce que l'extracteur actuel (ou en préparation) sert : 0 pour GTCRN, sinon la taille de l'échantillon.
    key: Option<usize>,
    loading: Option<tokio::task::JoinHandle<Result<crate::tse::Isolator>>>,
    pending: Vec<f32>,
    /// Au repos, l'extracteur est laissé de côté (voir [`Isolation::idle`]) : à la reprise, il repart d'un état propre.
    idle: bool,
}

impl Isolation {
    /// L'extracteur voulu maintenant, préparé en fond s'il manque (téléchargement compris).
    fn update(&mut self, on: bool, sample: Option<Vec<f32>>, stats: &crate::stats::VoiceStats) {
        let want = on.then(|| sample.as_ref().map_or(0, Vec::len));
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
                    tracing::info!(extracteur = iso.kind, "extraction de la voix active");
                    *stats.tse.lock().unwrap() = iso.kind;
                    self.iso = Some(iso);
                }
                Some(Ok(Err(e))) => tracing::warn!(erreur = %e, "extraction de la voix indisponible"),
                _ => {}
            }
        }
    }

    /// Au repos (pas de conversation) : le bloc après annulation d'écho passe tel quel, sans découpage de 160 ms ni
    /// calcul. Silero, le détecteur du mot, l'empreinte et Parakeet lisent tous le son brut au repos ; VoxLock y
    /// bloquait la boucle ≈ 100 ms par bloc (retard du micro au-delà de 160 ms, secondes écartées par l'annulation
    /// d'écho) et ≈ 60 % d'un cœur pour rien. L'extracteur reste chargé pour la conversation.
    fn idle(&mut self, block: Vec<f32>) -> (Vec<f32>, Vec<f32>) {
        if !self.idle {
            self.idle = true;
            self.pending.clear();
        }
        (block.clone(), block)
    }

    /// Un bloc du micro : `None` tant que le bloc de l'extracteur n'est pas plein ; sinon (son nettoyé, son brut).
    /// Sans extracteur : le bloc tel quel, deux fois.
    fn feed(&mut self, block: Vec<f32>, stats: &crate::stats::VoiceStats) -> Option<(Vec<f32>, Vec<f32>)> {
        let Some(iso) = self.iso.as_ref() else { return Some((block.clone(), block)) };
        if self.idle {
            self.idle = false;
            iso.reset();
        }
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

/// Score de la voix : (score, seuil, empreinte AS-Norm ?).
type Bio = (f32, f32, bool);

/// Plancher absolu du son après annulation d'écho (RMS des 0,5 dernières secondes) pour qu'un candidat « Alfred »
/// soit évalué : au-dessus du silence normal du micro (≈ 0,0035). La voix de Monsieur pendant une vidéo fait
/// 0,006 à 0,011 ; le reste d'écho, 0,0004 à 0,0015.
const SPEECH_FLOOR: f32 = 0.0035;

/// Le son récent est-il assez fort pour être de la parole (voir [`SPEECH_FLOOR`]) ?
fn audible(recent: &[f32]) -> bool {
    let tail = &recent[recent.len().saturating_sub(RATE as usize / 2)..];
    !tail.is_empty() && (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt() >= SPEECH_FLOOR
}

/// Le score de voix gardé en cache, s'il a été calculé il y a moins de [`BIO_REUSE`].
fn cached_bio(cache: Option<(std::time::Instant, Bio)>) -> Option<Bio> {
    cache.filter(|(t, _)| t.elapsed() < BIO_REUSE).map(|(_, b)| b)
}

/// La fenêtre du mot dans le son brut récent : de `end - WORD_SPAN - WORD_MARGIN` à `end + WORD_MARGIN` (positions
/// absolues ; `total` : position de la fin de `recent`). `None` si la marge d'après n'est pas encore arrivée ou si
/// le début est déjà sorti de `recent`.
fn word_window(recent: &[f32], total: u64, end: u64) -> Option<Vec<f32>> {
    let stop = end + WORD_MARGIN as u64;
    if total < stop {
        return None;
    }
    let first = total - recent.len() as u64;
    let start = end.saturating_sub((WORD_SPAN + WORD_MARGIN) as u64);
    if start < first {
        return None;
    }
    Some(recent[(start - first) as usize..(stop - first) as usize].to_vec())
}

/// Avis de Parakeet sur un texte transcrit : « Alfred » (ou une des rares graphies admises), ou rien.
fn lexical_of(text: &str) -> crate::fusion::Lexical {
    use crate::fusion::Lexical;
    if wake_request(text).is_some() { Lexical::Heard } else { Lexical::Missed }
}

/// Avis de Parakeet demandé au fil du réveil : le son, et le moteur (ou de quoi le charger s'il a été libéré).
struct LexJob {
    id: u64,
    pcm: Vec<f32>,
    engine: Option<crate::asr::Engine>,
    load: EngineLoader,
    /// Capture de diagnostic : micro avant annulation et référence du tap, sur le même intervalle que `pcm`.
    debug: Option<(Vec<f32>, Vec<f32>)>,
    /// Échantillon de la voix de Monsieur pour l'essai VoxLock après un refus (voir
    /// [`crate::fusion::voxlock_retry`]) ; `None` : pas d'essai.
    isolate: Option<Arc<Vec<f32>>>,
}

/// VoxLock de la tâche de Parakeet : chargé au premier essai, gardé tant que l'échantillon est le même (taille),
/// jamais appelé au fil du micro.
type LexVox = Option<(usize, crate::tse::Isolator)>;

/// L'extrait refusé passé par VoxLock (voix de Monsieur seule), relevé et retranscrit : (texte, avis). Hors de la
/// boucle du micro ; le modèle est rendu dans `vox`.
async fn voxlock_retry(vox: &mut LexVox, sample: Arc<Vec<f32>>, pcm: &[f32], engine: crate::asr::Engine) -> Option<(String, crate::fusion::Lexical)> {
    if vox.as_ref().is_none_or(|(n, _)| *n != sample.len()) {
        *vox = None;
        let dir = match crate::models::ensure_voxlock().await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(erreur = %e, "VoxLock du réveil indisponible");
                return None;
            }
        };
        let s = sample.clone();
        match tokio::task::spawn_blocking(move || crate::tse::Isolator::voxlock(&dir, &s)).await {
            Ok(Ok(iso)) => *vox = Some((sample.len(), iso)),
            Ok(Err(e)) => {
                tracing::warn!(erreur = %e, "VoxLock du réveil indisponible");
                return None;
            }
            Err(_) => return None,
        }
    }
    let (n, iso) = vox.take()?;
    let clip = pcm.to_vec();
    // un extrait entier, d'un état vierge ; 0,1 s de silence en fin pousse le retard du modèle (≈ 24 ms)
    let (iso, clean) = tokio::task::spawn_blocking(move || {
        iso.reset();
        let mut out = iso.process(&clip);
        out.extend(iso.process(&vec![0.0; RATE as usize / 10]));
        (iso, out)
    })
    .await
    .ok()?;
    *vox = Some((n, iso));
    let (clean, _) = crate::wakeclip::level_for_asr(&clean);
    let text = transcribe_part_bg(engine, clean).await.unwrap_or_default();
    let lexical = lexical_of(&text);
    Some((text, lexical))
}

/// Ce que Parakeet a reçu : RMS, crête, durée (ms) et gain appliqué (voir [`crate::wakeclip`]).
#[derive(Clone, Copy, Debug, Default)]
struct LexInput {
    rms: f32,
    peak: f32,
    ms: u32,
    gain: f32,
}

/// Horodatage UTC lisible et triable pour les fichiers de diagnostic : `2026-12-16T11-23-22.862`.
fn file_stamp() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let (secs, ms) = (d.as_secs() as i64, d.subsec_millis());
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // jours depuis 1970 → date civile (algorithme de H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}-{:02}-{:02}.{ms:03}", rem / 3600, rem / 60 % 60, rem % 60)
}

/// Le même intervalle que la fenêtre du mot dans la capture de diagnostic : `end` (position dans le son brut,
/// comme `raw_total`) et `len` échantillons. `lag` : son sorti de l'annuleur mais pas encore de l'extraction de voix.
/// La phrase `rec` (finie à la position `end` du son brut) dans la sortie douce, ou `rec` elle-même si la sortie
/// douce ne la couvre plus en entier.
fn gentle_phrase(gentle: &[f32], gentle_total: u64, raw_total: u64, end: u64, rec: &[f32]) -> Vec<f32> {
    let soft = aligned(gentle, gentle_total, raw_total, end, rec.len());
    if soft.len() == rec.len() { soft } else { rec.to_vec() }
}

fn debug_clip(trace: &(Vec<f32>, Vec<f32>), trace_total: u64, raw_total: u64, end: u64, len: usize) -> (Vec<f32>, Vec<f32>) {
    (aligned(&trace.0, trace_total, raw_total, end, len), aligned(&trace.1, trace_total, raw_total, end, len))
}

/// Avis rendu : verdict, texte brut, durée du calcul et du son, et le moteur s'il a fallu le charger.
struct LexDone {
    id: u64,
    lexical: crate::fusion::Lexical,
    text: String,
    input: LexInput,
    ms: u64,
    secs: f32,
    loaded: Option<crate::asr::Engine>,
}

/// Phrase close qui attend l'avis de Parakeet pour être transmise.
struct Held {
    rec: Vec<f32>,
    ended: std::time::Instant,
    pause: Duration,
    /// Position de sa fin dans le son brut (pour retrouver la phrase dans la sortie douce).
    end: u64,
}

/// Le mot sur la phrase entière et la voix (verdict de l'empreinte, score).
type EndVerdict = (Option<f32>, Option<(bool, Bio)>);

/// Décision de fin de phrase sur sa tâche (mot sur la phrase entière, voix) : la boucle du micro ne l'attend pas
/// (17/12, 17:47:48 et 17:47:58 : 110 ms de blocage, la référence de l'annulation d'écho sautait de 20 à 160 ms).
struct EndJob {
    handle: tokio::task::JoinHandle<EndVerdict>,
    phrase: u64,
    cancelling: bool,
    /// Début de la phrase pour Parakeet (sortie douce) et sa capture de diagnostic.
    head: Vec<f32>,
    debug: Option<(Vec<f32>, Vec<f32>)>,
    held: Held,
}

/// Les `len` échantillons d'un tampon `buf` (sa fin à la position `buf_total` de son propre flux) qui finissent à la
/// position `end` du son brut (dont la fin est à `raw_total`) : la sortie douce de l'annulation d'écho et la capture
/// de diagnostic sortent de l'annuleur, le son brut après l'extraction de voix (décalage `lag`).
fn aligned(buf: &[f32], buf_total: u64, raw_total: u64, end: u64, len: usize) -> Vec<f32> {
    let lag = buf_total.saturating_sub(raw_total);
    let first = buf_total - buf.len() as u64;
    let stop = (end + lag).min(buf_total);
    let start = stop.saturating_sub(len as u64).max(first);
    buf[(start - first) as usize..(stop.max(start) - first) as usize].to_vec()
}

/// Avis attendu : la phrase concernée, les entrées de la fusion, et la phrase close si elle attend.
struct Pending {
    id: u64,
    phrase: u64,
    inputs: crate::fusion::WakeInputs,
    held: Option<Held>,
    /// Seconde écoute (la phrase entière) : son refus est définitif.
    second: bool,
}

/// Parakeet pour le réveil, hors de la boucle du micro : une tâche dédiée, un avis à la fois (canal borné à un),
/// un seul en réserve. La boucle (et l'annulation d'écho) ne l'attend jamais : un avis bloquait le micro 0,2 à 1,5 s
/// (732 ms le 16/12 à 07:55:51), assez pour décaler la référence de l'annulation d'écho.
struct LexicalQueue {
    tx: mpsc::Sender<LexJob>,
    rx: mpsc::UnboundedReceiver<LexDone>,
    in_flight: Option<Pending>,
    queued: Option<(Pending, LexJob)>,
    next_id: u64,
    /// Échantillon de la voix de Monsieur (au moins 3 s), pour l'essai VoxLock ; `None` sans échantillon.
    sample: Option<Arc<Vec<f32>>>,
}

impl LexicalQueue {
    fn start() -> Self {
        let (tx, mut jobs) = mpsc::channel::<LexJob>(1);
        let (done, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut vox: LexVox = None;
            while let Some(job) = jobs.recv().await {
                let t = std::time::Instant::now();
                let secs = job.pcm.len() as f32 / RATE as f32;
                let (engine, loaded) = match job.engine {
                    Some(e) => (Some(e), None),
                    None => {
                        let load = job.load;
                        match tokio::task::spawn_blocking(move || load()).await {
                            Ok(Ok(e)) => (Some(e.clone()), Some(e)),
                            _ => (None, None),
                        }
                    }
                };
                // voix faible après l'annulation d'écho : niveau relevé (jamais un passage sans voix)
                let (pcm, gain) = crate::wakeclip::level_for_asr(&job.pcm);
                let (rms, peak) = crate::wakeclip::stats(&pcm);
                let input = LexInput { rms, peak, ms: (pcm.len() as u64 * 1000 / RATE as u64) as u32, gain };
                if let Some((mic, tap)) = job.debug {
                    let given = pcm.clone();
                    tokio::task::spawn_blocking(move || {
                        if let Err(e) = crate::wakeclip::dump(std::path::Path::new(crate::wakeclip::DIR), &file_stamp(), &mic, &tap, &given) {
                            tracing::warn!(erreur = %e, "capture de diagnostic du réveil");
                        }
                    });
                }
                let text = match engine.clone() {
                    Some(e) => transcribe_part_bg(e, pcm).await.unwrap_or_default(),
                    None => String::new(),
                };
                let mut lexical = lexical_of(&text);
                let mut text = text;
                // refus pendant une vidéo, voix et mot de Monsieur : VoxLock sur le même extrait, puis Parakeet
                if lexical != crate::fusion::Lexical::Heard
                    && let (Some(sample), Some(e)) = (job.isolate, engine)
                {
                    let v = std::time::Instant::now();
                    if let Some((again, heard)) = voxlock_retry(&mut vox, sample, &job.pcm, e).await {
                        tracing::info!(texte_avant = %text, texte = %again, ms = v.elapsed().as_millis() as u64, entendu = heard == crate::fusion::Lexical::Heard, "mot « Alfred » : essai VoxLock après un refus");
                        if heard == crate::fusion::Lexical::Heard {
                            (text, lexical) = (again, heard);
                        }
                    }
                }
                if done.send(LexDone { id: job.id, lexical, text, input, ms: t.elapsed().as_millis() as u64, secs, loaded }).is_err() {
                    break;
                }
            }
        });
        Self { tx, rx, in_flight: None, queued: None, next_id: 0, sample: None }
    }

    /// Demande un avis ; s'il y en a déjà un en cours, celui-ci attend (et remplace la réserve).
    #[allow(clippy::too_many_arguments)]
    fn submit(&mut self, phrase: u64, inputs: crate::fusion::WakeInputs, pcm: Vec<f32>, held: Option<Held>, engine: Option<crate::asr::Engine>, load: EngineLoader, debug: Option<(Vec<f32>, Vec<f32>)>) {
        self.send(Pending { id: 0, phrase, inputs, held, second: false }, pcm, engine, load, debug);
    }

    /// Seconde écoute de la phrase entière (voir [`crate::fusion::second_chance`]).
    fn submit_second(&mut self, phrase: u64, inputs: crate::fusion::WakeInputs, pcm: Vec<f32>, held: Option<Held>, engine: Option<crate::asr::Engine>, load: EngineLoader) {
        tracing::info!(phrase_s = format!("{:.1}", pcm.len() as f32 / RATE as f32), "mot « Alfred » : seconde écoute de la phrase entière");
        self.send(Pending { id: 0, phrase, inputs, held, second: true }, pcm, engine, load, None);
    }

    fn send(&mut self, mut pending: Pending, pcm: Vec<f32>, engine: Option<crate::asr::Engine>, load: EngineLoader, debug: Option<(Vec<f32>, Vec<f32>)>) {
        self.next_id += 1;
        let id = self.next_id;
        pending.id = id;
        let isolate = self.sample.clone().filter(|_| crate::fusion::voxlock_retry(&pending.inputs));
        let job = LexJob { id, pcm, engine, load, debug, isolate };
        if self.in_flight.is_none() {
            if self.tx.try_send(job).is_ok() {
                self.in_flight = Some(pending);
            }
        } else {
            self.queued = Some((pending, job));
        }
    }

    /// Un avis est-il attendu pour un pic de cette phrase (pas encore close) ?
    fn waiting_for(&self, phrase: u64) -> bool {
        let open = |p: &Pending| p.phrase == phrase && p.held.is_none();
        self.in_flight.as_ref().is_some_and(open) || self.queued.as_ref().is_some_and(|(p, _)| open(p))
    }

    /// La phrase close attend l'avis de son pic (voir [`LexicalQueue::waiting_for`]).
    fn hold(&mut self, phrase: u64, held: Held) {
        let open = |p: &Pending| p.phrase == phrase && p.held.is_none();
        if let Some(p) = self.in_flight.as_mut().filter(|p| open(p)) {
            p.held = Some(held);
        } else if let Some((p, _)) = self.queued.as_mut().filter(|(p, _)| open(p)) {
            p.held = Some(held);
        }
    }

    /// L'avis rendu, s'il y en a un (jamais d'attente) ; la réserve part aussitôt.
    fn poll(&mut self) -> Option<(Pending, LexDone)> {
        let done = self.rx.try_recv().ok()?;
        let pending = self.in_flight.take().filter(|p| p.id == done.id);
        if let Some((p, job)) = self.queued.take()
            && self.tx.try_send(job).is_ok()
        {
            self.in_flight = Some(p);
        }
        pending.map(|p| (p, done))
    }
}

/// Réveil accordé en cours de phrase tenue ouverte par un son continu : elle repart juste avant le mot.
fn trim_to_word(seg: &mut Segmenter) {
    let keep = (crate::kws::SPOT_SECONDS + PRE_ROLL) * RATE as f32;
    let len = seg.current().len();
    if len as f32 > keep + RATE as f32 * 2.0 {
        seg.trim_front(len - keep as usize);
    }
}

impl Ears {
    /// Ce son vient-il de Monsieur ? Toujours oui sans empreinte enregistrée (ou modèle indisponible).
    /// Empreintes sur des fenêtres de 1,4 s (pas de 0,4 s) prises dans les zones où le détecteur de voix est sûr
    /// (`steps`, voir [`Segmenter::steps`]) ; la meilleure compte, et le calcul s'arrête à la première qui passe.
    /// `strict` : verrou biométrique pendant qu'Alfred parle (seuil relevé). ≈ 30 ms par fenêtre.
    async fn is_monsieur(&self, rec: &[f32], steps: &[(std::ops::Range<usize>, f32)], why: &'static str, strict: bool) -> bool {
        self.voice_check(rec, steps, why, strict).await.is_none_or(|(ok, _)| ok)
    }

    /// Comme [`Ears::is_monsieur`], avec le score : `None` sans empreinte (ou modèle indisponible).
    async fn voice_check(&self, rec: &[f32], steps: &[(std::ops::Range<usize>, f32)], why: &'static str, strict: bool) -> Option<(bool, Bio)> {
        self.voice_task(rec, steps, why, strict).await
    }

    /// [`Ears::voice_check`] à lancer sur une tâche : tout ce qu'il lui faut est pris ici.
    fn voice_task(&self, rec: &[f32], steps: &[(std::ops::Range<usize>, f32)], why: &'static str, strict: bool) -> impl std::future::Future<Output = Option<(bool, Bio)>> + Send + 'static {
        let id = self.voice_id.read().unwrap().clone();
        let windows = crate::speaker::voiced_windows(rec.len(), steps, VOICED_PROB);
        let pcm: Vec<Vec<f32>> = windows.into_iter().map(|r| rec[r].to_vec()).collect();
        let stats = self.stats.clone();
        let headset = crate::headset::on();
        async move {
            let id = id?;
            let model = match crate::models::speaker().await {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!(erreur = %e, "empreinte vocale indisponible");
                    return None;
                }
            };
            Self::voice_score(id, model, pcm, why, strict, headset, &stats).await
        }
    }

    async fn voice_score(id: crate::speaker::VoiceId, model: std::sync::Arc<crate::speaker::Speaker>, pcm: Vec<Vec<f32>>, why: &'static str, strict: bool, headset: bool, stats: &crate::stats::VoiceStats) -> Option<(bool, Bio)> {
        let n = pcm.len();
        // au casque, la voix arrive plus nette mais plus basse : seuil abaissé de 0,05. En AS-Norm, jamais sous le
        // plancher du réveil (4,5) : la conversation ouverte acceptait une voix à 2,01, et chaque faux réveil laissait
        // passer les phrases suivantes (16/12, 09:16–09:33)
        let shift = if strict { STRICT_VOICE_SHIFT } else { 0.0 } - if headset { 0.05 } else { 0.0 };
        let threshold = id.wake_threshold(shift);
        let enrolled = id.threshold_with(shift);
        let as_norm = !id.refs.is_empty();
        let (ok, best) = tokio::task::spawn_blocking(move || id.verify_at(pcm.iter().filter_map(|w| model.embed(w).ok()), threshold)).await.ok()?;
        stats.verdict(ok, best);
        // les chiffres seuls, pour régler le seuil (jamais ce qui a été dit)
        tracing::info!(score = format!("{best:.2}"), seuil = format!("{threshold:.2}"), fenetres = n, moment = why, "voix de Monsieur ?");
        // le seuil de l'empreinte seul : le réveil applique son propre plancher (voir `wake_inputs`)
        Some((ok, (best, enrolled, as_norm)))
    }

    /// Branche biométrique du réveil : la voix sur la dernière fenêtre de 1,4 s du son brut (après annulation d'écho,
    /// sans extraction de voix), calculée sur une tâche à part. La boucle du micro ne l'attend pas : elle continue de
    /// pomper le micro et le son du Mac (17/12, 17:18 : 80 à 120 ms de blocage sur le mot faisaient sauter la
    /// référence de l'annulation d'écho de 20 à 153 ms). `None` sans empreinte ou fenêtre trop courte.
    fn bio_spawn(&self, raw: &[f32]) -> Option<tokio::task::JoinHandle<Option<Bio>>> {
        let id = self.voice_id.read().unwrap().clone()?;
        let shift = if crate::headset::on() { -0.05 } else { 0.0 };
        // seuil de l'empreinte seul : le plancher du réveil dépend du son du Mac (voir `wake_inputs`)
        let threshold = id.threshold_with(shift);
        let as_norm = !id.refs.is_empty();
        let pcm = raw[raw.len().saturating_sub(crate::speaker::WINDOW_SAMPLES)..].to_vec();
        if pcm.len() < RATE as usize / 2 {
            return None;
        }
        Some(tokio::spawn(async move {
            let model = crate::models::speaker().await.ok()?;
            let score = tokio::task::spawn_blocking(move || model.embed(&pcm).ok().map(|e| id.score(&e))).await.ok()??;
            Some((score, threshold, as_norm))
        }))
    }

    /// Entrées de la fusion ([`crate::fusion`]) : le mot, la voix, l'état du Mac.
    /// `cancelling` : le Mac joue du son et l'annulation d'écho le retire (plafond du mot élargi, Parakeet
    /// obligatoire). Le seuil de la voix ne descend jamais sous le plancher du réveil
    /// ([`crate::speaker::WAKE_FLOOR`], AS-Norm), y compris pour la voix d'une phrase entière.
    /// `speech` : phrase entière où le détecteur de voix a entendu de la parole (voir [`crate::fusion`]).
    fn wake_inputs(&self, dtw: Option<f32>, cancelling: bool, speech: bool, bio: Option<Bio>) -> crate::fusion::WakeInputs {
        use crate::fusion::{dtw_ceiling, strong_margin};
        let (strict, relaxed) = self.kws.as_ref().map_or((0.0, 0.0), |d| (d.voice.threshold, d.threshold(cancelling)));
        crate::fusion::WakeInputs {
            dtw,
            dtw_strict: strict,
            dtw_relaxed: relaxed,
            dtw_ceiling: dtw_ceiling(cancelling),
            bio: bio.map(|b| b.0),
            // plancher 4,5 au calme, 3,0 quand le Mac joue du son (pour consulter Parakeet, qui doit entendre « Alfred »)
            bio_threshold: bio.map(|(_, t, as_norm)| if as_norm { t.max(crate::speaker::wake_floor(cancelling)) } else { t }),
            strong_margin: strong_margin(bio.is_none_or(|b| b.2)),
            lexical: None,
            speech,
            playing: cancelling,
        }
    }

    /// Journal et Alfred Medic : la décision et ses chiffres. `text` : ce que Parakeet a entendu dans la fenêtre du
    /// mot (1,7 s), quand il a été consulté.
    fn note_wake(&self, i: &crate::fusion::WakeInputs, v: crate::fusion::Verdict, heard: Option<(&str, LexInput)>) {
        let text = heard.map(|h| h.0);
        use crate::fusion::Verdict;
        let decision = match v {
            Verdict::Wake(w) => w.label(),
            Verdict::NeedTranscript => "en attente de la transcription",
            Verdict::Reject => "refusé",
        };
        *self.stats.wake.lock().unwrap() = Some(crate::stats::WakeScores { bio: i.bio, bio_threshold: i.bio_threshold, dtw: i.dtw, decision });
        let fmt = |x: Option<f32>| x.map_or("—".to_string(), |v| format!("{v:.3}"));
        let (voix, seuil_voix, mot, seuil_mot, plafond_mot) = (fmt(i.bio), fmt(i.bio_threshold), fmt(i.dtw), fmt(Some(i.dtw_relaxed)), fmt(Some(i.dtw_ceiling)));
        // ce que Parakeet a reçu : un extrait quasi muet ou tronqué se voit tout de suite
        let (parakeet_rms, parakeet_crete, parakeet_ms, gain) = match heard {
            Some((_, x)) => (format!("{:.4}", x.rms), format!("{:.3}", x.peak), x.ms.to_string(), format!("{:.1}", x.gain)),
            None => ("—".into(), "—".into(), "—".into(), "—".into()),
        };
        match (v, text) {
            // réveil accordé : la raison, les scores et tout ce que Parakeet a entendu
            (Verdict::Wake(_), _) => tracing::info!(decision = "accordé", raison = decision, voix, seuil_voix, mot, seuil_mot, plafond_mot, transcription = ?i.lexical, texte = text.unwrap_or("—"), parakeet_rms, parakeet_crete, parakeet_ms, gain, "réveil (fusion)"),
            (_, Some(texte)) => tracing::info!(voix, seuil_voix, mot, seuil_mot, plafond_mot, transcription = ?i.lexical, texte, parakeet_rms, parakeet_crete, parakeet_ms, gain, decision, "réveil (fusion)"),
            (_, None) => tracing::info!(voix, seuil_voix, mot, seuil_mot, plafond_mot, transcription = ?i.lexical, decision, "réveil (fusion)"),
        }
    }

    /// Décision sans Parakeet ([`crate::fusion::decide`]) : réveil, refus, ou avis de Parakeet à demander.
    fn wake_decision(&self, dtw: Option<f32>, cancelling: bool, speech: bool, bio: Option<Bio>) -> (crate::fusion::Verdict, crate::fusion::WakeInputs) {
        let i = self.wake_inputs(dtw, cancelling, speech, bio);
        let v = crate::fusion::decide(&i);
        self.note_wake(&i, v, None);
        (v, i)
    }

    /// Le moteur de transcription s'il est chargé (jamais d'attente).
    fn engine_now(&self) -> Option<crate::asr::Engine> {
        self.stt.lock().unwrap().clone()
    }

    /// Réveil accordé sur une phrase close : transcrite et transmise au noyau (« Alfred » remis en tête si la
    /// transcription l'a avalé).
    async fn deliver(&self, out: &mpsc::UnboundedSender<Heard>, rec: Vec<f32>, transcript: &mut crate::transcript::Incremental, why: crate::fusion::Why, ended: std::time::Instant, pause: Duration) {
        tracing::info!(raison = why.label(), "réveil accordé");
        if self.scribe.load(std::sync::atomic::Ordering::Relaxed) {
            transcript.reset();
            self.send(out, Heard::Audio { pcm: rec, wake: true }, ended, pause);
            return;
        }
        let said = self.finish(transcript, &rec).await;
        let text = if wake_request(&said).is_some() { said } else { format!("Alfred, {}", said.trim()) };
        self.send(out, Heard::Utterance { text, wake: true }, ended, pause);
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

    /// Texte de la phrase close : seul ce qui n'a pas encore été décodé l'est maintenant.
    async fn finish(&self, transcript: &mut crate::transcript::Incremental, rec: &[f32]) -> String {
        let t0 = std::time::Instant::now();
        let Some(engine) = self.stt().await else { return String::new() };
        let before = transcript.committed();
        let text = transcript.finish(&engine, rec).await;
        tracing::info!(parole_s = format!("{:.1}", rec.len() as f32 / RATE as f32), deja_s = format!("{:.1}", before as f32 / RATE as f32), ms = t0.elapsed().as_millis() as u64, "minutage : transcription");
        text
    }

    /// Envoi au noyau, latence notée (depuis la fin de la parole).
    fn send(&self, out: &mpsc::UnboundedSender<Heard>, h: Heard, ended: std::time::Instant, pause: Duration) {
        let _ = out.send(h);
        self.stats.sent(ended.elapsed(), pause);
        tracing::info!(ms = ended.elapsed().as_millis() as u64, pause_ms = pause.as_millis() as u64, "minutage : fin de parole → noyau");
    }

    /// Boucle d'écoute. `conversation` : vrai quand le noyau a une conversation ouverte avec cet appareil.
    pub async fn run(self, out: mpsc::UnboundedSender<Heard>, conversation: tokio::sync::watch::Receiver<bool>) -> Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        let (_mic, mut audio) = Mic::open()?;
        let turn = crate::models::turn().await;
        let mut smart = self.smart_turn.load(Relaxed);
        let mut seg = Segmenter::new(Vad::load(&self.vad)?).with_turn(if smart { turn.clone() } else { None });
        seg.pauses = true;
        // transcription de la phrase en cours, morceau par morceau (un seul passage)
        let mut transcript = crate::transcript::Incremental::default();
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
        // bouclier open space adaptatif (VoxLock seulement quand il sert)
        let mut shield = crate::shield::Shield::default();
        let mut windows_seen = 0u64;
        // son du Mac retiré du micro au repos (référence : son du système), puis « Alfred » cherché en continu
        let mut system = SystemCapture::default();
        let mut echo = crate::echo::SystemEcho::new(system.reference.clone());
        let mut spotter = self.kws.clone().map(crate::kws::Spotter::new);
        // son brut récent (après annulation d'écho, sans VoxLock) : branche biométrique du réveil
        let mut recent_raw: Vec<f32> = Vec::with_capacity(BIO_KEEP * 2);
        // sortie douce de l'annulation d'écho (voir `crate::echo::gentle_config`) : voix et Parakeet du réveil
        let mut recent_gentle: Vec<f32> = Vec::with_capacity(GENTLE_KEEP * 2);
        let mut gentle_total = 0u64;
        // décision de fin de phrase en cours sur sa tâche
        let mut end_job: Option<EndJob> = None;
        // capture de diagnostic (ALFRED_DEBUG_AUDIO=1) : micro avant annulation et référence, alignés sur la sortie
        // de l'annuleur ; position de leur fin
        let mut trace: Option<(Vec<f32>, Vec<f32>)> = crate::wakeclip::debug_enabled().then(Default::default);
        let mut trace_total = 0u64;
        if trace.is_some() {
            tracing::info!(dossier = crate::wakeclip::DIR, "capture de diagnostic du réveil activée");
        }
        // réveil accordé pendant la phrase en cours (instant, raison) ; meilleur candidat DTW de la phrase
        let mut woke: Option<(std::time::Instant, crate::fusion::Why)> = None;
        let mut alfred: Option<(std::time::Instant, f32)> = None;
        let mut bio_cache: Option<(std::time::Instant, Bio)> = None;
        // empreinte en cours de calcul (tâche à part) : meilleur mot proposé entre-temps et sa position
        let mut bio_job: Option<(tokio::task::JoinHandle<Option<Bio>>, f32, u64)> = None;
        // seconde écoute promise à la phrase en cours (voir `crate::fusion::second_chance`)
        let mut second: Option<crate::fusion::WakeInputs> = None;
        // meilleur pic de la phrase qui attend Parakeet, Parakeet sur sa tâche, numéro de la phrase en cours, et
        // position du son brut
        let mut peak = crate::fusion::PhrasePeak::default();
        let mut lexq = LexicalQueue::start();
        let mut phrase_no: u64 = 0;
        let mut raw_total: u64 = 0;
        let mut was_active = false;
        let mut want_voice = false;
        crate::headset::start();
        tracing::info!("écoute");
        while let Some(block) = audio.recv().await {
            let want = self.smart_turn.load(Relaxed);
            if want != smart {
                smart = want;
                seg.turn = if smart { turn.clone() } else { None };
            }
            if self.unload_idle.load(Relaxed) && last_use.elapsed() > Duration::from_secs(600) && self.stt.lock().unwrap().take().is_some() {
                tracing::info!("transcription libérée (repos)");
            }
            // parler en appuyant : prioritaire sur l'écoute habituelle (ni mot « Alfred », ni détection de voix)
            match hold.feed(&block, crate::ptt::held(), RATE) {
                crate::ptt::Step::Idle => {}
                crate::ptt::Step::Began => {
                    seg.reset();
                    transcript.reset();
                    woke = None;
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
                    let ended = std::time::Instant::now();
                    tracing::info!(parole_s = format!("{:.1}", rec.len() as f32 / RATE as f32), "parler en appuyant");
                    // la conversation est déjà ouverte par l'appui ; « Alfred » en tête au cas où elle ne le serait plus
                    if self.scribe.load(Relaxed) {
                        self.send(&out, Heard::Audio { pcm: rec, wake: true }, ended, Duration::ZERO);
                    } else {
                        let said = self.full(rec).await;
                        if !said.trim().is_empty() {
                            let text = if wake_request(&said).is_some() { said } else { format!("Alfred, {}", said.trim()) };
                            self.send(&out, Heard::Utterance { text, wake: true }, ended, Duration::ZERO);
                        }
                    }
                    continue;
                }
            }
            let talking = self.speaker.pending_secs() > 0.05;
            let active = *conversation.borrow();
            if active != was_active {
                // fin de conversation : le son du Mac est rendu dès que le son discret du départ a fini de sortir
                crate::audio::echo_release(!active);
                was_active = active;
            }
            if (talking || active) != want_voice {
                want_voice = talking || active;
                tracing::info!(voulu = want_voice, alfred_parle = talking, conversation = active, "traitement de la voix (vpio::want)");
            }
            crate::audio::echo_processing(talking || active);
            let headset = crate::headset::on();
            // avant tout le reste : le son du Mac (vidéo, musique) retiré du micro, sauf au casque ou quand macOS
            // traite déjà la voix (conversation, Alfred qui parle)
            system.update(!headset);
            system.pump(talking && self.speaker.level() > 0.02);
            let bypass = if headset {
                Some(crate::echo::State::Headset)
            } else if talking || active {
                Some(crate::echo::State::Voice)
            } else if !system.live() {
                Some(crate::echo::State::Unavailable)
            } else {
                None
            };
            (echo.ring_depth, echo.ring_dropped) = system.ring();
            echo.mic_backlog = audio.len() * block.len();
            if trace.is_some() && echo.trace.is_none() {
                echo.trace = Some(Default::default());
            }
            let block = echo.process(block, bypass);
            gentle_total += echo.gentle.len() as u64;
            recent_gentle.append(&mut echo.gentle);
            if recent_gentle.len() > GENTLE_KEEP {
                recent_gentle.drain(..recent_gentle.len() - GENTLE_KEEP);
            }
            if let (Some(t), Some(e)) = (trace.as_mut(), echo.trace.as_mut()) {
                trace_total += e.0.len() as u64;
                t.0.append(&mut e.0);
                t.1.append(&mut e.1);
                if t.0.len() > BIO_KEEP {
                    let n = t.0.len() - BIO_KEEP;
                    t.0.drain(..n);
                    t.1.drain(..n);
                }
            }
            self.stats.echo(echo.state, echo.erle());
            *self.stats.tap.lock().unwrap() = system.label(headset);
            if block.is_empty() {
                continue;
            }
            let forced = self.open_space.load(Relaxed);
            // bruit ambiant : seulement au repos (traitement de la voix coupé, Alfred muet)
            if talking || active {
                ambient.pause();
            } else if ambient.feed(&block, RATE) && !forced {
                let dba = ambient.last_dba.unwrap_or_default();
                tracing::info!(dba = format!("{dba:.0}"), "bruit ambiant continu depuis 5 min");
                let _ = out.send(Heard::Noisy { dba });
            }
            if ambient.windows != windows_seen {
                windows_seen = ambient.windows;
                if let Some(dba) = ambient.last_dba {
                    shield.noise(dba, std::time::Instant::now());
                }
            }
            let mode = shield.mode(forced, std::time::Instant::now());
            *self.stats.shield.lock().unwrap() = mode.label();
            let enrolled = self.voice_id.read().unwrap().is_some();
            // open space sans empreinte : un collègue pourrait couper Alfred ; interruption au casque seulement
            let locked = forced && !enrolled && !headset;
            let barge_in = !locked && (self.barge_in.load(Relaxed) || crate::audio::echo_cancelled() || headset);
            // verrou biométrique (empreinte apprise ou open space, sans casque) : 1 s de voix de Monsieur (seuil
            // relevé), ou « Alfred » dit par lui
            let strict = (enrolled || forced) && !headset;
            let confirm = confirm_of(strict);
            gate.set_strict(strict);
            if talking && !barge_in {
                seg.reset(); // sans annulation d'écho ni casque, Alfred s'entendrait lui-même
                continue;
            }
            // bouclier allumé : seule la voix de Monsieur va vers la détection de voix, « Alfred » et la
            // transcription ; le son brut reste pour l'empreinte du locuteur
            let sample = self.voice_id.read().unwrap().as_ref().map(|v| v.sample_pcm()).filter(|p| p.len() >= 3 * RATE as usize);
            if lexq.sample.as_ref().map(|s| s.len()) != sample.as_ref().map(Vec::len) {
                lexq.sample = sample.clone().map(Arc::new);
            }
            isolation.update(mode.on(), sample, &self.stats);
            let fed = if active { isolation.feed(block, &self.stats) } else { Some(isolation.idle(block)) };
            let Some((block, raw)) = fed else { continue };
            if block.is_empty() {
                continue;
            }
            recent_raw.extend_from_slice(&raw);
            raw_total += raw.len() as u64;
            if recent_raw.len() > BIO_KEEP {
                recent_raw.drain(..recent_raw.len() - BIO_KEEP);
            }
            seg.push_raw(&raw);
            seg.vad_raw = !active;
            seg.set_patience(if active { PATIENCE } else { END_SILENCE });
            let wake_word = self.wake_word.load(Relaxed);
            // avis de Parakeet rendu par sa tâche (jamais attendu ici)
            if let Some((p, done)) = lexq.poll() {
                use crate::fusion::Verdict;
                if let Some(e) = done.loaded {
                    *self.stt.lock().unwrap() = Some(e);
                }
                let mut i = p.inputs;
                i.lexical = Some(done.lexical);
                let v = crate::fusion::decide(&i);
                tracing::info!(ms = done.ms, fenetre_s = format!("{:.2}", done.secs), avis = ?done.lexical, "mot « Alfred » : avis de la transcription");
                self.note_wake(&i, v, Some((&done.text, done.input)));
                let current = p.phrase == phrase_no && p.held.is_none();
                if current {
                    peak.answered(matches!(v, Verdict::Wake(_)));
                }
                // voix et mot forts pendant que le Mac joue : un refus de Parakeet sur le mot seul n'est pas définitif
                let retry = !p.second && crate::fusion::second_chance(&i);
                match (v, p.held) {
                    // phrase déjà close : la phrase entière part aussitôt
                    (Verdict::Reject, Some(h)) if retry => {
                        let heard = gentle_phrase(&recent_gentle, gentle_total, raw_total, h.end, &h.rec);
                        let pcm = heard[..heard.len().min(SECOND_SPAN)].to_vec();
                        lexq.submit_second(p.phrase, p.inputs, pcm, Some(h), self.engine_now(), self.stt_load.clone());
                    }
                    // phrase encore ouverte : la phrase entière partira à sa fin
                    (Verdict::Reject, None) if retry && current => second = Some(p.inputs),
                    (Verdict::Wake(why), Some(h)) => {
                        last_use = std::time::Instant::now();
                        let mut fresh = crate::transcript::Incremental::default();
                        self.deliver(&out, h.rec, &mut fresh, why, h.ended, h.pause).await;
                    }
                    (Verdict::Wake(why), None) if current && woke.is_none() && !active => {
                        if let Some(sp) = spotter.as_mut() {
                            sp.accept();
                        }
                        woke = Some((std::time::Instant::now(), why));
                        trim_to_word(&mut seg);
                        transcript.reset();
                    }
                    (Verdict::Reject, _) if i.bio.zip(i.bio_threshold).is_some_and(|(b, t)| b < t) => shield.stranger(std::time::Instant::now()),
                    _ => {}
                }
            }
            // décision de fin de phrase rendue par sa tâche (jamais attendue)
            if end_job.as_ref().is_some_and(|j| j.handle.is_finished()) {
                use crate::fusion::Verdict;
                let job = end_job.take().unwrap();
                if let Ok((dtw, check)) = job.handle.await {
                    let (verdict, inputs) = self.wake_decision(dtw, job.cancelling, true, check.map(|c| c.1));
                    if inputs.bio.zip(inputs.bio_threshold).is_some_and(|(b, t)| b < t) {
                        shield.stranger(std::time::Instant::now());
                    }
                    match verdict {
                        Verdict::Wake(why) => {
                            last_use = std::time::Instant::now();
                            let mut fresh = crate::transcript::Incremental::default();
                            self.deliver(&out, job.held.rec, &mut fresh, why, job.held.ended, job.held.pause).await;
                        }
                        Verdict::NeedTranscript => lexq.submit(job.phrase, inputs, job.head, Some(job.held), self.engine_now(), self.stt_load.clone(), job.debug),
                        Verdict::Reject => {}
                    }
                }
            }
            // réveil en flux (toutes les 80 ms) : le mot propose, la voix et le mot décident ensemble
            match spotter.as_mut() {
                Some(sp) if !active && !talking && wake_word && woke.is_none() => {
                    use crate::fusion::Verdict;
                    let cancelling = echo.cancelling();
                    let ceiling = crate::fusion::dtw_ceiling(cancelling).max(self.kws.as_ref().map_or(0.0, |d| d.threshold(cancelling)));
                    let now = std::time::Instant::now();
                    let mut decided = None;
                    // le son brut (après annulation d'écho, avant VoxLock) : l'extraction de voix ne déforme pas le mot
                    // seule une phrase ouverte par le détecteur de voix (parole après annulation d'écho) propose des
                    // candidats : la vidéo seule ne réveille ni l'empreinte ni Parakeet
                    // et un son nettement audible après annulation (plancher absolu, au-dessus du silence normal du
                    // micro) : un reste d'écho de vidéo à 0,0015 n'est jamais une phrase de Monsieur
                    let speaking = !seg.current().is_empty() && audible(&recent_raw);
                    // candidat à juger : (mot, voix, position) ; la voix vient du cache ou d'une empreinte terminée
                    let mut ready: Option<(f32, Option<Bio>, u64)> = None;
                    // le mot est écouté sur la sortie **douce** de l'annuleur (même instant que `raw`) : la sévère hache
                    // les consonnes d'« Alfred » quand Monsieur parle par-dessus la vidéo ; la phrase, elle, reste
                    // ouverte par le détecteur de voix sur la sortie sévère (la vidéo seule n'en ouvre jamais)
                    let soft = aligned(&recent_gentle, gentle_total, raw_total, raw_total, raw.len());
                    sp.set_playing(cancelling);
                    if let Some(score) = sp.feed(&soft, ceiling).filter(|_| speaking) {
                        alfred = Some((now, alfred.filter(|(t, _)| t.elapsed() < Duration::from_secs(2)).map_or(score, |(_, s)| s.min(score))));
                        // voie rapide (sans Parakeet) à chaque meilleur pas : la voix et le mot suffisent-ils ? Un
                        // candidat « en attente de la transcription » devient le pic de la phrase (voix la plus haute,
                        // mot le plus proche) ; un calcul plus bas ne le remplace jamais
                        if !peak.sent && peak.peak().is_none_or(|p| p.inputs.dtw.is_none_or(|d| score < d)) {
                            match (cached_bio(bio_cache), bio_job.as_mut()) {
                                (Some(b), _) => ready = Some((score, Some(b), raw_total)),
                                // empreinte en cours : le mot le plus proche l'attend
                                (None, Some(job)) => {
                                    if score < job.1 {
                                        (job.1, job.2) = (score, raw_total);
                                    }
                                }
                                (None, None) => match self.bio_spawn(&aligned(&recent_gentle, gentle_total, raw_total, raw_total, crate::speaker::WINDOW_SAMPLES)) {
                                    Some(h) => bio_job = Some((h, score, raw_total)),
                                    None => ready = Some((score, None, raw_total)),
                                },
                            }
                        }
                    }
                    // empreinte terminée (jamais attendue) : le mot en attente est jugé avec elle
                    if ready.is_none() && bio_job.as_ref().is_some_and(|j| j.0.is_finished()) {
                        let (h, score, at) = bio_job.take().unwrap();
                        let bio = h.await.ok().flatten();
                        bio_cache = bio.map(|b| (now, b));
                        if !peak.sent && peak.peak().is_none_or(|p| p.inputs.dtw.is_none_or(|d| score < d)) {
                            ready = Some((score, bio, at));
                        }
                    }
                    if let Some((score, bio, at)) = ready {
                        let (verdict, inputs) = self.wake_decision(Some(score), cancelling, false, bio);
                        peak.note(&inputs, verdict, at);
                        match verdict {
                            Verdict::Wake(_) => decided = Some((verdict, inputs)),
                            Verdict::Reject if peak.peak().is_none() => decided = Some((verdict, inputs)),
                            _ => {}
                        }
                    }
                    // fenêtre du mot complète (0,4 s après le meilleur pas) : le pic, avec sa voix, et sa fenêtre de
                    // 1,7 s centrée sur le mot partent à Parakeet, sur sa tâche
                    if decided.is_none()
                        && !peak.sent
                        && let Some(p) = peak.peak()
                        && let Some(window) = word_window(&recent_gentle, raw_total, p.end)
                    {
                        peak.sent = true;
                        let debug = trace.as_ref().map(|t| debug_clip(t, trace_total, raw_total, p.end + WORD_MARGIN as u64, window.len()));
                        lexq.submit(phrase_no, p.inputs, window, None, self.engine_now(), self.stt_load.clone(), debug);
                    }
                    match decided {
                        Some((Verdict::Wake(why), _)) => {
                            peak.reset();
                            sp.accept();
                            woke = Some((now, why));
                            trim_to_word(&mut seg);
                            transcript.reset();
                        }
                        Some((Verdict::Reject, inputs)) if inputs.bio.zip(inputs.bio_threshold).is_some_and(|(b, t)| b < t) => shield.stranger(now),
                        _ => {}
                    }
                }
                Some(sp) if active || talking || !wake_word => {
                    sp.reset();
                    peak.reset();
                    if let Some((h, ..)) = bio_job.take() {
                        h.abort();
                    }
                }
                _ => {}
            }
            let pushed = seg.push(&block);
            gate.feed(&block, !seg.current().is_empty());
            match pushed {
                Seg::Started => {
                    phrase_no += 1;
                    peak.reset();
                    // empreinte d'un mot de la phrase précédente : oubliée
                    if let Some((h, ..)) = bio_job.take() {
                        h.abort();
                    }
                    second = None;
                    if let Some(sp) = spotter.as_mut() {
                        sp.take_best(); // meilleure distance comptée à partir de cette phrase
                    }
                    barging = talking;
                    stranger = false;
                    // réveil d'une phrase précédente : oublié (celui du mot qui ouvre cette phrase reste)
                    if woke.is_some_and(|(t, _)| t.elapsed() > Duration::from_secs(1)) {
                        woke = None;
                    }
                    transcript.reset();
                }
                Seg::Pause(so_far) => {
                    // morceau clos à la pause : décodé en fond, une seule fois (conversation, écoute sans mot
                    // d'appel, ou réveil accordé)
                    if !self.scribe.load(Relaxed)
                        && !barging
                        && (active || !wake_word || woke.is_some())
                        && let Some(engine) = self.stt().await
                    {
                        transcript.commit(&engine, &so_far, so_far.len());
                    }
                }
                Seg::Done(rec) if barging && rec.len() < confirm => {
                    // parole brève pendant qu'Alfred parlait : un « stop », « chut », « arrête » le fait taire, dit par
                    // Monsieur (empreinte) ; sous verrou biométrique, seul « Alfred » dit par lui (« Alfred, stop »).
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
                    transcript.reset();
                    tracing::info!("phrase d'une autre voix pendant qu'Alfred parlait : ignorée");
                }
                Seg::Done(rec) => {
                    barging = false;
                    last_use = std::time::Instant::now();
                    let pause = Duration::from_secs_f32(seg.silence().min(rec.len()) as f32 / RATE as f32);
                    let ended = std::time::Instant::now().checked_sub(pause).unwrap_or_else(std::time::Instant::now);
                    let secs = rec.len() as f32 / RATE as f32;
                    tracing::info!(parole_s = format!("{secs:.1}"), conversation = active, "minutage : fin de parole");
                    if !active && let Some(best) = spotter.as_mut().and_then(|s| s.take_best()) {
                        // la vraie distance du mot sur cette phrase (pendant une vidéo surtout), jamais ce qui a été dit
                        tracing::info!(mot = format!("{best:.3}"), mac_joue = echo.cancelling(), "mot « Alfred » : meilleure distance en flux sur la phrase");
                    }
                    let woke_now = woke.take();
                    let candidate = alfred.take().filter(|(t, _)| t.elapsed().as_secs_f32() < secs + 1.0).map(|(_, s)| s);
                    if active || !wake_word {
                        // chaque phrase, pas seulement le mot « Alfred » : la voix d'un collègue est ignorée en silence
                        // (la conversation reste ouverte). L'empreinte tourne pendant la fin de la transcription.
                        let steps = seg.steps().to_vec();
                        let raw = voice_of(&seg, &rec).to_vec();
                        if self.scribe.load(Relaxed) {
                            transcript.reset();
                            if self.is_monsieur(&raw, &steps, "phrase", false).await {
                                self.send(&out, Heard::Audio { pcm: rec, wake: !active }, ended, pause);
                            } else {
                                shield.stranger(std::time::Instant::now());
                                tracing::info!("phrase d'une autre voix : ignorée");
                            }
                            continue;
                        }
                        let (said, mine) = tokio::join!(self.finish(&mut transcript, &rec), self.is_monsieur(&raw, &steps, "phrase", false));
                        if !mine {
                            shield.stranger(std::time::Instant::now());
                            tracing::info!("phrase d'une autre voix : ignorée");
                            continue;
                        }
                        if !said.trim().is_empty() {
                            self.send(&out, Heard::Utterance { text: said, wake: !active }, ended, pause);
                        }
                        continue;
                    }
                    if secs > MAX_SEGMENT {
                        transcript.reset();
                        continue;
                    }
                    // réveil déjà accordé en flux, sinon décision sur la phrase entière (mot, voix, puis Parakeet sur
                    // sa tâche : la phrase attend son avis sans bloquer le micro)
                    let why = match woke_now {
                        Some((_, why)) => Some(why),
                        // le pic de la phrase est déjà chez Parakeet : la phrase attend son avis
                        None if lexq.waiting_for(phrase_no) => {
                            lexq.hold(phrase_no, Held { rec, ended, pause, end: raw_total });
                            transcript.reset();
                            continue;
                        }
                        // pic gardé mais pas encore envoyé (fenêtre pas complète) : lui, sa voix et sa fenêtre, jamais
                        // un nouveau calcul sur la fin de la phrase
                        None if let Some(p) = peak.peak() => {
                            let i = peak.at_end(crate::fusion::WakeInputs { speech: true, ..p.inputs });
                            let (window, window_end) = match word_window(&recent_gentle, raw_total, p.end) {
                                Some(w) => (w, p.end + WORD_MARGIN as u64),
                                None => (aligned(&recent_gentle, gentle_total, raw_total, raw_total, WORD_SPAN + 2 * WORD_MARGIN), raw_total),
                            };
                            let v = crate::fusion::decide(&i);
                            self.note_wake(&i, v, None);
                            peak.reset();
                            match v {
                                crate::fusion::Verdict::Wake(why) => Some(why),
                                crate::fusion::Verdict::NeedTranscript => {
                                    let debug = trace.as_ref().map(|t| debug_clip(t, trace_total, raw_total, window_end, window.len()));
                                    lexq.submit(phrase_no, i, window, Some(Held { rec, ended, pause, end: raw_total }), self.engine_now(), self.stt_load.clone(), debug);
                                    transcript.reset();
                                    continue;
                                }
                                crate::fusion::Verdict::Reject => None,
                            }
                        }
                        // Parakeet a refusé le mot, mais la voix et le mot étaient forts, Mac qui joue : seconde écoute
                        // sur la phrase entière (elle seule peut encore réveiller, si Parakeet entend « Alfred »)
                        None if let Some(i) = second.take() => {
                            let heard = gentle_phrase(&recent_gentle, gentle_total, raw_total, raw_total, voice_of(&seg, &rec));
                            let pcm = heard[..heard.len().min(SECOND_SPAN)].to_vec();
                            lexq.submit_second(phrase_no, i, pcm, Some(Held { rec, ended, pause, end: raw_total }), self.engine_now(), self.stt_load.clone());
                            transcript.reset();
                            continue;
                        }
                        // Parakeet a déjà refusé le pic de cette phrase
                        None if peak.judged => None,
                        None => {
                            // le mot sur le son brut de la phrase (après annulation d'écho, avant VoxLock) ; la voix et
                            // Parakeet sur sa sortie douce. Le tout sur une tâche : la boucle du micro ne l'attend pas
                            let heard = voice_of(&seg, &rec).to_vec();
                            let soft = gentle_phrase(&recent_gentle, gentle_total, raw_total, raw_total, &heard);
                            let dtw_task = match (candidate, self.kws.clone()) {
                                (Some(s), _) => Err(Some(s)),
                                (None, Some(det)) => {
                                    let pcm = heard.clone();
                                    Ok(tokio::task::spawn_blocking(move || det.score(&pcm)))
                                }
                                (None, None) => Err(None),
                            };
                            let voice = self.voice_task(&soft, seg.steps(), "mot", false);
                            let handle = tokio::spawn(async move {
                                let dtw = match dtw_task {
                                    Ok(t) => Some(t.await.unwrap_or(f32::INFINITY)),
                                    Err(s) => s,
                                };
                                (dtw, voice.await)
                            });
                            let head = soft[..soft.len().min(HEAD)].to_vec();
                            // début de la phrase : elle finit à `raw_total`
                            let head_end = raw_total.saturating_sub((soft.len() - head.len()) as u64);
                            let debug = trace.as_ref().map(|t| debug_clip(t, trace_total, raw_total, head_end, head.len()));
                            if let Some(old) = end_job.replace(EndJob { handle, phrase: phrase_no, cancelling: echo.cancelling(), head, debug, held: Held { rec, ended, pause, end: raw_total } }) {
                                old.handle.abort();
                            }
                            transcript.reset();
                            continue;
                        }
                    };
                    let Some(why) = why else {
                        transcript.reset();
                        continue;
                    };
                    self.deliver(&out, rec, &mut transcript, why, ended, pause).await;
                }
                Seg::None => {}
            }
            // interruption : assez de parole continue, et proche du micro (12 dB au-dessus du bruit de fond)
            if barging && seg.current().len() >= confirm && gate.loud() {
                barging = false;
                // avec l'empreinte : seule la voix de Monsieur coupe Alfred (pas un collègue)
                if self.speaker.pending_secs() > 0.05 && !self.is_monsieur(voice_of(&seg, seg.current()), seg.steps(), "interruption", strict).await {
                    stranger = true;
                    shield.stranger(std::time::Instant::now());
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

    /// La sortie douce sort de l'annuleur avant l'extraction de voix (décalage de 2 560 échantillons après une
    /// conversation) : la phrase retrouvée est bien la même, sinon la phrase elle-même.
    #[test]
    fn gentle_output_is_found_at_the_same_place_as_the_raw_sound() {
        let gentle: Vec<f32> = (0..10_000).map(|i| i as f32).collect();
        let lag = 2_560u64;
        let (gentle_total, raw_total) = (10_000u64, 10_000 - lag);
        // son brut de position p = sortie douce de position p + lag
        let rec: Vec<f32> = (0..1_000).map(|i| -(i as f32)).collect();
        let soft = super::gentle_phrase(&gentle, gentle_total, raw_total, raw_total, &rec);
        assert_eq!(soft.len(), 1_000);
        assert_eq!(soft[0], (raw_total - 1_000 + lag) as f32);
        assert_eq!(*soft.last().unwrap(), (raw_total - 1 + lag) as f32);
        // phrase plus longue que la sortie douce gardée : la phrase elle-même
        let long = vec![0.5f32; 20_000];
        assert_eq!(super::gentle_phrase(&gentle, gentle_total, raw_total, raw_total, &long), long);
        // fenêtre du mot : la sortie douce finit à la position `raw_total` du son brut
        assert_eq!(super::aligned(&gentle, gentle_total, raw_total, raw_total - 100, 10)[9], (raw_total - 101 + lag) as f32);
    }

    use super::*;

    /// Reste d'écho d'une vidéo (0,0015 RMS) : jamais de la parole ; la voix de Monsieur après annulation (0,006) :
    /// oui.
    #[test]
    fn echo_residue_is_never_speech() {
        let tone = |rms: f32| -> Vec<f32> { (0..RATE as usize).map(|i| (i as f32 * 0.05).sin() * rms * std::f32::consts::SQRT_2).collect() };
        assert!(!audible(&tone(0.0015)));
        assert!(!audible(&tone(0.0005)));
        assert!(audible(&tone(0.006)));
        assert!(!audible(&[]));
    }

    #[test]
    fn voice_score_expires_strictly() {
        let now = std::time::Instant::now();
        assert_eq!(cached_bio(Some((now, (7.6, 2.01, true)))), Some((7.6, 2.01, true)));
        assert_eq!(cached_bio(Some((now, (1.23, 2.01, true)))), Some((1.23, 2.01, true)));
        let old = now.checked_sub(BIO_REUSE + Duration::from_millis(1)).unwrap();
        assert_eq!(cached_bio(Some((old, (7.6, 2.01, true)))), None, "expire 250 ms après le calcul");
        assert_eq!(cached_bio(Some((old, (1.23, 2.01, true)))), None);
    }

    #[test]
    fn parakeet_hears_the_whole_word_with_margins() {
        // 4 s gardées, de 10 s à 14 s d'écoute ; meilleur pas DTW à 13,5 s
        let rate = RATE as u64;
        let recent: Vec<f32> = (0..4 * RATE as usize).map(|i| i as f32).collect();
        let end = 13 * rate + rate / 2;
        assert!(word_window(&recent, end + rate / 5, end).is_none(), "attend 0,4 s de son après le pas");
        let w = word_window(&recent, 14 * rate, end).unwrap();
        assert_eq!(w.len(), WORD_SPAN + 2 * WORD_MARGIN);
        assert_eq!(*w.last().unwrap() as u64 + 1, end - 10 * rate + WORD_MARGIN as u64);
        assert_eq!(w[0] as u64, end - 10 * rate - (WORD_SPAN + WORD_MARGIN) as u64);
        // début déjà sorti du son gardé
        assert!(word_window(&recent, 14 * rate, 10 * rate + rate / 2).is_none());
    }

    #[test]
    fn a_silent_analysis_means_the_minimal_pause_has_passed() {
        // Silero juge sur ses 224 dernières ms : une analyse silencieuse couvre déjà la pause minimale
        assert!(VAD_FRAME * PAUSE_FRAMES >= samples(MIN_PAUSE));
        assert_eq!(VAD_STEP * 1000 / RATE as usize, 160, "une analyse (et un avis de Smart Turn en pause) toutes les 160 ms");
        const { assert!(COMPLETE_PROB >= 0.70 && STRICT_BARGE_SPEECH >= 1.0) };
    }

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
        // 0,5 s de voix proche : assez sans verrou biométrique, pas avec
        for _ in 0..5 {
            assert!(!g.feed(&block(0.2), true));
        }
        for _ in 0..4 {
            assert!(!g.feed(&block(0.2), true));
        }
        assert!(g.feed(&block(0.2), true), "1 s de voix proche : interruption");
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
