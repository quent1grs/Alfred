//! Moteur d'Akastan : connecteurs → pipeline → escalade (maison : voix + HUD ; absent : téléphone),
//! actions et validations, rappels, briefing, présence. Tout tourne dans ce processus.

use std::sync::Arc;
use std::time::Duration;

use akastan_brain::mcp::McpHub;
use akastan_brain::persona;
use akastan_connectors::calendar::Calendar;
use akastan_connectors::github::Github;
use akastan_connectors::gmail::Gmail;
use akastan_connectors::gocardless::Bank;
use akastan_connectors::ics::IcsSource;
use akastan_connectors::weather::Weather;
use akastan_connectors::{Connector, http_client};
use akastan_core::actions::{ActionService, ActionSpec, ApprovalNotifier, Policy, Registry, Status};
use akastan_core::domain::{Alert, Event, Level};
use akastan_core::hud::{Card, CardKind, Confirm, HudCommand, HudEvent, Row};
use akastan_core::llm::{Ollama, Router};
use akastan_core::memory::{Cooldowns, Memory};
use akastan_core::journal::Journal;
use akastan_core::notes::Notes;
use akastan_core::pipeline::{Escalation, Pipeline, Presence};
use akastan_core::profiles::Layout;
use akastan_core::scheduler::{Reminder, Reminders, next_daily};
use akastan_core::secrets::{Vault, names};
use akastan_core::settings::{CalendarSource, Settings};
use akastan_core::store::{Db, new_id, now_ms};
use akastan_core::vigile::Vigile;
use akastan_voice::home::{Decider, HomeCommand, Opener};
use async_trait::async_trait;
use chrono::Utc;
use rusqlite::params;
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock, mpsc};

use crate::alfred::{self, McpCatalog};

mod actions;
pub mod connect;
mod escalate;
mod loops;
mod session;

use actions::{alarm_actions, around_action, mcp_action, not_relevant_action, place_action, push_reminders_card, route_action, tasks_actions, watch_actions};
pub use actions::{LINGER_KEY, linger, refresh_reminders_card, reminders_card, show_only};
use escalate::{Escalate, HudApprovals, Prepared, quiet_or_spoken, set_aside, silent_cards};
use session::Warm;

/// Délai de sécurité entre l'apparition de la carte de confirmation et la prise en compte d'un « oui » vocal.
const CONFIRM_ARM: Duration = Duration::from_millis(900);
/// Une action préparée reste proposée 30 minutes au plus (moins si son échéance est plus proche).
/// Carte « Bureau bruyant » et jour de sa dernière proposition.
const OPEN_SPACE_SURFACE: &str = "open-space";
const OPEN_SPACE_OFFER_KEY: &str = "offre_open_space";
const PREPARED_TTL: chrono::Duration = chrono::Duration::minutes(30);
/// Délai accordé aux boucles de fond pour s'arrêter d'elles-mêmes.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Engine {
    /// Boucles de fond du profil (moteur et hub) : arrêtées ensemble par [`Engine::shutdown`].
    pub tasks: crate::tasks::Tasks,
    /// Une tâche attend le calme pour résumer les conversations finies (voir `session_ended`).
    pub summary_pending: std::sync::atomic::AtomicBool,
    pub settings: Arc<RwLock<Settings>>,
    pub vault: Vault,
    pub db: Db,
    pub actions: ActionService,
    pub pipeline: Arc<Pipeline>,
    pub memory: Memory,
    pub presence: Presence,
    pub hud: mpsc::UnboundedSender<HudCommand>,
    pub home: Arc<Mutex<Option<mpsc::UnboundedSender<HomeCommand>>>>,
    pub connectors: Vec<Arc<dyn Connector>>,
    pub gmail: Option<Arc<Gmail>>,
    /// Autres boîtes Google suivies (Vigile et factures seulement).
    pub more_gmail: Vec<Arc<Gmail>>,
    /// Agenda (s'il est relié) : personnes rencontrées, corrélation.
    calendar: Option<Arc<Calendar>>,
    pub bank: Option<Arc<Bank>>,
    pub weather: Option<Arc<Weather>>,
    /// Recherche et lecture web (moteurs mis à jour à l'enregistrement des réglages).
    pub web: Arc<akastan_connectors::web::Web>,
    /// Adresses, trajets, transports en commun, lieux autour (serveurs et clé relus à l'enregistrement).
    pub maps: Arc<akastan_connectors::route::Router>,
    pub reminders: Reminders,
    /// Sonnerie, report, suspension des alarmes.
    pub alarms: Arc<crate::alarms::Alarms>,
    /// Veilles (tâches de fond) et leur réveil.
    pub watches: crate::watches::Watches,
    pub watch_changed: Arc<tokio::sync::Notify>,
    pub mcp: Arc<McpHub>,
    pub mcp_catalog: McpCatalog,
    /// Outils MCP que leur serveur déclare en lecture seule (serveur, outil).
    pub mcp_read_only: RwLock<std::collections::HashSet<(String, String)>>,
    pub phone: Arc<crate::phone::Phone>,
    /// Réglages personnels changés à la voix (et leur annulation) : un seul chemin, un verrou par profil.
    pub personal: Arc<crate::personal::Personal>,
    pub ollama: crate::ollama::OnDemand,
    pub notes: Notes,
    /// Mémoire de travail en blocs (tenue par Alfred, rangée la nuit).
    pub blocks: akastan_core::blocks::Blocks,
    pub journal: Journal,
    /// Session de la maison prête d'avance (option).
    warm: Mutex<Option<Warm>>,
    /// Inactivité de Monsieur sur l'appareil le plus récemment utilisé (secondes ; `u32::MAX` : inconnue).
    pub user_idle: std::sync::atomic::AtomicU32,
    /// Appareils connectés (une alarme sonne sur l'un d'eux ; sinon Alfred appelle).
    pub devices_online: std::sync::atomic::AtomicUsize,
    pub profile: String,
    /// Les dernières alertes émises par le Vigile, rappelées à la conversation (`recent_proactive_events`).
    pub recent_alerts: akastan_core::proactive::RecentAlerts,
    /// Actions préparées par Alfred de lui-même, en attente.
    prepared: Prepared,
    /// Carte de confirmation réellement à l'écran, et depuis quand (garde-fou du « oui » vocal).
    confirm_seen: crate::autonomy_tools::Visible,
    pub settings_path: std::path::PathBuf,
    /// Dernier relevé de chaque connecteur (Alfred Medic).
    pub status: Mutex<std::collections::HashMap<String, Status_>>,
    /// Latences mesurées des dernières conversations (Alfred Medic) : (premier mot du cerveau, ouverture).
    pub latency: Mutex<std::collections::HashMap<&'static str, u32>>,
    /// Navigateur du noyau (phase 5).
    pub browser: Arc<crate::browser::CoreBrowser>,
    /// Dossier du noyau : identifiants OAuth de l'administrateur (`sso.json`).
    pub core_dir: std::path::PathBuf,
    /// Demande de Monsieur en attente d'un service à relier (voir [`connect`]).
    pub waiting: connect::Waiting,
    /// Connecteurs montés à chaud (compte relié moteur en marche).
    pub late_connectors: std::sync::RwLock<Vec<Arc<dyn Connector>>>,
}

