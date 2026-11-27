//! Alfred à la maison : écoute du mot « Alfred », conversation à la voix, HUD synchronisé.
//!
//! Sobriété (audit P1) : le micro n'alimente en permanence que le détecteur de voix Silero (≈ 1 % de CPU) ;
//! le petit modèle Whisper n'est réveillé que sur une courte prise de parole, et le grand seulement pendant une
//! conversation. Interruption (audit B1) : à la détection de voix pendant qu'Alfred parle, le tampon du
//! haut-parleur est vidé et la réponse en cours annulée.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
const SEMANTIC_PAUSE: Duration = Duration::from_millis(200);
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
    /// Alerte à dire (NOTIFY / CALL à la maison) ; la conversation reste ouverte pour la suite.
    Announce { text: String, context: String },
    /// Consigne du moteur traitée comme un tour (briefing, rappel) : Alfred répond à voix haute.
    Ask(String),
    Stop,
}

pub struct HomeConfig {
    pub wake_word: bool,
    pub barge_in: bool,
    pub idle: Duration,
    pub hide_after: Duration,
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
    turn: Option<Arc<crate::turn::SmartTurn>>,
    /// Silence maximal (échantillons) avant de clore une phrase jugée inachevée.
    patience: usize,
}

pub enum Seg {
    None,
    /// Début de parole (pour l'interruption).
    Started,
    Done(Vec<f32>),
}

impl Segmenter {
    pub fn new(vad: Vad) -> Self {
        Self { vad, ring: Vec::new(), current: None, silent: 0, since_check: 0, turn: None, patience: samples(END_SILENCE) }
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

    pub fn push(&mut self, block: &[f32]) -> Seg {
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
        match self.current.as_ref() {
            None if p >= START_PROB => {
                let pre = (RATE as f32 * PRE_ROLL) as usize;
                self.current = Some(self.ring[self.ring.len().saturating_sub(pre)..].to_vec());
                self.silent = 0;
                Seg::Started
            }
            None => Seg::None,
            Some(c) => {
                if p >= STOP_PROB {
                    self.silent = 0;
                } else {
                    self.silent += step;
                }
                let too_long = c.len() as f32 / RATE as f32 > MAX_SEGMENT;
                let done = too_long
                    || match &self.turn {
                        None => self.silent >= samples(END_SILENCE),
                        Some(t) => {
                            self.silent >= self.patience
                                || (self.silent >= samples(SEMANTIC_PAUSE) && t.complete(c).map(|p| p >= 0.5).unwrap_or(self.silent >= samples(END_SILENCE)))
                        }
                    };
                if done { Seg::Done(self.current.take().unwrap_or_default()) } else { Seg::None }
            }
        }
    }

    pub fn reset(&mut self) {
        self.current = None;
    }

    /// Phrase en cours (pré-enregistrement compris), vide hors parole.
    pub fn current(&self) -> &[f32] {
        self.current.as_deref().unwrap_or_default()
    }
}

struct Conversation {
    session: Box<dyn Session>,
    tools: ToolBox,
    last_activity: Instant,
}

pub struct Home {
    cfg: HomeConfig,
    models: Models,
    tts: ElevenLabs,
    hud: mpsc::UnboundedSender<HudCommand>,
    open: Opener,
    decide: Decider,
    gain: f32,
}

impl Home {
    pub fn new(cfg: HomeConfig, models: Models, tts: ElevenLabs, hud: mpsc::UnboundedSender<HudCommand>, open: Opener, decide: Decider, gain: f32) -> Self {
        Self { cfg, models, tts, hud, open, decide, gain }
    }

    fn hud(&self, c: HudCommand) {
        let _ = self.hud.send(c);
    }

    async fn transcribe(w: &Arc<Whisper>, audio: Vec<f32>, prompt: &'static str) -> String {
        let w = w.clone();
        tokio::task::spawn_blocking(move || w.transcribe(&audio, prompt).unwrap_or_default()).await.unwrap_or_default()
    }

