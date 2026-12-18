//! Noyau d'Akastan : tourne en continu (service), sert les appareils par QUIC.
//!
//! - `akastand` : démarre tous les profils, écoute les appareils (`--listen 0.0.0.0:47470` par défaut).
//! - `akastand pair` : affiche un code d'appairage pour un nouvel appareil (valable 10 minutes).
//! - `akastand devices` : liste des appareils appairés.
//! - `akastand service install|uninstall` : démarrage automatique (LaunchAgent macOS, systemd Linux).
//! - `akastand update keygen|sign|check` : mises à jour signées (Ed25519).
//! - `akastand selftest [net|ton]`, `akastand migrate [dossier]`, `akastand --test-call[=linphone|ovh]`.
//! - `akastand mcp-bridge <adresse>` : pont MCP interne lancé par `claude` (jamais à la main).

mod accounts;
mod alarms;
mod attention;
mod autonomy_tools;
mod correlation;
mod memory_tools;
mod appareils;
mod alfred;
mod browser;
mod call;
mod code_mode;
mod corrections;
mod devices;
mod embedder;
mod engine;
mod fastpath;
mod learn;
mod text;
mod files;
mod widgets;
mod hub;
mod medic;
mod ollama;
mod personal;
mod phone;
mod remote_home;
mod screen;
mod server;
mod sms;
mod service;
mod shown;
mod sso;
mod system;
mod tasks;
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
    let filter = tracing_subscriber::EnvFilter::try_from_env("AKASTAN_LOG").unwrap_or_else(|_| "info,rsipstack=warn,whisper_rs=warn,hyper=warn,reqwest=warn,chromiumoxide=error".into());
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_target(false).try_init();
}

