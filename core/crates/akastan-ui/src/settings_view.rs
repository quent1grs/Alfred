//! Fenêtre de réglages, dans l'esprit de Réglages Système de macOS : barre latérale avec recherche et icônes,
//! cartes groupées, libellé à gauche et contrôle à droite.
//!
//! Chaque modification est validée puis écrite aussitôt (`settings.toml`, écriture atomique) ; une valeur refusée
//! n'est pas enregistrée et le champ revient à la valeur précédente. Les secrets vont dans le trousseau et ne sont
//! jamais réaffichés.

use std::collections::HashMap;
use std::rc::Rc;

use akastan_core::hud::HudEvent;
use akastan_core::llm::SensitivePolicy;
use akastan_core::journal::Episode;
use akastan_core::notes::Note;
use akastan_core::secrets::{self, names};
use akastan_link::Remote;
use akastan_link::proto::{Check, DeviceInfo, Health, MedicReport, Request, Response};
use akastan_core::settings::{CalendarSource, McpAuth, McpServer, McpTransport, Provider, ProviderKind, SEARCH_PRESETS, SearchEngine, Settings, SttMode};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, ClickEvent, Context, ElementId, Entity, FontWeight,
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

// ------------------------------------------------------------------ pages

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    Account,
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
}

impl Page {
    /// Les sept pages visibles, pour tout le monde.
    const MAIN: [Page; 7] = [Page::General, Page::Account, Page::Voice, Page::Mail, Page::Phone, Page::Privacy, Page::Advanced];

    /// Pages techniques, rangées sous « Avancé » (montrées quand on y est, ou par la recherche).
    const ADVANCED: [Page; 10] = [Page::Home, Page::Reminders, Page::Memory, Page::Models, Page::Brain, Page::Connectors, Page::Mcp, Page::Map, Page::Medic, Page::Devices];

    fn is_advanced(self) -> bool {
        Self::ADVANCED.contains(&self)
    }

    /// Page demandée par son nom court (outil `reglages_ouvrir` d'Alfred).
    fn from_key(k: &str) -> Option<Page> {
        Some(match k {
            "profil" => Page::General,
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
            _ => return None,
        })
    }

    fn title(self) -> &'static str {
        match self {
            Page::Account => "Compte",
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
            Page::Models => "Modèles par besoin",
            Page::Map => "Connexions",
            Page::Devices => "Appareils et mises à jour",
            Page::Medic => "Alfred Medic",
        }
    }
    fn glyph(self) -> &'static str {
        match self {
            Page::Account => "◐",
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
            Page::Models => "◈",
            Page::Map => "◎",
            Page::Devices => "▭",
            Page::Medic => "✚",
        }
    }
    /// Couleur de la pastille, comme les icônes de Réglages Système.
    fn tint(self) -> Rgba {
        match self {
            Page::Account => c_accent(),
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
            Page::Models => rgb(0xac8e68),
            Page::Map => c_accent(),
            Page::Devices => rgb(0x8e8e93),
            Page::Medic => c_danger(),
        }
    }
    fn keywords(self) -> &'static str {
        match self {
            Page::Account => "compte akastan sauvegarde apple google e-mail connexion",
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
        }
    }
}

type Commit = Rc<dyn Fn(&mut SettingsWindow, String) -> Result<(), String>>;

#[path = "settings_pages.rs"]
mod pages;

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
    pair_code: Option<String>,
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
    /// Lignes d'Alfred Medic propres à cet appareil (micro, modèles, transcription).
    local: LocalChecks,
    /// Cartes de services dépliées, options avancées ouvertes, secrets en cours de remplacement.
    open: std::collections::HashSet<String>,
    /// Dernier enregistrement (« ✓ Enregistré » dans l'en-tête).
    saved_at: Option<std::time::Instant>,
    saved_timer: bool,
    /// Profil de l'accueil (formule, âge, compte, voix, e-mails, téléphone), gardé sur ce Mac.
    profile: crate::services::Profile,
    services: crate::services::Services,
    /// Opérations de service en cours (clé → libellé) et dernier message d'un service.
    svc_busy: std::collections::HashSet<String>,
    svc_msg: Option<(String, bool)>,
    /// Compte par e-mail : adresse à laquelle le code a été envoyé.
    code_sent_to: Option<String>,
    account_email: String,
    account_code: String,
    phone_input: String,
    /// Calibrage de la voix ouvert par « Recommencer ».
    calib: Option<Entity<crate::voice_calib::VoiceCalibration>>,
    _calib_sub: Option<Subscription>,
    aurora: Entity<crate::design::aurora::Aurora>,
    dark_applied: bool,
    _search_sub: Subscription,
    _pump: gpui_kit::Task<()>,
}

/// État des services de l'appareil, tenu par le client.
pub type LocalChecks = std::sync::Arc<std::sync::Mutex<Vec<Check>>>;

