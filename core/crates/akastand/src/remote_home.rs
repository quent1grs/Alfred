//! Conversation avec Monsieur sur l'appareil où il se trouve, tenue par le noyau.
//!
//! L'appareil écoute (« Alfred », fin de parole, transcription) et n'envoie que le **texte**. Ici : le cerveau, la
//! voix ElevenLabs encodée en Opus et renvoyée à l'appareil, le HUD, la fin de conversation. Une interruption
//! (Monsieur reprend la parole) coupe net la réponse en cours.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use akastan_brain::Session;
use akastan_brain::tools::ToolBox;
use akastan_core::hud::{HudCommand, Presence};
use akastan_link::proto::{ToClient, VOICE_RATE, VoiceFrame};
use akastan_voice::audio::AudioOut;
use akastan_voice::home::{HomeCommand, Opener};
use akastan_voice::text::{Sentences, decision, soft_decision, wake_request};
use akastan_voice::tts::ElevenLabs;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Vers l'appareil qui a la parole : messages de contrôle et paquets de voix.
#[derive(Debug)]
pub enum Out {
    Control(Box<ToClient>),
    Voice(Vec<u8>),
}

/// 20 ms à 24 kHz.
const FRAME: usize = 480;

/// Accusés de réception dits quand un outil prend du temps et qu'Alfred n'a encore rien dit : synthétisés une fois
/// avec la voix d'Alfred, gardés sur le disque, joués sans réseau. « Monsieur » une fois sur trois.
const ACKS: [&str; 3] = ["Un instant, Monsieur.", "Je regarde.", "Je m'en occupe."];
/// Un outil travaille depuis ceci et rien ne s'entend encore : « Un instant, Monsieur », sans attendre le cerveau.
const ACK_AFTER_MS: i64 = 350;
/// Écoute après une réponse simple ; après une question d'Alfred ou une carte de confirmation, celle du réglage
/// (25 s par défaut).
const SHORT_WINDOW: Duration = Duration::from_secs(7);
/// Monsieur parle (ou sa phrase est transcrite) : la conversation ne se ferme pas, au plus ceci après le début de sa
/// phrase (la plus longue phrase, 15 s, et sa transcription ; borne si la fin de phrase n'arrive jamais).
const HEARING_MAX: Duration = Duration::from_secs(20);

/// Fin de la conversation : fenêtre d'écoute passée, Alfred muet, et Monsieur ne parle pas (19/12, 11:25:44 : fermée
/// pendant sa phrase, 150 ms avant la fin de la transcription). `hearing` : depuis le début de sa phrase en cours.
fn should_close(quiet: Duration, window: Duration, pending_secs: f32, hearing: Option<Duration>) -> bool {
    quiet >= window && pending_secs <= 0.05 && !hearing.is_some_and(|h| h < HEARING_MAX)
}

/// Durée d'écoute après ce qu'Alfred vient de dire : longue s'il a posé une question (ou si une carte attend une
/// décision, ou s'il n'a encore rien dit : Monsieur l'a appelé), courte après une réponse simple.
fn listen_window(last_said: Option<&str>, confirm_visible: bool, long: Duration) -> Duration {
    let asked = last_said.is_none_or(|s| s.trim_end().trim_end_matches(['»', '"', ' ', '\u{a0}']).ends_with('?'));
    if asked || confirm_visible { long } else { SHORT_WINDOW.min(long) }
}

/// Son discret (≈ 140 ms, deux notes douces, 24 kHz) : Alfred a entendu et réfléchit.
fn earcon() -> Vec<f32> {
    let note = |hz: f32, ms: usize| {
        let n = 24 * ms;
        (0..n).map(move |i| {
            let t = i as f32 / 24_000.0;
            let fade = (i.min(n - i) as f32 / 240.0).min(1.0); // 10 ms d'attaque et de chute
            (t * hz * std::f32::consts::TAU).sin() * 0.06 * fade
        })
    };
    note(660.0, 60).chain(std::iter::repeat_n(0.0, 24 * 20)).chain(note(880.0, 60)).collect()
}

/// Le même son, plus grave et descendant : Alfred quitte l'écran.
fn earcon_close() -> Vec<f32> {
    let note = |hz: f32, ms: usize| {
        let n = 24 * ms;
        (0..n).map(move |i| {
            let t = i as f32 / 24_000.0;
            let fade = (i.min(n - i) as f32 / 240.0).min(1.0);
            (t * hz * std::f32::consts::TAU).sin() * 0.06 * fade
        })
    };
    note(587.3, 60).chain(std::iter::repeat_n(0.0, 24 * 20)).chain(note(440.0, 60)).collect()
}

/// Alfred est-il à l'écran (présence autre que [`Presence::Idle`]) ? Le son discret ne se joue qu'au passage :
/// caché → visible (apparition), visible → caché (départ, plus grave) ; jamais à chaque tour d'une conversation.
static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Son à jouer pour une nouvelle présence, selon l'état d'avant (`None` : pas de changement d'écran).
fn presence_sound(p: Presence) -> Option<Vec<f32>> {
    let visible = p != Presence::Idle;
    let was = SHOWN.swap(visible, std::sync::atomic::Ordering::Relaxed);
    match (was, visible) {
        (false, true) => Some(earcon()),
        (true, false) => Some(earcon_close()),
        _ => None,
    }
}
/// Rang de l'accusé de réception suivant (les phrases tournent).
static NEXT_ACK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Annonce d'alertes (voir `engine::Escalate`) : toujours concrète, une demi-phrase par alerte (« Conflit d'agenda
/// demain à 14 h avec votre dentiste »), jamais « un point mérite votre attention ». Plusieurs alertes arrivées
/// ensemble font une seule annonce.
/// Attente d'autres alertes avant d'annoncer.
const GATHER: Duration = Duration::from_millis(1500);
/// Une nouvelle alerte peu après une annonce : « Encore un point » plutôt que la phrase d'entrée.
const RECENT: Duration = Duration::from_secs(120);
/// Au-delà, les autres alertes sont comptées sans être détaillées (elles sont sur le HUD).
const SAID_MAX: usize = 3;

/// Phrase d'annonce : `alerts` (urgente ?, demi-phrase) ; `again` : une annonce vient d'être faite.
fn alert_phrase(alerts: &[(bool, String)], again: bool) -> String {
    const WORDS: [&str; 9] = ["Un", "Deux", "Trois", "Quatre", "Cinq", "Six", "Sept", "Huit", "Neuf"];
    let count = |n: usize| WORDS.get(n.wrapping_sub(1)).map_or(n.to_string(), |w| w.to_lowercase());
    let urgent = alerts.iter().any(|(u, _)| *u);
    let lead = match (urgent, again) {
        (true, _) => "Pardonnez-moi d'interrompre, Monsieur",
        (false, true) => "Encore une chose, Monsieur",
        (false, false) => "Monsieur",
    };
    let items: Vec<String> = alerts.iter().take(SAID_MAX).map(|(_, s)| lower_first(s.trim().trim_end_matches(['.', ' ']))).collect();
    let mut body = match items.as_slice() {
        [] => return String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} ; et {last}", init.join(" ; ")),
    };
    if alerts.len() > SAID_MAX {
        let more = alerts.len() - SAID_MAX;
        body.push_str(&format!(", plus {} autre{} à l'écran", count(more), if more > 1 { "s" } else { "" }));
    }
    format!("{lead} : {body}.")
}

