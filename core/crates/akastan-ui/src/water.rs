//! Scène de l'écran de bienvenue, après la goutte : un décor illustré (ou, en attendant, un ciel nocturne en
//! dégradé), et par-dessus des calques d'eau dessinés à chaque image : une cascade de stries lumineuses, la brume
//! et les gouttelettes du point de chute, puis un bassin aux ondes et reflets très doux sous la zone de connexion.
//!
//! Décor : `crates/akastan-ui/assets/welcome-bg.webp` (ou `.png`), embarqué à la compilation s'il existe (voir
//! `build.rs`), étiré pour couvrir l'écran. Les positions ci-dessous sont des fractions de la largeur et de la
//! hauteur de l'écran : à ajuster une fois l'illustration posée.
//!
//! Coût : une centaine de petits tracés et une vingtaine d'ombres floues par image, sur la carte graphique, tant
//! que l'écran de bienvenue est affiché. « Réduire les animations » fige la scène (aucune image redemandée).

use std::f32::consts::TAU;
use std::sync::Arc;

use gpui_kit::StyledImage as _;
use gpui_kit::{
    Background, BorderStyle, Bounds, BoxShadow, Corners, Image, IntoElement, ParentElement, Pixels, Rgba, Styled, Window, canvas, div, img,
    linear_color_stop, linear_gradient, point, px, quad, size,
};

// ------------------------------------------------------------------ calage sur l'illustration

/// Axe de la cascade (fraction de la largeur).
pub const FALL_X: f32 = 0.50;
/// Haut de la cascade (fraction de la hauteur) : 0 = bord haut de l'écran.
pub const FALL_TOP: f32 = 0.0;
/// Largeur du couloir de la cascade au point de chute (fraction de la largeur) ; plus étroit en haut.
pub const FALL_WIDTH: f32 = 0.045;
/// Point de chute (fraction de la hauteur).
pub const IMPACT_Y: f32 = 0.30;
/// Centre du bassin et de la zone de connexion (fractions de la largeur et de la hauteur).
pub const POOL_X: f32 = 0.50;
pub const POOL_Y: f32 = 0.60;
/// Demi-axes des ondes du bassin (fractions de la largeur et de la hauteur).
pub const POOL_RX: f32 = 0.30;
pub const POOL_RY: f32 = 0.17;

// ------------------------------------------------------------------ décor

/// L'illustration embarquée, s'il y en a une.
#[cfg(welcome_bg)]
fn illustration() -> Option<Arc<Image>> {
    static IMG: std::sync::OnceLock<Arc<Image>> = std::sync::OnceLock::new();
    let format = if env!("WELCOME_BG_FORMAT") == "png" { gpui_kit::ImageFormat::Png } else { gpui_kit::ImageFormat::Webp };
    Some(IMG.get_or_init(|| Arc::new(Image::from_bytes(format, include_bytes!(env!("WELCOME_BG")).to_vec()))).clone())
}

#[cfg(not(welcome_bg))]
fn illustration() -> Option<Arc<Image>> {
    None
}

/// Fond de la bienvenue : l'illustration, sinon un ciel nocturne (bleu nuit, indigo) et un halo doux au centre.
pub fn backdrop() -> impl IntoElement {
    let base = div().absolute().inset_0();
    match illustration() {
        Some(image) => base.child(img(image).size_full().object_fit(gpui_kit::ObjectFit::Cover)),
        None => base
            .bg(linear_gradient(180.0, linear_color_stop(gpui_kit::rgb(0x050816), 0.0), linear_color_stop(gpui_kit::rgb(0x0d1538), 1.0)))
            .child(
                canvas(|_, _, _| {}, |b, _, window, _| {
                    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                    let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
                    // halo du bassin, et lueur plus froide en haut, d'où vient l'eau
                    glow(window, ox + POOL_X * w, oy + POOL_Y * h, w * 0.30, h * 0.18, w * 0.22, 0.0, rgba(0.25, 0.32, 0.85, 0.30));
                    glow(window, ox + FALL_X * w, oy + 0.08 * h, w * 0.10, h * 0.10, w * 0.12, 0.0, rgba(0.35, 0.55, 1.0, 0.16));
                    glow(window, ox + 0.18 * w, oy + 0.85 * h, w * 0.20, h * 0.10, w * 0.18, 0.0, rgba(0.30, 0.16, 0.55, 0.20));
                })
                .size_full(),
            ),
    }
}

