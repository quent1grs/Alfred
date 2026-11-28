//! Le HUD : fenêtre plein écran transparente, traversée par les clics, qui n'affiche que la pastille d'Alfred,
//! les coins de cadrage et les cartes d'information. Jamais de texte de conversation.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use akastan_core::hud::{Body, Card, CardKind, HudEvent, HudState, Presence, Row};
use gpui_kit::{
    Animation, Bounds, Pixels, AnimationExt as _, AnyElement, Context, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, ease_in_out, prelude::*, px,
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
    /// Après un congé, l'élan du trackpad est ignoré jusqu'à cet instant.
    quiet_until: std::time::Instant,
    /// Dernier mouvement à deux doigts (une pause ramène la carte en place).
    last_swipe: std::time::Instant,
}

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
            quiet_until: std::time::Instant::now(),
            last_swipe: std::time::Instant::now(),
        }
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
                        this.state.hovered = Some(a.clone());
                        this.send(HudEvent::Gesture { surface: a.clone(), gesture: "hover".into() });
                    }
                } else if this.state.hovered.as_deref() == Some(a.as_str()) {
                    this.state.hovered = None;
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

fn presence_label(p: Presence) -> &'static str {
    match p {
        Presence::Idle => "",
        Presence::Listening => "à l'écoute",
        Presence::Thinking => "réfléchit",
        Presence::Speaking => "parle",
    }
}

fn kind_glyph(k: CardKind) -> &'static str {
    match k {
        CardKind::Info => "◦",
        CardKind::Weather => "☀︎",
        CardKind::Agenda => "◷",
        CardKind::Mail => "✉︎",
        CardKind::Finance => "€",
        CardKind::Task => "✓",
        CardKind::Alert => "!",
        CardKind::Github => "⌥",
    }
}

fn corner(top: bool, left: bool, visible: bool) -> impl IntoElement {
    let mut c = div().absolute().size(px(26.0)).border_color(theme::corner());
    c = if top { c.top(px(22.0)).border_t(px(1.0)) } else { c.bottom(px(22.0)).border_b(px(1.0)) };
    c = if left { c.left(px(22.0)).border_l(px(1.0)) } else { c.right(px(22.0)).border_r(px(1.0)) };
    c = match (top, left) {
        (true, true) => c.rounded_tl(px(theme::RADIUS)),
        (true, false) => c.rounded_tr(px(theme::RADIUS)),
        (false, true) => c.rounded_bl(px(theme::RADIUS)),
        (false, false) => c.rounded_br(px(theme::RADIUS)),
    };
    let id = SharedString::from(format!("corner-{top}-{left}-{visible}"));
    c.with_animation(id, Animation::new(Duration::from_millis(500)).with_easing(ease_in_out), move |el, t| {
        el.opacity(if visible { t } else { 1.0 - t })
    })
}

pub(crate) fn glass() -> gpui_kit::Div {
    div()
        .bg(theme::glass())
        .border(px(0.5))
        .border_color(theme::border())
        .rounded(px(theme::RADIUS))
        .shadow(vec![gpui_kit::BoxShadow {
            color: theme::shadow(),
            offset: gpui_kit::point(px(0.0), px(18.0)),
            blur_radius: px(50.0),
            spread_radius: px(0.0),
            inset: false,
        }])
}