/// Première lettre en minuscule, sauf sigle ou nom propre probable (deux majuscules de suite, « Claire »…).
pub(crate) fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match (c.next(), c.clone().next()) {
        (Some(f), Some(n)) if f.is_uppercase() && n.is_lowercase() && COMMON_START.iter().any(|w| s.starts_with(w)) => f.to_lowercase().chain(c).collect(),
        _ => s.to_string(),
    }
}
/// Débuts de phrase ordinaires, sûrs à mettre en minuscule après « Monsieur : ».
const COMMON_START: [&str; 14] = ["Conflit", "Votre", "Vos", "Le ", "La ", "Les ", "Un ", "Une ", "Découvert", "Rendez-vous", "Réponse", "Facture", "Trésorerie", "Accès"];

/// Capte la voix synthétisée au lieu de la jouer (mise en cache des accusés de réception).
#[derive(Default)]
struct Capture {
    samples: Mutex<Vec<f32>>,
    rate: std::sync::atomic::AtomicU32,
}

impl AudioOut for Capture {
    fn push(&self, samples: &[f32], rate: u32) {
        self.rate.store(rate, std::sync::atomic::Ordering::Relaxed);
        self.samples.lock().unwrap().extend_from_slice(samples);
    }
    fn flush(&self) {}
    fn pending_secs(&self) -> f32 {
        0.0
    }
    fn level(&self) -> f32 {
        0.0
    }
}

/// Fichier de cache d'une phrase (voix, modèle et texte) : fréquence (u32) puis échantillons f32, petit-boutistes.
fn ack_path(dir: &std::path::Path, voice: &str, model: &str, text: &str) -> std::path::PathBuf {
    let mut h: u64 = 0xcbf29ce484222325; // FNV-1a : stable d'une version de Rust à l'autre
    for b in format!("{voice}|{model}|{text}").bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    dir.join(format!("{h:016x}.pcm"))
}

fn read_ack(path: &std::path::Path) -> Option<(Vec<f32>, u32)> {
    let b = std::fs::read(path).ok()?;
    let rate = u32::from_le_bytes(b.get(..4)?.try_into().ok()?);
    let s: Vec<f32> = b[4..].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect();
    (rate > 0 && !s.is_empty()).then_some((s, rate))
}

/// Accusé de réception n° `i` : depuis le cache, sinon synthétisé (une fois) et rangé.
async fn ack(engine: &crate::engine::Engine, i: usize) -> Option<(Vec<f32>, u32, &'static str)> {
    let text = ACKS[i % ACKS.len()];
    let (voice, model) = {
        let s = engine.settings.read().await;
        (s.voice.elevenlabs_voice_id.clone(), s.voice.elevenlabs_model.clone())
    };
    let dir = engine.settings_path.parent()?.join("voix-cache");
    let path = ack_path(&dir, &voice, &model, text);
    if let Some((s, r)) = read_ack(&path) {
        return Some((s, r, text));
    }
    let tts = engine.tts().await.ok()?;
    let cap = Capture::default();
    tts.speak(text, &cap, &CancellationToken::new()).await.ok()?;
    let (s, r) = (std::mem::take(&mut *cap.samples.lock().unwrap()), cap.rate.load(std::sync::atomic::Ordering::Relaxed));
    if s.is_empty() || r == 0 {
        return None;
    }
    let mut bytes = r.to_le_bytes().to_vec();
    bytes.extend(s.iter().flat_map(|x| x.to_le_bytes()));
    let _ = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, bytes));
    Some((s, r, text))
}

struct VoiceState {
    target: Option<mpsc::UnboundedSender<Out>>,
    encoder: Option<opus::Encoder>,
    leftover: Vec<f32>,
    last_push: Instant,
    playback_end: Instant,
    generation: u32,
}

/// La voix d'Alfred, encodée en Opus et envoyée à l'appareil. L'attente de lecture est estimée à l'horloge.
pub struct RemoteVoice {
    st: Mutex<VoiceState>,
    /// Ce qu'Alfred a dit récemment : une « phrase de Monsieur » qui le reprend est l'écho de sa propre voix.
    said: Mutex<std::collections::VecDeque<(Instant, String)>>,
}

/// Durée pendant laquelle ce qu'Alfred a dit peut revenir en écho.
const ECHO_MEMORY: Duration = Duration::from_secs(60);

/// Mots significatifs d'une phrase (minuscules, sans accents ni ponctuation, trois lettres au moins).
fn words(t: &str) -> Vec<String> {
    akastan_voice::text::normalize(t).split(' ').filter(|w| w.chars().count() >= 3).map(String::from).collect()
}

impl RemoteVoice {
    pub fn new() -> Arc<Self> {
        let encoder = opus::Encoder::new(VOICE_RATE, opus::Channels::Mono, opus::Application::Voip).ok();
        if encoder.is_none() {
            tracing::warn!("encodeur Opus indisponible : pas de voix vers les appareils");
        }
        Arc::new(Self {
            st: Mutex::new(VoiceState { target: None, encoder, leftover: Vec::new(), last_push: Instant::now(), playback_end: Instant::now(), generation: 1 }),
            said: Mutex::new(std::collections::VecDeque::new()),
        })
    }

    /// La dernière phrase dite par Alfred depuis `since`.
    pub fn last_said(&self, since: Instant) -> Option<String> {
        self.said.lock().unwrap().back().filter(|(t, _)| *t >= since).map(|(_, s)| s.clone())
    }

    /// Note une phrase qu'Alfred va dire.
    pub fn remember(&self, sentence: &str) {
        let mut g = self.said.lock().unwrap();
        g.retain(|(t, _)| t.elapsed() < ECHO_MEMORY);
        g.push_back((Instant::now(), sentence.to_string()));
    }

