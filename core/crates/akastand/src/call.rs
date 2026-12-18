//! Déroulé d'un appel : Linphone, puis OVH sans réponse ; accueil ; phrase secrète vérifiée en local (jamais
//! transmise) ; détails de l'alerte et conversation ; raccrochage.
//!
//! Une messagerie peut « décrocher » en moins d'une seconde : rien de personnel n'est dit avant la phrase secrète.

use std::sync::Arc;
use std::time::{Duration, Instant};

use akastan_core::domain::Alert;
use akastan_core::memory::{Cooldowns, Memory};
use akastan_core::secrets::names;
use akastan_core::settings::SttMode;
use akastan_voice::audio::AudioOut;
use akastan_voice::home::{Seg, Segmenter, turn};
use akastan_voice::media;
use akastan_voice::scribe::Scribe;
use akastan_voice::sip::{self, Line};
use akastan_voice::stt::{Vad, Whisper};
use akastan_voice::text::{PassphraseCheck, Unlock, decision};
use akastan_voice::tts::ElevenLabs;
use tokio_util::sync::CancellationToken;

use crate::phone::Phone;

/// Source d'un appel que Monsieur a demandé lui-même (« appelle-moi »).
pub const REQUEST: &str = "demande";

async fn stt() -> anyhow::Result<Arc<Whisper>> {
    Ok(akastan_voice::models::loaded().await?.2)
}

const GREETINGS: [&str; 4] = [
    "{h} Monsieur, ici Alfred. Une affaire requiert votre attention : {a}.",
    "{h} Monsieur, Alfred à l'appareil. Je me permets de vous déranger pour {a}.",
    "{h} Monsieur. C'est Alfred ; un point mérite que vous vous y arrêtiez : {a}.",
    "{h} Monsieur, ici Alfred. Pardonnez l'intrusion, mais voici qui ne saurait attendre : {a}.",
];
const DEBRIEF: [&str; 3] = [
    "{h} Monsieur, ici Alfred. L'heure est venue de votre débrief de la journée.",
    "{h} Monsieur, Alfred à l'appareil, pour le petit débrief du jour.",
    "{h} Monsieur. C'est Alfred ; je vous propose de faire le point sur votre journée.",
];
const REQUESTED: [&str; 3] = [
    "{h} Monsieur, ici Alfred, comme vous me l'avez demandé.",
    "{h} Monsieur, Alfred à l'appareil ; vous souhaitiez que je vous appelle.",
    "{h} Monsieur. C'est Alfred, à votre demande.",
];
const ASK_SECRET: [&str; 3] = ["Auriez-vous l'obligeance de me donner la phrase convenue ?", "Votre phrase secrète, je vous prie.", "Si vous voulez bien me dire la phrase convenue."];

fn pick<'a>(list: &[&'a str]) -> &'a str {
    let mut b = [0u8; 1];
    getrandom::fill(&mut b).ok();
    list[b[0] as usize % list.len()]
}

/// Tâche arrêtée quand la garde disparaît (toute sortie de [`run`], erreurs comprises).
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Alertes arrivées pendant l'appel, dites à Monsieur (déjà identifié) entre deux échanges.
fn waiting_note(alerts: &[Alert]) -> String {
    let list: Vec<String> = alerts.iter().map(|a| format!("« {} » ({}) : {}", a.title, a.reason, a.body.chars().take(600).collect::<String>())).collect();
    format!("[Consigne d'Akastan] Pendant l'appel, {} nouvelle(s) alerte(s) : {}. Annonce-les brièvement à Monsieur, l'essentiel d'abord, puis demande-lui ce qu'il souhaite faire.", alerts.len(), list.join(" ; "))
}

#[cfg(test)]
pub(crate) fn waiting_note_for_test(alerts: &[Alert]) -> String {
    waiting_note(alerts)
}