// ------------------------------------------------------------------ primitives

fn rgba(r: f32, g: f32, b: f32, a: f32) -> Rgba {
    Rgba { r, g, b, a: a.clamp(0.0, 1.0) }
}

/// Eau claire (cyan pâle) et écume (blanc bleuté).
fn water(a: f32) -> Rgba {
    rgba(0.62, 0.88, 1.0, a)
}

fn foam(a: f32) -> Rgba {
    rgba(0.92, 0.97, 1.0, a)
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds { origin: point(px(x - w / 2.0), px(y - h / 2.0)), size: size(px(w.max(0.0)), px(h.max(0.0))) }
}

fn pill(window: &mut Window, x: f32, y: f32, w: f32, h: f32, fill: impl Into<Background>) {
    if w <= 0.1 || h <= 0.1 {
        return;
    }
    window.paint_quad(quad(rect(x, y, w, h), Corners::from(px(w.min(h) / 2.0)), fill, 0.0, gpui_kit::transparent_black(), BorderStyle::default()));
}

/// Lueur floue (ellipse sans bord) centrée en `(x, y)`.
#[allow(clippy::too_many_arguments)]
fn glow(window: &mut Window, x: f32, y: f32, w: f32, h: f32, blur: f32, spread: f32, color: Rgba) {
    if color.a <= 0.003 {
        return;
    }
    let shadow = BoxShadow { color: color.into(), offset: point(px(0.0), px(0.0)), blur_radius: px(blur), spread_radius: px(spread), inset: false };
    window.paint_drop_shadows(rect(x, y, w, h), Corners::from(px(w.min(h) / 2.0)), &[shadow]);
}

/// Ellipse au trait fin (onde), aplatie par `ry / rx`.
fn ripple(window: &mut Window, x: f32, y: f32, rx: f32, ry: f32, width: f32, color: Rgba) {
    if rx <= 0.5 || color.a <= 0.003 {
        return;
    }
    window.paint_quad(quad(rect(x, y, 2.0 * rx, 2.0 * ry), Corners::from(px(ry)), gpui_kit::transparent_black(), px(width), color, BorderStyle::default()));
}

