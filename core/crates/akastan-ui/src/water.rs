//! Scène de l'écran de bienvenue, après la goutte : une petite cascade descend du haut de l'écran et se déverse dans
//! une flaque ronde (verre bleuté), parcourue d'ondes.
//!
//! Coût : environ 350 petits pavés par image pour la cascade et une dizaine d'anneaux, sur la carte graphique, tant
//! que l'écran de bienvenue est affiché. « Réduire les animations » fige la scène (aucune image redemandée).

use std::f32::consts::TAU;

use gpui_kit::{BorderStyle, Bounds, Corners, IntoElement, Pixels, Rgba, Styled, Window, canvas, linear_color_stop, linear_gradient, point, px, quad, size};

/// Bleu de l'eau (filets, ondes, reflets).
const WATER: (f32, f32, f32) = (0.55, 0.82, 1.0);

fn water(a: f32) -> Rgba {
    Rgba { r: WATER.0, g: WATER.1, b: WATER.2, a: a.clamp(0.0, 1.0) }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds { origin: point(px(x - w / 2.0), px(y - h / 2.0)), size: size(px(w.max(0.0)), px(h.max(0.0))) }
}

fn pill(window: &mut Window, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
    if w <= 0.1 || h <= 0.1 || color.a <= 0.003 {
        return;
    }
    window.paint_quad(quad(rect(x, y, w, h), Corners::from(px(w.min(h) / 2.0)), color, 0.0, gpui_kit::transparent_black(), BorderStyle::default()));
}

/// Anneau (ou ellipse aplatie, `squash` < 1) centré en `(x, y)`.
fn ring(window: &mut Window, x: f32, y: f32, r: f32, squash: f32, width: f32, color: Rgba) {
    if r <= 0.5 || color.a <= 0.003 {
        return;
    }
    let (w, h) = (2.0 * r, 2.0 * r * squash);
    window.paint_quad(quad(rect(x, y, w, h), Corners::from(px(h / 2.0)), gpui_kit::transparent_black(), px(width), color, BorderStyle::default()));
}

/// Cascade : filets d'eau du haut de la zone jusqu'à `bottom`, centrés sur `x`, qui s'évasent en descendant.
/// `t` : secondes (figé si les animations sont réduites).
pub fn cascade(t: f32, x: f32, bottom: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
            let (x, top, bottom) = (ox + x, oy, oy + bottom);
            let len = (bottom - top).max(1.0);
            // halo de la chute : colonne douce, plus dense en bas
            let halo = linear_gradient(180.0, linear_color_stop(water(0.0), 0.0), linear_color_stop(water(0.10), 1.0));
            window.paint_quad(quad(Bounds { origin: point(px(x - 46.0), px(top)), size: size(px(92.0), px(len)) }, Corners::from(px(46.0)), halo, 0.0, gpui_kit::transparent_black(), BorderStyle::default()));
            const STRANDS: usize = 7;
            const SEG: f32 = 6.0;
            for i in 0..STRANDS {
                let fi = i as f32 - (STRANDS - 1) as f32 / 2.0;
                let phase = i as f32 * 1.7;
                let w = 1.6 + (i * 37 % 3) as f32 * 0.7;
                // filets du centre plus clairs
                let core = 1.0 - fi.abs() / 4.0;
                let mut y = top;
                while y < bottom {
                    let k = (y - top) / len;
                    let spread = 5.0 + 10.0 * k * k;
                    let wobble = (t * 1.3 + y * 0.018 + phase).sin() * (0.8 + 2.4 * k);
                    // paquets d'eau qui descendent
                    let flow = 0.5 + 0.5 * (TAU * (y / 110.0 - t * 1.4) + phase).sin();
                    let a = (0.10 + 0.26 * flow) * (0.55 + 0.45 * core) * (k / 0.12).min(1.0);
                    pill(window, x + fi * spread + wobble, y + SEG / 2.0, w, SEG + 1.0, water(a));
                    y += SEG;
                }
            }
            // éclaboussure à l'arrivée : nappe claire qui palpite
            let pulse = 0.5 + 0.5 * (t * 5.0).sin();
            pill(window, x, bottom, 70.0 + 10.0 * pulse, 5.0, water(0.22 + 0.10 * pulse));
            pill(window, x, bottom, 26.0, 3.0, Rgba { r: 1.0, g: 1.0, b: 1.0, a: 0.35 });
        },
    )
    .absolute()
    .inset_0()
}

/// Ondes de la flaque : anneaux qui partent du centre, et petites ellipses au point de chute (`impact`, part du
/// rayon sous le haut de la flaque).
pub fn ripples(t: f32, impact: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let r = f32::from(b.size.width) / 2.0;
            let (cx, cy) = (f32::from(b.origin.x) + r, f32::from(b.origin.y) + r);
            for k in 0..4 {
                let f = (t * 0.18 + k as f32 / 4.0).fract();
                let a = 0.16 * (1.0 - f).powf(1.6) * (f / 0.08).min(1.0);
                ring(window, cx, cy, r * (0.14 + 0.84 * f), 1.0, 1.2, water(a));
            }
            let iy = cy - r + impact * r;
            for k in 0..3 {
                let f = (t * 0.9 + k as f32 / 3.0).fract();
                let a = 0.30 * (1.0 - f).powf(1.4);
                ring(window, cx, iy, 14.0 + 70.0 * f, 0.28, 1.0, water(a));
            }
        },
    )
    .absolute()
    .inset_0()
}
