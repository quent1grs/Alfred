//! Le HUD : fenêtre plein écran transparente, traversée par les clics, qui n'affiche que la pastille d'Alfred,
//! les coins de cadrage et les cartes d'information. Jamais de texte de conversation.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use akastan_core::hud::{Body, Card, CardKind, HudEvent, HudState, Presence, Row};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Bounds, Context, FontWeight, IntoElement, ParentElement, PathBuilder, Pixels, Render, Rgba, SharedString,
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
    /// Après un congé, l'élan du trackpad est ignoré jusqu'à cet instant.
    quiet_until: std::time::Instant,
    /// Dernier mouvement à deux doigts (une pause ramène la carte en place).
    last_swipe: std::time::Instant,
    /// Nombre d'apparitions d'Alfred : chacune rejoue la goutte et ses ondes.
    pub appeared: u32,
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
            appeared: 0,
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

/// Plaque holographique en noir et blanc : verre noir transparent, reflets blancs en diagonale, fines lignes de
/// balayage, filet de lumière blanche en haut ; un contour violet très fin. Pas d'ombre. Importante : contour plus
/// marqué ; urgente : contour corail. Tout est fixe : rien ne bouge au repos.
/// Point du contour arrondi (rectangle `w` × `h`, rayon `r`) à l'abscisse curviligne `s`, en partant du haut à gauche.
fn rim_point(w: f32, h: f32, r: f32, s: f32) -> (f32, f32) {
    let (sw, sh) = ((w - 2.0 * r).max(0.0), (h - 2.0 * r).max(0.0));
    let arc = std::f32::consts::FRAC_PI_2 * r;
    let total = 2.0 * (sw + sh) + 4.0 * arc;
    let mut s = s.rem_euclid(total);
    // côtés et coins dans l'ordre : haut, coin haut droit, droite, coin bas droit, bas, coin bas gauche, gauche, coin haut gauche
    let corner = |cx: f32, cy: f32, a0: f32, s: f32| {
        let a = a0 + s / r.max(0.001);
        (cx + r * a.cos(), cy + r * a.sin())
    };
    use std::f32::consts::PI;
    if s < sw { return (r + s, 0.0) }
    s -= sw;
    if s < arc { return corner(w - r, r, -PI / 2.0, s) }
    s -= arc;
    if s < sh { return (w, r + s) }
    s -= sh;
    if s < arc { return corner(w - r, h - r, 0.0, s) }
    s -= arc;
    if s < sw { return (w - r - s, h) }
    s -= sw;
    if s < arc { return corner(r, h - r, PI / 2.0, s) }
    s -= arc;
    if s < sh { return (0.0, h - r - s) }
    s -= sh;
    corner(r, r, PI, s.min(arc))
}

/// Horloge commune des contours (secondes depuis le lancement).
fn rim_clock() -> f32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f32()
}

/// Images par seconde du contour : assez pour un mouvement lent fluide, quatre fois moins qu'un écran à 120 Hz.
const RIM_FPS: u64 = 30;

thread_local! {
    /// Fenêtres dont la prochaine image du contour est déjà demandée (une seule demande par fenêtre).
    static RIM_PENDING: RefCell<std::collections::HashSet<u64>> = RefCell::new(Default::default());
}

/// Demande l'image suivante de la fenêtre dans 1/30 s (et non à chaque rafraîchissement de l'écran).
fn rim_schedule(window: &mut Window, cx: &mut gpui_kit::App) {
    let id = window.window_handle().window_id().as_u64();
    if !RIM_PENDING.with(|p| p.borrow_mut().insert(id)) {
        return;
    }
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(Duration::from_millis(1000 / RIM_FPS)).await;
            RIM_PENDING.with(|p| p.borrow_mut().remove(&id));
            let _ = cx.update(|window, _| window.refresh());
        })
        .detach();
}

/// Mélange de deux couleurs (`k` de 0 à 1).
fn mix(a: Rgba, b: Rgba, k: f32) -> Rgba {
    let l = |x: f32, y: f32| x + (y - x) * k;
    Rgba { r: l(a.r, b.r), g: l(a.g, b.g), b: l(a.b, b.b), a: l(a.a, b.a) }
}

