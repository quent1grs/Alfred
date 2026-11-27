//! Akastan : un seul exécutable, moteur et interface dans le même processus.
//!
//! - `akastan` : barre de menu, HUD, Alfred.
//! - `akastan --demo` / `--settings` : démonstration du HUD, réglages ouverts au lancement.
//! - `akastan migrate [dossier]` : reprise des réglages de la version Python (`backend/`).
//! - `akastan mcp-bridge <adresse>` : pont MCP interne lancé par `claude` (jamais à la main).

mod alfred;
mod call;
mod engine;
mod ollama;
mod phone;

use std::path::PathBuf;
use std::sync::Arc;

use akastan_core::hud::{HudCommand, HudEvent};
use akastan_core::secrets::Vault;
use akastan_core::settings::Settings;
use tokio::sync::mpsc::unbounded_channel;

/// Journal structuré : niveaux, durées, identifiants. Jamais de texte dicté ni généré (audit S6) : aucun module
/// d'Akastan ne journalise de transcription, et le bruit des bibliothèques est filtré.
fn logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_env("AKASTAN_LOG").unwrap_or_else(|_| "info,rsipstack=warn,whisper_rs=warn,hyper=warn,reqwest=warn".into());
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_target(false).try_init();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // un seul fournisseur de cryptographie pour rustls dans tout le processus (SIP TLS, HTTPS, IMAP)
    let _ = rustls::crypto::ring::default_provider().install_default();

    if args.first().map(String::as_str) == Some("mcp-bridge") {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio");
        let address = args.get(1).cloned().unwrap_or_default();
        std::process::exit(match rt.block_on(akastan_brain::bridge::run_bridge_process(address)) {
            Ok(()) => 0,
            Err(_) => 1,
        });
    }
    logging();

    let settings_path: PathBuf = match Settings::default_path() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("akastan : {e}");
            std::process::exit(1);
        }
    };
    if args.first().map(String::as_str) == Some("selftest") && args.get(1).map(String::as_str) == Some("voice") {
        std::process::exit(selftest_voice(args.get(2).cloned().unwrap_or_default()));
    }
    if args.first().map(String::as_str) == Some("selftest") && args.get(1).map(String::as_str) == Some("net") {
        std::process::exit(selftest_net());
    }
    if args.first().map(String::as_str) == Some("selftest") {
        std::process::exit(selftest());
    }
    if args.first().map(String::as_str) == Some("migrate") {
        std::process::exit(migrate(&settings_path, args.get(1).map(PathBuf::from)));
    }
    let demo = args.iter().any(|a| a == "--demo");
    let open_settings = args.iter().any(|a| a == "--settings");
    // `--test-call` : appel de test (Linphone puis OVH) ; `--test-call=ovh` ou `=linphone` : une seule ligne
    let test_call: Option<Option<String>> = args.iter().find_map(|a| {
        a.strip_prefix("--test-call").map(|rest| rest.strip_prefix('=').map(str::to_string))
    });

    let vault = match Vault::system() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("akastan : trousseau indisponible ({e})");
            std::process::exit(1);
        }
    };
    let settings = Settings::load(&settings_path).unwrap_or_else(|e| {
        eprintln!("akastan : réglages illisibles ({e}), valeurs par défaut");
        Settings::default()
    });

    let (cmd_tx, cmd_rx) = unbounded_channel::<HudCommand>();
    let (ev_tx, mut ev_rx) = unbounded_channel::<HudEvent>();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio");

    // présence au dernier état connu ; par défaut « à la maison » au lancement (on est devant le Mac)
    let home = true;
    let engine_vault = vault.clone();
    let notes: akastan_ui::settings_view::NotesSlot = Arc::default();
    let engine_notes = notes.clone();
    runtime.spawn(async move {
        let engine = match engine::Engine::start(settings, engine_vault, cmd_tx.clone(), home).await {
            Ok(e) => e,
            Err(e) => {
                tracing::error!(erreur = %e, "démarrage du moteur");
                let _ = cmd_tx.send(HudCommand::Show(akastan_core::hud::Card::new("moteur", akastan_core::hud::CardKind::Alert, "Akastan").rows(vec![akastan_core::hud::Row::text(e.to_string())])));
                return;
            }
        };
        let _ = engine_notes.set((engine.notes.clone(), engine.journal.clone()));
        if let Some(only) = test_call {
            engine.presence.set(false);
            let mut a = akastan_core::domain::Alert::new("test-appel", akastan_core::domain::Level::Call, "test", "Appel de test", "Ceci est un appel de test demandé par Monsieur pour vérifier la ligne. Rien d'autre à signaler.");
            a.reason = "appel de test".into();
            a.public_title = Some("un appel de test".into());
            let p = Arc::clone(&engine.phone);
            tokio::spawn(async move {
                p.alert_on(a, only.as_deref()).await;
                tracing::info!("appel de test terminé");
            });
        } else if home && engine.settings.read().await.voice.wake_word {
            engine.start_home().await;
        }
        // Ctrl-C ou `kill` : rien ne doit survivre à Akastan (Ollama lancé à la demande)
        let on_signal = Arc::clone(&engine);
        tokio::spawn(async move {
            terminated().await;
            on_signal.stop_home().await;
            on_signal.ollama.stop().await;
            akastan_voice::models::unload();
            // sortie immédiate, sans les destructeurs C++ : un appel ou une écoute peut encore tenir un modèle
            // whisper.cpp, et ggml/Metal refuse alors d'être détruit (GGML_ASSERT). Rien à écrire : la base est
            // transactionnelle, Ollama est arrêté.
            #[cfg(unix)]
            unsafe {
                libc::_exit(0)
            }
            #[cfg(not(unix))]
            std::process::exit(0);
        });
        while let Some(ev) = ev_rx.recv().await {
            if ev == HudEvent::Quit {
                engine.stop_home().await;
                engine.ollama.stop().await;
                break;
            }
            let e = Arc::clone(&engine);
            tokio::spawn(async move { e.handle(ev).await });
        }
    });

    akastan_ui::run(akastan_ui::UiConfig { commands: cmd_rx, events: ev_tx, settings_path, vault, home, demo, open_settings, notes });
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    akastan_voice::models::unload();
}

