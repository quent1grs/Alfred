//! Ouverture de l'accueil, en plein écran, environ 2,6 s, depuis le noir pur.
//!
//! 1. La chute (0 à 500 ms) : noir profond. Une goutte de lumière (blanc bleuté, violet) tombe du haut de l'écran
//!    en accélérant comme sous la gravité, avec une fine traînée, jusqu'au centre.
//! 2. L'impact et les ondes (500 ms à 2,2 s) : un flash diffus éclaire le centre, puis cinq ondes concentriques
//!    partent jusqu'aux bords de l'écran en ralentissant. Chacune a du relief (crête fine violet et blanc, creux plus
//!    sombre derrière) et la première allume la surface : derrière elle, le fond liquide d'Alfred apparaît, tordu
//!    près du bord et sous les ondes suivantes (réfraction par carreaux décalés).
//! 3. L'émergence (1,2 s à 2,6 s) : dans le sillage de la deuxième onde, le cœur d'Alfred, le titre, le sous-titre
//!    puis le bouton apparaissent en cascade (120 ms d'écart, montée de 12 px, fondu) : voir [`emerge`]. Le haut et
//!    le pied de l'écran viennent en dernier : voir [`chrome`].
//!
//! Le fond est une image calculée une fois au lancement (demi-résolution, ~1,5 Mo, en arrière-plan), qui reste
//! ensuite le fond du parcours. Pas de capture de l'écran réel. Coût par image pendant ~1,7 s : une vingtaine de
//! tracés et quelques milliers de carreaux d'image, sur la carte graphique.
//! Un clic ou Échap passe l'animation ; « Réduire les animations » la remplace par un fondu.

use std::f32::consts::TAU;
use std::sync::Arc;

use gpui_kit::{
    Background, BorderStyle, Bounds, BoxShadow, Corners, IntoElement, PathBuilder, Pixels, RenderImage, Rgba, Styled, Window, canvas,
    linear_color_stop, linear_gradient, point, px, quad, size,
};

use crate::design::{Palette, alpha, mix};

/// Impact (fin de la chute).
const IMPACT: f32 = 0.5;
/// Durée de course d'une onde jusqu'aux bords.
const RING_T: f32 = 1.7;
/// Ondes : (départ après l'impact, intensité). Écarts croissants : la première, marquée, allume la surface ; les
/// suivantes sont plus espacées, plus fines, et s'effacent plus vite.
const TRAIN: [(f32, f32); 5] = [(0.0, 1.0), (0.13, 0.62), (0.30, 0.42), (0.50, 0.28), (0.74, 0.18)];
/// Révélation : la première onde atteint les quatre coins en 650 ms (expo ease-out) ; derrière elle, la lumière et
/// le fond atmosphérique.
const REVEAL: f32 = 0.65;
/// Début de l'émergence, écart entre deux éléments, durée du fondu, montée.
const EMERGE: f32 = 0.85;
const STAGGER: f32 = 0.12;
const EMERGE_FOR: f32 = 0.45;
const RISE: f32 = 12.0;
/// Le haut et le pied de l'écran.
const CHROME: f32 = 2.0;
/// Durée totale (le dernier fondu compris).
pub const TOTAL: f32 = 2.9;
/// Noir de départ (noir pur).
const DEEP: u32 = 0x000000;
/// Rayon de la goutte.
const R: f32 = 7.0;
/// Carreaux de réfraction : fins près des ondes, larges ailleurs.
const FINE: f32 = 12.0;
const COARSE: f32 = 48.0;
/// Léger agrandissement du fond à l'allumage (il se pose ensuite).
const PLUNGE: f32 = 0.06;

fn ease_out(p: f32) -> f32 {
    1.0 - (1.0 - p).powi(3)
}

/// Course d'une onde, de 0 à 1 : rapide au départ, elle ralentit en s'éloignant.
fn course(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powf(2.4)
}

fn ring_radius(age: f32, reach: f32) -> f32 {
    (reach + 160.0) * course(age / RING_T)
}

/// Élément n° `k` de la cascade : (opacité, décalage vertical en points).
pub fn emerge(t: f32, k: usize) -> (f32, f32) {
    let e = ease_out(((t - EMERGE - STAGGER * k as f32) / EMERGE_FOR).clamp(0.0, 1.0));
    (e, RISE * (1.0 - e))
}

/// Zoom avant de caméra de l'écran d'accueil : 0,94 à 1,0 en 450 ms, avec l'émergence.
pub fn zoom(t: f32) -> f32 {
    0.94 + 0.06 * ease_out(((t - EMERGE) / 0.45).clamp(0.0, 1.0))
}