/// Pastille d'état en haut au centre : point bleu pulsant, « Alfred », onde animée quand il parle.
fn status_pill(state: &HudState) -> AnyElement {
    let speaking = state.presence == Presence::Speaking;
    let level = state.level;
    let bars = [5.0_f32, 11.0, 16.0, 8.0, 13.0, 6.0];
    let wave = div().flex().items_center().gap(px(3.0)).h(px(16.0)).children(bars.iter().enumerate().map(|(i, &h)| {
        let bar = div().w(px(2.0)).rounded(px(1.0)).bg(theme::text());
        if speaking {
            let base = h * (0.45 + 0.55 * level.max(0.25));
            bar.h(px(base))
                .with_animation(
                    SharedString::from(format!("wave-{i}")),
                    Animation::new(Duration::from_millis(800 + 130 * i as u64)).repeat().with_easing(ease_in_out),
                    move |el, t| {
                        let k = if t < 0.5 { t * 2.0 } else { 2.0 - t * 2.0 };
                        el.h(px(base * (0.35 + 0.65 * k)))
                    },
                )
                .into_any_element()
        } else {
            bar.h(px(3.0)).opacity(0.5).into_any_element()
        }
    }));
    let dot = div().size(px(7.0)).rounded_full().bg(theme::accent()).with_animation(
        "dot",
        Animation::new(Duration::from_millis(1800)).repeat().with_easing(ease_in_out),
        |el, t| el.opacity(0.55 + 0.45 * (1.0 - (2.0 * t - 1.0).abs())),
    );
    div()
        .absolute()
        .top(px(30.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            glass()
                .flex()
                .items_center()
                .gap(px(12.0))
                .h(px(34.0))
                .px(px(16.0))
                .text_size(px(12.0))
                .child(dot)
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Alfred"))
                .child(wave)
                .child(div().text_color(theme::muted()).child(presence_label(state.presence)))
                .with_animation(
                    "pill-in",
                    Animation::new(Duration::from_millis(450)).with_easing(gpui_kit::ease_out_quint()),
                    |el, t| el.opacity(t).mt(px(10.0 * (1.0 - t))),
                ),
        )
        .into_any_element()
}

fn rows(rows: &[Row]) -> impl IntoElement {
    div().flex().flex_col().gap(px(7.0)).children(rows.iter().enumerate().map(|(i, r)| {
        let mut line = div().w_full().flex().gap(px(10.0)).text_size(px(14.0)).line_height(px(19.0));
        if !r.label.is_empty() {
            line = line.child(
                div().flex_none().min_w(px(44.0)).max_w(px(110.0)).truncate().text_size(px(12.0)).text_color(if r.emphasis { theme::accent() } else { theme::faint() }).child(r.label.clone()),
            );
        }
        // le texte se replie dans la carte (min_w_0 : sinon un long mot ou une adresse déborde)
        line.child(div().flex_1().min_w_0().overflow_hidden().text_color(theme::text()).child(r.text.clone())).with_animation(
            SharedString::from(format!("row-{i}-{}", r.text)),
            Animation::new(Duration::from_millis(350 + 45 * i as u64)).with_easing(gpui_kit::ease_out_quint()),
            |el, t| el.opacity(t).ml(px(6.0 * (1.0 - t))),
        )
    }))
}

fn body(b: &Body) -> AnyElement {
    match b {
        Body::Rows { rows: r } => rows(r).into_any_element(),
        Body::Metric { value, unit, caption } => div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(4.0))
                    .child(div().min_w_0().truncate().text_size(px(34.0)).font_weight(FontWeight::LIGHT).child(value.clone()))
                    .child(div().flex_none().text_size(px(15.0)).text_color(theme::muted()).child(unit.clone())),
            )
            .when(!caption.is_empty(), |d| d.child(div().text_size(px(13.0)).text_color(theme::muted()).child(caption.clone())))
            .into_any_element(),
        Body::Chart { points, labels, threshold } => div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(chart::sparkline(points.clone(), *threshold, 46.0))
            .when(!labels.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(10.0))
                        .text_color(theme::faint())
                        // au plus 5 libellés, répartis (sinon ils débordent de la carte)
                        .children(spread(labels, 5).into_iter().map(|l| div().child(l))),
                )
            })
            .into_any_element(),
        Body::Progress { value, caption } => div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .h(px(3.0))
                    .w_full()
                    .rounded(px(2.0))
                    .bg(theme::hairline())
                    .child(div().h_full().rounded(px(2.0)).bg(theme::accent()).w(gpui_kit::relative(*value))),
            )
            .when(!caption.is_empty(), |d| d.child(div().text_size(px(12.0)).text_color(theme::muted()).child(caption.clone())))
            .into_any_element(),
    }
}

/// `n` éléments répartis régulièrement (premier et dernier compris).
pub(crate) fn spread(labels: &[String], n: usize) -> Vec<String> {
    if labels.len() <= n {
        return labels.to_vec();
    }
    (0..n).map(|i| labels[i * (labels.len() - 1) / (n - 1)].clone()).collect()
}

