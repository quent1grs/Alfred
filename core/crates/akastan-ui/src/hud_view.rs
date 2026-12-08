//! Le HUD : fenêtre plein écran transparente, traversée par les clics, qui n'affiche que la pastille d'Alfred,
//! les coins de cadrage et les cartes d'information. Jamais de texte de conversation.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use akastan_core::hud::{Body, Card, CardKind, HudEvent, HudState, Presence, Row};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Bounds, Context, FontWeight, IntoElement, ParentElement, Pixels, Render, SharedString,
    Styled, Window, canvas, div, ease_in_out, linear_color_stop, linear_gradient, point, prelude::*, px, relative,
};

use akastan_core::ui::{Surface, Zone};

use crate::{chart, surface_view, theme};

/// Rectangles des cartes (identifiant, cadre), notés au rendu.
pub type Hits = Rc<RefCell<Vec<(String, Bounds<Pixels>)>>>;

pub struct HudView {
    pub state: HudState,
    /// Gestes vers le noyau.
    pub events: Option<tokio::sync::mpsc::UnboundedSender<HudEvent>>,
    /// Rectangles des cartes au dernier rendu : seules zones où le HUD capte la souris.
    pub hits: Hits,
    /// Carte en train d'être déplacée (souris) ou glissée (deux doigts).
    pub drag: Option<Drag>,
    /// Cartes que Monsieur a déplacées : leur coin haut-gauche, dans la fenêtre.
    pub moved: std::collections::HashMap<String, gpui_kit::Point<Pixels>>,
    /// Hauteur occupée en haut à gauche par la confirmation (0 sans elle) : la pile de gauche commence dessous.
    pub confirm_h: f32,
    /// Demande de confirmation à l'écran, et la hauteur de sa zone (marge d'ombre comprise).
    pub confirm: Option<(gpui_kit::Entity<crate::confirm_view::ConfirmView>, f32)>,
    /// Après un congé, l'élan du trackpad est ignoré jusqu'à cet instant.
    quiet_until: std::time::Instant,
    /// Dernier mouvement à deux doigts (une pause ramène la carte en place).
    last_swipe: std::time::Instant,
    /// Nombre d'apparitions d'Alfred : chacune rejoue la goutte et ses ondes.
    pub appeared: u32,
    /// Cartes en train de sortir, dessinées à leur dernière place le temps de l'animation.
    ghosts: Vec<Ghost>,
    serial: u64,
    /// Largeur de l'écran au dernier rendu (sens de sortie des cartes).
    width: f32,
    /// Pile des cartes au-delà de 3 : dépliée d'un clic.
    deck_open: bool,
}

/// Ce qui sort : une carte d'information ou une surface.
pub enum Gone {
    Card(Card),
    Surface(Surface),
}

struct Ghost {
    key: String,
    of: Gone,
    at: Bounds<Pixels>,
    dir: f32,
    delay: u64,
}

/// Sortie façon macOS : 240 ms en ease-in-out, glissade de 14 px vers le bord le plus proche, fondu 1 → 0, 40 ms
/// d'écart entre cartes qui sortent ensemble (GPUI ne met pas les éléments à l'échelle : pas de tassement).
const EXIT_MS: u64 = 240;
const CASCADE_MS: u64 = 40;
const SLIDE: f32 = 14.0;
/// Au-delà, les plus anciennes cartes de droite se rangent en pile.
const DECK_AFTER: usize = 3;

#[derive(Debug, Clone)]
pub struct Drag {
    pub id: String,
    pub dx: f32,
    pub dy: f32,
    /// Départ de la souris (déplacement) ; `None` pour un glissé au trackpad (congédier).
    from: Option<(f32, f32)>,
}

/// Au-delà, une carte glissée vers l'extérieur part.
pub const SWIPE: f32 = 110.0;

/// Sens « vers l'extérieur » d'une carte : vers le bord d'écran le plus proche (+1 à droite, -1 à gauche).
pub fn outward(card: Bounds<Pixels>, screen_width: f32) -> f32 {
    let center = f32::from(card.origin.x) + f32::from(card.size.width) / 2.0;
    if center >= screen_width / 2.0 { 1.0 } else { -1.0 }
}

impl HudView {
    pub fn new() -> Self {
        Self {
            state: HudState::default(),
            events: None,
            hits: Rc::new(RefCell::new(Vec::new())),
            drag: None,
            moved: Default::default(),
            confirm_h: 0.0,
            confirm: None,
            appeared: 0,
            ghosts: Vec::new(),
            serial: 0,
            width: 1440.0,
            deck_open: false,
            quiet_until: std::time::Instant::now(),
            last_swipe: std::time::Instant::now(),
        }
    }