/// Hasard fixe et léger (pas de dépendance) : un nombre de 0 à 1 par graine.
fn hash(n: u32) -> f32 {
    let mut x = n.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

// ------------------------------------------------------------------ calques d'eau

/// Cascade, point de chute et bassin. `t` : secondes (figé si les animations sont réduites). `text_box` : taille de
/// la zone de connexion, assombrie doucement derrière pour la lisibilité.
pub fn layers(t: f32, text_box: (f32, f32)) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
            let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
            let fx = ox + FALL_X * w;
            let (top, impact) = (oy + FALL_TOP * h, oy + IMPACT_Y * h);
            let len = (impact - top).max(1.0);
            let corridor = FALL_WIDTH * w;
            let (px_, py_) = (ox + POOL_X * w, oy + POOL_Y * h);
            let (rx, ry) = (POOL_RX * w, POOL_RY * h);

            // bassin : reflets lumineux qui respirent (caustiques), puis ondes très douces
            for i in 0..14u32 {
                let (a, r) = (hash(i * 7 + 1) * TAU, hash(i * 7 + 2).sqrt());
                let (cx, cy) = (px_ + a.cos() * r * rx * 0.85, py_ + a.sin() * r * ry * 0.85);
                let breathe = 0.5 + 0.5 * (t * (0.35 + 0.3 * hash(i * 7 + 3)) + hash(i * 7 + 4) * TAU).sin();
                let size = 30.0 + 50.0 * hash(i * 7 + 5);
                glow(window, cx, cy, size, size * 0.45, size * 0.6, 0.0, water(0.05 + 0.07 * breathe));
            }
            for k in 0..5 {
                let f = (t * 0.07 + k as f32 / 5.0).fract();
                let a = 0.11 * (1.0 - f).powf(1.8) * (f / 0.1).min(1.0);
                ripple(window, px_, py_, rx * (0.15 + 0.85 * f), ry * (0.15 + 0.85 * f), 1.0, water(a));
            }

            // zone de connexion : assombrissement radial très doux, sans bord
            let (tw, th) = text_box;
            glow(window, px_, py_, tw * 0.75, th * 0.70, tw * 0.35, 0.0, rgba(0.01, 0.02, 0.06, 0.55));

            // cascade : halo flou du couloir, voile continu, puis stries qui glissent à des vitesses décalées
            glow(window, fx, top + len * 0.55, corridor * 0.8, len * 0.9, corridor * 1.6, 0.0, water(0.10));
            for i in 0..5u32 {
                let u = (i as f32 + 0.5) / 5.0 - 0.5;
                pill(window, fx + u * corridor * 0.7, top + len / 2.0, 1.2, len, linear_gradient(180.0, linear_color_stop(water(0.0), 0.0), linear_color_stop(water(0.09), 1.0)));
            }
            for i in 0..22u32 {
                let u = hash(i * 13 + 1) - 0.5;
                let speed = 0.45 + 0.35 * hash(i * 13 + 2);
                let streak = 50.0 + 110.0 * hash(i * 13 + 3);
                let head = top - streak + ((t * speed + hash(i * 13 + 4)).fract()) * (len + streak);
                let y = head + streak / 2.0;
                let k = ((y - top) / len).clamp(0.0, 1.0);
                // le couloir s'évase en descendant, les stries ondulent à peine
                let x = fx + u * corridor * (0.45 + 0.55 * k) + (t * 1.1 + i as f32).sin() * 1.2;
                let a = (0.22 + 0.30 * hash(i * 13 + 5)) * (k / 0.08).min(1.0);
                let tone = if hash(i * 13 + 6) > 0.7 { foam(a) } else { water(a) };
                let fade = Rgba { a: 0.0, ..tone };
                let wdt = 1.2 + 1.6 * hash(i * 13 + 7);
                // la partie sous le point de chute est coupée : l'eau entre dans la brume
                let bottom = (y + streak / 2.0).min(impact);
                let (y0, y1) = (y - streak / 2.0, bottom);
                if y1 > y0 + 2.0 {
                    pill(window, x, (y0 + y1) / 2.0, wdt, y1 - y0, linear_gradient(180.0, linear_color_stop(fade, 0.0), linear_color_stop(tone, 1.0)));
                }
            }

            // point de chute : brume (ellipses diffuses) qui respire, et gouttelettes en arc qui s'estompent
            let mist = 0.5 + 0.5 * (t * 0.8).sin();
            glow(window, fx, impact, corridor * 3.2, corridor * 1.0, corridor * 1.4, 0.0, foam(0.10 + 0.05 * mist));
            glow(window, fx, impact - 6.0, corridor * 1.6, corridor * 0.6, corridor * 0.8, 0.0, foam(0.16 + 0.06 * mist));
            for i in 0..18u32 {
                let period = 0.9 + 0.6 * hash(i * 17 + 1);
                let tau = (t / period + hash(i * 17 + 2)).fract() * period;
                let side = if i % 2 == 0 { 1.0 } else { -1.0 };
                let (vx, vy) = (side * (20.0 + 60.0 * hash(i * 17 + 3)), 60.0 + 70.0 * hash(i * 17 + 4));
                let (x, y) = (fx + side * corridor * 0.3 + vx * tau, impact - vy * tau + 160.0 * tau * tau);
                let a = 0.55 * (1.0 - tau / period).powf(1.3);
                let r = 1.4 + 1.4 * hash(i * 17 + 5);
                pill(window, x, y, r * 2.0, r * 2.0, foam(a));
            }
        },
    )
    .absolute()
    .inset_0()
}
