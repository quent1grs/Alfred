//! Fenêtre de réglages, dans l'esprit de Réglages Système de macOS : barre latérale avec recherche et icônes,
//! cartes groupées, libellé à gauche et contrôle à droite.
//!
//! Chaque modification est validée puis écrite aussitôt (`settings.toml`, écriture atomique) ; une valeur refusée
//! n'est pas enregistrée et le champ revient à la valeur précédente. Les secrets vont dans le trousseau et ne sont
//! jamais réaffichés.
//!
//! Ce fichier tient la fenêtre (état, file vers le noyau, brouillon, enregistrement, navigation, dialogues) ;
//! chaque page vit dans son module (`profile`, `voice`, `phone`, `memory`, `reminders`, `connectors`, `mcp`,
//! `models`, `privacy`, `medic`, `devices`) et les briques communes dans `widgets`.

use std::collections::HashMap;
use std::rc::Rc;

use akastan_core::hud::HudEvent;
use akastan_core::journal::Episode;
use akastan_core::notes::Note;
use akastan_core::secrets::{self, names};
use akastan_link::Remote;
use akastan_link::proto::{Check, DeviceInfo, Health, MedicReport, Request, Response};
use akastan_core::settings::{CalendarSource, McpAuth, McpServer, McpTransport, Provider, ProviderKind, SEARCH_PRESETS, SearchEngine, Settings, SttMode};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, ClickEvent, ClipboardItem, Context, ElementId, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, Rgba, SharedString, StatefulInteractiveElement, Styled,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, div, point, prelude::FluentBuilder as _, px,
    rgb, rgba, size,
};
use tokio::sync::mpsc::UnboundedSender;

// ------------------------------------------------------------------ couleurs : design system « Alfred », sombre

use crate::design::{self as ds, Palette, alpha};

/// Les réglages suivent la palette sombre du design system : encre, fond liquide, verre fumé.
const P: Palette = Palette::dark();

fn c_window() -> Rgba {
    P.window
}
fn c_sidebar() -> Rgba {
    alpha(rgb(0xffffff), 0.025)
}
fn c_card() -> Rgba {
    P.surface
}
fn c_sep() -> Rgba {
    P.line
}
fn c_text() -> Rgba {
    P.text
}
fn c_muted() -> Rgba {
    P.text_secondary
}
fn c_faint() -> Rgba {
    P.text_faint
}
fn c_accent() -> Rgba {
    P.accent
}
fn c_danger() -> Rgba {
    P.danger
}
fn c_control() -> Rgba {
    P.secondary_fill
}
fn c_success() -> Rgba {
    P.success
}
fn c_warning() -> Rgba {
    P.warning
}

const FONT: &str = ds::FONT;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    Mail,
    Advanced,
    Home,
    General,
    Brain,
    Mcp,
    Connectors,
    Voice,
    Phone,
    Memory,
    Reminders,
    Privacy,
    Models,
    Map,
    Devices,
    Medic,
    /// Comptes, invitations, connexion Google et Discord : administrateurs seulement.
    Admin,
    /// Votre compte : adresse, connexion, mot de passe, déconnexion.
    Account,
}

impl Page {
    /// Les pages du quotidien, visibles pour tout le monde.
    const MAIN: [Page; 10] = [Page::Account, Page::General, Page::Voice, Page::Mail, Page::Phone, Page::Memory, Page::Reminders, Page::Privacy, Page::Admin, Page::Advanced];

    /// Pages techniques, rangées sous « Avancé » (montrées quand on y est, ou par la recherche).
    const ADVANCED: [Page; 8] = [Page::Home, Page::Models, Page::Brain, Page::Connectors, Page::Mcp, Page::Map, Page::Medic, Page::Devices];

    fn is_advanced(self) -> bool {
        Self::ADVANCED.contains(&self)
    }

    /// Pages qui règlent le serveur : l'administrateur seulement (le noyau refuse de toute façon le reste).
    fn allowed(self, admin: bool) -> bool {
        admin || !matches!(self, Page::Admin | Page::Brain | Page::Models | Page::Home | Page::Medic)
    }

    /// Page demandée par son nom court (outil `reglages_ouvrir` d'Alfred).
    fn from_key(k: &str) -> Option<Page> {
        Some(match k {
            "profil" => Page::General,
            // le compte Akastan n'existe pas encore : sa page est retirée, le profil la remplace
            "compte" => Page::Account,
            "emails" | "agenda" => Page::Mail,
            "avance" => Page::Advanced,
            "accueil" | "etat" => Page::Home,
            "general" => Page::General,
            "cerveau" => Page::Brain,
            "mcp" => Page::Mcp,
            "connecteurs" => Page::Connectors,
            "voix" => Page::Voice,
            "telephone" => Page::Phone,
            "memoire" => Page::Memory,
            "rappels" | "alarmes" => Page::Reminders,
            "confidentialite" => Page::Privacy,
            "modeles" => Page::Models,
            "connexions" => Page::Map,
            "appareils" => Page::Devices,
            "medic" => Page::Medic,
            "administration" | "comptes" => Page::Admin,
            _ => return None,
        })
    }

