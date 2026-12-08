//! Fond atmosphérique de l'accueil (sur le noir profond de la fenêtre) : deux grandes masses lumineuses très diffuses, qui dérivent
//! lentement pendant tout le parcours. Quatre teintes au choix ; un changement passe en fondu de 400 ms.
//!
//! Vue à part, redessinée à 30 images par seconde (seule elle) ; immobile si « Réduire les animations » est actif ou
//! si la fenêtre n'est pas au premier plan. Par image : 2 ombres floutées par le GPU.

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use gpui_kit::{BoxShadow, Context, IntoElement, ParentElement, Render, Rgba, Styled, Task, Window, div, point, px, relative};

use crate::design::{alpha, mix};

/// Les quatre ambiances : nom affiché et teinte.
pub const AMBIENCES: [(&str, u32); 4] = [("Violet Alfred", 0x7c66dc), ("Bleu nuit", 0x3d63dd), ("Émeraude", 0x12a594), ("Ambre chaud", 0xe08a3c)];

/// Durée du fondu entre deux ambiances.
const FADE: f32 = 0.4;

pub struct Ambience {
    current: usize,
    from: usize,
    changed: Instant,
    started: Instant,
    _tick: Task<()>,
}

impl Ambience {
    pub fn new(current: usize, cx: &mut Context<Self>) -> Self {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                if this.update(cx, |_, cx| if !cx.reduce_motion() { cx.notify() }).is_err() {
                    break;
                }
            }
        });
        let current = current.min(AMBIENCES.len() - 1);
        let long_ago = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or_else(Instant::now);
        Self { current, from: current, changed: long_ago, started: Instant::now(), _tick: tick }
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn set(&mut self, i: usize, cx: &mut Context<Self>) {
        let i = i.min(AMBIENCES.len() - 1);
        if i != self.current {
            self.from = self.tint_index_now();
            self.current = i;
            self.changed = Instant::now();
            cx.notify();
        }
    }

    /// Ambiance la plus proche pendant un fondu (pour enchaîner deux changements rapides sans saut).
    fn tint_index_now(&self) -> usize {
        if self.fading() { self.from } else { self.current }
    }

    /// Un fondu est en cours.
    pub fn fading(&self) -> bool {
        self.changed.elapsed().as_secs_f32() < FADE
    }

    /// Teinte du moment (fondu ease-out de 400 ms entre l'ancienne et la nouvelle).
    pub fn tint(&self) -> Rgba {
        let k = (self.changed.elapsed().as_secs_f32() / FADE).clamp(0.0, 1.0);
        let k = 1.0 - (1.0 - k).powi(3);
        mix(gpui_kit::rgb(AMBIENCES[self.from].1), gpui_kit::rgb(AMBIENCES[self.current].1), k)
    }
}

impl Render for Ambience {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let still = cx.reduce_motion() || !window.is_window_active();
        let t = if still { 0.0 } else { self.started.elapsed().as_secs_f32() };
        let tint = self.tint();
        let size = window.viewport_size();
        let (vw, vh) = (f32::from(size.width), f32::from(size.height));
        // deux masses : (centre x, centre y, largeur, hauteur, opacité, période, phase, dérive x, dérive y)
        // plus le halo du haut, large et presque fixe (~14 %), qui reste derrière tout le parcours
        let masses = [
            (0.50, 0.02, 0.85, 0.40, 0.14, 70.0, 0.0, 0.02, 0.01),
            (0.30, 0.22, 0.55, 0.42, 0.18, 46.0, 0.0, 0.08, 0.06),
            (0.74, 0.78, 0.50, 0.40, 0.12, 58.0, 2.1, 0.07, 0.05),
        ];
        div().absolute().inset_0().overflow_hidden().children(masses.iter().map(|&(x, y, w, h, o, period, phase, dx, dy)| {
            let a = TAU * t / period + phase;
            let (cx_, cy_) = (x + dx * a.sin(), y + dy * (a * 0.8 + 1.0).cos());
            let (w, h) = (vw * w * (1.0 + 0.08 * (a * 1.3).sin()), vh * h * (1.0 - 0.08 * (a * 1.3).sin()));
            div()
                .absolute()
                .left(relative(cx_))
                .top(relative(cy_))
                .ml(px(-w / 2.0))
                .mt(px(-h / 2.0))
                .w(px(w))
                .h(px(h))
                .rounded_full()
                .shadow(vec![BoxShadow { color: alpha(tint, o).into(), offset: point(px(0.0), px(0.0)), blur_radius: px(vh * 0.32), spread_radius: px(0.0), inset: false }])
        }))
    }
}