/// Opacité du haut et du pied de l'écran, qui viennent en dernier.
pub fn chrome(t: f32) -> f32 {
    ease_out(((t - CHROME) / 0.4).clamp(0.0, 1.0))
}

/// Opacité de la scène de l'ouverture : 1, puis fondu vers le fond du parcours (identique) à la fin.
pub fn opacity(t: f32) -> f32 {
    1.0 - ((t - (TOTAL - 0.4)) / 0.4).clamp(0.0, 1.0)
}

// ------------------------------------------------------------------ fond

fn hash(i: u32, j: u32) -> f32 {
    let mut h = i.wrapping_mul(374_761_393) ^ j.wrapping_mul(668_265_263);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

/// Le fond liquide d'Alfred (BGRA prémultiplié, ce qu'attend GPUI), à demi résolution de `w`×`h` points : encre
/// violette, halos, deux ou trois grandes ondes de lumière très douces, zone calme derrière le texte central,
/// vignette sombre. ~380 000 pixels, en arrière-plan.
pub fn backdrop(w: f32, h: f32) -> Option<Arc<RenderImage>> {
    let lobes: [([f32; 3], f32, f32, f32, f32, f32); 5] = [
        ([0.36, 0.24, 0.96], 0.24, 0.16, 0.42, 0.34, 0.34),
        ([0.36, 0.24, 0.96], 0.42, 0.32, 0.30, 0.26, 0.18),
        ([0.17, 0.11, 0.43], 0.78, 0.40, 0.40, 0.42, 0.45),
        ([0.09, 0.14, 0.28], 0.48, 0.88, 0.50, 0.30, 0.5),
        ([0.09, 0.14, 0.28], 0.20, 0.74, 0.32, 0.28, 0.32),
    ];
    let (iw, ih) = ((w / 2.0).max(2.0) as u32, (h / 2.0).max(2.0) as u32);
    let mut buf = vec![0u8; (iw * ih * 4) as usize];
    for j in 0..ih {
        for i in 0..iw {
            let (u, v) = (i as f32 / iw as f32, j as f32 / ih as f32);
            let mut c = [0.034, 0.028, 0.060];
            for (col, lx, ly, rx, ry, k) in lobes {
                let (dx, dy) = ((u - lx) / rx, (v - ly) / ry);
                let g = k * (-(dx * dx + dy * dy) * 1.6).exp();
                for n in 0..3 {
                    c[n] += col[n] * g;
                }
            }
            let wave = |center: f32, amp: f32, freq: f32, phase: f32, width: f32| {
                let d = (v - center - amp * (u * freq + phase).sin()) / width;
                (-d * d).exp()
            };
            let calm = 1.0 - 0.6 * (-((u - 0.5) / 0.24).powi(2) - ((v - 0.46) / 0.2).powi(2)).exp();
            let light = calm * (0.075 * wave(0.30, 0.07, 3.1, 0.4, 0.07) + 0.055 * wave(0.62, 0.09, 2.3, 2.1, 0.09) + 0.04 * wave(0.84, 0.05, 3.7, 4.0, 0.06));
            let (vx, vy) = (u - 0.5, v - 0.46);
            let vig = 1.0 - 0.75 * (vx * vx + vy * vy).min(0.5) * 2.0;
            let center_dim = 1.0 - 0.18 * (-((u - 0.5) / 0.22).powi(2) - ((v - 0.46) / 0.18).powi(2)).exp();
            let grain = (hash(i + 7, j + 3) - 0.5) * 0.008;
            let tint = [0.80, 0.72, 1.0];
            let o = ((j * iw + i) * 4) as usize;
            let px8 = |n: usize| (((c[n] * center_dim + light * tint[n]) * vig + grain).clamp(0.0, 1.0) * 255.0) as u8;
            buf[o] = px8(2);
            buf[o + 1] = px8(1);
            buf[o + 2] = px8(0);
            buf[o + 3] = 255;
        }
    }
    let raw = image::RgbaImage::from_raw(iw, ih, buf)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(raw)])))
}

// ------------------------------------------------------------------ primitives

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds { origin: point(px(x - w / 2.0), px(y - h / 2.0)), size: size(px(w.max(0.0)), px(h.max(0.0))) }
}

fn pill(window: &mut Window, x: f32, y: f32, w: f32, h: f32, fill: impl Into<Background>) {
    if w <= 0.1 || h <= 0.1 {
        return;
    }
    window.paint_quad(quad(rect(x, y, w, h), Corners::from(px(w.min(h) / 2.0)), fill, 0.0, gpui_kit::transparent_black(), BorderStyle::default()));
}