    fn title(self) -> &'static str {
        match self {
            Page::Mail => "E-mails et agenda",
            Page::Advanced => "Avancé",
            Page::Home => "État d'Alfred",
            Page::General => "Profil",
            Page::Brain => "Fournisseurs",
            Page::Mcp => "Outils MCP",
            Page::Connectors => "Services",
            Page::Voice => "Voix",
            Page::Phone => "Téléphone",
            Page::Memory => "Mémoire d'Alfred",
            Page::Reminders => "Rappels, alarmes, veilles",
            Page::Privacy => "Confidentialité",
            Page::Admin => "Administration",
            Page::Account => "Compte",
            Page::Models => "Modèles par besoin",
            Page::Map => "Connexions",
            Page::Devices => "Appareils et mises à jour",
            Page::Medic => "Alfred Medic",
        }
    }
    fn glyph(self) -> &'static str {
        match self {
            Page::Mail => "✉",
            Page::Advanced => "⚙",
            Page::Home => "⌂",
            Page::General => "☺",
            Page::Brain => "✦",
            Page::Mcp => "⌘",
            Page::Connectors => "⇄",
            Page::Voice => "◉",
            Page::Phone => "☏",
            Page::Memory => "✎",
            Page::Reminders => "⏰",
            Page::Privacy => "⛨",
            Page::Admin => "♛",
            Page::Account => "◉",
            Page::Models => "◈",
            Page::Map => "◎",
            Page::Devices => "▭",
            Page::Medic => "✚",
        }
    }
    /// Couleur de la pastille, comme les icônes de Réglages Système.
    fn tint(self) -> Rgba {
        match self {
            Page::Mail => c_danger(),
            Page::Advanced => rgb(0x8e8e93),
            Page::Home => c_accent(),
            Page::General => c_accent(),
            Page::Brain => rgb(0xbf5af2),
            Page::Mcp => rgb(0x5e5ce6),
            Page::Connectors => c_accent(),
            Page::Voice => c_warning(),
            Page::Phone => c_success(),
            Page::Memory => rgb(0xff375f),
            Page::Reminders => c_warning(),
            Page::Privacy => rgb(0x64d2ff),
            Page::Admin => rgb(0xffd60a),
            Page::Account => c_accent(),
            Page::Models => rgb(0xac8e68),
            Page::Map => c_accent(),
            Page::Devices => rgb(0x8e8e93),
            Page::Medic => c_danger(),
        }
    }
    fn keywords(self) -> &'static str {
        match self {
            Page::Mail => "e-mails mails agenda calendrier google outlook microsoft icloud gmail",
            Page::Advanced => "avancé technique clés cerveau mcp modèles appareils medic appairage",
            Page::Home => "accueil état résumé santé actions",
            Page::General => "nom surnom ville fuseau briefing heures calmes hud présence absent session mise à jour",
            Page::Brain => "fournisseur modèle claude openai ollama vigile clé api",
            Page::Mcp => "serveur outil commande http",
            Page::Connectors => "services connecteurs gmail mail agenda ical banque gocardless github trésorerie internet recherche moteur searxng google staan brave tavily kagi marchés bourse cartes openstreetmap osm trajet transports navitia sncf tcl lieux",
            Page::Voice => "elevenlabs alfred interruption reconnaissance whisper volume",
            Page::Phone => "linphone ovh sip appel portable phrase secrète débrief",
            Page::Memory => "mémoire notes souvenirs oublier préférences",
            Page::Reminders => "rappel alarme réveil sonnerie ne pas déranger pause suspendre reporter sauter veille surveiller tâche programmée",
            Page::Models => "modèle besoin préréglage local qualité transcription fin de parole nuit téléphone",
            Page::Map => "carte connexions schéma cloud local",
            Page::Devices => "appareil appairage code mac windows linux retirer",
            Page::Medic => "medic santé état latence diagnostic essai",
            Page::Privacy => "sensible cloud anonymiser notification appel délai",
            Page::Admin => "administration comptes famille invitation google discord connexion sso membre",
            Page::Account => "compte adresse connexion mot de passe déconnexion se déconnecter",
        }
    }
}

type Commit = Rc<dyn Fn(&mut SettingsWindow, String) -> Result<(), String>>;

mod account;
mod admin;
mod connectors;
mod devices;
mod mcp;
mod medic;
mod memory;
mod models;
mod phone;
mod privacy;
mod profile;
mod reminders;
mod voice;
mod widgets;

use widgets::*;