pub async fn run(phone: &Phone, lines: Vec<Line>, alert: Alert) -> anyhow::Result<()> {
    let s = phone.settings().read().await.clone();
    let key = phone.vault().get(names::ELEVENLABS_API_KEY).ok_or_else(|| anyhow::anyhow!("clé ElevenLabs manquante"))?;
    let tts = ElevenLabs::new(key, &s.voice.elevenlabs_voice_id, &s.voice.elevenlabs_model)?;
    let secret = phone.vault().get(names::VOICE_PASSPHRASE);
    let vad_path = akastan_voice::models::ensure(akastan_voice::models::VAD).await?;
    let whisper = stt().await?;
    let hour = chrono::Utc::now().with_timezone(&s.tz()).format("%H").to_string().parse::<u32>().unwrap_or(12);
    let hello = if hour >= 18 { "Bonsoir" } else { "Bonjour" };
    let greeting = if alert.source == "debrief" {
        pick(&DEBRIEF).replace("{h}", hello)
    } else if alert.source == REQUEST {
        pick(&REQUESTED).replace("{h}", hello)
    } else { pick(&GREETINGS).replace("{h}", hello).replace("{a}", &alert.public()) };
    let greeting = match &secret {
        Some(_) => format!("{greeting} {}", pick(&ASK_SECRET)),
        None => format!("{greeting} Aucune phrase secrète n'est configurée : je ne puis vous en dire davantage par téléphone."),
    };

    let engine = phone.engine().ok_or_else(|| anyhow::anyhow!("moteur indisponible"))?;
    // le cerveau s'ouvre pendant que ça sonne (claude met 1 à 5 s à démarrer)
    let opener = engine.opener(true, greeting.clone());
    let mut brain = AbortOnDrop(tokio::spawn(async move { opener().await }));

    let mut call = None;
    for line in &lines {
        tracing::info!(ligne = line.name, "appel");
        match sip::dial(line, Duration::from_secs(s.phone.ring_seconds as u64)).await {
            Ok(Some(c)) => {
                call = Some(c);
                break;
            }
            Ok(None) => tracing::info!(ligne = line.name, "pas de réponse"),
            Err(e) => tracing::warn!(ligne = line.name, erreur = %e, "ligne indisponible"),
        }
    }
    let Some(call) = call else {
        return Ok(()); // personne : l'alerte reste dans le fil, rappel selon l'anti-spam
    };
    let cancel = CancellationToken::new();
    // tâches audio de l'appel : arrêtées à toute sortie de la fonction (raccroché, erreur, phrase refusée…)
    let _media = cancel.clone().drop_guard();
    let (out, mut audio) = media::start(&call.rtp, &call.answer, call.offer.local_key.as_ref(), s.voice.gain, cancel.clone())?;
    let (session, tools) = match (&mut brain.0).await {
        Ok(Ok(b)) => b,
        other => {
            // cerveau indisponible : Monsieur est prévenu quand même, sans détail
            let why = match &other {
                Ok(Err(e)) => e.clone(),
                Err(e) => e.to_string(),
                Ok(Ok(_)) => String::new(),
            };
            tracing::warn!(erreur = %why, "cerveau indisponible pendant l'appel");
            say(&tts, &out, &format!("{hello} Monsieur, ici Alfred. Une alerte vous attend : {}. Je ne puis en dire davantage pour l'instant.", alert.public()), &CancellationToken::new()).await;
            call.hangup().await;
            cancel.cancel();
            return Ok(());
        }
    };
    let mut session = session;
    let mut seg = Segmenter::new(Vad::load(&vad_path)?).with_turn(akastan_voice::models::turn().await);
    let mut remote = call.remote_hangup.clone();
    let started = Instant::now();
    let max = Duration::from_secs(s.phone.max_minutes as u64 * 60);
    let no_cancel = CancellationToken::new();

    say(&tts, &out, &greeting, &no_cancel).await;
    let Some(secret) = secret else {
        call.hangup().await;
        return Ok(());
    };

    // phrase secrète : transcrite en local, jamais transmise au modèle ni à la voix
    let mut check = PassphraseCheck::default();
    let mut unlocked = false;
    let mut last_voice = Instant::now();
    while !unlocked {
        let block = tokio::select! {
            b = audio.recv() => b,
            _ = remote.changed() => None,
            _ = tokio::time::sleep(Duration::from_secs(1)) => Some(vec![]),
        };
        let Some(block) = block else { break };
        if started.elapsed() > Duration::from_secs(90) || last_voice.elapsed() > Duration::from_secs(25) {
            say(&tts, &out, "Je vous laisse, Monsieur. Les détails vous attendront.", &no_cancel).await;
            break;
        }
        let Seg::Done(rec) = seg.push(&block) else { continue };
        last_voice = Instant::now();
        let w = whisper.clone();
        let heard = akastan_voice::home::whisper(w, rec, "").await.unwrap_or_default();
        match check.hear(&heard, secret.expose()) {
            Unlock::Ok => unlocked = true,
            Unlock::Ignore => {}
            Unlock::Bad => say(&tts, &out, "Je crains de ne pas reconnaître cette phrase. Voulez-vous la répéter ?", &no_cancel).await,
            Unlock::Locked => {
                say(&tts, &out, "Je ne puis aller plus loin. Je vous souhaite une excellente journée.", &no_cancel).await;
                break;
            }
        }
        drop(heard); // la transcription contenant la phrase n'est gardée nulle part
    }
    if !unlocked {
        call.hangup().await;
        let _ = session_close(session).await;
        return Ok(());
    }

    // détails, puis conversation
    if alert.source != REQUEST {
        tools.taint(); // le contenu de l'alerte vient de l'extérieur
    }
    let details = if alert.source == REQUEST {
        let why = if alert.body.trim().is_empty() { String::new() } else { format!(" Motif qu'il a donné : {}.", alert.body.chars().take(500).collect::<String>()) };
        format!("Monsieur vient de donner sa phrase secrète : il est identifié. Il t'a demandé de l'appeler.{why} Demande-lui brièvement ce que tu peux faire pour lui.")
    } else if alert.source == "debrief" {
        format!("Monsieur vient de donner sa phrase secrète : il est identifié. Voici les éléments de son débrief du soir : {}. Fais-lui un débrief vivant en trois ou quatre phrases : sa journée, ce qui l'attend demain, une tâche qui mérite son attention, le temps de demain s'il compte. Raconte, ne lis pas de liste. Puis demande-lui s'il souhaite un détail, une tâche ou un rappel.", alert.body.chars().take(4000).collect::<String>())
    } else {
        format!("Monsieur vient de donner sa phrase secrète : il est identifié. Voici l'alerte. Titre : {}. Pourquoi c'est important : {}. Contenu : {}. Dis l'essentiel en une phrase, puis demande-lui ce qu'il souhaite faire.", alert.title, alert.reason, alert.body.chars().take(1500).collect::<String>())
    };
    // Monsieur est identifié : Alfred reçoit maintenant ses notes et la situation du moment
    let (known, _) = engine.knowledge().await;
    let details = format!("{details}{known}");
    let mem = Memory::new(phone.db().clone(), Cooldowns::default());
    // option « ElevenLabs Scribe » : ouverte maintenant seulement (la phrase secrète est passée), pendant qu'Alfred parle
    let scribe_key = (s.voice.stt_after_unlock == SttMode::Elevenlabs).then(|| phone.vault().get(names::ELEVENLABS_API_KEY)).flatten();
    let scribe_open = tokio::spawn(async move {
        let key = scribe_key?;
        match Scribe::connect(key.expose(), &akastan_voice::scribe::KEYTERMS).await {
            Ok(sc) => Some(sc),
            Err(e) => {
                tracing::warn!(erreur = %e, "Scribe indisponible : reconnaissance locale");
                None
            }
        }
    });
    turn(&tts, &out, None, true, session.as_mut(), &format!("[Consigne d'Akastan] {details}"), &mut seg, &mut audio).await;
    let _ = mem.ack(&alert.topic).await; // Monsieur est au courant : pas de relance, sauf aggravation
    let mut scribe_open = AbortOnDrop(scribe_open);
    let mut scribe = (&mut scribe_open.0).await.ok().flatten();
    seg.set_patience(akastan_voice::home::PATIENCE); // Monsieur identifié : on le laisse hésiter
    let mut last_voice = Instant::now();
    loop {
        if tools.ended() || started.elapsed() > max || last_voice.elapsed() > Duration::from_secs(45) || *remote.borrow() {
            break;
        }
        let block = tokio::select! {
            b = audio.recv() => b,
            _ = remote.changed() => None,
            _ = tokio::time::sleep(Duration::from_millis(500)) => Some(vec![]),
        };
        let Some(block) = block else { break };
        // alertes gardées pendant l'appel : dites tout de suite, Monsieur est déjà identifié
        let extra = phone.take_waiting();
        if !extra.is_empty() {
            for a in &extra {
                let _ = mem.ack(&a.topic).await;
            }
            turn(&tts, &out, None, true, session.as_mut(), &waiting_note(&extra), &mut seg, &mut audio).await;
            last_voice = Instant::now();
            continue;
        }
        let state = seg.push(&block);
        // Scribe reçoit la parole au fil de l'eau (rien entre les phrases)
        if let Some(sc) = scribe.as_mut() {
            let fed = match &state {
                Seg::Started => sc.feed(seg.current()).await,
                Seg::None if !seg.current().is_empty() => sc.feed(&block).await,
                Seg::Done(_) | Seg::Pause(_) => sc.feed(&block).await,
                Seg::None => Ok(()),
            };
            if let Err(e) = fed {
                tracing::warn!(erreur = %e, "Scribe interrompu : reconnaissance locale");
                scribe = None;
            }
        }
        let Seg::Done(rec) = state else { continue };
        last_voice = Instant::now();
        let mut said = None;
        if let Some(sc) = scribe.as_mut() {
            match sc.commit(Duration::from_secs(3)).await {
                Ok(t) => said = t,
                Err(e) => {
                    tracing::warn!(erreur = %e, "Scribe interrompu : reconnaissance locale");
                    scribe = None;
                }
            }
        }
        let said = match said {
            Some(t) if !t.is_empty() => t,
            _ => {
                let w = whisper.clone();
                akastan_voice::home::whisper(w, rec, akastan_voice::home::STT_PROMPT).await.unwrap_or_default()
            }
        };
        if said.trim().is_empty() {
            continue;
        }
        if let Some(approve) = decision(&said)
            && let Some(reply) = (engine.decider())(approve).await {
                session.note(&format!("Monsieur a {} l'action en attente. Résultat : {reply}", if approve { "validé" } else { "refusé" })).await;
                say(&tts, &out, &reply, &no_cancel).await;
                continue;
            }
        turn(&tts, &out, None, true, session.as_mut(), &said, &mut seg, &mut audio).await;
    }
    while out.pending_secs() > 0.05 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    call.hangup().await;
    cancel.cancel();
    if let Some(sc) = scribe {
        sc.close().await;
    }
    let _ = session_close(session).await;
    Ok(())
}

