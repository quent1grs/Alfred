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

/// Palette sombre du design system, assagie façon Linear : accent indigo, bouton principal blanc perle,
/// boutons secondaires mats sans biseau.
const P: Palette = Palette {
    accent: ds::rgba_const(0x5e6ad2ff),
    accent_soft: ds::rgba_const(0x5e6ad233),
    on_accent: ds::rgba_const(0x0b0c0eff),
    button_top: ds::rgba_const(0xf4f4f6ff),
    button_bottom: ds::rgba_const(0xf4f4f6ff),
    button_top_hover: ds::rgba_const(0xffffffff),
    button_bottom_hover: ds::rgba_const(0xffffffff),
    button_pressed_top: ds::rgba_const(0xd4d4d8ff),
    button_pressed_bottom: ds::rgba_const(0xd4d4d8ff),
    button_border: ds::rgba_const(0xf4f4f6ff),
    button_border_hover: ds::rgba_const(0xffffffff),
    button_bevel: ds::rgba_const(0xffffff00),
    secondary_fill: ds::rgba_const(0x1c1f26ff),
    secondary_hover: ds::rgba_const(0x252831ff),
    secondary_border: ds::rgba_const(0xffffff14),
    secondary_bevel: ds::rgba_const(0xffffff00),
    secondary_text: ds::rgba_const(0xd4d4d8ff),
    ..Palette::dark()
};

/// Fond principal façon Linear : encre presque noire, surfaces un cran au-dessus, filets à 8 %.
fn c_window() -> Rgba {
    rgb(0x0b0c0e)
}
fn c_sidebar() -> Rgba {
    rgb(0x111216)
}
fn c_card() -> Rgba {
    rgb(0x16181e)
}
fn c_sep() -> Rgba {
    rgba(0xffffff14)
}
/// Groupe encadré façon Linear : surface un cran au-dessus du fond, bord à 6 %, filets internes à 4 %.
fn c_group() -> Rgba {
    rgb(0x16181e)
}
fn c_group_border() -> Rgba {
    rgba(0xffffff14)
}
fn c_inner_sep() -> Rgba {
    rgba(0xffffff0a)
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
            Page::Mcp => "MCP & API REST",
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

/// Les six sections de la barre latérale : chacune affiche ses pages l'une sous l'autre, sur une seule page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Services,
    Voice,
    Mcp,
    System,
    Admin,
}

impl Section {
    const ALL: [Section; 6] = [Section::General, Section::Services, Section::Voice, Section::Mcp, Section::System, Section::Admin];

    fn title(self) -> &'static str {
        match self {
            Section::General => "Général",
            Section::Services => "Comptes et services",
            Section::Voice => "Voix et modèles",
            Section::Mcp => "MCP & API REST",
            Section::System => "Système et confidentialité",
            Section::Admin => "Administration",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Section::General => "☺",
            Section::Services => "⇄",
            Section::Voice => "◉",
            Section::Mcp => "⌘",
            Section::System => "⛨",
            Section::Admin => "✱",
        }
    }

    /// Pages de la section, dans l'ordre d'affichage.
    fn pages(self) -> &'static [Page] {
        match self {
            Section::General => &[Page::Account, Page::General, Page::Reminders],
            Section::Services => &[Page::Connectors, Page::Phone],
            Section::Voice => &[Page::Voice, Page::Models, Page::Brain],
            Section::Mcp => &[Page::Mcp],
            Section::System => &[Page::Privacy, Page::Medic, Page::Devices, Page::Home, Page::Map, Page::Memory],
            Section::Admin => &[Page::Admin],
        }
    }
}

impl Page {
    fn section(self) -> Section {
        match self {
            Page::Mail | Page::Connectors | Page::Phone => Section::Services,
            Page::Voice | Page::Models | Page::Brain => Section::Voice,
            Page::Mcp => Section::Mcp,
            Page::Advanced | Page::Memory | Page::Privacy | Page::Devices | Page::Home | Page::Medic | Page::Map => Section::System,
            Page::Admin => Section::Admin,
            Page::Account | Page::General | Page::Reminders => Section::General,
        }
    }
}