/// SIGINT ou SIGTERM (Ctrl-C seulement hors Unix).
async fn terminated() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
            return std::future::pending().await;
        };
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// `akastan selftest` : vérifie le cerveau par défaut (claude) et le pont MCP interne, sans micro ni trousseau.
fn selftest() -> i32 {
    use akastan_brain::tools::{Tool, ToolBox};
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(async {
        let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let c = called.clone();
        let tools = ToolBox::new(vec![Tool::new("heure", "Heure actuelle à Lyon.", serde_json::json!({"type": "object", "properties": {}}), move |_, _| {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
            async { serde_json::json!({"heure": "21 h 42"}) }
        })]);
        let provider = akastan_core::settings::Provider::defaults()[0].clone();
        let t0 = std::time::Instant::now();
        let mut s = match akastan_brain::open(&provider, &Vault::in_memory(), akastan_brain::persona::PERSONA.into(), tools).await {
            Ok(s) => s,
            Err(e) => {
                eprintln!("ouverture : {e}");
                return 1;
            }
        };
        let (tx, mut rx) = unbounded_channel::<String>();
        let printer = tokio::spawn(async move {
            let mut first = None;
            let mut text = String::new();
            while let Some(t) = rx.recv().await {
                first.get_or_insert_with(std::time::Instant::now);
                text.push_str(&t);
            }
            (first, text)
        });
        let r = s.say("Quelle heure est-il ? Utilise l'outil heure.", tx, tokio_util::sync::CancellationToken::new()).await;
        let (first, text) = printer.await.unwrap_or_default();
        s.close().await;
        println!("réponse : {text}");
        println!("outil appelé : {}", called.load(std::sync::atomic::Ordering::Relaxed));
        println!("premier mot après {:.1} s (session comprise)", first.map(|f| (f - t0).as_secs_f32()).unwrap_or(-1.0));
        if let Err(e) = r {
            eprintln!("erreur : {e}");
            return 1;
        }
        0
    })
}

/// `akastan selftest net` : réseau sans secret ni appel (météo, STUN, TLS et OPTIONS vers Linphone).
fn selftest_net() -> i32 {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(async {
        let mut ok = true;
        let w = akastan_connectors::weather::Weather::new(akastan_connectors::http_client(), "Lyon", chrono_tz::Europe::Paris);
        match w.forecast(1).await {
            Ok(v) => println!("météo : {} {}, {:?} à {:?} °C", v["ville"], v["temps"], v["min_c"], v["max_c"]),
            Err(e) => {
                ok = false;
                println!("météo : ÉCHEC {e}");
            }
        }
        match akastan_voice::media::RtpSocket::bind(akastan_voice::sip::STUN).await {
            Ok(r) => println!("STUN : adresse publique {}", r.public.ip().is_global_hint()),
            Err(e) => {
                ok = false;
                println!("STUN : ÉCHEC {e}");
            }
        }
        match akastan_voice::sip::probe_linphone().await {
            Ok(code) => println!("Linphone TLS : OPTIONS → {code}"),
            Err(e) => {
                ok = false;
                println!("Linphone TLS : ÉCHEC {e}");
            }
        }
        if ok { 0 } else { 1 }
    })
}

trait GlobalHint {
    fn is_global_hint(&self) -> &'static str;
}
impl GlobalHint for std::net::IpAddr {
    fn is_global_hint(&self) -> &'static str {
        match self {
            std::net::IpAddr::V4(v) if v.is_private() || v.is_loopback() => "privée (STUN injoignable ?)",
            _ => "publique obtenue",
        }
    }
}

/// `akastan selftest voice <fichier.wav>` : chaîne d'écoute sur un enregistrement (16 kHz mono, 16 bits),
/// sans micro ni haut-parleur : détecteur de voix → mot « Alfred » → transcription complète.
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

/// `akastan migrate [dossier backend]` : reprend les réglages de la version Python.
fn migrate(settings_path: &std::path::Path, backend: Option<PathBuf>) -> i32 {
    let backend = backend.unwrap_or_else(|| PathBuf::from("../backend"));
    let vault = match Vault::system() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("trousseau indisponible : {e}");
            return 1;
        }
    };
    let mut settings = Settings::load(settings_path).unwrap_or_default();
    match akastan_core::migrate::from_python(&backend, &mut settings, &vault) {
        Ok(r) => {
            if let Err(e) = settings.save(settings_path) {
                eprintln!("enregistrement impossible : {e}");
                return 1;
            }
            println!("Réglages repris ({}) : {}", r.settings.len(), r.settings.join(", "));
            println!("Secrets rangés dans le trousseau ({}) : {}", r.secrets.len(), r.secrets.join(", "));
            println!("Laissés de côté ({}) : {}", r.ignored.len(), r.ignored.join(", "));
            println!("Fichier : {}", settings_path.display());
            0
        }
        Err(e) => {
            eprintln!("reprise impossible : {e}");
            1
        }
    }
}