/// État du dernier relevé d'un connecteur.
#[derive(Debug, Clone, Default)]
pub struct Status_ {
    pub ok: bool,
    pub at: i64,
    pub latency_ms: u32,
    pub error: String,
}

/// Ancien compte Google unique (`google_oauth`) : rangé sous son adresse et ajouté à la liste des comptes.
fn migrate_google(vault: &Vault, settings: &mut Settings, path: &std::path::Path) {
    let Some(raw) = vault.get(names::GOOGLE_OAUTH) else { return };
    let Ok(tk) = serde_json::from_str::<crate::sso::GoogleTokens>(raw.expose()) else { return };
    let email = tk.email.trim().to_lowercase();
    if email.is_empty() || vault.set(&akastan_core::secrets::google_key(&email), raw.expose()).is_err() {
        return;
    }
    if !settings.mail.google_accounts.iter().any(|a| a.email == email) {
        settings.mail.google_accounts.insert(0, akastan_core::settings::GoogleAccount { email: email.clone(), ..Default::default() });
    }
    // l'adresse manuelle était celle du compte relié : elle n'a pas de mot de passe d'application
    if settings.mail.gmail_address.trim().eq_ignore_ascii_case(&email) && vault.get(names::GMAIL_APP_PASSWORD).is_none() {
        settings.mail.gmail_address.clear();
    }
    if settings.save(path).is_ok() {
        let _ = vault.delete(names::GOOGLE_OAUTH);
        tracing::info!("compte Google rangé dans la liste des comptes");
    }
}

