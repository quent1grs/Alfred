//! Modèle du HUD : ce qu'Alfred montre à l'écran pendant qu'il parle.
//!
//! Le moteur envoie des [`HudCommand`] à l'interface ; l'interface renvoie des [`HudEvent`] (clic de validation,
//! carte écartée). Aucun texte de conversation n'est jamais affiché : seulement des cartes d'information.

use serde::{Deserialize, Serialize};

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
}

/// Ordres du moteur vers l'interface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "c", content = "v", rename_all = "snake_case")]
pub enum HudCommand {
    Presence(Presence),
    /// Niveau sonore de la voix en cours (0.0 – 1.0), pour animer l'onde.
    Level(f32),
    Show(Card),
    Remove(String),
    Confirm(Confirm),
    ConfirmDone(String),
    Clear,
    /// Ouvre la fenêtre de réglages.
    OpenSettings,
    /// Ouvre les réglages sur une page (`mcp`, `memoire`…), relus depuis le disque ; `focus` : élément à
    /// mettre en avant (nom d'un serveur MCP qu'Alfred vient de préparer).
    OpenSettingsAt { page: String, focus: String },
}

/// Retours de l'interface vers le moteur.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "e", content = "v", rename_all = "snake_case")]
pub enum HudEvent {
    Decide { action_id: String, approve: bool },
    Dismiss(String),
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
    SettingsSaved,
    Quit,
}

/// État courant du HUD, tenu par l'interface (et rejouable pour un HUD rouvert).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HudState {
    pub presence: Presence,
    pub level: f32,
    pub cards: Vec<Card>,
    pub confirm: Option<Confirm>,
}

impl HudState {
    /// Applique un ordre ; renvoie `true` si l'affichage change.
    pub fn apply(&mut self, cmd: HudCommand) -> bool {
        match cmd {
            HudCommand::Presence(p) => {
                let changed = self.presence != p;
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
            HudCommand::Clear => {
                *self = Self::default();
                true
            }
            HudCommand::OpenSettings | HudCommand::OpenSettingsAt { .. } => false,
        }
    }

    /// Le HUD doit-il être visible ?
    pub fn visible(&self) -> bool {
        self.presence != Presence::Idle || !self.cards.is_empty() || self.confirm.is_some()
    }
}

/// Cartes de démonstration (lancement avec `--demo`).
pub fn demo_cards() -> Vec<Card> {
    vec![
        Card::new("meteo", CardKind::Weather, "Lyon").meta("aujourd'hui").metric("14", "°C", "Éclaircies, pluie vers 18 h").chart(
            vec![9.0, 10.0, 12.0, 14.0, 15.0, 14.0, 12.0, 11.0],
            ["8h", "10h", "12h", "14h", "16h", "18h", "20h", "22h"].map(String::from).to_vec(),
            None,
        ),
        Card::new("agenda", CardKind::Agenda, "Agenda").meta("3 rendez-vous").rows(vec![
            Row::new("09:30", "Point équipe").emphasis(),
            Row::new("12:30", "Déjeuner avec Claire"),
            Row::new("16:00", "Dentiste"),
        ]),
        Card::new("tresor", CardKind::Finance, "Trésorerie").meta("10 jours").metric("1 240", "€", "Solde projeté au 6 décembre").chart(
            vec![1840.0, 1790.0, 1500.0, 1460.0, 1420.0, 1300.0, 1290.0, 1240.0],
            Vec::new(),
            Some(200.0),
        ),
    ]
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
        s.apply(HudCommand::Confirm(Confirm { action_id: "1".into(), text: "Archiver ?".into() }));
        assert!(s.visible());
        assert!(!s.apply(HudCommand::ConfirmDone("2".into())));
        assert!(s.apply(HudCommand::ConfirmDone("1".into())));
    }
}