    /// Les cartes d'avant un ordre (ou une échéance) qui ne sont plus là sortent en glissant, en cascade du haut
    /// vers le bas. Une carte congédiée d'un geste n'y passe pas : elle est déjà partie sous les doigts.
    pub fn leave(&mut self, cards: Vec<Card>, surfaces: Vec<Surface>, cx: &mut Context<Self>) {
        let hits = self.hits.borrow().clone();
        let at = |id: &str| hits.iter().find(|(i, _)| i == id).map(|(_, b)| *b);
        let mut out: Vec<(Gone, Bounds<Pixels>)> = Vec::new();
        for c in cards {
            if !self.state.cards.iter().any(|x| x.id == c.id)
                && let Some(b) = at(&c.id)
            {
                out.push((Gone::Card(c), b));
            }
        }
        for s in surfaces {
            if !self.state.surfaces.iter().any(|x| x.id == s.id)
                && let Some(b) = at(&s.id)
            {
                out.push((Gone::Surface(s), b));
            }
        }
        if out.is_empty() {
            return;
        }
        out.sort_by(|a, b| f32::from(a.1.origin.y).total_cmp(&f32::from(b.1.origin.y)));
        let mut keys = Vec::new();
        let n = out.len() as u64;
        for (i, (of, at)) in out.into_iter().enumerate() {
            self.serial += 1;
            let key = format!("sortie-{}", self.serial);
            keys.push(key.clone());
            self.ghosts.push(Ghost { key, of, at, dir: outward(at, self.width), delay: i as u64 * CASCADE_MS });
        }
        let total = EXIT_MS + (n - 1) * CASCADE_MS + 40;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(total)).await;
            let _ = this.update(cx, |v, cx| {
                v.ghosts.retain(|g| !keys.contains(&g.key));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Pile des cartes de droite au-delà de 3 : les plus anciennes en lamelles de verre, un clic la déplie.
    fn deck(&self, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let hits = self.hits.clone();
        let slivers = (0..n.min(3)).rev().map(|k| frame(Tone::Neutral).w(px(360.0 - 24.0 * (k as f32 + 1.0))).h(px(10.0)));
        div()
            .id("pile")
            .w(px(360.0))
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(3.0))
            .cursor_pointer()
            .children(slivers)
            .child(div().w_full().flex().justify_end().text_size(px(11.5)).text_color(theme::faint()).child(if n == 1 { "1 carte plus ancienne".to_string() } else { format!("{n} cartes plus anciennes") }))
            .child(gpui_kit::canvas(move |bounds, _, _| hits.borrow_mut().push(("pile".into(), bounds)), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .on_mouse_down(gpui_kit::MouseButton::Left, cx.listener(|this, _: &gpui_kit::MouseDownEvent, _, cx| {
                this.deck_open = true;
                cx.stop_propagation();
                cx.notify();
            }))
            .into_any_element()
    }

    fn send(&self, ev: HudEvent) {
        if let Some(e) = &self.events {
            let _ = e.send(ev);
        }
    }

    /// Glissé à deux doigts sur une carte : elle suit les doigts vers le bord d'écran le plus proche (vers
    /// l'intérieur, rien), part dès qu'elle a dépassé le seuil, et revient en place si les doigts s'arrêtent avant.
    /// On ne compte pas sur la fin du geste : macOS enchaîne avec de l'élan, ignoré un instant après le congé.
    fn swipe(&mut self, id: &str, x: f32, y: f32, width: f32, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        if now < self.quiet_until || self.drag.as_ref().is_some_and(|d| d.from.is_some()) {
            return;
        }
        let mine = self.drag.as_ref().is_some_and(|d| d.id == id);
        if !mine && x.abs() <= y.abs() {
            return; // défilement vertical : pas un congé
        }
        let out = self.bounds_of(id).map_or(1.0, |b| outward(b, width));
        let g = self.drag.get_or_insert(Drag { id: id.to_string(), dx: 0.0, dy: 0.0, from: None });
        if g.id != id {
            return;
        }
        // seul le chemin vers l'extérieur compte ; revenir vers l'intérieur la ramène, jamais au-delà
        g.dx = ((g.dx * out + x * out).max(0.0)) * out;
        self.last_swipe = now;
        if g.dx * out > SWIPE {
            let gone = g.id.clone();
            self.drag = None;
            self.quiet_until = now + std::time::Duration::from_millis(700);
            if self.state.dismiss(&gone) {
                self.moved.remove(&gone);
                self.send(HudEvent::Gesture { surface: gone.clone(), gesture: "dismiss".into() });
                self.send(HudEvent::Dismiss(gone));
            }
        } else {
            // doigts arrêtés avant le seuil : la carte revient
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(260)).await;
                let _ = this.update(cx, |v, cx| {
                    if v.last_swipe.elapsed() >= std::time::Duration::from_millis(240) && v.drag.as_ref().is_some_and(|d| d.from.is_none()) {
                        v.drag = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn bounds_of(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.hits.borrow().iter().find(|(i, _)| i == id).map(|(_, b)| *b)
    }

    /// Fin d'un geste. À la souris : la carte reste où on l'a posée. Au trackpad : elle part si on l'a glissée
    /// assez loin vers l'extérieur, sinon elle revient.
    fn release(&mut self, screen_width: f32, cx: &mut Context<Self>) {
        let Some(d) = self.drag.take() else { return };
        match d.from {
            Some(_) if d.dx.abs() + d.dy.abs() > 4.0 => {
                // le cadre noté au dernier rendu inclut déjà le décalage du glissé : c'est la position posée
                if let Some(b) = self.bounds_of(&d.id) {
                    self.moved.insert(d.id.clone(), b.origin);
                    self.send(HudEvent::Gesture { surface: d.id, gesture: "move".into() });
                }
            }
            None => {
                let out = self.bounds_of(&d.id).map_or(1.0, |b| outward(b, screen_width));
                if d.dx * out > SWIPE && self.state.dismiss(&d.id) {
                    self.moved.remove(&d.id);
                    self.send(HudEvent::Gesture { surface: d.id.clone(), gesture: "dismiss".into() });
                    self.send(HudEvent::Dismiss(d.id));
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Une carte : se déplace à la souris, se congédie en la glissant à deux doigts vers l'extérieur, s'épingle d'un
    /// clic droit, ne disparaît pas tant qu'on la regarde. Son rectangle est noté pour que le HUD ne capte la souris
    /// que là.
    fn grab(&self, id: &str, el: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let (dx, dy) = self.drag.as_ref().filter(|d| d.id == id).map_or((0.0, 0.0), |d| (d.dx, d.dy));
        let swiping = self.drag.as_ref().is_some_and(|d| d.id == id && d.from.is_none());
        let hits = self.hits.clone();
        let key = id.to_string();
        let (a, b, c, d, e, f) = (id.to_string(), id.to_string(), id.to_string(), id.to_string(), id.to_string(), id.to_string());
        div()
            .id(SharedString::from(format!("grab-{id}")))
            .relative()
            .left(px(dx))
            .top(px(dy))
            .when(swiping, |el| el.opacity((1.0 - dx.abs() / (SWIPE * 2.2)).clamp(0.15, 1.0)))
            .child(el)
            .child(gpui_kit::canvas(move |bounds, _, _| hits.borrow_mut().push((key.clone(), bounds)), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over {
                    if this.state.hovered.as_deref() != Some(a.as_str()) {
                        this.state.hover(Some(a.clone()));
                        this.send(HudEvent::Gesture { surface: a.clone(), gesture: "hover".into() });
                    }
                } else if this.state.hovered.as_deref() == Some(a.as_str()) {
                    this.state.hover(None);
                }
                cx.notify();
            }))
            .on_scroll(cx.listener(move |this, ev: &gpui_kit::ScrollEvent, window, cx| {
                let delta = ev.delta.pixel_delta(window.line_height());
                let (x, y) = (f32::from(delta.x), f32::from(delta.y));
                let width = f32::from(window.viewport_size().width);
                this.swipe(&b, x, y, width, cx);
            }))
            .on_mouse_down(gpui_kit::MouseButton::Left, cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                this.drag = Some(Drag { id: c.clone(), dx: 0.0, dy: 0.0, from: Some((f32::from(ev.position.x), f32::from(ev.position.y))) });
                cx.notify();
            }))
            .on_mouse_move(cx.listener(move |this, ev: &gpui_kit::MouseMoveEvent, window, cx| {
                if let Some(drag) = this.drag.as_mut().filter(|x| x.id == d)
                    && let Some((fx, fy)) = drag.from
                {
                    if ev.pressed_button == Some(gpui_kit::MouseButton::Left) {
                        drag.dx = f32::from(ev.position.x) - fx;
                        drag.dy = f32::from(ev.position.y) - fy;
                    } else {
                        let w = f32::from(window.viewport_size().width);
                        this.release(w, cx);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(gpui_kit::MouseButton::Left, cx.listener(move |this, _: &gpui_kit::MouseUpEvent, window, cx| {
                if this.drag.as_ref().is_some_and(|x| x.id == e) {
                    let w = f32::from(window.viewport_size().width);
                    this.release(w, cx);
                }
            }))
            .on_mouse_down(gpui_kit::MouseButton::Right, cx.listener(move |this, _: &gpui_kit::MouseDownEvent, _, cx| {
                if this.state.pin(&f) {
                    this.send(HudEvent::Gesture { surface: f.clone(), gesture: "pin".into() });
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}

/// Identifiant de la pastille d'Alfred pour la vague.
/// Code du flux, sur le rail de l'en-tête : un vrai mot, pas un préfixe inventé.
fn kind_code(k: CardKind) -> &'static str {
    match k {
        CardKind::Info => "INFO",
        CardKind::Weather => "MÉTÉO",
        CardKind::Agenda => "AGENDA",
        CardKind::Mail => "COURRIER",
        CardKind::Finance => "FINANCE",
        CardKind::Task => "TÂCHES",
        CardKind::Alert => "ALERTE",
        CardKind::Github => "GITHUB",
    }
}

/// Ton d'une plaque : neutre, importante (arête, rail et halo ion), urgente (les mêmes en corail ; rien ne clignote).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Neutral,
    Important,
    Urgent,
}

/// Plaque de verre fumé macOS : fond dense en léger dégradé, bordure neutre de 1 px (blanc 10 %), filet lumineux en
/// haut, lumière diagonale teintée (6 %) ; double filet macOS et ombre à deux niveaux (voir `frame`). Urgente : bordure rouge discrète. Rien ne bouge au repos.
pub(crate) fn frame(tone: Tone) -> gpui_kit::Div {
    // double filet des fenêtres macOS : contour externe sombre (net sur fond clair), contour interne lumineux (net
    // sur fond sombre), un peu plus clair en haut ; ombre à deux niveaux, serrée puis ample
    let outer = match tone {
        Tone::Urgent => theme::alpha(theme::danger(), 0.6),
        _ => theme::outer_edge(),
    };
    let top = theme::glass_top();
    let inner = div().absolute().inset_0().rounded(px(theme::RADIUS - 1.0)).border(px(1.0)).border_color(theme::glass_edge());
    let top_l = div().absolute().top_0().left(px(theme::RADIUS)).w(relative(0.5)).h(px(1.0)).bg(linear_gradient(90.0, linear_color_stop(theme::alpha(top, 0.0), 0.0), linear_color_stop(top, 1.0)));
    let top_r = div().absolute().top_0().right(px(theme::RADIUS)).w(relative(0.5)).h(px(1.0)).bg(linear_gradient(90.0, linear_color_stop(top, 0.0), linear_color_stop(theme::alpha(top, 0.0), 1.0)));
    // lumière diagonale en haut à gauche, teintée très subtilement de la couleur d'ambiance (6 %)
    let sheen = div().absolute().inset_0().rounded(px(theme::RADIUS)).bg(linear_gradient(135.0, linear_color_stop(theme::alpha(theme::ambience(), 0.06), 0.0), linear_color_stop(theme::alpha(theme::ambience(), 0.0), 0.55)));
    let g = theme::shadow_gain();
    let shadow = |a: f32, y: f32, blur: f32| gpui_kit::BoxShadow { color: gpui_kit::hsla(0.0, 0.0, 0.0, a * g), offset: point(px(0.0), px(y)), blur_radius: px(blur), spread_radius: px(0.0), inset: false };
    div()
        .relative()
        .rounded(px(theme::RADIUS))
        .bg(theme::card_fill())
        .border(px(1.0))
        .border_color(outer)
        .shadow(vec![shadow(0.22, 2.0, 6.0), shadow(0.32, 12.0, 28.0)])
        .child(sheen)
        .child(
            // le contour interne, posé juste à l'intérieur du contour externe
            div().absolute().inset_0().child(inner),
        )
        .child(top_l)
        .child(top_r)
}

fn arrive_impl(id: &str, el: AnyElement, fill: bool) -> AnyElement {
    let key = id.to_string();
    let card = div().relative().when(fill, |d| d.size_full()).child(el).with_animation(
        SharedString::from(format!("arrive-{}-{id}", crate::fx::generation())),
        Animation::new(Duration::from_millis(crate::fx::span_ms(id))),
        move |d, t| {
            // dernière image : posée quoi qu'il arrive (jamais de plaque restée invisible)
            let p = if t >= 1.0 { 1.0 } else { crate::fx::progress(&key) };
            let (dx, dy) = if p >= 1.0 { (0.0, 0.0) } else { crate::fx::offset(&key) };
            let light = crate::fx::rim(p);
            let d = d.left(px(dx)).top(px(dy)).opacity(crate::fx::fade(p));
            if light <= 0.01 {
                return d;
            }
            // l'arête prend la lumière, puis s'éteint
            d.child(div().absolute().inset_0().rounded(px(theme::RADIUS)).border(px(1.0)).border_color(theme::alpha(theme::accent_light(), 0.85 * light)))
        },
    );
    div().relative().when(fill, |d| d.size_full()).child(card).child(crate::fx::materialize(id)).into_any_element()
}

/// Entrée d'une plaque : elle se pose quand le front de la vague d'Alfred l'atteint (voir [`crate::fx`]) : arête
/// qui prend la lumière, contact qui se trace, fondu court, glissé vers l'extérieur ; la vague traverse ensuite
/// son verre. Le texte est lisible vers 100 ms ; aucun brouillage de caractères.
pub(crate) fn arrive<E: IntoElement + 'static>(id: &str, el: E) -> AnyElement {
    arrive_impl(id, el.into_any_element(), false)
}


/// Horloge de l'onde (ses mouvements suivent le temps réel, sans à-coups entre deux images).
static VOICE_CLOCK: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

/// Marge autour du demi-cercle, pour son halo.
const DOME_MARGIN: f32 = 60.0;

/// Alfred, en haut de l'écran : un cercle fin dans le style de l'onde et, dedans, l'onde officielle d'Alfred
/// (la même que dans l'accueil), qui respire doucement et suit le niveau de la voix quand il y en a une.
fn paint_dome(b: Bounds<Pixels>, level: f32, window: &mut Window) {
    use crate::step_wave::{HUD_WAVE_H, HUD_WAVE_W, HUD_WAVE_Y, Look, paint_wave};
    let c = (f32::from(b.origin.x) + f32::from(b.size.width) / 2.0, f32::from(b.origin.y));
    let t = VOICE_CLOCK.elapsed().as_secs_f32();
    let wave = Bounds { origin: point(px(c.0 - HUD_WAVE_W / 2.0), px(c.1 + HUD_WAVE_Y - HUD_WAVE_H / 2.0)), size: gpui_kit::size(px(HUD_WAVE_W), px(HUD_WAVE_H)) };
    paint_wave(window, wave, Look { mic: level.clamp(0.0, 1.0), hud: 1.0, ..Look::rest(t, theme::ambience()) });
}

/// L'onde d'Alfred, seule en haut au centre de l'écran (8 px sous le bord), sans fond ni cercle : la même que dans
/// l'onboarding, en plus grand. Redessinée à chaque image tant qu'Alfred est actif (respiration, voix).
fn voice_wave(state: &HudState) -> AnyElement {
    use crate::step_wave::{HUD_WAVE_H, HUD_WAVE_W, HUD_WAVE_Y};
    let level = state.level;
    let (w, h) = (HUD_WAVE_W + 2.0 * DOME_MARGIN, HUD_WAVE_Y + HUD_WAVE_H / 2.0 + DOME_MARGIN);
    let dome = div()
        .relative()
        .w(px(w))
        .h(px(h))
        .with_animation("dome-onde", Animation::new(Duration::from_millis(1000)).repeat(), move |d, _| {
            d.child(canvas(|_, _, _| (), move |b: Bounds<Pixels>, _, window, _| paint_dome(b, level, window)).absolute().inset_0())
        })
        .into_any_element();
    div().absolute().top_0().left_0().right_0().flex().justify_center().child(dome).into_any_element()
}

fn rows(rows: &[Row]) -> impl IntoElement {
    div().flex().flex_col().gap(px(8.0)).children(rows.iter().map(|r| {
        let mut line = div().w_full().flex().items_baseline().gap(px(12.0)).text_size(px(14.0)).line_height(px(20.0));
        if !r.label.is_empty() {
            line = line.child(
                div()
                    .flex_none()
                    .min_w(px(48.0))
                    .max_w(px(108.0))
                    .truncate()
                    .font_family(theme::DISPLAY)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if r.emphasis { theme::accent_light() } else { theme::faint() })
                    .child(r.label.to_uppercase()),
            );
        }
        // le texte se replie dans la carte (min_w_0 : sinon un long mot ou une adresse déborde)
        line.child(div().flex_1().min_w_0().overflow_hidden().text_color(theme::text()).child(r.text.clone()))
    }))
}

/// Grand chiffre et son unité sur la même ligne de base, légende dessous.
pub(crate) fn metric(value: String, unit: String, caption: String, color: gpui_kit::Rgba) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(6.0))
                .child(div().min_w_0().truncate().font_family(theme::DISPLAY).text_size(px(44.0)).line_height(px(44.0)).font_weight(FontWeight::MEDIUM).text_color(color).child(value))
                .when(!unit.is_empty(), |d| d.child(div().flex_none().font_family(theme::DISPLAY).text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::accent_light()).child(unit))),
        )
                .when(!caption.is_empty(), |d| d.child(div().text_size(px(12.5)).line_height(px(17.0)).text_color(theme::muted()).child(caption)))
        .into_any_element()
}

/// Barre de progression : un trait fin, la part faite en ion ; le pourcentage est écrit.
pub(crate) fn progress(value: f32, caption: String) -> AnyElement {
    let v = value.clamp(0.0, 1.0);
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .w_full()
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .gap(px(10.0))
                .child(div().min_w_0().truncate().text_size(px(12.5)).text_color(theme::muted()).child(caption))
                .child(div().flex_none().font_family(theme::DISPLAY).text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(theme::accent_light()).child(format!("{} %", (v * 100.0).round() as u32))),
        )
        .child(div().h(px(2.0)).w_full().rounded_full().bg(theme::hairline()).child(div().h_full().rounded_full().bg(theme::accent()).w(relative(v))))
        .into_any_element()
}

/// Libellés sous une courbe.
pub(crate) fn axis(labels: &[String]) -> AnyElement {
    div()
        .flex()
        .justify_between()
        .font_family(theme::DISPLAY)
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::faint())
        .children(spread(labels, 5).into_iter().map(|l| div().child(l)))
        .into_any_element()
}

/// Glyphe seul, en ion pâle.
pub(crate) fn icon_chip(glyph: &'static str) -> AnyElement {
    div().flex_none().text_size(px(13.0)).text_color(theme::accent_light()).child(glyph).into_any_element()
}

/// En-tête d'une carte : le flux en petit, puis le titre et, à droite, l'heure ou le compte.
fn header(c: &Card) -> AnyElement {
    let urgent = c.kind == CardKind::Alert;
    div()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .when(urgent, |d| d.child(div().font_family(theme::DISPLAY).text_size(px(11.5)).line_height(px(13.0)).font_weight(FontWeight::MEDIUM).text_color(theme::danger()).child(kind_code(c.kind))))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(10.0))
                .child(div().flex_1().min_w_0().truncate().font_family(theme::DISPLAY).text_size(px(18.0)).line_height(px(22.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::text()).child(c.title.clone()))
                .when(!c.meta.is_empty(), |d| d.child(div().flex_none().max_w(px(130.0)).truncate().text_size(px(11.5)).text_color(theme::faint()).child(c.meta.clone()))),
        )
        .into_any_element()
}

fn card(c: &Card) -> AnyElement {
    arrive(&c.id, card_panel(c))
}

/// Une carte qui sort : à sa dernière place, elle glisse vers le bord le plus proche en s'effaçant.
fn ghost(g: &Ghost) -> AnyElement {
    let inner = match &g.of {
        Gone::Card(c) => card_panel(c).into_any_element(),
        Gone::Surface(s) => surface_view::panel_still(s),
    };
    let (dir, delay, total) = (g.dir, g.delay as f32, EXIT_MS + g.delay);
    div()
        .absolute()
        .left(g.at.origin.x)
        .top(g.at.origin.y)
        .w(g.at.size.width)
        .child(div().relative().w_full().child(inner).with_animation(SharedString::from(g.key.clone()), Animation::new(Duration::from_millis(total)), move |d, t| {
            let p = ((t * total as f32 - delay) / EXIT_MS as f32).clamp(0.0, 1.0);
            let e = ease_in_out(p);
            d.opacity(1.0 - e).left(px(dir * SLIDE * e))
        }))
        .into_any_element()
}

fn card_panel(c: &Card) -> gpui_kit::Div {
    let tone = if c.kind == CardKind::Alert { Tone::Urgent } else { Tone::Neutral };
    // un seul titre par carte ; l'agenda porte le sien (jour et nombre d'événements)
    let own_header = c.body.iter().any(|b| matches!(b, Body::Calendar { .. }));
    frame(tone)
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(14.0))
        .when(!own_header, |d| d.child(header(c)).child(rule()))
        .children(c.body.iter().map(|b| body(&c.id, b)))
        // alerte du Vigile : Monsieur peut dire qu'elle ne valait pas le dérangement
        .when(c.id.starts_with("alerte-"), |d| d.child(crate::cards::not_relevant(&c.id)))
}

/// Filet de séparation.
pub(crate) fn rule() -> AnyElement {
    div().w_full().h(px(1.0)).bg(theme::hairline()).into_any_element()
}

fn body(card_id: &str, b: &Body) -> AnyElement {
    match b {
        Body::Weather { now, condition, icon, rain, days } => crate::cards::weather(*now, condition, icon, rain.as_ref(), days),
        Body::Calendar { today, events } => crate::cards::calendar(card_id, today, events),
        Body::Movements { balance, projected, until, threshold, items } => crate::cards::movements(*balance, *projected, until, *threshold, items),
        Body::Answer { answer, detail, source } => crate::cards::answer(answer, detail, source),
        Body::Alarms { items } => crate::cards::alarms(card_id, items),
        Body::Rows { rows: r } => rows(r).into_any_element(),
        Body::Metric { value, unit, caption } => metric(value.clone(), unit.clone(), caption.clone(), theme::text()),
        Body::Chart { points, labels, threshold } => div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(chart::sparkline(points.clone(), *threshold, 52.0))
            // au plus 5 libellés, répartis (sinon ils débordent de la carte)
            .when(!labels.is_empty(), |d| d.child(axis(labels)))
            .into_any_element(),
        Body::Progress { value, caption } => progress(*value, caption.clone()),
    }
}

/// `n` éléments répartis régulièrement (premier et dernier compris).
pub(crate) fn spread(labels: &[String], n: usize) -> Vec<String> {
    if labels.len() <= n {
        return labels.to_vec();
    }
    (0..n).map(|i| labels[i * (labels.len() - 1) / (n - 1)].clone()).collect()
}

/// Surfaces d'une zone, cliquables comprises : tout vit dans le HUD (seuls les réglages et l'accueil sont des
/// fenêtres). Le HUD capte la souris au-dessus des cartes, et seulement là.
fn zone<'a>(s: &'a HudState, z: Zone) -> impl Iterator<Item = &'a Surface> + 'a {
    s.surfaces.iter().filter(move |x| x.place.zone == z)
}

impl HudView {
    fn stack<'a>(&self, items: impl Iterator<Item = &'a Surface>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        items.filter(|x| !self.moved.contains_key(&x.id)).map(|x| self.grab(&x.id, surface_view::panel(x, self.events.clone()), cx)).collect()
    }

    /// Cartes déplacées par Monsieur : là où il les a posées.
    fn placed(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        for (id, at) in self.moved.iter() {
            let el = if let Some(s) = self.state.surfaces.iter().find(|s| &s.id == id) {
                surface_view::panel(s, self.events.clone())
            } else if let Some(c) = self.state.cards.iter().find(|c| &c.id == id) {
                div().w(px(360.0)).child(card(c)).into_any_element()
            } else {
                continue;
            };
            out.push(div().absolute().left(at.x).top(at.y).child(self.grab(id, el, cx)).into_any_element());
        }
        out
    }
}

impl Render for HudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // apparence du système : repli quand la luminosité de l'écran derrière le HUD est inconnue
        theme::set_system_light(matches!(window.appearance(), gpui_kit::WindowAppearance::Light | gpui_kit::WindowAppearance::VibrantLight));
        crate::cards::set_events(self.events.clone());
        self.width = f32::from(window.viewport_size().width);
        // persistance apprise changée (carte regardée, fermée aussitôt, redemandée) : gardée par le moteur
        if std::mem::take(&mut self.state.linger_dirty) {
            self.send(HudEvent::Linger(self.state.linger.clone()));
        }
        self.hits.borrow_mut().clear();
        // cartes disparues : on oublie où elles avaient été posées
        let alive: Vec<String> = self.state.surfaces.iter().map(|s| s.id.clone()).chain(self.state.cards.iter().map(|c| c.id.clone())).collect();
        self.moved.retain(|id, _| alive.contains(id));
        let s = &self.state;
        let active = s.presence != Presence::Idle;
        let full: Vec<&Surface> = zone(s, Zone::Full).collect();
        let col = |d: gpui_kit::Div| d.absolute().flex().flex_col().gap(px(12.0));
        div()
            .size_full()
            .relative()
            .font_family(theme::DISPLAY)
            .text_color(theme::text())
            // plein écran : voile sombre, contenu au centre
            .when(!full.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(gpui_kit::rgba(0x000000a6))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(16.0))
                        .children(full.iter().map(|x| self.grab(&x.id, surface_view::panel(x, self.events.clone()), cx)).collect::<Vec<_>>())
                        .with_animation("full-in", Animation::new(Duration::from_millis(380)).with_easing(ease_in_out), |el, t| el.opacity(t)),
                )
            })
            .when(active, |d| {
                d.child(voice_wave(s))
            })
            // colonnes de droite et de gauche : une seule pile du haut en bas de l'écran (haut, puis un espace
            // élastique, puis bas). Les cartes ne rétrécissent pas et ne se recouvrent jamais ; si la pile déborde,
            // le surplus sort par le bas de l'écran plutôt que de passer sous une autre carte.
            .child({
                let top_right = if s.cards.is_empty() && zone(s, Zone::Right).next().is_none() { self.stack(zone(s, Zone::TopRight), cx) } else { Vec::new() };
                // les 5 cartes les plus récentes, puis les surfaces de droite
                let cards: Vec<AnyElement> = s.cards.iter().rev().take(5).rev().filter(|c| !self.moved.contains_key(&c.id)).map(|c| self.grab(&c.id, div().w(px(360.0)).child(card(c)).into_any_element(), cx)).collect();
                let right = self.stack(zone(s, Zone::Right), cx);
                let bottom = self.stack(zone(s, Zone::BottomRight), cx);
                // au-delà de 3, les plus anciennes se rangent en pile (un clic la déplie)
                let mut items: Vec<AnyElement> = top_right.into_iter().chain(cards).chain(right).collect();
                if items.len() <= DECK_AFTER {
                    self.deck_open = false;
                }
                let deck = if items.len() > DECK_AFTER && !self.deck_open {
                    let hidden = items.len() - DECK_AFTER;
                    items.drain(..hidden);
                    Some(self.deck(hidden, cx))
                } else {
                    None
                };
                // la pile ne sort jamais de l'écran : au-delà, elle défile (marges latérales pour les ombres)
                col(div())
                    .id("pile-droite")
                    .overflow_y_scroll()
                    .top(px(36.0))
                    .bottom(px(24.0))
                    .right(px(4.0))
                    .px(px(40.0))
                    .pb(px(36.0))
                    .gap(px(16.0))
                    .items_end()
                    .children(deck.into_iter().chain(items).map(|e| div().flex_none().child(e)))
                    .child(div().flex_1().min_h_0())
                    .children(bottom.into_iter().map(|e| div().flex_none().child(e)))
            })
            .child({
                let top = self.stack(zone(s, Zone::Left).chain(zone(s, Zone::TopLeft)), cx);
                let bottom = self.stack(zone(s, Zone::BottomLeft), cx);
                // 72 px : sous la barre de menu et les boutons des fenêtres macOS
                col(div())
                    .top(px(72.0 + self.confirm_h))
                    .bottom(px(60.0))
                    .left(px(44.0))
                    .gap(px(16.0))
                    .children(top.into_iter().map(|e| div().flex_none().child(e)))
                    .child(div().flex_1().min_h_0())
                    .children(bottom.into_iter().map(|e| div().flex_none().child(e)))
            })
            .child(col(div()).top(px(84.0)).left_0().right_0().items_center().children(self.stack(zone(s, Zone::Top), cx)))
            .child(col(div()).bottom(px(60.0)).left_0().right_0().items_center().children(self.stack(zone(s, Zone::Bottom), cx)))
            .child(div().absolute().inset_0().flex().flex_col().items_center().justify_center().gap(px(16.0)).children(self.stack(zone(s, Zone::Center), cx)))
            .children(self.placed(cx))
            .children(zone(s, Zone::At).map(|x| div().absolute().left(gpui_kit::relative(x.place.x)).top(gpui_kit::relative(x.place.y)).child(self.grab(&x.id, surface_view::panel(x, self.events.clone()), cx))).collect::<Vec<_>>())
            .children(self.ghosts.iter().map(ghost))
            // confirmation en haut à gauche, au même alignement que les cartes (sa marge garde l'ombre entière) ;
            // le HUD capte la souris sur la carte elle-même
            .when_some(self.confirm.clone(), |d, (view, h)| {
                use crate::confirm_view::{MARGIN, WIDTH};
                let hits = self.hits.clone();
                d.child(
                    div()
                        .absolute()
                        .left(px(44.0 - MARGIN))
                        .top(px(72.0 - MARGIN))
                        .w(px(WIDTH))
                        .h(px(h))
                        .child(view)
                        .child(gpui_kit::canvas(move |b, _, _| {
                            let inner = Bounds { origin: point(b.origin.x + px(MARGIN), b.origin.y + px(MARGIN)), size: gpui_kit::size(b.size.width - px(2.0 * MARGIN), b.size.height - px(2.0 * MARGIN)) };
                            hits.borrow_mut().push(("confirmation".into(), inner));
                        }, |_, _, _, _| {}).absolute().inset_0()),
                )
            })
    }
}
