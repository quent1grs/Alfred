//! Alfred sur un appareil (Mac, Windows, Linux) : HUD, réglages, écoute et voix. Binaire `alfred`.
//! Le travail de fond (connecteurs, cerveau, mémoire, appels) est fait par le noyau `akastand`.
//!
//! - `alfred` : barre de menu, HUD ; assistant de démarrage au premier lancement.
//! - `alfred pair <code> [--core hôte:port] [--new surnom]` : appairage en ligne de commande.
//! - `alfred selftest voice fichier.wav` : chaîne d'écoute sur un enregistrement.
//! - `alfred --demo` / `--settings`.
//! - `alfred --gallery` : galerie du design system des fenêtres.
//! - `alfred --onboarding` : aperçu de l'accueil (maquettes, sans noyau).

mod device;
mod learn;
mod logfile;
mod screen_read;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use akastan_core::hud::{HudCommand, HudEvent};
use akastan_core::settings::Settings;
use akastan_link::Identity;
use akastan_link::proto::ProfileChoice;
use tokio::sync::mpsc::unbounded_channel;

/// Journal structuré : niveaux, durées, identifiants. Jamais de texte dicté ni généré (audit S6). Sur la sortie
/// d'erreur et, sur Mac, dans `~/Library/Logs/alfred.log` (plafonné, voir [`logfile`]) : l'app lancée depuis le
/// Finder n'a pas de sortie d'erreur lisible.
fn logging() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let filter = tracing_subscriber::EnvFilter::try_from_env("AKASTAN_LOG").unwrap_or_else(|_| "info,whisper_rs=warn,iroh=warn,noq=warn,swarm_discovery=warn".into());
    let file = logfile::CappedLog::default_path().map(|p| tracing_subscriber::fmt::layer().with_target(false).with_ansi(false).with_writer(std::sync::Mutex::new(logfile::CappedLog::open(p, logfile::CAP))));
    let _ = tracing_subscriber::registry().with(filter).with(tracing_subscriber::fmt::layer().with_target(false)).with(file).try_init();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let _ = rustls::crypto::ring::default_provider().install_default();
    logging();
    let arg = |i: usize| args.get(i).map(String::as_str);
    if arg(0) == Some("selftest") && arg(1) == Some("voice") {
        std::process::exit(selftest_voice(args.get(2).cloned().unwrap_or_default()));
    }
    // galerie du design system : la fenêtre seule, sans noyau ni écoute
    if args.iter().any(|a| a == "--gallery") {
        akastan_ui::gallery::run();
        std::process::exit(0);
    }
    // aperçu de l'accueil : maquettes, sans noyau (AKASTAN_CLIENT_DIR pour un profil d'essai)
    if args.iter().any(|a| a == "--onboarding") {
        akastan_ui::welcome::run_preview();
        std::process::exit(0);
    }
    // Akastan.app devenue Alfred.app : LaunchAgents réécrits, ancienne app à la corbeille (pas pour un client d'essai)
    if std::env::var_os("AKASTAN_CLIENT_DIR").is_none() {
        std::thread::spawn(|| match akastan_ui::autostart::migrate_bundle() {
            Ok(done) => done.into_iter().for_each(|d| tracing::info!("{d}")),
            Err(e) => tracing::warn!(erreur = %e, "passage à Alfred.app incomplet"),
        });
    }
    if arg(0) == Some("apprendre-alfred") {
        std::process::exit(learn_alfred());
    }
    // AKASTAN_CLIENT_DIR : dossier propre à une instance (essais, plusieurs clients sur une machine)
    let dirs = match std::env::var_os("AKASTAN_CLIENT_DIR") {
        Some(d) => Ok((std::path::PathBuf::from(&d), std::path::PathBuf::from(&d))),
        None => Settings::config_dir().and_then(|c| Settings::data_dir().map(|d| (c, d))),
    };
    let (config_path, data) = match dirs {
        Ok((c, d)) => (c.join("client.toml"), d.join("device")),
        _ => {
            eprintln!("akastan : dossiers de configuration introuvables");
            std::process::exit(1);
        }
    };
    let identity = match Identity::load_or_create(&data, "device") {
        Ok(i) => i,
        Err(e) => {
            eprintln!("akastan : identité de l'appareil : {e}");
            std::process::exit(1);
        }
    };
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio");
    let (state_tx, state_rx) = tokio::sync::watch::channel(akastan_ui::LinkState::default());
    let (cmd_tx, cmd_rx) = unbounded_channel::<HudCommand>();
    let (ev_tx, ev_rx) = unbounded_channel::<HudEvent>();
    let (pair_tx, pair_rx) = unbounded_channel();
    let remote = akastan_link::Remote::default();
    let local: akastan_ui::LocalChecks = Arc::default();
    let (conv_tx, _) = tokio::sync::watch::channel(false);
    let (choice_tx, _) = tokio::sync::watch::channel(None);
    let mouth = { let _g = runtime.enter(); device::mouth() };
    let dev = Arc::new(device::Device {
        identity,
        endpoint: Default::default(),
        config_path,
        state: state_tx,
        remote: remote.clone(),
        hud: cmd_tx,
        mouth,
        conversation: conv_tx,
        local: local.clone(),
        barge_in: Arc::new(AtomicBool::new(false)),
        wake_word: Arc::new(AtomicBool::new(true)),
        voice_id: Arc::default(),
        open_space: Arc::default(),
        smart_turn: Arc::new(AtomicBool::new(true)),
        unload_idle: Arc::new(AtomicBool::new(false)),
        scribe: Arc::new(AtomicBool::new(false)),
        stt_choice: choice_tx,
        paired: tokio::sync::Notify::new(),
    });

    if arg(0) == Some("pair") {
        let code = args.get(1).cloned().unwrap_or_default();
        let core = args.iter().position(|a| a == "--core").and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| format!("127.0.0.1:{}", akastan_link::proto::PORT));
        let profile = match args.iter().position(|a| a == "--new").and_then(|i| args.get(i + 1)) {
            Some(n) => ProfileChoice::New { nickname: n.clone() },
            None => ProfileChoice::Existing { id: args.iter().position(|a| a == "--profile").and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| akastan_core::profiles::MAIN.into()) },
        };
        let r = runtime.block_on(dev.pair(&core, &code, profile, false));
        match r {
            Ok(n) => {
                println!("Appairé au noyau {core}. Alfred vous appellera « {n} ».");
                std::process::exit(0)
            }
            Err(e) => {
                eprintln!("appairage refusé : {e}");
                std::process::exit(1)
            }
        }
    }

    if arg(0) == Some("medic") {
        std::process::exit(runtime.block_on(medic(dev)));
    }

    let demo = args.iter().any(|a| a == "--demo");
    let open_settings = args.iter().any(|a| a == "--settings");
    if !demo {
        runtime.spawn(dev.clone().run(ev_rx, pair_rx));
    } // démonstration : le HUD seul, sans liaison ni écoute (n'interfère pas avec le client en service)
    akastan_ui::run(akastan_ui::UiConfig { commands: cmd_rx, events: ev_tx, remote, state: state_rx, pair: pair_tx, local, demo, open_settings });
    // sortie immédiate : les modèles whisper.cpp encore tenus par l'écoute ne doivent pas passer par les
    // destructeurs C++ (ggml/Metal refuse alors d'être détruit)
    #[cfg(unix)]
    unsafe {
        libc::_exit(0)
    }
    #[cfg(not(unix))]
    std::process::exit(0)
}