/// Fluide sur le contour : trois coulées lentes qui naissent, glissent le long du bord et s'effacent, en dégradé du
/// lavande vers un jaune paille, en tons pastel (jamais vifs). Redessinées à 30 images par seconde tant qu'une carte est visible.
fn rim_light(urgent: bool) -> impl IntoElement {
    canvas(|_, _, _| (), move |b: Bounds<Pixels>, _, window, cx| {
        let (x0, y0) = (f32::from(b.origin.x) + 0.25, f32::from(b.origin.y) + 0.25);
        let (w, h) = (f32::from(b.size.width) - 0.5, f32::from(b.size.height) - 0.5);
        if w < 20.0 || h < 20.0 {
            return;
        }
        let r = theme::RADIUS.min(w / 2.0).min(h / 2.0);
        let total = 2.0 * (w + h - 4.0 * r) + 2.0 * std::f32::consts::PI * r;
        let t = rim_clock();
        // décalage propre à chaque carte (sa taille) : elles ne coulent pas ensemble
        let seed = ((w * 7.0 + h * 13.0) % 97.0) / 97.0 * std::f32::consts::TAU;
        // pastel lumineux : lavande vive et jaune beurre
        let violet = if urgent { gpui_kit::rgba(0xff7f93ff) } else { gpui_kit::rgba(0xb08cffff) };
        let gold = if urgent { gpui_kit::rgba(0xffb87aff) } else { gpui_kit::rgba(0xffdf7eff) };
        const N: usize = 16;
        // (vitesse en tours par seconde, période d'apparition en s, longueur relative, déphasage)
        for (k, (speed, breath, len, ph)) in [(0.045_f32, 7.0_f32, 0.42_f32, 0.0_f32), (-0.03, 9.5, 0.32, 2.1), (0.025, 12.0, 0.26, 4.3)].into_iter().enumerate() {
            // apparition et disparition en douceur (enveloppe sinusoïdale au carré : longs creux, rien de brusque)
            let life = (0.5 + 0.5 * (t * std::f32::consts::TAU / breath + ph + seed).sin()).powf(1.3);
            if life < 0.02 {
                continue;
            }
            // la coulée s'étire et se resserre en vivant
            let tail = total * len * (0.6 + 0.4 * life);
            // avance visqueuse : la coulée ralentit et repart, comme un liquide qui s'étale
            let head = (t * speed + k as f32 * 0.33) * total + seed * total / std::f32::consts::TAU + 0.05 * total * (t * 0.35 + ph).sin() + 0.015 * total * (t * 0.9 + 2.0 * ph).sin();
            for i in 0..N {
                let (a, z) = (i as f32 / N as f32, (i + 1) as f32 / N as f32);
                // le tronçon suit le contour point par point (tous les 3 px environ) : arrondis lisses dans les coins
                let (s0, s1) = (head - tail * (1.0 - a), head - tail * (1.0 - z));
                let steps = (((s1 - s0) / 3.0).ceil() as usize).clamp(2, 32);
                let pts: Vec<_> = (0..=steps).map(|j| rim_point(w, h, r, s0 + (s1 - s0) * j as f32 / steps as f32)).map(|(x, y)| point(px(x0 + x), px(y0 + y))).collect();
                // goutte : transparente et fine aux deux bouts, pleine et plus épaisse au milieu ; violet à l'arrière, doré à l'avant
                let m = (a + z) * 0.5;
                let body = (m * std::f32::consts::PI).sin().powf(1.1);
                let col = mix(violet, gold, m);
                let thick = 0.55 + 0.75 * body;
                for (width, alpha) in [(4.5_f32, 0.26_f32), (2.2, 0.55), (1.4, 1.0)] {
                    let mut pb = PathBuilder::stroke(px(width * thick));
                    pb.move_to(pts[0]);
                    for q in &pts[1..] {
                        pb.line_to(*q);
                    }
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, theme::alpha(col, alpha * body * life));
                    }
                }
            }
        }
        rim_schedule(window, cx);
    })
    .absolute()
    .inset_0()
}

