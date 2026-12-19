//! Modèle du HUD : ce qu'Alfred montre à l'écran pendant qu'il parle.
//!
//! Le moteur envoie des [`HudCommand`] à l'interface ; l'interface renvoie des [`HudEvent`] (clic de validation,
//! carte écartée). Aucun texte de conversation n'est jamais affiché : seulement des cartes d'information.

use serde::{Deserialize, Serialize};

use std::time::{Duration, Instant};

use crate::linger::{self, Linger};
use crate::ui::{MAX_SURFACES, MAX_TRANSIENT, Surface, UiMessage, Zone};

/// État d'Alfred, affiché par la pastille en haut de l'écran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    /// HUD caché.
    #[default]
    Idle,
    /// Alfred écoute (après « Alfred » ou pendant un tour de parole de Monsieur).
    Listening,
    /// Alfred réfléchit (requête au cerveau en cours).
    Thinking,
    /// Alfred parle.
    Speaking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    #[default]
    Info,
    Weather,
    Agenda,
    Mail,
    Finance,
    Task,
    Alert,
    Github,
}

impl CardKind {
    pub fn parse(s: &str) -> Self {
        match s {
            "weather" | "meteo" => Self::Weather,
            "agenda" | "calendar" => Self::Agenda,
            "mail" => Self::Mail,
            "finance" | "bank" => Self::Finance,
            "task" | "tache" | "liste" => Self::Task,
            "alert" | "alerte" => Self::Alert,
            "github" => Self::Github,
            _ => Self::Info,
        }
    }
}

/// Une ligne de carte : libellé discret à gauche (heure, montant…), texte à droite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    #[serde(default)]
    pub label: String,
    pub text: String,
    /// Ligne mise en avant (accent bleu) : prochain rendez-vous, montant critique…
    #[serde(default)]
    pub emphasis: bool,
}

impl Row {
    pub fn new(label: impl Into<String>, text: impl Into<String>) -> Self {
        Self { label: label.into(), text: text.into(), emphasis: false }
    }
    pub fn text(text: impl Into<String>) -> Self {
        Self::new("", text)
    }
    pub fn emphasis(mut self) -> Self {
        self.emphasis = true;
        self
    }
}