impl SettingsWindow {
    fn new(remote: Remote, events: UnboundedSender<HudEvent>, local: LocalChecks, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // une seule file vers le noyau : réponses appliquées à la fenêtre, erreurs affichées en bas
        let (outbox, mut rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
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
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher"));
        let sub = cx.subscribe_in(&search, window, |this: &mut Self, s, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                let q = s.read(cx).value().to_lowercase();
                if let Some(p) = Page::MAIN.into_iter().chain(Page::ADVANCED).find(|p| matches_query(*p, &q)) {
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
            page: Page::Home,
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
            local,
            open: Default::default(),
            saved_at: None,
            saved_timer: false,
            profile: crate::services::Profile::load(),
            services: crate::services::Services::mock(),
            svc_busy: Default::default(),
            svc_msg: None,
            code_sent_to: None,
            account_email: String::new(),
            account_code: String::new(),
            phone_input: String::new(),
            calib: None,
            _calib_sub: None,
            aurora: cx.new(crate::design::aurora::Aurora::new),
            dark_applied: false,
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
            Err(e) => {
                self.mcp_busy.clear();
                self.toast = Some((e, true));
            }
            Ok(Response::Done) | Ok(Response::MapKey { .. }) => {}
            Ok(Response::Settings { settings, secrets }) => {
                self.draft = (*settings).clone();
                self.pending_secrets.clear();
                self.pending_deletes.clear();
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
            Ok(Response::PairCode { code, .. }) => self.pair_code = Some(code),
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

    /// Relit les réglages (Alfred a pu en changer) et va sur la page demandée.
    pub fn goto(&mut self, page: &str, focus: &str) {
        self.send(Request::Settings); // les champs reprendront les valeurs relues
        if let Some(p) = Page::from_key(page) {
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

    /// Authentification d'un serveur MCP établie : enregistrée tout de suite avec le serveur tel qu'il est saisi.
    fn set_mcp_auth(&mut self, name: &str, auth: McpAuth) {
        let Some(srv) = self.draft.mcp.iter_mut().find(|m| m.name == name) else { return };
        srv.auth = auth;
        let srv = srv.clone();
        self.save_part(
            move |s| match s.mcp.iter_mut().find(|m| m.name == srv.name) {
                Some(x) => *x = srv.clone(),
                None => s.mcp.push(srv.clone()),
            },
            &[],
            &[],
        );
    }

    /// Connexion OAuth : écoute le retour du navigateur sur cet appareil, puis ouvre la page de connexion.
    fn mcp_login(&mut self, name: String, url: String) {
        let listener = match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(l) => l,
            Err(e) => {
                self.toast = Some((format!("retour de connexion impossible : {e}"), true));
                return;
            }
        };
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let outbox = self.outbox.clone();
        let n = name.clone();
        // une seule écoute par serveur : relancer « Se connecter… » arrête la précédente (son port est abandonné)
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Some(old) = self.mcp_listeners.insert(name.clone(), stop.clone()) {
            old.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
            while std::time::Instant::now() < deadline && !stop.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        use std::io::{Read, Write};
                        let _ = sock.set_nonblocking(false);
                        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                        let mut buf = [0u8; 4096];
                        let len = sock.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..len]);
                        let path = req.split_whitespace().nth(1).unwrap_or_default().to_string();
                        if !path.starts_with("/callback") {
                            let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                            continue;
                        }
                        let q: HashMap<String, String> = url::Url::parse(&format!("http://127.0.0.1{path}")).map(|u| u.query_pairs().into_owned().collect()).unwrap_or_default();
                        let ok = q.contains_key("code") && q.contains_key("state");
                        let page = if ok { "Connexion réussie : vous pouvez fermer cette page et revenir à Akastan." } else { "Connexion refusée ou annulée." };
                        let body = format!("<!doctype html><meta charset=utf-8><title>Akastan</title><body style=\"font:16px system-ui;background:#1e1e1f;color:#f2f2f4;display:grid;place-items:center;height:90vh\">{page}</body>");
                        let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
                        if ok {
                            let _ = outbox.send(Request::McpOauthFinish { name: n.clone(), state: q["state"].clone(), code: q["code"].clone(), iss: q.get("iss").cloned() });
                        }
                        return;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(std::time::Duration::from_millis(200)),
                    Err(_) => return,
                }
            }
        });
        self.mcp_busy.insert(name.clone());
        self.send(Request::McpOauthStart { name, url, port });
    }

    /// Outils d'un serveur : un interrupteur « sans validation » chacun (enregistré aussitôt).
    fn mcp_tool_rows(&mut self, m: &McpServer, cx: &mut Context<Self>) -> Option<AnyElement> {
        let saved = self.settings.mcp.iter().any(|x| x.name == m.name);
        let ready = !matches!((&m.transport, &m.auth), (McpTransport::Http { .. }, McpAuth::Auto));
        let Some(tools) = self.mcp_tools.get(&m.name).cloned() else {
            let ask = format!("tools:{}", m.name);
            if saved && ready && m.enabled && !self.mcp_busy.contains(&ask) && self.mcp_tools_asked.insert(m.name.clone()) {
                self.mcp_busy.insert(ask);
                self.send(Request::McpTools { name: m.name.clone() });
            }
            return None;
        };
        let name = m.name.clone();
        let mut rows = Vec::new();
        let ro: Vec<String> = tools.iter().filter(|t| t.read_only).map(|t| t.name.clone()).collect();
        if !ro.is_empty() {
            let n = name.clone();
            rows.push(row(
                "Outils en lecture seule",
                "Déclarés comme tels par le serveur : les autoriser sans validation.",
                small_button(SharedString::from(format!("ro-{name}")), "Autoriser", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let ro = ro.clone();
                    this.set_mcp_autonomous(&n, move |list| {
                        for t in &ro {
                            if !list.contains(t) {
                                list.push(t.clone());
                            }
                        }
                    });
                    cx.notify();
                })),
            ));
        }
        for (k, t) in tools.iter().enumerate() {
            let on = m.autonomous_tools.contains(&t.name);
            let (n, tn) = (name.clone(), t.name.clone());
            let caption = format!("{}{}", if t.read_only { "Lecture seule. " } else { "" }, t.description);
            rows.push(row(
                &t.name,
                &caption,
                div().flex().items_center().gap(px(8.0)).child(div().text_size(px(11.0)).text_color(c_muted()).child(if on { "sans validation" } else { "avec votre accord" })).child(toggle(SharedString::from(format!("tool-{name}-{k}")), on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let tn = tn.clone();
                    this.set_mcp_autonomous(&n, move |list| {
                        if on {
                            list.retain(|x| *x != tn);
                        } else if !list.contains(&tn) {
                            list.push(tn.clone());
                        }
                    });
                    cx.notify();
                }))),
            ));
        }
        Some(group(Some("Outils"), rows, Some("Un outil « avec votre accord » est préparé par Alfred puis attend votre feu vert.")))
    }

    /// Change la liste des outils autonomes d'un serveur et l'enregistre tout de suite.
    fn set_mcp_autonomous(&mut self, name: &str, f: impl Fn(&mut Vec<String>) + 'static) {
        if let Some(m) = self.draft.mcp.iter_mut().find(|m| m.name == name) {
            f(&mut m.autonomous_tools);
        }
        let n = name.to_string();
        self.save_part(
            move |s| {
                if let Some(m) = s.mcp.iter_mut().find(|m| m.name == n) {
                    f(&mut m.autonomous_tools);
                }
            },
            &[],
            &[],
        );
        self.fields.retain(|k, _| !k.ends_with(":auto"));
    }

    /// Rangée « Connexion » d'un serveur distant : détectée d'après l'adresse, puis une clé ou « Se connecter ».
    fn mcp_auth_row(&mut self, m: &McpServer, url: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let name = m.name.clone();
        let busy = self.mcp_busy.contains(&name);
        let complete = url.starts_with("https://") && url.len() > 12 || url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
        let b = |id: &str| SharedString::from(format!("{id}-{name}"));
        let signout = |this: &mut Self, name: &str| {
            this.send(Request::McpSignOut { name: name.to_string() });
            this.mcp_detect.remove(name);
            this.set_mcp_auth(name, McpAuth::Auto);
        };
        let control: AnyElement = match &m.auth {
            McpAuth::Oauth => {
                let n = name.clone();
                div().flex().items_center().gap(px(8.0)).child(pill("✓ Connecté (compte)", c_success())).child(small_button(b("mcp-out"), "Se déconnecter", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    signout(this, &n);
                    cx.notify();
                }))).into_any_element()
            }
            McpAuth::Key { .. } if !self.secrets.contains(&format!("mcp:{name}:__key")) => {
                // réglée sur une clé, mais aucune clé dans le coffre (serveur renommé, clé effacée) : la redemander
                let n = name.clone();
                let commit: Commit = Rc::new(move |this, v| {
                    this.mcp_keys.insert(n.clone(), v.trim().to_string());
                    Ok(())
                });
                let input = self.input(&format!("mcpkey:{name}"), "", "Clé manquante : la coller ici", true, commit, window, cx);
                let (n, u) = (name.clone(), url.to_string());
                div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(small_button(b("mcp-key"), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(k) = this.mcp_keys.get(&n).cloned().filter(|k| !k.is_empty()) {
                        this.mcp_busy.insert(n.clone());
                        this.send(Request::McpSetKey { name: n.clone(), url: u.clone(), key: k });
                    }
                    cx.notify();
                }))).into_any_element()
            }
            McpAuth::Key { .. } => {
                let n = name.clone();
                div().flex().items_center().gap(px(8.0)).child(pill("✓ Clé enregistrée", c_success())).child(small_button(b("mcp-out"), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    signout(this, &n);
                    cx.notify();
                }))).into_any_element()
            }
            McpAuth::None => pill("Aucune nécessaire", c_success()),
            McpAuth::Auto if busy => pill("Vérification…", rgb(0x8e8e93)),
            McpAuth::Auto => match self.mcp_detect.get(&name).map(|d| d.0.clone()).as_deref() {
                Some("oauth") => {
                    // connexion par le navigateur, ou une clé d'accès du service (jeton d'API)
                    let (n, u) = (name.clone(), url.to_string());
                    let login = small_button(b("mcp-login"), "Se connecter…", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mcp_login(n.clone(), u.clone());
                        cx.notify();
                    }));
                    let n = name.clone();
                    let commit: Commit = Rc::new(move |this, v| {
                        this.mcp_keys.insert(n.clone(), v.trim().to_string());
                        Ok(())
                    });
                    let input = self.input(&format!("mcpkey:{name}"), "", "ou coller une clé", true, commit, window, cx);
                    let (n, u) = (name.clone(), url.to_string());
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(login)
                        .child(div().w(px(170.0)).child(input))
                        .child(small_button(b("mcp-key"), "Enregistrer", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(k) = this.mcp_keys.get(&n).cloned().filter(|k| !k.is_empty()) {
                                this.mcp_busy.insert(n.clone());
                                this.send(Request::McpSetKey { name: n.clone(), url: u.clone(), key: k });
                            }
                            cx.notify();
                        })))
                        .into_any_element()
                }
                Some("key") => {
                    let n = name.clone();
                    let commit: Commit = Rc::new(move |this, v| {
                        this.mcp_keys.insert(n.clone(), v.trim().to_string());
                        Ok(())
                    });
                    let input = self.input(&format!("mcpkey:{name}"), "", "Coller la clé ici", true, commit, window, cx);
                    let (n, u) = (name.clone(), url.to_string());
                    div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(small_button(b("mcp-key"), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(k) = this.mcp_keys.get(&n).cloned().filter(|k| !k.is_empty()) {
                            this.mcp_busy.insert(n.clone());
                            this.send(Request::McpSetKey { name: n.clone(), url: u.clone(), key: k });
                        }
                        cx.notify();
                    }))).into_any_element()
                }
                _ if complete => {
                    // détection lancée d'elle-même dès que l'adresse est complète
                    self.mcp_busy.insert(name.clone());
                    self.send(Request::McpDetect { name: name.clone(), url: url.to_string() });
                    pill("Vérification…", rgb(0x8e8e93))
                }
                _ => pill("Adresse d'abord", rgb(0x8e8e93)),
            },
        };
        let caption = match &m.auth {
            McpAuth::Oauth => "Jetons dans le coffre du noyau, renouvelés seuls.".to_string(),
            McpAuth::Key { header, prefix } => format!("Envoyée en {header}{}.", if prefix.is_empty() { String::new() } else { format!(" ({})", prefix.trim()) }),
            McpAuth::None => "Le serveur répond sans authentification.".into(),
            McpAuth::Auto => self.mcp_detect.get(&name).map(|d| d.1.clone()).unwrap_or_else(|| "Détectée d'après l'adresse.".into()),
        };
        let redetect = {
            let n = name.clone();
            small_button(b("mcp-redetect"), "↻", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mcp_detect.remove(&n);
                this.mcp_busy.remove(&n);
                cx.notify();
            }))
        };
        row("Connexion", &caption, div().flex().items_center().gap(px(6.0)).child(control).when(matches!(m.auth, McpAuth::Auto) && !busy, |d| d.child(redetect)))
    }

    /// Anciennes clés Staan / Brave vues comme des moteurs (tant qu'aucun moteur n'est enregistré).
    fn legacy_engines(&self) -> Vec<SearchEngine> {
        ["staan", "brave"].into_iter().map(SearchEngine::preset).filter(|e| self.secrets.contains(&e.key_name())).collect()
    }

    /// Moteur `id` enregistré tel qu'il est dans le brouillon (ou retiré s'il n'y est plus), dans l'ordre du
    /// brouillon ; les autres moteurs gardent leur version enregistrée.
    fn save_engine(&mut self, id: &str, deletes: &[String]) {
        let order: Vec<String> = self.draft.search.engines.iter().map(|e| e.id.clone()).collect();
        let eng = self.draft.search.engines.iter().find(|e| e.id == id).cloned();
        let legacy = self.legacy_engines();
        let key: Vec<String> = eng.iter().map(|e| e.key_name()).collect();
        self.save_part(
            move |s| {
                if s.search.engines.is_empty() {
                    s.search.engines = legacy.clone();
                }
                let saved = s.search.engines.clone();
                s.search.engines = order.iter().filter_map(|i| if eng.as_ref().is_some_and(|e| &e.id == i) { eng.clone() } else { saved.iter().find(|x| &x.id == i).cloned() }).collect();
            },
            &key,
            deletes,
        );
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

    /// « ✓ Enregistrée » / « Configuré » : ce qui manque à un service intégré.
    fn service_configured(&self, id: &str) -> bool {
        let s = &self.draft;
        let has = |n: &str| self.secrets.contains(n) || self.pending_secrets.contains_key(n);
        match id {
            "gmail" => !s.mail.gmail_address.is_empty() && has(names::GMAIL_APP_PASSWORD),
            "agenda" => s.calendar.source == CalendarSource::Mac || has(names::CALENDAR_ICS_URL) || self.medic.as_ref().is_some_and(|m| m.checks.iter().any(|c| c.group == "connecteurs" && c.name == "Agenda")),
            "banque" => (has(names::GOCARDLESS_SECRET_ID) && has(names::GOCARDLESS_SECRET_KEY) && !s.bank.account_ids.is_empty()) || (!s.bank.enablebanking_app_id.is_empty() && has(names::ENABLEBANKING_KEY)),
            "internet" => self.engines_view().iter().any(|e| e.enabled && (!e.needs_key || has(&e.key_name()))),
            "marches" => !s.markets.watchlist.is_empty(),
            "github" => has(names::GITHUB_TOKEN),
            "cartes" => true, // serveurs publics sans clé ; Navitia en plus
            "petkit" => has(names::PETKIT_EMAIL) && has(names::PETKIT_PASSWORD),
            _ => false,
        }
    }

    /// Banques Enable Banking : celles reliées (fin de l'accès), et en relier ou renouveler une.
    fn bank_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.bank_links.is_none() {
            self.bank_links = Some(Vec::new());
            self.fetch(Request::BankLinks);
        }
        let mut rows: Vec<AnyElement> = self
            .bank_links
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|b| row(&b.bank, &format!("{} compte{} · accès jusqu'au {}", b.accounts, if b.accounts > 1 { "s" } else { "" }, fr_date(&b.until)), div()))
            .collect();
        let commit: Commit = Rc::new(|this, v| {
            this.bank_name = v.trim().to_string();
            Ok(())
        });
        let input = self.input("bank-name", "", "Revolut, Société Générale…", false, commit, window, cx);
        let link = small_button("bank-link", "Relier…", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            if !this.bank_name.is_empty() {
                this.send(Request::BankLink { bank: this.bank_name.clone(), country: "FR".into() });
            }
            cx.notify();
        }));
        rows.push(row("Relier ou renouveler une banque", "Son nom tel qu'Enable Banking le connaît ; l'accord s'ouvre dans le navigateur.", div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(link)));
        if let Some(bank) = self.bank_waiting.clone() {
            let commit: Commit = Rc::new(|this, v| {
                this.bank_return = v.trim().to_string();
                Ok(())
            });
            let input = self.input("bank-return", "", "https://localhost/akastan?…", true, commit, window, cx);
            let done = small_button("bank-code", "Valider", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if !this.bank_return.is_empty() {
                    this.send(Request::BankCode { url: this.bank_return.clone() });
                    this.bank_waiting = None;
                    this.bank_links = None; // relue après l'enregistrement
                }
                cx.notify();
            }));
            rows.push(row(&format!("Adresse de retour ({bank})"), "À la fin, la page « localhost » ne s'affiche pas : copiez son adresse ici.", div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(done)));
        }
        rows.push(self.stepper_row("treso", "Seuil de trésorerie", "Alfred vous prévient en dessous.", self.draft.finance.treasury_threshold, 0.0, 100_000.0, 50.0, " €", |s, v| s.finance.treasury_threshold = v, cx));
        rows.push(self.stepper_row("horizon", "Horizon", "Jours de projection.", self.draft.finance.horizon_days as f64, 1.0, 60.0, 1.0, " j", |s, v| s.finance.horizon_days = v as u32, cx));
        rows
    }

    /// Champs d'un service intégré (dans sa fenêtre de configuration).
    fn service_rows(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> (Vec<AnyElement>, Option<&'static str>) {
        let s = self.draft.clone();
        match id {
            "gmail" => (vec![
                self.text_row("gmail", "Adresse Gmail", "Courrier reçu en temps réel.", s.mail.gmail_address.clone(), |s, v| s.mail.gmail_address = v, window, cx),
                self.secret_row(names::GMAIL_APP_PASSWORD.into(), "Mot de passe d'application", window, cx),
            ], Some("Mot de passe d'application : myaccount.google.com › Sécurité › Mots de passe des applications (validation en deux étapes requise).")),
            "agenda" => {
                let cal = match s.calendar.source {
                    CalendarSource::Auto => "auto",
                    CalendarSource::Mac => "mac",
                    CalendarSource::Ics => "ics",
                };
                (vec![
                    self.segmented_row("cal", "Source", "« Mac » lit tous les agendas configurés sur le Mac du noyau (iCloud, Google…).", &[("auto", "Automatique"), ("mac", "Mac"), ("ics", "iCal")], cal, |s, v| {
                        s.calendar.source = match v {
                            "mac" => CalendarSource::Mac,
                            "ics" => CalendarSource::Ics,
                            _ => CalendarSource::Auto,
                        }
                    }, cx),
                    self.secret_row(names::CALENDAR_ICS_URL.into(), "Adresse iCal secrète", window, cx),
                ], Some("L'adresse iCal secrète se trouve dans les réglages de partage de votre agenda."))
            }
            "banque" if !s.bank.enablebanking_app_id.is_empty() => (self.bank_rows(window, cx), Some("Accès en lecture seule à vos comptes (Enable Banking, DSP2). Chaque banque donne son accord pour 180 jours environ ; renouvelez-le ici.")),
            "banque" => (vec![
                self.secret_row(names::GOCARDLESS_SECRET_ID.into(), "Identifiant GoCardless", window, cx),
                self.secret_row(names::GOCARDLESS_SECRET_KEY.into(), "Clé GoCardless", window, cx),
                self.text_row("bank-acc", "Comptes", "Identifiants de comptes GoCardless, séparés par des virgules (obtenus en reliant la banque).", s.bank.account_ids.join(", "), |s, v| s.bank.account_ids = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(), window, cx),
                self.stepper_row("treso", "Seuil de trésorerie", "Alfred vous prévient en dessous.", s.finance.treasury_threshold, 0.0, 100_000.0, 50.0, " €", |s, v| s.finance.treasury_threshold = v, cx),
                self.stepper_row("horizon", "Horizon", "Jours de projection.", s.finance.horizon_days as f64, 1.0, 60.0, 1.0, " j", |s, v| s.finance.horizon_days = v as u32, cx),
            ], Some("Accès en lecture seule à vos comptes (GoCardless Bank Account Data).")),
            "internet" => (self.engine_rows(window, cx), Some("Moteurs essayés de haut en bas : si l'un échoue, le suivant prend le relais. Ce qui vient du web demande votre accord avant toute action. La lecture de pages marche sans moteur.")),
            "marches" => (vec![
                self.text_row("watch", "Valeurs suivies", "Symboles séparés par des virgules : AIR.PA, ^FCHI, EURUSD=X, BTC-EUR…", s.markets.watchlist.join(", "), |s, v| s.markets.watchlist = v.split(',').map(|x| x.trim().to_uppercase()).filter(|x| !x.is_empty()).collect(), window, cx),
                self.stepper_row("mkt-alert", "Alerte de variation", "Une valeur qui bouge plus que cela dans la journée remonte au Vigile.", s.markets.alert_pct, 1.0, 50.0, 0.5, " %", |s, v| s.markets.alert_pct = v, cx),
            ], Some("Yahoo Finance (API publique non officielle, sans clé) ; seuls les symboles partent.")),
            "cartes" => (vec![
                self.secret_row(names::NAVITIA_API_KEY.into(), "Clé Navitia (transports en commun)", window, cx),
                self.secret_row(names::MAPTILER_KEY.into(), "Clé MapTiler (carte sombre)", window, cx),
                self.text_row("maps-contact", "Contact pour Nominatim", "Adresse e-mail envoyée avec chaque recherche d'adresse, comme le demande la charte d'OpenStreetMap (facultatif).", s.maps.contact.clone(), |s, v| s.maps.contact = v.trim().to_string(), window, cx),
                self.text_row("maps-nominatim", "Serveur d'adresses (Nominatim)", "", s.maps.nominatim_url.clone(), |s, v| s.maps.nominatim_url = v.trim().to_string(), window, cx),
                self.text_row("maps-osrm", "Serveur d'itinéraires (OSRM)", "{profil} devient car, bike ou foot.", s.maps.osrm_url.clone(), |s, v| s.maps.osrm_url = v.trim().to_string(), window, cx),
                self.text_row("maps-overpass", "Serveur de lieux (Overpass)", "", s.maps.overpass_url.clone(), |s, v| s.maps.overpass_url = v.trim().to_string(), window, cx),
            ], Some("OpenStreetMap fonctionne sans clé. Avec une clé MapTiler (cloud.maptiler.com), les cartes du HUD passent en sombre ; MapTiler voit alors la zone affichée. Clé Navitia gratuite sur navitia.io (SNCF, TCL et la plupart des réseaux). Seules les adresses demandées partent.")),
            "petkit" => (vec![
                self.secret_row(names::PETKIT_EMAIL.into(), "E-mail du compte PetKit", window, cx),
                self.secret_row(names::PETKIT_PASSWORD.into(), "Mot de passe PetKit", window, cx),
            ], Some("Conseil : créez un compte PetKit pour Alfred et partagez-lui la litière depuis l'application (Partage familial) ; se connecter avec votre compte principal peut déconnecter votre téléphone. Le mot de passe part haché, en HTTPS, vers le serveur européen de PetKit.")),
            "github" => (vec![
                self.text_row("ghlogin", "Identifiant", "", s.github.login.clone(), |s, v| s.github.login = v, window, cx),
                self.secret_row(names::GITHUB_TOKEN.into(), "Jeton d'accès", window, cx),
            ], Some("Jeton à créer sur github.com › Settings › Developer settings (droits : notifications, repo en lecture).")),
            _ => (Vec::new(), None),
        }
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

    /// Champ texte (créé une fois, gardé ensuite). Validé à la sortie du champ ou avec Entrée.
    #[allow(clippy::too_many_arguments)]
    fn input(&mut self, key: &str, value: &str, placeholder: &str, masked: bool, commit: Commit, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.fields.contains_key(key) {
            let (v, p) = (value.to_string(), placeholder.to_string());
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(p).masked(masked).default_value(v));
            let k = key.to_string();
            let sub = cx.subscribe_in(&state, window, move |this: &mut Self, s, ev: &InputEvent, window, cx| {
                if !matches!(ev, InputEvent::Change | InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    return;
                }
                let Some(f) = this.fields.get(&k) else { return };
                let commit = f.commit.clone();
                let text = s.read(cx).value().to_string();
                // le brouillon suit la saisie ; rien ne part avant « Enregistrer »
                let _ = commit(this, text);
                let _ = (masked, &window);
                cx.notify();
            });
            self.fields.insert(key.into(), Field { state, commit, _sub: sub });
        } else if let Some(f) = self.fields.get_mut(key) {
            f.commit = commit; // la fermeture peut viser un autre index après un retrait
        }
        Input::new(&self.fields[key].state).appearance(true).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn text_row(&mut self, key: &str, title: &str, caption: &str, value: String, write: fn(&mut Settings, String), window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let commit: Commit = Rc::new(move |this, v| this.edit(|s| write(s, v.trim().to_string())));
        let input = self.input(key, &value, "", false, commit, window, cx);
        row(title, caption, div().w(px(260.0)).child(input))
    }

    /// Clé ou mot de passe : « ✓ Enregistrée » avec Remplacer / Retirer ; le champ n'apparaît que pour saisir.
    fn secret_row(&mut self, name: String, title: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let present = self.secrets.contains(&name) && !self.pending_deletes.contains(&name);
        let replacing = self.open.contains(&format!("replace:{name}"));
        let staged = self.pending_secrets.contains_key(&name);
        if self.pending_deletes.contains(&name) {
            let undo = name.clone();
            return row(
                title,
                "Sera retirée à l'enregistrement.",
                div().flex().items_center().gap(px(8.0)).child(pill("À retirer", c_warning())).child(small_button(SharedString::from(format!("undo-{name}")), "Garder", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pending_deletes.remove(&undo);
                    cx.notify();
                }))),
            );
        }
        if present && !replacing && !staged {
            let (r, d) = (name.clone(), name.clone());
            return row(
                title,
                "Dans le coffre du noyau, jamais réaffichée.",
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(pill("✓ Enregistrée", c_success()))
                    .child(small_button(SharedString::from(format!("rep-{name}")), "Remplacer", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open.insert(format!("replace:{r}"));
                        cx.notify();
                    })))
                    .child(small_button(SharedString::from(format!("clr-{name}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_part(|_| {}, &[], std::slice::from_ref(&d));
                        cx.notify();
                    }))),
            );
        }
        let n = name.clone();
        let commit: Commit = Rc::new(move |this, v| this.set_secret(&n, &v));
        let input = self.input(&format!("secret:{name}"), "", "Coller ici", true, commit, window, cx);
        let cancel = name.clone();
        row(
            title,
            if staged { "Cliquez sur Enregistrer : elle part au coffre du noyau." } else { "Envoyée au coffre du noyau, jamais réaffichée." },
            div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).when(staged, |d| {
                let n = name.clone();
                d.child(small_button(SharedString::from(format!("save-{name}")), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.save_part(|_| {}, std::slice::from_ref(&n), &[]);
                    cx.notify();
                })))
            }).when(replacing, |d| {
                d.child(small_button(SharedString::from(format!("cancel-{name}")), "Annuler", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open.remove(&format!("replace:{cancel}"));
                    this.pending_secrets.remove(&cancel);
                    this.fields.remove(&format!("secret:{cancel}"));
                    cx.notify();
                })))
            }),
        )
    }

    /// Options avancées repliées (divulgation progressive).
    fn advanced(&mut self, id: &str, rows: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("adv:{id}");
        let opened = self.open.contains(&key);
        let k = key.clone();
        let head = div()
            .id(SharedString::from(key))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(4.0))
            .text_size(px(12.0))
            .text_color(c_muted())
            .cursor_pointer()
            .hover(|d| d.text_color(c_text()))
            .child(if opened { "▾ Options avancées" } else { "▸ Options avancées" })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.open.remove(&k) {
                    this.open.insert(k.clone());
                }
                cx.notify();
            }));
        div().flex().flex_col().gap(px(6.0)).child(head).when(opened, |d| d.child(group(None, rows, None))).into_any_element()
    }

    /// État d'un service d'après Alfred Medic (sinon d'après sa configuration).
    /// « Connecté » seulement après un vrai échange réussi ; configuré mais pas encore joint : « Prêt ».
    fn service_state(&self, medic_name: &str, configured: bool) -> (&'static str, Rgba, String) {
        if !configured {
            return ("À configurer", rgb(0x8e8e93), String::new());
        }
        if let Some(c) = self.medic.as_ref().and_then(|m| m.checks.iter().find(|c| c.group == "connecteurs" && c.name == medic_name)) {
            return match c.health {
                Health::Ok if c.latency_ms.is_none() => ("Prêt", rgb(0x64d2ff), c.detail.clone()),
                Health::Ok => ("Connecté", c_success(), c.detail.clone()),
                Health::Warn => ("À vérifier", c_warning(), c.detail.clone()),
                Health::Down => ("Erreur", c_danger(), c.detail.clone()),
                Health::Off => ("Désactivé", rgb(0x8e8e93), c.detail.clone()),
            };
        }
        ("Configuré", rgb(0x64d2ff), String::new())
    }

    /// Moteurs affichés : ceux des réglages, sinon les anciennes clés Staan / Brave.
    fn engines_view(&self) -> Vec<SearchEngine> {
        if !self.draft.search.engines.is_empty() {
            return self.draft.search.engines.clone();
        }
        let has = |n: &str| self.secrets.contains(n) || self.pending_secrets.contains_key(n);
        ["staan", "brave"].into_iter().map(SearchEngine::preset).filter(|e| has(&e.key_name())).collect()
    }

    /// Liste des moteurs de recherche : ordre, activation, clé, description de l'API ; ajout depuis un modèle.
    fn engine_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let engines = self.draft.search.engines.clone();
        let n = engines.len();
        let mut out = Vec::new();
        if engines.is_empty() {
            out.push(div().px(px(14.0)).py(px(14.0)).text_size(px(12.0)).text_color(c_muted()).child("Aucun moteur : Alfred lit les pages qu'on lui donne mais ne cherche pas. Ajoutez-en un ci-dessous.").into_any_element());
        }
        for (i, e) in engines.iter().enumerate() {
            let enabled = e.enabled;
            let help = SEARCH_PRESETS.iter().find(|p| p.0 == e.id.split('-').next().unwrap_or_default()).map_or("", |p| p.2);
            let saved = { let l = if self.settings.search.engines.is_empty() { self.legacy_engines() } else { self.settings.search.engines.clone() }; l.into_iter().find(|x| x.id == e.id) };
            let changed = saved.as_ref() != Some(e) || self.pending_secrets.contains_key(&e.key_name());
            let eid = e.id.clone();
            let head = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(14.0))
                .py(px(10.0))
                .child(div().text_size(px(12.0)).text_color(c_muted()).child(format!("{}.", i + 1)))
                .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).truncate().child(e.label.clone())).child(div().text_size(px(11.0)).text_color(c_muted()).child(help.to_string())))
                .child({
                    let id = eid.clone();
                    let known = saved.is_some();
                    toggle(SharedString::from(format!("eng-on-{i}")), enabled).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let _ = this.edit(|s| if let Some(e) = s.search.engines.get_mut(i) { e.enabled = !enabled });
                        if known {
                            // activer / couper : enregistré tout de suite
                            let (id, legacy) = (id.clone(), this.legacy_engines());
                            this.save_part(move |s| {
                                if s.search.engines.is_empty() {
                                    s.search.engines = legacy.clone();
                                }
                                if let Some(e) = s.search.engines.iter_mut().find(|e| e.id == id) {
                                    e.enabled = !enabled;
                                }
                            }, &[], &[]);
                        }
                        cx.notify();
                    }))
                })
                .when(i > 0, |d| {
                    d.child(small_button(SharedString::from(format!("eng-up-{i}")), "↑", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let _ = this.edit(|s| s.search.engines.swap(i, i - 1));
                        this.save_engine("", &[]); // l'ordre seul
                        this.fields.retain(|k, _| !k.starts_with("eng:"));
                        cx.notify();
                    })))
                })
                .when(i + 1 < n, |d| {
                    d.child(small_button(SharedString::from(format!("eng-down-{i}")), "↓", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let _ = this.edit(|s| s.search.engines.swap(i, i + 1));
                        this.save_engine("", &[]);
                        this.fields.retain(|k, _| !k.starts_with("eng:"));
                        cx.notify();
                    })))
                })
                .child(if changed {
                    let id = eid.clone();
                    small_button(SharedString::from(format!("eng-save-{i}")), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_engine(&id, &[]);
                        cx.notify();
                    })).into_any_element()
                } else {
                    pill("✓ Enregistré", c_success())
                })
                .child({
                    let id = eid.clone();
                    small_button(SharedString::from(format!("eng-rm-{i}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let key = this.draft.search.engines.iter().find(|e| e.id == id).map(|e| e.key_name());
                        let _ = this.edit(|s| s.search.engines.retain(|e| e.id != id));
                        this.save_engine(&id, key.as_slice());
                        this.fields.retain(|k, _| !k.starts_with("eng:"));
                        cx.notify();
                    }))
                })
                .into_any_element();
            let mut rows = vec![head];
            let custom = e.id.starts_with("moteur") || e.id.starts_with("custom");
            if custom || e.id.starts_with("searxng") || e.id.starts_with("google") {
                rows.push(self.engine_field(i, "url", "Adresse", "HTTPS ; {q} = la requête, {key} = la clé.", &e.url, |e, v| e.url = v, window, cx));
            }
            if e.needs_key {
                rows.push(self.secret_row(e.key_name(), "Clé", window, cx));
            }
            let mut adv = vec![
                self.engine_field(i, "label", "Nom", "", &e.label, |e, v| e.label = v, window, cx),
                self.engine_field(i, "method", "Méthode", "GET ou POST.", &e.method, |e, v| e.method = v.to_uppercase(), window, cx),
                self.engine_field(i, "body", "Corps (POST)", "JSON avec {q}.", &e.body, |e, v| e.body = v, window, cx),
                self.engine_field(i, "auth", "En-tête de la clé", "Exemple : Authorization (vide : clé dans l'adresse ou aucune).", &e.auth_header, |e, v| e.auth_header = v, window, cx),
                self.engine_field(i, "authv", "Valeur de l'en-tête", "Exemple : Bearer {key}.", &e.auth_value, |e, v| e.auth_value = v, window, cx),
                self.engine_field(i, "results", "Liste des résultats", "Chemin dans la réponse JSON : web.results, items, organic…", &e.results, |e, v| e.results = v, window, cx),
                self.engine_field(i, "title", "Titre", "Champ de chaque résultat.", &e.title, |e, v| e.title = v, window, cx),
                self.engine_field(i, "link", "Adresse du résultat", "url, link…", &e.link, |e, v| e.link = v, window, cx),
                self.engine_field(i, "snippet", "Extrait", "snippet, content… (a+b pour plusieurs).", &e.snippet, |e, v| e.snippet = v, window, cx),
                self.engine_field(i, "image", "Image", "Facultatif : thumbnail.src…", &e.image, |e, v| e.image = v, window, cx),
            ];
            if !custom && !e.id.starts_with("searxng") && !e.id.starts_with("google") {
                adv.insert(1, self.engine_field(i, "url", "Adresse", "HTTPS ; {q} = la requête, {key} = la clé.", &e.url, |e, v| e.url = v, window, cx));
            }
            let needs = e.needs_key;
            adv.push(row(
                "Demande une clé",
                "La clé va dans le coffre du noyau et ne part que vers ce moteur.",
                toggle(SharedString::from(format!("eng-key-{i}")), needs).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| if let Some(e) = s.search.engines.get_mut(i) { e.needs_key = !needs });
                    cx.notify();
                })),
            ));
            if custom {
                rows.extend(adv);
            } else {
                rows.push(self.advanced(&format!("eng-{i}-{}", e.id), adv, cx));
            }
            out.push(div().flex().flex_col().children(rows).into_any_element());
        }
        let mut add = div().flex().flex_wrap().gap(px(6.0)).px(px(14.0)).py(px(12.0)).child(div().w_full().text_size(px(12.0)).text_color(c_muted()).child("Ajouter un moteur :"));
        for (kind, label, _) in SEARCH_PRESETS {
            add = add.child(small_button(SharedString::from(format!("eng-add-{kind}")), label, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let mut e = SearchEngine::preset(kind);
                let base = e.id.clone();
                let mut k = 2;
                while this.draft.search.engines.iter().any(|x| x.id == e.id) {
                    e.id = format!("{base}-{k}");
                    k += 1;
                }
                let _ = this.edit(|s| s.search.engines.push(e));
                cx.notify();
            })));
        }
        out.push(add.into_any_element());
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn engine_field(&mut self, i: usize, f: &str, title: &str, caption: &str, value: &str, write: fn(&mut SearchEngine, String), window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = self.draft.search.engines.get(i).map(|e| e.id.clone()).unwrap_or_default();
        let commit: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(e) = s.search.engines.get_mut(i) { write(e, v.trim().to_string()) }));
        let input = self.input(&format!("eng:{id}:{f}"), value, "", false, commit, window, cx);
        row(title, caption, div().w(px(280.0)).child(input))
    }

    /// Fiche d'une connexion : pictogramme, nom, pastille d'état, rôle et infos du moment (une ligne chacune).
    /// Toute la fiche est cliquable : elle ouvre la fenêtre de réglage de ce service, enregistrée à part.
    #[allow(clippy::too_many_arguments)]
    fn connection_card(&mut self, key: &str, glyph: &str, tint: Rgba, name: &str, purpose: &str, info: Vec<String>, state: (&'static str, Rgba, String), dialog: Dialog, cx: &mut Context<Self>) -> AnyElement {
        let mut lines: Vec<String> = info.into_iter().filter(|l| !l.is_empty()).collect();
        if !state.2.is_empty() && !lines.contains(&state.2) {
            lines.push(state.2.clone());
        }
        let todo = state.0 == "À configurer";
        div()
            .id(SharedString::from(format!("card-{key}")))
            .flex_1()
            .min_w_0()
            .min_h(px(150.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(14.0))
            .rounded(px(12.0))
            .bg(c_card())
            .border(px(0.5))
            .border_color(rgba(0xffffff14))
            .cursor_pointer()
            .hover(|d| d.bg(rgba(0xffffff12)).border_color(rgba(0xffffff33)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().flex_none().size(px(32.0)).rounded(px(8.0)).bg(tint).flex().items_center().justify_center().text_size(px(15.0)).text_color(rgb(0xffffff)).child(glyph.to_string()))
                    .child(div().flex_1().min_w_0().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).truncate().child(name.to_string()))
                    .child(div().flex_none().child(pill(state.0, state.1))),
            )
            .child(div().text_size(px(11.0)).text_color(c_muted()).child(purpose.to_string()))
            .child(div().flex_1())
            .children(lines.into_iter().take(2).map(|l| div().text_size(px(11.0)).text_color(c_text()).truncate().child(l)))
            .child(div().text_size(px(11.0)).text_color(c_accent()).child(if todo { "Configurer ›" } else { "Régler ›" }))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.open_dialog(dialog.clone());
                cx.notify();
            }))
            .into_any_element()
    }

    /// Infos du moment d'un service intégré (sans secret).
    fn service_info(&self, id: &str) -> Vec<String> {
        let s = &self.draft;
        let has = |n: &str| self.secrets.contains(n);
        match id {
            "gmail" => vec![if s.mail.gmail_address.is_empty() { "Aucune adresse".into() } else { s.mail.gmail_address.clone() }],
            "agenda" => vec![match s.calendar.source {
                CalendarSource::Mac => "Agendas du Mac".into(),
                CalendarSource::Ics => "Adresse iCal".into(),
                CalendarSource::Auto if has(names::CALENDAR_ICS_URL) => "Automatique · adresse iCal".into(),
                CalendarSource::Auto => "Automatique · agendas du Mac s'ils sont autorisés".into(),
            }],
            "banque" => vec![format!("{} compte(s) · alerte sous {:.0} €", s.bank.account_ids.len(), s.finance.treasury_threshold)],
            "internet" => {
                let e: Vec<String> = self.engines_view().into_iter().filter(|e| e.enabled).map(|e| e.label).collect();
                vec![if e.is_empty() { "Lecture de pages seulement".into() } else { format!("Moteurs : {}", e.join(" › ")) }]
            }
            "marches" => vec![if s.markets.watchlist.is_empty() { "Aucune valeur suivie".into() } else { format!("{} · alerte à {} %", s.markets.watchlist.iter().take(4).cloned().collect::<Vec<_>>().join(", "), s.markets.alert_pct) }],
            "github" => vec![if s.github.login.is_empty() { "Aucun compte".into() } else { format!("@{}", s.github.login) }],
            "petkit" => vec![if has(names::PETKIT_EMAIL) { "Compte renseigné".into() } else { "Aucun compte".into() }],
            "cartes" => vec![if has(names::NAVITIA_API_KEY) { "OpenStreetMap · transports en commun".into() } else { "OpenStreetMap · sans transports en commun".into() }],
            _ => Vec::new(),
        }
    }

    fn toggle_row(&self, id: &str, title: &str, caption: &str, on: bool, write: fn(&mut Settings, bool), cx: &mut Context<Self>) -> AnyElement {
        row(
            title,
            caption,
            toggle(SharedString::from(id.to_string()), on).aria_label(title.to_string()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| write(s, !on));
                cx.notify();
            })),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn stepper_row(&self, id: &str, title: &str, caption: &str, value: f64, min: f64, max: f64, step: f64, unit: &str, write: fn(&mut Settings, f64), cx: &mut Context<Self>) -> AnyElement {
        let id = id.to_string();
        let minus = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
            let _ = this.edit(|s| write(s, (value - step).max(min)));
            cx.notify();
        });
        let plus = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
            let _ = this.edit(|s| write(s, (value + step).min(max)));
            cx.notify();
        });
        let shown = if value.fract() == 0.0 { format!("{value:.0}") } else { format!("{value:.1}") };
        row(
            title,
            caption,
            div()
                .flex()
                .items_center()
                .h(px(32.0))
                .rounded(px(8.0))
                .bg(c_control())
                .border(px(ds::BORDER))
                .border_color(P.secondary_border)
                .child(step_button(SharedString::from(format!("{id}-m")), "−").on_click(minus))
                .child(div().min_w(px(56.0)).flex().justify_center().text_size(px(13.0)).child(format!("{shown}{unit}")))
                .child(step_button(SharedString::from(format!("{id}-p")), "+").on_click(plus)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn segmented_row(&self, id: &str, title: &str, caption: &str, options: &[(&'static str, &'static str)], selected: &str, write: fn(&mut Settings, &str), cx: &mut Context<Self>) -> AnyElement {
        let seg = div().flex().p(px(2.0)).gap(px(2.0)).rounded(px(9.0)).bg(P.sunken).border(px(ds::BORDER)).border_color(P.line).children(options.iter().map(|(value, label)| {
            let on = *value == selected;
            let v = *value;
            div()
                .id(SharedString::from(format!("{id}-{value}")))
                .px(px(ds::S3))
                .h(px(28.0))
                .flex()
                .items_center()
                .rounded(px(7.0))
                .text_size(px(ds::CAPTION.size))
                .when(on, |d| d.bg(P.secondary_hover).border(px(ds::BORDER)).border_color(P.line_strong).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                .cursor_pointer()
                .child(*label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| write(s, v));
                    cx.notify();
                }))
        }));
        row(title, caption, seg)
    }

    // -------------------------------------------------------------- pages

    fn general(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let mut out = self.profile_groups(window, cx);
        out.extend(vec![
            group(Some("Où vous êtes"), vec![
                self.text_row("name", "Alfred vous appelle", "Suit votre formule ; modifiable à la main.", s.general.user_name.clone(), |s, v| s.general.user_name = v, window, cx),
                self.text_row("city", "Ville", "Pour la météo : seule la ville est envoyée.", s.general.home_city.clone(), |s, v| s.general.home_city = v, window, cx),
                self.text_row("address", "Adresse", "Départ des trajets : envoyée à OpenStreetMap seulement quand vous demandez un trajet.", s.general.home_address.clone(), |s, v| s.general.home_address = v, window, cx),
                self.text_row("tz", "Fuseau horaire", "Exemple : Europe/Paris.", s.general.timezone.clone(), |s, v| s.general.timezone = v, window, cx),
            ], None),
            group(Some("Rythme de la journée"), vec![
                self.text_row("brief", "Briefing du matin", "HH:MM. Vide pour le désactiver.", s.general.briefing_time.clone(), |s, v| s.general.briefing_time = v, window, cx),
                self.stepper_row("qs", "Heures calmes : début", "Aucune alerte ne vous réveille ; alarmes et appels demandés sonnent.", s.general.quiet_start as f64, 0.0, 23.0, 1.0, " h", |s, v| s.general.quiet_start = v as u8, cx),
                self.stepper_row("qe", "Heures calmes : fin", "", s.general.quiet_end as f64, 0.0, 23.0, 1.0, " h", |s, v| s.general.quiet_end = v as u8, cx),
                self.toggle_row("awake", "Mac éveillé sur secteur", "Briefing, débrief et alarmes à l'heure. Un peu plus d'énergie ; l'écran s'éteint comme d'habitude. Pris en compte au prochain démarrage du noyau.", s.general.keep_awake_on_ac, |s, v| s.general.keep_awake_on_ac = v, cx),
            ], None),
            group(Some("Il apprend de vous"), vec![
                self.toggle_row("learn", "Apprentissage du début", &crate::tray::learning_text(s.learning.progress(), s.learning.running()), s.learning.enabled, |s, v| s.learning.enabled = v, cx),
                self.stepper_row("learnd", "Durée", "Journées actives observées avant d'avoir tout appris.", s.learning.days as f64, 3.0, 60.0, 1.0, " j", |s, v| s.learning.days = v as u32, cx),
            ], Some("Pendant cette période, Alfred regarde ce que vous faites sur le Mac (apps, fenêtres, clics, texte des champs, jamais un mot de passe) pour apprendre vos habitudes. Gardé chiffré sur le noyau, résumé chaque nuit puis effacé.")),
            group(Some("Discrétion"), vec![
                self.stepper_row("ncool", "Entre deux rappels", "Pour un même sujet.", s.antispam.notify_cooldown_min as f64, 5.0, 1440.0, 5.0, " min", |s, v| s.antispam.notify_cooldown_min = v as u32, cx),
                self.stepper_row("ccool", "Entre deux appels", "Pour un même sujet.", s.antispam.call_cooldown_min as f64, 5.0, 1440.0, 5.0, " min", |s, v| s.antispam.call_cooldown_min = v as u32, cx),
            ], Some("Alfred ne revient sur un même sujet qu'après ce délai, sauf si la situation s'aggrave.")),
        ]);
        out
    }

    fn brain(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let to_models = div()
            .id("to-models")
            .flex()
            .items_center()
            .gap(px(10.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(c_card())
            .cursor_pointer()
            .hover(|d| d.bg(rgba(0xffffff0a)))
            .child(div().flex_1().text_size(px(12.0)).text_color(c_muted()).child("Ici, les fournisseurs disponibles. Pour choisir lequel sert à quoi (conversation, téléphone, nuit…) :"))
            .child(div().text_size(px(12.0)).text_color(c_accent()).child("Modèles par besoin ›"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Models;
                cx.notify();
            }))
            .into_any_element();
        let vigile = vec![self.text_row("vigile", "Modèle du Vigile", "Modèle Ollama du noyau ; toujours local : il lit vos mails et votre banque.", s.brain.vigile_model.clone(), |s, v| s.brain.vigile_model = v, window, cx)];
        let mut out = vec![to_models, self.advanced("vigile", vigile, cx)];
        let mut cards = Vec::new();
        for (i, p) in s.providers.iter().enumerate() {
            let kind = match p.kind {
                ProviderKind::ClaudeCli => "Abonnement Claude",
                ProviderKind::OpenAi if p.local => "Compatible OpenAI · local",
                ProviderKind::OpenAi => "Compatible OpenAI · en ligne",
                ProviderKind::Ollama => "Ollama · sur le noyau",
            };
            let ready = match p.kind {
                ProviderKind::OpenAi if !p.local => self.secrets.contains(&secrets::provider_key(&p.id)) || self.pending_secrets.contains_key(&secrets::provider_key(&p.id)),
                _ => true,
            };
            let st = if !p.enabled { ("Désactivé", rgb(0x8e8e93), String::new()) } else if ready { ("Prêt", c_success(), String::new()) } else { ("Clé manquante", c_warning(), String::new()) };
            cards.push(self.connection_card(&format!("prov-{i}"), "✦", Page::Brain.tint(), &p.label, kind, vec![format!("Modèle : {}", p.model)], st, Dialog::Provider(i), cx));
        }
        out.extend(tiles(cards));
        out.push(
            div()
                .flex()
                .justify_end()
                .gap(px(8.0))
                .child(small_button("add-openrouter", "Ajouter OpenRouter (des centaines de modèles)", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    // préréglé : il ne reste que la clé d'OpenRouter à coller ; « openrouter/auto » choisit le modèle
                    this.open_dialog(Dialog::Provider(this.draft.providers.len()));
                    let _ = this.edit(|st| {
                        let id = if st.providers.iter().any(|p| p.id == "openrouter") { format!("openrouter-{}", st.providers.len()) } else { "openrouter".into() };
                        st.providers.push(Provider { id, label: "OpenRouter".into(), kind: ProviderKind::OpenAi, base_url: "https://openrouter.ai/api/v1".into(), model: "openrouter/auto".into(), local: false, enabled: true, reasoning_effort: String::new() });
                    });
                    cx.notify();
                })))
                .child(small_button("add-provider", "Ajouter un fournisseur compatible OpenAI…", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.open_dialog(Dialog::Provider(this.draft.providers.len()));
                    let _ = this.edit(|st| {
                        let n = (1..).find(|n| !st.providers.iter().any(|p| p.id == format!("api-{n}"))).unwrap_or(1);
                        st.providers.push(Provider {
                            id: format!("api-{n}"),
                            label: format!("Fournisseur {n}"),
                            kind: ProviderKind::OpenAi,
                            base_url: "https://api.exemple.com/v1".into(),
                            model: "modele".into(),
                            local: false,
                            enabled: true,
                            reasoning_effort: String::new(),
                        });
                    });
                    cx.notify();
                })))
                .into_any_element(),
        );
        out
    }

    fn provider_group(&mut self, i: usize, p: &Provider, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fn at(s: &mut Settings, i: usize) -> Option<&mut Provider> {
            s.providers.get_mut(i)
        }
        let kind = match p.kind {
            ProviderKind::ClaudeCli => "Programme claude · abonnement",
            ProviderKind::OpenAi => "API compatible OpenAI",
            ProviderKind::Ollama => "Ollama · sur cette machine",
        };
        let id = p.id.clone();
        let builtin = matches!(p.id.as_str(), "claude" | "local");
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(14.0))
            .py(px(10.0))
            .child(div().size(px(26.0)).rounded(px(6.0)).bg(Page::Brain.tint()).flex().items_center().justify_center().text_size(px(13.0)).child("✦"))
            .child(div().flex().flex_col().child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(p.label.clone())).child(div().text_size(px(11.0)).text_color(c_muted()).child(kind)))
            .child(div().flex_1())
            .when(!builtin, |d| {
                d.child(small_button(SharedString::from(format!("rm-{id}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let id = id.clone();
                    this.delete_secret(&secrets::provider_key(&id));
                    let _ = this.edit(|s| {
                        s.providers.retain(|p| p.id != id);
                        if s.brain.voice_provider == id {
                            s.brain.voice_provider = "claude".into();
                        }
                    });
                    cx.notify();
                })))
            })
            .into_any_element();
        let key = |f: &str| format!("prov:{}:{f}", p.id);
        let mut rows = vec![header];
        let commit_label: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(p) = at(s, i) { p.label = v.trim().into() }));
        rows.push(row("Nom", "", div().w(px(240.0)).child(self.input(&key("label"), &p.label, "", false, commit_label, window, cx))));
        if p.kind != ProviderKind::ClaudeCli {
            let c: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(p) = at(s, i) { p.base_url = v.trim().into() }));
            rows.push(row("Adresse de l'API", "HTTPS pour un service distant.", div().w(px(240.0)).child(self.input(&key("url"), &p.base_url, "https://…/v1", false, c, window, cx))));
        }
        let c: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(p) = at(s, i) { p.model = v.trim().into() }));
        rows.push(row("Modèle", "Identifiant exact chez ce fournisseur.", div().w(px(240.0)).child(self.input(&key("model"), &p.model, "", false, c, window, cx))));
        if p.kind == ProviderKind::OpenAi {
            let local = p.local;
            rows.push(row(
                "Sur le réseau local",
                "Données sensibles permises (LM Studio, vLLM…).",
                toggle(SharedString::from(key("local")), local).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| if let Some(p) = at(s, i) { p.local = !local });
                    cx.notify();
                })),
            ));
            rows.push(self.secret_row(secrets::provider_key(&p.id), "Clé d'API", window, cx));
        }
        group(None, rows, None)
    }

    fn mcp(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.fetch(Request::Medic);
        }
        let servers = self.draft.mcp.clone();
        let mut out: Vec<AnyElement> = Vec::new();
        if servers.is_empty() {
            out.push(group(None, vec![div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucun serveur. Un serveur MCP donne de nouveaux outils à Alfred (Notion, agenda d'équipe, domotique…).").into_any_element()], None));
        }
        let mut cards = Vec::new();
        for (i, m) in servers.iter().enumerate() {
            let target = match &m.transport {
                McpTransport::Http { url, .. } => url.clone(),
                McpTransport::Stdio { command, args, .. } => std::iter::once(command.clone()).chain(args.iter().cloned()).collect::<Vec<_>>().join(" "),
            };
            let st = if !m.enabled { ("Désactivé", rgb(0x8e8e93), target.clone()) } else { self.service_state(&format!("MCP {}", m.name), true) };
            let st = if st.2.starts_with("activé") { (st.0, st.1, String::new()) } else { st };
            let kind = if matches!(m.transport, McpTransport::Http { .. }) { "Serveur distant" } else { "Programme local" };
            cards.push(self.connection_card(&format!("mcp-{i}"), "⌘", Page::Mcp.tint(), &m.name, kind, vec![target], st, Dialog::Mcp(i), cx));
        }
        out.extend(tiles(cards));
        let add = |http: bool| {
            move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.open_dialog(Dialog::Mcp(this.draft.mcp.len()));
                let n = (1..).find(|n| !this.draft.mcp.iter().any(|m| m.name == format!("serveur-{n}"))).unwrap_or(1);
                this.draft.mcp.push(McpServer {
                    name: format!("serveur-{n}"),
                    transport: if http { McpTransport::Http { url: "https://".into(), headers: vec![] } } else { McpTransport::Stdio { command: "npx".into(), args: vec![], env: vec![] } },
                    sensitive: true,
                    autonomous_tools: vec![],
                    enabled: true,
                    auth: Default::default(),
                });
                cx.notify();
            }
        };
        out.push(
            div()
                .flex()
                .justify_end()
                .gap(px(8.0))
                .child(small_button("add-mcp-http", "Ajouter un serveur distant (HTTPS)…", true).on_click(cx.listener(add(true))))
                .child(small_button("add-mcp-stdio", "Ajouter un programme local…", false).on_click(cx.listener(add(false))))
                .into_any_element(),
        );
        out.push(div().px(px(4.0)).text_size(px(11.0)).text_color(c_muted()).child("Préférez les serveurs distants (une adresse HTTPS) : rien à installer sur le noyau.").into_any_element());
        out
    }

    fn mcp_group(&mut self, i: usize, m: &McpServer, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fn at(s: &mut Settings, i: usize) -> Option<&mut McpServer> {
            s.mcp.get_mut(i)
        }
        let name = m.name.clone();
        let (is_stdio, target, vars) = match &m.transport {
            McpTransport::Stdio { command, args, env } => (true, std::iter::once(command.clone()).chain(args.iter().cloned()).collect::<Vec<_>>().join(" "), env.clone()),
            McpTransport::Http { url, headers } => (false, url.clone(), headers.clone()),
        };
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(14.0))
            .py(px(10.0))
            .child(div().size(px(26.0)).rounded(px(6.0)).bg(Page::Mcp.tint()).flex().items_center().justify_center().text_size(px(13.0)).child("⌘"))
            .child(div().flex().flex_col().child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(m.name.clone())).child(div().text_size(px(11.0)).text_color(c_muted()).child(if is_stdio { "Commande locale" } else { "Serveur distant" })))
            .child(div().flex_1())
            .child(small_button(SharedString::from(format!("rm-mcp-{name}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let name = name.clone();
                this.delete_secret_prefix(&format!("mcp:{name}:"));
                let _ = this.edit(|s| s.mcp.retain(|m| m.name != name));
                this.fields.retain(|k, _| !k.starts_with("mcp:"));
                cx.notify();
            })))
            .into_any_element();
        // clé stable pendant qu'on renomme le serveur (sinon chaque lettre recrée le champ et lui fait perdre la main)
        let key = |f: &str| format!("mcp:{i}:{f}");
        let mut rows = vec![header];
        let enabled = m.enabled;
        rows.push(row(
            "Activé",
            if enabled { "Ses outils sont proposés à Alfred." } else { "Renseignez-le, puis activez-le." },
            toggle(SharedString::from(key("on")), enabled).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| if let Some(m) = at(s, i) { m.enabled = !enabled });
                cx.notify();
            })),
        ));
        let c: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(m) = at(s, i) { m.name = v.trim().to_lowercase() }));
        rows.push(row("Nom", "Minuscules, chiffres, - ou _.", div().w(px(240.0)).child(self.input(&key("name"), &m.name, "", false, c, window, cx))));
        let c: Commit = Rc::new(move |this, v| {
            this.edit(|s| {
                if let Some(m) = at(s, i) {
                    match &mut m.transport {
                        McpTransport::Stdio { command, args, .. } => {
                            let mut parts = v.split_whitespace().map(String::from);
                            *command = parts.next().unwrap_or_default();
                            *args = parts.collect();
                        }
                        McpTransport::Http { url, .. } => *url = v.trim().into(),
                    }
                }
            })
        });
        rows.push(row(
            if is_stdio { "Commande" } else { "Adresse" },
            if is_stdio { "Programme lancé par Akastan, avec ses arguments." } else { "HTTPS obligatoire." },
            div().w(px(280.0)).child(self.input(&key("target"), &target, "", false, c, window, cx)),
        ));
        let c: Commit = Rc::new(move |this, v| {
            let list: Vec<String> = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            this.edit(|s| {
                if let Some(m) = at(s, i) {
                    match &mut m.transport {
                        McpTransport::Stdio { env, .. } => *env = list,
                        McpTransport::Http { headers, .. } => *headers = list,
                    }
                }
            })
        });
        let vars_row = row(
            if is_stdio { "Variables secrètes" } else { "En-têtes supplémentaires" },
            if is_stdio { "Noms séparés par des virgules ; leurs valeurs vont dans le trousseau." } else { "Rarement utile : en-têtes secrets en plus de la connexion détectée." },
            div().w(px(240.0)).child(self.input(&key("vars"), &vars.join(", "), if is_stdio { "NOTION_TOKEN, …" } else { "X-Workspace, …" }, false, c, window, cx)),
        );
        let mut var_rows = Vec::new();
        for var in &vars {
            var_rows.push(self.secret_row(secrets::mcp_key(&m.name, var), &format!("Valeur de {var}"), window, cx));
        }
        let mut adv = Vec::new();
        if is_stdio {
            rows.push(vars_row);
            rows.extend(var_rows);
        } else {
            rows.push(self.mcp_auth_row(m, &target, window, cx));
            adv.push(vars_row);
            adv.extend(var_rows);
        }
        let sensitive = m.sensitive;
        adv.push(row(
            "Contenu sensible",
            "Ce qu'il renvoie ne part jamais vers un modèle cloud sans votre accord.",
            toggle(SharedString::from(key("sens")), sensitive).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| if let Some(m) = at(s, i) { m.sensitive = !sensitive });
                cx.notify();
            })),
        ));
        let c: Commit = Rc::new(move |this, v| {
            this.edit(|s| if let Some(m) = at(s, i) { m.autonomous_tools = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect() })
        });
        adv.push(row(
            "Outils sans validation",
            "Les autres outils demandent votre accord.",
            div().w(px(240.0)).child(self.input(&key("auto"), &m.autonomous_tools.join(", "), "search, …", false, c, window, cx)),
        ));
        let adv = self.advanced(&format!("mcp-{i}"), adv, cx);
        let tools = self.mcp_tool_rows(m, cx);
        let g = div().flex().flex_col().gap(px(6.0)).child(group(None, rows, None)).when_some(tools, |d, t| d.child(t)).child(adv).into_any_element();
        if self.focus == m.name {
            div().rounded(px(12.0)).border(px(2.0)).border_color(c_accent()).child(g).into_any_element()
        } else {
            g
        }
    }

    fn connectors(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.fetch(Request::Medic);
        }
        let mut cards = Vec::new();
        for (id, title, glyph, tint, purpose, medic, _) in SERVICES {
            let st = self.service_state(medic, self.service_configured(id));
            let info = self.service_info(id);
            cards.push(self.connection_card(id, glyph, rgb(tint), title, purpose, info, st, Dialog::Service(id), cx));
        }
        let mut out = vec![div().px(px(4.0)).text_size(px(12.0)).text_color(c_muted()).child("Cliquez sur un service pour le régler : chacun s'enregistre à part.").into_any_element()];
        out.extend(tiles(cards));
        out.push(
            div()
                .flex()
                .justify_end()
                .child(small_button("to-mcp", "Ajouter un autre service (MCP)…", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.page = Page::Mcp;
                    cx.notify();
                })))
                .into_any_element(),
        );
        out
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

    fn home(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.fetch(Request::Medic);
        }
        let checks: Vec<Check> = self.local.lock().map(|l| l.clone()).unwrap_or_default().into_iter().chain(self.medic.iter().flat_map(|m| m.checks.clone())).collect();
        let (ok, warn, down) = checks.iter().fold((0, 0, 0), |(o, w, d), c| match c.health {
            Health::Ok => (o + 1, w, d),
            Health::Warn => (o, w + 1, d),
            Health::Down => (o, w, d + 1),
            Health::Off => (o, w, d),
        });
        let presence = checks.iter().find(|c| c.name == "Présence").map(|c| c.detail.clone()).unwrap_or_default();
        let version = checks.iter().find(|c| c.name == "Noyau").map(|c| c.detail.split(" · ").next().unwrap_or_default().to_string()).unwrap_or_default();
        let nickname = self.draft.general.user_name.clone();
        let hero = div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .p(px(18.0))
            .rounded(px(14.0))
            .bg(c_card())
            .border(px(0.5))
            .border_color(rgba(0xffffff14))
            .child(div().size(px(54.0)).rounded_full().bg(c_accent()).flex().items_center().justify_center().text_size(px(24.0)).text_color(rgb(0xffffff)).child("A"))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(div().text_size(px(18.0)).font_weight(FontWeight::SEMIBOLD).child(format!("Alfred, au service de {nickname}")))
                    .child(div().text_size(px(12.0)).text_color(c_muted()).child(if presence.is_empty() { "Connexion au noyau…".to_string() } else { presence }))
                    .when(!version.is_empty(), |d| d.child(div().text_size(px(11.0)).text_color(c_faint()).child(format!("Noyau {version}")))),
            )
            .child(pill(if self.loaded { "Connecté" } else { "Hors ligne" }, if self.loaded { c_success() } else { c_danger() }));
        let health = div()
            .id("home-health")
            .flex()
            .items_center()
            .gap(px(14.0))
            .p(px(14.0))
            .rounded(px(12.0))
            .bg(c_card())
            .cursor_pointer()
            .hover(|d| d.bg(rgba(0xffffff0a)))
            .child(div().flex_1().text_size(px(13.0)).child(if down > 0 { format!("{down} service(s) en erreur") } else if warn > 0 { format!("{warn} point(s) à vérifier") } else { "Tout fonctionne".to_string() }))
            .child(pill(&format!("{ok} ok"), c_success()))
            .when(warn > 0, |d| d.child(pill(&format!("{warn} à vérifier"), c_warning())))
            .when(down > 0, |d| d.child(pill(&format!("{down} en erreur"), c_danger())))
            .child(div().text_size(px(12.0)).text_color(c_muted()).child("Alfred Medic ›"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Medic;
                cx.notify();
            }));
        let problems: Vec<AnyElement> = checks.iter().filter(|c| matches!(c.health, Health::Down | Health::Warn)).take(5).map(|c| health_row(&c.name, &c.place, c.health, c.latency_ms, &c.detail, Some(c.cloud))).collect();
        let action = |id: &'static str, label: &'static str, sub: &'static str| {
            div()
                .id(id)
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .p(px(12.0))
                .rounded(px(10.0))
                .bg(c_card())
                .cursor_pointer()
                .hover(|d| d.bg(rgba(0xffffff12)))
                .child(div().text_size(px(13.0)).font_weight(FontWeight::MEDIUM).child(label))
                .child(div().text_size(px(11.0)).text_color(c_muted()).child(sub))
        };
        let actions = div()
            .flex()
            .gap(px(10.0))
            .child(action("qa-talk", "Parler à Alfred", "ou dites « Alfred »").on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                let _ = this._events.send(HudEvent::Summon);
            })))
            .child(action("qa-service", "Ajouter un service", "Gmail, banque, marchés…").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Connectors;
                cx.notify();
            })))
            .child(action("qa-device", "Ajouter un appareil", "un code à saisir").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Devices;
                this.send(Request::PairCode);
                cx.notify();
            })))
            .child(action("qa-models", "Choisir les modèles", "un modèle par besoin").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Models;
                cx.notify();
            })));
        let mut out = vec![hero.into_any_element(), health.into_any_element()];
        if !problems.is_empty() {
            out.push(group(Some("À regarder"), problems, None));
        }
        out.push(div().flex().flex_col().gap(px(6.0)).child(div().px(px(4.0)).text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child("Raccourcis")).child(actions).into_any_element());
        out
    }

    fn voice(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let adv = vec![self.text_row("vmodel", "Modèle ElevenLabs", "", s.voice.elevenlabs_model.clone(), |s, v| s.voice.elevenlabs_model = v, window, cx)];
        let adv = self.advanced("voice", adv, cx);
        let print = self.voice_print_group(cx);
        vec![
            print,
            group(Some("Voix d'Alfred"), vec![
                self.secret_row(names::ELEVENLABS_API_KEY.into(), "Clé ElevenLabs", window, cx),
                self.text_row("voice", "Voix", "Identifiant de la voix ElevenLabs.", s.voice.elevenlabs_voice_id.clone(), |s, v| s.voice.elevenlabs_voice_id = v, window, cx),
                self.stepper_row("gain", "Volume", "", (s.voice.gain * 100.0).round() as f64, 10.0, 100.0, 5.0, " %", |s, v| s.voice.gain = (v / 100.0) as f32, cx),
            ], Some("Seul le texte qu'Alfred prononce part chez ElevenLabs.")),
            group(Some("Conversation"), vec![
                self.toggle_row("wake", "Mot « Alfred »", "Écoute locale du mot d'appel sur vos appareils.", s.voice.wake_word, |s, v| s.voice.wake_word = v, cx),
                self.toggle_row("barge", "Interruption", "Vous coupez Alfred quand il parle. Toujours possible avec l'annulation d'écho du Mac ; sinon, à activer avec un casque.", s.voice.local_barge_in, |s, v| s.voice.local_barge_in = v, cx),
                self.stepper_row("idle", "Fin de conversation", "Après ce silence.", s.voice.local_idle_secs as f64, 5.0, 120.0, 5.0, " s", |s, v| s.voice.local_idle_secs = v as u32, cx),
            ], Some("Transcription et fin de parole : Modèles par besoin.")),
            adv,
        ]
    }

    fn phone(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let number = self.phone_number_group(window, cx);
        vec![
            number,
            group(Some("Linphone"), vec![
                self.text_row("lin", "Compte appelé", "Exemple : pseudo@sip.linphone.org.", s.phone.linphone_to.clone(), |s, v| s.phone.linphone_to = v, window, cx),
                self.stepper_row("ring", "Sonnerie", "Avant de passer à la ligne OVH.", s.phone.ring_seconds as f64, 10.0, 120.0, 5.0, " s", |s, v| s.phone.ring_seconds = v as u32, cx),
            ], Some("Appel HD (Opus). Sans réponse, Alfred appelle votre portable par la ligne OVH.")),
            group(Some("Ligne OVH de secours"), vec![
                self.text_row("ovhl", "Identifiant SIP", "", s.phone.ovh_login.clone(), |s, v| s.phone.ovh_login = v, window, cx),
                self.secret_row(names::OVH_SIP_PASSWORD.into(), "Mot de passe SIP", window, cx),
                self.text_row("ovhd", "Domaine", "", s.phone.ovh_domain.clone(), |s, v| s.phone.ovh_domain = v, window, cx),
                self.text_row("ovhp", "Proxy", "", s.phone.ovh_proxy.clone(), |s, v| s.phone.ovh_proxy = v, window, cx),
                self.text_row("mobile", "Portable appelé", "Seul numéro qu'Alfred peut appeler.", s.phone.mobile_to.clone(), |s, v| s.phone.mobile_to = v, window, cx),
            ], None),
            group(Some("Pendant l'appel"), vec![
                self.secret_row(names::VOICE_PASSPHRASE.into(), "Phrase secrète", window, cx),
                self.text_row("debrief", "Débrief quotidien", "HH:MM. Vide pour le désactiver.", s.phone.debrief_time.clone(), |s, v| s.phone.debrief_time = v, window, cx),
                self.stepper_row("maxmin", "Durée maximale", "", s.phone.max_minutes as f64, 1.0, 60.0, 1.0, " min", |s, v| s.phone.max_minutes = v as u32, cx),
            ], Some("Alfred ne dit rien de personnel avant d'avoir entendu la phrase secrète.")),
            group(Some("Par écrit"), vec![
                self.text_row("imsg", "iMessage et SMS", "Votre numéro ou adresse Apple : Alfred vous répond dans Messages, en SMS si vous lui écrivez en SMS. Demande l'accès complet au disque pour le noyau (akastand).", s.text.imessage_from.clone(), |s, v| s.text.imessage_from = v.trim().to_string(), window, cx),
            ], Some("Phrase secrète d'abord, comme au téléphone. En votre absence, une décision qui vous attend vous est signalée ici.")),
            group(Some("Absence"), vec![
                self.stepper_row("away", "Absent après", "Sans activité sur aucun de vos appareils, Alfred appelle au lieu de parler.", s.general.away_after_min as f64, 1.0, 240.0, 1.0, " min", |s, v| s.general.away_after_min = v as u32, cx),
            ], None),
        ]
    }

    fn reminders_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use chrono::Timelike as _;
        let s = self.draft.clone();
        let now = chrono::Utc::now();
        let status = if !s.alarms.enabled {
            "Coupées : rien ne sonne ; les rappels sont gardés pour le débrief.".to_string()
        } else if let Some(t) = s.alarms.paused(now) {
            format!("En pause jusqu'au {}", t.with_timezone(&chrono::Local).format("%d/%m à %H:%M"))
        } else {
            "Actives".to_string()
        };
        // demain 7 h (ou aujourd'hui, avant 7 h)
        let local = chrono::Local::now();
        let seven = local.date_naive().and_hms_opt(7, 0, 0).unwrap_or_default();
        let seven = if local.hour() < 7 { seven } else { seven + chrono::Duration::days(1) };
        let until_seven = seven.and_local_timezone(chrono::Local).earliest().map(|t| t.with_timezone(&chrono::Utc)).unwrap_or(now + chrono::Duration::hours(8));
        let pause = |this: &mut Self, until: Option<chrono::DateTime<chrono::Utc>>| {
            let _ = this.edit(|s| {
                s.alarms.enabled = true;
                s.alarms.paused_until = until.map(|t| t.to_rfc3339()).unwrap_or_default();
            });
        };
        let controls = div()
            .flex()
            .gap(px(6.0))
            .child(small_button("pause-1h", "1 h", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                pause(this, Some(chrono::Utc::now() + chrono::Duration::hours(1)));
                cx.notify();
            })))
            .child(small_button("pause-7h", "Jusqu'à 7 h", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                pause(this, Some(until_seven));
                cx.notify();
            })))
            .child(small_button("pause-off", "Reprendre", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                pause(this, None);
                cx.notify();
            })));
        let mut out = vec![
            group(Some("Alarmes et rappels"), vec![
                self.toggle_row("alarms-on", "Activés", &status, s.alarms.enabled, |s, v| s.alarms.enabled = v, cx),
                row("Ne pas déranger", "Rien ne sonne pendant la pause ; les rappels attendent le débrief.", controls),
            ], Some("À la voix aussi : « Alfred, pas d'alarme demain », « suspends les alarmes jusqu'à 9 h », « reporte de 10 minutes ».")),
            group(Some("Sonnerie"), vec![
                self.stepper_row("snooze", "Report", "Proposé par le bouton « Reporter ».", s.alarms.snooze_min as f64, 1.0, 60.0, 1.0, " min", |s, v| s.alarms.snooze_min = v as u32, cx),
                self.stepper_row("repeats", "Sonneries", "Une par minute, jusqu'à ce que vous répondiez.", s.alarms.repeats as f64, 1.0, 10.0, 1.0, "", |s, v| s.alarms.repeats = v as u8, cx),
                self.toggle_row("call-unanswered", "Appeler sans réponse", "Après la dernière sonnerie, Alfred vous appelle.", s.alarms.call_if_unanswered, |s, v| s.alarms.call_if_unanswered = v, cx),
            ], None),
            group(Some("Rappels d'Apple"), vec![
                self.toggle_row("apple-reminders", "Copier dans Rappels", "Chaque rappel d'Alfred arrive aussi dans l'app Rappels, donc sur votre iPhone et votre montre, même Alfred éteint.", s.alarms.apple_reminders, |s, v| s.alarms.apple_reminders = v, cx),
            ], Some("Noyau sur un Mac seulement. macOS demande l'autorisation au premier rappel ; c'est iCloud qui synchronise. Les alarmes quotidiennes restent chez Alfred.")),
        ];
        let Some(items) = self.reminders_cache.clone() else {
            self.fetch(Request::Reminders);
            out.push(loading("Lecture des rappels sur le noyau…"));
            return out;
        };
        let today = chrono::Local::now().date_naive();
        let mut rows: Vec<AnyElement> = items
            .iter()
            .map(|r| {
                let at = akastan_core::store::from_ms(r.due).with_timezone(&chrono::Local);
                let when = if at.date_naive() == today { at.format("%H:%M").to_string() } else if at.date_naive() == today.succ_opt().unwrap_or(today) { format!("demain {}", at.format("%H:%M")) } else { at.format("%d/%m %H:%M").to_string() };
                let alarm = r.kind == "alarme";
                let title = if r.text.is_empty() { if alarm { "Alarme".to_string() } else { "Rappel".to_string() } } else { r.text.clone() };
                let caption = format!("{}{}{}", if alarm { "Alarme" } else { "Rappel" }, if r.daily { " · tous les jours" } else { "" }, if r.active { "" } else { " · désactivée" });
                let (id1, id2, id3) = (r.id.clone(), r.id.clone(), r.id.clone());
                let active = r.active;
                let mut buttons = div().flex().gap(px(6.0)).flex_none();
                if alarm {
                    buttons = buttons.child(small_button(SharedString::from(format!("act-{}", r.id)), if active { "Désactiver" } else { "Activer" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::SetReminderActive { id: id1.clone(), active: !active });
                        this.reminders_cache = None;
                        cx.notify();
                    })));
                }
                if r.daily {
                    buttons = buttons.child(small_button(SharedString::from(format!("skip-{}", r.id)), "Sauter", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::SkipReminder { id: id2.clone() });
                        this.reminders_cache = None;
                        this.toast = Some(("Prochaine sonnerie sautée".into(), false));
                        cx.notify();
                    })));
                }
                buttons = buttons.child(small_button(SharedString::from(format!("del-{}", r.id)), "Supprimer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.send(Request::DeleteReminder { id: id3.clone() });
                    if let Some(l) = this.reminders_cache.as_mut() {
                        l.retain(|x| x.id != id3);
                    }
                    cx.notify();
                })));
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_none().w(px(84.0)).text_size(px(13.0)).text_color(if alarm && active { c_accent() } else { c_muted() }).child(when))
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().text_size(px(13.0)).truncate().child(title)).child(div().text_size(px(11.0)).text_color(c_muted()).child(caption)))
                    .child(buttons)
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucun rappel. Dites « Alfred, mets une alarme à 7 h 30 » ou « rappelle-moi dans 10 minutes de… ».").into_any_element());
        }
        out.push(group(Some("À venir"), rows, None));
        // veilles : consignes qu'Alfred exécute seul
        let Some(watches) = self.watches_cache.clone() else {
            self.fetch(Request::Watches);
            return out;
        };
        let mut rows: Vec<AnyElement> = watches
            .iter()
            .map(|w| {
                let (id1, id2, active) = (w.id.clone(), w.id.clone(), w.active);
                let next = akastan_core::store::from_ms(w.next).with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string();
                let caption = if !active {
                    format!("{} · suspendue", w.schedule)
                } else if w.last.is_empty() {
                    format!("{} · prochain passage {next}", w.schedule)
                } else {
                    format!("{} · dernier : {}", w.schedule, w.last.chars().take(90).collect::<String>())
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().text_size(px(13.0)).child(w.instruction.clone())).child(div().text_size(px(11.0)).text_color(c_muted()).child(caption)))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap(px(6.0))
                            .child(small_button(SharedString::from(format!("wact-{}", w.id)), if active { "Suspendre" } else { "Reprendre" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.send(Request::SetWatchActive { id: id1.clone(), active: !active });
                                this.watches_cache = None;
                                cx.notify();
                            })))
                            .child(small_button(SharedString::from(format!("wdel-{}", w.id)), "Supprimer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.send(Request::DeleteWatch { id: id2.clone() });
                                if let Some(l) = this.watches_cache.as_mut() {
                                    l.retain(|x| x.id != id2);
                                }
                                cx.notify();
                            }))),
                    )
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucune veille. Dites « Alfred, préviens-moi si… » ou « chaque lundi à 8 h, dis-moi… ».").into_any_element());
        }
        out.push(group(Some("Veilles"), rows, Some("Alfred les exécute seul, en lecture seule, et ne vous prévient que si c'est nouveau. Chaque passage est un tour du cerveau : 30 minutes au moins entre deux, 48 passages par jour au plus.")));
        out
    }

    fn memory(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((notes, episodes)) = self.notes_cache.clone() else {
            self.fetch(Request::Memory);
            return vec![loading("Lecture de la mémoire sur le noyau…")];
        };
        // mémoire de travail : les blocs qu'Alfred tient lui-même
        let block_rows: Vec<AnyElement> = self
            .blocks_cache
            .clone()
            .into_iter()
            .map(|b| {
                let name = b.name.clone();
                let empty = b.content.is_empty();
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(div().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(c_muted()).child(b.title.clone()))
                            .child(div().text_size(px(13.0)).text_color(if empty { c_muted() } else { rgb(0xf5f5f7) }).child(if empty { "Rien encore.".to_string() } else { b.content.clone() }))
                            .when(!empty, |d| d.child(div().text_size(px(11.0)).text_color(c_muted()).child(format!("Rangé le {}", akastan_core::store::from_ms(b.updated_at).format("%d/%m/%Y à %H:%M"))))),
                    )
                    .when(!empty, |d| {
                        d.child(small_button(SharedString::from(format!("block-{}", b.name)), "Vider", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.send(Request::ClearBlock { name: Some(name.clone()) });
                            if let Some(x) = this.blocks_cache.iter_mut().find(|x| x.name == name) {
                                x.content.clear();
                            }
                            cx.notify();
                        })))
                    })
                    .into_any_element()
            })
            .collect();
        let mut rows: Vec<AnyElement> = notes
            .iter()
            .map(|n| {
                let id = n.id.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(13.0)).child(n.text.clone()))
                            .child(div().text_size(px(11.0)).text_color(c_muted()).child(format!(
                                "Noté le {}{}",
                                akastan_core::store::from_ms(n.created_at).format("%d/%m/%Y"),
                                n.valid_until.map(|u| format!(" · vrai jusqu'au {}", akastan_core::store::from_ms(u).format("%d/%m/%Y"))).unwrap_or_default()
                            ))),
                    )
                    .child(small_button(SharedString::from(format!("forget-{}", n.id)), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some((n, _)) = this.notes_cache.as_mut() {
                            n.retain(|x| x.id != id);
                        }
                        this.send(Request::ForgetNote { id: id.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Rien encore. Dites « Alfred, retiens que… », ou laissez-le noter ce que vous lui confiez.").into_any_element());
        }
        let count = notes.len();
        let mut out = vec![];
        if !block_rows.is_empty() {
            out.push(group(Some("Sa mémoire de travail"), block_rows, Some("Ce qu'Alfred garde toujours en tête : il l'organise lui-même au fil des conversations, et le modèle local le range chaque nuit à partir de ses notes.")));
        }
        // personnes : déduites des échanges, jamais saisies
        let people_rows: Vec<AnyElement> = self
            .people_cache
            .clone()
            .into_iter()
            .map(|p| {
                let addr = p.address.clone();
                let label = if p.name.is_empty() { p.address.clone() } else { format!("{} · {}", p.name, p.address) };
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_1().min_w_0().text_size(px(13.0)).child(label))
                    .when(p.key, |d| d.child(div().text_size(px(11.0)).text_color(c_muted()).child("contact clé")))
                    .child(small_button(SharedString::from(format!("forget-person-{}", p.address)), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.people_cache.retain(|x| x.address != addr);
                        this.send(Request::ForgetPerson { address: addr.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        if !people_rows.is_empty() {
            out.push(group(Some("Les personnes"), people_rows, Some("Déduites chaque nuit de vos échanges (en-têtes des mails des 30 derniers jours, invités de l'agenda ; jamais le texte). Les contacts clés pèsent un peu plus quand ils vous écrivent. Une personne oubliée n'est jamais réapprise.")));
        }
        let rule_rows: Vec<AnyElement> = self
            .rules_cache
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, r)| {
                let text = r.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_1().min_w_0().text_size(px(13.0)).child(r))
                    .child(small_button(SharedString::from(format!("forget-rule-{i}")), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.rules_cache.retain(|x| *x != text);
                        this.send(Request::ForgetRule { text: text.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        let auto_rows: Vec<AnyElement> = self
            .autonomy_cache
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, g)| {
                let label = akastan_core::autonomy::label(&g.action, &g.person);
                let (action, person) = (g.action.clone(), g.person.clone());
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_1().min_w_0().text_size(px(13.0)).child(akastan_core::autonomy::capitalized(&label)))
                    .child(small_button(SharedString::from(format!("revoke-{i}")), "Retirer", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.autonomy_cache.retain(|x| !(x.action == action && x.person == person));
                        this.send(Request::RevokeAutonomy { action: action.clone(), person: person.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        if !auto_rows.is_empty() {
            out.push(group(Some("Ce qu'Alfred fait seul"), auto_rows, Some("Accordé par vous, après quatre validations de suite sans retouche. Jamais un paiement, une suppression, un premier message à un inconnu ni un rendez-vous avec des invités extérieurs. Retirer : il redemandera votre accord.")));
        }
        if !rule_rows.is_empty() {
            out.push(group(Some("Quand ne pas vous déranger"), rule_rows, Some("Règles apprises de vos « Pas pertinent » et de « ne me dérange plus pour ça ».")));
        }
        out.push(group(Some("Ses notes datées"), rows, Some("Gardé chiffré sur le noyau et confié au cerveau à chaque conversation (au téléphone, seulement après la phrase secrète). Jamais de mot de passe ni de code. Chaque nuit, le modèle local fusionne les doublons et oublie les faits dépassés ; les contradictions vous sont posées en question.")));
        if count > 0 {
            out.push(
                div()
                    .flex()
                    .justify_end()
                    .child(small_button("forget-all", "Tout oublier", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::ClearNotes);
                        this.toast = Some((format!("{count} note(s) oubliée(s)"), false));
                        if let Some((n, _)) = this.notes_cache.as_mut() {
                            n.clear();
                        }
                        cx.notify();
                    })))
                    .into_any_element(),
            );
        }
        // conversations passées
        let mut rows: Vec<AnyElement> = episodes
            .iter()
            .rev()
            .map(|e| {
                let id = e.id.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(13.0)).child(e.summary.clone()))
                            .child(div().text_size(px(11.0)).text_color(c_muted()).child(format!("{} · {}", akastan_core::store::from_ms(e.started_at).format("%d/%m/%Y %H:%M"), e.channel))),
                    )
                    .child(small_button(SharedString::from(format!("forget-ep-{}", e.id)), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some((_, ep)) = this.notes_cache.as_mut() {
                            ep.retain(|x| x.id != id);
                        }
                        this.send(Request::ForgetEpisode { id: id.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucun résumé encore : chacun est écrit sur le noyau 30 secondes après la fin d'une conversation.").into_any_element());
        }
        out.push(group(Some("Vos conversations"), rows, Some("30 secondes après chaque conversation, le modèle local du noyau la résume et efface sa transcription (24 h au plus sinon). Résumés gardés 30 jours ; Alfred relit d'office les plus récents des 7 derniers jours (3 800 caractères au plus) et retrouve les autres en cherchant dans sa mémoire. La phrase secrète n'est jamais enregistrée.")));
        out.push(
            div()
                .flex()
                .justify_end()
                .child(small_button("forget-history", "Effacer l'historique", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.send(Request::ClearHistory);
                    this.toast = Some(("Historique effacé".into(), false));
                    if let Some((_, ep)) = this.notes_cache.as_mut() {
                        ep.clear();
                    }
                    cx.notify();
                })))
                .into_any_element(),
        );
        out
    }

    /// Choix parmi une liste construite à la volée (fournisseurs…).
    #[allow(clippy::too_many_arguments)]
    fn choice_row(&self, id: &str, title: &str, caption: &str, options: Vec<(String, String)>, selected: &str, write: fn(&mut Settings, String), cx: &mut Context<Self>) -> AnyElement {
        let seg = div().flex().flex_wrap().p(px(2.0)).gap(px(2.0)).rounded(px(7.0)).bg(c_control()).children(options.into_iter().map(|(value, label)| {
            let on = value == selected;
            div()
                .id(SharedString::from(format!("{id}-{value}")))
                .px(px(10.0))
                .h(px(22.0))
                .flex()
                .items_center()
                .rounded(px(5.0))
                .text_size(px(12.0))
                .when(on, |d| d.bg(rgba(0xffffff33)).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let v = value.clone();
                    let _ = this.edit(|s| write(s, v));
                    cx.notify();
                }))
        }));
        row(title, caption, div().max_w(px(330.0)).child(seg))
    }

    fn providers(&self, filter: impl Fn(&Provider) -> bool) -> Vec<(String, String)> {
        self.draft.providers.iter().filter(|p| p.enabled && filter(p)).map(|p| (p.id.clone(), p.label.clone())).collect()
    }

    fn is_cloud(&self, id: &str) -> bool {
        self.draft.provider(id).is_some_and(|p| !(p.kind == ProviderKind::Ollama || p.local))
    }

    fn models(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let presets = div()
            .flex()
            .gap(px(8.0))
            .children([("local", "Tout local"), ("equilibre", "Équilibré"), ("qualite", "Qualité maximale")].into_iter().map(|(k, label)| {
                small_button(SharedString::from(format!("preset-{k}")), label, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| s.apply_preset(k));
                    this.toast = Some((format!("Préréglage « {label} » appliqué ; chaque besoin reste modifiable."), false));
                    cx.notify();
                }))
            }))
            .into_any_element();
        let mut phone = vec![(String::new(), "Comme à la maison".to_string())];
        phone.extend(self.providers(|_| true));
        let night_cloud = self.is_cloud(&s.brain.night_provider);
        vec![
            group(Some("Préréglages"), vec![row("Appliquer", "« Tout local » : rien ne sort de chez vous (sauf la voix si ElevenLabs).", presets)], None),
            group(Some("Cerveau"), vec![
                self.choice_row("m-home", "Conversation à la maison", if self.is_cloud(&s.brain.voice_provider) { "En ligne : ce que vous dites part chez ce fournisseur." } else { "Local." }, self.providers(|_| true), &s.brain.voice_provider, |s, v| s.brain.voice_provider = v, cx),
                self.choice_row("m-phone", "Conversation au téléphone", "Peut différer (un modèle plus rapide).", phone, &s.brain.phone_provider, |s, v| s.brain.phone_provider = v, cx),
                self.choice_row("m-night", "Résumés et rangement de la nuit", if night_cloud { "⚠ En ligne : les transcriptions de la journée partent chez ce fournisseur." } else { "Local : les transcriptions ne sortent pas." }, self.providers(|p| p.kind != ProviderKind::ClaudeCli), &s.brain.night_provider, |s, v| s.brain.night_provider = v, cx),
                row("Vigile (tri des mails, de la banque…)", "Toujours local : il lit tout ce qui arrive. Modèle Ollama dans « Cerveau ».", div().text_size(px(12.0)).text_color(c_muted()).child(s.brain.vigile_model.clone())),
                self.toggle_row("m-warm", "Cerveau prêt d'avance", "1 à 3 s gagnées sur la première réponse ; ≈ 150 Mo de mémoire en permanence sur le noyau.", s.brain.warm_session, |s, v| s.brain.warm_session = v, cx),
                self.stepper_row("m-budget", "Plafond mensuel", "Au-delà, les veilles s'arrêtent jusqu'au mois suivant ; les conversations continuent. 0 = aucun. Coûts dans Alfred Medic.", s.brain.monthly_budget_usd, 0.0, 500.0, 5.0, " $", |s, v| s.brain.monthly_budget_usd = v, cx),
            ], None),
            group(Some("Écoute et voix"), vec![
                self.segmented_row("m-stt", "Transcription sur l'appareil", if s.voice.stt_device == "scribe" { "⚠ Scribe : après « Alfred », votre phrase part chez ElevenLabs (via le noyau, sans conservation)." } else { "« Auto » : grand modèle avec accélération graphique, plus petit sinon. Votre voix ne quitte pas l'appareil." }, &[("auto", "Auto"), ("turbo", "Grand"), ("small", "Petit"), ("scribe", "Scribe")], &s.voice.stt_device, |s, v| s.voice.stt_device = v.into(), cx),
                self.segmented_row("m-end", "Fin de parole", "Smart Turn comprend qu'une phrase est finie ; « Silence » attend 0,7 s.", &[("smart_turn", "Smart Turn"), ("silence", "Silence")], &s.voice.endpoint, |s, v| s.voice.endpoint = v.into(), cx),
                self.toggle_row("m-unload", "Libérer la transcription au repos", "≈ 1 Go rendu après 10 min sans conversation ; ≈ 1 s de plus sur la demande suivante.", s.voice.unload_idle, |s, v| s.voice.unload_idle = v, cx),
                self.segmented_row("m-call", "Transcription des appels", "Après la phrase secrète (elle, toujours en local).", &[("local", "Whisper local"), ("elevenlabs", "ElevenLabs Scribe")], if s.voice.stt_after_unlock == SttMode::Local { "local" } else { "elevenlabs" }, |s, v| s.voice.stt_after_unlock = if v == "local" { SttMode::Local } else { SttMode::Elevenlabs }, cx),
                row("Voix d'Alfred", "ElevenLabs (clé et voix dans « Voix »).", div().text_size(px(12.0)).text_color(c_muted()).child("ElevenLabs")),
            ], Some("Toujours locaux, non réglables : le mot « Alfred » (sinon le micro partirait en continu) et la phrase secrète au téléphone.")),
        ]
    }

    fn devices_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(devices) = self.devices.clone() else {
            self.fetch(Request::Devices);
            return vec![loading("Liste des appareils…")];
        };
        let rows: Vec<AnyElement> = devices
            .iter()
            .map(|d| {
                let id = d.id.clone();
                let status = if d.current { "cet appareil".to_string() } else if d.online { "connecté".into() } else { format!("vu le {}", akastan_core::store::from_ms(d.last_seen).format("%d/%m %H:%M")) };
                row(&d.name, &format!("{} · {status}", d.platform), div().when(!d.current, |x| {
                    x.child(small_button(SharedString::from(format!("rm-dev-{}", d.id)), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::RevokeDevice { id: id.clone() });
                        if let Some(l) = this.devices.as_mut() {
                            l.retain(|x| x.id != id);
                        }
                        cx.notify();
                    })))
                }))
            })
            .collect();
        let this_device = group(Some("Cet appareil"), vec![row(
            "Ouvrir à l'ouverture de session",
            "Alfred est là sans y penser.",
            toggle("autostart", crate::autostart::enabled()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Err(e) = crate::autostart::set(!crate::autostart::enabled()) {
                    this.toast = Some((e, true));
                }
                cx.notify();
            })),
        )], None);
        let mut out = vec![this_device, group(Some("Vos appareils"), rows, Some("Chacun a sa propre clé ; « Retirer » la révoque aussitôt."))];
        let add = small_button("pair", "Ajouter un appareil…", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.send(Request::PairCode);
            cx.notify();
        }));
        let code = self.pair_code.clone();
        out.push(group(Some("Ajouter un appareil"), vec![
            row("Code d'appairage", "À saisir dans Akastan sur le nouvel appareil ; valable 10 minutes, une seule fois.", match &code {
                Some(c) => div().text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD).child(c.clone()).into_any_element(),
                None => add.into_any_element(),
            }),
        ], None));
        if self.loaded {
            let url = self.draft.general.update_url.clone();
            out.push(group(Some("Mises à jour"), vec![
                self.text_row("upd", "Adresse du manifeste", "HTTPS ; seule une mise à jour signée par votre clé est proposée.", url, |s, v| s.general.update_url = v, window, cx),
            ], Some("Le noyau vérifie chaque jour et vous prévient ; l'installation reste votre geste.")));
        }
        out
    }

    fn medic_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.fetch(Request::Medic);
        }
        let mut checks: Vec<Check> = self.local.lock().map(|l| l.clone()).unwrap_or_default();
        if let Some(r) = &self.medic {
            checks.extend(r.checks.iter().cloned());
        }
        let mut out = Vec::new();
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(small_button("medic-refresh", "Rafraîchir", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.medic = None;
                this.failed.clear();
                cx.notify();
            })))
            .children([("cerveau", "Essayer le cerveau"), ("voix", "Essayer la voix"), ("linphone", "Essayer Linphone"), ("ollama", "Essayer Ollama")].into_iter().map(|(need, label)| {
                small_button(SharedString::from(format!("try-{need}")), label, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.tries.insert(need.to_string(), (true, 0, "essai en cours…".into()));
                    this.send(Request::Try { need: need.into() });
                    cx.notify();
                }))
            }))
            .into_any_element();
        out.push(actions);
        let mut tries: Vec<_> = self.tries.iter().collect();
        tries.sort_by_key(|(k, _)| k.as_str());
        if !tries.is_empty() {
            out.push(group(Some("Essais"), tries.into_iter().map(|(k, (ok, ms, detail))| health_row(k, "", if detail.ends_with('…') { Health::Warn } else if *ok { Health::Ok } else { Health::Down }, (*ms > 0).then_some(*ms), detail, None)).collect(), None));
        }
        if checks.is_empty() {
            out.push(loading("Examen des services…"));
            return out;
        }
        let mut groups: Vec<String> = Vec::new();
        for c in &checks {
            if !groups.contains(&c.group) {
                groups.push(c.group.clone());
            }
        }
        for g in groups {
            let rows = checks.iter().filter(|c| c.group == g).map(|c| health_row(&c.name, &c.place, c.health, c.latency_ms, &c.detail, Some(c.cloud))).collect();
            let mut title = g.clone();
            if let Some(f) = title.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            out.push(group(Some(&title), rows, None));
        }
        out
    }

    fn map(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let mut nodes: Vec<(String, String, bool, Page)> = Vec::new();
        if let Some(p) = s.provider(&s.brain.voice_provider) {
            nodes.push(("Cerveau".into(), p.label.clone(), self.is_cloud(&p.id), Page::Models));
        }
        nodes.push(("Vigile".into(), s.brain.vigile_model.clone(), false, Page::Brain));
        nodes.push(("Voix".into(), "ElevenLabs".into(), true, Page::Voice));
        nodes.push(("Écoute".into(), format!("Whisper {} · {}", s.voice.stt_device, if s.voice.endpoint == "smart_turn" { "Smart Turn" } else { "silence" }), false, Page::Models));
        if !s.mail.gmail_address.is_empty() {
            nodes.push(("Gmail".into(), s.mail.gmail_address.clone(), true, Page::Connectors));
        }
        nodes.push(("Agenda".into(), format!("{:?}", s.calendar.source).to_lowercase(), !matches!(s.calendar.source, CalendarSource::Mac), Page::Connectors));
        if self.secrets.contains(names::GOCARDLESS_SECRET_ID) {
            nodes.push(("Banque".into(), "GoCardless".into(), true, Page::Connectors));
        }
        if self.secrets.contains(names::GITHUB_TOKEN) {
            nodes.push(("GitHub".into(), s.github.login.clone(), true, Page::Connectors));
        }
        let engines: Vec<String> = self.engines_view().into_iter().filter(|e| e.enabled).map(|e| e.label).collect();
        nodes.push(("Internet".into(), if engines.is_empty() { "lecture de pages".into() } else { format!("{} + lecture", engines.join(", ")) }, true, Page::Connectors));
        if !s.markets.watchlist.is_empty() {
            nodes.push(("Marchés".into(), format!("{} valeur(s)", s.markets.watchlist.len()), true, Page::Connectors));
        }
        for m in &s.mcp {
            nodes.push((format!("MCP {}", m.name), if m.enabled { "activé".into() } else { "désactivé".into() }, matches!(m.transport, McpTransport::Http { .. }), Page::Mcp));
        }
        if !s.phone.linphone_to.is_empty() {
            nodes.push(("Linphone".into(), s.phone.linphone_to.clone(), true, Page::Phone));
        }
        if !s.phone.ovh_login.is_empty() {
            nodes.push(("Ligne OVH".into(), s.phone.mobile_to.clone(), true, Page::Phone));
        }
        let (w, h) = (600.0_f32, 440.0_f32);
        let (cxp, cyp) = (w / 2.0, h / 2.0);
        let n = nodes.len().max(1);
        let pos: Vec<(f32, f32)> = (0..nodes.len()).map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / n as f32;
            (cxp + 220.0 * a.cos(), cyp + 170.0 * a.sin())
        }).collect();
        let lines = pos.clone();
        let cloud_flags: Vec<bool> = nodes.iter().map(|n| n.2).collect();
        let canvas = gpui_kit::canvas(
            move |_, _, _| (),
            move |bounds: Bounds<gpui_kit::Pixels>, _, window, _| {
                let o = bounds.origin;
                for ((x, y), cloud) in lines.iter().zip(cloud_flags.iter()) {
                    let mut b = gpui_kit::PathBuilder::stroke(px(1.0));
                    b.move_to(point(o.x + px(cxp), o.y + px(cyp)));
                    b.line_to(point(o.x + px(*x), o.y + px(*y)));
                    if let Ok(p) = b.build() {
                        window.paint_path(p, if *cloud { rgba(0xff9f0a66) } else { rgba(0x30d15866) });
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let node = |id: String, title: String, sub: String, cloud: bool, x: f32, y: f32, page: Page, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(id))
                .absolute()
                .left(px(x - 70.0))
                .top(px(y - 24.0))
                .w(px(140.0))
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(9.0))
                .bg(c_card())
                .border(px(1.0))
                .border_color(if cloud { rgba(0xff9f0a99) } else { rgba(0x30d15899) })
                .cursor_pointer()
                .hover(|d| d.bg(rgba(0xffffff14)))
                .child(div().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_size(px(10.0)).text_color(c_muted()).truncate().child(format!("{} · {sub}", if cloud { "en ligne" } else { "local" })))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.page = page;
                    cx.notify();
                }))
        };
        let mut board = div().relative().w(px(w)).h(px(h)).child(canvas).child(
            div()
                .absolute()
                .left(px(cxp - 60.0))
                .top(px(cyp - 26.0))
                .w(px(120.0))
                .h(px(52.0))
                .rounded(px(26.0))
                .bg(c_accent())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child("Alfred"))
                .child(div().text_size(px(10.0)).child("noyau")),
        );
        for (i, ((title, sub, cloud, page), (x, y))) in nodes.into_iter().zip(pos).enumerate() {
            board = board.child(node(format!("map-{i}"), title, sub, cloud, x, y, page, cx));
        }
        vec![
            board.into_any_element(),
            div().px(px(4.0)).text_size(px(11.0)).text_color(c_muted()).child("Vert : local (rien ne sort de chez vous). Orange : service en ligne. Un clic ouvre le réglage ; l'état et les latences sont dans Alfred Medic.").into_any_element(),
        ]
    }

    fn privacy(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        // identifiants de sites pour le navigateur d'Alfred : une paire de secrets par site
        let mut sites = vec![self.text_row("sites", "Sites", "Séparés par des virgules, ex. impots.gouv.fr, ameli.fr.", s.browser.sites.join(", "), |s, v| {
            s.browser.sites = v.split(',').map(|x| x.trim().trim_start_matches("https://").trim_start_matches("www.").trim_end_matches('/').to_lowercase()).filter(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))).collect();
        }, window, cx)];
        for site in &s.browser.sites {
            sites.push(self.secret_row(format!("site:{site}:login"), &format!("{site} : identifiant"), window, cx));
            sites.push(self.secret_row(format!("site:{site}:password"), &format!("{site} : mot de passe"), window, cx));
        }
        let pol = if s.brain.sensitive_policy == SensitivePolicy::Anonymize { "anonymize" } else { "ask" };
        vec![
            group(Some("Données sensibles vers le cloud"), vec![
                self.segmented_row("policy", "Politique", "Mails, banque et outils sensibles.", &[("ask", "Demander"), ("anonymize", "Pseudonymiser")], pol, |s, v| s.brain.sensitive_policy = if v == "anonymize" { SensitivePolicy::Anonymize } else { SensitivePolicy::Ask }, cx),
            ], Some("« Demander » bloque l'envoi jusqu'à votre accord. « Pseudonymiser » remplace noms, adresses et numéros en local avant l'envoi.")),
            group(Some("Identifiants de sites"), sites, Some("Pour le navigateur d'Alfred : le noyau les remplit lui-même sur ce site seulement ; le modèle ne les voit jamais. ⚠️ Pas de carte bancaire.")),
            div()
                .id("to-map")
                .flex()
                .items_center()
                .gap(px(10.0))
                .p(px(12.0))
                .rounded(px(10.0))
                .bg(c_card())
                .cursor_pointer()
                .hover(|d| d.bg(rgba(0xffffff0a)))
                .child(div().flex_1().text_size(px(12.0)).text_color(c_muted()).child("Ce qui sort de chez vous, service par service :"))
                .child(div().text_size(px(12.0)).text_color(c_accent()).child("Carte des connexions ›"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.page = Page::Map;
                    cx.notify();
                }))
                .into_any_element(),
        ]
    }
}

