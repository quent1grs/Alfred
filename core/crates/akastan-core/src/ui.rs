//! Interface composée par Alfred : un sous-ensemble **natif** d'A2UI 1.0 (Google, interface décrite en JSON par
//! l'agent, dessinée avec les composants de l'application), plus le catalogue propre au HUD.
//!
//! - Alfred décrit des **surfaces** : une liste plate de composants (chacun un `id`, un type `component`, des
//!   références d'enfants), une racine `root`, un modèle de données lié par `{"@path": "/pointeur/json"}`.
//! - Messages A2UI : `createSurface`, `updateComponents`, `updateDataModel`, `deleteSurface` ; extension du HUD :
//!   placement (zone, largeur, importance, durée), déplacement, et le composant `Canvas` pour dessiner.
//! - Ce sont des **données**, jamais du code : catalogue fermé, tailles bornées ici (un modèle ne peut ni saturer
//!   l'écran ni la mémoire), le rendu (GPUI) n'exécute rien.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const VERSION: &str = "1.0";
pub const BASIC_CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
pub const HUD_CATALOG: &str = "akastan:hud/v1";

pub const MAX_SURFACES: usize = 8;
/// Cartes passagères à l'écran en même temps (au-delà, la plus ancienne part) ; épinglées et plein écran à part.
pub const MAX_TRANSIENT: usize = 3;
pub const MAX_COMPONENTS: usize = 120;
pub const MAX_TEXT: usize = 600;
pub const MAX_SHAPES: usize = 200;
pub const MAX_DATA: usize = 32 * 1024;
/// Répétitions d'un gabarit de liste.
pub const MAX_REPEAT: usize = 40;
/// Profondeur de l'arbre (garde contre les cycles).
pub const MAX_DEPTH: usize = 16;

/// Où la surface s'affiche.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Zone {
    /// Colonne de droite (avec les cartes).
    #[default]
    Right,
    Left,
    Center,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    /// Tout l'écran (voile sombre, contenu centré).
    Full,
    /// Position libre : `x`, `y` en fractions de l'écran (0 – 1), coin haut gauche.
    At,
}

