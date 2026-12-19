//! Le noyau sert ses appareils : appairage, connexion, messages, requêtes des réglages.

use akastan_core::secrets::is_server;
use std::collections::HashMap;
use std::sync::Arc;

use akastan_core::hud::HudEvent;
use akastan_core::profiles::Layout;
use akastan_link::proto::{ProfileChoice, Request, Response, ToClient, ToCore, VERSION};
use akastan_link::transport::{self, Identity};
use tokio::sync::{Mutex, mpsc};

use crate::accounts::{ACTIVE, Accounts, Outcome};
use crate::devices::{Device, Devices};
use crate::hub::Hub;
use crate::remote_home::Out;

pub struct Core {
    pub layout: Layout,
    pub identity: Identity,
    pub devices: Devices,
    pub accounts: Accounts,
    sso: crate::sso::Flows,
    gate: LobbyGate,
    /// Freins aux essais de mot de passe (par adresse et par appareil).
    throttle: crate::accounts::Throttle,
    /// Codes SMS de vérification du numéro, en cours.
    codes: crate::sms::PhoneCodes,
    hubs: Mutex<HashMap<String, Arc<Hub>>>,
    /// Demande de redémarrage (réglages des services) : traitée par `main`.
    pub restart: Arc<tokio::sync::Notify>,
}

/// Salle d'attente : inactivité coupée après une minute ; une connexion dans le navigateur a 5 min 30.
const LOBBY_IDLE: std::time::Duration = std::time::Duration::from_secs(60);
const LOBBY_SSO: std::time::Duration = std::time::Duration::from_secs(330);
/// Appareils inconnus en salle d'attente en même temps, et arrivées par minute, au plus.
const LOBBY_MAX: usize = 32;
const LOBBY_PER_MIN: u32 = 60;

/// Portier des appareils inconnus (serveur hébergé) : plafond de présents et débit d'arrivée.
struct LobbyGate {
    open: Arc<tokio::sync::Semaphore>,
    arrivals: std::sync::Mutex<(std::time::Instant, u32)>,
}

impl Default for LobbyGate {
    fn default() -> Self {
        Self { open: Arc::new(tokio::sync::Semaphore::new(LOBBY_MAX)), arrivals: std::sync::Mutex::new((std::time::Instant::now(), 0)) }
    }
}

impl LobbyGate {
    fn enter(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        {
            let mut a = self.arrivals.lock().unwrap_or_else(|e| e.into_inner());
            if a.0.elapsed() >= std::time::Duration::from_secs(60) {
                *a = (std::time::Instant::now(), 0);
            }
            if a.1 >= LOBBY_PER_MIN {
                return None;
            }
            a.1 += 1;
        }
        self.open.clone().try_acquire_owned().ok()
    }
}

impl Core {
    pub fn new(layout: Layout) -> anyhow::Result<Arc<Self>> {
        let dir = layout.core_dir();
        let identity = Identity::load_or_create(&dir, "core")?;
        Ok(Arc::new(Self { devices: Devices::new(&dir), accounts: Accounts::new(&dir), sso: Default::default(), gate: LobbyGate::default(), throttle: Default::default(), codes: Default::default(), identity, layout, hubs: Mutex::new(HashMap::new()), restart: Default::default() }))
    }

    /// Le profil en marche (démarré à la première demande).
    pub async fn hub(&self, profile: &str) -> anyhow::Result<Arc<Hub>> {
        let mut hubs = self.hubs.lock().await;
        if let Some(h) = hubs.get(profile).filter(|h| !h.is_stale()) {
            return Ok(h.clone());
        }
        let h = Hub::start(&self.layout, profile).await?;
        hubs.insert(profile.to_string(), h.clone());
        Ok(h)
    }

    /// L'administrateur a changé la partie serveur sur `from` : elle part vers tous les autres profils,
    /// qui la rechargent aussitôt s'ils tournent.
    async fn sync_server(&self, from: &str) {
        for p in self.layout.list().unwrap_or_default().into_iter().filter(|p| p.id != from) {
            match copy_server(&self.layout, from, &p.id) {
                Ok(true) => {
                    let h = self.hubs.lock().await.get(&p.id).cloned();
                    if let Some(h) = h {
                        h.engine.handle(HudEvent::SettingsSaved).await;
                    }
                }
                Ok(false) => {}
                Err(e) => tracing::warn!(profil = %p.id, erreur = %e, "réglages du serveur non propagés"),
            }
        }
    }

    /// Tous les profils tournent dès le démarrage : la surveillance n'attend pas qu'un appareil se connecte.
    pub async fn start_all(&self) {
        for p in self.layout.list().unwrap_or_default() {
            if let Err(e) = self.hub(&p.id).await {
                tracing::error!(profil = %p.id, erreur = %e, "démarrage du profil");
            }
        }
    }

    /// Arrête complètement un profil qu'aucun compte actif n'utilise plus (compte suspendu ou supprimé) ; ses
    /// données restent. Le profil principal ne s'arrête jamais ainsi.
    async fn stop_orphan_profile(&self, profile: &str) {
        if profile.is_empty() || profile == akastan_core::profiles::MAIN || self.accounts.list().iter().any(|a| a.profile == profile && a.status == ACTIVE) {
            return;
        }
        let hub = self.hubs.lock().await.remove(profile);
        if let Some(h) = hub {
            tracing::info!(profil = profile, "profil arrêté : plus de compte actif");
            h.stop().await;
        }
    }

    pub async fn stop_all(&self) {
        for h in self.hubs.lock().await.values() {
            h.stop().await;
        }
    }

    /// Code d'appairage court (à la maison) et invitation (de partout), pour le même code à usage unique.
    pub fn new_pairing(&self) -> (String, String) {
        let code = self.devices.new_code().code;
        let fp = self.identity.fingerprint();
        (transport::pairing_code(&code, &fp), transport::invitation(&code, &fp))
    }

    pub async fn serve(self: Arc<Self>, ep: akastan_link::transport::Endpoint) {
        while let Some(incoming) = ep.accept().await {
            let me = self.clone();
            tokio::spawn(async move {
                match incoming.await {
                    Ok(conn) => me.connection(conn).await,
                    Err(e) => tracing::debug!(erreur = %e, "poignée de main refusée"),
                }
            });
        }
    }