/// `akastan medic` : connexion au noyau, puis rapport d'Alfred Medic dans le terminal (sans interface).
async fn medic(dev: Arc<device::Device>) -> i32 {
    use akastan_link::proto::{Health, Request, Response};
    let (_ev_tx, ev_rx) = unbounded_channel();
    let (_pair_tx, pair_rx) = unbounded_channel();
    let mut state = dev.state.subscribe();
    let remote = dev.remote.clone();
    tokio::spawn(dev.run_link_only(ev_rx, pair_rx));
    let ok = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let s = state.borrow_and_update().clone();
            if s.connected {
                return true;
            }
            if state.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .unwrap_or(false);
    if !ok {
        eprintln!("noyau injoignable : {}", state.borrow().problem);
        return 1;
    }
    match remote.call(Request::Medic).await {
        Ok(Response::Medic { report }) => {
            for c in report.checks {
                let mark = match c.health {
                    Health::Ok => "ok   ",
                    Health::Warn => "!    ",
                    Health::Down => "ÉCHEC",
                    Health::Off => "—    ",
                };
                println!("{mark} {:<11} {:<30} {:>8} {}", c.group, c.name, c.latency_ms.map(|l| format!("{l} ms")).unwrap_or_default(), c.detail);
            }
            0
        }
        other => {
            eprintln!("Alfred Medic : {other:?}");
            1
        }
    }
}

