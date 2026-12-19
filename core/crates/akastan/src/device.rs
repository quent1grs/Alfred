//! L'appareil : appairage, liaison avec le noyau (reconnexion automatique), écoute, voix d'Alfred, présence,
//! lignes locales d'Alfred Medic.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use akastan_core::hud::{HudCommand, HudEvent};
use akastan_core::settings::Settings;
use akastan_link::client::{local_core_dir, local_pairing_code};
use akastan_link::proto::{Check, Health, ProfileChoice, Request, Response, ToClient, ToCore, VERSION};
use akastan_link::transport::{self, ClientEndpoint, Expect, Identity};
use akastan_link::{ClientConfig, Remote};
use akastan_ui::{LinkState, LocalChecks, PairRequest};
use akastan_voice::audio::{AudioOut, Speaker};
use akastan_voice::home::{Ears, Heard};
use akastan_voice::mouth::Mouth;
use tokio::sync::{Notify, mpsc, watch};

pub struct Device {
    pub identity: Identity,
    /// Point d'accès iroh, créé à la première connexion et gardé (les connexions en dépendent).
    pub endpoint: tokio::sync::OnceCell<ClientEndpoint>,
    pub config_path: PathBuf,
    pub state: watch::Sender<LinkState>,
    pub remote: Remote,
    pub hud: mpsc::UnboundedSender<HudCommand>,
    pub mouth: Option<Arc<Mouth>>,
    pub conversation: watch::Sender<bool>,
    pub local: LocalChecks,
    /// Réglages d'écoute reçus du noyau.
    pub barge_in: Arc<AtomicBool>,
    pub wake_word: Arc<AtomicBool>,
    /// Empreinte de la voix de Monsieur (coffre du noyau), relue à chaque changement.
    pub voice_id: Arc<std::sync::RwLock<Option<akastan_voice::speaker::VoiceId>>>,
    /// Mode open space (Réglages → Voix, ou carte proposée au bruit).
    pub open_space: Arc<AtomicBool>,
    pub smart_turn: Arc<AtomicBool>,
    pub unload_idle: Arc<AtomicBool>,
    pub scribe: Arc<AtomicBool>,
    pub stt_choice: watch::Sender<Option<String>>,
    pub paired: Notify,
}

fn name() -> String {
    std::env::var("AKASTAN_DEVICE_NAME").ok().filter(|n| !n.is_empty()).unwrap_or_else(|| {
        let host = std::process::Command::new("hostname").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        if host.is_empty() { "Appareil".into() } else { host.trim_end_matches(".local").to_string() }
    })
}

fn platform() -> &'static str {
    std::env::consts::OS
}

fn local_check(local: &LocalChecks, name: &str, health: Health, latency_ms: Option<u32>, detail: impl Into<String>) {
    let mut l = local.lock().unwrap();
    l.retain(|c| c.name != name);
    l.push(Check { name: name.into(), place: "cet appareil".into(), cloud: false, health, latency_ms, detail: detail.into(), group: "appareil".into() });
}

/// Adresse directe facultative (« hôte:port ») : vide, le noyau est joint par son empreinte seule.
async fn hint(core: &str) -> Option<SocketAddr> {
    if core.trim().is_empty() {
        return None;
    }
    tokio::net::lookup_host(core).await.ok().and_then(|mut a| a.next())
}

impl Device {
    async fn endpoint(&self) -> Result<&ClientEndpoint, String> {
        self.endpoint.get_or_try_init(|| transport::client(&self.identity)).await.map_err(|e| e.to_string())
    }

    fn set_state(&self, f: impl FnOnce(&mut LinkState)) {
        self.state.send_modify(f);
    }