    async fn connection(self: Arc<Self>, conn: akastan_link::transport::Connection) {
        let Some(fp) = transport::peer_fingerprint(&conn) else { return };
        let Ok((mut send, mut recv)) = conn.accept_bi().await else { return };
        let first: Option<ToCore> = transport::recv(&mut recv).await.ok().flatten();
        let refuse = async |send: &mut akastan_link::transport::SendStream, reason: String| {
            let _ = transport::send(send, &ToClient::Refused { reason }).await;
            let _ = send.finish();
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        };
        match first {
            Some(ToCore::Pair { code, device, platform, profile }) => {
                let digits = transport::parse_pairing_code(&code).map(|(d, _)| d).unwrap_or_default();
                if !self.devices.check_code(&digits) {
                    tracing::warn!("appairage refusé : code faux ou expiré");
                    return refuse(&mut send, "Code faux ou expiré : demandez-en un nouveau au noyau.".into()).await;
                }
                // noyau à comptes : l'appareil n'a accès à aucun profil avant la connexion de quelqu'un
                let profile_id = if self.accounts.any() {
                    String::new()
                } else {
                    match profile {
                        ProfileChoice::Existing { id } if self.layout.get(&id).ok().flatten().is_some() => id,
                        ProfileChoice::Existing { .. } => return refuse(&mut send, "Profil inconnu.".into()).await,
                        ProfileChoice::New { nickname } => match self.layout.create(&nickname) {
                            Ok(p) => p.id,
                            Err(e) => return refuse(&mut send, e.to_string()).await,
                        },
                    }
                };
                if !profile_id.is_empty()
                    && let Err(e) = self.hub(&profile_id).await
                {
                    return refuse(&mut send, format!("profil indisponible : {e}")).await;
                }
                let d = self.devices.add(&device, &platform, &fp, &profile_id);
                let nickname = self.layout.get(&profile_id).ok().flatten().map(|p| p.nickname).unwrap_or_default();
                tracing::info!(appareil = %d.name, profil = %profile_id, "appareil appairé");
                let _ = transport::send(&mut send, &ToClient::Paired { profile: profile_id, nickname }).await;
                let _ = send.finish();
                conn.closed().await;
            }
            Some(ToCore::Hello { version, .. }) if version != VERSION => {
                refuse(&mut send, format!("Version du client ({version}) différente de celle du noyau ({VERSION}) : mettez Akastan à jour.")).await;
            }
            Some(ToCore::Hello { device: name, platform, .. }) => {
                let Some(mut device) = self.devices.by_fingerprint(&fp) else {
                    // serveur hébergé : l'inconnu n'entre qu'en salle d'attente (connexion au compte seulement), et
                    // n'est enregistré qu'une fois connecté
                    if !self.accounts.open_server() {
                        return refuse(&mut send, "Appareil inconnu : appairez-le avec un code du noyau.".into()).await;
                    }
                    let Some(permit) = self.gate.enter() else {
                        tracing::warn!("salle d'attente pleine ou trop d'arrivées : appareil inconnu refusé");
                        return refuse(&mut send, "Serveur très demandé : réessayez dans une minute.".into()).await;
                    };
                    let guest = Device { id: format!("invite-{}", &fp[..fp.len().min(12)]), name: name.chars().take(60).collect(), platform: platform.chars().take(20).collect(), fingerprint: fp.clone(), profile: String::new(), paired_at: 0, last_seen: 0, account: String::new() };
                    let welcome = ToClient::Welcome { version: VERSION, profile: String::new(), nickname: String::new(), onboarded: false, account: None, accounts_required: true };
                    if transport::send(&mut send, &welcome).await.is_ok() {
                        self.lobby(conn, send, recv, guest).await;
                    }
                    drop(permit);
                    return;
                };
                device.name = name;
                device.platform = platform;
                self.devices.seen(&device.id);
                let required = self.accounts.any();
                let account = Some(device.account.as_str()).filter(|a| !a.is_empty()).and_then(|a| self.accounts.get(a));
                if required {
                    match account.as_ref().filter(|a| a.status == ACTIVE) {
                        Some(a) => {
                            if device.profile != a.profile {
                                self.devices.bind(&device.id, &a.id, &a.profile);
                                device.profile = a.profile.clone();
                            }
                        }
                        None => {
                            // personne de connecté (ou compte en attente) : seulement la connexion au compte
                            let welcome = ToClient::Welcome { version: VERSION, profile: String::new(), nickname: String::new(), onboarded: false, account: account.map(|a| a.info()), accounts_required: true };
                            if transport::send(&mut send, &welcome).await.is_ok() {
                                self.lobby(conn, send, recv, device).await;
                            }
                            return;
                        }
                    }
                }
                let hub = match self.hub(&device.profile).await {
                    Ok(h) => h,
                    Err(e) => return refuse(&mut send, format!("profil indisponible : {e}")).await,
                };
                let info = self.layout.get(&device.profile).ok().flatten();
                let welcome = ToClient::Welcome {
                    version: VERSION,
                    profile: device.profile.clone(),
                    nickname: info.as_ref().map(|p| p.nickname.clone()).unwrap_or_default(),
                    onboarded: info.is_some_and(|p| p.onboarded),
                    account: account.map(|a| a.info()),
                    accounts_required: required,
                };
                if transport::send(&mut send, &welcome).await.is_err() {
                    return;
                }
                self.session(conn, send, recv, device, hub).await;
            }
            _ => refuse(&mut send, "Message inattendu.".into()).await,
        }
    }

    async fn session(self: Arc<Self>, conn: akastan_link::transport::Connection, mut send: akastan_link::transport::SendStream, mut recv: akastan_link::transport::RecvStream, device: Device, hub: Arc<Hub>) {
        let Ok(mut voice) = conn.open_uni().await else { return };
        let (tx, mut rx) = mpsc::unbounded_channel::<Out>();
        let writer = tokio::spawn(async move {
            while let Some(o) = rx.recv().await {
                let ok = match o {
                    Out::Control(m) => transport::send(&mut send, &*m).await.is_ok(),
                    Out::Voice(frame) => voice.write_all(&frame).await.is_ok(),
                };
                if !ok {
                    break;
                }
            }
        });
        hub.attach(device.clone(), tx.clone(), conn.clone());
        loop {
            let msg: ToCore = match transport::recv(&mut recv).await {
                Ok(Some(m)) => m,
                _ => break,
            };
            // minutage (genre et durée seulement) : un message qui occupe la boucle retarde tous les suivants
            let (kind, t0) = (msg.kind(), std::time::Instant::now());
            let _slow = SlowGuard(kind, t0);
            match msg {
                // validation ou geste : peut attendre une réponse de cet appareil (`mac.agir` → `ToCore::Acted`), que
                // seule cette boucle lit ; traité à part pour ne bloquer ni la réponse ni l'interruption d'Alfred
                ToCore::Event(ev) if may_wait_on_device(&ev) => {
                    let (hub, id) = (hub.clone(), device.id.clone());
                    tokio::spawn(async move { hub.event(&id, ev).await });
                }
                // le reste est immédiat et garde son ordre d'arrivée (ConfirmShown puis ConfirmHidden…)
                ToCore::Event(ev) => hub.event(&device.id, ev).await,
                ToCore::Utterance { text, wake } => hub.heard(&device.id, text, wake),
                ToCore::UtteranceAudio { pcm16, wake } => {
                    let (hub, id) = (hub.clone(), device.id.clone());
                    tokio::spawn(async move { hub.heard_audio(&id, &pcm16, wake).await });
                }
                ToCore::Interrupt => hub.interrupt(),
                ToCore::Hearing { active } => hub.hearing(active),
                ToCore::Activity { idle_secs } => hub.activity(&device.id, idle_secs),
                ToCore::Noisy { dba } => {
                    let engine = hub.engine.clone();
                    tokio::spawn(async move { engine.offer_open_space(dba).await });
                }
                ToCore::Playback { .. } => {}
                ToCore::Screen { id, context } => crate::screen::screen_reply(id, context),
                ToCore::Learned { steps } => {
                    // apps exclues : leurs gestes sont jetés dès l'arrivée, ni gardés ni analysés
                    let engine = hub.engine.clone();
                    tokio::spawn(async move {
                        let l = engine.settings.read().await.learning.clone();
                        crate::learn::received(steps.into_iter().filter(|s| !l.excluded(s["app"].as_str().unwrap_or_default())).collect());
                    });
                }
                ToCore::Acted { id, result } | ToCore::SystemDone { id, result } => crate::screen::screen_reply(id, result),
                ToCore::Request { id, req } => {
                    let (me, hub, device, tx, conn) = (self.clone(), hub.clone(), device.clone(), tx.clone(), conn.clone());
                    tokio::spawn(async move {
                        let (result, relink) = match me.account_request(&device, req).await {
                            Ok(done) => done,
                            Err(req) => (me.request(&hub, &device, req).await, false),
                        };
                        let _ = tx.send(Out::Control(Box::new(ToClient::Reply { id, result })));
                        if relink {
                            // le compte a changé : la liaison se rouvre sur le bon profil
                            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                            conn.close(0u32.into(), b"compte");
                        }
                    });
                }
                ToCore::Hello { .. } | ToCore::Pair { .. } => {}
            }
        }
        tracing::info!(appareil = %device.name, raison = ?conn.close_reason(), "fin de liaison");
        hub.detach(&device.id, &conn);
        writer.abort();
    }

    /// Appareil sans compte connecté : seules la connexion et, sur un noyau neuf, son réglage sont permis.
    async fn lobby(self: Arc<Self>, conn: transport::Connection, mut send: transport::SendStream, mut recv: transport::RecvStream, device: Device) {
        // inactivité coupée court ; plus long pendant une connexion ouverte dans le navigateur (5 min au plus)
        let mut wait = LOBBY_IDLE;
        loop {
            let msg = match tokio::time::timeout(wait, transport::recv::<ToCore>(&mut recv)).await {
                Ok(Ok(Some(m))) => m,
                Ok(_) => break,
                Err(_) => {
                    tracing::debug!(appareil = %device.name, "salle d'attente : inactif, liaison fermée");
                    conn.close(0u32.into(), b"inactif");
                    break;
                }
            };
            let ToCore::Request { id, req } = msg else { continue };
            wait = if matches!(req, Request::SsoStart { .. }) { LOBBY_SSO } else { LOBBY_IDLE };
            let (result, relink) = match self.account_request(&device, req).await {
                Ok(done) => done,
                Err(_) => (Err("Connectez-vous d'abord à votre compte Akastan.".into()), false),
            };
            if transport::send(&mut send, &ToClient::Reply { id, result }).await.is_err() {
                break;
            }
            if relink {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                conn.close(0u32.into(), b"compte");
                break;
            }
        }
    }

    /// Administrateur : compte admin actif, ou n'importe quel appareil appairé tant que le noyau n'a aucun compte
    /// (premier réglage, avant la première connexion).
    fn is_admin(&self, device: &Device) -> bool {
        !self.accounts.any() || self.accounts.get(&device.account).is_some_and(|a| a.is_admin())
    }

