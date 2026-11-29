//! Noyau d'Akastan : tourne en continu (service), sert les appareils par QUIC.
//!
//! - `akastand` : démarre tous les profils, écoute les appareils (`--listen 0.0.0.0:47470` par défaut).
//! - `akastand pair` : affiche un code d'appairage pour un nouvel appareil (valable 10 minutes).
//! - `akastand devices` : liste des appareils appairés.
//! - `akastand service install|uninstall` : démarrage automatique (LaunchAgent macOS, systemd Linux).
//! - `akastand update keygen|sign|check` : mises à jour signées (Ed25519).
//! - `akastand selftest [net]`, `akastand migrate [dossier]`, `akastand --test-call[=linphone|ovh]`.
//! - `akastand mcp-bridge <adresse>` : pont MCP interne lancé par `claude` (jamais à la main).

mod alarms;
mod appareils;
mod alfred;
mod call;
mod code_mode;
mod devices;
mod engine;
mod fastpath;
mod files;
mod widgets;
mod hub;
mod medic;
mod ollama;
mod phone;
mod remote_home;
mod screen;
mod server;
mod service;
mod shown;
mod system;
mod watches;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use akastan_core::profiles::{Layout, MAIN};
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
    // un seul fournisseur de cryptographie pour rustls dans tout le processus (QUIC, SIP TLS, HTTPS, IMAP)
    let _ = rustls::crypto::ring::default_provider().install_default();
    let arg = |i: usize| args.get(i).map(String::as_str);

    if arg(0) == Some("mcp-bridge") {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio");
        let address = args.get(1).cloned().unwrap_or_default();
        std::process::exit(match rt.block_on(akastan_brain::bridge::run_bridge_process(address)) {
            Ok(()) => 0,
            Err(_) => 1,
        });
    }
    logging();
    let layout = match std::env::var_os("AKASTAN_DATA") {
        Some(d) => Layout::at(std::path::Path::new(&d)),
        None => match Layout::system() {
            Ok(l) => l,
            Err(e) => {
                eprintln!("akastand : {e}");
                std::process::exit(1);
            }
        },
    };
    match (arg(0), arg(1)) {
        (Some("selftest"), Some("net")) => std::process::exit(selftest_net()),
        (Some("selftest"), _) => std::process::exit(selftest()),
        (Some("migrate"), _) => std::process::exit(migrate(&layout.settings_path(MAIN), args.get(1).map(PathBuf::from))),
        (Some("pair"), _) => std::process::exit(pair(&layout)),
        (Some("devices"), _) => std::process::exit(list_devices(&layout)),
        (Some("update"), Some(action)) => std::process::exit(update_cmd(action, args.get(2).map(String::as_str))),
        (Some("service"), Some(action)) => {
            let r = match action {
                "install" => service::install(),
                "uninstall" => service::uninstall(),
                _ => Err("« akastand service install » ou « uninstall »".into()),
            };
            match r {
                Ok(m) => {
                    println!("{m}");
                    std::process::exit(0)
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1)
                }
            }
        }
        _ => {}
    }
    let test_call: Option<Option<String>> = args.iter().find_map(|a| a.strip_prefix("--test-call").map(|rest| rest.strip_prefix('=').map(str::to_string)));
    let listen: SocketAddr = args
        .iter()
        .position(|a| a == "--listen")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .or_else(|| std::env::var("AKASTAN_LISTEN").ok())
        .unwrap_or_else(|| format!("0.0.0.0:{}", akastan_link::proto::PORT))
        .parse()
        .unwrap_or_else(|_| {
            eprintln!("akastand : adresse d'écoute invalide");
            std::process::exit(2)
        });

    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio");
    runtime.block_on(async move {
        let core = match server::Core::new(layout) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(erreur = %e, "identité du noyau");
                std::process::exit(1);
            }
        };
        core.start_all().await;
        if let Some(only) = test_call {
            let hub = core.hub(MAIN).await.expect("profil principal");
            hub.engine.presence.set(false);
            let mut a = akastan_core::domain::Alert::new("test-appel", akastan_core::domain::Level::Call, "test", "Appel de test", "Ceci est un appel de test demandé par Monsieur pour vérifier la ligne. Rien d'autre à signaler.");
            a.reason = "appel de test".into();
            a.public_title = Some("un appel de test".into());
            hub.engine.phone.alert_on(a, only.as_deref()).await;
            tracing::info!("appel de test terminé");
            core.stop_all().await;
            exit_now(0);
        }
        let ep = match akastan_link::transport::server(&core.identity, listen) {
            Ok(ep) => ep,
            Err(e) => {
                tracing::error!(erreur = %e, adresse = %listen, "écoute impossible");
                std::process::exit(1);
            }
        };
        tracing::info!(adresse = %listen, empreinte = %akastan_link::transport::short_fingerprint(&core.identity.fingerprint()), "noyau prêt");
        if core.devices.list().is_empty() {
            // premier démarrage : un code pour le premier appareil (un client sur ce même Mac le lit tout seul)
            tracing::info!(code = %core.new_pairing_code(), "aucun appareil : code d'appairage (10 min)");
        }
        let c = core.clone();
        let owner = core.clone();
        tokio::spawn(async move {
            // l'écoute peut se fermer (veille du Mac, réseau qui change) : elle est recréée sur le même port, sinon
            // le noyau continuerait de tourner sans plus accepter aucun appareil
            let mut ep = ep;
            loop {
                c.clone().serve(ep.clone()).await;
                tracing::warn!(adresse = %listen, "écoute du noyau interrompue : relance");
                ep.close(0u32.into(), b"relance");
                drop(ep);
                let mut wait = std::time::Duration::from_secs(1);
                ep = loop {
                    tokio::time::sleep(wait).await;
                    match akastan_link::transport::server(&owner.identity, listen) {
                        Ok(e) => break e,
                        Err(e) => {
                            tracing::warn!(erreur = %e, "écoute du noyau : nouvel essai");
                            wait = (wait * 2).min(std::time::Duration::from_secs(30));
                        }
                    }
                };
                tracing::info!(adresse = %listen, "écoute du noyau rétablie");
            }
        });
        let restart = tokio::select! {
            _ = terminated() => false,
            _ = core.restart.notified() => true,
        };
        tracing::info!(redemarrage = restart, "arrêt du noyau");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await; // la réponse part
        core.stop_all().await;
        if restart {
            reexec();
        }
        exit_now(0);
    });
}