    /// Appairage : code court (noyau cherché sur le réseau local) ou invitation (noyau joint de partout), puis code
    /// à usage unique. `core` : adresse directe facultative.
    pub async fn pair(&self, core: &str, code: &str, profile: ProfileChoice, trust_new: bool) -> Result<String, String> {
        if transport::parse_pairing_code(code).is_none()
            && let Some(domain) = transport::server_domain(code)
        {
            return self.join(&domain, trust_new).await;
        }
        let (_, expect) = transport::parse_pairing_code(code).ok_or("Saisissez l'adresse du serveur (akastan.exemple.fr), un code du noyau ou une invitation « akastan:… ».")?;
        let ep = self.endpoint().await?;
        let conn = tokio::time::timeout(Duration::from_secs(20), ep.connect(&expect, hint(core).await))
            .await
            .map_err(|_| "noyau injoignable : délai dépassé".to_string())?
            .map_err(|e| match e {
                akastan_link::LinkError::WrongCore => "Ce n'est pas le noyau du code (ou une interception sur le réseau).".to_string(),
                other => format!("noyau injoignable : {other}"),
            })?;
        let core_fp = transport::peer_fingerprint(&conn).ok_or("empreinte du noyau illisible")?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(|e| e.to_string())?;
        transport::send(&mut send, &ToCore::Pair { code: code.into(), device: name(), platform: platform().into(), profile }).await.map_err(|e| e.to_string())?;
        let answer: Option<ToClient> = transport::recv(&mut recv).await.map_err(|e| e.to_string())?;
        conn.close(0u32.into(), b"appaire");
        match answer {
            Some(ToClient::Paired { profile, nickname }) => {
                let cfg = ClientConfig { core: core.into(), core_fingerprint: core_fp, profile, device_name: name(), link: akastan_link::client::LINK_VERSION, server: String::new() };
                cfg.save(&self.config_path).map_err(|e| e.to_string())?;
                self.set_state(|s| {
                    s.paired = true;
                    s.problem.clear();
                });
                self.paired.notify_waiters();
                Ok(nickname)
            }
            Some(ToClient::Refused { reason }) => Err(reason),
            _ => Err("réponse inattendue du noyau".into()),
        }
    }

    /// Serveur hébergé : empreinte lue dans son DNS (épinglée ensuite), essai de connexion, puis l'appareil attend
    /// en salle d'attente qu'on se connecte à un compte (aucun code d'appairage).
    async fn join(&self, domain: &str, trust_new: bool) -> Result<String, String> {
        let id = transport::resolve_server(domain).await?;
        if let Some(old) = ClientConfig::load(&self.config_path)
            && old.server == domain
            && old.core_fingerprint != id
        {
            if !trust_new {
                tracing::warn!(serveur = %domain, "empreinte du serveur changée : connexion refusée");
                self.set_state(|s| s.identity_alert = domain.to_string());
                return Err(akastan_link::client::identity_changed(domain));
            }
            tracing::warn!(serveur = %domain, "nouvelle empreinte du serveur acceptée par Monsieur");
        }
        let ep = self.endpoint().await?;
        let conn = tokio::time::timeout(Duration::from_secs(20), ep.connect(&Expect::Pinned(id.clone()), None))
            .await
            .map_err(|_| format!("{domain} ne répond pas : délai dépassé"))?
            .map_err(|e| format!("{domain} injoignable : {e}"))?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(|e| e.to_string())?;
        transport::send(&mut send, &ToCore::Hello { version: VERSION, device: name(), platform: platform().into() }).await.map_err(|e| e.to_string())?;
        let answer: Option<ToClient> = transport::recv(&mut recv).await.map_err(|e| e.to_string())?;
        conn.close(0u32.into(), b"essai");
        match answer {
            Some(ToClient::Welcome { nickname, .. }) => {
                let cfg = ClientConfig { core: String::new(), core_fingerprint: id, profile: String::new(), device_name: name(), link: akastan_link::client::LINK_VERSION, server: domain.into() };
                cfg.save(&self.config_path).map_err(|e| e.to_string())?;
                tracing::info!(serveur = %domain, "serveur rejoint (empreinte épinglée)");
                self.set_state(|s| {
                    s.paired = true;
                    s.problem.clear();
                    s.identity_alert.clear();
                });
                self.paired.notify_waiters();
                Ok(nickname)
            }
            Some(ToClient::Refused { reason }) => Err(reason),
            _ => Err("réponse inattendue du serveur".into()),
        }
    }

    /// Le serveur reste injoignable : son domaine annonce-t-il une autre empreinte que celle épinglée ?
    async fn server_changed(cfg: &ClientConfig) -> bool {
        !cfg.server.is_empty() && transport::resolve_server(&cfg.server).await.is_ok_and(|id| id != cfg.core_fingerprint)
    }

