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
use crate::stt::{Vad, Whisper};
use crate::text::{Sentences, wake_request};
use crate::tts::ElevenLabs;
use crate::{Error, Result};

mod capture;
mod lexical;
mod segmenter;

use capture::{Isolation, SystemCapture};
use lexical::{Held, LexInput, LexicalQueue, WORD_MARGIN, WORD_SPAN, aligned, debug_clip, gentle_phrase, word_window};
use segmenter::{BARGE_IN_SPEECH, END_SILENCE, MAX_SEGMENT, PRE_ROLL, STRICT_VOICE_SHIFT, VOICED_PROB, voice_of};
pub use segmenter::{BargeGate, PATIENCE, STRICT_BARGE_SPEECH, Seg, Segmenter};

/// Amorce du grand modèle : une phrase (une liste de mots le pousse à répondre par une liste).
pub const STT_PROMPT: &str = "Monsieur s'adresse à Alfred, son majordome, à Lyon.";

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
    /// Monsieur commence une phrase (`true`) ou elle est écartée (`false`) : la conversation reste ouverte entre
    /// les deux (voir [`Heard::Hearing`]).
    Hearing(bool),
    /// Phrase fixe dite telle quelle, sans passer par le cerveau (« Débrief annulé. ») ; `note` est notée pour Alfred.
    Say { text: String, note: String },
    Stop,
}

pub struct Models {
    pub vad: std::path::PathBuf,
    pub wake: Arc<Whisper>,
    pub stt: Arc<Whisper>,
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
    /// Conversation ouverte : Monsieur commence une phrase (`true`), ou sa phrase est écartée sans être envoyée
    /// (`false` : autre voix, rien de transcrit). Le noyau ne ferme pas la conversation pendant ce temps (19/12,
    /// 11:25:44 : fermée 150 ms avant la fin de la transcription). Une phrase envoyée y met fin d'elle-même.
    Hearing { active: bool },
}

/// Réponse courte (« oui », « merci », « et demain ? ») dans une conversation déjà ouverte par la voix de Monsieur,
/// hors open space : trop courte pour une fenêtre d'empreinte entière (1,4 s), son score n'est pas fiable (19/12,
/// 11:25:44 : 0,8 s, 3,26, Alfred muet) ; elle n'est pas rejetée. Le réveil, l'interruption et l'open space gardent
/// la vérification.
fn short_reply_trusted(active: bool, shielded: bool, len: usize, steps: &[(std::ops::Range<usize>, f32)]) -> bool {
    active && !shielded && !crate::speaker::voiced_windows(len, steps, VOICED_PROB).iter().any(|w| w.len() >= crate::speaker::WINDOW_SAMPLES)
}

/// Refus d'« Alfred » qui compte comme voix étrangère (bouclier) : empreinte sous le seuil, mais jamais pendant
/// que le Mac joue du son. La vidéo, la musique ou un reste d'écho ne sont pas un collègue (19/12, 13:37:57 : refus à
/// −0,77 pendant une vidéo, VoxLock allumé pour la conversation suivante).
fn wake_stranger(i: &crate::fusion::WakeInputs) -> bool {
    !i.playing && i.bio.zip(i.bio_threshold).is_some_and(|(b, t)| b < t)
}

/// Score d'empreinte au-delà duquel Monsieur est reconnu sans doute possible (seuil 4,50).
const RAW_RETRY_SCORE: f32 = 5.0;

/// Parakeet relit-il le son brut ? Seulement si VoxLock était entre le micro et lui, qu'il n'a rien rendu et que
/// l'empreinte a reconnu Monsieur nettement sur le son brut ; sinon la sortie de VoxLock reste (vrai open space).
fn retry_on_raw(said: &str, shielded: bool, score: Option<f32>) -> bool {
    said.trim().is_empty() && shielded && score.is_some_and(|s| s >= RAW_RETRY_SCORE)
}

/// Niveau d'un son en dBFS (RMS) ; −120 pour le silence.
fn rms_db(pcm: &[f32]) -> f32 {
    if pcm.is_empty() {
        return -120.0;
    }
    let rms = (pcm.iter().map(|x| x * x).sum::<f32>() / pcm.len() as f32).sqrt();
    (20.0 * rms.max(1e-6).log10()).max(-120.0)
}

/// Pourquoi une phrase acceptée ne part pas au noyau : rien de transcrit, mot seul que la transcription sort sur du
/// bruit (« merci ») alors que la voix n'est pas vérifiée, ou conversation fermée pendant la transcription. Voix
/// vérifiée : « merci », « bonne journée » sont de vraies réponses (19/12, 13:25:59 : 2,1 s, 9,20, jetée).
fn unsent(said: &str, verified: bool, was_active: bool, active_now: bool) -> Option<&'static str> {
    if said.trim().is_empty() {
        Some("transcription_vide")
    } else if !verified && crate::stt::noise_word(said) {
        Some("filtree")
    } else if was_active && !active_now {
        Some("session_fermee")
    } else {
        None
    }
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

