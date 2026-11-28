//! Le HUD : fenêtre plein écran transparente, traversée par les clics, qui n'affiche que la pastille d'Alfred,
//! les coins de cadrage et les cartes d'information. Jamais de texte de conversation.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use akastan_core::hud::{Body, Card, CardKind, HudEvent, HudState, Presence, Row};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Context, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, ease_in_out, prelude::*, px,
};

use akastan_core::ui::{Surface, Zone};

use crate::{chart, surface_view, theme};

pub struct HudView {
    pub state: HudState,
    /// Gestes vers le noyau.
    pub events: Option<tokio::sync::mpsc::UnboundedSender<HudEvent>>,
    /// Rectangles des cartes au dernier rendu : seules zones où le HUD capte la souris.
    pub hits: Rc<RefCell<Vec<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    /// Carte en train d'être glissée (souris ou deux doigts).
    pub drag: Option<Drag>,
}

#[derive(Debug, Clone)]
pub struct Drag {
    pub id: String,
    /// Décalage horizontal accumulé.
    pub dx: f32,
    /// Point de départ (souris) ; `None` pour un glissé au trackpad.
    from: Option<f32>,
}

/// Au-delà, la carte part.
const SWIPE: f32 = 110.0;

impl HudView {
    pub fn new() -> Self {
        Self { state: HudState::default(), events: None, hits: Rc::new(RefCell::new(Vec::new())), drag: None }
    }

    fn send(&self, ev: HudEvent) {
        if let Some(e) = &self.events {
            let _ = e.send(ev);
        }
    }

    /// Fin d'un glissé : la carte part si on est allé assez loin, sinon elle revient.
    fn release(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.drag.take() else { return };
        if d.dx.abs() > SWIPE && self.state.dismiss(&d.id) {
            self.send(HudEvent::Gesture { surface: d.id.clone(), gesture: "dismiss".into() });
            self.send(HudEvent::Dismiss(d.id));
        }
        cx.notify();
    }

    /// Une carte qui se glisse pour la congédier (deux doigts ou souris), s'épingle d'un clic droit et ne
    /// disparaît pas tant qu'on la regarde. Son rectangle est noté pour que le HUD ne capte la souris que là.
    fn grab(&self, id: &str, el: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let dx = self.drag.as_ref().filter(|d| d.id == id).map_or(0.0, |d| d.dx);
        let hits = self.hits.clone();
        let (a, b, c, d, e, f) = (id.to_string(), id.to_string(), id.to_string(), id.to_string(), id.to_string(), id.to_string());
        div()
            .id(SharedString::from(format!("grab-{id}")))
            .relative()
            .left(px(dx))
            .opacity((1.0 - dx.abs() / (SWIPE * 2.2)).clamp(0.15, 1.0))
            .child(el)
            .child(gpui_kit::canvas(move |bounds, _, _| hits.borrow_mut().push(bounds), |_, _, _, _| {}).absolute().size_full())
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
                match ev.touch_phase {
                    gpui_kit::TouchPhase::Ended => this.release(cx),
                    _ if x.abs() > y.abs() || this.drag.as_ref().is_some_and(|d| d.id == b) => {
                        let d = this.drag.get_or_insert(Drag { id: b.clone(), dx: 0.0, from: None });
                        if d.id == b {
                            d.dx += x;
                        }
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .on_mouse_down(gpui_kit::MouseButton::Left, cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                this.drag = Some(Drag { id: c.clone(), dx: 0.0, from: Some(f32::from(ev.position.x)) });
                cx.notify();
            }))
            .on_mouse_move(cx.listener(move |this, ev: &gpui_kit::MouseMoveEvent, _, cx| {
                if let Some(drag) = this.drag.as_mut().filter(|x| x.id == d)
                    && let Some(from) = drag.from
                {
                    if ev.pressed_button == Some(gpui_kit::MouseButton::Left) {
                        drag.dx = f32::from(ev.position.x) - from;
                    } else {
                        this.release(cx);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(gpui_kit::MouseButton::Left, cx.listener(move |this, _: &gpui_kit::MouseUpEvent, _, cx| {
                if this.drag.as_ref().is_some_and(|x| x.id == e) {
                    this.release(cx);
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
        items.map(|x| self.grab(&x.id, surface_view::panel(x, None), cx)).collect()
    }
}

impl Render for HudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hits.borrow_mut().clear();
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
                    .children(s.cards.iter().rev().take(5).rev().map(|c| self.grab(&c.id, div().w(px(360.0)).child(card(c)).into_any_element(), cx)).collect::<Vec<_>>())
                    .children(self.stack(zone(s, Zone::Right), cx)),
            )
            .child(col(div()).top(px(96.0)).left(px(44.0)).children(self.stack(zone(s, Zone::Left).chain(zone(s, Zone::TopLeft)), cx)))
            .child(col(div()).top(px(96.0)).right(px(44.0)).items_end().when(zone(s, Zone::TopRight).next().is_some() && s.cards.is_empty() && zone(s, Zone::Right).next().is_none(), |d| d.children(self.stack(zone(s, Zone::TopRight), cx))))
            .child(col(div()).bottom(px(60.0)).left(px(44.0)).children(self.stack(zone(s, Zone::BottomLeft), cx)))
            .child(col(div()).bottom(px(60.0)).right(px(44.0)).items_end().children(self.stack(zone(s, Zone::BottomRight), cx)))
            .child(col(div()).top(px(84.0)).left_0().right_0().items_center().children(self.stack(zone(s, Zone::Top), cx)))
            .child(col(div()).bottom(px(60.0)).left_0().right_0().items_center().children(self.stack(zone(s, Zone::Bottom), cx)))
            .child(div().absolute().inset_0().flex().flex_col().items_center().justify_center().gap(px(16.0)).children(self.stack(zone(s, Zone::Center), cx)))
            .children(zone(s, Zone::At).map(|x| div().absolute().left(gpui_kit::relative(x.place.x)).top(gpui_kit::relative(x.place.y)).child(self.grab(&x.id, surface_view::panel(x, None), cx))).collect::<Vec<_>>())
    }
}