/// Sortie immédiate, sans les destructeurs C++ : un appel peut encore tenir un modèle whisper.cpp, et
/// ggml/Metal refuse alors d'être détruit. La base est transactionnelle, Ollama est arrêté.
fn exit_now(code: i32) -> ! {
    akastan_voice::models::unload();
    #[cfg(unix)]
    unsafe {
        libc::_exit(code)
    }
    #[cfg(not(unix))]
    std::process::exit(code)
}

/// `akastand update keygen [fichier]` : paire de clés (privée dans un fichier 0600, publique affichée, à mettre
/// dans `packaging/update-key.pub`) ; `update sign <manifeste.json> [clé]` : écrit `manifeste.json.sig` ;
/// `update check <url>` : vérifie un manifeste publié.
fn update_cmd(action: &str, arg: Option<&str>) -> i32 {
    use akastan_link::update;
    let default_key = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".akastan-update.key");
    match action {
        "keygen" => {
            let path = arg.map(PathBuf::from).unwrap_or(default_key);
            if path.exists() {
                eprintln!("{} existe déjà : je ne l'écrase pas", path.display());
                return 1;
            }
            let Ok((sk, pk)) = update::keygen() else { return 1 };
            #[cfg(unix)]
            let written = {
                use std::io::Write;
                use std::os::unix::fs::OpenOptionsExt;
                std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).and_then(|mut f| f.write_all(sk.as_bytes()))
            };
            #[cfg(not(unix))]
            let written = std::fs::write(&path, sk.as_bytes());
            if let Err(e) = written {
                eprintln!("{e}");
                return 1;
            }
            println!("Clé privée : {} (à sauvegarder, jamais dans le dépôt)", path.display());
            println!("Clé publique, à mettre dans core/packaging/update-key.pub :\n{pk}");
            0
        }
        "sign" => {
            let Some(manifest) = arg else {
                eprintln!("akastand update sign <manifeste.json>");
                return 2;
            };
            let (Ok(m), Ok(sk)) = (std::fs::read(manifest), std::fs::read_to_string(default_key)) else {
                eprintln!("manifeste ou clé privée (~/.akastan-update.key) illisible");
                return 1;
            };
            match update::sign(&m, &sk) {
                Ok(sig) if std::fs::write(format!("{manifest}.sig"), &sig).is_ok() => {
                    println!("Signature écrite : {manifest}.sig");
                    0
                }
                Ok(_) => 1,
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "check" => {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio");
            match rt.block_on(update::available(arg.unwrap_or_default())) {
                Ok(Some(m)) => {
                    println!("Mise à jour {} disponible (signature vérifiée). {}", m.version, m.notes);
                    0
                }
                Ok(None) => {
                    println!("À jour (ou mises à jour non configurées).");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        _ => {
            eprintln!("akastand update keygen|sign|check");
            2
        }
    }
}

/// Redémarrage sur place (même processus, mêmes arguments) : les services relus, les appareils reconnectés.
fn reexec() {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if let Ok(exe) = std::env::current_exe() {
            let err = std::process::Command::new(exe).args(std::env::args().skip(1)).exec();
            tracing::error!(erreur = %err, "redémarrage impossible");
        }
    }
}

/// `akastand pair` : nouveau code d'appairage.
fn pair(layout: &Layout) -> i32 {
    let dir = layout.core_dir();
    let id = match akastan_link::Identity::load_or_create(&dir, "core") {
        Ok(i) => i,
        Err(e) => {
            eprintln!("identité du noyau : {e}");
            return 1;
        }
    };
    let code = devices::Devices::new(&dir).new_code();
    println!("Code d'appairage (10 minutes, usage unique) : {}", akastan_link::transport::pairing_code(&code.code, &id.fingerprint()));
    println!("Saisissez-le dans Akastan sur le nouvel appareil.");
    0
}

fn list_devices(layout: &Layout) -> i32 {
    for d in devices::Devices::new(&layout.core_dir()).list() {
        println!("{}  {:<24} {:<8} profil {}  appairé {}", d.id, d.name, d.platform, d.profile, akastan_core::store::from_ms(d.paired_at).format("%d/%m/%Y"));
    }
    0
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

/// `akastand selftest` : vérifie le cerveau par défaut (claude) et le pont MCP interne, sans micro ni trousseau.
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

/// `akastand selftest net` : réseau sans secret ni appel (météo, STUN, TLS et OPTIONS vers Linphone).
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


/// `akastand migrate [dossier backend]` : reprend les réglages de la version Python.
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