    /// La phrase « entendue » reprend surtout des mots qu'Alfred vient de dire : c'est sa propre voix revenue par
    /// le micro (annulation d'écho imparfaite), pas Monsieur.
    pub fn echo_of(&self, heard: &str) -> bool {
        let heard = words(heard);
        if heard.len() < 2 {
            return false;
        }
        let g = self.said.lock().unwrap();
        let recent: std::collections::HashSet<String> = g.iter().filter(|(t, _)| t.elapsed() < ECHO_MEMORY).flat_map(|(_, s)| words(s)).collect();
        if recent.is_empty() {
            return false;
        }
        let shared = heard.iter().filter(|w| recent.contains(*w)).count();
        shared as f32 / heard.len() as f32 >= 0.7
    }

    /// Appareil qui reçoit la voix (et les états de conversation).
    pub fn set_target(&self, tx: Option<mpsc::UnboundedSender<Out>>) {
        self.st.lock().unwrap().target = tx;
    }

    pub fn control(&self, msg: ToClient) {
        if let Some(t) = &self.st.lock().unwrap().target {
            let _ = t.send(Out::Control(Box::new(msg)));
        }
    }

    /// Un son court envoyé d'un bloc, sans reste en attente (sons discrets d'apparition et de départ).
    fn push_whole(&self, samples: &[f32], rate: u32) {
        self.push(samples, rate);
        Self::send_frames(&mut self.st.lock().unwrap(), true);
    }

    fn send_frames(st: &mut VoiceState, pad: bool) {
        if pad && !st.leftover.is_empty() {
            st.leftover.resize(FRAME, 0.0);
        }
        while st.leftover.len() >= FRAME {
            let frame: Vec<f32> = st.leftover.drain(..FRAME).collect();
            let generation = st.generation;
            if let (Some(enc), Some(t)) = (st.encoder.as_mut(), st.target.as_ref()) {
                let mut out = [0u8; 1500];
                if let Ok(n) = enc.encode_float(&frame, &mut out) {
                    let _ = t.send(Out::Voice(VoiceFrame::encode(generation, &out[..n])));
                }
            }
        }
    }
}

impl AudioOut for RemoteVoice {
    fn push(&self, samples: &[f32], rate: u32) {
        let samples = if rate == VOICE_RATE { samples.to_vec() } else { akastan_voice::audio::resample(samples, rate, VOICE_RATE) };
        let mut st = self.st.lock().unwrap();
        let now = Instant::now();
        let dur = Duration::from_secs_f32(samples.len() as f32 / VOICE_RATE as f32);
        st.playback_end = st.playback_end.max(now) + dur;
        st.leftover.extend_from_slice(&samples);
        st.last_push = now;
        Self::send_frames(&mut st, false);
    }

    fn flush(&self) {
        let mut st = self.st.lock().unwrap();
        st.generation = st.generation.wrapping_add(1);
        st.leftover.clear();
        st.playback_end = Instant::now();
        let g = st.generation;
        if let Some(t) = &st.target {
            let _ = t.send(Out::Control(Box::new(ToClient::Flush { generation: g })));
        }
    }

    fn pending_secs(&self) -> f32 {
        let mut st = self.st.lock().unwrap();
        // fin de phrase : le reste (< 20 ms) part complété de silence
        if !st.leftover.is_empty() && st.last_push.elapsed() > Duration::from_millis(60) {
            Self::send_frames(&mut st, true);
        }
        st.playback_end.saturating_duration_since(Instant::now()).as_secs_f32()
    }

    fn level(&self) -> f32 {
        0.0 // l'appareil calcule le niveau de ce qu'il joue
    }
}

struct Conversation {
    session: Box<dyn Session>,
    tools: ToolBox,
    started: Instant,
    last_activity: Instant,
    /// Monsieur parle depuis ceci (sa phrase n'est pas encore arrivée ni écartée).
    hearing: Option<Instant>,
    /// Dernière alerte d'Alfred déjà rappelée à cette conversation (rang dans `Engine::recent_alerts`).
    alerts_seen: u64,
}

pub struct RemoteHome {
    pub voice: Arc<RemoteVoice>,
    pub hud: mpsc::UnboundedSender<HudCommand>,
    pub open: Opener,
    pub engine: Arc<crate::engine::Engine>,
    pub idle: Duration,
}

enum TurnEnd {
    Done,
    Interrupted,
    Hushed,
    /// Monsieur a repris la parole pendant le tour : la réponse est abandonnée, ce texte la remplace (sa phrase
    /// complétée s'il n'avait pas encore parlé, sinon sa nouvelle demande).
    Superseded(String),
}

impl RemoteHome {
    fn hud(&self, c: HudCommand) {
        if let HudCommand::Presence(p) = &c
            && let Some(pcm) = presence_sound(*p)
        {
            // envoyé en entier, la fin complétée de silence : un reste de moins de 20 ms partait plus tard (au
            // prochain `pending_secs`) et relançait le traitement de la voix de l'appareil après la fin de
            // conversation (le son de la vidéo rebaissait 3 s)
            self.voice.push_whole(&pcm, 24_000);
            tracing::info!(apparition = *p != Presence::Idle, "son discret d'Alfred");
        }
        let _ = self.hud.send(c);
    }

    fn conversation(&self, active: bool) {
        self.voice.control(ToClient::Conversation { active });
    }