impl Engine {
    /// Moteur d'un profil : sa base, ses connecteurs, son coffre. `hud` : vers l'appareil où se trouve la personne.
    pub async fn start(layout: &Layout, profile: &str, vault: Vault, hud: mpsc::UnboundedSender<HudCommand>, home_now: bool) -> anyhow::Result<Arc<Self>> {
        let settings_path = layout.settings_path(profile);
        let mut settings = Settings::load(&settings_path).unwrap_or_else(|e| {
            tracing::warn!(profil = profile, erreur = %e, "réglages illisibles, valeurs par défaut");
            Settings::default()
        });
        migrate_google(&vault, &mut settings, &settings_path);
        std::fs::create_dir_all(layout.profile_dir(profile))?;
        let key = vault.db_key()?;
        let db = Db::open(&layout.db_path(profile), &key)?;
        let tz = settings.tz();
        let http = http_client();

        // connecteurs configurés
        let mut connectors: Vec<Arc<dyn Connector>> = Vec::new();
        let weather = (!settings.general.home_city.is_empty()).then(|| Weather::new(http.clone(), &settings.general.home_city, tz));
        // comptes Google reliés (OAuth) : le premier dont les mails sont suivis est la boîte principale (outils,
        // brouillons, envois) ; les autres sont seulement surveillés (Vigile, factures). Sans compte Google : le
        // mot de passe d'application.
        type Token = Arc<dyn akastan_connectors::google::AccessToken>;
        let google: Vec<(akastan_core::settings::GoogleAccount, Token)> = settings
            .mail
            .google_accounts
            .iter()
            .filter(|a| vault.get(&akastan_core::secrets::google_key(&a.email)).is_some())
            .map(|a| (a.clone(), Arc::new(crate::sso::VaultToken { vault: vault.clone(), key: akastan_core::secrets::google_key(&a.email), core_dir: layout.core_dir(), lock: Default::default() }) as Token))
            .collect();
        let mut boxes = google.iter().filter(|(a, _)| a.mail).map(|(a, t)| Gmail::with_auth(&a.email, akastan_connectors::gmail::Auth::Google(t.clone()), settings.mail.standard_senders.clone()));
        let gmail = match (boxes.next(), settings.mail.gmail_address.is_empty(), vault.get(names::GMAIL_APP_PASSWORD)) {
            (Some(g), _, _) => Some(g),
            (None, false, Some(pw)) => Some(Gmail::new(&settings.mail.gmail_address, pw, settings.mail.standard_senders.clone())),
            _ => None,
        };
        let more_gmail: Vec<Arc<Gmail>> = boxes.collect();
        let google_calendars: Vec<akastan_connectors::google::GoogleCalendar> = google.iter().filter(|(a, _)| a.calendar).map(|(a, t)| akastan_connectors::google::GoogleCalendar::new(http.clone(), t.clone(), &a.email)).collect();
        // agenda : celui du Mac s'il est choisi (ou en automatique s'il est déjà autorisé), sinon l'adresse iCal
        use akastan_connectors::calendar::Source;
        let ics = vault.get(names::CALENDAR_ICS_URL).and_then(|u| IcsSource::new(http.clone(), u.expose(), &settings.mail.primary_address(), tz).ok());
        let mac = || Source::Mac(akastan_connectors::calendar_mac::MacSource { exclude: settings.calendar.mac_exclude.clone() });
        let calendar = match settings.calendar.source {
            CalendarSource::Mac => {
                if !akastan_connectors::calendar_mac::request().await {
                    tracing::warn!("accès à l'agenda du Mac refusé");
                }
                Some(Calendar::new(mac(), tz))
            }
            // agendas Google reliés : lus directement chez Google
            CalendarSource::Auto if !google_calendars.is_empty() => Some(Calendar::new(Source::Google(google_calendars), tz)),
            CalendarSource::Auto if akastan_connectors::calendar_mac::authorized() => Some(Calendar::new(mac(), tz)),
            CalendarSource::Auto | CalendarSource::Ics => ics.map(|s| Calendar::new(Source::Ics(s), tz)),
        };
        let github = vault.get(names::GITHUB_TOKEN).map(|t| Github::new(http.clone(), t, &settings.github.login));
        // Enable Banking d'abord (application déclarée et clé dans le trousseau), sinon GoCardless
        let eb_key = vault.get(names::ENABLEBANKING_KEY).filter(|_| !settings.bank.enablebanking_app_id.is_empty());
        let bank = match (vault.get(names::GOCARDLESS_SECRET_ID), vault.get(names::GOCARDLESS_SECRET_KEY), settings.bank.account_ids.is_empty()) {
            _ if eb_key.is_some() => eb_key.map(|k| Bank::enable(http.clone(), vault.clone(), &settings.bank.enablebanking_app_id, k, tz, settings.finance.horizon_days as i64, settings.finance.treasury_threshold)),
            (Some(i), Some(k), false) => Some(Bank::new(http.clone(), vault.clone(), i, k, settings.bank.account_ids.clone(), tz, settings.finance.horizon_days as i64, settings.finance.treasury_threshold)),
            _ => None,
        };
        if let Some(g) = &gmail {
            connectors.push(g.clone());
        }
        if let Some(c) = &calendar {
            connectors.push(c.clone());
        }
        if let Some(g) = &github {
            connectors.push(g.clone());
        }
        if let Some(b) = &bank {
            connectors.push(b.clone());
        }
        // Internet : lecture de pages toujours ; recherche avec les moteurs des réglages
        let web = akastan_connectors::web::Web::new(http.clone(), vault.clone(), settings.search.engines.clone());
        connectors.push(web.clone());
        if !settings.markets.watchlist.is_empty() {
            connectors.push(akastan_connectors::markets::Markets::new(http.clone(), settings.markets.watchlist.clone(), settings.markets.alert_pct));
        }

        // actions
        let reminders = Reminders::new(db.clone());
        let settings = Arc::new(RwLock::new(settings));
        let mcp = Arc::new(McpHub::default());
        let phone = Arc::new(crate::phone::Phone::new(settings.clone(), vault.clone(), db.clone()));
        let mut registry = Registry::default();
        registry.register(crate::phone::request_action(phone.clone()))?;
        let personal = crate::personal::Personal::new(settings_path.clone(), settings.clone(), phone.clone(), hud.clone());
        registry.register(crate::phone::schedule_action(phone.clone(), personal.clone()))?;
        registry.register(crate::personal::change_action(personal.clone()))?;
        registry.register(crate::personal::undo_action(personal.clone()))?;
        for c in &connectors {
            for a in c.clone().actions() {
                registry.register(crate::corrections::watch_drafts(a, &db))?;
            }
        }
        let alarms = crate::alarms::Alarms::new(reminders.clone(), hud.clone(), settings.clone(), settings_path.clone());
        for a in tasks_actions(&db, &reminders, &settings, &hud, &alarms) {
            registry.register(a)?;
        }
        for a in crate::files::actions(&hud) {
            registry.register(a)?;
        }
        for a in crate::system::actions(&hud, &settings, &settings_path) {
            registry.register(a)?;
        }
        // appareils de la maison : Chromecast (réseau local), litière PetKit
        for a in crate::appareils::actions(akastan_connectors::petkit::Petkit::new(http.clone(), vault.clone())) {
            registry.register(a)?;
        }
        for a in alarm_actions(&alarms, &settings) {
            registry.register(a)?;
        }
        registry.register(not_relevant_action(&db))?;
        let watches = crate::watches::Watches::new(db.clone()).await?;
        let watch_changed = Arc::new(tokio::sync::Notify::new());
        for a in watch_actions(&watches, &settings, &watch_changed) {
            registry.register(a)?;
        }
        let maps = Arc::new(akastan_connectors::route::Router::new(http.clone()));
        maps.configure(settings.read().await.maps.clone(), vault.get(names::NAVITIA_API_KEY));
        registry.register(route_action(maps.clone(), settings.clone(), hud.clone()))?;
        registry.register(place_action(maps.clone(), hud.clone()))?;
        registry.register(around_action(maps.clone(), settings.clone(), hud.clone()))?;
        // navigateur du noyau (lancé à la première page, arrêté après 5 min sans usage)
        let core_dir = settings_path.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        let browser = crate::browser::CoreBrowser::new(core_dir.join("navigateur"), vault.clone(), hud.clone());
        if crate::browser::available() {
            for a in crate::browser::actions(browser.clone()) {
                registry.register(a)?;
            }
        } else {
            tracing::info!("navigateur indisponible (Chromium absent) : capacité désactivée");
        }
        let notes = Notes::new(db.clone());
        let journal = Journal::new(db.clone());
        for a in notes.actions() {
            registry.register(a)?;
        }
        let blocks = akastan_core::blocks::Blocks::new(db.clone()).await?;
        for a in blocks.actions() {
            registry.register(a)?;
        }
        registry.register(akastan_core::blocks::search_action(db.clone()))?;
        for a in crate::memory_tools::actions(db.clone(), notes.clone(), journal.clone(), blocks.clone(), Memory::new(db.clone(), Cooldowns::default())) {
            registry.register(a)?;
        }
        for a in crate::learn::actions(db.clone()) {
            registry.register(a)?;
        }
        // phase 5 : retouche à la voix, autonomie progressive (le service d'actions est branché juste après)
        let service_cell: Arc<std::sync::OnceLock<ActionService>> = Default::default();
        let visible: crate::autonomy_tools::Visible = Default::default();
        for a in crate::autonomy_tools::actions(db.clone(), service_cell.clone(), visible.clone()) {
            registry.register(a)?;
        }
        registry.register(mcp_action(settings.clone(), vault.clone(), mcp.clone()))?;
        let connect_cell: Arc<std::sync::OnceLock<std::sync::Weak<Engine>>> = Default::default();
        registry.register(connect::connect_action(connect_cell.clone()))?;
        let actions = ActionService::new(db.clone(), Arc::new(registry)).with_notifier(Arc::new(HudApprovals(hud.clone())));
        let _ = service_cell.set(actions.clone());

        // Vigile local + pipeline
        let s = settings.read().await.clone();
        let (local, local_model) = local_provider(&s);
        let router = Arc::new(Router::new(Arc::from(local_llm(&s, &vault, Duration::from_secs(s.brain.timeout_secs))?), None, s.brain.sensitive_policy));
        let memory = Memory::new(db.clone(), Cooldowns { notify: chrono::Duration::minutes(s.antispam.notify_cooldown_min as i64), call: chrono::Duration::minutes(s.antispam.call_cooldown_min as i64) });
        let presence = Presence::new(home_now);
        let home = Arc::new(Mutex::new(None));
        let recent_alerts = akastan_core::proactive::RecentAlerts::default();
        let prepared: Prepared = Default::default();
        let escalation = Arc::new(Escalate { actions: actions.clone(), db: db.clone(), prepared: prepared.clone(), hud: hud.clone(), recent: recent_alerts.clone(), home: home.clone(), phone: phone.clone(), settings: settings.clone() });
        let judge_router = router.clone();
        // Ollama à la demande, réveillé seulement quand le Vigile a du nouveau à trier
        let on_demand = if local.kind == akastan_core::settings::ProviderKind::Ollama { crate::ollama::OnDemand::new(&local.base_url) } else { crate::ollama::OnDemand::external(&local.base_url) };
        let wake = on_demand.clone();
        let pipeline = Arc::new(
            Pipeline::new(db.clone(), memory.clone(), Vigile::new(router, Some(local_model.clone())), escalation, presence.clone(), settings.clone())
                .with_wake(Arc::new(move || {
                    let w = wake.clone();
                    // pas pendant une conversation vocale (5 min au plus : un mail urgent n'attend pas plus)
                    Box::pin(async move {
                        w.calm.wait(Duration::ZERO, Some(Duration::from_secs(300))).await;
                        w.ensure().await
                    })
                })),
        );

        // corrélation inter-silos (agenda × trajets × réservations), au rythme de l'agenda
        if let Some(c) = &calendar {
            let me = settings.read().await.mail.primary_address();
            let corr = crate::correlation::Correlation::new(c.clone(), maps.clone(), db.clone(), tz, &me, gmail.is_some());
            corr.attach(pipeline.clone());
            connectors.push(corr);
        }

        let engine = Arc::new(Self {
            calendar: calendar.clone(),
            prepared,
            confirm_seen: visible.clone(),
            settings,
            vault,
            db,
            actions,
            pipeline,
            memory,
            presence,
            hud,
            home,
            personal,
            connectors,
            web,
            maps,
            gmail,
            more_gmail,
            bank,
            weather,
            reminders,
            alarms,
            watches,
            watch_changed,
            mcp,
            mcp_catalog: Arc::new(RwLock::new(Vec::new())),
            mcp_read_only: RwLock::new(Default::default()),
            phone,
            ollama: on_demand,
            notes,
            blocks,
            journal,
            warm: Mutex::new(None),
            devices_online: std::sync::atomic::AtomicUsize::new(0),
            user_idle: std::sync::atomic::AtomicU32::new(u32::MAX),
            profile: profile.to_string(),
            recent_alerts,
            settings_path,
            status: Mutex::new(Default::default()),
            latency: Mutex::new(Default::default()),
            browser,
            tasks: Default::default(),
            summary_pending: Default::default(),
            core_dir: layout.core_dir(),
            waiting: Default::default(),
            late_connectors: Default::default(),
        });
        let _ = connect_cell.set(Arc::downgrade(&engine));
        // recherche par le sens dans la mémoire : modèle local chargé en fond, vecteurs calculés sans rien bloquer
        engine.tasks.spawn(crate::embedder::indexer(engine.db.clone()));
        engine.phone.set_engine(&engine);
        engine.actions.set_judge(Arc::new(LocalJudge { router: judge_router, ollama: engine.ollama.clone(), model: local_model.clone() }));
        // noms à masquer avant le cloud : fiches des personnes et profil, en mémoire (aucun modèle à attendre)
        if let Err(e) = akastan_core::people::load_names(&engine.db).await {
            tracing::warn!(erreur = %e, "carnet des noms");
        }
        engine.profile_names(&s);
        engine.clone().spawn_background();
        Ok(engine)
    }