impl Zone {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().replace(['-', ' '], "_").as_str() {
            "gauche" | "left" => Self::Left,
            "centre" | "center" | "milieu" => Self::Center,
            "haut" | "top" | "bandeau" => Self::Top,
            "bas" | "bottom" => Self::Bottom,
            "haut_gauche" | "top_left" => Self::TopLeft,
            "haut_droite" | "top_right" => Self::TopRight,
            "bas_gauche" | "bottom_left" => Self::BottomLeft,
            "bas_droite" | "bottom_right" => Self::BottomRight,
            "plein_ecran" | "plein_écran" | "full" | "fullscreen" => Self::Full,
            "libre" | "at" | "position" => Self::At,
            _ => Self::Right,
        }
    }
    /// Zones empilées en colonne (plusieurs surfaces l'une sous l'autre).
    pub fn is_column(self) -> bool {
        matches!(self, Self::Right | Self::Left)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Importance {
    /// Discret.
    #[default]
    Info,
    /// Liseré bleu, reste jusqu'à ce que Monsieur le ferme ou qu'Alfred le retire.
    Important,
    /// Liseré rouge pulsé ; en plein écran, voile sombre.
    Urgent,
}

impl Importance {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "important" | "importante" => Self::Important,
            "urgent" | "urgente" | "critique" => Self::Urgent,
            _ => Self::Info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Placement {
    #[serde(default)]
    pub zone: Zone,
    /// Position libre (zone `At`) : fractions de l'écran.
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    /// Largeur en points (défaut selon la zone).
    #[serde(default)]
    pub width: Option<f32>,
    /// Hauteur en points (défaut : celle du contenu) ; au-delà, le contenu défile.
    #[serde(default)]
    pub height: Option<f32>,
    #[serde(default)]
    pub importance: Importance,
    /// Durée d'affichage en secondes ; sans durée, jusqu'à la fin de la conversation.
    #[serde(default)]
    pub ttl: Option<u32>,
    /// Reste affiché après la conversation (jusqu'à ce qu'Alfred ou Monsieur la retire).
    #[serde(default)]
    pub keep: bool,
}

impl Placement {
    pub fn sanitized(mut self) -> Self {
        let f = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.x = f(self.x);
        self.y = f(self.y);
        self.width = self.width.filter(|w| w.is_finite()).map(|w| w.clamp(160.0, 1400.0));
        self.height = self.height.filter(|h| h.is_finite()).map(|h| h.clamp(80.0, 1200.0));
        self.ttl = self.ttl.map(|t| t.clamp(1, 24 * 3600));
        self
    }

    /// Largeur effective.
    pub fn width_or_default(&self) -> f32 {
        self.width.unwrap_or(match self.zone {
            Zone::Right | Zone::Left | Zone::TopLeft | Zone::TopRight | Zone::BottomLeft | Zone::BottomRight | Zone::At => 360.0,
            Zone::Center => 560.0,
            Zone::Top | Zone::Bottom => 720.0,
            Zone::Full => 900.0,
        })
    }
}

/// Un élément de dessin du composant `Canvas`. Coordonnées en pourcentage de la toile (0 – 100), dans les deux
/// axes ; épaisseurs et tailles de texte en points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Shape {
    Line {
        from: [f32; 2],
        to: [f32; 2],
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        width: Option<f32>,
        #[serde(default)]
        dashed: bool,
    },
    Arrow {
        from: [f32; 2],
        to: [f32; 2],
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        width: Option<f32>,
    },
    Rect {
        at: [f32; 2],
        size: [f32; 2],
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        width: Option<f32>,
        #[serde(default)]
        radius: Option<f32>,
    },
    Circle {
        center: [f32; 2],
        /// En pourcentage de la largeur.
        radius: f32,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        width: Option<f32>,
    },
    Path {
        points: Vec<[f32; 2]>,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        width: Option<f32>,
    },
    Text {
        at: [f32; 2],
        text: String,
        #[serde(default)]
        size: Option<f32>,
        #[serde(default)]
        color: Option<String>,
        /// `start` (défaut), `center`, `end`.
        #[serde(default)]
        align: Option<String>,
    },
}

fn clamp_pt(p: &mut [f32; 2]) {
    for v in p.iter_mut() {
        *v = if v.is_finite() { v.clamp(-10.0, 110.0) } else { 0.0 };
    }
}

fn clamp_w(w: &mut Option<f32>) {
    *w = w.filter(|v| v.is_finite()).map(|v| v.clamp(0.5, 12.0));
}

impl Shape {
    fn sanitize(&mut self) {
        match self {
            Shape::Line { from, to, width, .. } | Shape::Arrow { from, to, width, .. } => {
                clamp_pt(from);
                clamp_pt(to);
                clamp_w(width);
            }
            Shape::Rect { at, size, width, radius, .. } => {
                clamp_pt(at);
                clamp_pt(size);
                clamp_w(width);
                *radius = radius.filter(|r| r.is_finite()).map(|r| r.clamp(0.0, 40.0));
            }
            Shape::Circle { center, radius, width, .. } => {
                clamp_pt(center);
                *radius = if radius.is_finite() { radius.clamp(0.2, 60.0) } else { 1.0 };
                clamp_w(width);
            }
            Shape::Path { points, width, .. } => {
                points.truncate(400);
                points.iter_mut().for_each(clamp_pt);
                clamp_w(width);
            }
            Shape::Text { at, text, size, .. } => {
                clamp_pt(at);
                *text = clip(text, 120);
                *size = size.filter(|s| s.is_finite()).map(|s| s.clamp(8.0, 72.0));
            }
        }
    }
}

/// Repère d'une carte.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub at: [f64; 2],
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub color: Option<String>,
}

fn valid_geo(p: &[f64; 2]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[0].abs() <= 85.0 && p[1].abs() <= 180.0
}

/// Tracé d'une carte : points `[lat, lon]` valides, 400 au plus.
pub fn geo_path(v: &Value, s: Scope) -> Vec<[f64; 2]> {
    resolve(v, s)
        .as_array()
        .map(|a| a.iter().filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?])).filter(valid_geo).take(400).collect())
        .unwrap_or_default()
}