/// `akastan selftest voice <fichier.wav>` : chaîne d'écoute sur un enregistrement (16 kHz mono, 16 bits),
/// sans micro ni haut-parleur : détecteur de voix → mot « Alfred » → transcription complète.
/// Apprentissage du mot « Alfred » sur la voix de Monsieur : six « Alfred » au micro, empreintes enregistrées sur ce
/// Mac (pas le son). Le détecteur dédié remplace ensuite le petit modèle Whisper pour le mot d'appel.
fn learn_alfred() -> i32 {
    const TIMES: usize = 6;
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(async {
        println!("Préparation du détecteur…");
        let features = match akastan_voice::models::kws_features().await {
            Ok(f) => f,
            Err(e) => {
                eprintln!("détecteur indisponible : {e}");
                return 1;
            }
        };
        let vad = match akastan_voice::models::ensure(akastan_voice::models::VAD).await.and_then(|p| akastan_voice::stt::Vad::load(&p)) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("détecteur de voix indisponible : {e}");
                return 1;
            }
        };
        let (_mic, mut audio) = match akastan_voice::audio::Mic::open() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("micro indisponible : {e}");
                return 1;
            }
        };
        let mut seg = akastan_voice::home::Segmenter::new(vad);
        let mut samples = Vec::new();
        println!("Dites « Alfred » {TIMES} fois, comme vous l'appelez d'habitude, avec une courte pause entre chaque.");
        println!("({}/{TIMES}) « Alfred »…", 1);
        while samples.len() < TIMES {
            let Some(block) = audio.recv().await else { break };
            if let akastan_voice::home::Seg::Done(rec) = seg.push(&block) {
                let secs = rec.len() as f32 / 16_000.0;
                if !(0.25..=2.5).contains(&secs) {
                    println!("   trop {} ({secs:.1} s), recommencez : « Alfred »…", if secs < 0.25 { "court" } else { "long" });
                    continue;
                }
                match features.word(&rec) {
                    Ok(e) if e.len() >= 2 => {
                        samples.push(e);
                        if samples.len() < TIMES {
                            println!("   bien. ({}/{TIMES}) « Alfred »…", samples.len() + 1);
                        }
                    }
                    _ => println!("   mal entendu, recommencez : « Alfred »…"),
                }
            }
        }
        match akastan_voice::kws::Voiceprint::learn(samples).and_then(|v| v.save().map(|_| v)) {
            Ok(v) => {
                println!("C'est noté, Monsieur (seuil {:.3}). Relancez Akastan : Alfred répondra à votre voix.", v.threshold);
                0
            }
            Err(e) => {
                eprintln!("apprentissage impossible : {e}");
                1
            }
        }
    })
}