    async fn kick_everywhere(&self, ids: &[String]) {
        for h in self.hubs.lock().await.values() {
            for id in ids {
                h.kick(id);
            }
        }
    }

    fn new_profile(&self, nickname: &str) -> Result<String, String> {
        let nick: String = nickname.trim().chars().take(40).collect();
        let id = self.layout.create(if nick.is_empty() { "Membre" } else { &nick }).map(|p| p.id).map_err(|e| e.to_string())?;
        // le serveur est l'affaire de l'administrateur : le nouveau membre part avec ses réglages et ses clés
        if let Err(e) = copy_server(&self.layout, akastan_core::profiles::MAIN, &id) {
            tracing::warn!(profil = %id, erreur = %e, "réglages du serveur non repris");
        }
        Ok(id)
    }

    /// Comptes et connexion ; rend la requête si elle n'en est pas. Le booléen : la liaison doit se rouvrir.
    async fn account_request(&self, device: &Device, req: Request) -> Result<(Result<Response, String>, bool), Request> {
        let admin = |r: Result<Response, String>| if self.is_admin(device) { r } else { Err("Réservé à l'administrateur.".into()) };
        Ok(match req {
            Request::Me => {
                let a = self.accounts.get(&device.account);
                // accepté depuis : l'appareil passe sur le profil du compte
                let relink = a.as_ref().is_some_and(|a| a.status == ACTIVE && device.profile != a.profile);
                if let Some(a) = a.as_ref().filter(|_| relink) {
                    self.devices.bind(&device.id, &a.id, &a.profile);
                }
                (Ok(Response::Me { account: a.map(|a| a.info()) }), relink)
            }
            Request::SsoProviders => {
                let c = self.accounts.sso();
                (Ok(Response::SsoProviders { google: c.client("google").is_some(), discord: c.client("discord").is_some() }), false)
            }
            Request::SsoStart { provider, port, purpose } => {
                let r = (|| {
                    let c = self.accounts.sso();
                    let client = c.client(&provider).ok_or("Connexion non réglée sur le noyau : l'administrateur doit l'ouvrir (Administration → Connexion).")?;
                    // « mail_add » : un compte Google de plus, choisi dans la fenêtre de Google (sans suggestion)
                    let (purpose, hint) = if purpose == "mail" || purpose == "mail_add" {
                        let a = self.accounts.get(&device.account).filter(|a| a.status == ACTIVE);
                        // noyau sans comptes : l'appareil relie la boîte de son profil
                        if a.is_none() && self.accounts.any() {
                            return Err("Connectez-vous d'abord à votre compte.".to_string());
                        }
                        (crate::sso::Purpose::Mail, a.filter(|a| a.provider == "google" && purpose == "mail").map(|a| a.email).unwrap_or_default())
                    } else {
                        (crate::sso::Purpose::SignIn, String::new())
                    };
                    let (url, state) = self.sso.start(&provider, client, purpose, &device.id, port, &hint)?;
                    Ok(Response::SsoUrl { url, state })
                })();
                (r, false)
            }
            Request::SsoFinish { state, code } => match self.sso_finish(device, &state, &code).await {
                Ok((resp, relink)) => (Ok(resp), relink),
                Err(e) => (Err(e), false),
            },
            Request::PasswordSignIn { email, password } => match self.password_sign_in(device, &email, password.0).await {
                Ok((resp, relink)) => (Ok(resp), relink),
                Err(e) => (Err(e), false),
            },
            Request::PasswordChange { current, new } => (self.password_change(device, current.0, new.0).await.map(|_| Response::Done), false),
            Request::PasswordSignUp { email, password } => match self.password_sign_up(device, &email, password.0).await {
                Ok((resp, relink)) => (Ok(resp), relink),
                Err(e) => (Err(e), false),
            },
            Request::SignOut => {
                if device.account.is_empty() {
                    (Ok(Response::Done), false)
                } else {
                    self.devices.bind(&device.id, "", "");
                    tracing::info!(appareil = %device.name, "compte déconnecté de l'appareil");
                    (Ok(Response::Done), true)
                }
            }
            Request::Accounts => (admin(Ok(Response::Accounts { accounts: self.accounts.list().iter().map(|a| a.info()).collect(), invited: self.accounts.invited() })), false),
            // rôle vérifié avant d'écrire : un membre ne peut ni inviter ni retirer une invitation
            Request::Invite { email } => (if self.is_admin(device) { self.accounts.invite(&email).map(|_| Response::Done) } else { admin(Ok(Response::Done)) }, false),
            Request::Uninvite { email } => (if self.is_admin(device) { self.accounts.uninvite(&email).map(|_| Response::Done) } else { admin(Ok(Response::Done)) }, false),
            Request::AccountUpdate { id, role, active } => {
                if !self.is_admin(device) {
                    return Ok((Err("Réservé à l'administrateur.".into()), false));
                }
                let r = self.accounts.update(&id, role.as_deref(), active, |n| self.new_profile(n));
                if let Ok(a) = &r {
                    if a.status != ACTIVE {
                        let ids = self.devices.unbind_account(&a.id);
                        self.kick_everywhere(&ids).await;
                        // compte suspendu : son profil s'arrête complètement (boucles, surveillance, lecture d'écran)
                        self.stop_orphan_profile(&a.profile).await;
                    } else if !a.profile.is_empty()
                        && let Err(e) = self.hub(&a.profile).await
                    {
                        tracing::warn!(erreur = %e, "profil du compte accepté");
                    }
                }
                // un appareil en attente de ce compte se rouvre sur son profil à sa prochaine liaison
                (r.map(|_| Response::Done), false)
            }
            Request::AccountRemove { id } => {
                if !self.is_admin(device) {
                    return Ok((Err("Réservé à l'administrateur.".into()), false));
                }
                let profile = self.accounts.get(&id).map(|a| a.profile).unwrap_or_default();
                let r = self.accounts.remove(&id);
                if r.is_ok() {
                    let ids = self.devices.unbind_account(&id);
                    self.kick_everywhere(&ids).await;
                    self.stop_orphan_profile(&profile).await;
                }
                (r.map(|_| Response::Done), false)
            }
            Request::SsoConfig => (admin(Ok(Response::SsoConfig { config: self.accounts.sso().info() })), false),
            Request::PutSsoConfig { provider, client_id, client_secret } => {
                if !self.is_admin(device) {
                    return Ok((Err("Réservé à l'administrateur.".into()), false));
                }
                (self.accounts.put_sso(&provider, &client_id, client_secret.as_deref()).map(|_| Response::Done), false)
            }
            Request::PutSignup { public_signup, allowed_domains } => {
                if !self.is_admin(device) {
                    return Ok((Err("Réservé à l'administrateur.".into()), false));
                }
                (self.accounts.put_signup(public_signup, &allowed_domains).map(|_| Response::Done), false)
            }
            other => return Err(other),
        })
    }

    /// Retour du navigateur : connexion au compte, ou droits Gmail et agenda pour le profil de l'appareil.
    async fn sso_finish(&self, device: &Device, state: &str, code: &str) -> Result<(Response, bool), String> {
        let flow = self.sso.take(state, &device.id)?;
        let c = self.accounts.sso();
        let client = c.client(&flow.provider).ok_or("connexion non réglée")?;
        let (who, tokens) = crate::sso::finish(&flow, client, code).await?;
        if let Some(tk) = tokens {
            if device.profile.is_empty() {
                return Err("Connectez-vous d'abord à votre compte.".into());
            }
            let hub = self.hub(&device.profile).await.map_err(|e| e.to_string())?;
            let e = &hub.engine;
            e.vault.set(&akastan_core::secrets::google_key(&tk.email), &serde_json::to_string(&tk).map_err(|x| x.to_string())?).map_err(|x| x.to_string())?;
            let email = tk.email.trim().to_lowercase();
            e.edit_settings(|s| {
                if !s.mail.google_accounts.iter().any(|a| a.email == email) {
                    s.mail.google_accounts.push(akastan_core::settings::GoogleAccount { email: email.clone(), ..Default::default() });
                }
            })
            .await?;
            // monté à chaud : ni redémarrage ni conversation fermée ; la demande vocale en attente reprend. Ce qui
            // ne se monte pas à chaud (deuxième boîte, agenda d'une autre source) attend le calme pour reconstruire.
            let rebuild = e.google_linked(&email).await;
            tracing::info!(profil = %device.profile, reconstruction = rebuild, "compte Google relié (mails et agenda)");
            if rebuild {
                hub.reload_when_calm();
            }
            return Ok((Response::MailLinked { email: tk.email }, false));
        }
        let outcome = self.accounts.sign_in(&who, |n| self.new_profile(n))?;
        self.bind_account(device, outcome).await
    }