/// Types de composants : catalogue de base d'A2UI (sous-ensemble) et catalogue du HUD.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "component")]
pub enum Kind {
    // — catalogue de base A2UI —
    /// `variant` : `body` (défaut), `caption`, `h1`, `h2`, `h3`, `label`, `emphasis`, `muted`, `mono`.
    Text {
        text: Value,
        #[serde(default)]
        variant: Option<String>,
    },
    Icon {
        name: Value,
    },
    Row {
        children: Value,
        #[serde(default)]
        justify: Option<String>,
        #[serde(default)]
        align: Option<String>,
    },
    Column {
        children: Value,
        #[serde(default)]
        justify: Option<String>,
        #[serde(default)]
        align: Option<String>,
    },
    List {
        children: Value,
        #[serde(default)]
        direction: Option<String>,
    },
    Card {
        child: String,
    },
    Divider {
        #[serde(default)]
        axis: Option<String>,
    },
    Button {
        child: String,
        #[serde(default)]
        action: Value,
        #[serde(default)]
        variant: Option<String>,
    },
    CheckBox {
        label: Value,
        value: Value,
    },
    /// Image publique en HTTPS (chargée par l'appareil, jamais depuis le réseau local) ; `variant` : `icon`,
    /// `avatar`, `smallFeature`, `mediumFeature` (défaut), `largeFeature`, `header`.
    Image {
        #[serde(default)]
        url: Value,
        #[serde(default)]
        description: Value,
        #[serde(default)]
        variant: Option<String>,
    },
    // — catalogue du HUD —
    Metric {
        value: Value,
        #[serde(default)]
        unit: Value,
        #[serde(default)]
        caption: Value,
    },
    Chart {
        points: Value,
        #[serde(default)]
        labels: Value,
        #[serde(default)]
        threshold: Option<f64>,
        #[serde(default)]
        height: Option<f32>,
    },
    /// Barre de progression, `value` de 0 à 1.
    Progress {
        value: Value,
        #[serde(default)]
        caption: Value,
    },
    /// Compte à rebours jusqu'à `until` (date ISO 8601).
    Countdown {
        until: Value,
        #[serde(default)]
        caption: Value,
    },
    /// Pastille colorée : `tone` = `accent`, `green`, `orange`, `red`, `muted`.
    Badge {
        text: Value,
        #[serde(default)]
        tone: Option<String>,
    },
    /// Toile de dessin ; `animate` : les formes apparaissent l'une après l'autre.
    Canvas {
        #[serde(default)]
        height: Option<f32>,
        #[serde(default)]
        shapes: Vec<Shape>,
        #[serde(default)]
        animate: bool,
    },
    /// Carte réelle (tuiles OpenStreetMap) : centre et zoom, ou cadrage automatique sur les marqueurs et le tracé.
    /// Coordonnées `[latitude, longitude]`.
    Map {
        #[serde(default)]
        center: Option<[f64; 2]>,
        #[serde(default)]
        zoom: Option<u8>,
        #[serde(default)]
        markers: Vec<Marker>,
        /// Tracé : liste de `[lat, lon]`, ou liaison au modèle.
        #[serde(default)]
        route: Value,
        #[serde(default)]
        height: Option<f32>,
    },
    /// Composant inconnu ou d'un autre catalogue : ignoré à l'affichage.
    #[serde(other)]
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Component {
    pub id: String,
    #[serde(flatten)]
    pub kind: Kind,
}

impl Component {
    /// Lit un composant A2UI ; `None` s'il est illisible (le reste de la surface s'affiche quand même).
    pub fn parse(v: &Value) -> Option<Self> {
        let id = v["id"].as_str().filter(|s| valid_id(s))?.to_string();
        let kind = serde_json::from_value::<Kind>(v.clone()).unwrap_or(Kind::Unsupported);
        Some(Self { id, kind })
    }

    fn sanitize(&mut self) {
        match &mut self.kind {
            Kind::Text { text, .. } => clip_value(text, 0),
            Kind::Icon { name } => clip_value(name, 0),
            Kind::Row { children, .. } | Kind::Column { children, .. } | Kind::List { children, .. } => clip_value(children, 0),
            Kind::Button { action, .. } => clip_value(action, 0),
            Kind::CheckBox { label, value } => {
                clip_value(label, 0);
                clip_value(value, 0);
            }
            Kind::Image { url, description, .. } => {
                clip_value(url, 0);
                clip_value(description, 0);
            }
            Kind::Metric { value, unit, caption } => {
                clip_value(value, 0);
                clip_value(unit, 0);
                clip_value(caption, 0);
            }
            Kind::Chart { points, labels, threshold, height } => {
                clip_value(points, 0);
                clip_value(labels, 0);
                *threshold = threshold.filter(|t| t.is_finite());
                *height = height.filter(|h| h.is_finite()).map(|h| h.clamp(24.0, 400.0));
            }
            Kind::Progress { value, caption } | Kind::Countdown { until: value, caption } => {
                clip_value(value, 0);
                clip_value(caption, 0);
            }
            Kind::Badge { text, .. } => clip_value(text, 0),
            Kind::Canvas { height, shapes, .. } => {
                *height = height.filter(|h| h.is_finite()).map(|h| h.clamp(40.0, 900.0));
                shapes.truncate(MAX_SHAPES);
                shapes.iter_mut().for_each(Shape::sanitize);
            }
            Kind::Map { center, zoom, markers, route, height } => {
                *center = center.filter(valid_geo);
                *zoom = zoom.map(|z| z.clamp(2, 18));
                markers.truncate(24);
                markers.retain(|m| valid_geo(&m.at));
                markers.iter_mut().for_each(|m| m.label = clip(&m.label, 60));
                clip_value(route, 0);
                *height = height.filter(|h| h.is_finite()).map(|h| h.clamp(120.0, 900.0));
            }
            Kind::Card { .. } | Kind::Divider { .. } | Kind::Unsupported => {}
        }
    }