#[allow(clippy::too_many_arguments)]
fn glow(window: &mut Window, x: f32, y: f32, w: f32, h: f32, blur: f32, spread: f32, color: Rgba) {
    if color.a <= 0.003 {
        return;
    }
    let shadow = BoxShadow { color: color.into(), offset: point(px(0.0), px(0.0)), blur_radius: px(blur), spread_radius: px(spread), inset: false };
    window.paint_drop_shadows(rect(x, y, w, h), Corners::from(px(w.min(h) / 2.0)), &[shadow]);
}

fn inner_glow(window: &mut Window, x: f32, y: f32, r: f32, blur: f32, color: Rgba) {
    if r <= 2.0 || color.a <= 0.003 {
        return;
    }
    let d = 2.0 * r;
    let shadow = BoxShadow { color: color.into(), offset: point(px(0.0), px(0.0)), blur_radius: px(blur), spread_radius: px(0.0), inset: true };
    window.paint_inset_shadows(rect(x, y, d, d), Corners::from(px(r)), &[shadow]);
}

// ------------------------------------------------------------------ ondes

/// Une onde vivante : rayon, intensité, rotation de son ondulation, avancée (0 à 1), première onde ou non.
#[derive(Clone, Copy)]
struct Wave {
    r: f32,
    amp: f32,
    spin: f32,
    p: f32,
    edge: bool,
}

/// Ondulation du front à l'angle `a` : trois harmoniques qui roulent, plus amples en s'éloignant.
fn ripple(a: f32, w: &Wave) -> f32 {
    let size = 1.5 + w.r * 0.010;
    size * (0.55 * (3.0 * a + w.spin).sin() + 0.3 * (5.0 * a - 1.3 * w.spin + 0.7).sin() + 0.15 * (8.0 * a + 2.1 * w.spin + 1.9).sin())
}

fn live_waves(since: f32, reach: f32) -> Vec<Wave> {
    TRAIN
        .iter()
        .enumerate()
        .filter_map(|(i, (born, a))| {
            let age = since - born;
            // la première onde est la révélation : expo ease-out, aux coins en 650 ms
            let life = if i == 0 { REVEAL } else { RING_T };
            (age > 0.0 && age < life).then(|| {
                let p = age / life;
                let sign = if i.is_multiple_of(2) { 1.0 } else { -1.0 };
                let r = if i == 0 { (reach + 160.0) * (1.0 - 2f32.powf(-10.0 * p)) / (1.0 - 2f32.powf(-10.0)) } else { ring_radius(age, reach) };
                Wave { r, amp: a * (1.0 - p).powf(if i == 0 { 0.6 } else { 1.2 + 0.4 * i as f32 }), spin: sign * age * (1.1 + 0.3 * i as f32), p, edge: i == 0 }
            })
        })
        .collect()
}

/// Décalage radial de l'image au rayon `rho`, angle `a`, sous les ondes intérieures (dérivée d'une cloche autour de
/// chaque crête : l'image est tirée vers la crête, comme à travers une lentille d'eau).
fn bend(rho: f32, a: f32, live: &[Wave]) -> f32 {
    let mut d = 0.0;
    for w in live.iter().filter(|w| !w.edge) {
        let sigma = 14.0 + 34.0 * w.p;
        let delta = rho - (w.r + ripple(a, w));
        if delta.abs() > 3.0 * sigma {
            continue;
        }
        d += 20.0 * w.amp * (-delta / sigma) * (-(delta * delta) / (2.0 * sigma * sigma)).exp();
    }
    d
}

/// Le fond `img` dans le carreau `tile`, agrandi de `scale` autour de `c` et décalé de (ox, oy).
#[allow(clippy::too_many_arguments)]
fn tile_from(window: &mut Window, img: &Arc<RenderImage>, screen: Bounds<Pixels>, c: (f32, f32), scale: f32, tile: Bounds<Pixels>, ox: f32, oy: f32) {
    let (sx, sy) = (f32::from(screen.origin.x), f32::from(screen.origin.y));
    let (sw, sh) = (f32::from(screen.size.width), f32::from(screen.size.height));
    let from = Bounds { origin: point(px(c.0 + (sx - c.0) * scale + ox), px(c.1 + (sy - c.1) * scale + oy)), size: size(px(sw * scale), px(sh * scale)) };
    let _ = window.paint_image(tile, from, Corners::default(), img.clone(), 0, false);
}