/// Adresse d'écoute : `ip:port`, ou une IP seule (port par défaut 47470).
fn listen_addr(v: &str) -> Option<SocketAddr> {
    let v = v.trim();
    v.parse().ok().or_else(|| v.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok().map(|ip| SocketAddr::new(ip, akastan_link::proto::PORT)))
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
        (Some("selftest"), Some("ton")) => std::process::exit(selftest_tone()),
        (Some("selftest"), Some("navigateur")) => std::process::exit(selftest_browser()),
        (Some("selftest"), Some("routeur")) => std::process::exit(selftest_router(&layout, args.get(2).map(String::as_str))),
        (Some("selftest"), Some("vitesse")) => std::process::exit(selftest_speed(&layout, args.get(2).map(String::as_str), args.get(3).map(String::as_str))),
        (Some("selftest"), _) => std::process::exit(selftest()),
        (Some("migrate"), _) => std::process::exit(migrate(&layout.settings_path(MAIN), args.get(1).map(PathBuf::from))),
        (Some("pair"), _) => std::process::exit(pair(&layout)),
        (Some("admin"), Some("promote")) => std::process::exit(promote(&layout, args.get(2).map(String::as_str))),
        (Some("devices"), _) => std::process::exit(list_devices(&layout)),
        (Some("banque-cle"), Some(file)) => std::process::exit(bank::key(&layout, file, args.get(2).map(String::as_str))),
        (Some("banque-relier"), Some(name)) => std::process::exit(bank::link(&layout, name, args.get(2).map(String::as_str).unwrap_or("FR"))),
        (Some("banque-code"), Some(url)) => std::process::exit(bank::code(&layout, url)),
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
        .or_else(|| std::env::var("AKASTAN_BIND").ok())
        .map(|v| listen_addr(&v))
        .unwrap_or_else(|| Some(SocketAddr::from(([0, 0, 0, 0], akastan_link::proto::PORT))))
        .unwrap_or_else(|| {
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
            let mut a = akastan_core::domain::Alert::new("test-appel", akastan_core::domain::Level::Urgent, "test", "Appel de test", "Ceci est un appel de test demandé par Monsieur pour vérifier la ligne. Rien d'autre à signaler.");
            a.reason = "appel de test".into();
            a.public_title = Some("un appel de test".into());
            hub.engine.phone.alert_on(a, only.as_deref()).await;
            tracing::info!("appel de test terminé");
            core.stop_all().await;
            exit_now(0);
        }
        let ep = match akastan_link::transport::server(&core.identity, listen).await {
            Ok(ep) => ep,
            Err(e) => {
                tracing::error!(erreur = %e, adresse = %listen, "écoute impossible");
                std::process::exit(1);
            }
        };
        // empreinte publique : un client de ce même Mac s'appaire sans rien saisir. Absente : premier démarrage avec
        // iroh, les appareils appairés avec l'ancienne liaison s'appairent de nouveau
        let id_file = core.layout.core_dir().join(akastan_link::client::CORE_ID_FILE);
        if !id_file.exists() && !core.devices.list().is_empty() {
            tracing::info!("nouvelle liaison (iroh) : les appareils s'appairent de nouveau");
            core.devices.forget_all();
        }
        let _ = std::fs::write(&id_file, core.identity.fingerprint());
        tracing::info!(adresse = %listen, empreinte = %akastan_link::transport::short_fingerprint(&core.identity.fingerprint()), "noyau prêt (joignable de partout)");
        if core.devices.list().is_empty() {
            // premier démarrage : un code pour le premier appareil (un client sur ce même Mac le lit tout seul)
            let (code, invitation) = core.new_pairing();
            tracing::info!(code = %code, invitation = %invitation, "aucun appareil : code d'appairage (10 min)");
        }
        let c = core.clone();
        let owner = core.clone();
        tokio::spawn(async move {
            // iroh suit seul les changements de réseau ; si l'écoute se ferme malgré tout, elle est recréée, sinon
            // le noyau continuerait de tourner sans plus accepter aucun appareil
            let mut ep = ep;
            loop {
                c.clone().serve(ep.clone()).await;
                tracing::warn!(adresse = %listen, "écoute du noyau interrompue : relance");
                ep.close().await;
                drop(ep);
                let mut wait = std::time::Duration::from_secs(1);
                ep = loop {
                    tokio::time::sleep(wait).await;
                    match akastan_link::transport::server(&owner.identity, listen).await {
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
/// `akastand admin promote <e-mail>` : rend la main à un administrateur sur un serveur sans écran.
fn promote(layout: &Layout, email: Option<&str>) -> i32 {
    let Some(email) = email.filter(|e| e.contains('@')) else {
        eprintln!("usage : akastand admin promote <e-mail>");
        return 2;
    };
    let accounts = accounts::Accounts::new(&layout.core_dir());
    let r = accounts.promote(email, |nick| {
        let id = layout.create(nick).map(|p| p.id).map_err(|e| e.to_string())?;
        if let Err(e) = server::copy_server(layout, MAIN, &id) {
            eprintln!("réglages du serveur non repris : {e}");
        }
        Ok(id)
    });
    match r {
        Ok(a) => {
            println!("{} est administrateur (compte {}, profil {}).", a.email, a.provider, a.profile);
            println!("Ses appareils le verront à leur prochaine liaison.");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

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
    // le code court suffit sur le même réseau ; l'invitation contient l'identité complète du noyau (serveur distant)
    println!("Invitation (serveur distant) : {}", akastan_link::transport::invitation(&code.code, &id.fingerprint()));
    println!("Saisissez l'un ou l'autre dans Alfred, « Rejoindre le serveur ».");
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

/// `akastand selftest vitesse` : trois répliques au vrai cerveau de la voix (réglages et trousseau de Monsieur),
/// délai jusqu'au premier mot de chacune ; le journal montre le cache des consignes (`usage du cerveau`).
/// `akastand selftest vitesse low [modèle]` : essaie un autre `reasoning_effort` (« - » : inchangé) ou modèle. Coûte trois tours du cerveau.
fn selftest_speed(layout: &akastan_core::profiles::Layout, effort: Option<&str>, model: Option<&str>) -> i32 {
    use akastan_brain::tools::{Tool, ToolBox};
    use serde_json::json;
    let s = match Settings::load(&layout.settings_path(MAIN)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("réglages : {e}");
            return 1;
        }
    };
    let vault = match akastan_core::secrets::Vault::for_profile(layout, MAIN) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("trousseau : {e}");
            return 1;
        }
    };
    let Some(mut provider) = s.providers.iter().find(|p| p.id == s.brain.voice_provider).cloned() else {
        eprintln!("cerveau de la voix introuvable : {}", s.brain.voice_provider);
        return 1;
    };
    if let Some(e) = effort.filter(|e| !e.is_empty() && *e != "-") {
        provider.reasoning_effort = e.into();
    }
    if let Some(m) = model {
        // un identifiant de fournisseur (« claude ») ou un modèle du fournisseur de la voix
        // « fournisseur:modèle » (« claude:claude-haiku-5-5 »), un fournisseur seul, ou un modèle du fournisseur de la voix
        let (id, model) = m.split_once(':').filter(|(id, _)| s.providers.iter().any(|p| p.id == *id)).map_or((m, None), |(i, mo)| (i, Some(mo)));
        match s.providers.iter().find(|p| p.id == id) {
            Some(p) => provider = p.clone(),
            None => provider.model = m.into(),
        }
        if let Some(mo) = model {
            provider.model = mo.into();
        }
    }
    println!("cerveau : {} ({}), réflexion : {}", provider.label, provider.model, if provider.reasoning_effort.is_empty() { "par défaut" } else { &provider.reasoning_effort });
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(async {
        let ok = |v: serde_json::Value| async move { v };
        let tools = ToolBox::new(vec![
            Tool::new("meteo", "Prévisions météo.", json!({"type": "object", "properties": {"jour": {"type": "integer"}}}), move |_, _| ok(json!({"demain": {"min": 3, "max": 9}}))),
            Tool::new("rappel_ajouter", "Ajouter un rappel.", json!({"type": "object", "properties": {"texte": {"type": "string"}, "quand": {"type": "string"}}}), move |_, _| ok(json!({"ok": true}))),
        ]);
        let system = akastan_brain::persona::home(&s.general.home_city);
        let mut session = match akastan_brain::open(&provider, &vault, system, tools).await {
            Ok(x) => x,
            Err(e) => {
                eprintln!("ouverture : {e}");
                return 1;
            }
        };
        for t in ["Bonjour Alfred.", "Quelle heure est-il à New York, à peu près ?", "Merci, ce sera tout."] {
            let (tx, mut rx) = unbounded_channel::<String>();
            let start = std::time::Instant::now();
            let first = tokio::spawn(async move {
                let mut first = None;
                let mut text = String::new();
                while let Some(x) = rx.recv().await {
                    if first.is_none() && !x.trim().is_empty() {
                        first = Some(start.elapsed());
                    }
                    text.push_str(&x);
                }
                (first, text)
            });
            let r = session.say(t, tx, tokio_util::sync::CancellationToken::new()).await;
            let (f, text) = first.await.unwrap_or_default();
            let f = f.map(|d| format!("{} ms", d.as_millis())).unwrap_or_else(|| "aucun mot".into());
            println!("« {t} » : premier mot {f}, total {} ms — {}{}", start.elapsed().as_millis(), text.trim(), r.err().map(|e| format!(" (erreur : {e})")).unwrap_or_default());
        }
        session.close().await;
        0
    })
}

/// `akastand selftest routeur [fournisseur]` : le cerveau de la conversation appelle-t-il `cerveau_fort` pour une
/// tâche de réflexion, et seulement pour elle ? Faux cerveau fort ; un tour réel par phrase.
fn selftest_router(layout: &akastan_core::profiles::Layout, provider_id: Option<&str>) -> i32 {
    use akastan_brain::tools::{Tool, ToolBox};
    use serde_json::json;
    let Ok(s) = Settings::load(&layout.settings_path(MAIN)) else { return 1 };
    let Ok(vault) = akastan_core::secrets::Vault::for_profile(layout, MAIN) else { return 1 };
    let id = provider_id.unwrap_or(&s.brain.voice_provider);
    let Some(provider) = s.providers.iter().find(|p| p.id == id).cloned() else { return 1 };
    println!("cerveau : {} ({})", provider.label, provider.model);
    let cases: [(&str, bool); 6] = [
        ("Quelle heure est-il ?", false),
        ("Rappelle-moi d'appeler ma mère demain à 18 h.", false),
        ("Montre-moi la météo de demain.", false),
        ("Rédige une réponse ferme mais polie à mon propriétaire qui refuse de rendre ma caution, en citant la loi.", true),
        ("Compare un prêt à 3,2 % sur 20 ans et à 3,6 % sur 15 ans pour 200 000 euros, lequel coûte le moins au total ?", true),
        ("Planifie mon déménagement à Bordeaux le mois prochain, étape par étape.", true),
    ];
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(async {
        let mut failed = 0;
        for (said, want) in cases {
            let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let c2 = called.clone();
            let ok = |v: serde_json::Value| async move { v };
            let tools = ToolBox::new(vec![
                Tool::new("cerveau_fort", "Confie à un cerveau plus réfléchi (plus lent, quelques secondes) une tâche qui demande du raisonnement : rédiger un mail délicat, analyser un long document, planifier en plusieurs étapes, comparer des options, un calcul ou un problème difficile. Jamais pour une question simple, un affichage, un rappel ou un réglage : fais-les toi-même. Il a les mêmes outils que toi et agit lui-même ; tu dis ensuite son résultat, brièvement.", json!({"type": "object", "required": ["consigne"], "properties": {"consigne": {"type": "string"}}}), move |_, _| {
                    c2.store(true, std::sync::atomic::Ordering::Relaxed);
                    async { json!({"resultat": "C'est fait, Monsieur : tout est prêt."}) }
                }),
                Tool::new("rappel_ajouter", "Ajouter un rappel.", json!({"type": "object", "properties": {"texte": {"type": "string"}, "quand": {"type": "string"}}}), move |_, _| ok(json!({"ok": true}))),
                Tool::new("meteo", "Prévisions météo.", json!({"type": "object", "properties": {"jour": {"type": "integer"}}}), move |_, _| ok(json!({"demain": {"min": 3, "max": 9}}))),
                Tool::new("hud_afficher", "Affiche une carte sur l'écran de Monsieur.", json!({"type": "object", "properties": {"titre": {"type": "string"}, "lignes": {"type": "array", "items": {"type": "string"}}}}), move |_, _| ok(json!({"ok": true, "affiche": true}))),
            ]);
            let system = akastan_brain::persona::home(&s.general.home_city);
            let Ok(mut session) = akastan_brain::open(&provider, &vault, system, tools).await else { return 1 };
            let (tx, mut rx) = unbounded_channel::<String>();
            let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let t = std::time::Instant::now();
            let _ = session.say(said, tx, tokio_util::sync::CancellationToken::new()).await;
            let _ = drain.await;
            session.close().await;
            let got = called.load(std::sync::atomic::Ordering::Relaxed);
            failed += usize::from(got != want);
            println!("{} « {said} » : cerveau fort {} (attendu {}), {} ms", if got == want { "OK " } else { "NON" }, if got { "appelé" } else { "non" }, if want { "oui" } else { "non" }, t.elapsed().as_millis());
        }
        println!("{} / 6 réussis", 6 - failed);
        i32::from(failed > 0)
    })
}

/// `akastand selftest ton` : jeu d'essai du ton d'Alfred avec le cerveau par défaut et de faux outils. Après un
/// accord, il confirme en quelques mots sans redire la consigne ; ce qui s'affiche n'est pas décrit à voix haute.
/// À relancer à chaque changement des consignes (un tour du cerveau par réplique).
fn selftest_tone() -> i32 {
    use akastan_brain::tools::{Tool, ToolBox};
    use serde_json::json;
    struct Case {
        name: &'static str,
        turns: &'static [&'static str],
        max_words: usize,
        forbidden: &'static [&'static str],
    }
    let cases = [
        Case { name: "consigne confirmée sans la redire", turns: &["Fais-moi le débrief tous les soirs à 19 h 30."], max_words: 6, forbidden: &["19", "soir", "débrief"] },
        Case { name: "accord après une proposition", turns: &["Il faudrait que je pense à rappeler le dentiste.", "Oui, demain à 10 h."], max_words: 6, forbidden: &["10", "dentiste", "demain"] },
        Case { name: "affichage sans description", turns: &["Montre-moi la météo de demain."], max_words: 4, forbidden: &["pluie", "degré", "°", "nuage", "soleil"] },
        Case { name: "trajet affiché, une phrase au plus", turns: &["Combien de temps pour aller à la gare Part-Dieu ?"], max_words: 14, forbidden: &["tournez", "prenez", "puis", "carte"] },
    ];
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(async {
        let provider = akastan_core::settings::Provider::defaults()[0].clone();
        let system = format!("{}\n{}", akastan_brain::persona::PERSONA, akastan_brain::persona::home("Lyon"));
        let mut failed = 0;
        for c in &cases {
            let ok = |v: serde_json::Value| async move { v };
            let tools = ToolBox::new(vec![
                Tool::new("horaire_programmer", "Régler l'heure du débrief ou du briefing.", json!({"type": "object", "properties": {"quoi": {"type": "string"}, "heure": {"type": "string"}}}), move |_, _| ok(json!({"ok": true}))),
                Tool::new("rappel_ajouter", "Ajouter un rappel.", json!({"type": "object", "properties": {"texte": {"type": "string"}, "quand": {"type": "string"}}}), move |_, _| ok(json!({"ok": true}))),
                Tool::new("meteo", "Prévisions météo.", json!({"type": "object", "properties": {"jour": {"type": "integer"}}}), move |_, _| ok(json!({"demain": {"min": 3, "max": 9, "ciel": "pluie le matin, éclaircies l'après-midi"}}))),
                Tool::new("hud_afficher", "Affiche une carte sur l'écran de Monsieur.", json!({"type": "object", "properties": {"titre": {"type": "string"}, "lignes": {"type": "array", "items": {"type": "string"}}}}), move |_, _| ok(json!({"ok": true, "affiche": true}))),
                Tool::new("trajet_afficher", "Calcule un trajet et l'affiche sur une vraie carte.", json!({"type": "object", "properties": {"destination": {"type": "string"}}}), move |_, _| ok(json!({"ok": true, "duree": "18 min en voiture", "affiche": true, "etapes": ["prenez le quai", "tournez à droite rue Garibaldi", "puis la gare"]}))),
            ]);
            let mut s = match akastan_brain::open(&provider, &Vault::in_memory(), system.clone(), tools).await {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("ouverture : {e}");
                    return 1;
                }
            };
            let mut last = String::new();
            for t in c.turns {
                let (tx, mut rx) = unbounded_channel::<String>();
                let collect = tokio::spawn(async move {
                    let mut text = String::new();
                    while let Some(t) = rx.recv().await {
                        text.push_str(&t);
                    }
                    text
                });
                let _ = s.say(t, tx, tokio_util::sync::CancellationToken::new()).await;
                last = collect.await.unwrap_or_default();
            }
            s.close().await;
            let words = last.split_whitespace().count();
            let low = last.to_lowercase();
            let bad: Vec<&str> = c.forbidden.iter().copied().filter(|f| low.contains(f)).collect();
            let pass = words <= c.max_words && bad.is_empty();
            failed += usize::from(!pass);
            println!("{} {} — « {} » ({words} mots{})", if pass { "OK " } else { "NON" }, c.name, last.trim(), if bad.is_empty() { String::new() } else { format!(", redit : {}", bad.join(", ")) });
        }
        println!("{} / {} réussis", cases.len() - failed, cases.len());
        i32::from(failed > 0)
    })
}

/// `akastand selftest net` : réseau sans secret ni appel (météo, STUN, TLS et OPTIONS vers Linphone).
/// Branchement d'Enable Banking, une fois (noyau arrêté : le trousseau est réécrit ici).
mod bank {
    use akastan_connectors::enablebanking::{EnableBanking, add_session, check_key, code_from_url, compact_key};
    use akastan_core::profiles::{Layout, MAIN};
    use akastan_core::secrets::{Vault, names};
    use akastan_core::settings::Settings;

    fn vault(layout: &Layout) -> Option<Vault> {
        Vault::for_profile(layout, MAIN).map_err(|e| eprintln!("trousseau indisponible : {e}")).ok()
    }

    fn client(layout: &Layout, v: &Vault) -> Option<EnableBanking> {
        let s = Settings::load(&layout.settings_path(MAIN)).ok()?;
        let Some(key) = v.get(names::ENABLEBANKING_KEY) else {
            eprintln!("clé absente : akastand banque-cle <fichier.pem>");
            return None;
        };
        if s.bank.enablebanking_app_id.is_empty() {
            eprintln!("identifiant d'application absent : akastand banque-cle <fichier.pem> <identifiant>");
            return None;
        }
        Some(EnableBanking::new(akastan_connectors::http_client(), &s.bank.enablebanking_app_id, key))
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio")
    }

    /// `akastand banque-cle <fichier.pem> [identifiant]` : la clé privée va dans le trousseau (jamais affichée).
    /// Sans identifiant, le nom du fichier (`<identifiant>.pem`, comme l'exporte Enable Banking).
    pub fn key(layout: &Layout, file: &str, app_id: Option<&str>) -> i32 {
        let path = std::path::Path::new(file);
        let Ok(pem) = std::fs::read_to_string(path) else {
            eprintln!("fichier illisible : {file}");
            return 1;
        };
        if let Err(e) = check_key(&pem) {
            eprintln!("{e}");
            return 1;
        }
        let id = app_id.map(String::from).or_else(|| path.file_stem().map(|s| s.to_string_lossy().to_string())).unwrap_or_default();
        if id.len() != 36 || !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            eprintln!("identifiant d'application invalide : {id}");
            return 1;
        }
        let Some(v) = vault(layout) else { return 1 };
        let Ok(line) = compact_key(&pem) else { return 1 };
        if let Err(e) = v.set(names::ENABLEBANKING_KEY, &line) {
            eprintln!("trousseau : {e}");
            return 1;
        }
        let sp = layout.settings_path(MAIN);
        let mut s = Settings::load(&sp).unwrap_or_default();
        s.bank.enablebanking_app_id = id.clone();
        if let Err(e) = s.save(&sp) {
            eprintln!("réglages : {e}");
            return 1;
        }
        println!("Clé Enable Banking rangée dans le trousseau, application {id}. Le fichier .pem peut être supprimé.");
        0
    }

    /// `akastand banque-relier <banque> [pays]` : ouvre l'autorisation de la banque dans le navigateur.
    pub fn link(layout: &Layout, name: &str, country: &str) -> i32 {
        let Some(v) = vault(layout) else { return 1 };
        let Some(eb) = client(layout, &v) else { return 1 };
        rt().block_on(async {
            let banks = match eb.banks(country).await {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            };
            let want = akastan_voice::text::normalize(name);
            let found: Vec<&(String, i64)> = banks.iter().filter(|(n, _)| akastan_voice::text::normalize(n).contains(&want)).collect();
            let Some((bank, max)) = (match found.as_slice() {
                [one] => Some(*one),
                many => many.iter().find(|(n, _)| akastan_voice::text::normalize(n) == want).copied(),
            }) else {
                eprintln!("banque « {name} » introuvable ou ambiguë. Banques ({country}) :");
                for (n, _) in banks.iter().filter(|(n, _)| found.is_empty() || found.iter().any(|(f, _)| f == n)) {
                    eprintln!("  {n}");
                }
                return 1;
            };
            let state = uuid_like();
            if let Err(e) = v.set(names::ENABLEBANKING_STATE, &state) {
                eprintln!("trousseau : {e}");
                return 1;
            }
            match eb.start(bank, country, *max, &state).await {
                Ok(url) => {
                    let _ = std::process::Command::new("/usr/bin/open").arg(&url).status();
                    println!("Autorisation de {bank} ouverte dans le navigateur ({} jours d'accès).", max / 86_400);
                    println!("À la fin, la page « localhost » ne s'affiche pas : c'est normal. Copiez son adresse puis :");
                    println!("  akastand banque-code '<adresse>'");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        })
    }

    /// `akastand banque-code '<adresse>'` : le code de retour devient l'accès aux comptes.
    pub fn code(layout: &Layout, url: &str) -> i32 {
        let Some(v) = vault(layout) else { return 1 };
        let Some(eb) = client(layout, &v) else { return 1 };
        let Some((code, state)) = code_from_url(url) else {
            eprintln!("aucun code dans cette adresse (autorisation refusée ou adresse incomplète)");
            return 1;
        };
        // l'état doit être celui de notre demande : une adresse venue d'ailleurs est refusée
        if v.get(names::ENABLEBANKING_STATE).is_none_or(|s| s.expose() != state) {
            eprintln!("cette adresse ne correspond pas à l'autorisation demandée : relancez banque-relier");
            return 1;
        }
        rt().block_on(async {
            match eb.session(&code).await {
                Ok(sess) => {
                    let all = add_session(v.get(names::ENABLEBANKING_SESSION).as_ref().map(|s| s.expose()), sess.clone());
                    if let Err(e) = v.set(names::ENABLEBANKING_SESSION, &all.to_string()) {
                        eprintln!("trousseau : {e}");
                        return 1;
                    }
                    let _ = v.delete(names::ENABLEBANKING_STATE);
                    println!("{} reliée : {} compte(s), accès jusqu'au {}.", sess["banque"].as_str().unwrap_or("Banque"), sess["accounts"].as_array().map_or(0, |a| a.len()), sess["valid_until"].as_str().unwrap_or("?").get(..10).unwrap_or("?"));
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        })
    }

    /// Jeton d'état aléatoire (128 bits).
    fn uuid_like() -> String {
        let mut b = [0u8; 16];
        let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
}

/// Navigateur du noyau : ouvre une page, la lit, clique un lien, puis s'arrête (profil temporaire effacé).
fn selftest_browser() -> i32 {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio");
    rt.block_on(async {
        let dir = std::env::temp_dir().join(format!("akastan-navigateur-{}", std::process::id()));
        let (hud, _rx) = tokio::sync::mpsc::unbounded_channel();
        let b = browser::CoreBrowser::new(dir.clone(), akastan_core::secrets::Vault::in_memory(), hud);
        let mut ok = true;
        let t0 = std::time::Instant::now();
        match b.open("https://example.com").await {
            Ok(v) => println!("ouverture ({} ms) :\n{}", t0.elapsed().as_millis(), v["page"].as_str().unwrap_or_default()),
            Err(e) => {
                ok = false;
                println!("ouverture : ÉCHEC {e}");
            }
        }
        match b.click(1).await {
            Ok(v) => println!("après clic [1] : {}", v["adresse"]),
            Err(e) => println!("clic : {e}"),
        }
        match b.open("http://192.168.1.1").await {
            Err(e) => println!("réseau local : {e}"),
            Ok(_) => {
                ok = false;
                println!("réseau local : ÉCHEC, ouvert");
            }
        }
        b.close().await;
        let _ = std::fs::remove_dir_all(&dir);
        if ok { 0 } else { 1 }
    })
}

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

#[cfg(test)]
mod listen_tests {
    use super::listen_addr;

    #[test]
    fn listen_address_accepts_ip_alone_or_with_port() {
        assert_eq!(listen_addr("0.0.0.0").unwrap().to_string(), "0.0.0.0:47470");
        assert_eq!(listen_addr("192.168.1.5:5000").unwrap().to_string(), "192.168.1.5:5000");
        assert_eq!(listen_addr("::").unwrap().to_string(), "[::]:47470");
        assert_eq!(listen_addr("[::]:47471").unwrap().to_string(), "[::]:47471");
        assert!(listen_addr("serveur.fr").is_none());
    }
}