type Commit = Rc<dyn Fn(&mut SettingsWindow, String) -> Result<(), String>>;
/// Choix d'un menu déroulant.
type Pick = Rc<dyn Fn(&mut SettingsWindow, String)>;
/// « + Connecter » d'une carte du catalogue.
type Connect = Box<dyn Fn(&mut SettingsWindow, &mut Context<SettingsWindow>)>;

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
mod inspector;
mod rest;

use inspector::{DRAWER_W, GoogleView, NARROW_OPEN_W, NARROW_W, app_logo};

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
    ("gmail", "Gmail", "✉", 0xff453a, "Mails triés par le Vigile ; envois avec votre accord.", "Gmail", Some("gmail")),
    ("agenda", "Agenda", "▦", 0xff9f0a, "Rendez-vous à venir et conflits ; lecture seule.", "Agenda", None),
    ("banque", "Banque", "€", 0x30d158, "Soldes et prélèvements à venir, en lecture seule.", "Banque", None),
    ("internet", "Internet", "◍", 0x0a84ff, "Recherche web et lecture de pages.", "Internet", Some("internet")),
    ("marches", "Marchés", "↗", 0xbf5af2, "Cours, variation du jour, courbes dans le HUD, alertes.", "Marchés", Some("marches")),
    ("github", "GitHub", "⌥", 0x636366, "Notifications, issues et revues qui vous concernent.", "GitHub", None),
    ("cartes", "Cartes", "⌖", 0x64d2ff, "Adresses, trajets, lieux et transports en commun.", "Cartes", None),
    ("petkit", "PetKit", "✿", 0xff9f0a, "Litière Pura Max : état et commandes.", "PetKit", None),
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
    /// Capacités du noyau (badge « Indisponible sur ce serveur », autorisations du Mac du noyau).
    caps: Option<akastan_link::proto::Capabilities>,
    /// Voix ElevenLabs du serveur (identifiant, nom).
    voices: Option<Vec<(String, String)>>,
    /// Connexion Google ouverte par l'administrateur sur le noyau.
    sso_google: Option<bool>,
    /// Connexion d'un compte Google en cours (fenêtre du navigateur ouverte).
    google_busy: bool,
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
    /// Comptes et services, Outils MCP : portée « Serveur Akastan » (administrateur), onglet, inspecteur Google.
    scope_server: bool,
    svc_tab: u8,
    google_view: Option<GoogleView>,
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
    /// Sauvegarde automatique prévue à cet instant, et sa minuterie armée.
    autosave_at: Option<std::time::Instant>,
    autosave_armed: bool,
    /// Profil de l'accueil (prénom, formule, âge), gardé sur ce Mac.
    profile: crate::services::Profile,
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
                if !q.is_empty()
                    && let Some(p) = Section::ALL.into_iter().flat_map(|sec| sec.pages().iter().copied()).find(|p| p.allowed(this.admin) && matches_query(*p, &q))
                {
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
            caps: None,
            voices: None,
            sso_google: None,
            google_busy: false,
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
            scope_server: false,
            svc_tab: 0,
            google_view: None,
            provider_models: HashMap::new(),
            models_loading: Default::default(),
            local,
            open: Default::default(),
            saved_at: None,
            saved_timer: false,
            autosave_at: None,
            autosave_armed: false,
            profile: crate::services::Profile::load(),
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
            Ok(Response::Capabilities { caps }) => self.caps = Some(caps),
            Ok(Response::Voices { voices }) => self.voices = Some(voices),
            Ok(Response::SsoProviders { google, .. }) => self.sso_google = Some(google),
            Ok(Response::SsoUrl { .. }) | Ok(Response::SignedIn { .. }) | Ok(Response::MailLinked { .. }) => {}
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
                if matches!(auth, McpAuth::Key { .. } | McpAuth::Query { .. }) {
                    self.secrets.insert(format!("mcp:{name}:__key"));
                }
                if matches!(auth, McpAuth::Oauth) {
                    self.secrets.insert(format!("mcp:{name}:__oauth"));
                }
                self.mcp_busy.remove(&name);
                self.mcp_tools_asked.remove(&name);
                self.mcp_keys.remove(&name);
                self.fields.remove(&format!("mcpkey:{name}"));
                self.set_mcp_auth(&name, auth);
                self.mcp_tools.remove(&name);
            }
            Ok(Response::McpOauthUrl { url, .. }) => crate::tiles::open_url(&url),
            Ok(Response::RestDetected { name, auth, detail }) => {
                self.mcp_busy.remove(&name);
                self.mcp_detect.insert(name.clone(), ("rest".into(), detail));
                self.set_mcp_auth(&name, auth);
                self.mcp_tools.remove(&name);
                self.mcp_tools_asked.remove(&name);
            }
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

    /// Modifie le brouillon ; il part tout seul au noyau un instant plus tard (sauvegarde automatique).
    fn edit(&mut self, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        f(&mut self.draft);
        self.autosave_at = Some(std::time::Instant::now() + std::time::Duration::from_millis(350));
        Ok(())
    }

    /// Ce qui ne part pas tout seul : l'adresse de mise à jour (une faute couperait les mises à jour), à confirmer.
    fn autosaved(&self) -> Settings {
        let mut next = self.draft.clone();
        next.general.update_url = self.settings.general.update_url.clone();
        next
    }

    /// Sauvegarde automatique : tout le brouillon vérifié, sauf ce qui demande une confirmation. Les fenêtres de
    /// service (clés, fournisseurs, MCP) gardent leur propre « Enregistrer ».
    fn autosave(&mut self) {
        if self.dialog.is_some() {
            return;
        }
        let next = self.autosaved();
        if next == self.settings {
            return;
        }
        if let Err(e) = next.validate() {
            self.toast = Some((format!("Pas encore enregistré : {e}"), true));
            return;
        }
        let _ = self.commit(next, HashMap::new(), Default::default());
    }

    /// Arme la sauvegarde automatique (une minuterie à la fois).
    fn autosave_tick(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.autosave_at else { return };
        if self.autosave_armed {
            return;
        }
        self.autosave_armed = true;
        let wait = at.saturating_duration_since(std::time::Instant::now());
        cx.spawn(async move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |w, cx| {
                w.autosave_armed = false;
                if w.autosave_at.is_some_and(|t| t <= std::time::Instant::now()) {
                    w.autosave_at = None;
                    w.autosave();
                }
                cx.notify();
            });
        })
        .detach();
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
        // comptes Google : le noyau reconstruit le profil de lui-même
        let mail = |s: &Settings| akastan_core::settings::Mail { google_accounts: Vec::new(), ..s.mail.clone() };
        let services = |s: &Settings| (mail(s), s.calendar.clone(), s.bank.clone(), s.github.clone(), s.markets.clone());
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

    /// L'élément visé par le réglage ouvert existe-t-il encore ?
    fn dialog_exists(&self, d: &Dialog) -> bool {
        match d {
            Dialog::Service(id) => SERVICES.iter().any(|x| x.0 == *id),
            Dialog::Provider(i) => *i < self.draft.providers.len(),
            Dialog::Mcp(i) => *i < self.draft.mcp.len(),
        }
    }

    /// L'essai a-t-il de quoi tourner ? Pas sans la clé qu'il demande.
    fn testable(&self, d: &Dialog) -> bool {
        match d {
            Dialog::Service(id) => self.service_configured(id),
            Dialog::Provider(i) => self.draft.providers.get(*i).is_some_and(|p| match p.kind {
                ProviderKind::OpenAi | ProviderKind::Anthropic if !p.local => {
                    let k = secrets::provider_key(&p.id);
                    self.secrets.contains(&k) || self.pending_secrets.contains_key(&k)
                }
                _ => true,
            }),
            Dialog::Mcp(_) => true,
        }
    }

    /// Réglage d'une connexion, déplié sous sa ligne (plus de fenêtre flottante) : champs, puis Tester / Annuler /
    /// Enregistrer. Rien n'est enregistré avant « Enregistrer » : il contient des clés.
    fn inline_panel(&mut self, d: Dialog, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.dialog.as_ref() != Some(&d) {
            return None;
        }
        let (body, footer, test): (Vec<AnyElement>, Option<&'static str>, Option<String>) = match &d {
            Dialog::Service(id) => {
                let test = SERVICES.iter().find(|x| x.0 == *id)?.6;
                let (rows, footer) = self.service_rows(id, window, cx);
                // le voyant d'état suffit pour un service : pas de bouton « Tester »
                let _ = test;
                (rows, footer, None)
            }
            Dialog::Provider(i) => {
                let p = self.draft.providers.get(*i)?.clone();
                let el = self.provider_group(*i, &p, window, cx);
                (vec![el], None, Some(format!("fournisseur:{}", p.id)))
            }
            Dialog::Mcp(i) => {
                let m = self.draft.mcp.get(*i)?.clone();
                let el = self.mcp_group(*i, &m, window, cx);
                (vec![el], Some("Serveurs de confiance seulement : ils agissent pour Alfred."), Some(format!("mcp:{}", m.name)))
            }
        };
        let testable = self.testable(&d);
        let result = test.as_ref().and_then(|t| self.tries.get(t).cloned());
        let dirty = self.dialog_base.as_ref().is_none_or(|b| b.0 != self.draft || b.1 != self.pending_secrets || b.2 != self.pending_deletes);
        let n = body.len();
        let content = div()
            .px(px(16.0))
            .py(px(4.0))
            .flex()
            .flex_col()
            .children(body.into_iter().enumerate().map(move |(i, r)| div().when(i + 1 < n, |d| d.border_b(px(ds::HAIRLINE)).border_color(c_sep())).child(r)))
            .when_some(footer, |d, f| d.child(div().pb(px(8.0)).text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(f.to_string())));
        let foot = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(16.0))
            .py(px(10.0))
            .border_t(px(ds::HAIRLINE))
            .border_color(c_sep())
            .when_some(test, |d, t| {
                let b = small_button("dlg-test", "Tester", false);
                d.child(if testable {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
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
                    }))
                } else {
                    b.opacity(0.4).cursor_default()
                })
            })
            .child(div().flex_1().min_w_0().text_size(px(ds::CAPTION.size)).truncate().when_some(result, |d, (ok, ms, detail)| {
                let color = if detail.ends_with('…') { c_muted() } else if ok { c_success() } else { c_danger() };
                d.text_color(color).child(if ms > 0 { format!("{} {detail} ({ms} ms)", if ok { "✓" } else { "✕" }) } else { detail })
            }))
            .when(dirty, |d| {
                d.child(small_button("dlg-cancel", "Annuler", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_dialog(false);
                    cx.notify();
                })))
            })
            .child(small_button("dlg-save", if dirty { "Enregistrer" } else { "Fermer" }, dirty).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.save_dialog();
                if !this.toast.as_ref().is_some_and(|t| t.1) {
                    this.close_dialog(true);
                }
                cx.notify();
            })));
        let error = self.toast.clone().filter(|t| t.1);
        Some(
            div()
                .mb(px(12.0))
                .flex()
                .flex_col()
                .rounded(px(8.0))
                .bg(c_card())
                .border(px(1.0))
                .border_color(c_sep())
                .child(content)
                .when_some(error, |d, (m, _)| d.child(div().px(px(16.0)).py(px(6.0)).text_size(px(ds::CAPTION.size)).text_color(c_danger()).child(m)))
                .child(foot)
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

    fn nav_item(&self, sec: Section, current: Section, cx: &mut Context<Self>) -> AnyElement {
        let on = sec == current;
        let first = sec.pages()[0];
        div()
            .id(SharedString::from(format!("nav-{}", sec.title())))
            .flex()
            .items_center()
            .gap(px(ds::S3 - 2.0))
            .h(px(32.0))
            .px(px(ds::S2))
            .rounded(px(6.0))
            .when(on, |d| d.bg(P.surface_hover))
            .when(!on, |d| d.hover(|s| s.bg(P.tertiary_hover)))
            .cursor_pointer()
            .child(div().w(px(18.0)).flex_none().text_size(px(13.0)).text_color(if on { P.text } else { P.text_secondary }).child(sec.glyph()))
            .child(div().flex_1().min_w_0().truncate().text_size(px(13.0)).text_color(if on { P.text } else { P.secondary_text }).when(on, |d| d.font_weight(FontWeight::MEDIUM)).child(sec.title()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.close_inspector();
                this.open.retain(|o| !o.starts_with("menu:"));
                this.page = first;
                this.failed.clear();
                this.notes_cache = None; // relue à chaque visite (Alfred a pu noter entre-temps)
                this.medic = None; // états à jour
                cx.notify();
            }))
            .into_any_element()
    }

}