pub(crate) fn frame(tone: Tone) -> gpui_kit::Div {
    let white = gpui_kit::rgba(0xffffffff);
    let edge = match tone {
        Tone::Neutral => theme::alpha(theme::violet(), 0.75),
        Tone::Important => theme::violet(),
        Tone::Urgent => theme::alpha(theme::danger(), 0.85),
    };
    // filet du haut : blanc, effacé vers les bords
    let top_l = div().absolute().top_0().left(px(theme::RADIUS)).w(relative(0.5)).h(px(1.0)).bg(linear_gradient(90.0, linear_color_stop(theme::alpha(white, 0.0), 0.0), linear_color_stop(theme::alpha(white, 0.55), 1.0)));
    let top_r = div().absolute().top_0().right(px(theme::RADIUS)).w(relative(0.5)).h(px(1.0)).bg(linear_gradient(90.0, linear_color_stop(theme::alpha(white, 0.55), 0.0), linear_color_stop(theme::alpha(white, 0.0), 1.0)));
    let top_glow = div().absolute().top_0().left(px(theme::RADIUS * 2.0)).right(px(theme::RADIUS * 2.0)).h(px(4.0)).bg(linear_gradient(180.0, linear_color_stop(theme::alpha(white, 0.07), 0.0), linear_color_stop(theme::alpha(white, 0.0), 1.0)));
    // reflets en diagonale : un clair en haut à gauche, un plus discret en bas à droite
    let sheen = div().absolute().inset_0().rounded(px(theme::RADIUS)).bg(linear_gradient(135.0, linear_color_stop(theme::alpha(white, 0.07), 0.0), linear_color_stop(theme::alpha(white, 0.0), 0.5)));
    let sheen_back = div().absolute().inset_0().rounded(px(theme::RADIUS)).bg(linear_gradient(135.0, linear_color_stop(theme::alpha(white, 0.0), 0.55), linear_color_stop(theme::alpha(white, 0.04), 1.0)));
    // lignes de balayage, à l'écart des coins arrondis
    let scan = canvas(|_, _, _| (), |b: Bounds<Pixels>, _, window, _| {
        let (x0, y0) = (f32::from(b.origin.x) + theme::RADIUS * 0.6, f32::from(b.origin.y) + theme::RADIUS);
        let (w, h) = (f32::from(b.size.width) - theme::RADIUS * 1.2, f32::from(b.size.height) - 2.0 * theme::RADIUS);
        let mut y = 0.0;
        while y < h {
            window.paint_quad(gpui_kit::fill(Bounds { origin: point(px(x0), px(y0 + y)), size: gpui_kit::size(px(w), px(1.0)) }, gpui_kit::rgba(0xffffff09)));
            y += 3.0;
        }
    })
    .absolute()
    .inset_0();
    div()
        .relative()
        .rounded(px(theme::RADIUS))
        .bg(theme::card_fill())
        // contour violet très fin
        .border(px(0.5))
        .border_color(edge)
        .child(sheen)
        .child(sheen_back)
        .child(scan)
        .child(top_glow)
        .child(top_l)
        .child(top_r)
        .child(rim_light(matches!(tone, Tone::Urgent)))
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

/// Comme [`arrive`], pour une plaque qui remplit son parent (fenêtre d'une surface cliquable).
pub(crate) fn arrive_fill<E: IntoElement + 'static>(id: &str, el: E) -> AnyElement {
    arrive_impl(id, el.into_any_element(), true)
}

/// Horloge de l'onde (ses mouvements suivent le temps réel, sans à-coups entre deux images).
static VOICE_CLOCK: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

/// Rayon du demi-cercle d'Alfred, accroché en haut de l'écran.
const DOME_R: f32 = 42.0;
/// Marge autour, pour les ondes qui s'en détachent.
const DOME_MARGIN: f32 = 60.0;

/// Le demi-cercle d'Alfred, en haut de l'écran : deux ondes concentriques en trait violet très fin, sans fond. Quand Alfred
/// parle, elles ondulent au rythme de sa voix et respirent ; au repos (ou quand Monsieur parle), lisses et immobiles.
fn paint_dome(b: Bounds<Pixels>, level: f32, speaking: bool, window: &mut Window) {
    let c = (f32::from(b.origin.x) + f32::from(b.size.width) / 2.0, f32::from(b.origin.y));
    let t = if speaking { VOICE_CLOCK.elapsed().as_secs_f32() } else { 0.0 };
    let level = if speaking { level.clamp(0.0, 1.0).max(0.12) } else { 0.0 };
    let pi = std::f32::consts::PI;
    // bord : ondulation nulle aux deux extrémités (là où il touche le haut de l'écran)
    let edge = move |a: f32, r: f32, amp: f32, ph: f32| {
        let taper = a.sin().max(0.0).powf(0.7);
        r + amp * taper * (0.6 * (7.0 * a + t * 4.2 + ph).sin() + 0.4 * (12.0 * a - t * 5.6 + 1.7 * ph).sin())
    };
    let arc = |window: &mut Window, r: f32, amp: f32, ph: f32, fill: bool, wd: f32, col: Rgba| {
        const N: usize = 72;
        let mut pb = if fill { PathBuilder::fill() } else { PathBuilder::stroke(px(wd)) };
        for i in 0..=N {
            let a = pi * i as f32 / N as f32;
            let rr = edge(a, r, amp, ph);
            let q = point(px(c.0 + rr * a.cos()), px(c.1 + rr * a.sin()));
            if i == 0 { pb.move_to(q) } else { pb.line_to(q) }
        }
        if fill {
            pb.close();
        }
        if let Ok(path) = pb.build() {
            window.paint_path(path, col);
        }
    };
    // deux ondes concentriques, chacune avec sa phase ; quand Alfred parle, elles ondulent avec sa voix et leur
    // rayon respire
    for (k, &(dr, ph, gain)) in [(0.0_f32, 0.0_f32, 1.0_f32), (12.0, 2.1, 0.7)].iter().enumerate() {
        let amp = (5.0 + 16.0 * level) * level.min(1.0).max(if speaking { 0.25 } else { 0.0 }) * (1.0 + 0.3 * k as f32);
        let r = DOME_R + dr + 6.0 * level * (t * 3.0 + ph).sin();
        // même trait que le contour des cartes : violet, très fin
        arc(window, r, amp, ph, false, 6.0, Rgba { a: 0.12 * gain, ..theme::violet() });
        arc(window, r, amp, ph, false, 2.5, Rgba { a: 0.22 * gain, ..theme::violet() });
        arc(window, r, amp, ph, false, 1.1, Rgba { a: 1.0, ..theme::violet() });
    }
}