/// La surface allumée derrière la première onde, carreau par carreau : d'un seul tenant loin des ondes, en carreaux
/// fins décalés près du bord (lentille) et sous les ondes suivantes (réfraction).
fn paint_lit(window: &mut Window, img: &Arc<RenderImage>, screen: Bounds<Pixels>, c: (f32, f32), live: &[Wave], since: f32) {
    let scale = 1.0 + PLUNGE * (1.0 - course(since / RING_T)).powi(2);
    let Some(edge) = live.iter().copied().find(|w| w.edge) else {
        let _ = window.paint_image(screen, screen, Corners::default(), img.clone(), 0, false);
        return;
    };
    let (x0, y0) = (f32::from(screen.origin.x), f32::from(screen.origin.y));
    let (w, h) = (f32::from(screen.size.width), f32::from(screen.size.height));
    let fine = |window: &mut Window, tx: f32, ty: f32| {
        let (dx, dy) = (tx + FINE / 2.0 - c.0, ty + FINE / 2.0 - c.1);
        let rho = dx.hypot(dy).max(1.0);
        let a = dy.atan2(dx);
        let rim = edge.r + ripple(a, &edge);
        if rho >= rim {
            return;
        }
        let near = (1.0 - (rim - rho) / 80.0).clamp(0.0, 1.0);
        let d = -20.0 * near * near * edge.amp + bend(rho, a, live);
        let tile = Bounds { origin: point(px(tx - 0.5), px(ty - 0.5)), size: size(px(FINE + 1.0), px(FINE + 1.0)) };
        tile_from(window, img, screen, c, scale, tile, d * dx / rho, d * dy / rho);
    };
    let (cols, rows) = ((w / COARSE).ceil() as i32, (h / COARSE).ceil() as i32);
    let half = COARSE * std::f32::consts::FRAC_1_SQRT_2;
    let margin = 3.0 * 48.0 + 1.5 + edge.r * 0.010 + 4.0;
    for j in 0..rows {
        for i in 0..cols {
            let (tx, ty) = (x0 + i as f32 * COARSE, y0 + j as f32 * COARSE);
            let rho = (tx + COARSE / 2.0 - c.0).hypot(ty + COARSE / 2.0 - c.1);
            if rho - half > edge.r + 20.0 {
                continue;
            }
            let calm = live.iter().filter(|wv| !wv.edge).all(|wv| (rho - wv.r).abs() > half + margin);
            if rho + half < edge.r - 90.0 - margin && calm {
                let tile = Bounds { origin: point(px(tx - 0.5), px(ty - 0.5)), size: size(px(COARSE + 1.0), px(COARSE + 1.0)) };
                tile_from(window, img, screen, c, scale, tile, 0.0, 0.0);
            } else {
                let n = (COARSE / FINE) as i32;
                for jj in 0..n {
                    for ii in 0..n {
                        fine(window, tx + ii as f32 * FINE, ty + jj as f32 * FINE);
                    }
                }
            }
        }
    }
}