fn card(c: &Card) -> AnyElement {
    glass()
        .w_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .pt(px(14.0))
        .px(px(16.0))
        .pb(px(16.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(11.0))
                .child(div().flex_none().text_color(theme::faint()).child(kind_glyph(c.kind)))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(theme::muted()).child(c.title.clone()))
                .child(div().flex_none().max_w(px(120.0)).truncate().text_color(theme::faint()).child(c.meta.clone())),
        )
        .children(c.body.iter().map(body))
        .with_animation(
            SharedString::from(format!("card-{}", c.id)),
            Animation::new(Duration::from_millis(420)).with_easing(gpui_kit::ease_out_quint()),
            |el, t| el.opacity(t).mt(px(-8.0 * (1.0 - t))),
        )
        .into_any_element()
}

/// Surfaces d'une zone (hors surfaces cliquables, qui ont leur fenêtre).
fn zone<'a>(s: &'a HudState, z: Zone) -> impl Iterator<Item = &'a Surface> + 'a {
    s.surfaces.iter().filter(move |x| x.place.zone == z && !x.interactive())
}

impl HudView {
    fn stack<'a>(&self, items: impl Iterator<Item = &'a Surface>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        items.filter(|x| !self.moved.contains_key(&x.id)).map(|x| self.grab(&x.id, surface_view::panel(x, None), cx)).collect()
    }

    /// Cartes déplacées par Monsieur : là où il les a posées.
    fn placed(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        for (id, at) in self.moved.iter() {
            let el = if let Some(s) = self.state.surfaces.iter().find(|s| &s.id == id && !s.interactive()) {
                surface_view::panel(s, None)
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            .font_family(theme::FONT)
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
                        .children(full.iter().map(|x| self.grab(&x.id, surface_view::panel(x, None), cx)).collect::<Vec<_>>())
                        .with_animation("full-in", Animation::new(Duration::from_millis(380)).with_easing(ease_in_out), |el, t| el.opacity(t)),
                )
            })
            .when(active, |d| {
                d.child(corner(true, true, true))
                    .child(corner(true, false, true))
                    .child(corner(false, true, true))
                    .child(corner(false, false, true))
                    .child(status_pill(s))
            })
            .child(
                col(div())
                    .top(px(96.0))
                    .right(px(44.0))
                    .items_end()
                    .max_h(px(2000.0))
                    // les 5 cartes les plus récentes, puis les surfaces de droite : la colonne ne sort jamais de l'écran
                    .children(s.cards.iter().rev().take(5).rev().filter(|c| !self.moved.contains_key(&c.id)).map(|c| self.grab(&c.id, div().w(px(360.0)).child(card(c)).into_any_element(), cx)).collect::<Vec<_>>())
                    .children(self.stack(zone(s, Zone::Right), cx)),
            )
            .child(col(div()).top(px(96.0)).left(px(44.0)).children(self.stack(zone(s, Zone::Left).chain(zone(s, Zone::TopLeft)), cx)))
            .child(col(div()).top(px(96.0)).right(px(44.0)).items_end().when(zone(s, Zone::TopRight).next().is_some() && s.cards.is_empty() && zone(s, Zone::Right).next().is_none(), |d| d.children(self.stack(zone(s, Zone::TopRight), cx))))
            .child(col(div()).bottom(px(60.0)).left(px(44.0)).children(self.stack(zone(s, Zone::BottomLeft), cx)))
            .child(col(div()).bottom(px(60.0)).right(px(44.0)).items_end().children(self.stack(zone(s, Zone::BottomRight), cx)))
            .child(col(div()).top(px(84.0)).left_0().right_0().items_center().children(self.stack(zone(s, Zone::Top), cx)))
            .child(col(div()).bottom(px(60.0)).left_0().right_0().items_center().children(self.stack(zone(s, Zone::Bottom), cx)))
            .child(div().absolute().inset_0().flex().flex_col().items_center().justify_center().gap(px(16.0)).children(self.stack(zone(s, Zone::Center), cx)))
            .children(self.placed(cx))
            .children(zone(s, Zone::At).map(|x| div().absolute().left(gpui_kit::relative(x.place.x)).top(gpui_kit::relative(x.place.y)).child(self.grab(&x.id, surface_view::panel(x, None), cx))).collect::<Vec<_>>())
    }
}