    /// Composant cliquable (il faut une fenêtre qui reçoit les clics).
    pub fn interactive(&self) -> bool {
        matches!(self.kind, Kind::Button { .. } | Kind::CheckBox { .. })
    }
}

/// Identifiant A2UI : lettres, chiffres, `_`, `-`, `.`, 64 caractères au plus.
pub fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c))
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Borne une valeur venue du modèle : textes, tableaux, profondeur.
fn clip_value(v: &mut Value, depth: usize) {
    if depth > 8 {
        *v = Value::Null;
        return;
    }
    match v {
        Value::String(s) => {
            if s.chars().count() > MAX_TEXT {
                *s = clip(s, MAX_TEXT);
            }
        }
        Value::Array(a) => {
            a.truncate(400);
            a.iter_mut().for_each(|x| clip_value(x, depth + 1));
        }
        Value::Object(m) => {
            if m.len() > 64 {
                let keep: Vec<String> = m.keys().take(64).cloned().collect();
                m.retain(|k, _| keep.contains(k));
            }
            m.values_mut().for_each(|x| clip_value(x, depth + 1));
        }
        _ => {}
    }
}

/// Une surface affichée.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Surface {
    pub id: String,
    pub components: Vec<Component>,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub place: Placement,
}

impl Surface {
    pub fn component(&self, id: &str) -> Option<&Component> {
        self.components.iter().find(|c| c.id == id)
    }

    pub fn interactive(&self) -> bool {
        self.components.iter().any(Component::interactive)
    }

    /// Ajoute ou remplace des composants (même `id`).
    pub fn merge(&mut self, comps: Vec<Component>) {
        for c in comps {
            if let Some(old) = self.components.iter_mut().find(|o| o.id == c.id) {
                *old = c;
            } else if self.components.len() < MAX_COMPONENTS {
                self.components.push(c);
            }
        }
    }

    pub fn set_data(&mut self, path: &str, value: Value) {
        set_pointer(&mut self.data, path, value);
        if serde_json::to_vec(&self.data).map(|b| b.len()).unwrap_or(0) > MAX_DATA {
            self.data = Value::Null; // trop gros : refusé plutôt que tronqué au hasard
        }
    }

    pub fn sanitized(mut self) -> Self {
        self.components.truncate(MAX_COMPONENTS);
        self.components.iter_mut().for_each(Component::sanitize);
        clip_value(&mut self.data, 0);
        if serde_json::to_vec(&self.data).map(|b| b.len()).unwrap_or(0) > MAX_DATA {
            self.data = Value::Null;
        }
        self.place = self.place.sanitized();
        self
    }
}

/// Messages du moteur vers le HUD (A2UI et extension du HUD).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "m", rename_all = "snake_case")]
pub enum UiMessage {
    /// `createSurface` (remplace une surface du même id).
    Create { surface: Surface },
    /// `updateComponents` : ajout ou remplacement par id.
    Update { surface_id: String, components: Vec<Component> },
    /// `updateDataModel` : `value` nulle = clé supprimée.
    Data { surface_id: String, path: String, value: Value },
    /// Extension du HUD : déplacer, agrandir, changer d'importance ou de durée.
    Place { surface_id: String, place: Placement },
    /// `deleteSurface`.
    Delete { surface_id: String },
}

impl UiMessage {
    pub fn surface_id(&self) -> &str {
        match self {
            Self::Create { surface } => &surface.id,
            Self::Update { surface_id, .. } | Self::Data { surface_id, .. } | Self::Place { surface_id, .. } | Self::Delete { surface_id } => surface_id,
        }
    }