    /// Noyau sur ce même Mac (même compte) : appairage sans saisie au profil principal.
    async fn auto_pair(&self) -> bool {
        let Some(dir) = local_core_dir() else { return false };
        let Some(code) = local_pairing_code(&dir) else { return false };
        let core = format!("127.0.0.1:{}", akastan_link::proto::PORT);
        match self.pair(&core, &code, ProfileChoice::Existing { id: akastan_core::profiles::MAIN.into() }, false).await {
            Ok(_) => {
                tracing::info!("appairé au noyau local");
                true
            }
            Err(e) => {
                tracing::debug!(erreur = %e, "appairage local");
                false
            }
        }
    }

    /// Liaison seule (sans écoute ni voix) : `akastan medic`.
    pub async fn run_link_only(self: Arc<Self>, events: mpsc::UnboundedReceiver<HudEvent>, pairs: mpsc::UnboundedReceiver<PairRequest>) {
        self.run_with(events, pairs, false).await
    }

    pub async fn run(self: Arc<Self>, events: mpsc::UnboundedReceiver<HudEvent>, pairs: mpsc::UnboundedReceiver<PairRequest>) {
        self.run_with(events, pairs, true).await
    }

    async fn run_with(self: Arc<Self>, mut events: mpsc::UnboundedReceiver<HudEvent>, mut pairs: mpsc::UnboundedReceiver<PairRequest>, listen: bool) {
        // demandes d'appairage de l'assistant
        let me = self.clone();
        tokio::spawn(async move {
            while let Some(p) = pairs.recv().await {
                let r = me.pair(&p.core, &p.code, p.profile, p.trust_new).await;
                let _ = p.reply.send(r);
            }
        });
        // clics, menu, raccourci → noyau
        let (remote, mouth, open_space) = (self.remote.clone(), self.mouth.clone(), self.open_space.clone());
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                // mode open space accepté sur la carte du HUD : appliqué ici tout de suite, panneau des modes du micro
                if let HudEvent::Action { name, .. } = &ev
                    && name == "akastan.open_space.activer"
                    && !open_space.swap(true, Ordering::Relaxed)
                {
                    akastan_ui::mic_modes::show();
                }
                // « chut » : silence immédiat sur l'appareil, sans attendre le noyau
                if ev == HudEvent::Hush
                    && let Some(m) = &mouth {
                        m.speaker().flush();
                    }
                remote.send(ToCore::Event(ev));
            }
        });
        // présence : inactivité de cet appareil, toutes les 15 s
        let remote = self.remote.clone();
        tokio::spawn(async move {
            loop {
                remote.send(ToCore::Activity { idle_secs: akastan_ui::idle::idle_secs() });
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        });
        // onde du HUD : niveau de ce qui sort du haut-parleur
        if let Some(m) = self.mouth.clone() {
            let hud = self.hud.clone();
            tokio::spawn(async move {
                loop {
                    let sp = m.speaker();
                    if sp.pending_secs() > 0.0 {
                        let _ = hud.send(HudCommand::Level(sp.level()));
                    }
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
            });
        }
        // écoute (modèles téléchargés au premier lancement)
        if listen {
            let me = self.clone();
            tokio::spawn(async move { me.ears().await });
        }

        let mut backoff = Duration::from_secs(1);
        // échecs de suite, et dernière vérification du DNS (au plus toutes les 10 min)
        let (mut failures, mut dns_checked, mut alert) = (0u32, None::<Instant>, false);
        loop {
            let Some(cfg) = ClientConfig::load(&self.config_path) else {
                self.set_state(|s| s.paired = false);
                // un noyau peut apparaître sur ce Mac (installé depuis l'assistant) : appairage local dès qu'il est prêt
                if self.auto_pair().await {
                    continue;
                }
                tokio::select! {
                    _ = self.paired.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                }
                continue;
            };
            self.set_state(|s| s.paired = true);
            let t0 = Instant::now();
            let ep = match self.endpoint().await {
                Ok(e) => e,
                Err(e) => {
                    self.set_state(|s| s.problem = format!("réseau indisponible : {e}"));
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
            };
            // une tentative bloquée (réveil de veille, réseau qui change) ne doit pas figer la reconnexion ; hors de
            // la maison, la première fois passe par un relais : un peu plus long
            let attempt = tokio::time::timeout(Duration::from_secs(15), ep.connect(&Expect::Pinned(cfg.core_fingerprint.clone()), hint(&cfg.core).await)).await;
            let attempt = attempt.unwrap_or_else(|_| Err(akastan_link::transport::LinkError::Io("délai de connexion dépassé".into())));
            let place = if cfg.core.is_empty() { "par son empreinte".to_string() } else { cfg.core.clone() };
            match attempt {
                Ok(conn) => {
                    backoff = Duration::from_secs(1);
                    failures = 0;
                    alert = false;
                    self.set_state(|s| s.identity_alert.clear());
                    local_check(&self.local, "Liaison avec le noyau", Health::Ok, Some(t0.elapsed().as_millis() as u32), place);
                    self.session(conn).await;
                }
                Err(e) => {
                    local_check(&self.local, "Liaison avec le noyau", Health::Down, None, e.to_string());
                    failures += 1;
                    let fresh = failures >= 3 && dns_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(600)) && {
                        dns_checked = Some(Instant::now());
                        Self::server_changed(&cfg).await
                    };
                    let changed = alert || fresh;
                    alert = changed;
                    self.set_state(|s| {
                        s.connected = false;
                        s.problem = if changed { akastan_link::client::identity_changed(&cfg.server) } else { "noyau injoignable : nouvel essai…".to_string() };
                        s.identity_alert = if changed { cfg.server.clone() } else { String::new() };
                    });
                    if fresh {
                        tracing::warn!(serveur = %cfg.server, "le DNS annonce une autre empreinte que celle épinglée");
                    }
                }
            }
            self.remote.set_link(None);
            let _ = self.conversation.send(false);
            self.set_state(|s| s.connected = false);
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    }

    async fn session(&self, conn: akastan_link::transport::Connection) {
        let Ok((mut send, mut recv)) = conn.open_bi().await else { return };
        if transport::send(&mut send, &ToCore::Hello { version: VERSION, device: name(), platform: platform().into() }).await.is_err() {
            return;
        }
        match transport::recv::<ToClient>(&mut recv).await {
            Ok(Some(ToClient::Welcome { nickname, onboarded, account, accounts_required, .. })) => {
                self.set_state(|s| {
                    s.connected = true;
                    s.nickname = nickname;
                    s.onboarded = onboarded;
                    s.account = account;
                    s.accounts_required = accounts_required;
                    s.problem.clear();
                });
            }
            Ok(Some(ToClient::Refused { reason })) => {
                tracing::warn!(raison = %reason, "noyau : connexion refusée");
                if reason.contains("inconnu") {
                    // appareil retiré : on repart de l'appairage
                    let _ = std::fs::remove_file(&self.config_path);
                }
                self.set_state(|s| s.problem = reason);
                return;
            }
            _ => return,
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<ToCore>();
        self.remote.set_link(Some(tx));
        let writer = tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let t0 = std::time::Instant::now();
                if transport::send(&mut send, &m).await.is_err() {
                    break;
                }
                // minutage (genre et durée seulement) : la phrase écrite sur la liaison ; tout envoi lent aussi
                let ms = t0.elapsed().as_millis() as u64;
                if matches!(m, ToCore::Utterance { .. }) || ms > 50 {
                    tracing::info!(genre = m.kind(), ms, "minutage : écrit sur la liaison");
                }
            }
        });
        // voix d'Alfred
        let voice = self.mouth.clone().map(|m| {
            let conn = conn.clone();
            tokio::spawn(async move {
                let Ok(mut uni) = conn.accept_uni().await else { return };
                while let Ok(Some((generation, packet))) = transport::recv_voice(&mut uni).await {
                    m.play(generation, &packet);
                }
            })
        });
        // réglages d'écoute
        let remote = self.remote.clone();
        let flags = self.flags();
        tokio::spawn(async move {
            if let Ok(Response::Settings { settings, .. }) = remote.call(Request::Settings).await {
                apply_listening(&settings, &flags);
                akastan_ui::services::Profile::sync_from(&settings.general);
            }
            refresh_map_key(&remote).await;
            let _ = remote.call(Request::VoiceId).await; // réponse appliquée à la réception
        });
        tracing::info!("liaison avec le noyau établie");
        let eyes = tokio::spawn(eyes(self.remote.clone(), self.conversation.subscribe()));
        // mode apprentissage en cours : drapeau d'arrêt du relevé
        let mut learning: Option<Arc<AtomicBool>> = None;
        loop {
            match transport::recv::<ToClient>(&mut recv).await {
                Ok(Some(ToClient::Hud(HudCommand::SettingsChanged))) => {
                    // Alfred a changé un réglage (ou l'a annulé) : relu tout de suite, puis la fenêtre ouverte suit
                    let (remote, flags, hud) = (self.remote.clone(), self.flags(), self.hud.clone());
                    tokio::spawn(async move {
                        if let Ok(Response::Settings { settings, .. }) = remote.call(Request::Settings).await {
                            apply_listening(&settings, &flags);
                            akastan_ui::services::Profile::sync_from(&settings.general);
                        }
                        let _ = hud.send(HudCommand::SettingsChanged);
                    });
                }
                Ok(Some(ToClient::Hud(cmd))) => {
                    if let HudCommand::Presence(p) = &cmd {
                        tracing::info!(etat = ?p, "minutage : HUD, présence d'Alfred");
                    }
                    let _ = self.hud.send(cmd);
                }
                Ok(Some(ToClient::Conversation { active })) => {
                    tracing::info!(active, "minutage : conversation");
                    let _ = self.conversation.send(active);
                }
                Ok(Some(ToClient::Flush { generation })) => {
                    if let Some(m) = &self.mouth {
                        m.flush(generation);
                    }
                }
                Ok(Some(ToClient::Reply { id, result })) => {
                    if let Ok(Response::Settings { settings, .. }) = &result {
                        apply_listening(settings, &self.flags());
                        // clé MapTiler peut-être ajoutée ou retirée dans les réglages
                        let remote = self.remote.clone();
                        tokio::spawn(async move {
                            refresh_map_key(&remote).await;
                            let _ = remote.call(Request::VoiceId).await;
                        });
                    }
                    // empreinte de la voix : relue à la connexion, aux réglages et après chaque enregistrement
                    if let Ok(Response::VoiceId { id }) = &result {
                        let parsed = id.as_deref().and_then(|j| serde_json::from_str::<akastan_voice::speaker::VoiceId>(j).ok());
                        // empreinte d'un ancien modèle (autre taille) : inutilisable, à refaire dans Réglages → Voix
                        let stale = parsed.as_ref().is_some_and(|v| !v.compatible());
                        if stale {
                            tracing::warn!("empreinte de la voix d'un ancien modèle : à refaire (Réglages → Voix)");
                        }
                        let parsed = parsed.filter(|v| v.compatible());
                        tracing::info!(enregistree = parsed.is_some(), "empreinte de la voix");
                        *self.voice_id.write().unwrap() = parsed;
                    }
                    self.remote.resolve(id, result);
                }
                Ok(Some(ToClient::Learn { on })) => {
                    // déjà en train de relever : rien à faire (le noyau le redit chaque minute pendant la période)
                    if on && learning.as_ref().is_some_and(|l| !l.load(Ordering::Relaxed)) {
                        continue;
                    }
                    if let Some(old) = learning.take() {
                        old.store(true, Ordering::Relaxed);
                    }
                    if on {
                        let stop = Arc::new(AtomicBool::new(false));
                        learning = Some(stop.clone());
                        let remote = self.remote.clone();
                        tokio::task::spawn_blocking(move || crate::learn::record(stop, |steps| {
                            remote.send(ToCore::Learned { steps });
                        }));
                    }
                }
                Ok(Some(ToClient::Act { id, app, geste, cible, texte })) => {
                    // geste d'Alfred dans une app (savoir-faire refait, déjà validé par le noyau)
                    let remote = self.remote.clone();
                    tokio::task::spawn_blocking(move || remote.send(ToCore::Acted { id, result: crate::learn::act(&app, &geste, &cible, &texte) }));
                }
                Ok(Some(ToClient::System { id, cmd })) => {
                    // message, appel, Raccourci : exécuté jusqu'au bout, le résultat réel repart au noyau
                    let remote = self.remote.clone();
                    tokio::task::spawn_blocking(move || {
                        let result = akastan_core::system::execute_checked(&cmd).map(|()| serde_json::json!({"ok": true}));
                        remote.send(ToCore::SystemDone { id, result });
                    });
                }
                Ok(Some(ToClient::ReadScreen { id })) => {
                    // lecture complète (texte du PDF compris), à la demande d'Alfred
                    let remote = self.remote.clone();
                    tokio::task::spawn_blocking(move || remote.send(ToCore::Screen { id, context: crate::screen_read::read() }));
                }
                Ok(Some(ToClient::HudLayout { id })) => {
                    self.remote.send(ToCore::Screen { id, context: Ok(akastan_ui::layout::report()) });
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    tracing::warn!(raison = ?conn.close_reason(), "liaison fermée par le noyau");
                    break;
                }
                Err(e) => {
                    tracing::warn!(erreur = %e, raison = ?conn.close_reason(), "liaison interrompue");
                    break;
                }
            }
        }
        writer.abort();
        eyes.abort();
        if let Some(l) = learning {
            l.store(true, Ordering::Relaxed);
        }
        if let Some(v) = voice {
            v.abort();
        }
    }

    fn flags(&self) -> Flags {
        (self.barge_in.clone(), self.wake_word.clone(), self.smart_turn.clone(), self.unload_idle.clone(), self.stt_choice.clone(), self.scribe.clone(), self.open_space.clone())
    }

    /// Écoute : modèles (téléchargés une fois), puis boucle ; le texte part au noyau.
    async fn ears(&self) {
        let Some(mouth) = self.mouth.clone() else {
            local_check(&self.local, "Haut-parleur", Health::Down, None, "aucune sortie audio");
            return;
        };
        local_check(&self.local, "Haut-parleur", Health::Ok, None, "prêt");
        let mut choice_rx = self.stt_choice.subscribe();
        // attendre le réglage du noyau (ou « auto » au bout de 20 s, appareil hors ligne)
        let choice = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(c) = choice_rx.borrow_and_update().clone() {
                    return c;
                }
                if choice_rx.changed().await.is_err() {
                    return "auto".to_string();
                }
            }
        })
        .await
        .unwrap_or_else(|_| "auto".into());
        local_check(&self.local, "Modèles vocaux", Health::Warn, None, "préparation (premier lancement : téléchargement)…");
        let t0 = Instant::now();
        // option Scribe : pas de grand modèle sur l'appareil (le petit modèle d'« Alfred » sert de secours)
        let scribe = choice == "scribe";
        // moteur du quotidien : Parakeet (« auto » ou « parakeet »), sinon Whisper ; Whisper en repli s'il manque
        let parakeet = !scribe && matches!(choice.as_str(), "auto" | "parakeet");
        let model = if scribe { akastan_voice::models::WAKE } else { akastan_voice::models::device_stt(if parakeet { "auto" } else { &choice }) };
        let loaded = async {
            let vad = akastan_voice::models::ensure(akastan_voice::models::VAD).await?;
            let wake = akastan_voice::models::ensure(akastan_voice::models::WAKE).await?;
            let wp = wake.clone();
            let w = tokio::task::spawn_blocking(move || akastan_voice::stt::Whisper::load(&wp)).await.map_err(|e| akastan_voice::Error::Model(e.to_string()))??.shared();
            let whisper_path = if scribe { wake.clone() } else { akastan_voice::models::ensure(model).await? };
            let whisper_loader: akastan_voice::home::EngineLoader = {
                let p = whisper_path.clone();
                Arc::new(move || Ok(Arc::new(akastan_voice::stt::Whisper::load(&p)?) as akastan_voice::asr::Engine))
            };
            let loader: akastan_voice::home::EngineLoader = if parakeet {
                match akastan_voice::models::ensure_parakeet().await {
                    Ok(dir) => {
                        let fallback = whisper_loader.clone();
                        Arc::new(move || match akastan_voice::asr::Parakeet::load(&dir) {
                            Ok(p) => Ok(Arc::new(p) as akastan_voice::asr::Engine),
                            Err(e) => {
                                tracing::warn!(erreur = %e, "Parakeet indisponible : Whisper");
                                fallback()
                            }
                        })
                    }
                    Err(e) => {
                        tracing::warn!(erreur = %e, "Parakeet non téléchargé : Whisper");
                        whisper_loader
                    }
                }
            } else {
                whisper_loader
            };
            let s: akastan_voice::asr::Engine = if scribe {
                w.clone()
            } else {
                let l = loader.clone();
                tokio::task::spawn_blocking(move || l()).await.map_err(|e| akastan_voice::Error::Model(e.to_string()))??
            };
            Ok::<_, akastan_voice::Error>((vad, w, loader, s))
        };
        let (vad, wake, stt_load, stt) = match loaded.await {
            Ok(x) => x,
            Err(e) => {
                local_check(&self.local, "Modèles vocaux", Health::Down, None, e.to_string());
                return;
            }
        };
        local_check(&self.local, "Modèles vocaux", Health::Ok, Some(t0.elapsed().as_millis() as u32), if scribe { "transcription : ElevenLabs Scribe (via le noyau)".to_string() } else { format!("transcription : {}", stt.name()) });
        let smart = akastan_voice::models::turn().await.is_some();
        local_check(&self.local, "Fin de parole (Smart Turn)", if smart { Health::Ok } else { Health::Warn }, None, if smart { "local" } else { "indisponible : au silence" });
        let (tx, mut rx) = mpsc::unbounded_channel::<Heard>();
        let remote = self.remote.clone();
        let m = mouth.clone();
        tokio::spawn(async move {
            while let Some(h) = rx.recv().await {
                match h {
                    Heard::Utterance { text, wake } => {
                        tracing::info!("minutage : phrase confiée à la liaison");
                        remote.send(ToCore::Utterance { text, wake });
                    }
                    Heard::Audio { pcm, wake } => {
                        use base64::Engine as _;
                        let bytes: Vec<u8> = pcm.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
                        remote.send(ToCore::UtteranceAudio { pcm16: base64::engine::general_purpose::STANDARD.encode(bytes), wake });
                    }
                    Heard::Interrupt => {
                        m.flush(0);
                        remote.send(ToCore::Interrupt);
                    }
                    Heard::Noisy { dba } => {
                        remote.send(ToCore::Noisy { dba });
                    }
                }
            }
        });
        let kws = akastan_voice::models::kws().await;
        let stats = Arc::new(akastan_voice::stats::VoiceStats::default());
        *stats.engine.lock().unwrap() = stt.name();
        // Alfred Medic : des chiffres seulement (moteur, extraction de voix, empreinte), jamais ce qui a été dit
        {
            let (stats, local) = (stats.clone(), self.local.clone());
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(30));
                loop {
                    tick.tick().await;
                    let (checked, rejected) = (stats.checked.load(Ordering::Relaxed), stats.rejected.load(Ordering::Relaxed));
                    let (ok, ko) = stats.means();
                    let fmt = |m: Option<f32>| m.map_or("—".to_string(), |v| format!("{v:.2}"));
                    let detail = format!("{} · {} · empreinte : {checked} vérifications, {rejected} autres voix ignorées (score moyen {} / refusé {})", *stats.engine.lock().unwrap(), stats.listening_summary(), fmt(ok), fmt(ko));
                    // autorisation du son du système manquante : à régler par Monsieur
                    let health = if stats.tap.lock().unwrap().starts_with("autorisation") { Health::Warn } else { Health::Ok };
                    local_check(&local, "Écoute", health, None, detail);
                }
            });
        }
        let _ = wake; // le petit Whisper ne départage plus le mot « Alfred » (fusion voix + Parakeet)
        let ears = Ears {
            vad,
            kws: kws.clone(),
            stt_load,
            stt: std::sync::Mutex::new(Some(stt)),
            unload_idle: self.unload_idle.clone(),
            smart_turn: self.smart_turn.clone(),
            scribe: self.scribe.clone(),
            speaker: mouth.speaker().clone(),
            barge_in: self.barge_in.clone(),
            wake_word: self.wake_word.clone(),
            voice_id: self.voice_id.clone(),
            open_space: self.open_space.clone(),
            stats: stats.clone(),
        };
        local_check(&self.local, "Micro", Health::Ok, None, if akastan_voice::audio::echo_available() { "à l'écoute de « Alfred », annulation d'écho du Mac" } else { "à l'écoute de « Alfred » (sans annulation d'écho : interruption au casque)" });
        local_check(&self.local, "Mot « Alfred »", if kws.is_some() { Health::Ok } else { Health::Warn }, None, if kws.is_some() { "détecteur dédié, appris sur votre voix, fusionné avec votre empreinte vocale" } else { "transcription Parakeet du début de phrase (apprenez votre « Alfred » : akastan apprendre-alfred)" });
        // l'écoute a ses propres fils : sa boucle enchaîne les blocs du micro sans rendre la main, et la tâche qu'elle
        // réveillait (envoi d'une phrase au noyau) attendait sur le même fil Tokio, hors de portée des autres (0 à
        // 775 ms mesurés le 19/12). La liaison, le HUD et les minuteries ne partagent plus ses fils.
        let sub = self.conversation.subscribe();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let spawned = std::thread::Builder::new().name("akastan-ecoute".into()).spawn(move || {
            let r = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("akastan-ecoute").enable_all().build() {
                Ok(rt) => rt.block_on(ears.run(tx, sub)),
                Err(e) => Err(akastan_voice::Error::Audio(format!("écoute : {e}"))),
            };
            let _ = done_tx.send(r);
        });
        let r = match spawned {
            Ok(_) => done_rx.await.unwrap_or_else(|_| Err(akastan_voice::Error::Audio("écoute arrêtée".into()))),
            Err(e) => Err(akastan_voice::Error::Audio(format!("écoute : {e}"))),
        };
        if let Err(e) = r {
            local_check(&self.local, "Micro", Health::Down, None, e.to_string());
        }
    }
}