fn section_matches(sec: Section, q: &str) -> bool {
    q.is_empty() || sec.title().to_lowercase().contains(q) || sec.pages().iter().any(|p| matches_query(*p, q))
}

fn matches_query(p: Page, q: &str) -> bool {
    q.is_empty() || p.title().to_lowercase().contains(q) || p.keywords().contains(q)
}

// ------------------------------------------------------------------ éléments

impl SettingsWindow {
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().to_lowercase();
        let page = self.page;
        // micro fermé dès qu'on quitte la page Voix en plein enregistrement
        if page.section() != Section::Voice
            && let Some((c, _)) = &self.calib
            && c.read(cx).listening()
        {
            c.update(cx, |c, _| c.stop());
        }
        let sidebar = div()
            .w(px(220.0))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pt(px(52.0))
            .px(px(ds::S3))
            .bg(c_sidebar())
            .border_r(px(ds::HAIRLINE))
            .border_color(c_sep())
            .child(
                div().mb(px(10.0)).child(
                    Input::new(&self.search)
                        .prefix(div().text_size(px(12.0)).text_color(c_muted()).child("⌕"))
                        .suffix(div().px(px(5.0)).h(px(18.0)).flex().items_center().rounded(px(4.0)).border(px(1.0)).border_color(c_sep()).text_size(px(10.0)).text_color(c_faint()).child("⌘F")),
                ),
            )
            .children({
                let admin = self.admin;
                let current = page.section();
                Section::ALL
                    .into_iter()
                    .filter(|sec| sec.pages().iter().any(|p| p.allowed(admin)) && section_matches(*sec, &query))
                    .map(|sec| self.nav_item(sec, current, cx))
                    .collect::<Vec<_>>()
            });