/// Fiches deux par ligne.
fn tiles(cards: Vec<AnyElement>) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let mut it = cards.into_iter();
    while let Some(a) = it.next() {
        let b = it.next().unwrap_or_else(|| div().flex_1().into_any_element());
        out.push(div().w_full().flex().gap(px(12.0)).child(a).child(b).into_any_element());
    }
    out
}

/// Pastille d'état (« Connecté », « À configurer »…).
fn pill(text: &str, color: Rgba) -> AnyElement {
    let bg = Rgba { a: 0.16, ..color };
    div().px(px(8.0)).py(px(2.0)).rounded_full().bg(bg).text_size(px(11.0)).font_weight(FontWeight::MEDIUM).text_color(color).child(text.to_string()).into_any_element()
}

/// Ligne d'Alfred Medic : pastille d'état, nom, lieu, latence, détail.
fn health_row(name: &str, place: &str, health: Health, latency: Option<u32>, detail: &str, cloud: Option<bool>) -> AnyElement {
    let color = match health {
        Health::Ok => c_success(),
        Health::Warn => c_warning(),
        Health::Down => c_danger(),
        Health::Off => rgb(0x8e8e93),
    };
    let mut caption = String::new();
    if !place.is_empty() {
        caption.push_str(place);
    }
    if let Some(c) = cloud {
        if !caption.is_empty() {
            caption.push_str(" · ");
        }
        caption.push_str(if c { "en ligne" } else { "local" });
    }
    if !detail.is_empty() {
        if !caption.is_empty() {
            caption.push_str(" · ");
        }
        caption.push_str(detail);
    }
    div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(8.0))
        .child(div().size(px(9.0)).rounded_full().bg(color))
        .child(div().flex_1().flex().flex_col().gap(px(2.0)).child(div().text_size(px(13.0)).child(name.to_string())).child(div().text_size(px(11.0)).text_color(c_muted()).child(caption)))
        .child(div().text_size(px(12.0)).text_color(c_muted()).child(latency.map(|l| format!("{l} ms")).unwrap_or_default()))
        .into_any_element()
}