/// Son brut (après annulation d'écho, sans extraction de voix) gardé pour le réveil : voix et fenêtre du mot.
const BIO_KEEP: usize = RATE as usize * 4;
/// Sortie douce de l'annulation d'écho gardée pour le réveil (voix et Parakeet), jusqu'à la seconde écoute.
const GENTLE_KEEP: usize = RATE as usize * 10;
/// Un score de voix sert encore pendant ce temps après son calcul, strictement (jamais prolongé par une
/// réutilisation) : au plus quatre empreintes par seconde dans la boucle du micro, et un bruit refusé ne masque
/// pas la voix de Monsieur plus de 250 ms.
const BIO_REUSE: Duration = Duration::from_millis(250);

/// Début de phrase transcrit pour chercher « Alfred » (fenêtre glissante, ou début de la phrase close).
const HEAD: usize = RATE as usize * 5 / 2;
/// Seconde écoute de Parakeet (voir [`crate::fusion::second_chance`]) : la phrase entière, jusqu'à 8 s.
const SECOND_SPAN: usize = RATE as usize * 8;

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
        // jamais le texte entendu (le journal est écrit sur disque) : sa longueur seule
        let texte_car = text.map_or(0, |t| t.chars().count());
        match (v, text) {
            // réveil accordé : la raison, les scores et ce que Parakeet a reçu
            (Verdict::Wake(_), _) => tracing::info!(decision = "accordé", raison = decision, voix, seuil_voix, mot, seuil_mot, plafond_mot, transcription = ?i.lexical, texte_car, parakeet_rms, parakeet_crete, parakeet_ms, gain, "réveil (fusion)"),
            (_, Some(_)) => tracing::info!(voix, seuil_voix, mot, seuil_mot, plafond_mot, transcription = ?i.lexical, texte_car, parakeet_rms, parakeet_crete, parakeet_ms, gain, decision, "réveil (fusion)"),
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
        // interruption acceptée sur l'empreinte : la suite de la même phrase est de Monsieur. La phrase entière garde
        // le pré-enregistrement et le chevauchement avec la voix d'Alfred, et son empreinte tombait sous le seuil (19/12,
        // 11:25:37 : 4,96 à la coupure, 3,48 sur la phrase, ignorée)
        let mut vouched = false;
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
        let mut was_talking = false;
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
            if talking != was_talking {
                // horodatage seul : la voix d'Alfred commence ou finit de sortir du haut-parleur
                tracing::info!(parle = talking, "minutage : son d'Alfred");
                was_talking = talking;
            }
            let active = *conversation.borrow();
            if active != was_active {
                // fin de conversation : le son du Mac est rendu dès que le son discret du départ a fini de sortir
                crate::audio::echo_release(!active);
                if active {
                    // réveil accordé : un refus de justesse juste avant était sa voix (bouclier en veille)
                    shield.monsieur(std::time::Instant::now());
                }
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
                    (Verdict::Reject, _) if wake_stranger(&i) => shield.stranger(std::time::Instant::now()),
                    _ => {}
                }
            }
            // décision de fin de phrase rendue par sa tâche (jamais attendue)
            if end_job.as_ref().is_some_and(|j| j.handle.is_finished()) {
                use crate::fusion::Verdict;
                let job = end_job.take().unwrap();
                if let Ok((dtw, check)) = job.handle.await {
                    let (verdict, inputs) = self.wake_decision(dtw, job.cancelling, true, check.map(|c| c.1));
                    if wake_stranger(&inputs) {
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
                        Some((Verdict::Reject, inputs)) if wake_stranger(&inputs) => shield.stranger(now),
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
                    vouched = false;
                    if active {
                        let _ = out.send(Heard::Hearing { active: true });
                    }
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
                    let _ = out.send(Heard::Hearing { active: false });
                }
                Seg::Done(_) if stranger => {
                    stranger = false;
                    transcript.reset();
                    let _ = out.send(Heard::Hearing { active: false });
                    tracing::info!("phrase d'une autre voix pendant qu'Alfred parlait : ignorée");
                }
                Seg::Done(rec) => {
                    barging = false;
                    last_use = std::time::Instant::now();
                    let pause = Duration::from_secs_f32(seg.silence().min(rec.len()) as f32 / RATE as f32);
                    let ended = std::time::Instant::now().checked_sub(pause).unwrap_or_else(std::time::Instant::now);
                    let secs = rec.len() as f32 / RATE as f32;
                    // bouclier (VoxLock entre le micro et Parakeet) et niveau du micro brut ; jamais ce qui a été dit
                    tracing::info!(parole_s = format!("{secs:.1}"), conversation = active, bouclier = if isolation.active() { "on" } else { "off" }, mic_rms_db = format!("{:.1}", rms_db(voice_of(&seg, &rec))), "minutage : fin de parole");
                    if !active && let Some(best) = spotter.as_mut().and_then(|s| s.take_best()) {
                        // la vraie distance du mot sur cette phrase (pendant une vidéo surtout), jamais ce qui a été dit
                        tracing::info!(mot = format!("{best:.3}"), mac_joue = echo.cancelling(), "mot « Alfred » : meilleure distance en flux sur la phrase");
                    }
                    let woke_now = woke.take();
                    let candidate = alfred.take().filter(|(t, _)| t.elapsed().as_secs_f32() < secs + 1.0).map(|(_, s)| s);
                    let vouched_now = std::mem::take(&mut vouched);
                    if active || !wake_word {
                        // chaque phrase, pas seulement le mot « Alfred » : la voix d'un collègue est ignorée en silence
                        // (la conversation reste ouverte). L'empreinte tourne pendant la fin de la transcription.
                        let steps = seg.steps().to_vec();
                        let raw = voice_of(&seg, &rec).to_vec();
                        let short = short_reply_trusted(active, mode.on(), raw.len(), &steps);
                        if vouched_now {
                            tracing::info!("voix de Monsieur : déjà vérifiée à l'interruption");
                        } else if short {
                            tracing::info!(parole_s = format!("{secs:.1}"), "voix de Monsieur : réponse courte en conversation, empreinte non exigée");
                        }
                        // (acceptée, voix vérifiée par l'empreinte ou à l'interruption, score de l'empreinte)
                        let mine = async {
                            if vouched_now {
                                (true, true, None)
                            } else if short {
                                (true, false, None)
                            } else {
                                match self.voice_check(&raw, &steps, "phrase", false).await {
                                    Some((ok, bio)) => (ok, ok, Some(bio.0)),
                                    None => (true, true, None),
                                }
                            }
                        };
                        if self.scribe.load(Relaxed) {
                            transcript.reset();
                            if mine.await.0 {
                                self.send(&out, Heard::Audio { pcm: rec, wake: !active }, ended, pause);
                            } else {
                                shield.stranger(std::time::Instant::now());
                                let _ = out.send(Heard::Hearing { active: false });
                                tracing::info!("phrase d'une autre voix : ignorée");
                            }
                            continue;
                        }
                        let (mut said, (mine, verified, score)) = tokio::join!(self.finish(&mut transcript, &rec), mine);
                        if !mine {
                            shield.stranger(std::time::Instant::now());
                            let _ = out.send(Heard::Hearing { active: false });
                            tracing::info!("phrase d'une autre voix : ignorée");
                            continue;
                        }
                        if verified {
                            shield.monsieur(std::time::Instant::now());
                        }
                        // VoxLock a écrasé une voix que l'empreinte reconnaît nettement sur le son brut : Parakeet
                        // relit le son brut (19/12, 13:42:15 : 1,3 s, 5,96, rien transcrit)
                        if retry_on_raw(&said, isolation.active(), score) {
                            let mut fresh = crate::transcript::Incremental::default();
                            said = self.finish(&mut fresh, &raw).await;
                            tracing::info!(parole_s = format!("{secs:.1}"), vide = said.trim().is_empty(), "transcription vide après VoxLock : relue sur le son brut");
                        }
                        match unsent(&said, verified, active, *conversation.borrow()) {
                            Some(cause) => {
                                let _ = out.send(Heard::Hearing { active: false });
                                // durée seulement, jamais ce qui a été dit
                                tracing::info!(cause, parole_s = format!("{secs:.1}"), verifiee = verified, "phrase de Monsieur non envoyée");
                            }
                            None => self.send(&out, Heard::Utterance { text: said, wake: !active }, ended, pause),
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
                if self.speaker.pending_secs() > 0.05 {
                    let check = self.voice_check(voice_of(&seg, seg.current()), seg.steps(), "interruption", strict).await;
                    let mine = check.as_ref().is_none_or(|(ok, _)| *ok);
                    // durée de parole et score au moment de couper (marge pour régler `STRICT_BARGE_SPEECH`) ; jamais
                    // ce qui a été dit
                    let parole = (seg.current().len() as f32 / RATE as f32 - PRE_ROLL).max(0.0);
                    tracing::info!(parole_s = format!("{parole:.2}"), score = check.map(|(_, b)| format!("{:.2}", b.0)), strict, coupe = mine, "minutage : interruption");
                    if !mine {
                        stranger = true;
                        shield.stranger(std::time::Instant::now());
                    } else if self.speaker.pending_secs() > 0.05 {
                        // empreinte passée (pas seulement absente) : la suite de cette phrase n'est pas revérifiée
                        vouched = check.is_some();
                        self.speaker.flush();
                        let _ = out.send(Heard::Interrupt);
                    }
                }
            }
        }
        Err(Error::Audio("micro fermé".into()))
    }
}

#[cfg(test)]
mod barge_tests {
    use super::*;

    /// Réponse courte en conversation, hors open space : acceptée sans empreinte ; au réveil, en open space ou dès
    /// qu'une fenêtre entière de 1,4 s existe, l'empreinte reste exigée.
    #[test]
    fn short_replies_in_conversation_skip_the_voice_print() {
        let voiced = |len: usize| vec![(0..len, 0.95_f32)];
        let short = (RATE as f32 * 0.8) as usize; // « et demain ? »
        assert!(short_reply_trusted(true, false, short, &voiced(short)), "conversation ouverte, pièce calme");
        assert!(!short_reply_trusted(false, false, short, &voiced(short)), "réveil : toujours vérifié");
        assert!(!short_reply_trusted(true, true, short, &voiced(short)), "open space : toujours vérifié");
        let long = (RATE as f32 * 1.6) as usize;
        assert!(!short_reply_trusted(true, false, long, &voiced(long)), "fenêtre entière disponible : vérifiée");
    }

    /// 19/12, 13:25 : « Alfred » refusé de justesse (4,44) puis accordé ; la réponse de 0,7 s qui suit passe sans
    /// empreinte (le refus ne laisse plus le bouclier allumé).
    #[test]
    fn short_reply_after_a_near_miss_wake_passes() {
        let t0 = std::time::Instant::now();
        let mut shield = crate::shield::Shield::default();
        shield.stranger(t0);
        shield.monsieur(t0 + Duration::from_millis(600)); // conversation ouverte
        let mode = shield.mode(false, t0 + Duration::from_secs(51));
        let short = (RATE as f32 * 0.7) as usize;
        assert!(short_reply_trusted(true, mode.on(), short, &[(0..short, 0.95)]));
    }

    /// Refus d'« Alfred » pendant que le Mac joue : jamais une voix étrangère ; sans son du Mac, oui.
    #[test]
    fn rejected_wake_during_mac_audio_is_not_a_stranger() {
        let i = crate::fusion::WakeInputs { bio: Some(-0.77), bio_threshold: Some(3.0), playing: true, ..Default::default() };
        assert!(!wake_stranger(&i));
        assert!(wake_stranger(&crate::fusion::WakeInputs { playing: false, ..i }));
        assert!(!wake_stranger(&crate::fusion::WakeInputs { bio: Some(6.0), playing: false, ..i }), "voix reconnue");
        assert!(!wake_stranger(&crate::fusion::WakeInputs { bio: None, playing: false, ..i }), "sans empreinte");
    }

    /// Transcription vide sur la sortie de VoxLock : relue sur le son brut seulement si l'empreinte est nette.
    #[test]
    fn empty_voxlock_transcript_falls_back_to_raw() {
        assert!(retry_on_raw(" ", true, Some(5.96)));
        assert!(!retry_on_raw(" ", true, Some(4.8)), "reconnaissance de justesse : pas de relecture");
        assert!(!retry_on_raw(" ", false, Some(9.0)), "sans VoxLock : Parakeet a déjà lu le son brut");
        assert!(!retry_on_raw("et demain ?", true, Some(9.0)), "transcription normale : la sortie de VoxLock reste");
        assert!(!retry_on_raw("", true, None), "empreinte non calculée");
        assert!((rms_db(&[0.1; 160]) + 20.0).abs() < 0.01 && rms_db(&[]) == -120.0);
    }

    /// Phrase acceptée non envoyée : toujours une cause ; « merci » dit par Monsieur, voix vérifiée, part.
    #[test]
    fn unsent_phrases_have_a_cause() {
        assert_eq!(unsent("  ", true, true, true), Some("transcription_vide"));
        assert_eq!(unsent("Merci beaucoup.", false, true, true), Some("filtree"));
        assert_eq!(unsent("Merci beaucoup.", true, true, true), None);
        assert_eq!(unsent("Bonne journée", true, true, true), None);
        assert_eq!(unsent("et demain ?", false, true, true), None);
        assert_eq!(unsent("et demain ?", true, true, false), Some("session_fermee"));
    }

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
}