/// Contenu visuel d'une carte.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Body {
    Rows { rows: Vec<Row> },
    /// Grand chiffre (température, solde…) avec une légende.
    Metric { value: String, unit: String, caption: String },
    /// Courbe simple (solde projeté, températures de la journée…).
    Chart { points: Vec<f64>, labels: Vec<String>, threshold: Option<f64> },
    /// Barre de progression (0.0 – 1.0).
    Progress { value: f32, caption: String },
    /// Météo en tuiles : maintenant, pluie à venir, jours suivants (écart de température en barres).
    Weather {
        #[serde(default)]
        now: Option<f64>,
        condition: String,
        /// Pictogramme (☀︎, ⛅︎, ☁︎, ☂︎, ❄︎, ⚡︎…).
        icon: String,
        #[serde(default)]
        rain: Option<Rain>,
        days: Vec<WeatherDay>,
    },
    /// Calendrier du mois, interactif : un jour cliqué montre ses rendez-vous.
    Calendar {
        /// Aujourd'hui, `AAAA-MM-JJ`.
        today: String,
        events: Vec<CalItem>,
    },
    /// Trésorerie : solde, solde à l'échéance, mouvements à venir.
    Movements {
        balance: f64,
        projected: f64,
        /// Échéance de la projection (« 6 déc. »).
        until: String,
        #[serde(default)]
        threshold: Option<f64>,
        items: Vec<Movement>,
    },
    /// Alarmes et rappels, façon Réveil : grandes heures, répétition, interrupteur par alarme.
    Alarms { items: Vec<AlarmItem> },
    /// La réponse à une question de Monsieur, seule, mise en forme (le reste reste dans la source).
    Answer {
        answer: String,
        #[serde(default)]
        detail: String,
        #[serde(default)]
        source: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlarmItem {
    /// Identifiant court (8 caractères), renvoyé par l'interrupteur.
    pub id: String,
    /// Alarme (sonne) ou simple rappel.
    pub alarm: bool,
    /// « 07:00 ».
    pub time: String,
    /// Vide aujourd'hui, « demain », « sam. 6 déc. »…
    #[serde(default)]
    pub when: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub daily: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rain {
    /// Heure de début (« 18:00 »).
    pub at: String,
    pub pct: i64,
    #[serde(default)]
    pub mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherDay {
    /// « Auj. », « Mar. »…
    pub label: String,
    pub icon: String,
    pub lo: f64,
    pub hi: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalItem {
    /// `AAAA-MM-JJ`.
    pub date: String,
    /// « 12:30 », ou vide pour la journée entière.
    #[serde(default)]
    pub time: String,
    pub title: String,
    #[serde(default)]
    pub place: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Movement {
    /// « 1 déc. ».
    pub date: String,
    pub label: String,
    pub amount: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub kind: CardKind,
    pub title: String,
    #[serde(default)]
    pub meta: String,
    pub body: Vec<Body>,
}

pub const MAX_TITLE: usize = 80;
pub const MAX_ROWS: usize = 8;
pub const MAX_TEXT: usize = 140;
pub const MAX_POINTS: usize = 96;
pub const MAX_CARDS: usize = 6;

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

impl Card {
    pub fn new(id: impl Into<String>, kind: CardKind, title: impl Into<String>) -> Self {
        Self { id: id.into(), kind, title: title.into(), meta: String::new(), body: Vec::new() }
    }
    pub fn meta(mut self, meta: impl Into<String>) -> Self {
        self.meta = meta.into();
        self
    }
    pub fn rows(mut self, rows: Vec<Row>) -> Self {
        self.body.push(Body::Rows { rows });
        self
    }
    pub fn metric(mut self, value: impl Into<String>, unit: impl Into<String>, caption: impl Into<String>) -> Self {
        self.body.push(Body::Metric { value: value.into(), unit: unit.into(), caption: caption.into() });
        self
    }
    pub fn chart(mut self, points: Vec<f64>, labels: Vec<String>, threshold: Option<f64>) -> Self {
        self.body.push(Body::Chart { points, labels, threshold });
        self
    }
    pub fn progress(mut self, value: f32, caption: impl Into<String>) -> Self {
        self.body.push(Body::Progress { value, caption: caption.into() });
        self
    }
    /// Ajoute un contenu quelconque (météo en tuiles, calendrier, mouvements, réponse).
    pub fn with(mut self, body: Body) -> Self {
        self.body.push(body);
        self
    }

    /// Borne les tailles : une carte venue du LLM ne peut pas saturer l'écran ni la mémoire.
    pub fn sanitized(mut self) -> Self {
        self.title = clip(&self.title, MAX_TITLE);
        self.meta = clip(&self.meta, 40);
        self.body.truncate(4);
        for b in &mut self.body {
            match b {
                Body::Rows { rows } => {
                    rows.truncate(MAX_ROWS);
                    for r in rows {
                        r.label = clip(&r.label, 24);
                        r.text = clip(&r.text, MAX_TEXT);
                    }
                }
                Body::Metric { value, unit, caption } => {
                    *value = clip(value, 16);
                    *unit = clip(unit, 8);
                    *caption = clip(caption, MAX_TEXT);
                }
                Body::Chart { points, labels, threshold } => {
                    points.retain(|p| p.is_finite());
                    points.truncate(MAX_POINTS);
                    labels.truncate(MAX_POINTS);
                    for l in labels.iter_mut() {
                        *l = clip(l, 8);
                    }
                    if threshold.is_some_and(|t| !t.is_finite()) {
                        *threshold = None;
                    }
                }
                Body::Progress { value, caption } => {
                    *value = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
                    *caption = clip(caption, MAX_TEXT);
                }
                Body::Weather { now, condition, icon, rain, days } => {
                    *now = now.filter(|t| t.is_finite());
                    *condition = clip(condition, 40);
                    *icon = clip(icon, 3);
                    if let Some(r) = rain {
                        r.at = clip(&r.at, 8);
                        r.pct = r.pct.clamp(0, 100);
                        if !r.mm.is_finite() {
                            r.mm = 0.0;
                        }
                    }
                    days.retain(|d| d.lo.is_finite() && d.hi.is_finite());
                    days.truncate(7);
                    for d in days.iter_mut() {
                        d.label = clip(&d.label, 6);
                        d.icon = clip(&d.icon, 3);
                    }
                }
                Body::Calendar { today, events } => {
                    *today = clip(today, 10);
                    events.truncate(120);
                    for e in events.iter_mut() {
                        e.date = clip(&e.date, 10);
                        e.time = clip(&e.time, 5);
                        e.title = clip(&e.title, MAX_TEXT);
                        e.place = clip(&e.place, 80);
                    }
                }
                Body::Movements { balance, projected, until, threshold, items } => {
                    if !balance.is_finite() {
                        *balance = 0.0;
                    }
                    if !projected.is_finite() {
                        *projected = *balance;
                    }
                    *until = clip(until, 16);
                    *threshold = threshold.filter(|t| t.is_finite());
                    items.retain(|m| m.amount.is_finite());
                    items.truncate(MAX_ROWS);
                    for m in items.iter_mut() {
                        m.date = clip(&m.date, 10);
                        m.label = clip(&m.label, 60);
                    }
                }
                Body::Alarms { items } => {
                    items.truncate(MAX_ROWS);
                    for a in items.iter_mut() {
                        a.id = clip(&a.id, 8);
                        a.time = clip(&a.time, 5);
                        a.when = clip(&a.when, 16);
                        a.label = clip(&a.label, 60);
                    }
                }
                Body::Answer { answer, detail, source } => {
                    *answer = clip(answer, 160);
                    *detail = clip(detail, 400);
                    *source = clip(source, 80);
                }
            }
        }
        self
    }
}

/// Demande de validation d'une action (clic ou « je confirme » à voix haute).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Confirm {
    pub action_id: String,
    pub text: String,
    /// Action préparée par Alfred de lui-même : pas de compte à rebours de 15 s, la carte reste jusqu'à la
    /// décision ou l'expiration fixée par le moteur (puis l'action repasse au briefing).
    #[serde(default)]
    pub lasting: bool,
    /// Aperçu (texte du brouillon), affiché sous le résumé.
    #[serde(default)]
    pub detail: String,
}

/// Ordres du moteur vers l'interface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "c", content = "v", rename_all = "snake_case")]
pub enum HudCommand {
    /// Le noyau a changé des réglages (à la voix, ou une annulation) : le client les relit.
    SettingsChanged,
    Presence(Presence),
    /// Niveau sonore de la voix en cours (0.0 – 1.0), pour animer l'onde.
    Level(f32),
    Show(Card),
    Remove(String),
    /// Interface composée par Alfred (A2UI, voir [`crate::ui`]).
    Ui(UiMessage),
    Confirm(Confirm),
    ConfirmDone(String),
    Clear,
    /// Fin de conversation : tout s'efface sauf les surfaces qu'Alfred a demandé de garder.
    ClearTransient,
    /// Ouvre la fenêtre de réglages.
    OpenSettings,
    /// Ouvre les réglages sur une page (`mcp`, `memoire`…), relus depuis le disque ; `focus` : élément à
    /// mettre en avant (nom d'un serveur MCP qu'Alfred vient de préparer).
    OpenSettingsAt { page: String, focus: String },
    /// Aperçu d'un fichier de Monsieur sur l'appareil (Quick Look), en lecture seule.
    Preview { path: String },
    /// Geste sur le système de l'appareil (appel, message, app, Raccourci, son, musique), revérifié sur place.
    System(crate::system::SystemCommand),
    /// Période d'apprentissage du début : avancement (0 à 1), et si Alfred regarde en ce moment.
    Learning { progress: f32, watching: bool },
    /// Persistance apprise des cartes (relue au démarrage, voir [`crate::linger`]).
    Linger(Linger),
    /// Relier un service en un clic (demandé à la voix) : l'appareil ouvre la page du fournisseur dans le
    /// navigateur du système (jamais celui d'Alfred), attend le retour sur 127.0.0.1 et le transmet au noyau,
    /// puis répond par [`HudEvent::ConnectEnded`]. `provider` : `google` ; `purpose` : `mail` ou `mail_add`.
    Connect { provider: String, purpose: String },
}

/// Retours de l'interface vers le moteur.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "e", content = "v", rename_all = "snake_case")]
pub enum HudEvent {
    Decide { action_id: String, approve: bool },
    /// La carte de confirmation est réellement à l'écran (fenêtre ouverte) : la voix peut valider après un court
    /// délai de sécurité, jamais avant ni en arrière-plan.
    ConfirmShown(String),
    /// La carte de confirmation a quitté l'écran.
    ConfirmHidden(String),
    Dismiss(String),
    /// Geste sur une carte du HUD : `dismiss` (glissée), `pin` (épinglée), `hover` (regardée) ; noté pour
    /// qu'Alfred apprenne ce qui sert.
    Gesture { surface: String, gesture: String },
    /// Clic sur un bouton (ou une case) d'une surface composée par Alfred : contexte résolu par le HUD.
    Action { surface: String, component: String, name: String, context: serde_json::Value },
    /// Raccourci ⌥ Espace ou entrée de menu « Parler à Alfred ».
    Summon,
    /// Fin forcée de la conversation (Échap).
    Hush,
    /// Case « À la maison » de la barre de menu.
    SetHome(bool),
    /// Rejoue les cartes de démonstration.
    Demo,
    /// Ouvrir la fenêtre de réglages (géré par l'interface).
    OpenSettings,
    /// Menu « Administration… » : Réglages, page Administration (comptes administrateurs).
    OpenAdmin,
    SettingsSaved,
    /// La persistance apprise des cartes a changé : à garder dans les préférences locales.
    Linger(Linger),
    /// Fin d'une connexion en un clic lancée par [`HudCommand::Connect`] : `ok` faux si Monsieur a refusé ou fermé
    /// la page, si le délai est passé ou si le retour a échoué (`error` : raison, jamais de code ni de jeton).
    ConnectEnded { provider: String, ok: bool, error: String },
    Quit,
}

/// État courant du HUD, tenu par l'interface (et rejouable pour un HUD rouvert).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HudState {
    pub presence: Presence,
    pub level: f32,
    pub cards: Vec<Card>,
    pub confirm: Option<Confirm>,
    /// Surfaces composées par Alfred, de la plus ancienne à la plus récente.
    pub surfaces: Vec<Surface>,
    /// Échéances des surfaces à durée limitée.
    pub expires: Vec<(String, std::time::Instant)>,
    /// Carte sous la souris : elle ne disparaît pas tant qu'on la regarde.
    pub hovered: Option<String>,
    /// Persistance apprise après le départ d'Alfred.
    pub linger: Linger,
    /// La persistance a changé depuis le dernier envoi au moteur.
    pub linger_dirty: bool,
    /// Arrivée de chaque carte et surface affichée.
    shown_at: Vec<(String, Instant)>,
    /// Cartes restées après le départ d'Alfred, pas encore regardées.
    lingering: Vec<String>,
    /// Départ d'Alfred (fin de la conversation), tant que des cartes restent.
    left_at: Option<Instant>,
    /// Types de cartes disparues après le départ d'Alfred, et quand (redemandées sous 2 min : parties trop tôt).
    gone: Vec<(String, Instant)>,
}

fn local_moment() -> &'static str {
    use chrono::Timelike;
    linger::moment(chrono::Local::now().hour())
}

/// Contenu dense, long à lire : agenda, trésorerie, longue liste.
fn dense_card(c: &Card) -> bool {
    c.body.iter().any(|b| match b {
        Body::Calendar { events, .. } => !events.is_empty(),
        Body::Movements { items, .. } => items.len() >= 3,
        Body::Alarms { items } => items.len() >= 3,
        Body::Rows { rows } => rows.len() >= 5,
        _ => false,
    })
}

fn dense_surface(s: &Surface) -> bool {
    s.components.len() >= 12
}

fn has_timer(s: &Surface) -> bool {
    s.components.iter().any(|c| matches!(c.kind, crate::ui::Kind::Countdown { .. }))
}

impl HudState {
    /// Applique un ordre ; renvoie `true` si l'affichage change.
    pub fn apply(&mut self, cmd: HudCommand) -> bool {
        match cmd {
            HudCommand::Presence(p) => {
                let changed = self.presence != p;
                if p != Presence::Idle && self.left_at.take().is_some() {
                    // Alfred revient : les cartes restées repartiront avec lui
                    let back = std::mem::take(&mut self.lingering);
                    self.expires.retain(|(i, _)| !back.contains(i) || self.surfaces.iter().any(|s| &s.id == i && s.place.ttl.is_some()));
                }
                self.presence = p;
                if p != Presence::Speaking {
                    self.level = 0.0;
                }
                changed
            }
            HudCommand::Level(l) => {
                let l = if l.is_finite() { l.clamp(0.0, 1.0) } else { 0.0 };
                let changed = (self.level - l).abs() > 0.02;
                self.level = l;
                changed
            }
            HudCommand::Show(card) => {
                let card = card.sanitized();
                if let Some(c) = self.cards.iter_mut().find(|c| c.id == card.id) {
                    *c = card; // mise à jour en place, sans clignoter
                } else {
                    self.arrived(&card.id);
                    self.cards.push(card);
                    if self.cards.len() > MAX_CARDS {
                        self.cards.remove(0);
                    }
                }
                true
            }
            HudCommand::Remove(id) => {
                let n = self.cards.len();
                self.cards.retain(|c| c.id != id);
                self.forget(&id);
                n != self.cards.len()
            }
            HudCommand::Confirm(c) => {
                self.confirm = Some(Confirm { text: clip(&c.text, 240), ..c });
                true
            }
            HudCommand::ConfirmDone(id) => {
                if self.confirm.as_ref().is_some_and(|c| c.action_id == id) {
                    self.confirm = None;
                    true
                } else {
                    false
                }
            }
            HudCommand::Ui(msg) => self.apply_ui(msg),
            HudCommand::Clear => {
                // la persistance apprise survit à tout effacement
                let (linger, linger_dirty) = (std::mem::take(&mut self.linger), self.linger_dirty);
                *self = Self { linger, linger_dirty, ..Self::default() };
                true
            }
            HudCommand::ClearTransient => {
                self.alfred_left(Instant::now(), local_moment());
                true
            }
            HudCommand::Linger(l) => {
                self.linger = l;
                false
            }
            HudCommand::OpenSettings | HudCommand::OpenSettingsAt { .. } | HudCommand::Preview { .. } | HudCommand::System(_) | HudCommand::Learning { .. } | HudCommand::SettingsChanged | HudCommand::Connect { .. } => false,
        }
    }

    fn apply_ui(&mut self, msg: UiMessage) -> bool {
        let id = msg.surface_id().to_string();
        match msg {
            UiMessage::Create { surface } => {
                let surface = surface.sanitized();
                self.schedule(&surface);
                if let Some(s) = self.surfaces.iter_mut().find(|s| s.id == id) {
                    *s = surface;
                } else {
                    self.arrived(&id);
                    self.surfaces.push(surface);
                    if self.surfaces.len() > MAX_SURFACES {
                        let old = self.surfaces.remove(0);
                        self.expires.retain(|(i, _)| *i != old.id);
                    }
                    // peu de choses à la fois : au-delà de 3 cartes passagères, la plus ancienne laisse sa place
                    let transient = |s: &Surface| !s.place.keep && s.place.zone != Zone::Full;
                    while self.surfaces.iter().filter(|s| transient(s)).count() > MAX_TRANSIENT {
                        let Some(i) = self.surfaces.iter().position(&transient) else { break };
                        let old = self.surfaces.remove(i);
                        self.expires.retain(|(x, _)| *x != old.id);
                    }
                }
                true
            }
            UiMessage::Update { components, .. } => match self.surfaces.iter_mut().find(|s| s.id == id) {
                Some(s) => {
                    s.merge(components);
                    *s = s.clone().sanitized();
                    true
                }
                None => false,
            },
            UiMessage::Data { path, value, .. } => match self.surfaces.iter_mut().find(|s| s.id == id) {
                Some(s) => {
                    s.set_data(&path, value);
                    true
                }
                None => false,
            },
            UiMessage::Place { place, .. } => {
                let Some(s) = self.surfaces.iter_mut().find(|s| s.id == id) else { return false };
                s.place = place.sanitized();
                let s = s.clone();
                self.schedule(&s);
                true
            }
            UiMessage::Delete { .. } => {
                let n = self.surfaces.len();
                self.surfaces.retain(|s| s.id != id);
                self.expires.retain(|(i, _)| *i != id);
                self.forget(&id);
                n != self.surfaces.len()
            }
        }
    }

    fn schedule(&mut self, s: &Surface) {
        self.expires.retain(|(i, _)| *i != s.id);
        if let Some(t) = s.place.ttl {
            self.expires.push((s.id.clone(), std::time::Instant::now() + std::time::Duration::from_secs(t as u64)));
        }
    }

    /// Une carte arrive : notée ; si son type a disparu il y a moins de 2 min, elle était partie trop tôt.
    fn arrived(&mut self, id: &str) {
        let now = Instant::now();
        self.shown_at.retain(|(i, _)| i != id);
        self.shown_at.push((id.to_string(), now));
        let kind = linger::kind_of(id);
        self.gone.retain(|(_, t)| now.duration_since(*t).as_millis() < linger::REASK_MS);
        if let Some(i) = self.gone.iter().position(|(k, _)| *k == kind) {
            self.gone.remove(i);
            self.linger_dirty |= self.linger.longer(&kind, local_moment());
        }
    }

    fn forget(&mut self, id: &str) {
        self.shown_at.retain(|(i, _)| i != id);
        self.lingering.retain(|i| i != id);
    }

    /// Départ d'Alfred : par défaut tout part avec lui, sauf les surfaces à garder, la confirmation en attente, le
    /// minuteur actif, la carte survolée, le contenu dense (20 s de lecture au moins) et ce que la persistance
    /// apprise retient ; chaque carte reste au moins 4 s après son arrivée.
    pub fn alfred_left(&mut self, now: Instant, moment: &str) {
        self.presence = Presence::Idle;
        self.level = 0.0;
        self.lingering.clear();
        let mut stay: Vec<(String, Option<Instant>)> = Vec::new();
        let mut gone_kinds = Vec::new();
        let ids: Vec<(String, bool, bool, bool, Option<Instant>)> = self
            .cards
            .iter()
            .map(|c| (c.id.clone(), false, dense_card(c), false, None))
            .chain(self.surfaces.iter().map(|s| {
                let own = self.expires.iter().find(|(i, _)| *i == s.id).map(|(_, t)| *t);
                (s.id.clone(), s.place.keep, dense_surface(s), has_timer(s), own)
            }))
            .collect();
        for (id, keep, dense, timer, own) in ids {
            if keep {
                stay.push((id, own)); // gardée par Alfred : son échéance éventuelle ne change pas
                continue;
            }
            let kind = linger::kind_of(&id);
            let shown = self.shown_at.iter().find(|(i, _)| *i == id).map_or(now, |(_, t)| *t);
            let min = shown + Duration::from_millis(linger::MIN_SHOWN_MS);
            let mut secs = self.linger.get(&kind, moment);
            if dense {
                secs = secs.max(linger::DENSE_SECS);
            }
            let mut until = (now + Duration::from_secs(secs as u64)).max(min);
            if self.hovered.as_deref() == Some(id.as_str()) {
                until = until.max(now + Duration::from_secs(5));
            }
            if timer {
                // minuteur actif : il reste jusqu'à sa propre échéance (5 min au plus sans échéance)
                until = until.max(own.unwrap_or(now + Duration::from_secs(linger::MAX_SECS as u64)));
            }
            if until > now {
                self.lingering.push(id.clone());
                stay.push((id, Some(until)));
            } else {
                gone_kinds.push(kind);
            }
        }
        self.cards.retain(|c| stay.iter().any(|(i, _)| *i == c.id));
        self.surfaces.retain(|s| stay.iter().any(|(i, _)| *i == s.id));
        self.expires = stay.iter().filter_map(|(i, t)| t.map(|t| (i.clone(), t))).collect();
        self.shown_at.retain(|(i, _)| stay.iter().any(|(s, _)| s == i));
        self.gone.extend(gone_kinds.into_iter().map(|k| (k, now)));
        self.left_at = if self.lingering.is_empty() { None } else { Some(now) };
    }

    /// La souris passe sur une carte (ou la quitte) : une carte restée après Alfred et regardée restera plus
    /// longtemps la prochaine fois.
    pub fn hover(&mut self, id: Option<String>) {
        if let Some(i) = &id
            && let Some(p) = self.lingering.iter().position(|x| x == i)
        {
            self.lingering.remove(p);
            self.linger_dirty |= self.linger.longer(&linger::kind_of(i), local_moment());
        }
        self.hovered = id;
    }

    /// Carte congédiée d'un geste (surface ou carte d'information). Fermée aussitôt (moins de 3 s après son arrivée
    /// ou après le départ d'Alfred) : elle partira plus tôt la prochaine fois.
    pub fn dismiss(&mut self, id: &str) -> bool {
        let now = Instant::now();
        let quick_shown = self.shown_at.iter().find(|(i, _)| i == id).is_some_and(|(_, t)| now.duration_since(*t).as_millis() < linger::QUICK_MS);
        let quick_left = self.lingering.iter().any(|i| i == id) && self.left_at.is_some_and(|t| now.duration_since(t).as_millis() < linger::QUICK_MS);
        if quick_shown || quick_left {
            self.linger_dirty |= self.linger.shorter(&linger::kind_of(id), local_moment());
        }
        self.forget(id);
        let n = self.surfaces.len() + self.cards.len();
        self.surfaces.retain(|s| s.id != id);
        self.cards.retain(|c| c.id != id);
        self.expires.retain(|(i, _)| i != id);
        if self.hovered.as_deref() == Some(id) {
            self.hovered = None;
        }
        n != self.surfaces.len() + self.cards.len()
    }

    /// Carte épinglée : elle reste jusqu'à ce qu'on la congédie.
    pub fn pin(&mut self, id: &str) -> bool {
        if let Some(p) = self.lingering.iter().position(|x| x == id) {
            self.lingering.remove(p);
            self.linger_dirty |= self.linger.longer(&linger::kind_of(id), local_moment());
        }
        let Some(s) = self.surfaces.iter_mut().find(|s| s.id == id) else { return false };
        s.place.keep = true;
        s.place.ttl = None;
        self.expires.retain(|(i, _)| i != id);
        true
    }

    /// Chaque seconde : retire les surfaces échues ; `true` s'il faut redessiner (surface retirée, ou compte à
    /// rebours affiché).
    pub fn tick(&mut self, now: std::time::Instant) -> bool {
        // la carte regardée attend : son échéance est repoussée de quelques secondes
        if let Some(h) = &self.hovered {
            for (i, t) in self.expires.iter_mut() {
                if i == h && *t < now + std::time::Duration::from_secs(5) {
                    *t = now + std::time::Duration::from_secs(5);
                }
            }
        }
        let gone: Vec<String> = self.expires.iter().filter(|(_, t)| *t <= now).map(|(i, _)| i.clone()).collect();
        for id in &gone {
            self.surfaces.retain(|s| &s.id != id);
            self.cards.retain(|c| &c.id != id);
            if self.left_at.is_some() {
                self.gone.push((linger::kind_of(id), now));
            }
            self.forget(id);
        }
        self.expires.retain(|(_, t)| *t > now);
        if self.lingering.is_empty() && self.left_at.is_some() && self.expires.is_empty() {
            self.left_at = None;
        }
        !gone.is_empty() || self.surfaces.iter().any(|s| s.components.iter().any(|c| matches!(c.kind, crate::ui::Kind::Countdown { .. })))
    }

    /// Le HUD doit-il être visible ?
    pub fn visible(&self) -> bool {
        self.presence != Presence::Idle || !self.cards.is_empty() || self.confirm.is_some() || !self.surfaces.is_empty()
    }
}

/// Cartes de démonstration (lancement avec `--demo`).
pub fn demo_cards() -> Vec<Card> {
    let today = chrono::Local::now().date_naive();
    let day = |n: i64| (today + chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
    let ev = |n: i64, time: &str, title: &str, place: &str| CalItem { date: day(n), time: time.into(), title: title.into(), place: place.into() };
    vec![
        Card::new("meteo", CardKind::Weather, "Lyon").meta("maintenant").with(Body::Weather {
            now: Some(14.0),
            condition: "Éclaircies".into(),
            icon: "⛅︎".into(),
            rain: Some(Rain { at: "18:00".into(), pct: 70, mm: 2.0 }),
            days: vec![
                WeatherDay { label: "Auj.".into(), icon: "⛅︎".into(), lo: 9.0, hi: 15.0 },
                WeatherDay { label: "Lun.".into(), icon: "☂︎".into(), lo: 7.0, hi: 12.0 },
                WeatherDay { label: "Mar.".into(), icon: "☀︎".into(), lo: 10.0, hi: 17.0 },
                WeatherDay { label: "Mer.".into(), icon: "☁︎".into(), lo: 8.0, hi: 13.0 },
            ],
        }),
        Card::new("agenda", CardKind::Agenda, "Agenda").meta("3 rendez-vous aujourd'hui").with(Body::Calendar {
            today: day(0),
            events: vec![
                ev(0, "09:30", "Point équipe", "Visio"),
                ev(0, "12:30", "Déjeuner avec Claire", "Brasserie Georges"),
                ev(0, "16:00", "Dentiste", "Cabinet Bellecour"),
                ev(1, "10:00", "Réunion projet", ""),
                ev(2, "14:00", "Sport", "Salle Bellecour"),
                ev(-4, "20:00", "Dîner chez Paul", ""),
                ev(-10, "17:00", "Kiné", ""),
                ev(9, "11:00", "Banque", ""),
            ],
        }),
        Card::new("tresorerie", CardKind::Finance, "Trésorerie").meta("3 mouvements à venir").with(Body::Movements {
            balance: 1840.0,
            projected: 1325.0,
            until: "4 déc.".into(),
            threshold: Some(200.0),
            items: vec![
                Movement { date: "1 déc.".into(), label: "Loyer".into(), amount: -900.0 },
                Movement { date: "2 déc.".into(), label: "EDF".into(), amount: -95.0 },
                Movement { date: "4 déc.".into(), label: "Remboursement mutuelle".into(), amount: 480.0 },
            ],
        }),
        Card::new("rappels", CardKind::Task, "Alarmes et rappels").meta("4").with(Body::Alarms {
            items: vec![
                AlarmItem { id: "a1".into(), alarm: true, time: "07:00".into(), when: String::new(), label: "Travail".into(), daily: true, active: true },
                AlarmItem { id: "a2".into(), alarm: true, time: "09:30".into(), when: "sam. 6 déc.".into(), label: "Week-end".into(), daily: false, active: false },
                AlarmItem { id: "r1".into(), alarm: false, time: "14:00".into(), when: String::new(), label: "Appeler le garage".into(), daily: false, active: true },
                AlarmItem { id: "r2".into(), alarm: false, time: "09:00".into(), when: "demain".into(), label: "Sortir les poubelles".into(), daily: false, active: true },
            ],
        }),
        Card::new("reponse", CardKind::Info, "Musée des Confluences").with(Body::Answer {
            answer: "Ouvert jusqu'à 18 h 30".into(),
            detail: "Du mardi au dimanche, dès 10 h 30 ; nocturne le jeudi jusqu'à 22 h.".into(),
            source: "museedesconfluences.fr".into(),
        }),
    ]
}

/// Surfaces de démonstration (A2UI) : un dessin animé, une courbe, un compte à rebours, des boutons.
pub fn demo_surfaces() -> Vec<UiMessage> {
    let in_10 = (chrono::Utc::now() + chrono::Duration::minutes(10)).to_rfc3339();
    let msgs = serde_json::json!([
        {"version": "1.0", "createSurface": {"surfaceId": "trajet", "hud": {"zone": "centre", "largeur": 640, "importance": "important"},
            "dataModel": {"trace": [[45.7578, 4.8320], [45.7590, 4.8352], [45.7604, 4.8386], [45.7611, 4.8431], [45.7617, 4.8490], [45.7609, 4.8540], [45.7604, 4.8592]]},
            "components": [
                {"id": "root", "component": "Column", "children": ["entete", "carte", "pied"]},
                {"id": "entete", "component": "Row", "justify": "spaceBetween", "children": ["titre", "duree"]},
                {"id": "titre", "component": "Text", "text": "Trajet à vélo", "variant": "label"},
                {"id": "duree", "component": "Badge", "text": "15 min · 2,6 km", "tone": "accent"},
                {"id": "carte", "component": "Map", "height": 340, "route": {"@path": "/trace"}, "markers": [
                    {"at": [45.7578, 4.8320], "label": "Bellecour", "color": "accent"},
                    {"at": [45.7604, 4.8592], "label": "Part-Dieu", "color": "green"}
                ]},
                {"id": "pied", "component": "Text", "text": "Place Bellecour → Gare Part-Dieu", "variant": "caption"}
            ]}},
        {"version": "1.0", "createSurface": {"surfaceId": "recherche", "hud": {"zone": "bas_droite", "largeur": 420},
            "components": [
                {"id": "root", "component": "Column", "children": ["t", "r0"]},
                {"id": "t", "component": "Text", "text": "musée des Confluences horaires", "variant": "label"},
                {"id": "r0", "component": "Card", "child": "r0c"},
                {"id": "r0c", "component": "Column", "children": ["r0h", "r0x", "r0p"]},
                {"id": "r0h", "component": "Text", "text": "Musée des Confluences — Infos pratiques", "variant": "h3"},
                {"id": "r0x", "component": "Text", "text": "Ouvert du mardi au dimanche, de 10 h 30 à 18 h 30 ; nocturne le jeudi jusqu'à 22 h.", "variant": "caption"},
                {"id": "r0p", "component": "Row", "justify": "spaceBetween", "children": ["r0d", "r0o"]},
                {"id": "r0d", "component": "Text", "text": "museedesconfluences.fr", "variant": "muted"},
                {"id": "r0o", "component": "Button", "variant": "borderless", "child": "r0ot", "action": {"event": {"name": "ouvrir", "context": {"url": "https://www.museedesconfluences.fr/fr/infos-pratiques"}}}},
                {"id": "r0ot", "component": "Text", "text": "Ouvrir", "variant": "emphasis"}
            ]}},
        {"version": "1.0", "createSurface": {"surfaceId": "cac", "hud": {"zone": "gauche"},
            "dataModel": {"cours": 7432.18, "pts": [7390, 7402, 7380, 7415, 7428, 7420, 7432]},
            "components": [
                {"id": "root", "component": "Column", "children": ["entete", "chiffre", "courbe"]},
                {"id": "entete", "component": "Row", "justify": "spaceBetween", "children": ["nom", "var"]},
                {"id": "nom", "component": "Text", "text": "CAC 40", "variant": "label"},
                {"id": "var", "component": "Badge", "text": "+0,6 %", "tone": "green"},
                {"id": "chiffre", "component": "Metric", "value": {"@call": "formatNumber", "args": {"value": {"@path": "/cours"}, "decimals": 2}}, "unit": "pts", "caption": "Clôture à 17 h 30"},
                {"id": "courbe", "component": "Chart", "points": {"@path": "/pts"}, "labels": ["lun", "mar", "mer", "jeu", "ven", "lun", "mar"]}
            ]}},
        {"version": "1.0", "createSurface": {"surfaceId": "the", "hud": {"zone": "haut_droite", "duree": 600},
            "components": [
                {"id": "root", "component": "Column", "children": ["t", "c"]},
                {"id": "t", "component": "Text", "text": "Thé", "variant": "label"},
                {"id": "c", "component": "Countdown", "until": in_10, "caption": "infusion"}
            ]}},
        {"version": "1.0", "createSurface": {"surfaceId": "choix", "hud": {"zone": "bas", "largeur": 460},
            "dataModel": {"courses": [{"nom": "Pain", "fait": true}, {"nom": "Café", "fait": false}]},
            "components": [
                {"id": "root", "component": "Column", "children": ["q", "liste", "boutons"]},
                {"id": "q", "component": "Text", "text": "Je commande les courses manquantes ?", "variant": "h3"},
                {"id": "liste", "component": "List", "children": {"path": "/courses", "componentId": "item"}},
                {"id": "item", "component": "CheckBox", "label": {"@path": "nom"}, "value": {"@path": "fait"}},
                {"id": "boutons", "component": "Row", "justify": "end", "children": ["non", "oui"]},
                {"id": "non", "component": "Button", "child": "non_t", "action": {"event": {"name": "plus_tard"}}},
                {"id": "non_t", "component": "Text", "text": "Plus tard"},
                {"id": "oui", "component": "Button", "variant": "primary", "child": "oui_t", "action": {"event": {"name": "commander", "context": {"liste": {"@path": "/courses"}}}}},
                {"id": "oui_t", "component": "Text", "text": "Commander"}
            ]}}
    ]);
    msgs.as_array().into_iter().flatten().filter_map(|m| UiMessage::from_a2ui(m).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_updates_in_place_and_caps() {
        let mut s = HudState::default();
        for i in 0..10 {
            s.apply(HudCommand::Show(Card::new(format!("c{i}"), CardKind::Info, "x")));
        }
        assert_eq!(s.cards.len(), MAX_CARDS);
        assert_eq!(s.cards[0].id, "c4");
        s.apply(HudCommand::Show(Card::new("c9", CardKind::Info, "nouveau")));
        assert_eq!(s.cards.len(), MAX_CARDS);
        assert_eq!(s.cards.last().unwrap().title, "nouveau");
    }

    #[test]
    fn sanitize_bounds_everything() {
        let long = "x".repeat(500);
        let c = Card::new("a", CardKind::Info, long.clone())
            .rows((0..20).map(|_| Row::text(long.clone())).collect())
            .chart(vec![1.0, f64::NAN, 2.0], vec![], Some(f64::INFINITY))
            .progress(3.0, "");
        let c = c.sanitized();
        assert_eq!(c.title.chars().count(), MAX_TITLE);
        let Body::Rows { rows } = &c.body[0] else { panic!() };
        assert_eq!(rows.len(), MAX_ROWS);
        assert_eq!(rows[0].text.chars().count(), MAX_TEXT);
        assert_eq!(c.body[1], Body::Chart { points: vec![1.0, 2.0], labels: vec![], threshold: None });
        assert_eq!(c.body[2], Body::Progress { value: 1.0, caption: String::new() });
    }

    #[test]
    fn visibility() {
        let mut s = HudState::default();
        assert!(!s.visible());
        s.apply(HudCommand::Presence(Presence::Listening));
        assert!(s.visible());
        s.apply(HudCommand::Clear);
        assert!(!s.visible());
        s.apply(HudCommand::Confirm(Confirm { action_id: "1".into(), text: "Archiver ?".into(), lasting: false, detail: String::new() }));
        assert!(s.visible());
        assert!(!s.apply(HudCommand::ConfirmDone("2".into())));
        assert!(s.apply(HudCommand::ConfirmDone("1".into())));
    }

    #[test]
    fn cards_leave_with_alfred_unless_learned_or_dense() {
        let mut s = HudState::default();
        let t0 = Instant::now();
        s.apply(HudCommand::Show(Card::new("meteo", CardKind::Weather, "Lyon")));
        s.apply(HudCommand::Show(Card::new("agenda", CardKind::Agenda, "Agenda").with(Body::Calendar { today: "2026-12-08".into(), events: vec![CalItem { date: "2026-12-08".into(), time: "09:00".into(), title: "x".into(), place: String::new() }] })));
        // cartes arrivées il y a 10 s ; Alfred part
        for (_, t) in s.shown_at.iter_mut() {
            *t = t0 - Duration::from_secs(10);
        }
        s.alfred_left(t0, "matin");
        assert_eq!(s.cards.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["agenda"], "météo partie avec Alfred, agenda dense resté");
        // redemandée dans les 2 min : la météo restera 8 s le matin
        s.apply(HudCommand::Show(Card::new("meteo", CardKind::Weather, "Lyon")));
        assert!(s.linger_dirty);
        assert_eq!(s.linger.get("meteo", local_moment()), linger::FIRST_SECS);
        // fermée aussitôt : plus court
        s.linger = Linger::default();
        s.linger.longer("meteo", local_moment());
        s.linger.longer("meteo", local_moment()); // 10 s
        assert!(s.dismiss("meteo"));
        assert_eq!(s.linger.get("meteo", local_moment()), 7);
        // l'effacement complet garde la persistance
        s.apply(HudCommand::Clear);
        assert_eq!(s.linger.get("meteo", local_moment()), 7);
    }

    #[test]
    fn demo_surfaces_parse() {
        let d = demo_surfaces();
        assert_eq!(d.len(), 5);
        for m in d {
            let UiMessage::Create { surface } = m else { panic!() };
            assert!(surface.component("root").is_some());
            assert!(surface.components.iter().all(|c| c.kind != crate::ui::Kind::Unsupported), "{}", surface.id);
        }
    }

    #[test]
    fn surfaces_lifecycle() {
        use crate::ui::{Placement, simple};
        let mut s = HudState::default();
        s.apply(HudCommand::Ui(UiMessage::Create { surface: simple("a", "A", &[], Placement { ttl: Some(1), ..Default::default() }) }));
        s.apply(HudCommand::Ui(UiMessage::Create { surface: simple("b", "B", &[], Placement { keep: true, ..Default::default() }) }));
        assert!(s.visible() && s.surfaces.len() == 2);
        assert!(s.tick(std::time::Instant::now() + std::time::Duration::from_secs(2)));
        assert_eq!(s.surfaces.len(), 1);
        s.apply(HudCommand::Show(Card::new("c", CardKind::Info, "x")));
        s.apply(HudCommand::ClearTransient);
        // arrivée à l'instant : elle reste ses 4 s, puis part
        assert!(s.cards.len() == 1 && s.surfaces.len() == 1 && s.surfaces[0].id == "b");
        s.tick(std::time::Instant::now() + std::time::Duration::from_secs(5));
        assert!(s.cards.is_empty() && s.surfaces.len() == 1);
        assert!(s.apply(HudCommand::Ui(UiMessage::Delete { surface_id: "b".into() })));
        assert!(!s.visible());
        // 3 cartes passagères au plus ; les épinglées restent, dans la limite totale
        for i in 0..20 {
            s.apply(HudCommand::Ui(UiMessage::Create { surface: simple(&format!("s{i}"), "x", &[], Placement::default()) }));
        }
        assert_eq!(s.surfaces.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["s17", "s18", "s19"]);
        for i in 0..20 {
            s.apply(HudCommand::Ui(UiMessage::Create { surface: simple(&format!("p{i}"), "x", &[], Placement { keep: true, ..Default::default() }) }));
        }
        assert_eq!(s.surfaces.len(), MAX_SURFACES);
        // gestes : épingler puis congédier
        s.apply(HudCommand::Ui(UiMessage::Create { surface: simple("g", "x", &[], Placement { ttl: Some(5), ..Default::default() }) }));
        assert!(s.pin("g") && s.expires.iter().all(|(i, _)| i != "g"));
        assert!(s.dismiss("g") && !s.dismiss("g"));
    }
}