/// Bloc d'attente (données en route depuis le noyau).
fn loading(text: &str) -> AnyElement {
    group(None, vec![div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child(text.to_string()).into_any_element()], None)
}

fn matches_query(p: Page, q: &str) -> bool {
    q.is_empty() || p.title().to_lowercase().contains(q) || p.keywords().contains(q)
}

// ------------------------------------------------------------------ éléments

fn row(title: &str, caption: &str, control: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(ds::S4))
        .px(px(ds::S4))
        .min_h(px(52.0))
        .py(px(ds::S3))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(ds::BODY.size)).line_height(px(ds::BODY.line)).child(title.to_string()))
                .when(!caption.is_empty(), |d| d.child(div().text_size(px(ds::CAPTION.size)).line_height(px(ds::CAPTION.line)).text_color(c_muted()).child(caption.to_string()))),
        )
        .child(div().flex_none().max_w(px(320.0)).child(control))
        .into_any_element()
}

fn group(title: Option<&str>, rows: Vec<AnyElement>, footer: Option<&str>) -> AnyElement {
    let n = rows.len();
    div()
        .flex()
        .flex_col()
        .gap(px(ds::S2))
        .when_some(title, |d, t| d.child(div().px(px(ds::S1)).text_size(px(ds::CAPTION.size)).font_weight(FontWeight::SEMIBOLD).text_color(c_muted()).child(t.to_uppercase())))
        .child(
            ds::components::panel(ds::RADIUS_CARD, &P)
                .flex()
                .flex_col()
                .overflow_hidden()
                .children(rows.into_iter().enumerate().map(move |(i, r)| {
                    div().when(i + 1 < n, |d| d.border_b(px(ds::HAIRLINE)).border_color(c_sep())).child(r)
                })),
        )
        .when_some(footer, |d, f| d.child(div().px(px(ds::S1)).text_size(px(ds::CAPTION.size)).line_height(px(ds::CAPTION.line)).text_color(c_muted()).child(f.to_string())))
        .into_any_element()
}