    /// Arrêt du profil : rien ne doit survivre au noyau (boucles de fond, session prête d'avance, Ollama,
    /// navigateur). Les boucles s'arrêtent d'abord (elles ne relancent plus rien) et relâchent le moteur.
    pub async fn shutdown(&self) {
        if !self.tasks.stop(STOP_TIMEOUT).await {
            tracing::warn!(profil = %self.profile, "arrêt du moteur : boucles avortées après le délai");
        }
        if let Some(mut w) = self.warm.lock().await.take() {
            w.session.close().await;
        }
        self.ollama.stop().await;
        self.browser.close().await;
    }

    /// Voix d'Alfred pour la conversation sur l'appareil de Monsieur (clé ElevenLabs du profil).
    pub async fn tts(&self) -> Result<akastan_voice::tts::ElevenLabs, String> {
        let s = self.settings.read().await;
        let key = self.vault.get(names::ELEVENLABS_API_KEY).ok_or("Clé ElevenLabs manquante : Réglages > Voix")?;
        akastan_voice::tts::ElevenLabs::new(key, &s.voice.elevenlabs_voice_id, &s.voice.elevenlabs_model).map_err(|e| e.to_string())
    }

    /// La conversation sur l'appareil (tenue par le noyau, voir `remote_home`) : branchée par le hub.
    pub async fn set_home(&self, tx: Option<mpsc::UnboundedSender<HomeCommand>>) {
        *self.home.lock().await = tx;
    }

    /// Événements de l'interface (barre de menu, HUD).
    pub async fn handle(self: &Arc<Self>, ev: HudEvent) {
        match ev {
            HudEvent::ConfirmShown(id) => *self.confirm_seen.lock().unwrap() = Some((id, std::time::Instant::now())),
            HudEvent::ConfirmHidden(id) => {
                let mut seen = self.confirm_seen.lock().unwrap();
                if seen.as_ref().is_some_and(|(s, _)| *s == id) {
                    *seen = None;
                }
            }
            HudEvent::Decide { action_id, approve } => {
                self.prepared.lock().unwrap().remove(&action_id);
                if !approve {
                    self.remember_refusal(&action_id).await;
                }
                let r = if approve { self.actions.approve(&action_id, "hud").await } else { self.actions.reject(&action_id, "hud").await };
                if let Err(e) = r {
                    tracing::warn!(erreur = %e, "validation");
                }
            }
            HudEvent::Summon => {
                if let Some(h) = self.home.lock().await.as_ref() {
                    let _ = h.send(HomeCommand::Summon);
                }
            }
            HudEvent::Hush => {
                self.cancel_connect();
                if let Some(h) = self.home.lock().await.as_ref() {
                    let _ = h.send(HomeCommand::Hush);
                }
            }
            HudEvent::SetHome(home) => {
                // la présence se déduit de l'activité des appareils (hub) ; ceci reste un forçage ponctuel
                self.presence.set(home);
                let _ = self.db.kv_set("presence", &json!({"home": home, "at": now_ms()})).await;
            }
            HudEvent::SettingsSaved => {
                if let Ok(s) = Settings::load(&self.settings_path) {
                    let changed = self.settings.read().await.mcp != s.mcp;
                    self.web.set_engines(s.search.engines.clone());
                    self.maps.configure(s.maps.clone(), self.vault.get(names::NAVITIA_API_KEY));
                    *self.settings.write().await = s;
                    self.phone.schedule_changed.notify_waiters(); // heures du briefing et du débrief
                    if changed {
                        self.mcp_changed().await; // nouveaux outils dès la conversation suivante
                    } else {
                        self.refill_warm();
                    }
                }
            }
            HudEvent::Action { name, context, .. } => self.system_action(&name, &context).await,
            HudEvent::Gesture { surface, gesture } => {
                // gestes sur les cartes : matière de l'apprentissage (cartes utiles ou congédiées) ; rien d'autre ne part
                if gesture != "hover" {
                    tracing::info!(carte = %surface, geste = %gesture, "HUD");
                }
                if gesture == "dismiss" {
                    crate::screen::dismissed(&surface);
                    if let Some(topic) = surface.strip_prefix("alerte-") {
                        self.recent_alerts.dismissed(topic).await;
                    }
                }
                // indifférence (fermée) ou intérêt (regardée, épinglée) pour ce type d'alerte
                if let Some(topic) = surface.strip_prefix("alerte-") {
                    let interested = matches!(gesture.as_str(), "hover" | "pin" | "open");
                    if interested || gesture == "dismiss" || gesture == "expired" {
                        let _ = akastan_core::indifference::felt(&self.db, topic, interested).await;
                    }
                }
                let (s, g) = (surface.chars().take(80).collect::<String>(), gesture.chars().take(16).collect::<String>());
                let _ = self
                    .db
                    .call(move |c| {
                        c.execute_batch("CREATE TABLE IF NOT EXISTS hud_feedback (at INTEGER NOT NULL, surface TEXT NOT NULL, gesture TEXT NOT NULL)")?;
                        c.execute("INSERT INTO hud_feedback (at, surface, gesture) VALUES (?1, ?2, ?3)", rusqlite::params![akastan_core::store::now_ms(), s, g])?;
                        Ok(())
                    })
                    .await;
            }
            HudEvent::Linger(l) => {
                // persistance apprise des cartes : préférences structurées locales, relues au démarrage du HUD
                if let Ok(v) = serde_json::to_value(&l) {
                    let _ = self.db.kv_set(LINGER_KEY, &v).await;
                }
            }
            HudEvent::ConnectEnded { provider, ok, error } => self.connect_ended(&provider, ok, &error).await,
            HudEvent::Dismiss(_) | HudEvent::OpenSettings | HudEvent::OpenAdmin | HudEvent::Demo | HudEvent::Quit => {}
        }
    }