    /// Lit un message A2UI 1.0 (`{"version": "1.0", "createSurface": {…}}`). Le placement du HUD se donne dans
    /// `createSurface.metadata.hud` (ou directement `createSurface.hud`), avec des noms français ou anglais.
    pub fn from_a2ui(v: &Value) -> Result<Self, String> {
        let obj = v.as_object().ok_or("message A2UI : objet attendu")?;
        let sid = |m: &Value| -> Result<String, String> {
            m["surfaceId"].as_str().filter(|s| valid_id(s)).map(String::from).ok_or_else(|| "surfaceId manquant ou invalide".to_string())
        };
        let comps = |m: &Value| -> Vec<Component> { m["components"].as_array().map(|a| a.iter().filter_map(Component::parse).collect()).unwrap_or_default() };
        if let Some(m) = obj.get("createSurface") {
            let hud = if m["metadata"]["hud"].is_object() { &m["metadata"]["hud"] } else { &m["hud"] };
            let surface = Surface { id: sid(m)?, components: comps(m), data: m.get("dataModel").cloned().unwrap_or(Value::Null), place: placement(hud) };
            return Ok(Self::Create { surface });
        }
        if let Some(m) = obj.get("updateComponents") {
            return Ok(Self::Update { surface_id: sid(m)?, components: comps(m) });
        }
        if let Some(m) = obj.get("updateDataModel") {
            let path = m["path"].as_str().unwrap_or("/").to_string();
            return Ok(Self::Data { surface_id: sid(m)?, path, value: m.get("value").cloned().unwrap_or(Value::Null) });
        }
        if let Some(m) = obj.get("updatePlacement").or(obj.get("moveSurface")) {
            return Ok(Self::Place { surface_id: sid(m)?, place: placement(&m["hud"]) });
        }
        if let Some(m) = obj.get("deleteSurface") {
            return Ok(Self::Delete { surface_id: sid(m)? });
        }
        Err("message A2UI inconnu (createSurface, updateComponents, updateDataModel, updatePlacement, deleteSurface)".into())
    }
}

/// Placement du HUD depuis le JSON du modèle (`zone`, `x`, `y`, `largeur`/`width`, `hauteur`/`height`, `importance`, `duree`/`ttl`,
/// `garder`/`keep`).
pub fn placement(h: &Value) -> Placement {
    let num = |a: &str, b: &str| h[a].as_f64().or(h[b].as_f64());
    Placement {
        zone: h["zone"].as_str().map(Zone::parse).unwrap_or_default(),
        x: num("x", "x").unwrap_or(0.0) as f32,
        y: num("y", "y").unwrap_or(0.0) as f32,
        width: num("largeur", "width").map(|w| w as f32),
        height: num("hauteur", "height").map(|h| h as f32),
        importance: h["importance"].as_str().map(Importance::parse).unwrap_or_default(),
        ttl: num("duree", "ttl").filter(|t| *t > 0.0).map(|t| t as u32),
        keep: h["garder"].as_bool().or(h["keep"].as_bool()).unwrap_or(false),
    }
    .sanitized()
}

// — modèle de données : pointeurs JSON —

fn unescape(t: &str) -> String {
    t.replace("~1", "/").replace("~0", "~")
}

/// Écrit `value` à `path` (pointeur JSON), en créant les objets manquants ; `null` supprime la clé.
pub fn set_pointer(root: &mut Value, path: &str, value: Value) {
    let tokens: Vec<String> = path.split('/').skip(1).filter(|t| !t.is_empty()).map(unescape).collect();
    if tokens.is_empty() {
        *root = value;
        return;
    }
    let mut cur = root;
    for t in &tokens[..tokens.len() - 1] {
        if !cur.is_object() && !cur.is_array() {
            *cur = Value::Object(Map::new());
        }
        cur = match cur {
            Value::Array(a) => match t.parse::<usize>() {
                Ok(i) if i < a.len() => &mut a[i],
                _ => return,
            },
            Value::Object(m) => m.entry(t.clone()).or_insert_with(|| Value::Object(Map::new())),
            _ => return,
        };
    }
    let last = tokens.last().unwrap();
    match cur {
        Value::Array(a) => {
            if let Ok(i) = last.parse::<usize>() {
                if value.is_null() {
                    if i < a.len() {
                        a.remove(i);
                    }
                } else if i < a.len() {
                    a[i] = value;
                } else if i == a.len() && a.len() < 400 {
                    a.push(value);
                }
            }
        }
        Value::Object(m) => {
            if value.is_null() {
                m.remove(last);
            } else {
                m.insert(last.clone(), value);
            }
        }
        other => {
            if !value.is_null() {
                let mut m = Map::new();
                m.insert(last.clone(), value);
                *other = Value::Object(m);
            }
        }
    }
}