fn selftest_voice(path: String) -> i32 {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(async {
        let Ok(raw) = std::fs::read(&path) else {
            eprintln!("fichier illisible : {path}");
            return 1;
        };
        // WAV PCM 16 bits : données après le bloc « data »
        let Some(pos) = raw.windows(4).position(|w| w == b"data") else { return 1 };
        let pcm: Vec<f32> = raw[pos + 8..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
        let Ok((vad, wake, stt)) = akastan_voice::models::loaded().await else { return 1 };
        let turn = akastan_voice::models::turn().await;
        let mut seg = akastan_voice::home::Segmenter::new(akastan_voice::stt::Vad::load(&vad).expect("VAD")).with_turn(turn.clone());
        seg.set_patience(akastan_voice::home::PATIENCE);
        let mut audio = pcm.clone();
        audio.extend(std::iter::repeat_n(0.0, 32_000)); // deux secondes de silence pour clore la prise de parole
        if std::env::var_os("AKASTAN_VAD_DEBUG").is_some() {
            let mut v = akastan_voice::stt::Vad::load(&vad).expect("VAD");
            for end in (4096..=audio.len()).step_by(4096) {
                let w = &audio[end.saturating_sub(9600)..end];
                let rms = (w[w.len().saturating_sub(4096)..].iter().map(|x| x * x).sum::<f32>() / 4096.0).sqrt();
                println!("{:.2} s  rms {rms:.4}  p {:.2}", end as f32 / 16_000.0, v.speech_prob(w, 8));
            }
        }
        let t0 = std::time::Instant::now();
        let mut found = None;
        for block in audio.chunks(320) {
            if let akastan_voice::home::Seg::Done(rec) = seg.push(block) {
                found = Some(rec);
                break;
            }
        }
        let Some(rec) = found else {
            println!("aucune prise de parole détectée");
            drop((wake, stt, seg));
            akastan_voice::models::unload();
            return 1;
        };
        println!("prise de parole : {:.1} s, détectée en {:.0} ms de calcul", rec.len() as f32 / 16_000.0, t0.elapsed().as_millis());
        if let Some(t) = &turn {
            // phrase entière, puis coupée aux deux tiers : la première doit sembler finie, pas la seconde
            let speech = &pcm[..pcm.len().min(rec.len())];
            let cut = &speech[..speech.len() * 2 / 3];
            let mut cut = cut.to_vec();
            cut.extend(std::iter::repeat_n(0.0, 4000));
            let t3 = std::time::Instant::now();
            let full = t.complete(&rec).unwrap_or(-1.0);
            let dt = t3.elapsed().as_millis();
            println!("Smart Turn ({dt} ms) : phrase entière {full:.2} ; coupée aux 2/3 {:.2} (finie si ≥ 0,5)", t.complete(&cut).unwrap_or(-1.0));
        }
        let (w, s) = (wake.clone(), stt.clone());
        let r2 = rec.clone();
        let t1 = std::time::Instant::now();
        let heard = tokio::task::spawn_blocking(move || w.transcribe(&r2, "Alfred, Akastan, Lyon, météo, rappelez-moi, je confirme").unwrap_or_default()).await.unwrap_or_default();
        println!("petit modèle ({} ms) : « {heard} » → mot d'appel : {:?}", t1.elapsed().as_millis(), akastan_voice::text::wake_request(&heard));
        let (s2, r2) = (s.clone(), rec.clone());
        let t2 = std::time::Instant::now();
        let full = tokio::task::spawn_blocking(move || s2.transcribe(&r2, akastan_voice::home::STT_PROMPT).unwrap_or_default()).await.unwrap_or_default();
        println!("grand modèle ({} ms) : « {full} »", t2.elapsed().as_millis());
        drop((wake, stt, seg));
        akastan_voice::models::unload();
        if akastan_voice::text::wake_request(&heard).is_some() { 0 } else { 1 }
    })
}