    /// Réglages de la voix modifiés et enregistrés (fichier relu : une modification faite dans la fenêtre des
    /// réglages n'est pas écrasée).
    async fn edit_voice(&self, f: impl FnOnce(&mut akastan_core::settings::Voice)) -> Result<(), String> {
        self.edit_settings(|s| f(&mut s.voice)).await
    }

    /// Réglages modifiés et enregistrés (fichier relu d'abord, comme [`Self::edit_voice`]).
    pub async fn edit_settings(&self, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let mut s = Settings::load(&self.settings_path).map_err(|e| e.to_string())?;
        f(&mut s);
        s.save(&self.settings_path).map_err(|e| e.to_string())?;
        *self.settings.write().await = s;
        Ok(())
    }

    /// Bruit ambiant continu depuis 5 min près d'un appareil : une carte discrète propose le mode open space, une
    /// fois par jour au plus, jamais en heures calmes ni s'il est déjà actif. Pas un mot à voix haute.
    pub async fn offer_open_space(&self, dba: f32) {
        let s = self.settings.read().await.clone();
        let now = Utc::now();
        let h = chrono::Timelike::hour(&now.with_timezone(&s.tz())) as u8;
        let (qs, qe) = (s.general.quiet_start, s.general.quiet_end);
        let quiet = if qs > qe { h >= qs || h < qe } else { h >= qs && h < qe };
        if s.voice.open_space || quiet || !self.presence.is_home() {
            return;
        }
        let today = now.with_timezone(&s.tz()).format("%Y-%m-%d").to_string();
        if self.db.kv_get(OPEN_SPACE_OFFER_KEY).await.ok().flatten().and_then(|v| v.as_str().map(str::to_string)).as_deref() == Some(today.as_str()) {
            return;
        }
        let _ = self.db.kv_set(OPEN_SPACE_OFFER_KEY, &json!(today)).await;
        tracing::info!(dba = format!("{dba:.0}"), "bruit ambiant : mode open space proposé");
        let msg = json!({"version": "1.0", "createSurface": {"surfaceId": OPEN_SPACE_SURFACE, "hud": {"zone": "haut_droite", "largeur": 340, "duree": 300},
            "components": [
                {"id": "root", "component": "Column", "children": ["k", "t", "b"]},
                {"id": "k", "component": "Text", "text": "Bureau bruyant", "variant": "label"},
                {"id": "t", "component": "Text", "text": "Passer en mode open space ? Je ne réponds qu'à votre voix, je reste bref, et vous pouvez me parler bas en maintenant ⌥ Espace."},
                {"id": "b", "component": "Row", "justify": "end", "children": ["non", "oui"]},
                {"id": "non", "component": "Button", "child": "non_t", "action": {"event": {"name": "akastan.open_space.non"}}},
                {"id": "non_t", "component": "Text", "text": "Non merci"},
                {"id": "oui", "component": "Button", "variant": "primary", "child": "oui_t", "action": {"event": {"name": "akastan.open_space.activer"}}},
                {"id": "oui_t", "component": "Text", "text": "Activer"}
            ]}});
        match akastan_core::ui::UiMessage::from_a2ui(&msg) {
            Ok(m) => {
                let _ = self.hud.send(HudCommand::Ui(m));
            }
            Err(e) => tracing::warn!(erreur = %e, "carte open space"),
        }
    }