/// Interrupteur du design system.
fn toggle(id: impl Into<ElementId>, on: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    ds::components::toggle(id, if on { 1.0 } else { 0.0 }, &P)
}

/// Petit bouton des lignes de réglage : même matière que les boutons du design system, en plus compact (32 px).
fn small_button(id: impl Into<ElementId>, label: &str, primary: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    let base = div()
        .id(id)
        .relative()
        .h(px(32.0))
        .px(px(ds::S4 - 2.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .border(px(ds::BORDER))
        .text_size(px(ds::CAPTION.size))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(label.to_string());
    if primary {
        let (hover, hover_border, pressed) = (P.button_fill(true), P.button_border_hover, P.button_fill_pressed());
        base.bg(P.button_fill(false))
            .border_color(P.button_border)
            .shadow(vec![ds::components::inner_highlight(P.button_bevel)])
            .text_color(P.on_accent)
            .font_weight(FontWeight::SEMIBOLD)
            .hover(move |s| s.bg(hover).border_color(hover_border))
            .active(move |s| s.top(px(1.0)).bg(pressed))
    } else {
        let (hover, hover_border) = (P.secondary_hover, P.line_strong);
        base.bg(P.secondary_fill)
            .border_color(P.secondary_border)
            .shadow(vec![ds::components::inner_highlight(P.secondary_bevel)])
            .text_color(P.secondary_text)
            .hover(move |s| s.bg(hover).border_color(hover_border))
            .active(|s| s.top(px(1.0)).opacity(0.85))
    }
}

fn step_button(id: impl Into<ElementId>, label: &'static str) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .w(px(30.0))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(15.0))
        .text_color(c_muted())
        .rounded(px(7.0))
        .hover(|s| s.bg(P.secondary_hover).text_color(c_text()))
        .cursor_pointer()
        .child(label)
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().to_lowercase();
        let page = self.page;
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
            .children(Page::MAIN.into_iter().filter(|p| matches_query(*p, &query) || (*p == Page::Advanced && !query.is_empty() && Page::ADVANCED.iter().any(|a| matches_query(*a, &query)))).flat_map(|p| {
                let mut items = vec![self.nav_item(p, page, cx)];
                // pages techniques : sous « Avancé », seulement quand on y est ou qu'une recherche les vise
                if p == Page::Advanced && (page == Page::Advanced || page.is_advanced() || !query.is_empty()) {
                    items.extend(Page::ADVANCED.into_iter().filter(|a| matches_query(*a, &query)).map(|a| div().pl(px(ds::S4)).child(self.nav_item(a, page, cx)).into_any_element()));
                }
                items
            }));

        let groups = match page {
            Page::Account => self.account_page(window, cx),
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
        };
        let groups = if self.loaded || matches!(page, Page::Devices | Page::Medic | Page::Home | Page::Account | Page::Mail | Page::Advanced) { groups } else { vec![loading("Connexion au noyau…")] };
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
        _ => return None,
    })
}

/// « 2027-05-28 » → « 28/05/2027 ».
fn fr_date(iso: &str) -> String {
    let p: Vec<&str> = iso.split('-').collect();
    if p.len() == 3 { format!("{}/{}/{}", p[2], p[1], p[0]) } else { iso.to_string() }
}