    /// Connexion par e-mail et mot de passe : freinée par adresse et par appareil, réponse identique que l'adresse
    /// existe ou non.
    async fn password_sign_in(&self, device: &Device, email: &str, password: String) -> Result<(Response, bool), String> {
        let now = std::time::Instant::now();
        let (by_mail, by_device) = (format!("mail:{}", email.trim().to_ascii_lowercase()), format!("dev:{}", device.fingerprint));
        for k in [&by_mail, &by_device] {
            if let Err(wait) = self.throttle.check(k, now) {
                tracing::warn!(appareil = %device.name, "connexion par mot de passe freinée");
                return Err(format!("Trop d'essais : réessayez dans {} min.", wait.as_secs().div_ceil(60)));
            }
        }
        let hash = self.accounts.password_hash_of(email);
        let ok = tokio::task::spawn_blocking(move || crate::accounts::verify_password(&password, hash.as_deref())).await.unwrap_or(false);
        if !ok {
            self.throttle.fail(&by_mail, now);
            self.throttle.fail(&by_device, now);
            tracing::info!(appareil = %device.name, "connexion par mot de passe refusée");
            return Err(crate::accounts::BAD_LOGIN.into());
        }
        self.throttle.ok(&by_mail);
        let outcome = self.accounts.password_signed_in(email)?;
        self.bind_account(device, outcome).await
    }

    /// Changement de mot de passe : l'actuel est vérifié, avec les mêmes freins qu'à la connexion.
    async fn password_change(&self, device: &Device, current: String, new: String) -> Result<(), String> {
        let a = self.accounts.get(&device.account).filter(|a| a.status == ACTIVE).ok_or("Connectez-vous d'abord à votre compte.")?;
        if a.provider != crate::accounts::EMAIL {
            return Err("Ce compte se connecte avec Google ou Discord : pas de mot de passe Akastan.".into());
        }
        let now = std::time::Instant::now();
        let key = format!("mail:{}", a.email);
        if let Err(wait) = self.throttle.check(&key, now) {
            return Err(format!("Trop d'essais : réessayez dans {} min.", wait.as_secs().div_ceil(60)));
        }
        let hash = Some(a.password_hash.clone());
        let ok = tokio::task::spawn_blocking(move || crate::accounts::verify_password(&current, hash.as_deref())).await.unwrap_or(false);
        if !ok {
            self.throttle.fail(&key, now);
            return Err("Mot de passe actuel incorrect.".into());
        }
        self.throttle.ok(&key);
        let hash = tokio::task::spawn_blocking(move || crate::accounts::hash_password(&new)).await.map_err(|e| e.to_string())??;
        self.accounts.set_password(&a.id, hash)?;
        tracing::info!(appareil = %device.name, "mot de passe du compte changé");
        Ok(())
    }

    /// Inscription par e-mail et mot de passe (5 au plus par appareil et par quart d'heure).
    async fn password_sign_up(&self, device: &Device, email: &str, password: String) -> Result<(Response, bool), String> {
        let now = std::time::Instant::now();
        let key = format!("dev:{}", device.fingerprint);
        if let Err(wait) = self.throttle.check(&key, now) {
            return Err(format!("Trop d'essais : réessayez dans {} min.", wait.as_secs().div_ceil(60)));
        }
        // chaque inscription compte : pas de rafale de comptes depuis un même appareil
        self.throttle.fail(&key, now);
        self.throttle.fail(&key, now);
        let hash = tokio::task::spawn_blocking(move || crate::accounts::hash_password(&password)).await.map_err(|e| e.to_string())??;
        let outcome = self.accounts.password_sign_up(email, hash, |n| self.new_profile(n))?;
        self.bind_account(device, outcome).await
    }

    /// Compte ouvert (ou en attente) : l'appareil y est lié ; le booléen dit si la liaison doit se rouvrir.
    async fn bind_account(&self, device: &Device, outcome: Outcome) -> Result<(Response, bool), String> {
        let (a, profile) = match &outcome {
            Outcome::Active(a) => (a.clone(), a.profile.clone()),
            Outcome::Waiting(a) => (a.clone(), String::new()),
        };
        if !profile.is_empty() {
            self.hub(&profile).await.map_err(|e| e.to_string())?;
        }
        let relink = device.account != a.id || device.profile != profile;
        // invité de la salle d'attente : enregistré maintenant, lié à son compte
        let id = match self.devices.by_fingerprint(&device.fingerprint) {
            Some(d) => d.id,
            None => self.devices.add(&device.name, &device.platform, &device.fingerprint, &profile).id,
        };
        self.devices.bind(&id, &a.id, &profile);
        tracing::info!(compte = %a.email, fournisseur = %a.provider, etat = %a.status, appareil = %device.name, "connexion au compte");
        Ok((Response::SignedIn { account: a.info(), relink }, relink))
    }