/// Fenêtre de configuration d'une connexion.
#[derive(Debug, Clone, PartialEq)]
enum Dialog {
    Service(&'static str),
    Provider(usize),
    Mcp(usize),
}

/// Services intégrés : (identifiant, titre, pictogramme, couleur, rôle, nom dans Alfred Medic, essai).
/// (identifiant, titre, pictogramme, couleur, rôle, nom dans Alfred Medic, essai)
type ServiceSpec = (&'static str, &'static str, &'static str, u32, &'static str, &'static str, Option<&'static str>);

const SERVICES: [ServiceSpec; 8] = [
    ("gmail", "Gmail", "✉", 0xff453a, "Mails reçus en temps réel, triés par le Vigile ; brouillons et envois avec votre accord.", "Gmail", Some("gmail")),
    ("agenda", "Agenda", "▦", 0xff9f0a, "Rendez-vous à venir et conflits ; lecture seule.", "Agenda", None),
    ("banque", "Banque", "€", 0x30d158, "Soldes, prélèvements à venir, trésorerie projetée (Enable Banking ou GoCardless, lecture seule).", "Banque", None),
    ("internet", "Internet", "◍", 0x0a84ff, "Recherche avec les moteurs de votre choix (essayés dans l'ordre) et lecture de pages.", "Internet", Some("internet")),
    ("marches", "Marchés", "↗", 0xbf5af2, "Cours, variation du jour, courbes dans le HUD, alertes.", "Marchés", Some("marches")),
    ("github", "GitHub", "⌥", 0x636366, "Notifications, issues et revues qui vous concernent.", "GitHub", None),
    ("cartes", "Cartes", "⌖", 0x64d2ff, "Adresses, trajets et lieux autour (OpenStreetMap) ; transports en commun (Navitia).", "Cartes", None),
    ("petkit", "PetKit", "✿", 0xff9f0a, "Litière Pura Max : état (niveau, bac plein, passages du chat) et commandes (nettoyer, désodoriser…).", "PetKit", None),
];

struct Field {
    state: Entity<InputState>,
    commit: Commit,
    _sub: Subscription,
}

/// Réglages tenus par le noyau : chaque modification lui est envoyée ; ses réponses reviennent ici.
pub struct SettingsWindow {
    /// Réglages enregistrés sur le noyau.
    settings: Settings,
    /// Brouillon : ce que Monsieur modifie, envoyé seulement avec « Enregistrer ».
    draft: Settings,
    /// Secrets saisis, pas encore envoyés ; secrets à retirer.
    pending_secrets: HashMap<String, String>,
    pending_deletes: std::collections::HashSet<String>,
    /// Un service a changé : pris en compte au redémarrage du noyau.
    needs_restart: bool,
    /// Fenêtre de configuration ouverte (service, fournisseur, serveur MCP) et l'état d'avant, pour « Annuler ».
    dialog: Option<Dialog>,
    dialog_base: Option<(Settings, HashMap<String, String>, std::collections::HashSet<String>)>,
    /// Noms des secrets renseignés sur le noyau (jamais leurs valeurs).
    secrets: std::collections::HashSet<String>,
    /// Réglages reçus du noyau (sinon : « connexion… »).
    loaded: bool,
    outbox: UnboundedSender<Request>,
    /// Événements vers le noyau (réservé : boutons d'action dans les pages).
    _events: UnboundedSender<HudEvent>,
    page: Page,
    search: Entity<InputState>,
    fields: HashMap<String, Field>,
    toast: Option<(String, bool)>,
    notes_cache: Option<(Vec<Note>, Vec<Episode>)>,
    reminders_cache: Option<Vec<akastan_link::proto::ReminderInfo>>,
    watches_cache: Option<Vec<akastan_link::proto::WatchInfo>>,
    blocks_cache: Vec<akastan_core::blocks::Block>,
    people_cache: Vec<akastan_core::people::Person>,
    rules_cache: Vec<String>,
    autonomy_cache: Vec<akastan_core::autonomy::Grant>,
    devices: Option<Vec<DeviceInfo>>,
    /// (code court, invitation)
    pair_code: Option<(String, String)>,
    medic: Option<MedicReport>,
    /// Résultats des essais (Alfred Medic) : besoin → (réussi, latence, détail).
    tries: HashMap<String, (bool, u32, String)>,
    /// Serveur MCP qu'Alfred vient de préparer : mis en avant.
    focus: String,
    /// Authentification détectée des serveurs MCP : nom → (mode, détail) ; détections en cours ; clés saisies.
    mcp_detect: HashMap<String, (String, String)>,
    mcp_busy: std::collections::HashSet<String>,
    mcp_keys: HashMap<String, String>,
    /// Outils de chaque serveur MCP (demandés une fois à l'ouverture de sa fenêtre).
    mcp_tools: HashMap<String, Vec<akastan_link::proto::McpToolInfo>>,
    /// Listes d'outils déjà demandées (un échec n'est pas redemandé en boucle ; l'accès modifié efface la marque).
    mcp_tools_asked: std::collections::HashSet<String>,
    /// Écoute du retour OAuth en cours, par serveur MCP (drapeau d'arrêt de la précédente).
    mcp_listeners: HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Lectures envoyées au noyau, pas encore revenues : une seule à la fois par sorte (sinon chaque image
    /// rendue en attendant la réponse en réempilerait une).
    in_flight: std::collections::HashSet<&'static str>,
    /// Lectures en échec : pas relancées d'elles-mêmes avant de revenir sur la page (ou « Rafraîchir »).
    failed: std::collections::HashSet<&'static str>,
    /// Banques reliées par Enable Banking (demandées une fois à l'ouverture de la page).
    bank_links: Option<Vec<akastan_link::proto::BankLinkInfo>>,
    bank_name: String,
    bank_return: String,
    /// Autorisation ouverte dans le navigateur (en attente de l'adresse de retour).
    bank_waiting: Option<String>,
    /// Ce compte administre le noyau (réponse à la lecture de la connexion SSO).
    admin: bool,
    /// Compte de l'appareil (page Compte) : `Some(None)` = appareil sans compte.
    me: Option<Option<akastan_link::proto::AccountInfo>>,
    /// Champs du changement de mot de passe (actuel, nouveau, confirmation), créés à la première visite.
    pw: Option<[Entity<InputState>; 3]>,
    pw_pending: bool,
    accounts_cache: Option<(Vec<akastan_link::proto::AccountInfo>, Vec<String>)>,
    sso_cfg: Option<akastan_link::proto::SsoConfigInfo>,
    /// Saisies de la page Administration (identifiants OAuth, invitation), envoyées par leur bouton.
    admin_draft: HashMap<String, String>,
    /// Modèles annoncés par chaque fournisseur (lus chez lui à la demande), et ceux en cours de lecture.
    provider_models: HashMap<String, Vec<String>>,
    models_loading: std::collections::HashSet<String>,
    /// Lignes d'Alfred Medic propres à cet appareil (micro, modèles, transcription).
    local: LocalChecks,
    /// Cartes de services dépliées, options avancées ouvertes, secrets en cours de remplacement.
    open: std::collections::HashSet<String>,
    /// Dernier enregistrement (« ✓ Enregistré » dans l'en-tête).
    saved_at: Option<std::time::Instant>,
    saved_timer: bool,
    /// Profil de l'accueil (prénom, formule, âge), gardé sur ce Mac.
    profile: crate::services::Profile,
    aurora: Entity<crate::design::aurora::Aurora>,
    dark_applied: bool,
    /// Lien au noyau, pour l'enregistrement de la voix (ses phrases se jugent sur ce Mac).
    remote: Remote,
    /// Enregistrement de la voix en cours (Réglages → Voix).
    calib: Option<(Entity<crate::voice_calib::VoiceCalibration>, Subscription)>,
    _search_sub: Subscription,
    _pump: gpui_kit::Task<()>,
}

/// État des services de l'appareil, tenu par le client.
pub type LocalChecks = std::sync::Arc<std::sync::Mutex<Vec<Check>>>;

impl SettingsWindow {
    fn new(remote: Remote, events: UnboundedSender<HudEvent>, local: LocalChecks, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // une seule file vers le noyau : réponses appliquées à la fenêtre, erreurs affichées en bas
        let (outbox, mut rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
        let link = remote.clone();
        let pump = cx.spawn(async move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
            while let Some(req) = rx.recv().await {
                let try_need = if let Request::Try { need } = &req { Some(need.clone()) } else { None };
                let key = read_key(&req);
                // noyau pas encore joint (démarrage, reconnexion) : on réessaie un moment au lieu d'abandonner
                let mut r = remote.call(req.clone()).await;
                for _ in 0..30 {
                    if !matches!(&r, Err(e) if e == "noyau injoignable") {
                        break;
                    }
                    cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                    r = remote.call(req.clone()).await;
                }
                if this.update(cx, |w, cx| {
                    if let Some(k) = key {
                        w.in_flight.remove(k);
                        if r.is_err() {
                            w.failed.insert(k);
                        }
                    }
                    w.apply(r, try_need);
                    cx.notify();
                }).is_err() {
                    break;
                }
            }
        });
        let _ = outbox.send(Request::Settings);
        // administrateur ? (refus discret sinon : la page n'apparaît pas)
        let _ = outbox.send(Request::SsoConfig);
        let _ = outbox.send(Request::Me);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher"));
        let sub = cx.subscribe_in(&search, window, |this: &mut Self, s, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                let q = s.read(cx).value().to_lowercase();
                if let Some(p) = Page::MAIN.into_iter().chain(Page::ADVANCED).find(|p| p.allowed(this.admin) && matches_query(*p, &q)) {
                    this.page = p;
                }
                cx.notify();
            }
        });
        Self {
            settings: Settings::default(),
            draft: Settings::default(),
            pending_secrets: HashMap::new(),
            pending_deletes: Default::default(),
            needs_restart: false,
            dialog: None,
            dialog_base: None,
            secrets: Default::default(),
            loaded: false,
            outbox,
            _events: events,
            page: Page::General,
            search,
            fields: HashMap::new(),
            toast: None,
            notes_cache: None,
            reminders_cache: None,
            watches_cache: None,
            blocks_cache: Vec::new(),
            people_cache: Vec::new(),
            rules_cache: Vec::new(),
            autonomy_cache: Vec::new(),
            devices: None,
            pair_code: None,
            medic: None,
            tries: HashMap::new(),
            focus: String::new(),
            mcp_detect: HashMap::new(),
            mcp_busy: Default::default(),
            mcp_keys: HashMap::new(),
            mcp_tools: HashMap::new(),
            mcp_tools_asked: Default::default(),
            mcp_listeners: HashMap::new(),
            in_flight: Default::default(),
            failed: Default::default(),
            bank_links: None,
            bank_name: String::new(),
            bank_return: String::new(),
            bank_waiting: None,
            admin: false,
            me: None,
            pw: None,
            pw_pending: false,
            accounts_cache: None,
            sso_cfg: None,
            admin_draft: HashMap::new(),
            provider_models: HashMap::new(),
            models_loading: Default::default(),
            local,
            open: Default::default(),
            saved_at: None,
            saved_timer: false,
            profile: crate::services::Profile::load(),
            aurora: cx.new(crate::design::aurora::Aurora::new),
            dark_applied: false,
            remote: link,
            calib: None,
            _search_sub: sub,
            _pump: pump,
        }
    }