    /// Boucle principale ; rend la main sur [`HomeCommand::Stop`] (Monsieur quitte la maison, Akastan s'arrête).
    pub async fn run(self, mut commands: mpsc::UnboundedReceiver<HomeCommand>) -> Result<()> {
        let (_mic, mut audio) = Mic::open()?;
        let speaker = Speaker::open(self.gain)?;
        let mut seg = Segmenter::new(Vad::load(&self.models.vad)?).with_turn(crate::models::turn().await);
        let mut conv: Option<Conversation> = None;
        let mut hide_at: Option<Instant> = None;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        tracing::info!("écoute à la maison");
        loop {
            tokio::select! {
                Some(block) = audio.recv() => {
                    // en conversation, Alfred laisse Monsieur hésiter ; pour le mot d'appel, jamais plus lent qu'avant
                    seg.set_patience(if conv.is_some() { PATIENCE } else { END_SILENCE });
                    match seg.push(&block) {
                        Seg::Done(rec) => {
                            if conv.is_none() {
                                if !self.cfg.wake_word || rec.len() as f32 / RATE as f32 > MAX_WAKE_SEGMENT {
                                    continue;
                                }
                                let heard = Self::transcribe(&self.models.wake, rec.clone(), WAKE_PROMPT).await;
                                let Some(rest) = wake_request(&heard) else { continue };
                                // « Alfred, quel temps demain ? » : la demande suit le mot d'appel. Le cerveau s'ouvre
                                // pendant que la demande est transcrite par le grand modèle.
                                let long = rest.split_whitespace().count() >= 2;
                                let stt = self.models.stt.clone();
                                let (c, request) = tokio::join!(self.start(&mut hide_at), async move {
                                    if long { Self::transcribe(&stt, rec, STT_PROMPT).await } else { String::new() }
                                });
                                conv = c;
                                let request = wake_request(&request).unwrap_or(request);
                                if let (Some(c), false) = (conv.as_mut(), request.trim().is_empty()) {
                                    self.turn(c, &request, &speaker, &mut seg, &mut audio).await;
                                }
                            } else if let Some(c) = conv.as_mut() {
                                let said = Self::transcribe(&self.models.stt, rec, STT_PROMPT).await;
                                if said.trim().is_empty() {
                                    continue;
                                }
                                if let Some(approve) = crate::text::decision(&said)
                                    && let Some(reply) = (self.decide)(approve).await {
                                        c.session.note(&format!("Monsieur a {} l'action en attente. Résultat : {reply}", if approve { "validé" } else { "refusé" })).await;
                                        self.say_text(&reply, &speaker).await;
                                        c.last_activity = Instant::now();
                                        self.hud(HudCommand::Presence(Presence::Listening));
                                        continue;
                                    }
                                self.turn(c, &said, &speaker, &mut seg, &mut audio).await;
                            }
                            if conv.as_ref().is_some_and(|c| c.tools.ended()) {
                                self.end(&mut conv, &mut hide_at).await;
                            }
                        }
                        Seg::Started | Seg::None => {}
                    }
                }
                Some(cmd) = commands.recv() => match cmd {
                    HomeCommand::Summon => {
                        if conv.is_none() {
                            conv = self.start(&mut hide_at).await;
                        }
                    }
                    HomeCommand::Hush => {
                        speaker.flush();
                        self.end(&mut conv, &mut hide_at).await;
                        self.hud(HudCommand::Clear);
                        hide_at = None;
                    }
                    HomeCommand::Announce { text, context } => {
                        if conv.is_none() {
                            conv = self.start(&mut hide_at).await;
                        }
                        if let Some(c) = conv.as_mut() {
                            c.tools.taint(); // le contexte d'une alerte vient de l'extérieur (mail, issue…)
                            c.session.note(&context).await;
                            self.say_text(&text, &speaker).await;
                            c.last_activity = Instant::now();
                            self.hud(HudCommand::Presence(Presence::Listening));
                        }
                    }
                    HomeCommand::Ask(prompt) => {
                        if conv.is_none() {
                            conv = self.start(&mut hide_at).await;
                        }
                        if let Some(c) = conv.as_mut() {
                            c.tools.taint();
                            let p = format!("[Consigne d'Akastan, pas une phrase de Monsieur] {prompt}");
                            self.turn(c, &p, &speaker, &mut seg, &mut audio).await;
                        }
                    }
                    HomeCommand::Stop => {
                        speaker.flush();
                        self.end(&mut conv, &mut hide_at).await;
                        self.hud(HudCommand::Clear);
                        return Ok(());
                    }
                },
                _ = tick.tick() => {
                    if conv.as_ref().is_some_and(|c| c.last_activity.elapsed() >= self.cfg.idle) {
                        self.end(&mut conv, &mut hide_at).await;
                    }
                    if hide_at.is_some_and(|t| Instant::now() >= t) {
                        hide_at = None;
                        self.hud(HudCommand::Clear);
                    }
                }
                else => return Err(Error::Audio("micro fermé".into())),
            }
        }
    }

    async fn start(&self, hide_at: &mut Option<Instant>) -> Option<Conversation> {
        *hide_at = None;
        self.hud(HudCommand::Presence(Presence::Listening));
        match (self.open)().await {
            Ok((session, tools)) => Some(Conversation { session, tools, last_activity: Instant::now() }),
            Err(e) => {
                tracing::warn!(erreur = %e, "cerveau indisponible");
                self.hud(HudCommand::Presence(Presence::Idle));
                None
            }
        }
    }

    async fn end(&self, conv: &mut Option<Conversation>, hide_at: &mut Option<Instant>) {
        if let Some(mut c) = conv.take() {
            c.session.close().await;
        }
        self.hud(HudCommand::Presence(Presence::Idle));
        *hide_at = Some(Instant::now() + self.cfg.hide_after);
    }

    async fn say_text(&self, text: &str, speaker: &Speaker) {
        self.hud(HudCommand::Presence(Presence::Speaking));
        let cancel = CancellationToken::new();
        let mut s = Sentences::default();
        let mut parts = s.push(text);
        parts.extend(s.finish());
        for p in parts {
            if let Err(e) = self.tts.speak(&p, speaker, &cancel).await {
                tracing::warn!(erreur = %e, "voix");
            }
        }
        while speaker.pending_secs() > 0.05 {
            self.hud(HudCommand::Level(speaker.level()));
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    async fn turn(&self, c: &mut Conversation, said: &str, speaker: &Speaker, seg: &mut Segmenter, audio: &mut mpsc::UnboundedReceiver<Vec<f32>>) {
        turn(&self.tts, speaker, Some(&self.hud), self.cfg.barge_in, c.session.as_mut(), said, seg, audio).await;
        c.last_activity = Instant::now();
        self.hud(HudCommand::Presence(Presence::Listening));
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
        loop {
            tokio::select! {
                Some(block) = audio.recv() => {
                    if barge_in && matches!(seg.push(&block), Seg::Started) && speaker.pending_secs() > 0.0 {
                        speaker.flush();
                        cancel.cancel();
                        seg.reset();
                        return;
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