/// Portée de résolution des liaisons : le modèle et le chemin de base (dans un gabarit de liste).
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub data: &'a Value,
    pub base: &'a str,
}

impl<'a> Scope<'a> {
    pub fn root(data: &'a Value) -> Self {
        Self { data, base: "" }
    }

    pub fn full(&self, path: &str) -> String {
        if path.starts_with('/') || self.base.is_empty() && path.is_empty() {
            path.to_string()
        } else if path.is_empty() || path == "." {
            self.base.to_string()
        } else {
            format!("{}/{}", self.base, path)
        }
    }

    pub fn lookup(&self, path: &str) -> Value {
        let p = self.full(path);
        if p.is_empty() || p == "/" {
            return self.data.clone();
        }
        self.data.pointer(&p).cloned().unwrap_or(Value::Null)
    }
}

fn binding(m: &Map<String, Value>) -> Option<&str> {
    m.get("@path").or_else(|| (m.len() == 1).then(|| m.get("path")).flatten()).and_then(Value::as_str)
}

/// Résout une valeur dynamique : littéral, `{"@path": …}`, `{"@call": …, "args": …}`.
pub fn resolve(v: &Value, s: Scope) -> Value {
    match v {
        Value::Object(m) => {
            if let Some(p) = binding(m) {
                return s.lookup(p);
            }
            if let Some(f) = m.get("@call").and_then(Value::as_str) {
                return call(f, m.get("args").unwrap_or(&Value::Null), s);
            }
            v.clone()
        }
        _ => v.clone(),
    }
}

fn arg(args: &Value, k: &str, s: Scope) -> Value {
    resolve(&args[k], s)
}

/// Nombre à la française : espace fine pour les milliers, virgule décimale.
pub fn format_number(n: f64, decimals: usize) -> String {
    let s = format!("{:.*}", decimals, n.abs());
    let (int, frac) = s.split_once('.').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((s.clone(), None));
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i).is_multiple_of(3) {
            grouped.push('\u{202f}');
        }
        grouped.push(c);
    }
    let sign = if n < 0.0 && n.abs() >= 0.5 * 10f64.powi(-(decimals as i32)) { "-" } else { "" };
    match frac {
        Some(f) => format!("{sign}{grouped},{f}"),
        None => format!("{sign}{grouped}"),
    }
}