    fn send(&self, req: Request) {
        let _ = self.outbox.send(req);
    }

    /// Lecture demandée au noyau depuis le rendu : envoyée seulement si aucune de la même sorte n'est en route
    /// ni n'a échoué depuis la dernière visite de la page.
    fn fetch(&mut self, req: Request) {
        let Some(k) = read_key(&req) else { return self.send(req) };
        if !self.failed.contains(k) && self.in_flight.insert(k) {
            self.send(req);
        }
    }

    /// Réponse du noyau.
    fn apply(&mut self, r: Result<Response, String>, try_need: Option<String>) {
        match r {
            Err(e) if e == "Réservé à l'administrateur." => {
                self.admin = false;
                if !self.page.allowed(false) {
                    self.page = Page::General;
                }
            }
            Err(e) => {
                self.mcp_busy.clear();
                self.models_loading.clear();
                self.toast = Some((e, true));
            }
            Ok(Response::SsoConfig { config }) => {
                self.admin = true;
                self.sso_cfg = Some(config);
            }
            Ok(Response::Accounts { accounts, invited }) => self.accounts_cache = Some((accounts, invited)),
            Ok(Response::ProviderModels { id, models }) => {
                self.models_loading.remove(&id);
                self.provider_models.insert(id, models);
            }
            Ok(Response::Me { account }) => self.me = Some(account),
            Ok(Response::SsoProviders { .. }) | Ok(Response::SsoUrl { .. }) | Ok(Response::SignedIn { .. }) | Ok(Response::MailLinked { .. }) => {}
            Ok(Response::Done) if self.pw_pending => {
                self.pw_pending = false;
                self.toast = Some(("Mot de passe changé.".into(), false));
            }
            Ok(Response::Done) | Ok(Response::PhoneSaved) | Ok(Response::MapKey { .. }) | Ok(Response::VoiceId { .. }) => {}
            Ok(Response::Settings { settings, secrets }) => {
                self.draft = (*settings).clone();
                self.pending_secrets.clear();
                self.pending_deletes.clear();
                if self.profile.adopt(&settings.general) {
                    self.profile.save();
                }
                self.settings = *settings;
                self.secrets = secrets.into_iter().collect();
                self.loaded = true;
                self.fields.clear();
                if !self.focus.is_empty()
                    && let Some(i) = self.draft.mcp.iter().position(|m| m.name == self.focus) {
                        self.open_dialog(Dialog::Mcp(i));
                    }
            }
            Ok(Response::Memory { notes, episodes, blocks, people, rules, autonomy }) => {
                self.autonomy_cache = autonomy;
                self.notes_cache = Some((notes, episodes));
                self.blocks_cache = blocks;
                self.people_cache = people;
                self.rules_cache = rules;
            }
            Ok(Response::Reminders { items }) => self.reminders_cache = Some(items),
            Ok(Response::BankLinks { items }) => self.bank_links = Some(items),
            Ok(Response::BankLinkUrl { url, bank }) => {
                crate::tiles::open_url(&url);
                self.bank_waiting = Some(bank);
                self.bank_return.clear();
                self.fields.remove("bank-return");
            }
            Ok(Response::Watches { items }) => self.watches_cache = Some(items),
            Ok(Response::Devices { devices }) => self.devices = Some(devices),
            Ok(Response::PairCode { code, invitation, .. }) => self.pair_code = Some((code, invitation)),
            Ok(Response::Medic { report }) => self.medic = Some(report),
            Ok(Response::McpDetected { name, mode, detail }) => {
                self.mcp_busy.remove(&name);
                if mode == "none" {
                    self.set_mcp_auth(&name, McpAuth::None);
                }
                self.mcp_detect.insert(name, (mode, detail));
            }
            Ok(Response::McpAuthSet { name, auth }) => {
                if matches!(auth, McpAuth::Key { .. }) {
                    self.secrets.insert(format!("mcp:{name}:__key"));
                }
                self.mcp_busy.remove(&name);
                self.mcp_tools_asked.remove(&name);
                self.mcp_keys.remove(&name);
                self.fields.remove(&format!("mcpkey:{name}"));
                self.set_mcp_auth(&name, auth);
                self.mcp_tools.remove(&name);
            }
            Ok(Response::McpOauthUrl { url, .. }) => crate::tiles::open_url(&url),
            Ok(Response::McpTools { name, tools }) => {
                self.mcp_busy.remove(&format!("tools:{name}"));
                self.mcp_tools.insert(name, tools);
            }
            Ok(Response::Tried { ok, latency_ms, detail }) => {
                if let Some(n) = try_need {
                    self.tries.insert(n, (ok, latency_ms, detail));
                }
            }
        }
    }