async fn session_close(mut s: Box<dyn akastan_brain::Session>) {
    s.close().await;
}

async fn say(tts: &ElevenLabs, out: &dyn AudioOut, text: &str, cancel: &CancellationToken) {
    let mut s = akastan_voice::text::Sentences::default();
    let mut parts = s.push(text);
    parts.extend(s.finish());
    for p in parts {
        if let Err(e) = tts.speak(&p, out, cancel).await {
            tracing::warn!(erreur = %e, "voix");
        }
    }
    while out.pending_secs() > 0.05 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    /// Toute sortie de `run` (retour anticipé, erreur `?`) arrête les tâches audio et le cerveau en ouverture.
    #[tokio::test]
    async fn early_exit_stops_audio_and_brain() {
        let cancel = CancellationToken::new();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let brain = tokio::spawn(async move {
            let _tx = tx; // fermé quand la tâche est arrêtée
            std::future::pending::<()>().await
        });
        let early_exit = || -> anyhow::Result<()> {
            let _media = cancel.clone().drop_guard();
            let _brain = AbortOnDrop(brain);
            anyhow::bail!("modèle de voix introuvable")
        };
        assert!(early_exit().is_err());
        assert!(cancel.is_cancelled(), "tâches audio arrêtées");
        assert!(rx.await.is_err(), "ouverture du cerveau arrêtée");
    }
}