fn call(f: &str, args: &Value, s: Scope) -> Value {
    match f {
        "formatString" => Value::String(interpolate(args["value"].as_str().unwrap_or_default(), s)),
        "formatNumber" => {
            let n = arg(args, "value", s).as_f64().unwrap_or(0.0);
            let d = args["decimals"].as_u64().or(args["maximumFractionDigits"].as_u64()).unwrap_or(0).min(6) as usize;
            Value::String(format_number(n, d))
        }
        "formatCurrency" => {
            let n = arg(args, "value", s).as_f64().unwrap_or(0.0);
            let cur = args["currency"].as_str().unwrap_or("EUR");
            let sym = match cur {
                "EUR" => "€",
                "USD" => "$",
                "GBP" => "£",
                "CHF" => "CHF",
                other => other,
            };
            Value::String(format!("{} {sym}", format_number(n, 2)))
        }
        "formatDate" => {
            let t = arg(args, "value", s);
            let t = t.as_str().unwrap_or_default();
            Value::String(chrono::DateTime::parse_from_rfc3339(t).map(|d| d.format("%d/%m %H:%M").to_string()).unwrap_or_else(|_| t.to_string()))
        }
        "pluralize" => {
            let n = arg(args, "value", s).as_f64().or(arg(args, "count", s).as_f64()).unwrap_or(0.0);
            let k = if n.abs() < 2.0 { "one" } else { "other" };
            Value::String(interpolate(args[k].as_str().unwrap_or_default(), s))
        }
        "not" => Value::Bool(!truthy(&arg(args, "value", s))),
        "and" => Value::Bool(args["values"].as_array().is_some_and(|a| a.iter().all(|x| truthy(&resolve(x, s))))),
        "or" => Value::Bool(args["values"].as_array().is_some_and(|a| a.iter().any(|x| truthy(&resolve(x, s))))),
        _ => Value::Null, // openUrl et les autres : jamais exécutés
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Null => false,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `${/chemin}` ou `${relatif}` remplacés par leur valeur.
pub fn interpolate(t: &str, s: Scope) -> String {
    let mut out = String::new();
    let mut rest = t;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find('}') {
            Some(j) => {
                out.push_str(&display(&s.lookup(after[..j].trim())));
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Valeur affichable.
pub fn display(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => (if *b { "oui" } else { "non" }).into(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format_number(f, 0),
            Some(f) => format_number(f, 2).trim_end_matches('0').trim_end_matches(',').to_string(),
            None => n.to_string(),
        },
        other => clip(&other.to_string(), 120),
    }
}

/// Texte d'une valeur dynamique.
pub fn text(v: &Value, s: Scope) -> String {
    display(&resolve(v, s))
}

/// Enfants d'un conteneur : `(id du composant, chemin de base)`. Liste d'identifiants, ou gabarit
/// `{"path": "/liste", "componentId": "ligne"}` répété pour chaque élément.
pub fn children(v: &Value, s: Scope) -> Vec<(String, String)> {
    match v {
        Value::Array(a) => a.iter().filter_map(Value::as_str).map(|id| (id.to_string(), s.base.to_string())).collect(),
        Value::Object(m) => {
            let Some(tpl) = m.get("componentId").and_then(Value::as_str) else { return Vec::new() };
            let path = m.get("path").or(m.get("@path")).and_then(Value::as_str).unwrap_or("/");
            let full = s.full(path);
            let n = s.data.pointer(&full).and_then(Value::as_array).map(|a| a.len()).unwrap_or(0).min(MAX_REPEAT);
            (0..n).map(|i| (tpl.to_string(), format!("{full}/{i}"))).collect()
        }
        _ => Vec::new(),
    }
}

/// Nombres d'une valeur dynamique (courbe).
pub fn numbers(v: &Value, s: Scope) -> Vec<f64> {
    resolve(v, s).as_array().map(|a| a.iter().filter_map(Value::as_f64).filter(|f| f.is_finite()).take(400).collect()).unwrap_or_default()
}

/// Textes d'une valeur dynamique (libellés).
pub fn strings(v: &Value, s: Scope) -> Vec<String> {
    resolve(v, s).as_array().map(|a| a.iter().map(display).take(400).collect()).unwrap_or_default()
}

/// Contexte d'une action de bouton, liaisons résolues : `{"name": …, "context": {…}}`.
pub fn action(v: &Value, s: Scope) -> Option<(String, Value)> {
    let ev = if v["event"].is_object() { &v["event"] } else { v };
    let name = ev["name"].as_str().filter(|n| !n.is_empty())?.chars().take(64).collect::<String>();
    let ctx = ev["context"].as_object().map(|m| m.iter().map(|(k, x)| (k.clone(), resolve(x, s))).collect::<Map<_, _>>()).unwrap_or_default();
    Some((name, Value::Object(ctx)))
}

/// Une surface toute faite, en texte simple (quand Alfred n'en compose pas) : titre et lignes.
pub fn simple(id: &str, title: &str, lines: &[String], place: Placement) -> Surface {
    let mut comps = vec![Component { id: "title".into(), kind: Kind::Text { text: json!(title), variant: Some("label".into()) } }];
    let mut ids = vec![json!("title")];
    for (i, l) in lines.iter().enumerate() {
        let id = format!("l{i}");
        comps.push(Component { id: id.clone(), kind: Kind::Text { text: json!(l), variant: None } });
        ids.push(json!(id));
    }
    comps.insert(0, Component { id: "root".into(), kind: Kind::Column { children: Value::Array(ids), justify: None, align: None } });
    Surface { id: id.into(), components: comps, data: Value::Null, place }.sanitized()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a2ui_create_bind_update_delete() {
        let msg = json!({"version": "1.0", "createSurface": {
            "surfaceId": "profil", "catalogId": BASIC_CATALOG,
            "components": [
                {"id": "root", "component": "Column", "children": ["nom", "liste"]},
                {"id": "nom", "component": "Text", "text": {"@path": "/nom"}, "variant": "h2"},
                {"id": "liste", "component": "List", "children": {"path": "/items", "componentId": "item"}},
                {"id": "item", "component": "Text", "text": {"@path": "titre"}},
                {"id": "x", "component": "Slider", "value": 1}
            ],
            "dataModel": {"nom": "Jean", "items": [{"titre": "a"}, {"titre": "b"}]},
            "metadata": {"hud": {"zone": "centre", "importance": "important", "duree": 30}}
        }});
        let UiMessage::Create { mut surface } = UiMessage::from_a2ui(&msg).unwrap() else { panic!() };
        assert_eq!(surface.place.zone, Zone::Center);
        assert_eq!(surface.place.importance, Importance::Important);
        assert_eq!(surface.place.ttl, Some(30));
        assert_eq!(surface.component("x").unwrap().kind, Kind::Unsupported);
        let s = Scope::root(&surface.data);
        let Kind::Text { text: t, .. } = &surface.component("nom").unwrap().kind else { panic!() };
        assert_eq!(text(t, s), "Jean");
        let Kind::List { children: ch, .. } = &surface.component("liste").unwrap().kind else { panic!() };
        let kids = children(ch, s);
        assert_eq!(kids, vec![("item".to_string(), "/items/0".to_string()), ("item".to_string(), "/items/1".to_string())]);
        let Kind::Text { text: it, .. } = &surface.component("item").unwrap().kind else { panic!() };
        assert_eq!(text(it, Scope { data: &surface.data, base: &kids[1].1 }), "b");

        let UiMessage::Data { path, value, .. } = UiMessage::from_a2ui(&json!({"version": "1.0", "updateDataModel": {"surfaceId": "profil", "path": "/nom", "value": "Jeanne"}})).unwrap() else { panic!() };
        surface.set_data(&path, value);
        assert_eq!(surface.data["nom"], "Jeanne");
        surface.set_data("/a/b", json!(2));
        assert_eq!(surface.data["a"]["b"], 2);
        surface.set_data("/a", Value::Null);
        assert!(surface.data.get("a").is_none());
        assert!(matches!(UiMessage::from_a2ui(&json!({"deleteSurface": {"surfaceId": "profil"}})), Ok(UiMessage::Delete { .. })));
        assert!(UiMessage::from_a2ui(&json!({"createSurface": {"surfaceId": "../x"}})).is_err());
    }

    #[test]
    fn functions_and_actions() {
        let data = json!({"n": 1234.5, "who": "Claire", "id": 7});
        let s = Scope::root(&data);
        assert_eq!(text(&json!({"@call": "formatString", "args": {"value": "Bonjour ${/who} !"}}), s), "Bonjour Claire !");
        assert_eq!(text(&json!({"@call": "formatCurrency", "args": {"value": {"@path": "/n"}}}), s), "1\u{202f}234,50 €");
        assert_eq!(display(&json!(-1500)), "-1\u{202f}500");
        assert_eq!(text(&json!({"@call": "openUrl", "args": {"url": "https://x"}}), s), "");
        let (name, ctx) = action(&json!({"event": {"name": "reporter", "context": {"id": {"@path": "/id"}, "min": 10}}}), s).unwrap();
        assert_eq!(name, "reporter");
        assert_eq!(ctx, json!({"id": 7, "min": 10}));
    }

    #[test]
    fn sanitize_bounds() {
        let long = "x".repeat(5000);
        let shapes: Vec<Value> = (0..500).map(|_| json!({"type": "line", "from": [0, 0], "to": [f32::MAX, -900], "width": 99})).collect();
        let msg = json!({"createSurface": {"surfaceId": "s", "components": [
            {"id": "root", "component": "Text", "text": long},
            {"id": "c", "component": "Canvas", "shapes": shapes, "height": 99999}
        ], "hud": {"zone": "libre", "x": 7, "largeur": 9}}});
        let UiMessage::Create { surface } = UiMessage::from_a2ui(&msg).unwrap() else { panic!() };
        let s = surface.sanitized();
        let Kind::Text { text: t, .. } = &s.components[0].kind else { panic!() };
        assert_eq!(t.as_str().unwrap().chars().count(), MAX_TEXT);
        let Kind::Canvas { shapes, height, .. } = &s.components[1].kind else { panic!() };
        assert_eq!(shapes.len(), MAX_SHAPES);
        assert_eq!(*height, Some(900.0));
        assert_eq!(shapes[0], Shape::Line { from: [0.0, 0.0], to: [110.0, -10.0], color: None, width: Some(12.0), dashed: false });
        assert_eq!((s.place.zone, s.place.x, s.place.width), (Zone::At, 1.0, Some(160.0)));
    }
}