    /// Relit les réglages : Alfred vient d'en changer un (ou de l'annuler).
    pub fn reload(&mut self) {
        // des changements pas encore enregistrés dans la fenêtre ne sont pas écrasés
        if self.loaded && self.draft == self.settings && self.pending_secrets.is_empty() && self.pending_deletes.is_empty() {
            self.send(Request::Settings);
        }
    }

    /// Relit les réglages (Alfred a pu en changer) et va sur la page demandée.
    pub fn goto(&mut self, page: &str, focus: &str) {
        self.send(Request::Settings); // les champs reprendront les valeurs relues
        if let Some(p) = Page::from_key(page).filter(|p| p.allowed(self.admin)) {
            self.page = p;
        }
        self.focus = focus.to_string();
        self.notes_cache = None;
        self.reminders_cache = None;
        self.watches_cache = None;
        if !focus.is_empty() {
            self.toast = Some((format!("Alfred a préparé « {focus} » : renseignez l'adresse ou la commande et la clé, puis activez-le."), false));
        }
    }

    /// Modifie le brouillon ; rien ne part au noyau avant « Enregistrer ».
    fn edit(&mut self, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        f(&mut self.draft);
        Ok(())
    }

    fn set_secret(&mut self, name: &str, value: &str) -> Result<(), String> {
        let v = value.trim();
        if v.is_empty() {
            self.pending_secrets.remove(name);
        } else {
            self.pending_secrets.insert(name.into(), v.into());
            self.pending_deletes.remove(name);
        }
        Ok(())
    }

    fn delete_secret(&mut self, name: &str) {
        self.pending_secrets.remove(name);
        if self.secrets.contains(name) {
            self.pending_deletes.insert(name.into());
        }
    }

    fn delete_secret_prefix(&mut self, prefix: &str) {
        let names: Vec<String> = self.secrets.iter().filter(|n| n.starts_with(prefix)).cloned().collect();
        for n in names {
            self.delete_secret(&n);
        }
        self.pending_secrets.retain(|k, _| !k.starts_with(prefix));
    }

    fn dirty(&self) -> bool {
        self.draft != self.settings || !self.pending_secrets.is_empty() || !self.pending_deletes.is_empty()
    }

    /// « Enregistrer » (en-tête) : vérifie tout le brouillon, l'envoie au noyau avec les secrets.
    fn save(&mut self) {
        let next = self.draft.clone();
        let secrets = std::mem::take(&mut self.pending_secrets);
        let deletes = std::mem::take(&mut self.pending_deletes);
        if let Err((secrets, deletes)) = self.commit(next, secrets, deletes) {
            self.pending_secrets = secrets;
            self.pending_deletes = deletes;
            return;
        }
        self.open.retain(|k| !k.starts_with("replace:"));
    }