    /// Boutons des surfaces d'Akastan lui-même (`akastan.…`) : alarme qui sonne, rappels.
    async fn system_action(self: &Arc<Self>, name: &str, context: &Value) {
        let note = match name {
            "akastan.reglage.annuler" => {
                // Alfred se tait net (haut-parleur vidé, réponse en cours abandonnée), puis dit ce qui est annulé
                let home = self.home.lock().await.clone();
                if let Some(h) = &home {
                    let _ = h.send(HomeCommand::Interrupt);
                }
                let said = self.personal.undo(context["id"].as_u64()).await.unwrap_or_else(|e| e);
                if let Some(h) = &home {
                    let _ = h.send(HomeCommand::Say { note: format!("[Monsieur a annulé le dernier réglage depuis le HUD : {said}]"), text: said });
                }
                None
            }
            "akastan.alarme.arreter" => self.alarms.stop().await.map(|_| "[Monsieur a arrêté l'alarme depuis le HUD]".to_string()),
            "akastan.alarme.activer" => {
                let (id, on) = (context["id"].as_str().unwrap_or_default().chars().take(36).collect::<String>(), context["actif"].as_bool().unwrap_or(true));
                match self.alarms.set_active(&id, on).await {
                    Ok(true) => Some(format!("[Monsieur a {} l'alarme {id} depuis le HUD]", if on { "activé" } else { "désactivé" })),
                    _ => {
                        // refusé ou introuvable : la carte revient à l'état réel
                        push_reminders_card(&self.reminders, &self.hud, self.settings.read().await.tz()).await;
                        None
                    }
                }
            }
            "akastan.alarme.reporter" => {
                let tz = self.settings.read().await.tz();
                match self.alarms.snooze(context["minutes"].as_u64().map(|m| m as u32)).await {
                    Ok(Some(t)) => Some(format!("[Monsieur a reporté l'alarme à {} depuis le HUD]", t.with_timezone(&tz).format("%H h %M"))),
                    _ => None,
                }
            }
            "akastan.lire" => {
                // la page dans le HUD (vue lecture), pas dans le navigateur ; Alfred sait ce que Monsieur lit
                let url = context["url"].as_str().unwrap_or_default().to_string();
                match self.web.read(&url).await {
                    Ok(page) => {
                        if let Some(m) = crate::shown::reader(&page) {
                            let _ = self.hud.send(HudCommand::Ui(m));
                        }
                        Some(format!("[Monsieur lit dans le HUD la page « {} » ({url})]", page["titre"].as_str().unwrap_or_default()))
                    }
                    Err(e) => {
                        tracing::warn!(erreur = %e, "lecture d'une page pour le HUD");
                        let _ = self.hud.send(HudCommand::Show(Card::new("lecture-erreur", CardKind::Info, "Page illisible ici").rows(vec![Row::text(format!("{e} — ouvrez-la dans le navigateur."))])));
                        None
                    }
                }
            }
            "akastan.action.modifier" => {
                // « Modifier » sur une action prête : Alfred demande ce qu'il faut changer, puis retouche la carte
                let id = context["id"].as_str().unwrap_or_default().chars().take(64).collect::<String>();
                if let Some((_, summary)) = self.actions.pending().await.unwrap_or_default().into_iter().find(|(i, _)| *i == id)
                    && let Some(h) = self.home.lock().await.as_ref()
                {
                    let _ = h.send(HomeCommand::Ask(format!("Monsieur a touché « Modifier » sur l'action en attente « {summary} » (id {id}). Demande-lui en une phrase courte ce qu'il veut changer, puis appelle action__modifier avec cet id et seulement les champs changés. Ne la valide jamais toi-même.")));
                }
                None
            }
            "akastan.open_space.activer" => {
                // proposé au bruit : mode open space pris en compte tout de suite (l'appareil l'applique de son côté)
                let r = self.edit_voice(|v| v.open_space = true).await;
                let _ = self.hud.send(HudCommand::Ui(akastan_core::ui::UiMessage::Delete { surface_id: OPEN_SPACE_SURFACE.into() }));
                match r {
                    Ok(()) => tracing::info!("mode open space activé depuis le HUD"),
                    Err(e) => tracing::warn!(erreur = %e, "mode open space"),
                }
                None
            }
            "akastan.open_space.non" => {
                let _ = self.hud.send(HudCommand::Ui(akastan_core::ui::UiMessage::Delete { surface_id: OPEN_SPACE_SURFACE.into() }));
                None
            }
            "akastan.alerte.pas_pertinent" => {
                // « Pas pertinent » sur une carte d'alerte : règle personnelle retenue, carte retirée, sans un mot
                let card = context["carte"].as_str().unwrap_or_default().to_string();
                if let Some(topic) = card.strip_prefix("alerte-") {
                    match self.pipeline.not_relevant(topic, None).await {
                        Ok(rule) => tracing::info!(regle = %rule, "HUD : alerte pas pertinente"),
                        Err(e) => tracing::warn!(erreur = %e, "HUD : règle « pas pertinent » non retenue"),
                    }
                    self.recent_alerts.dismissed(topic).await;
                    let _ = self.hud.send(HudCommand::Remove(card.clone()));
                }
                None
            }
            _ => {
                tracing::debug!(action = name, "bouton du HUD inconnu");
                None
            }
        };
        if let Some(text) = note {
            push_reminders_card(&self.reminders, &self.hud, self.settings.read().await.tz()).await;
            if let Some(h) = self.home.lock().await.as_ref() {
                let _ = h.send(HomeCommand::Act { text, speak: false });
            }
        }
    }
}

/// Le Mac reste éveillé tant qu'il est sur secteur, le temps que vit le noyau : `caffeinate -s` (outil d'Apple,
/// assertion valable sur secteur seulement ; sur batterie, la veille reprend), lié au processus du noyau par `-w`.
/// Une seule fois, quel que soit le nombre de profils.
fn keep_awake_on_ac() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        #[cfg(target_os = "macos")]
        match std::process::Command::new("/usr/bin/caffeinate").args(["-s", "-w", &std::process::id().to_string()]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
            Ok(_) => tracing::info!("Mac maintenu éveillé sur secteur (caffeinate -s)"),
            Err(e) => tracing::warn!(erreur = %e, "caffeinate"),
        }
    });
}

/// Juge « était-ce demandé ? », sur le modèle local (rien ne sort de la maison). Il ne voit que les paroles de
/// Monsieur et le résumé de l'action. Dans le doute, sans Ollama ou au-delà de 12 s : non (la carte s'affiche).
/// Fournisseur local (Vigile, nuit, mémoire courte, entités) et le modèle à lui demander : celui du Vigile pour un
/// Ollama du noyau, le sien pour un serveur du réseau compatible OpenAI (vLLM, LM Studio, ferme de modèles…).
fn local_provider(s: &akastan_core::settings::Settings) -> (akastan_core::settings::Provider, String) {
    let p = s.provider(&s.brain.local_provider).cloned().unwrap_or_else(|| akastan_core::settings::Provider::defaults()[1].clone());
    let model = if p.kind == akastan_core::settings::ProviderKind::Ollama { s.brain.vigile_model.clone() } else { p.model.clone() };
    (p, model)
}

/// Client du modèle local, quel que soit le serveur.
pub(crate) fn local_llm(s: &akastan_core::settings::Settings, vault: &Vault, timeout: Duration) -> anyhow::Result<Box<dyn akastan_core::llm::Backend>> {
    let (p, model) = local_provider(s);
    Ok(match p.kind {
        akastan_core::settings::ProviderKind::Ollama => Box::new(Ollama::new(&p.base_url, &model, false, timeout)?),
        akastan_core::settings::ProviderKind::OpenAi if p.local => {
            let key = vault.get(&akastan_core::secrets::provider_key(&p.id)).map(|k| k.expose().to_string()).unwrap_or_default();
            Box::new(akastan_core::llm::OpenAiCompatible::new(&p.base_url, key, &model, timeout)?)
        }
        _ => anyhow::bail!("le fournisseur local doit être un Ollama ou un serveur local compatible OpenAI"),
    })
}

/// Aucun cerveau choisi (« Configurer plus tard » à l'accueil).
pub const NO_BRAIN: &str = "aucun cerveau choisi";

struct LocalJudge {
    router: Arc<Router>,
    ollama: crate::ollama::OnDemand,
    model: String,
}