    async fn request(&self, hub: &Arc<Hub>, device: &Device, req: Request) -> Result<Response, String> {
        let e = &hub.engine;
        let err = |x: &dyn std::fmt::Display| x.to_string();
        let admin = self.is_admin(device);
        if !admin && server_only(&req) {
            return Err("Réservé à l'administrateur.".into());
        }
        Ok(match req {
            Request::VoiceId => Response::VoiceId { id: e.vault.get(akastan_core::secrets::names::VOICE_ID).map(|k| k.expose().to_string()) },
            Request::MapKey => Response::MapKey { key: e.vault.get(akastan_core::secrets::names::MAPTILER_KEY).map(|k| k.expose().to_string()) },
            Request::Settings => {
                let s = e.settings.read().await;
                // un membre ne voit ni la partie serveur des réglages, ni le nom des clés du serveur
                let (settings, secrets) = if admin { (s.clone(), e.vault.names()) } else { (s.for_member(), e.vault.names().into_iter().filter(|n| !is_server(n)).collect()) };
                Response::Settings { settings: Box::new(settings), secrets }
            }
            Request::PutSettings { mut settings } => {
                let server_changed = {
                    let cur = e.settings.read().await;
                    if !admin {
                        // la partie serveur d'un membre reste celle du noyau, quoi qu'il envoie
                        settings.adopt_server(&cur);
                    }
                    !settings.same_server(&cur)
                };
                settings.validate().map_err(|x| err(&x))?;
                // comptes Google : un compte retiré perd ses jetons ; tout changement reconstruit le profil
                let google_before = e.settings.read().await.mail.google_accounts.clone();
                let google_changed = google_before != settings.mail.google_accounts;
                for a in google_before.iter().filter(|a| !settings.mail.google_accounts.iter().any(|b| b.email == a.email)) {
                    let _ = e.vault.delete(&akastan_core::secrets::google_key(&a.email));
                    tracing::info!(profil = %e.profile, "compte Google déconnecté");
                }
                // un serveur MCP renommé (même adresse) garde sa clé et ses jetons
                let old = e.settings.read().await.mcp.clone();
                for (from_name, to_name) in mcp_renames(&old, &settings.mcp) {
                    let from = format!("mcp:{from_name}:");
                    for k in e.vault.names().into_iter().filter(|k| k.starts_with(&from)) {
                        if let Some(v) = e.vault.get(&k) {
                            let to = format!("mcp:{to_name}:{}", &k[from.len()..]);
                            if e.vault.set(&to, v.expose()).is_ok() {
                                let _ = e.vault.delete(&k);
                            }
                        }
                    }
                }
                settings.save(&e.settings_path).map_err(|x| err(&x))?;
                if let Err(x) = self.layout.update(&e.profile, |p| p.nickname = settings.general.user_name.clone()) {
                    tracing::warn!(erreur = %x, "surnom du profil");
                }
                e.handle(HudEvent::SettingsSaved).await;
                if server_changed && admin {
                    self.sync_server(&e.profile).await;
                }
                if google_changed {
                    hub.reload_soon();
                }
                Response::Done
            }
            Request::SetSecret { name, value } => {
                validate_secret_name(&name)?;
                e.vault.set(&name, value.trim()).map_err(|x| err(&x))?;
                if admin && is_server(&name) {
                    self.sync_server(&e.profile).await;
                }
                Response::Done
            }
            Request::DeleteSecret { name } => {
                validate_secret_name(&name)?;
                e.vault.delete(&name).map_err(|x| err(&x))?;
                if admin && is_server(&name) {
                    self.sync_server(&e.profile).await;
                }
                Response::Done
            }
            Request::DeleteSecretPrefix { prefix } => {
                if !prefix.starts_with("mcp:") {
                    return Err("préfixe refusé".into());
                }
                e.vault.delete_prefix(&prefix).map_err(|x| err(&x))?;
                if admin && is_server(&prefix) {
                    self.sync_server(&e.profile).await;
                }
                Response::Done
            }
            Request::Memory => Response::Memory { notes: e.notes.list().await.map_err(|x| err(&x))?, episodes: e.journal.episodes(0).await.map_err(|x| err(&x))?, blocks: e.blocks.list().await.map_err(|x| err(&x))?, people: akastan_core::people::list(&e.db, 40).await.map_err(|x| err(&x))?, rules: e.memory.rules().await.map_err(|x| err(&x))?, autonomy: akastan_core::autonomy::list(&e.db).await.map_err(|x| err(&x))? },
            Request::ForgetPerson { address } => {
                akastan_core::people::forget(&e.db, &address).await.map_err(|x| err(&x))?;
                e.pipeline.set_key_contacts(akastan_core::people::keys(&e.db).await.unwrap_or_default());
                Response::Done
            }
            Request::RevokeAutonomy { action, person } => {
                akastan_core::autonomy::revoke(&e.db, &action, &person).await.map_err(|x| err(&x))?;
                Response::Done
            }
            Request::ForgetRule { text } => {
                e.memory.forget_rule(&text).await.map_err(|x| err(&x))?;
                Response::Done
            }
            Request::ClearBlock { name } => {
                match name {
                    Some(n) => e.blocks.set(&n, "").await.map_err(|x| err(&x))?,
                    None => {
                        e.blocks.clear().await.map_err(|x| err(&x))?;
                    }
                }
                e.refill_warm();
                Response::Done
            }
            Request::ForgetNote { id } => {
                e.notes.forget(&id).await.map_err(|x| err(&x))?;
                Response::Done
            }
            Request::ClearNotes => {
                let notes = e.notes.clone();
                tokio::task::spawn_blocking(move || notes.clear_now()).await.map_err(|x| err(&x))?.map_err(|x| err(&x))?;
                Response::Done
            }
            Request::ForgetEpisode { id } => {
                let j = e.journal.clone();
                tokio::task::spawn_blocking(move || j.forget_episode_now(&id)).await.map_err(|x| err(&x))?.map_err(|x| err(&x))?;
                Response::Done
            }
            Request::ClearHistory => {
                let j = e.journal.clone();
                tokio::task::spawn_blocking(move || j.clear_now()).await.map_err(|x| err(&x))?.map_err(|x| err(&x))?;
                Response::Done
            }
            // traitées par `account_request` avant d'arriver ici
            Request::Me | Request::SsoProviders | Request::SsoStart { .. } | Request::SsoFinish { .. } | Request::SignOut | Request::Accounts | Request::Invite { .. } | Request::Uninvite { .. } | Request::AccountUpdate { .. } | Request::AccountRemove { .. } | Request::SsoConfig | Request::PutSsoConfig { .. } | Request::PutSignup { .. } | Request::PasswordSignIn { .. } | Request::PasswordSignUp { .. } | Request::PasswordChange { .. } => return Err("requête de compte inattendue".into()),
            Request::PairCode => {
                let (code, invitation) = self.new_pairing();
                Response::PairCode { code, invitation, expires_in_secs: 600 }
            }
            Request::Devices => Response::Devices { devices: self.devices.info(&e.profile, &hub.online(), &device.id) },
            Request::RevokeDevice { id } => {
                let d = self.devices.list().into_iter().find(|d| d.id == id).ok_or("appareil inconnu")?;
                if d.profile != e.profile {
                    return Err("appareil d'un autre profil".into());
                }
                self.devices.revoke(&id);
                hub.kick(&id);
                Response::Done
            }
            Request::Medic => Response::Medic { report: crate::medic::report(hub, device).await },
            Request::Capabilities => {
                let mac = cfg!(target_os = "macos");
                // accès complet au disque : la base de Messages se lit
                let disk = || std::env::var_os("HOME").map(std::path::PathBuf::from).is_some_and(|h| std::fs::File::open(h.join("Library/Messages/chat.db")).is_ok());
                Response::Capabilities {
                    caps: akastan_link::proto::Capabilities {
                        os: std::env::consts::OS.into(),
                        eventkit: mac,
                        imessage: mac,
                        audio: mac,
                        browser: crate::browser::available(),
                        calendar_access: mac.then(akastan_connectors::calendar_mac::authorized),
                        reminders_access: mac.then(akastan_connectors::reminders_mac::authorized),
                        full_disk_access: mac.then(disk),
                    },
                }
            }
            Request::Voices => {
                let key = e.vault.get(akastan_core::secrets::names::ELEVENLABS_API_KEY).ok_or("Clé ElevenLabs absente du serveur.")?;
                let r = akastan_connectors::http_client()
                    .get("https://api.elevenlabs.io/v2/voices")
                    .query(&[("page_size", "100")])
                    .header("xi-api-key", key.expose())
                    .send()
                    .await
                    .map_err(|x| err(&x))?;
                if !r.status().is_success() {
                    return Err(format!("ElevenLabs refuse la liste des voix ({}).", r.status().as_u16()));
                }
                let v: serde_json::Value = r.json().await.map_err(|x| err(&x))?;
                let voices = v["voices"].as_array().into_iter().flatten().filter_map(|x| Some((x["voice_id"].as_str()?.to_string(), x["name"].as_str()?.to_string()))).collect();
                Response::Voices { voices }
            }
            Request::McpDetect { name, url } => {
                use akastan_brain::mcp_auth::{Detected, detect};
                let (d, detail) = detect(&url, akastan_core::settings::is_personal_mcp(&name)).await.map_err(|x| err(&x))?;
                Response::McpDetected { name, mode: match d { Detected::None => "none", Detected::Key => "key", Detected::Oauth => "oauth" }.into(), detail }
            }
            Request::McpSetKey { name, url, key } => {
                validate_secret_name(&akastan_brain::mcp_auth::key_name(&name))?;
                let auth = akastan_brain::mcp_auth::try_key(&url, &key, akastan_core::settings::is_personal_mcp(&name)).await.map_err(|x| err(&x))?;
                e.vault.set(&akastan_brain::mcp_auth::key_name(&name), key.trim()).map_err(|x| err(&x))?;
                if admin && !akastan_core::settings::is_personal_mcp(&name) {
                    self.sync_server(&e.profile).await;
                }
                e.mcp.forget(&name).await;
                let en = e.clone();
                tokio::spawn(async move { en.mcp_changed().await });
                Response::McpAuthSet { name, auth }
            }
            Request::McpOauthStart { name, url, port } => {
                validate_secret_name(&akastan_brain::mcp_auth::oauth_name(&name))?;
                let (flow, auth_url) = akastan_brain::mcp_auth::start(&name, &url, port).await.map_err(|x| err(&x))?;
                e.mcp.add_flow(flow).await;
                Response::McpOauthUrl { name, url: auth_url }
            }
            Request::McpOauthFinish { name, state, code, iss } => {
                let flow = e.mcp.take_flow(&state).await.filter(|f| f.server == name).ok_or("connexion expirée ou inconnue : recommencez")?;
                let tokens = akastan_brain::mcp_auth::finish(&flow, &code, iss.as_deref()).await.map_err(|x| err(&x))?;
                e.vault.set(&akastan_brain::mcp_auth::oauth_name(&name), &serde_json::to_string(&tokens).map_err(|x| err(&x))?).map_err(|x| err(&x))?;
                if admin && !akastan_core::settings::is_personal_mcp(&name) {
                    self.sync_server(&e.profile).await;
                }
                e.mcp.forget(&name).await;
                let en = e.clone();
                tokio::spawn(async move { en.mcp_changed().await });
                Response::McpAuthSet { name, auth: akastan_core::settings::McpAuth::Oauth }
            }
            Request::McpTools { name } => {
                let ro = e.mcp_read_only.read().await.clone();
                let mut tools: Vec<akastan_link::proto::McpToolInfo> = e.mcp_catalog.read().await.iter().filter(|t| t.0 == name).map(|t| akastan_link::proto::McpToolInfo { name: t.1.clone(), description: t.2.chars().take(160).collect(), read_only: ro.contains(&(t.0.clone(), t.1.clone())) }).collect();
                if tools.is_empty() {
                    // serveur pas encore au catalogue (ajouté, désactivé) : on le joint
                    let server = e.settings.read().await.mcp.iter().find(|m| m.name == name).cloned().ok_or("serveur inconnu (enregistrez d'abord)")?;
                    let c = tokio::time::timeout(std::time::Duration::from_secs(30), async { akastan_brain::mcp::McpClient::connect(&server, &e.vault).await?.list_tools().await }).await.map_err(|_| "pas de réponse en 30 s".to_string())?.map_err(|x| err(&x))?;
                    tools = c.into_iter().map(|t| akastan_link::proto::McpToolInfo { name: t.name, description: t.description.chars().take(160).collect(), read_only: t.read_only }).collect();
                }
                Response::McpTools { name, tools }
            }
            Request::McpSignOut { name } => {
                for n in [akastan_brain::mcp_auth::key_name(&name), akastan_brain::mcp_auth::oauth_name(&name)] {
                    validate_secret_name(&n)?;
                    let _ = e.vault.delete(&n);
                }
                if admin && !akastan_core::settings::is_personal_mcp(&name) {
                    self.sync_server(&e.profile).await;
                }
                e.mcp.forget(&name).await;
                Response::Done
            }
            Request::RestDetect { name, spec } => {
                use akastan_brain::rest::{Security, fetch, parse, security};
                use akastan_core::settings::McpAuth;
                let guarded = akastan_core::settings::is_personal_mcp(&name);
                let doc = fetch(&spec, guarded).await.map_err(|x| err(&x))?;
                let base = e.settings.read().await.mcp.iter().find_map(|m| match &m.transport {
                    akastan_core::settings::McpTransport::Rest { base_url, .. } if m.name == name => Some(base_url.clone()),
                    _ => None,
                });
                let api = parse(&doc, &spec, base.as_deref().unwrap_or_default()).map_err(|x| err(&x))?;
                let (auth, how) = match security(&doc) {
                    Security::None => (McpAuth::None, "sans authentification".to_string()),
                    Security::Bearer => (McpAuth::Key { header: "Authorization".into(), prefix: "Bearer ".into() }, "jeton Bearer".into()),
                    Security::Header(h) => (McpAuth::Key { header: h.clone(), prefix: String::new() }, format!("clé en en-tête {h}")),
                    Security::Query(p) => (McpAuth::Query { param: p.clone() }, format!("clé en paramètre {p}")),
                    Security::Oauth { .. } => (McpAuth::Oauth, "OAuth 2".into()),
                };
                let more = if api.dropped > 0 { format!(" (+{} écartées)", api.dropped) } else { String::new() };
                Response::RestDetected { name, auth, detail: format!("{} opérations{more} · {how}", api.ops.len()) }
            }
            Request::RestSetKey { name, key } => {
                let k = akastan_brain::mcp_auth::key_name(&name);
                validate_secret_name(&k)?;
                let key = key.trim();
                if key.is_empty() || key.chars().any(|c| c.is_control()) {
                    return Err("clé vide ou invalide".into());
                }
                e.vault.set(&k, key).map_err(|x| err(&x))?;
                let auth = e.settings.read().await.mcp.iter().find(|m| m.name == name).map(|m| m.auth.clone()).unwrap_or_default();
                if admin && !akastan_core::settings::is_personal_mcp(&name) {
                    self.sync_server(&e.profile).await;
                }
                e.mcp.forget(&name).await;
                let en = e.clone();
                tokio::spawn(async move { en.mcp_changed().await });
                Response::McpAuthSet { name, auth }
            }
            Request::RestOauthStart { name, port } => {
                use akastan_brain::rest::{Security, fetch, security};
                validate_secret_name(&akastan_brain::mcp_auth::oauth_name(&name))?;
                let server = e.settings.read().await.mcp.iter().find(|m| m.name == name).cloned().ok_or("API inconnue (enregistrez d'abord)")?;
                let akastan_core::settings::McpTransport::Rest { spec, client_id, .. } = &server.transport else { return Err("ce n'est pas une API REST".into()) };
                let doc = fetch(spec, akastan_core::settings::is_personal_mcp(&name)).await.map_err(|x| err(&x))?;
                let Security::Oauth { auth_url, token_url, scopes } = security(&doc) else { return Err("cette API n'annonce pas de connexion OAuth 2".into()) };
                let secret = e.vault.get(&akastan_brain::mcp_auth::client_secret_name(&name)).map(|s| s.expose().to_string());
                let (flow, url) = akastan_brain::mcp_auth::start_manual(&name, &auth_url, &token_url, &scopes, client_id, secret, port).await.map_err(|x| err(&x))?;
                e.mcp.add_flow(flow).await;
                Response::McpOauthUrl { name, url }
            }
            Request::Try { need } => crate::medic::try_need(hub, &need).await?,
            Request::RestartCore => {
                tracing::info!(appareil = %device.name, "redémarrage du noyau demandé");
                self.restart.notify_one();
                Response::Done
            }
            Request::ProviderModels { provider, key } => {
                let same_url = e.settings.read().await.provider(&provider.id).is_some_and(|p| p.base_url == provider.base_url);
                let key = key.or_else(|| same_url.then(|| e.vault.get(&akastan_core::secrets::provider_key(&provider.id)).map(|k| k.expose().to_string())).flatten());
                Response::ProviderModels { models: crate::medic::provider_models(&provider, key).await?, id: provider.id.clone() }
            }
            Request::TestCall { number } => {
                let n: String = number.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
                if !n.starts_with('+') || n.len() < 11 {
                    return Err("Ce numéro semble incomplet.".into());
                }
                // seul un numéro vérifié par le code SMS peut être appelé
                if e.settings.read().await.phone.mobile_to != n {
                    return Err("Vérifiez d'abord ce numéro avec le code reçu par SMS.".into());
                }
                if !e.phone.lines().await.iter().any(|l| l.name == "ovh") {
                    return Err("Le noyau n'a pas encore de ligne téléphonique : l'administrateur la règle dans Réglages → Téléphone. Le numéro est gardé.".into());
                }
                tracing::info!(appareil = %device.name, "appel d'essai de l'accueil");
                let phone = e.phone.clone();
                tokio::spawn(async move {
                    let mut a = akastan_core::domain::Alert::new("essai-accueil", akastan_core::domain::Level::Urgent, "accueil", "Appel d'essai", "Bonjour, c'est Alfred. Ceci est un appel d'essai : votre numéro fonctionne. À bientôt.");
                    a.reason = "appel d'essai".into();
                    a.public_title = Some("un appel d'essai".into());
                    phone.alert_on(a, Some("ovh")).await;
                });
                Response::Done
            }
            Request::PhoneSendCode { number } => {
                let n: String = number.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
                // pas encore de compte SMS : le numéro est retenu sans vérification (code OTP à venir)
                let Ok(sms) = self.ovh_sms() else {
                    if !crate::sms::french_mobile(&n) {
                        return Err("Ce numéro ne ressemble pas à un portable (06 ou 07).".into());
                    }
                    e.edit_settings(|s| s.phone.mobile_to = n.clone()).await?;
                    tracing::info!(appareil = %device.name, "numéro de portable enregistré sans vérification (pas de compte SMS)");
                    return Ok(Response::PhoneSaved);
                };
                let code = self.codes.issue(&device.id, &n, std::time::Instant::now())?;
                tracing::info!(appareil = %device.name, "code de vérification du numéro envoyé par SMS");
                sms.send(&n, &format!("Alfred : votre code de vérification est {code}. Il expire dans 10 minutes.")).await?;
                Response::Done
            }
            Request::PhoneVerifyCode { number, code } => {
                let n: String = number.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
                self.codes.verify(&device.id, &n, &code, std::time::Instant::now())?;
                e.edit_settings(|s| s.phone.mobile_to = n.clone()).await?;
                tracing::info!(appareil = %device.name, "numéro de portable vérifié");
                Response::Done
            }
            Request::Onboarded => {
                self.layout.update(&e.profile, |p| p.onboarded = true).map_err(|x| err(&x))?;
                Response::Done
            }
            Request::BankLinks => {
                let stored = e.vault.get(akastan_core::secrets::names::ENABLEBANKING_SESSION);
                let items = stored
                    .map(|s| akastan_connectors::enablebanking::sessions(s.expose()))
                    .unwrap_or_default()
                    .iter()
                    .map(|v| akastan_link::proto::BankLinkInfo {
                        bank: v["banque"].as_str().unwrap_or("Banque").to_string(),
                        until: v["valid_until"].as_str().and_then(|d| d.get(..10)).unwrap_or_default().to_string(),
                        accounts: v["accounts"].as_array().map_or(0, |a| a.len()),
                    })
                    .collect();
                Response::BankLinks { items }
            }
            Request::BankLink { bank, country } => {
                let eb = enable_banking(e).await?;
                let country = if country.trim().is_empty() { "FR".to_string() } else { country.trim().to_uppercase() };
                let banks = eb.banks(&country).await.map_err(|x| err(&x))?;
                let want = akastan_voice::text::normalize(&bank);
                let found: Vec<&(String, i64)> = banks.iter().filter(|(n, _)| akastan_voice::text::normalize(n).contains(&want)).collect();
                let (name, max) = match found.as_slice() {
                    [one] => (*one).clone(),
                    [] => return Err(format!("banque « {bank} » introuvable ({country})")),
                    many => many
                        .iter()
                        .find(|(n, _)| akastan_voice::text::normalize(n) == want)
                        .map(|x| (*x).clone())
                        .ok_or_else(|| format!("plusieurs banques : {}", many.iter().take(6).map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")))?,
                };
                let mut b = [0u8; 16];
                ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).map_err(|_| "aléa indisponible".to_string())?;
                let state: String = b.iter().map(|x| format!("{x:02x}")).collect();
                e.vault.set(akastan_core::secrets::names::ENABLEBANKING_STATE, &state).map_err(|x| err(&x))?;
                let url = eb.start(&name, &country, max, &state).await.map_err(|x| err(&x))?;
                Response::BankLinkUrl { url, bank: name }
            }
            Request::BankCode { url } => {
                let eb = enable_banking(e).await?;
                let (code, state) = akastan_connectors::enablebanking::code_from_url(&url).ok_or("aucun code dans cette adresse (autorisation refusée ou adresse incomplète)")?;
                // l'état doit être celui de notre demande : une adresse venue d'ailleurs est refusée
                if e.vault.get(akastan_core::secrets::names::ENABLEBANKING_STATE).is_none_or(|s| s.expose() != state) {
                    return Err("cette adresse ne correspond pas à l'autorisation demandée : recommencez".into());
                }
                let sess = eb.session(&code).await.map_err(|x| err(&x))?;
                let all = akastan_connectors::enablebanking::add_session(e.vault.get(akastan_core::secrets::names::ENABLEBANKING_SESSION).as_ref().map(|s| s.expose()), sess);
                e.vault.set(akastan_core::secrets::names::ENABLEBANKING_SESSION, &all.to_string()).map_err(|x| err(&x))?;
                let _ = e.vault.delete(akastan_core::secrets::names::ENABLEBANKING_STATE);
                let en = e.clone();
                tokio::spawn(async move { en.poll_bank_now().await });
                Response::Done
            }
            Request::Reminders => {
                let list = e.reminders.upcoming(&["rappel", "alarme"]).await.map_err(|x| err(&x))?;
                Response::Reminders {
                    items: list
                        .into_iter()
                        .take(100)
                        .map(|r| akastan_link::proto::ReminderInfo {
                            text: r.payload["texte"].as_str().unwrap_or_default().to_string(),
                            daily: r.payload["tous_les_jours"].as_bool().unwrap_or(false),
                            active: r.payload["actif"].as_bool().unwrap_or(true),
                            due: r.due_at.timestamp_millis(),
                            kind: r.kind,
                            id: r.id,
                        })
                        .collect(),
                }
            }
            Request::SetReminderActive { id, active } => {
                e.alarms.set_active(&id, active).await?;
                crate::engine::refresh_reminders_card(e).await;
                Response::Done
            }
            Request::SkipReminder { id } => {
                e.alarms.skip(&id).await?;
                crate::engine::refresh_reminders_card(e).await;
                Response::Done
            }
            Request::DeleteReminder { id } => {
                e.alarms.cancel(&id).await?;
                crate::engine::refresh_reminders_card(e).await;
                Response::Done
            }
            Request::Watches => {
                let tz = e.settings.read().await.tz();
                let list = e.watches.list().await.map_err(|x| err(&x))?;
                Response::Watches {
                    items: list
                        .into_iter()
                        .map(|w| akastan_link::proto::WatchInfo { schedule: w.schedule.label(tz), next: w.next_at.timestamp_millis(), last: w.last_said, active: w.active, instruction: w.instruction, id: w.id })
                        .collect(),
                }
            }
            Request::SetWatchActive { id, active } => {
                let tz = e.settings.read().await.tz();
                e.watches.set_active(&id, active, tz).await.map_err(|x| err(&x))?;
                e.watch_changed.notify_one();
                Response::Done
            }
            Request::DeleteWatch { id } => {
                e.watches.remove(&id).await.map_err(|x| err(&x))?;
                e.watch_changed.notify_one();
                Response::Done
            }
            Request::PauseAlarms { minutes } => {
                match minutes {
                    None => e.alarms.resume().await?,
                    Some(0) => e.alarms.pause(None).await?,
                    Some(m) => e.alarms.pause(Some(chrono::Utc::now() + chrono::Duration::minutes(m.min(60 * 24 * 30) as i64))).await?,
                }
                Response::Done
            }
        })
    }
}

/// Noms de secrets acceptés depuis un appareil : ceux qu'Akastan connaît, jamais la clé de la base.
/// Événements du HUD dont le traitement peut agir sur l'appareil et attendre sa réponse (validation d'une action,
/// geste sur un bouton) : jamais attendus dans la boucle de liaison, qui doit rester libre de lire cette réponse.
fn may_wait_on_device(ev: &HudEvent) -> bool {
    matches!(ev, HudEvent::Decide { .. } | HudEvent::Action { .. })
}

fn validate_secret_name(name: &str) -> Result<(), String> {
    use akastan_core::secrets::names;
    if name == names::DB_KEY {
        return Err("secret réservé".into());
    }
    let ok = name.len() <= 128 && name.chars().all(|c| c.is_ascii_alphanumeric() || "_:-.".contains(c));
    if ok { Ok(()) } else { Err("nom de secret invalide".into()) }
}

/// Client Enable Banking du profil (identifiant d'application des réglages, clé privée du trousseau).
async fn enable_banking(e: &crate::engine::Engine) -> Result<akastan_connectors::enablebanking::EnableBanking, String> {
    let app = e.settings.read().await.bank.enablebanking_app_id.clone();
    let key = e.vault.get(akastan_core::secrets::names::ENABLEBANKING_KEY).filter(|_| !app.is_empty()).ok_or("Enable Banking n'est pas configuré (identifiant et clé de l'application)")?;
    Ok(akastan_connectors::enablebanking::EnableBanking::new(akastan_connectors::http_client(), &app, key))
}

/// Serveurs MCP renommés entre deux versions des réglages : un nom disparu et un nom apparu qui ont la même
/// adresse (ou commande), et elle seule de part et d'autre. Ni la place dans la liste ni un serveur retiré en
/// même temps ne décalent la correspondance ; un cas ambigu ne migre rien.
fn mcp_renames(old: &[akastan_core::settings::McpServer], new: &[akastan_core::settings::McpServer]) -> Vec<(String, String)> {
    let gone: Vec<_> = old.iter().filter(|o| !new.iter().any(|n| n.name == o.name)).collect();
    let added: Vec<_> = new.iter().filter(|n| !old.iter().any(|o| o.name == n.name)).collect();
    gone.iter()
        .filter_map(|o| {
            let same: Vec<_> = added.iter().filter(|n| n.transport == o.transport).collect();
            let unique = same.len() == 1 && gone.iter().filter(|g| g.transport == o.transport).count() == 1;
            unique.then(|| (o.name.clone(), same[0].name.clone()))
        })
        .collect()
}

/// Nouveau profil : fournisseurs et cerveau du profil principal (celui de l'administrateur), avec leurs clés.
/// Les clés restent sur le noyau, dans le coffre du profil ; elles ne partent jamais vers les appareils.
impl Core {
    /// Compte SMS OVH du serveur : réglages et trousseau du profil principal (l'administrateur le règle).
    fn ovh_sms(&self) -> Result<crate::sms::OvhSms, String> {
        use akastan_core::profiles::MAIN;
        use akastan_core::secrets::{Vault, names};
        const MISSING: &str = "Le serveur n'envoie pas encore de SMS : l'administrateur règle le compte SMS OVH dans Réglages → Téléphone. Vous pouvez passer cette étape.";
        let service = akastan_core::settings::Settings::load(&self.layout.settings_path(MAIN)).map_err(|e| e.to_string())?.phone.sms_service.trim().to_string();
        let vault = Vault::for_profile(&self.layout, MAIN).map_err(|e| e.to_string())?;
        let key = |n: &str| vault.get(n).map(|v| v.expose().trim().to_string()).filter(|v| !v.is_empty());
        match (service.is_empty(), key(names::OVH_API_APP_KEY), key(names::OVH_API_APP_SECRET), key(names::OVH_API_CONSUMER_KEY)) {
            (false, Some(app_key), Some(app_secret), Some(consumer_key)) => Ok(crate::sms::OvhSms { service, app_key, app_secret, consumer_key }),
            _ => Err(MISSING.into()),
        }
    }
}

/// Requêtes réservées à l'administrateur : elles règlent ou révèlent le serveur.
fn server_only(req: &Request) -> bool {
    match req {
        Request::MapKey | Request::ProviderModels { .. } | Request::RestartCore => true,
        // MCP : un membre règle seulement les siens (« moi-… », HTTPS public, voir akastan_brain::guard)
        Request::McpDetect { name, .. } | Request::McpSetKey { name, .. } | Request::McpOauthStart { name, .. } | Request::McpOauthFinish { name, .. } | Request::McpTools { name } | Request::McpSignOut { name } | Request::RestDetect { name, .. } | Request::RestSetKey { name, .. } | Request::RestOauthStart { name, .. } => !akastan_core::settings::is_personal_mcp(name),
        Request::DeleteSecretPrefix { prefix } => !prefix.starts_with(&format!("mcp:{}", akastan_core::settings::PERSONAL_MCP)),
        Request::SetSecret { name, .. } | Request::DeleteSecret { name } => is_server(name),
        _ => false,
    }
}

/// Partie serveur (réglages et clés) de `from` recopiée sur `to` ; vrai si `to` a changé.
pub(crate) fn copy_server(layout: &Layout, from: &str, to: &str) -> Result<bool, String> {
    use akastan_core::secrets::Vault;
    use akastan_core::settings::Settings;
    let src = Settings::load(&layout.settings_path(from)).map_err(|e| e.to_string())?;
    let path = layout.settings_path(to);
    let mut dst = Settings::load(&path).map_err(|e| e.to_string())?;
    let mut changed = !dst.same_server(&src);
    if changed {
        dst.adopt_server(&src);
        dst.save(&path).map_err(|e| e.to_string())?;
    }
    let (a, b) = (Vault::for_profile(layout, from).map_err(|e| e.to_string())?, Vault::for_profile(layout, to).map_err(|e| e.to_string())?);
    for k in a.names().into_iter().filter(|k| is_server(k)) {
        if let Some(v) = a.get(&k)
            && b.get(&k).is_none_or(|old| old.expose() != v.expose())
        {
            b.set(&k, v.expose()).map_err(|e| e.to_string())?;
            changed = true;
        }
    }
    // une clé retirée chez l'administrateur l'est partout
    for k in b.names().into_iter().filter(|k| is_server(k) && a.get(k).is_none()) {
        b.delete(&k).map_err(|e| e.to_string())?;
        changed = true;
    }
    Ok(changed)
}

/// Journalise un message de l'appareil dont le traitement dans la boucle de lecture a dépassé 50 ms.
struct SlowGuard(&'static str, std::time::Instant);

impl Drop for SlowGuard {
    fn drop(&mut self) {
        let ms = self.1.elapsed().as_millis() as u64;
        if ms > 50 {
            tracing::info!(genre = self.0, ms, "minutage : message lent dans la boucle du noyau");
        }
    }
}

#[cfg(test)]
mod tests {
    use akastan_core::hud::HudEvent;

    /// Un membre ne peut ni inviter ni retirer une invitation (refusé avant toute écriture) ; un administrateur, si.
    #[tokio::test]
    async fn only_admins_manage_invitations() {
        use crate::accounts::{Identity, Outcome};
        use akastan_link::proto::Request;
        let dir = std::env::temp_dir().join(format!("akastan-invite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let core = super::Core::new(akastan_core::profiles::Layout::at(&dir)).unwrap();
        let who = |sub: &str, mail: &str| Identity { provider: "google".into(), subject: sub.into(), email: mail.into(), email_verified: true, name: sub.into() };
        let Outcome::Active(admin) = core.accounts.sign_in(&who("ana", "ana@boite.fr"), |_| Ok("p".into())).unwrap() else { panic!() };
        core.accounts.invite("leo@boite.fr").unwrap();
        let Outcome::Active(member) = core.accounts.sign_in(&who("leo", "leo@boite.fr"), |_| Ok("p2".into())).unwrap() else { panic!() };
        assert!(admin.is_admin() && !member.is_admin());
        let device = |account: &str| crate::devices::Device { id: format!("d-{account}"), name: "Mac".into(), platform: "macos".into(), fingerprint: String::new(), profile: "p".into(), paired_at: 0, last_seen: 0, account: account.into() };
        let ask = |d: crate::devices::Device, req: Request| {
            let core = core.clone();
            async move { core.account_request(&d, req).await.ok().unwrap().0 }
        };
        core.accounts.invite("zoe@boite.fr").unwrap();
        // membre : refusé, rien d'écrit
        assert!(ask(device(&member.id), Request::Invite { email: "intrus@x.fr".into() }).await.is_err());
        assert!(ask(device(&member.id), Request::Uninvite { email: "zoe@boite.fr".into() }).await.is_err());
        assert_eq!(core.accounts.invited(), vec!["zoe@boite.fr".to_string()]);
        // administrateur : accepté
        assert!(ask(device(&admin.id), Request::Invite { email: "max@boite.fr".into() }).await.is_ok());
        assert!(ask(device(&admin.id), Request::Uninvite { email: "zoe@boite.fr".into() }).await.is_ok());
        assert_eq!(core.accounts.invited(), vec!["max@boite.fr".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_bound_events_never_block_the_link() {
        // validation (`mac.agir` attend `ToCore::Acted`) et gestes : hors de la boucle
        assert!(super::may_wait_on_device(&HudEvent::Decide { action_id: "a1".into(), approve: true }));
        assert!(super::may_wait_on_device(&HudEvent::Decide { action_id: "a1".into(), approve: false }));
        assert!(super::may_wait_on_device(&HudEvent::Action { surface: "s".into(), component: "c".into(), name: "valider".into(), context: serde_json::json!({}) }));
        // immédiats, dans l'ordre d'arrivée
        for ev in [HudEvent::Summon, HudEvent::Hush, HudEvent::ConfirmShown("a1".into()), HudEvent::ConfirmHidden("a1".into())] {
            assert!(!super::may_wait_on_device(&ev), "{ev:?}");
        }
    }

    #[test]
    fn members_cannot_touch_the_server() {
        use akastan_link::proto::Request;
        let server = [
            Request::MapKey,
            Request::RestartCore,
            Request::SetSecret { name: "provider:anthropic".into(), value: "x".into() },
            Request::DeleteSecret { name: akastan_core::secrets::names::OVH_API_APP_SECRET.into() },
            Request::DeleteSecretPrefix { prefix: "mcp:notion:".into() },
            Request::McpSignOut { name: "notion".into() },
            Request::McpDetect { name: "notion".into(), url: "https://x".into() },
        ];
        for r in &server {
            assert!(super::server_only(r), "{r:?}");
        }
        let personal = [
            Request::Settings,
            Request::SetSecret { name: akastan_core::secrets::names::GOOGLE_OAUTH.into(), value: "x".into() },
            Request::DeleteSecret { name: "site:impots.gouv.fr:password".into() },
            Request::Reminders,
            Request::McpDetect { name: "moi-linear".into(), url: "https://mcp.linear.app/mcp".into() },
            Request::McpSignOut { name: "moi-linear".into() },
            Request::DeleteSecretPrefix { prefix: "mcp:moi-linear:".into() },
            Request::SetSecret { name: "mcp:moi-linear:__key".into(), value: "x".into() },
        ];
        for r in &personal {
            assert!(!super::server_only(r), "{r:?}");
        }
    }

    #[test]
    fn lobby_gate_caps_presence_and_arrivals() {
        let g = super::LobbyGate::default();
        let held: Vec<_> = (0..super::LOBBY_MAX).map(|_| g.enter().expect("place libre")).collect();
        assert!(g.enter().is_none(), "salle pleine");
        drop(held);
        // places rendues, mais le débit de la minute est presque épuisé (33 arrivées comptées)
        let mut n = 0;
        while let Some(p) = g.enter() {
            drop(p);
            n += 1;
        }
        assert_eq!(n as u32, super::LOBBY_PER_MIN - super::LOBBY_MAX as u32 - 1);
    }

    #[test]
    fn mcp_renames_follow_the_address_not_the_position() {
        use akastan_core::settings::{McpServer, McpTransport};
        let srv = |name: &str, url: &str| McpServer { name: name.into(), transport: McpTransport::Http { url: url.into(), headers: vec![] }, sensitive: true, autonomous_tools: vec![], enabled: true, auth: Default::default() };
        let old = vec![srv("a", "https://a.ex"), srv("b", "https://b.ex"), srv("c", "https://c.ex")];
        // « a » retiré et « c » renommé « notion » : l'appariement par position se décalait
        let new = vec![srv("b", "https://b.ex"), srv("notion", "https://c.ex")];
        assert_eq!(super::mcp_renames(&old, &new), vec![("c".to_string(), "notion".to_string())]);
        // deux serveurs à la même adresse : ambigu, rien ne migre
        let old = vec![srv("x", "https://same.ex"), srv("y", "https://same.ex")];
        let new = vec![srv("z", "https://same.ex")];
        assert!(super::mcp_renames(&old, &new).is_empty());
    }
}