type Flags = (Arc<AtomicBool>, Arc<AtomicBool>, Arc<AtomicBool>, Arc<AtomicBool>, watch::Sender<Option<String>>, Arc<AtomicBool>, Arc<AtomicBool>);

/// Clé MapTiler du noyau : la carte du HUD passe en sombre avec elle, en OpenStreetMap standard sans elle.
async fn refresh_map_key(remote: &Remote) {
    if let Ok(Response::MapKey { key }) = remote.call(Request::MapKey).await {
        akastan_ui::tiles::set_maptiler_key(key);
    }
}

fn apply_listening(s: &Settings, f: &Flags) {
    f.0.store(s.voice.local_barge_in, Ordering::Relaxed);
    f.1.store(s.voice.wake_word, Ordering::Relaxed);
    f.2.store(s.voice.endpoint != "silence", Ordering::Relaxed);
    f.3.store(s.voice.unload_idle, Ordering::Relaxed);
    f.5.store(s.voice.stt_device == "scribe", Ordering::Relaxed);
    f.6.store(s.voice.open_space, Ordering::Relaxed);
    f.4.send_if_modified(|c| {
        let new = Some(s.voice.stt_device.clone());
        if *c == new {
            false
        } else {
            *c = new;
            true
        }
    });
}

/// Haut-parleur et lecteur de la voix d'Alfred.
pub fn mouth() -> Option<Arc<Mouth>> {
    match Speaker::open(0.85) {
        Ok(s) => Some(Arc::new(Mouth::new(Arc::new(s)))),
        Err(e) => {
            tracing::warn!(erreur = %e, "haut-parleur");
            None
        }
    }
}

/// Pendant qu'Alfred est éveillé (conversation en cours), un coup d'œil toutes les 2 s sur ce que Monsieur
/// regarde, envoyé au noyau quand il change (et toutes les 10 s pour rester frais). Rien quand Alfred dort.
async fn eyes(remote: Remote, mut awake: watch::Receiver<bool>) {
    let mut asked = false;
    loop {
        if awake.wait_for(|a| *a).await.is_err() {
            return;
        }
        if !asked {
            asked = true;
            // fenêtre de macOS « autoriser Akastan à contrôler cet ordinateur », une fois par lancement si besoin
            tokio::task::spawn_blocking(crate::screen_read::ask_accessibility);
        }
        let mut last = serde_json::Value::Null;
        let mut sent = std::time::Instant::now() - std::time::Duration::from_secs(60);
        while *awake.borrow() {
            if let Ok(Ok(v)) = tokio::task::spawn_blocking(crate::screen_read::glance).await
                && (v != last || sent.elapsed() > std::time::Duration::from_secs(10))
            {
                remote.send(ToCore::Screen { id: 0, context: Ok(v.clone()) });
                last = v;
                sent = std::time::Instant::now();
            }
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                _ = awake.changed() => {}
            }
        }
    }
}