    pub async fn run(self, mut rx: mpsc::UnboundedReceiver<HomeCommand>) {
        let mut conv: Option<Conversation> = None;
        let mut hide_at: Option<Instant> = None;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let mut queue: Vec<HomeCommand> = Vec::new();
        let mut last_alert: Option<Instant> = None;
        // accusés de réception prêts d'avance (trois courtes synthèses, une seule fois pour une voix donnée), en fond
        let engine = self.engine.clone();
        tokio::spawn(async move {
            for i in 0..ACKS.len() {
                let _ = ack(&engine, i).await;
            }
        });
        loop {
            let cmd = if let Some(c) = (!queue.is_empty()).then(|| queue.remove(0)) {
                c
            } else {
                tokio::select! {
                    c = rx.recv() => match c { Some(c) => c, None => return },
                    _ = tick.tick() => {
                        // fenêtre d'écoute selon ce qu'Alfred vient de dire (7 s, ou 25 s après une question)
                        let window = conv.as_ref().map(|c| listen_window(self.voice.last_said(c.started).as_deref(), self.engine.confirm_visible(), self.idle));
                        if conv.as_ref().zip(window).is_some_and(|(c, w)| should_close(c.last_activity.elapsed(), w, self.voice.pending_secs(), c.hearing.map(|t| t.elapsed()))) {
                            self.end(&mut conv, &mut hide_at).await;
                        }
                        if hide_at.is_some_and(|t| Instant::now() >= t) {
                            hide_at = None;
                            self.hud(HudCommand::ClearTransient); // ce qu'Alfred a demandé de garder reste
                        }
                        continue;
                    }
                }
            };
            match cmd {
                HomeCommand::Heard { text, wake } => {
                    // « Stop » : une connexion en attente ne reprendra pas
                    if akastan_voice::text::is_stop(&text) {
                        self.engine.cancel_connect();
                    }
                    let picked = Instant::now();
                    // Monsieur parle pendant que l'alarme sonne : il est réveillé, la sonnerie s'arrête (Alfred
                    // peut encore la reporter s'il le demande)
                    if self.engine.alarms.is_ringing().await && conv.is_some() {
                        self.engine.alarms.stop().await;
                        if let Some(c) = conv.as_mut() {
                            c.session.note("[Note d'Akastan] La sonnerie s'est arrêtée quand Monsieur a parlé ; s'il veut dormir encore, alarme__reporter.").await;
                        }
                    }
                    let said = if conv.is_none() {
                        if !wake {
                            continue; // hors conversation, seule une phrase commençant par « Alfred » compte
                        }
                        conv = self.start(&mut hide_at).await;
                        wake_request(&text).unwrap_or_default()
                    } else {
                        text
                    };
                    let Some(c) = conv.as_mut() else { continue };
                    c.hearing = None;
                    if said.trim().is_empty() {
                        continue;
                    }
                    if self.voice.echo_of(&said) {
                        tracing::info!("écho de la voix d'Alfred ignoré");
                        continue;
                    }
                    c.last_activity = Instant::now();
                    // aiguillage : l'heure, la date, un minuteur, sans le cerveau
                    let tz = self.engine.settings.read().await.tz();
                    if let Some(f) = crate::fastpath::answer(&said, chrono::Utc::now(), tz) {
                        let reply = match f {
                            crate::fastpath::Fast::Farewell(r) => {
                                // congé : deux mots, et la conversation se ferme (le cerveau n'est pas consulté)
                                self.say_text(&r).await;
                                self.end(&mut conv, &mut hide_at).await;
                                continue;
                            }
                            crate::fastpath::Fast::Say(r) => r,
                            crate::fastpath::Fast::Timer { minutes, said: r } => {
                                self.start_timer(minutes, tz).await;
                                r
                            }
                        };
                        // la voix part tout de suite ; la note au cerveau s'écrit pendant qu'Alfred parle (la session
                        // est empruntée par cette boucle, d'où `join!` plutôt qu'une tâche à part)
                        let note = format!("[Akastan a répondu directement à « {said} » : {reply}]");
                        tokio::join!(self.say_text(&reply), c.session.note(&note));
                        self.hud(HudCommand::Presence(Presence::Listening));
                        continue;
                    }
                    // accord, refus ou « plus tard » à voix haute : seulement quand une carte de confirmation est
                    // réellement à l'écran depuis 0,9 s, et seulement pour elle (jamais en arrière-plan)
                    if let Some(id) = self.engine.armed_confirm() {
                        let verdict = if akastan_voice::text::later(&said) { Some(None) } else { decision(&said).or_else(|| soft_decision(&said)).map(Some) };
                        if let Some(v) = verdict {
                            let reply = self.engine.decide_visible(&id, v).await;
                            let what = match v { Some(true) => "validé", Some(false) => "refusé", None => "remis à plus tard" };
                            c.session.note(&format!("Monsieur a {what} l'action proposée. Résultat : {reply}")).await;
                            self.say_text(&reply).await;
                            self.hud(HudCommand::Presence(Presence::Listening));
                            continue;
                        }
                    }
                    // alertes récentes d'Alfred : rappelées avant chaque demande (même dans une nouvelle conversation)
                    let t_alerts = Instant::now();
                    self.remind_alerts(c).await;
                    tracing::info!(ms = picked.elapsed().as_millis() as u64, alertes_ms = t_alerts.elapsed().as_millis() as u64, "minutage : phrase → début du tour");
                    match self.turn(c, &said, &mut rx, &mut queue, None).await {
                        TurnEnd::Hushed => self.end(&mut conv, &mut hide_at).await,
                        // une seule réponse, à la phrase entière (ou à la nouvelle demande)
                        TurnEnd::Superseded(next) => queue.insert(0, HomeCommand::Heard { text: next, wake: false }),
                        TurnEnd::Done | TurnEnd::Interrupted => {}
                    }
                    if conv.as_ref().is_some_and(|c| c.tools.ended()) {
                        self.end(&mut conv, &mut hide_at).await;
                    }
                }
                HomeCommand::Summon => {
                    if conv.is_none() {
                        conv = self.start(&mut hide_at).await;
                    }
                }
                HomeCommand::Hush => {
                    self.engine.cancel_connect();
                    self.voice.flush();
                    self.end(&mut conv, &mut hide_at).await;
                    self.hud(HudCommand::Clear);
                    hide_at = None;
                }
                HomeCommand::Interrupt => self.voice.flush(),
                HomeCommand::Hearing(on) => {
                    // phrase écartée (autre voix, rien de transcrit) : la fenêtre n'est pas rallongée, une voix
                    // étrangère ne garde pas la conversation ouverte
                    if let Some(c) = conv.as_mut() {
                        c.hearing = on.then(Instant::now);
                    }
                }
                HomeCommand::Say { text, note } => {
                    if let Some(c) = conv.as_mut() {
                        c.session.note(&note).await;
                        c.last_activity = Instant::now();
                    }
                    self.say_text(&text).await;
                    if conv.is_some() {
                        self.hud(HudCommand::Presence(Presence::Listening));
                    }
                }
                HomeCommand::Alert { urgent, summary } => {
                    // alertes arrivées ensemble : une seule annonce, concrète
                    let mut alerts = vec![(urgent, summary)];
                    let mut rest = Vec::new();
                    for q in queue.drain(..) {
                        match q {
                            HomeCommand::Alert { urgent, summary } => alerts.push((urgent, summary)),
                            other => rest.push(other),
                        }
                    }
                    queue = rest;
                    let until = tokio::time::Instant::now() + GATHER;
                    while let Ok(Some(m)) = tokio::time::timeout_at(until, rx.recv()).await {
                        match m {
                            HomeCommand::Alert { urgent, summary } => alerts.push((urgent, summary)),
                            other => queue.push(other),
                        }
                    }
                    let again = last_alert.is_some_and(|t: Instant| t.elapsed() < RECENT) && conv.is_some();
                    last_alert = Some(Instant::now());
                    if conv.is_none() {
                        conv = self.start(&mut hide_at).await;
                    }
                    if let Some(c) = conv.as_mut() {
                        // le contenu complet des alertes, avant de les dire (« Lequel ? » trouve sa réponse)
                        self.remind_alerts(c).await;
                        self.say_text(&alert_phrase(&alerts, again)).await;
                        c.last_activity = Instant::now();
                        self.hud(HudCommand::Presence(Presence::Listening));
                    }
                }
                HomeCommand::Announce { text, context } => {
                    if conv.is_none() {
                        conv = self.start(&mut hide_at).await;
                    }
                    if let Some(c) = conv.as_mut() {
                        c.tools.taint(); // un compte rendu cite l'extérieur
                        c.session.note(&context).await;
                        self.say_text(&text).await;
                        c.last_activity = Instant::now();
                        self.hud(HudCommand::Presence(Presence::Listening));
                    }
                }
                HomeCommand::Ring { text, context } => {
                    if conv.is_none() {
                        conv = self.start(&mut hide_at).await;
                    }
                    if let Some(c) = conv.as_mut() {
                        if !context.is_empty() {
                            c.session.note(&context).await;
                        }
                        self.voice.push(&crate::alarms::chime(), 24_000);
                        while self.voice.pending_secs() > 0.05 {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        self.say_text(&text).await;
                        c.last_activity = Instant::now();
                        self.hud(HudCommand::Presence(Presence::Listening));
                    }
                }
                HomeCommand::Act { text, speak } => {
                    if !speak {
                        if let Some(c) = conv.as_mut() {
                            c.session.note(&text).await;
                            c.last_activity = Instant::now();
                        }
                        continue;
                    }
                    if conv.is_none() {
                        conv = self.start(&mut hide_at).await;
                    }
                    if let Some(c) = conv.as_mut() {
                        c.last_activity = Instant::now();
                        match self.turn(c, &text, &mut rx, &mut queue, None).await {
                            TurnEnd::Hushed => self.end(&mut conv, &mut hide_at).await,
                            TurnEnd::Superseded(next) => queue.insert(0, HomeCommand::Heard { text: next, wake: false }),
                            _ => {}
                        }
                    }
                }
                HomeCommand::Ask(prompt) => {
                    if conv.is_none() {
                        conv = self.start(&mut hide_at).await;
                    }
                    if let Some(c) = conv.as_mut() {
                        c.tools.taint();
                        let p = format!("[Consigne d'Akastan, pas une phrase de Monsieur] {prompt}");
                        match self.turn(c, &p, &mut rx, &mut queue, None).await {
                            TurnEnd::Hushed => self.end(&mut conv, &mut hide_at).await,
                            TurnEnd::Superseded(next) => queue.insert(0, HomeCommand::Heard { text: next, wake: false }),
                            _ => {}
                        }
                    }
                }
                HomeCommand::AskQuiet { prompt, title } => {
                    if conv.is_none() {
                        conv = self.start(&mut hide_at).await;
                    }
                    if let Some(c) = conv.as_mut() {
                        c.tools.taint();
                        let p = format!("[Consigne d'Akastan, pas une phrase de Monsieur] {prompt} Monsieur est devant son écran : ta réponse sera affichée, pas dite.");
                        match self.turn(c, &p, &mut rx, &mut queue, Some(&title)).await {
                            TurnEnd::Hushed => self.end(&mut conv, &mut hide_at).await,
                            TurnEnd::Superseded(next) => queue.insert(0, HomeCommand::Heard { text: next, wake: false }),
                            _ => {}
                        }
                    }
                }
                HomeCommand::Stop => {
                    self.voice.flush();
                    self.end(&mut conv, &mut hide_at).await;
                    return;
                }
            }
        }
    }

    /// Minuteur : une alarme dans `minutes` (elle sonnera avec ses boutons), et un compte à rebours dans le HUD.
    async fn start_timer(&self, minutes: u32, tz: chrono_tz::Tz) {
        let due = chrono::Utc::now() + chrono::Duration::minutes(minutes as i64);
        let label = format!("Minuteur de {minutes} min");
        let payload = serde_json::json!({"texte": label, "heure": due.with_timezone(&tz).format("%H:%M").to_string(), "tous_les_jours": false, "actif": true, "minuteur": true});
        match self.engine.reminders.add("alarme", "minuteur", due, payload).await {
            Ok(id) => {
                self.engine.alarms.changed.notify_one();
                let msg = serde_json::json!({"version": "1.0", "createSurface": {"surfaceId": format!("minuteur-{}", &id[..8]), "hud": {"zone": "haut_droite", "duree": minutes * 60 + 5, "garder": true},
                    "components": [
                        {"id": "root", "component": "Column", "children": ["t", "c"]},
                        {"id": "t", "component": "Text", "text": "Minuteur", "variant": "label"},
                        {"id": "c", "component": "Countdown", "until": due.to_rfc3339(), "caption": format!("{minutes} min")}
                    ]}});
                if let Ok(m) = akastan_core::ui::UiMessage::from_a2ui(&msg) {
                    self.hud(HudCommand::Ui(m));
                }
            }
            Err(e) => tracing::warn!(erreur = %e, "minuteur"),
        }
    }

    async fn start(&self, hide_at: &mut Option<Instant>) -> Option<Conversation> {
        *hide_at = None;
        self.hud(HudCommand::Presence(Presence::Listening));
        self.conversation(true);
        match (self.open)().await {
            Ok((session, tools)) => {
                self.engine.ollama.calm.conversation(true); // Ollama attend la fin (voir `ollama::Calm`)
                // rappels et alarmes : montrés d'office seulement si l'un tombe dans les 3 heures ; sinon Alfred décide
                let tz = self.engine.settings.read().await.tz();
                let soon = self.engine.reminders.upcoming(&["rappel", "alarme"]).await.ok().and_then(|l| l.first().map(|x| x.due_at)).is_some_and(|d| d - chrono::Utc::now() < chrono::Duration::hours(3));
                // seulement la prochaine (Monsieur demande toutes les autres s'il le veut)
                if soon {
                    let next = self.engine.reminders.upcoming(&["rappel", "alarme"]).await.ok().and_then(|l| l.first().map(|x| x.id[..8].to_string()));
                    crate::engine::show_only(next.map(|i| vec![i]));
                }
                if soon && let Some(c) = crate::engine::reminders_card(&self.engine.reminders, tz).await {
                    self.hud(HudCommand::Show(c));
                }
                let mut session = session;
                // open space : des collègues autour ; à voix haute, le strict nécessaire
                if self.engine.settings.read().await.voice.open_space {
                    session.note("[Note d'Akastan] Mode open space : Monsieur est dans un bureau partagé. À voix haute, une phrase courte au plus ; le détail va sur le HUD.").await;
                }
                Some(Conversation { session, tools, started: Instant::now(), last_activity: Instant::now(), hearing: None, alerts_seen: 0 })
            }
            Err(e) => {
                tracing::warn!(erreur = %e, "cerveau indisponible");
                // pas encore de cerveau (ou sa clé manque) : le dire, et ouvrir Réglages → Cerveau
                let setup = e == crate::engine::NO_BRAIN || e.contains("clé d'API manquante");
                let text = if e == crate::engine::NO_BRAIN {
                    "Je n'ai pas encore de cerveau : choisissez un fournisseur dans Réglages → Cerveau, j'ouvre la page.".to_string()
                } else if setup {
                    format!("{e}. J'ouvre Réglages → Cerveau.")
                } else {
                    format!("Mon cerveau ne répond pas : {e}")
                };
                self.hud(HudCommand::Show(akastan_core::hud::Card::new("cerveau-absent", akastan_core::hud::CardKind::Info, "Cerveau d'Alfred").rows(vec![akastan_core::hud::Row::text(text.clone())])));
                if setup {
                    self.hud(HudCommand::OpenSettingsAt { page: "cerveau".into(), focus: String::new() });
                    self.say_text(&text).await;
                }
                self.hud(HudCommand::Presence(Presence::Idle));
                self.conversation(false);
                None
            }
        }
    }

    /// Note dans la conversation les alertes récentes d'Alfred qu'elle n'a pas encore vues (émises il y a moins de
    /// 10 min, ou dont la carte est encore à l'écran). Leur contenu vient de l'extérieur : conversation contaminée.
    async fn remind_alerts(&self, c: &mut Conversation) {
        let recent = &self.engine.recent_alerts;
        let now = chrono::Utc::now();
        let events = recent.relevant(c.alerts_seen, now).await;
        c.alerts_seen = recent.last_seq();
        if events.is_empty() {
            return;
        }
        c.tools.taint();
        c.session.note(&akastan_core::proactive::context_block(&events, now)).await;
    }

    async fn end(&self, conv: &mut Option<Conversation>, hide_at: &mut Option<Instant>) {
        if let Some(mut c) = conv.take() {
            c.session.close().await;
            self.engine.ollama.calm.conversation(false);
            // mémoire courte : résumé local en arrière-plan, en silence
            self.engine.session_ended();
        }
        // le son discret du départ part avant la fin de conversation : l'appareil le joue encore par l'unité de
        // traitement de la voix, puis la libère aussitôt (le son des autres apps revient)
        self.hud(HudCommand::Presence(Presence::Idle));
        self.conversation(false);
        // le HUD part avec Alfred ; seules restent les exceptions (garde, minuteur, survol, contenu dense) et ce
        // que la persistance apprise retient (voir `akastan_core::linger`)
        self.hud(HudCommand::ClearTransient);
        *hide_at = None;
    }

    /// Voix du profil ; carte d'explication dans le HUD si elle n'est pas configurée.
    async fn tts(&self) -> Option<ElevenLabs> {
        // (clé absente : carte ci-dessous ; clé refusée par ElevenLabs : voir `voice_refused`)
        match self.engine.tts().await {
            Ok(t) => Some(t),
            Err(e) => {
                self.hud(HudCommand::Show(akastan_core::hud::Card::new("config-voix", akastan_core::hud::CardKind::Info, "Voix d'Alfred").rows(vec![akastan_core::hud::Row::text(e)])));
                None
            }
        }
    }

    async fn say_text(&self, text: &str) {
        let Some(tts) = self.tts().await else { return };
        self.hud(HudCommand::Presence(Presence::Speaking));
        let cancel = CancellationToken::new();
        let mut s = Sentences::default();
        let mut parts = s.push(text);
        parts.extend(s.finish());
        for p in parts {
            self.voice.remember(&p);
            if let Err(e) = tts.speak(&p, self.voice.as_ref(), &cancel).await {
                tracing::warn!(erreur = %e, "voix");
            }
        }
        while self.voice.pending_secs() > 0.05 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Un tour : le cerveau écrit, la voix suit phrase par phrase ; une interruption ou « chut » coupe tout.
    /// Les autres messages reçus pendant le tour sont gardés pour après.
    /// `quiet` : réponse sans voix, montrée en carte du HUD sous ce titre (Monsieur devant le Mac).
    async fn turn(&self, c: &mut Conversation, said: &str, rx: &mut mpsc::UnboundedReceiver<HomeCommand>, queue: &mut Vec<HomeCommand>, quiet: Option<&str>) -> TurnEnd {
        self.hud(HudCommand::Presence(Presence::Thinking));
        let cancel = CancellationToken::new();
        let (text_tx, mut text_rx) = mpsc::unbounded_channel::<String>();
        let t_tts = Instant::now();
        let tts = if quiet.is_some() { None } else { self.tts().await };
        tracing::info!(ms = t_tts.elapsed().as_millis() as u64, "minutage : voix prête");
        let muted = quiet.is_some();
        // en silence : les phrases d'Alfred, gardées pour la carte
        let written = Arc::new(std::sync::Mutex::new(String::new()));
        let written_s = written.clone();
        let voice = self.voice.clone();
        let hud = self.hud.clone();
        let cancel_v = cancel.clone();
        // Alfred a commencé à répondre à voix haute (sinon, une phrase qui arrive complète celle de Monsieur)
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started_v = started.clone();
        // minutage du tour (durées seulement, jamais ce qui est dit) : premier mot du cerveau, première phrase dite
        let t0 = Instant::now();
        // « montre-moi… » : dès que l'affichage est fait, la voix se tait (Monsieur voit l'écran)
        let silent_after = crate::fastpath::display_only(said).then(crate::screen::shown_count);
        let speak = async move {
            let mut s = Sentences::default();
            let mut spoke = false;
            let mut first_text = true;
            // une seule connexion ElevenLabs pour toute la réponse, ouverte pendant que le cerveau réfléchit
            // (repli : une requête par phrase)
            let mut opening = tts.clone().map(|t| {
                let (v, c) = (voice.clone() as Arc<dyn AudioOut>, cancel_v.clone());
                tokio::spawn(async move { t.stream(v, c).await })
            });
            let mut stream: Option<akastan_voice::tts::TtsStream> = None;
            let mut fallback = false;
            while let Some(chunk) = text_rx.recv().await {
                if first_text {
                    first_text = false;
                    tracing::info!(ms = t0.elapsed().as_millis() as u64, "minutage : premier mot du cerveau");
                }
                for p in s.push(&chunk) {
                    if cancel_v.is_cancelled() {
                        break;
                    }
                    if muted {
                        let mut w = written_s.lock().unwrap();
                        w.push_str(&p);
                        w.push(' ');
                        continue;
                    }
                    if silent_after.is_some_and(|n| crate::screen::shown_count() > n) {
                        tracing::info!("affichage seul demandé : la voix se tait");
                        continue;
                    }
                    if !spoke {
                        let _ = hud.send(HudCommand::Presence(Presence::Speaking));
                        spoke = true;
                        started_v.store(true, std::sync::atomic::Ordering::Relaxed);
                        tracing::info!(ms = t0.elapsed().as_millis() as u64, "minutage : première phrase envoyée à la voix");
                    }
                    voice.remember(&p);
                    let Some(t) = &tts else { continue };
                    if stream.is_none() && !fallback {
                        let opened = match opening.take() {
                            Some(h) => h.await.unwrap_or_else(|e| Err(akastan_voice::Error::Tts(e.to_string()))),
                            None => t.stream(voice.clone() as Arc<dyn AudioOut>, cancel_v.clone()).await,
                        };
                        match opened {
                            Ok(st) => stream = Some(st),
                            Err(e) => {
                                tracing::warn!(erreur = %e, "voix en flux indisponible : phrase par phrase");
                                voice_refused(&hud, &e.to_string());
                                fallback = true;
                            }
                        }
                    }
                    match &stream {
                        Some(st) => {
                            st.say(p);
                        }
                        None => {
                            if let Err(e) = t.speak(&p, voice.as_ref(), &cancel_v).await {
                                tracing::warn!(erreur = %e, "voix");
                                voice_refused(&hud, &e.to_string());
                            }
                        }
                    }
                }
            }
            if muted && let Some(p) = s.finish() {
                written_s.lock().unwrap().push_str(&p);
                return;
            }
            if let Some(p) = s.finish()
                && !cancel_v.is_cancelled()
                && !silent_after.is_some_and(|n| crate::screen::shown_count() > n)
                && let Some(t) = &tts {
                    voice.remember(&p);
                    match &stream {
                        Some(st) => {
                            st.say(p);
                        }
                        None => {
                            let _ = t.speak(&p, voice.as_ref(), &cancel_v).await;
                        }
                    }
                }
            if let Some(st) = stream
                && let Err(e) = st.finish().await {
                    tracing::warn!(erreur = %e, "voix");
                    voice_refused(&hud, &e.to_string());
                }
            // réponse vide : la connexion ouverte d'avance est refermée
            if let Some(h) = opening
                && let Ok(Ok(st)) = h.await {
                    let _ = st.finish().await;
                }
            while voice.pending_secs() > 0.05 && !cancel_v.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let session = c.session.as_mut();
        let thought = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thought_t = thought.clone();
        let think = async {
            if let Err(e) = session.say(said, text_tx, cancel.clone()).await {
                tracing::warn!(erreur = %e, "cerveau");
            }
            thought_t.store(true, std::sync::atomic::Ordering::Relaxed);
        };
        // un outil travaille depuis 350 ms : « Un instant, Monsieur », joué sans réseau (une fois par tour ; jamais pour
        // un simple affichage, que Monsieur voit). Plus de son discret à chaque tour : il ne marque que l'apparition et
        // le départ d'Alfred (voir `presence_sound`)
        let (tools, voice_a, started_a, cancel_a, engine) = (c.tools.clone(), self.voice.clone(), started.clone(), cancel.clone(), self.engine.clone());
        let acknowledge = async move {
            if silent_after.is_some() || muted {
                return;
            }
            while !thought.load(std::sync::atomic::Ordering::Relaxed) && !cancel_a.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if started_a.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                if voice_a.pending_secs() > 0.05 {
                    continue; // le son d'apparition se joue encore
                }
                if tools.busy_ms().is_some_and(|ms| ms >= ACK_AFTER_MS) {
                    let i = NEXT_ACK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if let Some((pcm, rate, text)) = ack(&engine, i).await
                        && !started_a.load(std::sync::atomic::Ordering::Relaxed)
                        && !cancel_a.is_cancelled()
                    {
                        voice_a.remember(text);
                        voice_a.push(&pcm, rate);
                        tracing::info!(ms = t0.elapsed().as_millis() as u64, "minutage : accusé de réception");
                    }
                    return;
                }
            }
        };
        let work = async { tokio::join!(think, speak, acknowledge) };
        tokio::pin!(work);
        let end = loop {
            tokio::select! {
                _ = &mut work => break TurnEnd::Done,
                m = rx.recv() => match m {
                    Some(HomeCommand::Interrupt) => { cancel.cancel(); self.voice.flush(); break TurnEnd::Interrupted }
                    Some(HomeCommand::Hush) => { self.engine.cancel_connect(); cancel.cancel(); self.voice.flush(); self.hud(HudCommand::Clear); break TurnEnd::Hushed }
                    Some(HomeCommand::Stop) | None => { cancel.cancel(); self.voice.flush(); break TurnEnd::Hushed }
                    // Monsieur parle encore : sa phrase n'était pas finie (Alfred n'a rien dit), ou il passe à autre
                    // chose (Alfred parlait) ; dans les deux cas, une seule réponse, et jamais deux à la suite
                    Some(HomeCommand::Heard { text, .. }) if !text.trim().is_empty() && !self.voice.echo_of(&text) => {
                        if akastan_voice::text::is_stop(&text) {
                            self.engine.cancel_connect();
                        }
                        cancel.cancel();
                        self.voice.flush();
                        let next = if started.load(std::sync::atomic::Ordering::Relaxed) {
                            text
                        } else {
                            format!("[Note d'Akastan : Monsieur complétait sa phrase ; ignore ta réponse interrompue et réponds une seule fois à l'ensemble] {said} {text}")
                        };
                        tracing::info!(complete = !started.load(std::sync::atomic::Ordering::Relaxed), "réponse remplacée : Monsieur a repris la parole");
                        break TurnEnd::Superseded(next);
                    }
                    Some(HomeCommand::Heard { .. }) => {}
                    // pendant le tour, Alfred tient la conversation ouverte ; la fenêtre repart à sa fin
                    Some(HomeCommand::Hearing(_)) => {}
                    Some(other) => queue.push(other),
                }
            }
        };
        if !matches!(end, TurnEnd::Done) {
            let _ = (&mut work).await; // la session se termine proprement (annulée)
        }
        tracing::info!(ms = t0.elapsed().as_millis() as u64, parle = started.load(std::sync::atomic::Ordering::Relaxed), "minutage : fin du tour");
        // en silence : ce qu'Alfred aurait dit devient une carte
        if let Some(title) = quiet {
            let text = written.lock().unwrap().trim().to_string();
            if !text.is_empty() {
                let id = format!("silence-{}", title.to_lowercase().replace(' ', "-"));
                self.hud(HudCommand::Show(akastan_core::hud::Card::new(id, akastan_core::hud::CardKind::Info, title.to_string()).rows(vec![akastan_core::hud::Row::text(text)])));
            }
        }
        c.last_activity = Instant::now();
        c.hearing = None;
        self.hud(HudCommand::Presence(Presence::Listening));
        end
    }
}

#[cfg(test)]
mod echo_tests {
    use super::*;

    #[test]
    fn alerts_are_announced_concretely() {
        let one = |u: bool, s: &str| (u, s.to_string());
        assert_eq!(alert_phrase(&[one(true, "Conflit d'agenda demain à 14 h avec votre dentiste.")], false), "Pardonnez-moi d'interrompre, Monsieur : conflit d'agenda demain à 14 h avec votre dentiste.");
        assert_eq!(alert_phrase(&[one(false, "Claire attend votre réponse"), one(false, "Facture EDF due ce soir")], false), "Monsieur : Claire attend votre réponse ; et facture EDF due ce soir.");
        assert_eq!(alert_phrase(&[one(false, "A"), one(false, "B"), one(false, "C"), one(false, "D"), one(false, "E")], true), "Encore une chose, Monsieur : A ; B ; et C, plus deux autres à l'écran.");
        assert!(!alert_phrase(&[one(false, "x")], false).contains("mérite votre attention"));
    }

    #[test]
    fn listening_window_follows_what_alfred_said() {
        let long = Duration::from_secs(25);
        assert_eq!(listen_window(Some("Il est 15 h 20, Monsieur."), false, long), SHORT_WINDOW, "réponse simple : 7 s");
        assert_eq!(listen_window(Some("Voulez-vous que je l'envoie ?"), false, long), long, "question : 25 s");
        assert_eq!(listen_window(Some("Je l'envoie à « Claire ? »"), false, long), long);
        assert_eq!(listen_window(Some("C'est prêt."), true, long), long, "carte de confirmation à l'écran");
        assert_eq!(listen_window(None, false, long), long, "appelé sans réponse encore : Monsieur va parler");
        assert_eq!(listen_window(Some("C'est fait."), false, Duration::from_secs(5)), Duration::from_secs(5), "jamais plus long que le réglage");
    }

    /// La conversation ne se ferme jamais pendant que Monsieur parle ou que sa phrase est transcrite (19/12, 11:25:44 :
    /// fermée 150 ms avant la fin de la transcription) ; une phrase qui ne finit jamais ne la garde pas ouverte.
    #[test]
    fn never_closes_while_monsieur_speaks() {
        let (w, s) = (SHORT_WINDOW, Duration::from_secs(1));
        assert!(should_close(w, w, 0.0, None), "fenêtre passée, Alfred muet, personne ne parle");
        assert!(!should_close(w - s, w, 0.0, None), "fenêtre pas encore passée");
        assert!(!should_close(w, w, 0.5, None), "Alfred parle encore");
        assert!(!should_close(w + s, w, 0.0, Some(Duration::from_millis(1300))), "phrase en cours ou en transcription");
        assert!(should_close(w + s, w, 0.0, Some(HEARING_MAX)), "fin de phrase jamais arrivée : borne");
    }

    #[test]
    fn earcon_is_short_and_soft() {
        for e in [earcon(), earcon_close()] {
            assert!(e.len() <= 24_000 / 5, "moins de 200 ms");
            assert!(e.iter().all(|x| x.abs() <= 0.06));
            assert!(e.first().unwrap().abs() < 1e-3 && e.last().unwrap().abs() < 1e-2, "sans clic");
        }
    }

    /// Le son ne marque que l'apparition et le départ d'Alfred, jamais les tours d'une conversation.
    #[test]
    fn sound_only_when_alfred_appears_or_leaves() {
        SHOWN.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(presence_sound(Presence::Idle), None, "déjà caché");
        assert_eq!(presence_sound(Presence::Listening), Some(earcon()), "apparition");
        for p in [Presence::Thinking, Presence::Speaking, Presence::Listening, Presence::Thinking, Presence::Speaking] {
            assert_eq!(presence_sound(p), None, "{p:?} pendant la conversation : silence");
        }
        assert_eq!(presence_sound(Presence::Idle), Some(earcon_close()), "départ, plus grave");
        assert_eq!(presence_sound(Presence::Idle), None);
    }

    #[test]
    fn last_said_is_scoped_to_the_conversation() {
        let v = RemoteVoice::new();
        v.remember("Bonjour.");
        let start = Instant::now();
        assert_eq!(v.last_said(start), None);
        v.remember("Voulez-vous la météo ?");
        assert_eq!(v.last_said(start).as_deref(), Some("Voulez-vous la météo ?"));
    }

    #[test]
    fn own_voice_is_recognised_but_monsieur_is_not() {
        let v = RemoteVoice::new();
        v.remember("Vous m'avez demandé le prix des Bose QuietComfort, Monsieur.");
        v.remember("Je l'affiche à droite de l'écran.");
        assert!(v.echo_of("le prix des Bose QuietComfort"), "sa propre phrase, revenue par le micro");
        assert!(v.echo_of("je l'affiche à droite de l'écran"));
        assert!(!v.echo_of("et combien coûtent les Sony ?"), "une vraie question de Monsieur");
        assert!(!v.echo_of("merci"), "trop court pour juger");
    }
}

/// ElevenLabs refuse la clé (révoquée, régénérée, compte suspendu) : Alfred ne peut plus parler, Monsieur le voit
/// dans le HUD au lieu d'un silence inexpliqué. Les autres erreurs (réseau) restent dans le journal.
fn voice_refused(hud: &mpsc::UnboundedSender<HudCommand>, error: &str) {
    if !(error.contains("invalid_api_key") || error.contains("401") || error.contains("quota_exceeded")) {
        return;
    }
    let why = if error.contains("quota_exceeded") { "Le crédit ElevenLabs est épuisé" } else { "ElevenLabs refuse la clé" };
    let _ = hud.send(HudCommand::Show(
        akastan_core::hud::Card::new("config-voix", akastan_core::hud::CardKind::Info, "Voix d'Alfred").rows(vec![akastan_core::hud::Row::text(format!("{why} : je ne peux plus parler. Remplacez-la dans Réglages > Voix."))]),
    ));
}

#[cfg(test)]
mod voice_refused_tests {
    use super::*;

    #[test]
    fn refused_key_shows_a_card_network_errors_do_not() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        voice_refused(&tx, "voix : ElevenLabs : invalid_api_key");
        assert!(matches!(rx.try_recv(), Ok(HudCommand::Show(c)) if c.id == "config-voix"));
        voice_refused(&tx, "voix : délai dépassé");
        assert!(rx.try_recv().is_err());
    }
}