    /// « Enregistrer » d'une fenêtre de service : seulement ce service (ses réglages et ses clés) ; le reste du
    /// brouillon attend son propre enregistrement.
    fn save_dialog(&mut self) {
        let Some(d) = self.dialog.clone() else { return self.save() };
        let (_, base_secrets, base_deletes) = self.dialog_base.clone().unwrap_or_default();
        let mut next = self.settings.clone();
        let from = &self.draft;
        match &d {
            Dialog::Service("gmail") => next.mail = from.mail.clone(),
            Dialog::Service("agenda") => next.calendar = from.calendar.clone(),
            Dialog::Service("banque") => {
                next.bank = from.bank.clone();
                next.finance = from.finance.clone();
            }
            Dialog::Service("internet") => next.search = from.search.clone(),
            Dialog::Service("marches") => next.markets = from.markets.clone(),
            Dialog::Service("github") => next.github = from.github.clone(),
            Dialog::Service("cartes") => next.maps = from.maps.clone(),
            Dialog::Service(_) => {}
            Dialog::Provider(_) => {
                next.providers = from.providers.clone();
                next.brain = from.brain.clone();
            }
            Dialog::Mcp(_) => next.mcp = from.mcp.clone(),
        }
        // clés saisies ou retirées dans cette fenêtre
        let secrets: HashMap<String, String> = self.pending_secrets.iter().filter(|(k, v)| base_secrets.get(*k) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect();
        let deletes: std::collections::HashSet<String> = self.pending_deletes.difference(&base_deletes).cloned().collect();
        for k in secrets.keys() {
            self.pending_secrets.remove(k);
        }
        for k in &deletes {
            self.pending_deletes.remove(k);
        }
        if let Err((secrets, deletes)) = self.commit(next, secrets, deletes) {
            self.pending_secrets.extend(secrets);
            self.pending_deletes.extend(deletes);
            return;
        }
        // la fenêtre repart de ce qui vient d'être enregistré
        self.dialog_base = Some((self.draft.clone(), self.pending_secrets.clone(), self.pending_deletes.clone()));
    }

    /// Enregistre tout de suite une seule chose : `f` l'applique aux réglages enregistrés (et à l'état de départ de
    /// la fenêtre ouverte, pour qu'« Annuler » ne la défasse pas), avec ces clés seulement.
    fn save_part(&mut self, f: impl Fn(&mut Settings), secrets: &[String], deletes: &[String]) {
        let mut next = self.settings.clone();
        f(&mut next);
        let sec: HashMap<String, String> = secrets.iter().filter_map(|n| self.pending_secrets.get(n).map(|v| (n.clone(), v.clone()))).collect();
        let del: std::collections::HashSet<String> = deletes.iter().cloned().collect();
        for k in sec.keys().chain(del.iter()) {
            self.pending_secrets.remove(k);
            self.pending_deletes.remove(k);
        }
        if let Err((sec, del)) = self.commit(next, sec.clone(), del.clone()) {
            self.pending_secrets.extend(sec);
            self.pending_deletes.extend(del);
            return;
        }
        if let Some(b) = self.dialog_base.as_mut() {
            f(&mut b.0);
            for k in sec.keys().chain(del.iter()) {
                b.1.remove(k);
                b.2.remove(k);
            }
        }
    }

    /// Envoie au noyau des réglages vérifiés et des clés ; en cas d'erreur, rend les clés non envoyées.
    #[allow(clippy::type_complexity)]
    fn commit(&mut self, next: Settings, secrets: HashMap<String, String>, deletes: std::collections::HashSet<String>) -> Result<(), (HashMap<String, String>, std::collections::HashSet<String>)> {
        if let Err(e) = next.validate() {
            self.toast = Some((e.to_string(), true));
            return Err((secrets, deletes));
        }
        let services = |s: &Settings| (s.mail.clone(), s.calendar.clone(), s.bank.clone(), s.github.clone(), s.markets.clone());
        // clés lues par le noyau à son démarrage seulement
        let service_secret = |n: &str| {
            [
                names::GMAIL_APP_PASSWORD,
                names::CALENDAR_ICS_URL,
                names::GOCARDLESS_SECRET_ID,
                names::GOCARDLESS_SECRET_KEY,
                names::GITHUB_TOKEN,
                names::ENABLEBANKING_KEY,
                names::ELEVENLABS_API_KEY,
                names::OVH_SIP_PASSWORD,
                names::PETKIT_EMAIL,
                names::PETKIT_PASSWORD,
                names::NAVITIA_API_KEY,
            ]
            .contains(&n)
        };
        let restart = services(&next) != services(&self.settings) || secrets.keys().chain(deletes.iter()).any(|n| service_secret(n));
        if next != self.settings {
            // mode open space qui s'active : le panneau des modes du micro de macOS (« Isolation de la voix »)
            if next.voice.open_space && !self.settings.voice.open_space {
                crate::mic_modes::show();
            }
            self.send(Request::PutSettings { settings: Box::new(next.clone()) });
        }
        for (name, value) in secrets {
            self.open.remove(&format!("replace:{name}"));
            self.fields.remove(&format!("secret:{name}"));
            self.send(Request::SetSecret { name: name.clone(), value });
            self.secrets.insert(name);
        }
        for name in deletes {
            self.send(Request::DeleteSecret { name: name.clone() });
            self.secrets.remove(&name);
        }
        self.settings = next;
        self.needs_restart |= restart;
        self.toast = None;
        self.saved_at = Some(std::time::Instant::now());
        self.medic = None;
        Ok(())
    }

    fn open_dialog(&mut self, d: Dialog) {
        self.dialog_base = Some((self.draft.clone(), self.pending_secrets.clone(), self.pending_deletes.clone()));
        if d == Dialog::Service("internet") && self.draft.search.engines.is_empty() {
            // anciennes clés Staan / Brave : affichées comme des moteurs (enregistrés tels quels)
            self.draft.search.engines = self.engines_view();
        }
        self.dialog = Some(d);
        self.toast = None;
    }

    /// Ferme la fenêtre de configuration ; sans `keep`, ce qui y a été modifié est annulé.
    fn close_dialog(&mut self, keep: bool) {
        if !keep && let Some((draft, secrets, deletes)) = self.dialog_base.take() {
            self.draft = draft;
            self.pending_secrets = secrets;
            self.pending_deletes = deletes;
            self.fields.clear();
            self.open.retain(|k| !k.starts_with("replace:"));
        }
        self.dialog = None;
        self.dialog_base = None;
    }

    /// Fenêtre de configuration : en-tête, champs, Tester / Annuler / Enregistrer.
    fn dialog_view(&mut self, d: Dialog, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (title, subtitle, glyph, tint, body, footer, test): (String, String, String, Rgba, Vec<AnyElement>, Option<&'static str>, Option<String>) = match &d {
            Dialog::Service(id) => {
                let (_, t, g, tint, purpose, _, test) = SERVICES.iter().find(|x| x.0 == *id).copied()?;
                let (rows, footer) = self.service_rows(id, window, cx);
                (t.into(), purpose.into(), g.into(), rgb(tint), rows, footer, test.map(String::from))
            }
            Dialog::Provider(i) => {
                let p = self.draft.providers.get(*i)?.clone();
                let el = self.provider_group(*i, &p, window, cx);
                (p.label.clone(), "Fournisseur de modèles".into(), "✦".into(), Page::Brain.tint(), vec![el], None, Some(format!("fournisseur:{}", p.id)))
            }
            Dialog::Mcp(i) => {
                let m = self.draft.mcp.get(*i)?.clone();
                let el = self.mcp_group(*i, &m, window, cx);
                (m.name.clone(), "Serveur MCP : de nouveaux outils pour Alfred".into(), "⌘".into(), Page::Mcp.tint(), vec![el], Some("Ajoutez seulement des serveurs de confiance : leurs outils agissent pour Alfred. Les actions qui écrivent demandent votre accord."), Some(format!("mcp:{}", m.name)))
            }
        };
        let result = test.as_ref().and_then(|t| self.tries.get(t).cloned());
        let dialog_dirty = self.dialog_base.as_ref().is_none_or(|b| b.0 != self.draft || b.1 != self.pending_secrets || b.2 != self.pending_deletes);
        let header = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .px(px(20.0))
            .py(px(16.0))
            .border_b(px(0.5))
            .border_color(c_sep())
            .child(div().size(px(36.0)).rounded(px(9.0)).bg(tint).flex().items_center().justify_center().text_size(px(17.0)).text_color(rgb(0xffffff)).child(glyph))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD).child(title)).child(div().text_size(px(12.0)).text_color(c_muted()).child(subtitle)));
        let n = body.len();
        let content = div()
            .id("dialog-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(20.0))
            .py(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(div().flex().flex_col().rounded(px(10.0)).bg(c_card()).border(px(0.5)).border_color(rgba(0xffffff0f)).children(body.into_iter().enumerate().map(move |(i, r)| div().when(i + 1 < n, |d| d.border_b(px(0.5)).border_color(c_sep())).child(r))))
                    .when_some(footer, |d, f| d.child(div().px(px(4.0)).text_size(px(11.0)).text_color(c_muted()).child(f.to_string()))),
            );
        let test_key = test.clone();
        let foot = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(20.0))
            .py(px(14.0))
            .border_t(px(0.5))
            .border_color(c_sep())
            .when_some(test_key, |d, t| {
                d.child(small_button("dlg-test", "Tester", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    // l'essai porte sur ce qui est enregistré : on enregistre d'abord
                    if this.dirty() {
                        this.save_dialog();
                        if this.toast.as_ref().is_some_and(|t| t.1) {
                            cx.notify();
                            return;
                        }
                    }
                    this.tries.insert(t.clone(), (true, 0, "essai en cours…".into()));
                    this.send(Request::Try { need: t.clone() });
                    cx.notify();
                })))
            })
            .child(div().flex_1().min_w_0().text_size(px(12.0)).truncate().when_some(result, |d, (ok, ms, detail)| {
                let color = if detail.ends_with('…') { c_muted() } else if ok { c_success() } else { c_danger() };
                d.text_color(color).child(if ms > 0 { format!("{} {detail} ({ms} ms)", if ok { "✓" } else { "✕" }) } else { detail })
            }))
            .when(dialog_dirty, |d| {
                d.child(small_button("dlg-cancel", "Annuler", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_dialog(false);
                    cx.notify();
                })))
            })
            .child(small_button("dlg-save", if dialog_dirty { "Tout enregistrer" } else { "Fermer" }, true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.save_dialog();
                if !this.toast.as_ref().is_some_and(|t| t.1) {
                    this.close_dialog(true);
                }
                cx.notify();
            })));
        let toast = self.toast.clone().filter(|t| t.1);
        let card = div()
            .w(px(560.0))
            .max_h(px(620.0))
            .flex()
            .flex_col()
            .rounded(px(14.0))
            .bg(c_window())
            .border(px(0.5))
            .border_color(rgba(0xffffff26))
            .shadow_lg()
            .child(header)
            .child(content)
            .when_some(toast, |d, (m, _)| d.child(div().px(px(20.0)).py(px(8.0)).text_size(px(12.0)).text_color(c_danger()).child(m)))
            .child(foot);
        Some(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .bg(rgba(0x00000099))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .child(card)
                .into_any_element(),
        )
    }

    /// « Annuler » : le brouillon revient aux réglages enregistrés.
    fn discard(&mut self) {
        self.draft = self.settings.clone();
        self.pending_secrets.clear();
        self.pending_deletes.clear();
        self.open.retain(|k| !k.starts_with("replace:"));
        self.fields.clear();
        self.toast = None;
    }

    fn nav_item(&self, p: Page, page: Page, cx: &mut Context<Self>) -> AnyElement {
        let on = p == page;
        div()
            .id(SharedString::from(format!("nav-{}", p.title())))
            .flex()
            .items_center()
            .gap(px(ds::S3 - 2.0))
            .h(px(36.0))
            .px(px(ds::S2))
            .rounded(px(9.0))
            .border(px(ds::BORDER))
            .when(on, |d| d.bg(P.accent_soft).border_color(alpha(P.accent, 0.55)))
            .when(!on, |d| d.border_color(alpha(P.line, 0.0)).hover(|s| s.bg(P.tertiary_hover)))
            .cursor_pointer()
            // pastille de verre, glyphe monochrome : un seul accent dans toute la fenêtre
            .child(
                div()
                    .size(px(24.0))
                    .flex_none()
                    .rounded(px(7.0))
                    .bg(if on { alpha(P.accent, 0.22) } else { P.surface_hover })
                    .border(px(ds::BORDER))
                    .border_color(if on { alpha(P.accent, 0.5) } else { P.line })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(if on { P.text } else { P.text_secondary })
                    .child(p.glyph()),
            )
            .child(div().text_size(px(14.0)).text_color(if on { P.text } else { P.secondary_text }).when(on, |d| d.font_weight(FontWeight::MEDIUM)).child(p.title()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.page = p;
                this.failed.clear();
                this.notes_cache = None; // relue à chaque visite (Alfred a pu noter entre-temps)
                if matches!(p, Page::Home | Page::Connectors | Page::Medic) {
                    this.medic = None; // états à jour
                }
                cx.notify();
            }))
            .into_any_element()
    }

}