        let page = if page.allowed(self.admin) { page } else { Page::General };
        let section = page.section();
        let pages: Vec<Page> = section.pages().iter().copied().filter(|p| p.allowed(self.admin)).collect();
        let mut groups = Vec::new();
        for p in pages {
            if p == Page::Phone && (self.svc_tab != 0 || self.scope_server) {
                continue;
            }
            let part = match p {
                Page::Home => self.home(cx),
                Page::General => self.general(window, cx),
                Page::Brain => self.brain(window, cx),
                Page::Mcp => self.mcp(window, cx),
                Page::Connectors => self.connectors(window, cx),
                Page::Voice => self.voice(window, cx),
                Page::Phone => self.phone(window, cx),
                Page::Memory => self.memory(cx),
                Page::Reminders => self.reminders_page(cx),
                Page::Privacy => {
                    // en haut, ce qui s'actionne : autorisations, apprentissage et apps exclues
                    let mut v = vec![self.permissions_group(cx)];
                    v.extend(self.learning_groups(window, cx));
                    v.extend(self.privacy(window, cx));
                    v
                }
                Page::Models => self.models(window, cx),
                Page::Map => self.map(cx),
                Page::Devices => self.devices_page(window, cx),
                Page::Medic => self.medic_page(cx),
                Page::Admin => {
                    let mut v = self.admin_page(window, cx);
                    if self.loaded {
                        v.extend(self.phone_server(window, cx));
                    }
                    v
                }
                Page::Account => self.account_page(window, cx),
                Page::Mail | Page::Advanced => Vec::new(),
            };
            let part = if self.loaded || matches!(p, Page::Devices | Page::Medic | Page::Home | Page::Admin | Page::Account) { part } else { vec![loading("Connexion au noyau…")] };
            // chaque groupe porte déjà son titre : pas de second en-tête de page
            groups.extend(part);
        }
        self.autosave_tick(cx);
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
        // reste à confirmer : l'adresse de mise à jour, un réglage invalide, des clés à retirer
        let url_pending = self.draft.general.update_url != self.settings.general.update_url;
        let invalid = self.dialog.is_none() && { let n = self.autosaved(); n != self.settings && n.validate().is_err() };
        let dirty = self.dialog.is_none() && (url_pending || invalid || !self.pending_deletes.is_empty());
        let needs_restart = self.needs_restart;
        let pending_text = if url_pending { "Nouvelle adresse de mise à jour : à confirmer." } else if invalid { "Réglage invalide : corrigez-le, il s'enregistrera tout seul." } else { "Clés à retirer du coffre." };
        // colonne centrée de 820 px au plus : rien ne déborde à 760 px de fenêtre, pas de vide à droite en plein écran
        let column = || div().w_full().max_w(px(820.0)).mx_auto().px(px(32.0));
        // trois zones : barre latérale, liste, inspecteur (368 px) ; sous 860 px, l'inspecteur prend la place de la liste
        let win_w = window.viewport_size().width / px(1.0);
        let narrow = win_w < if self.inspector_open() { NARROW_OPEN_W } else { NARROW_W };
        let scoped = matches!(section, Section::Services | Section::Mcp);
        let tabs = (section == Section::Services).then(|| self.service_tabs(cx));
        let scope = scoped.then(|| self.scope_switch(cx));
        let drawer = self.inspector(narrow, window, cx);
        let (drawer_full, drawer_side) = if narrow { (drawer, None) } else { (None, drawer) };
        let list_hidden = drawer_full.is_some();
        let content = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when_some(drawer_full, |d, dr| d.child(div().flex_1().min_h_0().pt(px(28.0)).child(dr)))
            .when(!list_hidden, |d| {
                d.child(
                    div().flex_none().pt(px(36.0)).when(tabs.is_none(), |d| d.pb(px(ds::S3))).child(
                        column()
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(div().flex_1().min_w_0().truncate().text_size(px(ds::TITLE.size)).line_height(px(ds::TITLE.line)).font_weight(FontWeight::SEMIBOLD).child(section.title()))
                                    .when(saved, |d| d.child(ds::components::toast("Enregistré", &P)))
                                    .when_some(scope, |d, s| d.child(s)),
                            )
                            .when_some(tabs, |d, t| d.child(div().border_b(px(1.0)).border_color(c_sep()).child(t))),
                    ),
                )
            })
            .when(!list_hidden, |d| d.child(
                div()
                    // une zone de défilement par section : chaque section s'ouvre en haut
                    .id(SharedString::from(format!("content-{}", section.title())))
                    .flex_1()
                    .min_w_0()
                    .overflow_y_scroll()
                    .child(column().flex().flex_col().gap(px(ds::S6)).pt(px(ds::S4)).pb(px(90.0)).children(groups)),
            ))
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
                                .child(div().flex_1().text_size(px(13.0)).child(pending_text))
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
                            d.child(div().flex_1().text_size(px(12.0)).text_color(c_muted()).child("Pris en compte au redémarrage du noyau."))
                                .child(small_button("restart", "Redémarrer le noyau", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.send(Request::RestartCore);
                                    this.needs_restart = false;
                                    this.toast = Some(("Le noyau redémarre ; reconnexion dans quelques secondes.".into(), false));
                                    cx.notify();
                                })))
                        }),
                )
            });

        if self.dialog.as_ref().is_some_and(|d| !self.dialog_exists(d)) {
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
            .on_key_down(cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                // ⌘F : la recherche des réglages
                if ev.keystroke.modifiers.platform && ev.keystroke.key == "f" {
                    let h = gpui_kit::Focusable::focus_handle(this.search.read(cx), cx);
                    window.focus(&h, cx);
                    cx.stop_propagation();
                }
            }))
            .child(sidebar)
            .child(content)
            .when_some(drawer_side, |d, dr| d.child(div().w(px(DRAWER_W)).flex_none().h_full().pt(px(28.0)).bg(c_sidebar()).border_l(px(1.0)).border_color(c_sep()).child(dr)))
    }
}

pub fn open(remote: Remote, events: UnboundedSender<HudEvent>, local: LocalChecks, cx: &mut App) -> Option<(AnyWindowHandle, Entity<SettingsWindow>)> {
    let bounds = Bounds::centered(None, size(px(960.0), px(680.0)), cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Réglages d'Akastan".into()), appears_transparent: true, traffic_light_position: Some(point(px(16.0), px(18.0))) }),
        window_min_size: Some(size(px(760.0), px(520.0))),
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
        Request::Capabilities => "caps",
        Request::Voices => "voices",
        Request::SsoProviders => "sso",
        _ => return None,
    })
}

/// « 2027-05-28 » → « 28/05/2027 ».
fn fr_date(iso: &str) -> String {
    let p: Vec<&str> = iso.split('-').collect();
    if p.len() == 3 { format!("{}/{}/{}", p[2], p[1], p[0]) } else { iso.to_string() }
}