/// Le demi-cercle d'Alfred, seul à l'écran à sa place, accroché en haut au centre.
fn voice_wave(state: &HudState) -> AnyElement {
    let speaking = state.presence == Presence::Speaking;
    let level = state.level;
    let (w, h) = (2.0 * (DOME_R + DOME_MARGIN), DOME_R + DOME_MARGIN);
    let dome = if speaking {
        // seulement pendant qu'il parle : le dôme bouge ; sinon, aucune image n'est redessinée
        div()
            .w(px(w))
            .h(px(h))
            .with_animation("dome-parle", Animation::new(Duration::from_millis(1000)).repeat(), move |d, _| {
                d.child(canvas(|_, _, _| (), move |b: Bounds<Pixels>, _, window, _| paint_dome(b, level, true, window)).size_full())
            })
            .into_any_element()
    } else {
        canvas(|_, _, _| (), move |b: Bounds<Pixels>, _, window, _| paint_dome(b, level, false, window)).w(px(w)).h(px(h)).into_any_element()
    };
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
        .child(div().font_family(theme::DISPLAY).text_size(px(11.5)).line_height(px(13.0)).font_weight(FontWeight::MEDIUM).text_color(if urgent { theme::danger() } else { theme::muted() }).child(kind_code(c.kind)))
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
    let tone = if c.kind == CardKind::Alert { Tone::Urgent } else { Tone::Neutral };
    let panel = frame(tone).w_full().flex().flex_col().gap(px(12.0)).p(px(theme::PAD)).child(header(c)).child(rule()).children(c.body.iter().map(|b| body(&c.id, b)));
    arrive(&c.id, panel)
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
        crate::cards::set_events(self.events.clone());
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
                        .children(full.iter().map(|x| self.grab(&x.id, surface_view::panel(x, None), cx)).collect::<Vec<_>>())
                        .with_animation("full-in", Animation::new(Duration::from_millis(380)).with_easing(ease_in_out), |el, t| el.opacity(t)),
                )
            })
            .when(active, |d| {
                d.child(voice_wave(s))
            })
            .child(
                col(div())
                    .top(px(36.0))
                    .right(px(44.0))
                    .items_end()
                    .max_h(px(2000.0))
                    // les 5 cartes les plus récentes, puis les surfaces de droite : la colonne ne sort jamais de l'écran
                    .children(s.cards.iter().rev().take(5).rev().filter(|c| !self.moved.contains_key(&c.id)).map(|c| self.grab(&c.id, div().w(px(360.0)).child(card(c)).into_any_element(), cx)).collect::<Vec<_>>())
                    .children(self.stack(zone(s, Zone::Right), cx)),
            )
            .child(col(div()).top(px(36.0)).left(px(44.0)).children(self.stack(zone(s, Zone::Left).chain(zone(s, Zone::TopLeft)), cx)))
            .child(col(div()).top(px(36.0)).right(px(44.0)).items_end().when(zone(s, Zone::TopRight).next().is_some() && s.cards.is_empty() && zone(s, Zone::Right).next().is_none(), |d| d.children(self.stack(zone(s, Zone::TopRight), cx))))
            .child(col(div()).bottom(px(60.0)).left(px(44.0)).children(self.stack(zone(s, Zone::BottomLeft), cx)))
            .child(col(div()).bottom(px(60.0)).right(px(44.0)).items_end().children(self.stack(zone(s, Zone::BottomRight), cx)))
            .child(col(div()).top(px(84.0)).left_0().right_0().items_center().children(self.stack(zone(s, Zone::Top), cx)))
            .child(col(div()).bottom(px(60.0)).left_0().right_0().items_center().children(self.stack(zone(s, Zone::Bottom), cx)))
            .child(div().absolute().inset_0().flex().flex_col().items_center().justify_center().gap(px(16.0)).children(self.stack(zone(s, Zone::Center), cx)))
            .children(self.placed(cx))
            .children(zone(s, Zone::At).map(|x| div().absolute().left(gpui_kit::relative(x.place.x)).top(gpui_kit::relative(x.place.y)).child(self.grab(&x.id, surface_view::panel(x, None), cx))).collect::<Vec<_>>())
    }
}