fn matches_query(p: Page, q: &str) -> bool {
    q.is_empty() || p.title().to_lowercase().contains(q) || p.keywords().contains(q)
}

// ------------------------------------------------------------------ éléments

impl SettingsWindow {
    pub(super) fn advanced_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let describe = |p: Page| match p {
            Page::Home => "État des services, version, actions rapides.",
            Page::Models => "Quel modèle pour quel besoin.",
            Page::Brain => "Fournisseurs d'intelligence et leurs clés.",
            Page::Connectors => "Gmail, agenda, banque, Internet, marchés…",
            Page::Mcp => "Serveurs d'outils supplémentaires.",
            Page::Map => "Ce qui sort de chez vous, service par service.",
            Page::Medic => "Diagnostic et essais de chaque service.",
            Page::Devices => "Appairage, appareils, mises à jour.",
            _ => "",
        };
        let admin = self.admin;
        let cards: Vec<AnyElement> = Page::ADVANCED
            .into_iter()
            .filter(|p| p.allowed(admin))
            .map(|p| {
                ds::components::panel(ds::RADIUS_CARD, &P)
                    .id(SharedString::from(format!("adv-{}", p.title())))
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(ds::S3))
                    .p(px(ds::S4))
                    .cursor_pointer()
                    .hover(|d| d.bg(P.surface_hover).border_color(P.line_strong))
                    .child(div().size(px(32.0)).flex_none().rounded(px(8.0)).bg(P.surface_hover).border(px(ds::BORDER)).border_color(P.line).flex().items_center().justify_center().text_size(px(14.0)).text_color(P.text_secondary).child(p.glyph()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(ds::BODY.size)).font_weight(FontWeight::MEDIUM).child(p.title()))
                            .child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(describe(p))),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.page = p;
                        if matches!(p, Page::Home | Page::Connectors | Page::Medic) {
                            this.medic = None;
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let mut out = vec![div().px(px(ds::S1)).text_size(px(ds::CAPTION.size)).text_color(c_muted()).child("Pour les curieux : rien ici n'est nécessaire au quotidien. Alfred règle tout seul l'appairage et son cerveau.").into_any_element()];
        out.extend(tiles(cards));
        out
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().to_lowercase();
        let page = self.page;
        // micro fermé dès qu'on quitte la page Voix en plein enregistrement
        if page != Page::Voice
            && let Some((c, _)) = &self.calib
            && c.read(cx).listening()
        {
            c.update(cx, |c, _| c.stop());
        }
        let sidebar = div()
            .w(px(236.0))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pt(px(52.0))
            .px(px(ds::S3))
            .bg(c_sidebar())
            .border_r(px(ds::HAIRLINE))
            .border_color(P.line)
            .child(div().mb(px(10.0)).child(Input::new(&self.search).cleanable(true)))
            .children(Page::MAIN.into_iter().filter(|p| p.allowed(self.admin)).filter(|p| matches_query(*p, &query) || (*p == Page::Advanced && !query.is_empty() && Page::ADVANCED.iter().any(|a| matches_query(*a, &query)))).flat_map(|p| {
                let mut items = vec![self.nav_item(p, page, cx)];
                // pages techniques : sous « Avancé », seulement quand on y est ou qu'une recherche les vise
                if p == Page::Advanced && (page == Page::Advanced || page.is_advanced() || !query.is_empty()) {
                    items.extend(Page::ADVANCED.into_iter().filter(|a| a.allowed(self.admin) && matches_query(*a, &query)).map(|a| div().pl(px(ds::S4)).child(self.nav_item(a, page, cx)).into_any_element()));
                }
                items
            }));

        let page = if page.allowed(self.admin) { page } else { Page::General };
        let groups = match page {
            Page::Mail => self.mail_page(cx),
            Page::Advanced => self.advanced_page(cx),
            Page::Home => self.home(cx),
            Page::General => self.general(window, cx),
            Page::Brain => self.brain(window, cx),
            Page::Mcp => self.mcp(window, cx),
            Page::Connectors => self.connectors(window, cx),
            Page::Voice => self.voice(window, cx),
            Page::Phone => self.phone(window, cx),
            Page::Memory => self.memory(cx),
            Page::Reminders => self.reminders_page(cx),
            Page::Privacy => self.privacy(window, cx),
            Page::Models => self.models(cx),
            Page::Map => self.map(cx),
            Page::Devices => self.devices_page(window, cx),
            Page::Medic => self.medic_page(cx),
            Page::Admin => self.admin_page(window, cx),
            Page::Account => self.account_page(window, cx),
        };
        let groups = if self.loaded || matches!(page, Page::Devices | Page::Medic | Page::Home | Page::Advanced | Page::Admin | Page::Account) { groups } else { vec![loading("Connexion au noyau…")] };
        // « ✓ Enregistré » quelques secondes après chaque modification
        let saved = self.saved_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(2));
        if saved && !self.saved_timer {
            self.saved_timer = true;
            cx.spawn(async move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
                cx.background_executor().timer(std::time::Duration::from_millis(2100)).await;
                let _ = this.update(cx, |w, cx| {
                    w.saved_timer = false;
                    cx.notify();
                });
            })
            .detach();
        }
        let toast = self.toast.clone();
        let (dirty, needs_restart) = (self.dirty(), self.needs_restart);
        let content = div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(76.0))
                    .flex()
                    .items_end()
                    .pb(px(ds::S3))
                    .px(px(ds::S8))
                    .child(div().flex_1().text_size(px(ds::TITLE.size)).line_height(px(ds::TITLE.line)).font_weight(FontWeight::SEMIBOLD).child(page.title()))
                    .when(saved, |d| d.child(ds::components::toast("Enregistré", &P))),
            )
            .child(
                div()
                    .id("content")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(div().w_full().flex().flex_col().gap(px(ds::S6)).px(px(ds::S8)).pt(px(ds::S4)).pb(px(90.0)).max_w(px(760.0)).children(groups)),
            )
            .when_some(toast, |d, (msg, err)| {
                d.child(
                    div()
                        .px(px(28.0))
                        .py(px(9.0))
                        .border_t(px(0.5))
                        .border_color(c_sep())
                        .text_size(px(12.0))
                        .text_color(if err { c_danger() } else { c_muted() })
                        .child(msg),
                )
            })
            .when(dirty || needs_restart, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(28.0))
                        .py(px(12.0))
                        .border_t(px(0.5))
                        .border_color(c_sep())
                        .bg(alpha(rgb(0x14141a), 0.92))
                        .when(dirty, |d| {
                            d.child(div().size(px(8.0)).rounded_full().bg(c_warning()))
                                .child(div().flex_1().text_size(px(13.0)).child("Modifications non enregistrées"))
                                .child(small_button("discard", "Annuler", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.discard();
                                    cx.notify();
                                })))
                                .child(small_button("save", "Enregistrer", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.save();
                                    cx.notify();
                                })))
                        })
                        .when(!dirty && needs_restart, |d| {
                            d.child(div().flex_1().text_size(px(12.0)).text_color(c_muted()).child("Les services modifiés seront pris en compte au redémarrage du noyau."))
                                .child(small_button("restart", "Redémarrer le noyau", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.send(Request::RestartCore);
                                    this.needs_restart = false;
                                    this.toast = Some(("Le noyau redémarre ; reconnexion automatique dans quelques secondes.".into(), false));
                                    cx.notify();
                                })))
                        }),
                )
            });

        let dialog = self.dialog.clone().and_then(|d| self.dialog_view(d, window, cx));
        if self.dialog.is_some() && dialog.is_none() {
            self.close_dialog(true); // l'élément a été retiré
        }
        if !self.dark_applied {
            // la matière du design system est pensée en sombre : la fenêtre (et son flou natif) le suit
            crate::native::set_appearance(window, Some(true));
            self.dark_applied = true;
        }
        div()
            .relative()
            .size_full()
            .flex()
            .font_family(FONT)
            .text_color(c_text())
            .bg(c_window())
            .child(self.aurora.clone())
            .child(sidebar)
            .child(content)
            .when_some(dialog, |d, dl| d.child(dl))
    }
}