#[async_trait]
impl akastan_core::actions::Judge for LocalJudge {
    async fn requested(&self, said: &[String], summary: &str) -> bool {
        use akastan_core::llm::{Ask, Message, Request};
        let work = async {
            // jamais de démarrage à froid sur le chemin vocal (7 s le 19/12 à 13:42) : modèle déjà chargé, sinon
            // la carte d'accord tout de suite
            if !self.ollama.warm(&self.model).await {
                tracing::info!("juge : modèle local froid, accord demandé à Monsieur");
                return false;
            }
            let req = Request {
                messages: vec![
                    Message::new("system", "Tu vérifies si une action préparée par un assistant a été demandée explicitement par l'utilisateur. \
Réponds true seulement si ses paroles demandent clairement cette action précise (même nature, même destinataire ou objet, moment compatible). \
Une proposition de l'assistant qu'il n'a pas acceptée, une demande vague ou un doute : false. Réponds en JSON {\"demande\": true|false}."),
                    Message::new("user", format!("Paroles de l'utilisateur, de la plus ancienne à la plus récente :\n- {}\n\nAction préparée : {summary}", said.join("\n- "))),
                ],
                json_schema: Some(json!({"type": "object", "properties": {"demande": {"type": "boolean"}}, "required": ["demande"]})),
                model: Some(self.model.clone()),
                temperature: Some(0.0),
                ..Default::default()
            };
            match self.router.complete(&Ask::local("juge"), req).await {
                Ok(r) => serde_json::from_str::<Value>(r.content.trim()).ok().and_then(|v| v["demande"].as_bool()).unwrap_or(false),
                Err(e) => {
                    tracing::warn!(erreur = %e, "juge");
                    false
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(12), work).await.unwrap_or(false)
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    /// Après l'arrêt, toutes les boucles de fond du moteur sont terminées et plus rien ne le retient : le moteur
    /// suivant (rechargement d'un compte Google) ne partage rien avec lui.
    /// Moteur de test dans un dossier temporaire (coffre en mémoire), réglages ajustés par `f`.
    pub(super) async fn test_engine(name: &str, f: impl FnOnce(&mut Settings)) -> (Arc<Engine>, std::path::PathBuf, mpsc::UnboundedReceiver<HudCommand>) {
        let dir = std::env::temp_dir().join(format!("akastan-engine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let layout = Layout::at(&dir);
        let mut s = Settings::default();
        s.general.keep_awake_on_ac = false;
        f(&mut s);
        std::fs::create_dir_all(layout.profile_dir(akastan_core::profiles::MAIN)).unwrap();
        s.save(&layout.settings_path(akastan_core::profiles::MAIN)).unwrap();
        let (hud, rx) = mpsc::unbounded_channel();
        let engine = Engine::start(&layout, akastan_core::profiles::MAIN, Vault::in_memory(), hud, false).await.unwrap();
        (engine, dir, rx)
    }

    /// Veille sans fournisseur de conversation : le passage est enregistré (prochaine échéance dans le futur) et
    /// n'entame pas les 48 passages du jour ; avant, elle restait échue et brûlait le quota en boucle.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn watch_without_provider_is_skipped_once() {
        let (engine, dir, _rx) = test_engine("veille", |s| s.brain.voice_provider = String::new()).await;
        let tz = engine.settings.read().await.tz();
        let w = engine.watches.add("surveille le prix du train", crate::watches::Schedule::Every { minutes: 30 }, false, tz).await.unwrap();
        let due = engine.watches.list().await.unwrap()[0].next_at;
        engine.clone().run_watch(w).await;
        let after = engine.watches.list().await.unwrap()[0].next_at;
        assert!(after > Utc::now() + chrono::Duration::minutes(25) && after > due, "prochain passage dans 30 min");
        assert!(engine.db.kv_get("veilles_jour").await.unwrap().is_none(), "aucun passage du jour consommé");
        engine.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Compte Google relié moteur en marche (retour du navigateur simulé, comme `sso_finish`) : Gmail monté à chaud
    /// sans redémarrage, joignable par la passerelle depuis une conversation ouverte avant, en direct dans la
    /// suivante ; la demande vocale en attente reprend une seule fois.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn google_mounts_hot_and_resumes_the_waiting_request() {
        use akastan_brain::tools::CALL_TOOL;
        let (engine, dir, _rx) = test_engine("chaud", |_| {}).await;
        let tb = alfred::toolbox(engine.actions.clone(), engine.hud.clone(), engine.weather.clone(), engine.mcp_view().await, Some((engine.settings.clone(), engine.settings_path.clone())));
        assert!(engine.actions.registry().get("gmail.search").is_err());
        assert!(!tb.is_read_only_call(CALL_TOOL, &serde_json::json!({"nom": "gmail__search"})));
        let had_calendar = engine.actions.registry().get("calendar.list").is_ok();
        let (home, mut said) = mpsc::unbounded_channel();
        engine.set_home(Some(home)).await;
        engine.waiting.put("google", "lis mes mails de Paul");
        let email = "monsieur@exemple.fr";
        let tk = crate::sso::GoogleTokens { email: email.into(), access_token: "a".into(), refresh_token: "r".into(), expires_at: 0, scope: "https://mail.google.com/".into() };
        engine.vault.set(&akastan_core::secrets::google_key(email), &serde_json::to_string(&tk).unwrap()).unwrap();
        engine.edit_settings(|s| s.mail.google_accounts.push(akastan_core::settings::GoogleAccount { email: email.into(), ..Default::default() })).await.unwrap();
        let before = engine.tasks.len();
        let rebuild = engine.google_linked(email).await;
        assert!(engine.actions.registry().get("gmail.search").is_ok(), "Gmail monté sans redémarrer");
        assert!(engine.actions.registry().get("calendar.list").is_ok());
        assert_eq!(rebuild, had_calendar, "agenda déjà fourni ailleurs : reconstruction au calme seulement");
        assert!(engine.all_connectors().iter().any(|c| c.name() == "gmail"));
        assert!(engine.tasks.len() > before, "temps réel et relevés lancés");
        assert!(tb.is_read_only_call(CALL_TOOL, &serde_json::json!({"nom": "gmail__search"})), "conversation ouverte avant : joint par la passerelle");
        let Ok(HomeCommand::Ask(t)) = said.try_recv() else { panic!("la demande en attente n'a pas repris") };
        assert!(t.contains("C'est connecté") && t.contains("lis mes mails de Paul") && t.contains("gmail__search"), "{t}");
        assert!(engine.waiting.take("google").is_none() && said.try_recv().is_err(), "reprise une seule fois");
        let next = alfred::toolbox(engine.actions.clone(), engine.hud.clone(), engine.weather.clone(), engine.mcp_view().await, None);
        assert!(next.specs().iter().any(|t| t.name == "gmail__search"), "conversation suivante : en direct");
        assert!(engine.connected_services().await.contains(&"google"));
        engine.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Connexion demandée à la voix : refusée proprement sans réglage ni appareil ; sinon la page s'ouvre sur
    /// l'appareil (navigateur du système) ; la demande est purgée par un refus, un « Stop » ou le délai.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiting_request_is_purged_on_refusal_stop_and_timeout() {
        let (engine, dir, mut hud) = test_engine("attente", |_| {}).await;
        let (home, mut said) = mpsc::unbounded_channel();
        engine.set_home(Some(home)).await;
        assert!(engine.request_connect("google", "x").await.unwrap_err().contains("non réglée"));
        std::fs::create_dir_all(&engine.core_dir).unwrap();
        crate::accounts::Accounts::new(&engine.core_dir).put_sso("google", "cid", Some("s")).unwrap();
        assert!(engine.request_connect("google", "x").await.unwrap_err().contains("appareil"));
        engine.devices_online.store(1, std::sync::atomic::Ordering::Relaxed);
        engine.presence.set(false);
        assert!(engine.request_connect("google", "x").await.unwrap_err().contains("pas devant"));
        engine.presence.set(true);
        assert!(engine.request_connect("outlook", "x").await.is_err());
        engine.request_connect("google", "lis mes mails").await.unwrap();
        let mut opened = false;
        while let Ok(c) = hud.try_recv() {
            opened |= matches!(&c, HudCommand::Connect { provider, purpose } if provider == "google" && purpose == "mail");
        }
        assert!(opened, "page de Google ouverte sur l'appareil");
        // page refusée ou fermée
        engine.connect_ended("google", false, "Connexion annulée.").await;
        let Ok(HomeCommand::Ask(t)) = said.try_recv() else { panic!("Monsieur non prévenu") };
        assert!(t.contains("abandonnée") && t.contains("refusée ou fermée"), "{t}");
        assert!(engine.waiting.take("google").is_none());
        // « Stop »
        engine.waiting.put("google", "y");
        engine.cancel_connect();
        assert!(engine.waiting.take("google").is_none() && said.try_recv().is_err());
        // délai passé (raccourci ici) : purgée, Monsieur prévenu ; un délai d'une ancienne demande ne touche rien
        let old = engine.waiting.put("google", "z");
        let id = engine.waiting.put("google", "z2");
        engine.expire_connect(old, "Google", Duration::from_millis(20));
        engine.expire_connect(id, "Google", Duration::from_millis(40));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let Ok(HomeCommand::Ask(t)) = said.try_recv() else { panic!("délai : Monsieur non prévenu") };
        assert!(t.contains("3 minutes"), "{t}");
        assert!(engine.waiting.take("google").is_none() && said.try_recv().is_err());
        engine.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Taille d'un catalogue tel que le pont l'envoie à `claude` (nom, description, schéma, annotation).
    fn catalogue_bytes(specs: &[akastan_core::llm::ToolSpec]) -> usize {
        specs.iter().map(|t| serde_json::json!({"name": t.name, "description": t.description, "inputSchema": t.parameters, "annotations": {"readOnlyHint": false}}).to_string().len()).sum()
    }

    /// Catalogue de la conversation : les outils du quotidien en direct, les autres derrière la passerelle, chacun
    /// joignable ; un outil appelé par la passerelle demande le même accord qu'en direct.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn conversation_catalogue_is_light_and_complete() {
        use akastan_brain::tools::{CALL_TOOL, LIST_TOOL};
        let (engine, dir, _rx) = test_engine("catalogue", |_| {}).await;
        let tb = alfred::toolbox(engine.actions.clone(), engine.hud.clone(), engine.weather.clone(), engine.mcp_view().await, Some((engine.settings.clone(), engine.settings_path.clone())));
        let (shown, hidden) = (tb.specs(), tb.hidden_specs());
        let names: Vec<&str> = shown.iter().map(|t| t.name.as_str()).collect();
        for n in ["terminer", "memoire__noter", "memoire__chercher", "calendar__list", "tasks__add", "rappel__ajouter", "alarme__ajouter", "web__chercher", "message__envoyer", "app__ouvrir", LIST_TOOL, CALL_TOOL] {
            assert!(names.contains(&n), "{n} absent du catalogue direct");
        }
        assert!(!names.iter().any(|n| n.starts_with("navigateur__") || n.starts_with("veille__") || n.starts_with("chromecast__") || *n == "hud_composer"));
        assert!(!names.iter().copied().chain(hidden.iter().map(|t| t.name.as_str())).any(|n| n.starts_with("litiere__")), "litière sans compte PetKit : absente");
        let (before, after) = (catalogue_bytes(&[shown.clone(), hidden.clone()].concat()), catalogue_bytes(&shown));
        eprintln!("catalogue : {} outils, {before} o → {} outils, {after} o", shown.len() - 2 + hidden.len(), shown.len());
        assert!(shown.len() <= 31 && after * 2 < before, "{} outils, {after} o sur {before}", shown.len());
        // aucun compte relié : la connexion en un clic est là, et le catalogue reste sous 15 Ko
        assert!(names.contains(&crate::engine::connect::CONNECT_TOOL));
        assert!(after < 15_000, "catalogue direct : {after} o");
        // chaque outil rangé se retrouve par son domaine
        for t in &hidden {
            let listed = tb.call(LIST_TOOL, serde_json::json!({"domaine": "x"})).await;
            let domains: Vec<String> = serde_json::from_value(listed["domaines"].clone()).unwrap();
            let mut found = false;
            for d in &domains {
                found |= tb.call(LIST_TOOL, serde_json::json!({"domaine": d})).await["outils"].as_array().unwrap().iter().any(|o| o["nom"] == t.name.as_str());
            }
            assert!(found, "{} introuvable par la passerelle", t.name);
        }
        // contenu externe lu : une commande Chromecast attend l'accord de Monsieur, en direct comme par la passerelle
        tb.taint();
        let via = tb.call(CALL_TOOL, serde_json::json!({"nom": "chromecast__commande", "arguments": {"commande": "pause"}})).await;
        assert_eq!(via["status"], "pending", "{via}");
        engine.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_ends_every_loop_and_frees_the_engine() {
        let (engine, dir, _rx) = test_engine("arret", |_| {}).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(engine.tasks.len() >= 10, "boucles de fond lancées : {}", engine.tasks.len());
        let weak = Arc::downgrade(&engine);
        engine.shutdown().await;
        assert_eq!(engine.tasks.len(), 0, "toutes les boucles sont finies");
        engine.refill_warm();
        assert_eq!(engine.tasks.len(), 0, "plus rien ne se relance après l'arrêt");
        drop(engine);
        assert!(weak.upgrade().is_none(), "plus rien ne retient le moteur arrêté");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
