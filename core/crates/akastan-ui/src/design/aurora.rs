//! Fond « liquide » d'Alfred : encre très sombre, et par-dessus trois grandes masses de lumière diffuses (violet
//! profond, indigo, bleu nuit) qui dérivent et se déforment lentement, en boucle de 12 à 18 s.
//!
//! Chaque masse est faite de deux lobes elliptiques sans fond dont seule l'ombre floue est peinte : GPUI calcule ce
//! flou analytiquement dans le shader (aucune passe de flou plein écran). Le fond se redessine à 30 images par
//! seconde au plus, seulement quand la fenêtre est au premier plan ; avec « Réduire les animations », il est fixe.

use std::time::{Duration, Instant};

use gpui_kit::{
    BoxShadow, Context, IntoElement, ParentElement, Render, Rgba, Styled, Task, Window, div, point, px, relative,
};

use super::alpha;

/// Encre : noir bleuté, jamais gris.
pub const INK: u32 = 0x08080cff;

/// Un lobe de lumière : couleur, position de repos (fraction de la fenêtre), dérive (fraction), taille (pt), période
/// (s), décalage de phase.
struct Lobe {
    color: u32,
    opacity: f32,
    x: f32,
    y: f32,
    drift: (f32, f32),
    size: (f32, f32),
    blur: f32,
    period: f32,
    phase: f32,
}

const LOBES: [Lobe; 6] = [
    // violet profond, en haut à gauche
    Lobe { color: 0x5b3df5ff, opacity: 0.16, x: 0.24, y: 0.16, drift: (0.07, 0.05), size: (520.0, 300.0), blur: 220.0, period: 16.0, phase: 0.0 },
    Lobe { color: 0x5b3df5ff, opacity: 0.10, x: 0.36, y: 0.26, drift: (0.06, 0.06), size: (360.0, 260.0), blur: 200.0, period: 13.0, phase: 2.1 },
    // indigo, à droite
    Lobe { color: 0x2a1b6eff, opacity: 0.18, x: 0.78, y: 0.38, drift: (0.06, 0.08), size: (480.0, 420.0), blur: 240.0, period: 18.0, phase: 1.3 },
    Lobe { color: 0x2a1b6eff, opacity: 0.14, x: 0.66, y: 0.52, drift: (0.08, 0.05), size: (340.0, 300.0), blur: 220.0, period: 14.5, phase: 4.0 },
    // bleu nuit, en bas
    Lobe { color: 0x162447ff, opacity: 0.18, x: 0.48, y: 0.88, drift: (0.09, 0.04), size: (620.0, 320.0), blur: 240.0, period: 15.0, phase: 0.7 },
    Lobe { color: 0x162447ff, opacity: 0.12, x: 0.22, y: 0.74, drift: (0.05, 0.05), size: (380.0, 280.0), blur: 220.0, period: 12.0, phase: 3.3 },
];

/// Vue du fond. À mettre en premier enfant, en position absolue, d'une fenêtre au fond opaque `INK`.
pub struct Aurora {
    started: Instant,
    _tick: Task<()>,
}

impl Aurora {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // 30 images par seconde suffisent à un mouvement aussi lent ; seule cette vue est redessinée
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                if this.update(cx, |_, cx| if !cx.reduce_motion() { cx.notify() }).is_err() {
                    break;
                }
            }
        });
        Self { started: Instant::now(), _tick: tick }
    }
}

impl Render for Aurora {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let still = cx.reduce_motion() || !window.is_window_active();
        let t = if still { 0.0 } else { self.started.elapsed().as_secs_f32() };
        div().absolute().inset_0().overflow_hidden().children(LOBES.iter().map(|l| {
            let a = std::f32::consts::TAU * t / l.period + l.phase;
            // dérive en courbe de Lissajous, et la masse respire en s'étirant tantôt en largeur, tantôt en hauteur
            let (dx, dy) = (l.drift.0 * a.sin(), l.drift.1 * (a * 0.8 + 1.0).cos());
            let stretch = 0.16 * (a * 1.3).sin();
            let (w, h) = (l.size.0 * (1.0 + stretch), l.size.1 * (1.0 - stretch));
            let color: Rgba = alpha(gpui_kit::rgba(l.color), l.opacity);
            div()
                .absolute()
                .left(relative(l.x + dx))
                .top(relative(l.y + dy))
                .ml(px(-w / 2.0))
                .mt(px(-h / 2.0))
                .w(px(w))
                .h(px(h))
                .rounded_full()
                .shadow(vec![BoxShadow { color: color.into(), offset: point(px(0.0), px(0.0)), blur_radius: px(l.blur), spread_radius: px(0.0), inset: false }])
        }))
    }
}