pub fn open(remote: Remote, events: UnboundedSender<HudEvent>, local: LocalChecks, cx: &mut App) -> Option<(AnyWindowHandle, Entity<SettingsWindow>)> {
    let bounds = Bounds::centered(None, size(px(960.0), px(680.0)), cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Réglages d'Akastan".into()), appears_transparent: true, traffic_light_position: Some(point(px(16.0), px(18.0))) }),
        window_min_size: Some(size(px(860.0), px(560.0))),
        focus: true,
        ..Default::default()
    };
    gpui_kit::open_window(opts, cx, move |window, cx| cx.new(|cx| SettingsWindow::new(remote, events, local, window, cx))).ok()
}

/// Sorte d'une lecture tenue en cache par la fenêtre (une seule en route à la fois).
fn read_key(req: &Request) -> Option<&'static str> {
    Some(match req {
        Request::Medic => "medic",
        Request::Memory => "memory",
        Request::Reminders => "reminders",
        Request::Watches => "watches",
        Request::Devices => "devices",
        Request::BankLinks => "banks",
        Request::Accounts => "accounts",
        _ => return None,
    })
}

/// « 2027-05-28 » → « 28/05/2027 ».
fn fr_date(iso: &str) -> String {
    let p: Vec<&str> = iso.split('-').collect();
    if p.len() == 3 { format!("{}/{}/{}", p[2], p[1], p[0]) } else { iso.to_string() }
}