/// Tracé du front ondulé, décalé de `off` points vers l'extérieur.
fn front(window: &mut Window, c: (f32, f32), w: &Wave, off: f32, width: f32, color: Rgba) {
    if color.a <= 0.003 || w.r + off <= 2.0 {
        return;
    }
    let mut b = PathBuilder::stroke(px(width));
    let steps = ((w.r + off) * 0.35).clamp(64.0, 360.0) as usize;
    for s in 0..=steps {
        let a = TAU * s as f32 / steps as f32;
        let r = w.r + off + ripple(a, w);
        let pt = point(px(c.0 + r * a.cos()), px(c.1 + r * a.sin()));
        if s == 0 { b.move_to(pt) } else { b.line_to(pt) }
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

/// Relief des ondes, sans trait net : creux sombre derrière, sillage lumineux, crête faite de trois traits très
/// proches aux opacités décroissantes (un halo plutôt qu'une ligne), liseré violet adouci devant. Les ondes
/// suivantes sont plus fines que la première.
fn shade(window: &mut Window, c: (f32, f32), live: &[Wave], light: Rgba, accent: Rgba) {
    let ink = gpui_kit::rgb(0x000000);
    for w in live {
        let f = w.amp;
        let thin = if w.edge { 1.0 } else { 0.7 };
        let body = (1.0 + 2.0 * w.p) * thin;
        inner_glow(window, c.0, c.1, (w.r - 9.0 - 18.0 * w.p).max(3.0), 14.0 + 44.0 * w.p, alpha(ink, 0.45 * f));
        inner_glow(window, c.0, c.1, w.r, 12.0 + 50.0 * w.p, alpha(mix(light, accent, 0.4), if w.edge { 0.2 } else { 0.1 } * f));
        front(window, c, w, -6.0 - 9.0 * w.p, 6.0 * body, alpha(ink, 0.26 * f));
        front(window, c, w, 0.0, 9.0 * body, alpha(light, 0.05 * f));
        // crête : trois traits concentriques serrés, du plus clair au plus diffus
        front(window, c, w, 0.0, 2.2 * body, alpha(light, 0.5 * f));
        front(window, c, w, -2.5 * body, 2.6 * body, alpha(light, 0.22 * f));
        front(window, c, w, 2.5 * body, 2.6 * body, alpha(mix(light, accent, 0.5), 0.16 * f));
        // liseré violet, adouci
        front(window, c, w, 4.0 + 3.0 * w.p, 5.0 * body, alpha(accent, 0.1 * f));
        front(window, c, w, 4.0 + 3.0 * w.p, 1.6 * body, alpha(accent, 0.45 * f));
    }
}

// ------------------------------------------------------------------ ouverture

/// Dessin de l'ouverture au temps `t` (secondes depuis l'ouverture). `lit` : le fond que la première onde allume,
/// quand il est prêt (sinon le noir seul).
pub fn drop_intro(t: f32, p: &Palette, lit: Option<Arc<RenderImage>>) -> impl IntoElement {
    let (light, accent) = (p.text, p.accent);
    let ice = mix(gpui_kit::rgb(0xffffff), gpui_kit::rgb(0x9db8ff), 0.35);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (x, cy) = (left + w / 2.0, top + h * 0.46);
            let reach = (w * w + h * h).sqrt() / 2.0;
            let since = t - IMPACT;

            window.paint_quad(gpui_kit::fill(bounds, gpui_kit::rgb(DEEP)));
            let live = if since > 0.0 { live_waves(since, reach) } else { Vec::new() };
            if let Some(img) = &lit
                && since > 0.0
            {
                paint_lit(window, img, bounds, (x, cy), &live, since);
            }

            // 1. la chute : gravité (accélération constante), fine traînée, halo qui suit
            if since < 0.0 {
                let k = (t / IMPACT).clamp(0.0, 1.0);
                let y0 = top - 2.0 * R;
                let y = y0 + (cy - y0) * k * k;
                let trail = 4.0 + 90.0 * k * k;
                let streak = linear_gradient(180.0, linear_color_stop(alpha(ice, 0.0), 0.0), linear_color_stop(alpha(ice, 0.7), 1.0));
                pill(window, x, y - trail / 2.0, 2.5, trail, streak);
                glow(window, x, y, 2.0 * R, 2.0 * R, 22.0, 2.0, alpha(accent, 0.55));
                let pearl = linear_gradient(180.0, linear_color_stop(ice, 0.0), linear_color_stop(mix(ice, accent, 0.5), 1.0));
                pill(window, x, y, 2.0 * R * (1.0 - 0.15 * k), 2.0 * R * (1.0 + 0.35 * k), pearl);
                pill(window, x - R * 0.3, y - R * 0.35, R * 0.55, R * 0.55, alpha(gpui_kit::rgb(0xffffff), 0.85));
                return;
            }

            // 2. l'impact : micro-éclat radial (10 → 90 px en 180 ms) qui lie la chute aux ondes, flash diffus,
            //    goutte écrasée, puis les ondes
            if since < 0.18 {
                let k = since / 0.18;
                let r = 10.0 + 80.0 * ease_out(k);
                glow(window, x, cy, r, r, r * 0.6, 0.0, alpha(mix(gpui_kit::rgb(0xffffff), accent, 0.5), 0.25 * (1.0 - k)));
            }
            if since < 0.7 {
                let k = since / 0.7;
                let e = ease_out(k);
                glow(window, x, cy, 20.0 + 120.0 * e, 20.0 + 120.0 * e, 80.0 + 120.0 * e, 0.0, alpha(accent, 0.45 * (1.0 - k).powi(2)));
                glow(window, x, cy, 10.0 + 30.0 * e, 10.0 + 30.0 * e, 20.0 + 30.0 * e, 0.0, alpha(light, 0.8 * (1.0 - k).powi(3)));
            }
            if since < 0.2 {
                let k = ease_out(since / 0.2);
                pill(window, x, cy, 2.0 * R * (1.0 + 4.0 * k), 2.0 * R * (1.0 - 0.8 * k), alpha(ice, 1.0 - k));
            }
            shade(window, (x, cy), &live, light, accent);
        },
    )
    .size_full()
}
