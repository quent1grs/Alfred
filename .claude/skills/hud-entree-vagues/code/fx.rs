//! Entrée d'Alfred, « Houle ». Trois ouvertures possibles (`AKASTAN_ENTREE`) : « faille » (défaut), une fente de
//! lumière s'ouvre au centre comme un œil puis se referme en libérant les vagues ; « implosion », des stries foncent
//! des bords vers le centre et déflagrent ; « rien », les vagues jaillissent directement. Les vagues ondulent en
//! partant vers l'extérieur. Une vague n'est
//! pas un trait : c'est un corps large (150 à 220 px) fait de traits emboîtés de faible opacité (profil en cloche),
//! avec un creux d'encre (lisible sur une page blanche), un sillage violet et rose, une crête douce, et des lobes de
//! lumière (lentilles pleines, effilées) dont la teinte change le long du front. Chaque plaque (la pastille
//! comprise) se pose quand le front l'atteint ; la lumière traverse alors son verre, un peu en retard (réfraction),
//! en bandes d'arc limitées à l'angle que la plaque occupe : jamais un cercle plein écran repeint par carte.
//!
//! Une seule horloge : l'arrivée d'Alfred. Une plaque née après le passage du front reçoit un écho court, à elle.
//! Tout est vectoriel, seulement pendant l'entrée ; rien au repos.

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, ContentMask, IntoElement, ParentElement, PathBuilder, Pixels, Rgba, SharedString, Styled, Window,
    canvas, div, point, px, rgba, size,
};

/// Implosion, avant le départ de la première vague (borne haute : sans implosion, la vague part presque aussitôt).
const IGNITE_MS: u64 = 380;
/// Départ de la vague sans implosion.
const IGNITE_BARE_MS: u64 = 40;

/// Ouverture de l'entrée.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Opening {
    Rift,
    Orb,
    Implosion,
    Bare,
}

fn opening() -> Opening {
    static MODE: LazyLock<Opening> = LazyLock::new(|| match std::env::var("AKASTAN_ENTREE").as_deref().map(str::trim) {
        Ok("implosion") => Opening::Implosion,
        Ok("faille") => Opening::Rift,
        Ok("rien") => Opening::Bare,
        _ => Opening::Orb,
    });
    *MODE
}

fn implosion() -> bool {
    opening() == Opening::Implosion
}

/// Départ de la première vague après l'arrivée d'Alfred.
fn ignite_ms() -> f32 {
    if opening() == Opening::Bare { IGNITE_BARE_MS as f32 } else { IGNITE_MS as f32 }
}

/// Temps d'une vague du centre à [`OVERSHOOT`] fois la demi-diagonale.
const TRAVEL_MS: f32 = 1150.0;
const OVERSHOOT: f32 = 1.16;
/// Rapide au centre, longue glisse ensuite ; inversible exactement.
const CURVE: f32 = 2.2;
/// Durée totale de l'entrée.
pub const WORLD_MS: u64 = 1750;
/// Animation qui entretient les images d'une plaque portée par la vague (attente comprise).
pub const REVEAL_SPAN_MS: u64 = WORLD_MS + 320;
/// Vitesse de toute l'entrée : les durées ci-dessus sont en temps d'animation, l'horloge réelle va `SPEED` fois
/// plus vite.
const SPEED: f32 = 1.5;

/// Durée réelle d'une durée d'animation.
fn real(ms: u64) -> Duration {
    Duration::from_secs_f32(ms as f32 / SPEED / 1000.0)
}
/// Pose d'une plaque, depuis le passage du front.
const CARD_MS: f32 = 420.0;
/// Pose d'une plaque arrivée plus tard.
pub const LATE_MS: f32 = 320.0;
/// (départ en ms après la première, intensité) des trois vagues.
const TRAIN: [(f32, f32); 3] = [(0.0, 1.0), (150.0, 0.55), (300.0, 0.30)];
/// Retard de la lumière dans le verre d'une plaque.
const REFRACT: f32 = 10.0;

const INK: u32 = 0x03060cff;
const DEEP: u32 = 0x1f7dffff;
const ION: u32 = 0x29e0ffff;
const ION_HOT: u32 = 0x9df2ffff;
const ICE: u32 = 0xf2fdffff;
const VIOLET: u32 = 0x9d7bffff;
const ROSE: u32 = 0xff7ab6ff;

/// Couche d'un profil : (écart au rayon de crête, épaisseur, couleur, opacité), à l'échelle 1.
type Layer = (f32, f32, u32, f32);
/// Lobe : (angle de départ, dérive pendant le voyage, demi-ouverture, épaisseur, couleur, opacité).
type Lobe = (f32, f32, f32, f32, u32, f32);

/// Première vague : creux, sillage, corps en cloche, liseré avant, crête douce.
const PRIMARY: &[Layer] = &[
    (-20.0, 190.0, INK, 0.10),
    (-6.0, 90.0, INK, 0.10),
    (-58.0, 120.0, VIOLET, 0.040),
    (-46.0, 70.0, VIOLET, 0.060),
    (-36.0, 34.0, ROSE, 0.050),
    (-22.0, 170.0, DEEP, 0.030),
    (-20.0, 130.0, ION, 0.040),
    (-16.0, 94.0, ION, 0.055),
    (-11.0, 62.0, ION, 0.075),
    (-6.0, 36.0, ION_HOT, 0.10),
    (-2.0, 18.0, ION_HOT, 0.16),
    (11.0, 12.0, ROSE, 0.055),
    (0.0, 9.0, ICE, 0.22),
    (0.5, 3.2, ICE, 0.42),
    // liseré violet devant la crête, qui suit l'ondulation
    (17.0, 7.0, VIOLET, 0.12),
    (17.0, 2.2, VIOLET, 0.70),
];
const SECOND: &[Layer] = &[
    (-16.0, 120.0, INK, 0.07),
    (-40.0, 90.0, VIOLET, 0.050),
    (-18.0, 96.0, ION, 0.045),
    (-10.0, 52.0, ION, 0.070),
    (-4.0, 22.0, ION_HOT, 0.11),
    (0.0, 5.0, ICE, 0.26),
    (13.0, 1.8, VIOLET, 0.45),
];
const THIRD: &[Layer] = &[(-20.0, 90.0, VIOLET, 0.050), (-8.0, 44.0, ION, 0.070), (0.0, 12.0, ION_HOT, 0.10), (9.0, 1.6, VIOLET, 0.30)];

const LOBES_A: &[Lobe] = &[
    (-0.6, 0.50, 0.95, 64.0, ICE, 0.16),
    (1.5, -0.35, 0.80, 72.0, VIOLET, 0.14),
    (2.9, 0.40, 0.70, 60.0, ROSE, 0.12),
    (4.2, -0.30, 0.90, 70.0, ION_HOT, 0.14),
    (5.3, 0.25, 0.60, 52.0, ICE, 0.12),
];
const LOBES_B: &[Lobe] = &[(0.4, -0.40, 0.80, 50.0, VIOLET, 0.12), (2.3, 0.35, 0.70, 46.0, ION_HOT, 0.11), (4.6, -0.25, 0.75, 48.0, ROSE, 0.09)];

/// La même lumière vue dans le verre : spectre plus ouvert, pas d'encre (elle mangerait le texte).
const GLASS_MAIN: &[Layer] = &[(-26.0, 96.0, VIOLET, 0.07), (-10.0, 72.0, ION, 0.08), (-4.0, 30.0, ION_HOT, 0.13), (0.0, 5.0, ICE, 0.34), (14.0, 12.0, ROSE, 0.08)];
const GLASS_ECHO: &[Layer] = &[(-8.0, 54.0, ION, 0.07), (0.0, 4.0, ICE, 0.18)];

/// Place d'une plaque par rapport au centre de l'écran.
#[derive(Clone, Copy)]
struct Geom {
    near: f32,
    far: f32,
    ux: f32,
    uy: f32,
    reach: f32,
    /// Secteur angulaire occupé, vu du centre.
    a0: f32,
    a1: f32,
    /// Le centre de l'écran est dans la plaque.
    inside: bool,
}

/// Une vague vivante : rayon de crête, intensité, avancement 0..1, rang.
#[derive(Clone, Copy)]
struct Wave {
    r: f32,
    a: f32,
    u: f32,
    kind: usize,
    /// Rotation de l'ondulation et des lobes autour du centre (vagues qui tournent autour du trou noir).
    spin: f32,
}

static ARRIVAL: Mutex<Option<Instant>> = Mutex::new(None);
/// Numéro de l'entrée en cours : les animations des plaques repartent à chaque entrée d'Alfred.
static GENERATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static FIRST_SEEN: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);
static GEOM: LazyLock<Mutex<HashMap<String, Geom>>> = LazyLock::new(Default::default);

/// Alfred apparaît : la lumière s'allume maintenant.
pub fn mark_arrival() {
    *ARRIVAL.lock().unwrap() = Some(Instant::now());
    // l'écran derrière, pour que les vagues le déforment à leur passage
    crate::capture::start();
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Numéro de l'entrée en cours (clé des animations des plaques).
pub fn generation() -> u32 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

fn arrival() -> Option<Instant> {
    *ARRIVAL.lock().unwrap()
}

fn first_seen(id: &str) -> Instant {
    let now = Instant::now();
    let mut seen = FIRST_SEEN.lock().unwrap();
    if seen.len() > 400 {
        seen.retain(|_, t| now.duration_since(*t).as_secs() < 120);
    }
    *seen.entry(id.to_string()).or_insert(now)
}

fn geom(id: &str) -> Option<Geom> {
    GEOM.lock().unwrap().get(id).copied()
}

fn ms_since(t: Instant) -> f32 {
    let now = Instant::now();
    if now >= t { now.duration_since(t).as_secs_f32() * 1000.0 } else { -(t.duration_since(now).as_secs_f32() * 1000.0) }
}

/// Rayon de crête `ms` après le départ d'une vague.
fn front(ms: f32, reach: f32) -> f32 {
    let u = (ms / TRAVEL_MS).clamp(0.0, 1.0);
    OVERSHOOT * reach * (1.0 - (1.0 - u).powf(CURVE))
}

/// Inverse de [`front`] : quand la première crête atteint la distance `d`.
fn eta(d: f32, reach: f32) -> f32 {
    if reach < 1.0 {
        return 0.0;
    }
    let x = (d / (OVERSHOOT * reach)).clamp(0.0, 1.0);
    TRAVEL_MS * (1.0 - (1.0 - x).powf(1.0 / CURVE))
}

/// (ms depuis le passage du front sur `id`, vague d'Alfred ?, place) ; rien tant que sa place est inconnue. Une
/// plaque présente quand le front arrive sur elle est portée par lui, même née après l'allumage ; sinon elle a
/// sa propre pose, courte.
fn since_hit(id: &str) -> Option<(f32, bool, Geom)> {
    let first = first_seen(id);
    let g = geom(id)?;
    if let Some(a) = arrival() {
        let hit = a + Duration::from_secs_f32((ignite_ms() + eta(g.near, g.reach)) / SPEED / 1000.0);
        if first <= hit {
            return Some((ms_since(hit) * SPEED, true, g));
        }
    }
    Some((ms_since(first) * SPEED, false, g))
}

/// Pose de la plaque `id`, de 0 à 1, depuis le passage du front.
pub fn progress(id: &str) -> f32 {
    match since_hit(id) {
        Some((ms, world, _)) => (ms / if world { CARD_MS } else { LATE_MS }).clamp(0.0, 1.0),
        None => 0.0,
    }
}

/// Durée de l'animation qui entretient la pose de `id`.
pub fn span_ms(id: &str) -> u64 {
    let first = first_seen(id);
    match arrival() {
        Some(a) if first <= a + real(WORLD_MS) => real(REVEAL_SPAN_MS).as_millis() as u64,
        _ => real(LATE_MS as u64 + 60).as_millis() as u64,
    }
}

pub fn ease_out(p: f32) -> f32 {
    1.0 - (1.0 - p.clamp(0.0, 1.0)).powi(4)
}

fn smooth(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

/// Opacité de la plaque : pleine au quart de la pose (environ 105 ms). Le texte est lisible tout de suite.
pub fn fade(p: f32) -> f32 {
    ease_out(p / 0.25)
}

/// Lumière dans l'arête : s'allume au passage du front, puis s'éteint.
pub fn rim(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    (p / 0.10).min(1.0) * (1.0 - p) * (1.0 - p)
}

/// Tracé du filament de contact, de 0 à 1 sur la première moitié de la pose.
pub fn draw(p: f32) -> f32 {
    ease_out(p / 0.5)
}

/// Décalage de la plaque : elle part un peu vers le centre et la vague la pose vers l'extérieur.
pub fn offset(id: &str) -> (f32, f32) {
    let Some((ms, world, g)) = since_hit(id) else { return (0.0, 0.0) };
    let (span, dist) = if world { (CARD_MS, 12.0) } else { (LATE_MS, 8.0) };
    let k = dist * (1.0 - ease_out(ms / span));
    (-g.ux * k, -g.uy * k)
}

/// Teinte de l'animation : en noir et blanc (défaut), ou en couleur (`AKASTAN_TEINTE=couleur`), chaque couleur ramenée à sa
/// luminosité, un peu relevée pour que la lumière reste blanche.
fn hue(col: u32) -> Rgba {
    static MONO: LazyLock<bool> = LazyLock::new(|| std::env::var("AKASTAN_TEINTE").map_or(true, |v| v.trim() != "couleur"));
    let c = rgba(col);
    if !*MONO {
        return c;
    }
    let l = (0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b).powf(0.8);
    Rgba { r: l, g: l, b: l, a: c.a }
}

fn with_alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a: (c.a * a).clamp(0.0, 1.0), ..c }
}

fn circle(c: (f32, f32), r: f32, stroke: Option<f32>) -> Option<gpui_kit::Path<Pixels>> {
    if r < 1.0 {
        return None;
    }
    let mut pb = match stroke {
        Some(w) => PathBuilder::stroke(px(w.max(0.5))),
        None => PathBuilder::fill(),
    };
    pb.move_to(point(px(c.0 - r), px(c.1)));
    pb.arc_to(point(px(r), px(r)), px(0.0), false, true, point(px(c.0 + r), px(c.1)));
    pb.arc_to(point(px(r), px(r)), px(0.0), false, true, point(px(c.0 - r), px(c.1)));
    pb.close();
    pb.build().ok()
}

fn disc(window: &mut Window, c: (f32, f32), r: f32, col: u32, a: f32) {
    if r > 0.5 && a > 0.004 {
        if let Some(p) = circle(c, r, None) {
            window.paint_path(p, with_alpha(hue(col), a));
        }
    }
}

fn line(window: &mut Window, a: (f32, f32), b: (f32, f32), w: f32, col: u32, alpha: f32) {
    if alpha < 0.008 {
        return;
    }
    let mut pb = PathBuilder::stroke(px(w));
    pb.move_to(point(px(a.0), px(a.1)));
    pb.line_to(point(px(b.0), px(b.1)));
    if let Ok(p) = pb.build() {
        window.paint_path(p, with_alpha(hue(col), alpha));
    }
}

/// Ondulation du front : trois houles qui roulent autour de l'anneau, de plus en plus amples en s'éloignant du
/// centre. Écart en pixels au rayon parfait, à l'angle `a`, pour une vague `kind` d'âge `u` (0..1).
fn ripple(a: f32, r: f32, u: f32, kind: usize) -> f32 {
    let t = u * TRAVEL_MS / 1000.0;
    let ph = kind as f32 * 1.7;
    let amp = 36.0 * smooth(r / 700.0);
    amp * (0.50 * (5.0 * a + 2.4 * t + ph).sin() + 0.30 * (8.0 * a - 3.3 * t + 2.0 * ph).sin() + 0.20 * (3.0 * a + 1.5 * t - ph).sin())
}

/// Nombre de points d'un anneau ondulant (assez pour rester lisse, borné pour le coût).
const RING_N: usize = 144;

/// Anneau ondulant de rayon moyen `r`, décalé de `disp[i]` à chaque angle.
fn wavy(c: (f32, f32), r: f32, w: f32, disp: &[(f32, f32, f32)]) -> Option<gpui_kit::Path<Pixels>> {
    if r < 1.0 {
        return None;
    }
    let mut pb = PathBuilder::stroke(px(w.max(0.5)));
    for (i, &(cs, sn, d)) in disp.iter().enumerate() {
        let rr = (r + d).max(0.0);
        let q = point(px(c.0 + rr * cs), px(c.1 + rr * sn));
        if i == 0 { pb.move_to(q) } else { pb.line_to(q) }
    }
    pb.close();
    pb.build().ok()
}

/// (cos, sin, écart) autour d'une vague, calculé une fois par image et partagé par ses couches.
fn field(w: Wave) -> Vec<(f32, f32, f32)> {
    (0..RING_N)
        .map(|i| {
            let a = TAU * i as f32 / RING_N as f32;
            (a.cos(), a.sin(), ripple(a - w.spin, w.r, w.u, w.kind))
        })
        .collect()
}

/// La vague prend du corps en s'éloignant du centre.
fn swell(r: f32) -> f32 {
    0.55 + 0.75 * (r / 900.0).min(1.0)
}

/// Profil en traits emboîtés autour de la crête, qui suivent tous la même ondulation.
fn paint_stack(window: &mut Window, c: (f32, f32), r: f32, a: f32, layers: &[Layer], disp: &[(f32, f32, f32)]) {
    let k = swell(r);
    for &(dr, w, col, op) in layers {
        let (rad, alpha) = (r + dr * k, a * op);
        if rad < 3.0 || alpha < 0.004 {
            continue;
        }
        if let Some(p) = wavy(c, rad, (w * k).min(rad * 1.8), disp) {
            window.paint_path(p, with_alpha(hue(col), alpha));
        }
    }
}

/// Lentille pleine le long du front : épaisseur nulle aux extrémités, maximale au milieu.
fn lens(c: (f32, f32), r: f32, mid: f32, half: f32, thick: f32, wave: Wave) -> Option<gpui_kit::Path<Pixels>> {
    const N: usize = 28;
    let at = |i: usize, sign: f32| {
        let t = i as f32 / N as f32;
        let a = mid + (2.0 * t - 1.0) * half;
        let bulb = (PI * t).sin().powi(2);
        let rad = (r + ripple(a - wave.spin, wave.r, wave.u, wave.kind) + sign * 0.5 * thick * bulb).max(0.0);
        point(px(c.0 + rad * a.cos()), px(c.1 + rad * a.sin()))
    };
    let mut pb = PathBuilder::fill();
    pb.move_to(at(0, 1.0));
    for i in 1..=N {
        pb.line_to(at(i, 1.0));
    }
    for i in (0..N).rev() {
        pb.line_to(at(i, -1.0));
    }
    pb.close();
    pb.build().ok()
}

/// Lobes de teinte le long du front : un halo large et un cœur plus étroit, tous deux effilés.
fn paint_lobes(window: &mut Window, c: (f32, f32), w: Wave, lobes: &[Lobe], double: bool) {
    let k = swell(w.r);
    let rc = w.r - 16.0 * k;
    if rc < 40.0 {
        return;
    }
    for &(a0, drift, half, thick, col, op) in lobes {
        let mid = a0 + drift * w.u + w.spin;
        let passes: &[(f32, f32, f32)] = if double { &[(1.0, 1.0, 1.0), (0.42, 0.8, 1.3)] } else { &[(0.8, 1.0, 1.0)] };
        for &(scale, open, gain) in passes {
            let alpha = w.a * op * gain;
            if alpha < 0.004 {
                continue;
            }
            if let Some(p) = lens(c, rc, mid, half * open, thick * k * scale, w) {
                window.paint_path(p, with_alpha(hue(col), alpha));
            }
        }
    }
}

fn paint_wave(window: &mut Window, c: (f32, f32), w: Wave) {
    if w.r < 6.0 || w.a < 0.008 {
        return;
    }
    let disp = field(w);
    match w.kind {
        0 => {
            paint_stack(window, c, w.r, w.a, PRIMARY, &disp);
            paint_lobes(window, c, w, LOBES_A, true);
        }
        1 => {
            paint_stack(window, c, w.r, w.a, SECOND, &disp);
            paint_lobes(window, c, w, LOBES_B, false);
        }
        _ => paint_stack(window, c, w.r, w.a, THIRD, &disp),
    }
}

/// Vagues vivantes `ms` après le départ de la première.
fn waves(ms: f32, reach: f32) -> impl Iterator<Item = Wave> {
    TRAIN.iter().enumerate().filter_map(move |(kind, &(delay, gain))| {
        let age = ms - delay;
        if age <= 0.0 || age >= TRAVEL_MS {
            return None;
        }
        let u = age / TRAVEL_MS;
        Some(Wave { r: front(age, reach), a: gain * smooth(age / 110.0) * (1.0 - u).powf(1.35), u, kind, spin: 0.0 })
    })
}

/// Centre de l'écran et demi-diagonale, dans les coordonnées de la fenêtre.
fn screen(window: &Window, cx: &App) -> ((f32, f32), f32) {
    let wb = window.bounds();
    let db = window.display(cx).map(|d| d.bounds()).unwrap_or(wb);
    let (w, h) = (f32::from(db.size.width), f32::from(db.size.height));
    let c = (f32::from(db.origin.x) + w / 2.0 - f32::from(wb.origin.x), f32::from(db.origin.y) + h / 2.0 - f32::from(wb.origin.y));
    (c, (w * w + h * h).sqrt() / 2.0)
}

/// Fente en amande, pleine : demi-longueur `l`, demi-hauteur `h`, décalée verticalement de `dy`.
fn eye(c: (f32, f32), l: f32, h: f32, dy: f32) -> Option<gpui_kit::Path<Pixels>> {
    if l < 1.0 || h < 0.2 {
        return None;
    }
    const N: usize = 40;
    let at = |i: usize, sign: f32| {
        let x = -1.0 + 2.0 * i as f32 / N as f32;
        let y = sign * h * (1.0 - x * x).max(0.0).powf(0.85);
        point(px(c.0 + l * x), px(c.1 + dy + y))
    };
    let mut pb = PathBuilder::fill();
    pb.move_to(at(0, -1.0));
    for i in 1..=N {
        pb.line_to(at(i, -1.0));
    }
    for i in (0..N).rev() {
        pb.line_to(at(i, 1.0));
    }
    pb.close();
    pb.build().ok()
}

fn paint_eye(window: &mut Window, c: (f32, f32), l: f32, h: f32, dy: f32, col: u32, alpha: f32) {
    if alpha < 0.005 {
        return;
    }
    if let Some(p) = eye(c, l, h, dy) {
        window.paint_path(p, with_alpha(hue(col), alpha));
    }
}

/// La faille : un trait de lumière se tend depuis le centre, s'ouvre en amande (bords fendus violet et rose, cœur
/// blanc, lueur ion), palpite, puis s'élargit d'un coup et se referme en libérant la première vague.
fn paint_rift(window: &mut Window, c: (f32, f32), ms: f32, reach: f32) {
    let ignite = IGNITE_MS as f32;
    if ms >= ignite + 240.0 {
        return;
    }
    let u = (reach / 1100.0).clamp(0.85, 1.5);
    let draw = ease_out(ms / 190.0);
    let open = ease_out((ms - 150.0) / 230.0);
    let release = ((ms - ignite) / 240.0).clamp(0.0, 1.0);
    let flare = (release / 0.25).min(1.0) * (1.0 - release);
    let shut = ease_out(release);
    let throb = 1.0 + 0.06 * (ms * 0.045).sin() * open * (1.0 - release);
    let l = (330.0 * draw + 260.0 * shut) * u;
    let h = ((1.2 + 24.0 * open) * throb + 34.0 * flare) * (1.0 - shut) * u + 0.6;
    let a = (ms / 50.0).min(1.0) * (1.0 - release * release);
    // assise sombre, halo ion, bords fendus, cœur
    paint_eye(window, c, l * 1.25, h * 3.4 + 18.0 * u, 0.0, INK, a * 0.14);
    paint_eye(window, c, l * 1.18, h * 2.6 + 10.0 * u, 0.0, ION, a * 0.06);
    paint_eye(window, c, l * 1.08, h * 1.8 + 4.0 * u, 0.0, ION, a * 0.10);
    paint_eye(window, c, l, h * 1.15, -2.5 * u * open, VIOLET, a * 0.42);
    paint_eye(window, c, l, h * 1.15, 2.5 * u * open, ROSE, a * 0.34);
    paint_eye(window, c, l * 0.98, h, 0.0, ION_HOT, a * 0.75);
    paint_eye(window, c, l * 0.9, h * 0.5, 0.0, ICE, a * 0.95);
    // fil horizontal qui dépasse la fente, plus long à l'éclat
    let half = l * (1.25 + 0.6 * flare);
    line(window, (c.0 - half, c.1), (c.0 + half, c.1), 1.2, ICE, a * 0.55);
    line(window, (c.0 - half, c.1), (c.0 + half, c.1), 6.0 * u, ION, a * 0.07);
}

/// Le rond : la même animation que la faille, en rond, rendue comme une vraie source de lumière. Un point
/// s'allume au centre, s'ouvre en un éclat (cœur blanc, halo qui s'estompe en dégradé doux, aberration violette et
/// rose à peine visible, traînée de lentille anamorphique effilée), s'intensifie, puis se referme en libérant la
/// première vague.
fn paint_orb(window: &mut Window, c: (f32, f32), ms: f32, reach: f32) {
    let ignite = IGNITE_MS as f32;
    if ms >= ignite + 260.0 {
        return;
    }
    let u = (reach / 1100.0).clamp(0.85, 1.5);
    let draw = ease_out(ms / 220.0);
    let open = smooth((ms - 120.0) / 260.0);
    let release = ((ms - ignite) / 260.0).clamp(0.0, 1.0);
    // l'éclat s'intensifie au moment de la libération plutôt que de grossir d'un coup
    let flare = smooth(release / 0.3) * (1.0 - smooth((release - 0.3) / 0.7));
    let shut = smooth(release);
    let r = (2.0 + 4.0 * draw + 18.0 * open + 6.0 * flare) * (1.0 - shut * 0.9) * u;
    let a = (ms / 60.0).min(1.0) * (1.0 - shut * shut);
    let bright = 1.0 + 0.8 * flare;
    // assise très légère, pour rester lisible sur une page blanche
    disc(window, c, r * 5.0 + 30.0 * u, INK, a * 0.07);
    // halo : couches très pâles de plus en plus serrées (décroissance douce, sans bord)
    for k in 0..14 {
        let f = k as f32 / 13.0;
        let rr = r * (1.0 + 6.5 * (1.0 - f).powf(2.2)) + 3.0 * u;
        let col = if f < 0.55 { ION } else { ION_HOT };
        disc(window, c, rr, col, a * (0.010 + 0.030 * f * f) * bright);
    }
    // aberration à peine visible
    let split = 0.8 * u * open;
    disc(window, (c.0 - split, c.1 - split * 0.5), r * 1.08, VIOLET, a * 0.10);
    disc(window, (c.0 + split, c.1 + split * 0.5), r * 1.08, ROSE, a * 0.08);
    // cœur blanc, très légèrement bleuté au bord
    disc(window, c, r * 1.05, ION_HOT, a * 0.45 * bright.min(1.4));
    disc(window, c, r * 0.8, ICE, a * 0.85);
    disc(window, c, r * 0.55, 0xffffffff, a * 0.95);
    // traînée de lentille : fine au centre, effilée et effacée vers les bouts
    let span = (360.0 * draw + 220.0 * flare) * u * (1.0 - shut * 0.6);
    for k in 0..7 {
        let f = k as f32 / 6.0;
        let half = span * (1.0 - 0.85 * f);
        let w = (0.8 + 2.2 * f) * u;
        line(window, (c.0 - half, c.1), (c.0 + half, c.1), w, if f > 0.6 { ICE } else { ION_HOT }, a * (0.04 + 0.10 * f) * bright);
    }
}

/// Implosion : des stries de lumière partent des bords de l'écran et foncent vers le centre en accélérant ; elles
/// s'y rejoignent au moment où la première vague part, dans un bref éclair qui devient la vague (rien ne reste
/// au centre).
fn paint_ignition(window: &mut Window, c: (f32, f32), ms: f32, reach: f32) {
    match opening() {
        Opening::Rift => return paint_rift(window, c, ms, reach),
        Opening::Orb => return paint_orb(window, c, ms, reach),
        _ => {}
    }
    if !implosion() {
        return;
    }
    let ignite = IGNITE_MS as f32;
    if ms >= ignite + 200.0 {
        return;
    }
    let u = (reach / 1100.0).clamp(0.85, 1.5);
    const N: usize = 36;
    for i in 0..N {
        // angle et départ un peu irréguliers : une gerbe, pas une horloge
        let h = ((i as f32 * 12.9898).sin() * 43758.547).fract().abs();
        let a = TAU * (i as f32 + 0.6 * h) / N as f32;
        let delay = 140.0 * h;
        let t = ((ms - delay) / (ignite - delay)).clamp(0.0, 1.0);
        if t <= 0.0 || t >= 1.0 {
            continue;
        }
        // accélère vers le centre
        let k = t * t * t;
        let head = reach * 1.05 * (1.0 - k);
        let len = (60.0 + 260.0 * (1.0 - t)) * u * (0.6 + 0.8 * h);
        let tail = head + len;
        let alpha = smooth(t / 0.25) * (0.35 + 0.65 * t);
        let (col, hot) = match i % 5 {
            0 => (VIOLET, ICE),
            3 => (ROSE, ICE),
            _ => (ION, ION_HOT),
        };
        let p = |r: f32| (c.0 + r * a.cos(), c.1 + r * a.sin());
        line(window, p(head), p(tail), 6.0 * u, col, alpha * 0.10);
        line(window, p(head), p(head + len * 0.6), 2.0 * u, col, alpha * 0.45);
        line(window, p(head), p(head + len * 0.18), 1.4 * u, hot, alpha * 0.85);
    }
    // convergence : une lueur qui se ramasse puis éclate, sans rester
    let gather = smooth((ms - (ignite - 160.0)) / 160.0);
    let blast = ((ms - ignite) / 200.0).clamp(0.0, 1.0);
    let glow = gather * (1.0 - blast).powi(2);
    if glow > 0.01 {
        let r = (30.0 + 160.0 * blast) * u;
        disc(window, c, r * 1.2, INK, glow * 0.12);
        for k in 0..5 {
            let f = k as f32 / 4.0;
            disc(window, c, r * (1.0 - 0.75 * f), ION, glow * (0.03 + 0.06 * f));
        }
        disc(window, c, r * 0.18 * (1.0 - blast), ICE, glow * 0.8);
        let half = (120.0 + 420.0 * blast) * u;
        line(window, (c.0 - half, c.1), (c.0 + half, c.1), 8.0, ION, glow * 0.08);
        line(window, (c.0 - half * 0.6, c.1), (c.0 + half * 0.6, c.1), 2.0, ICE, glow * 0.45);
    }
}

/// Côté d'une tuile de réfraction, en pixels logiques.
const TILE: f32 = 20.0;

/// Déplacement radial de l'écran derrière les vagues, au rayon `rho` et à l'angle `a` : dérivée d'une cloche autour
/// de chaque crête (l'image est tirée vers la crête, comme à travers une lentille d'eau qui passe).
fn bend(rho: f32, a: f32, live: &[Wave]) -> f32 {
    let mut d = 0.0;
    for w in live {
        let sigma = 34.0 * swell(w.r);
        let delta = rho - (w.r + ripple(a - w.spin, w.r, w.u, w.kind));
        if delta.abs() > 3.0 * sigma {
            continue;
        }
        let amp = match w.kind {
            0 => 18.0,
            1 => 11.0,
            _ => 6.0,
        };
        d += amp * w.a.min(1.0) * (-delta / sigma) * (-(delta * delta) / (2.0 * sigma * sigma)).exp();
    }
    d
}

/// Réfraction : sous chaque front, l'écran capturé est redessiné par tuiles, décalées selon [`bend`]. Hors des
/// fronts, rien n'est peint (le vrai écran reste visible).
fn refract(window: &mut Window, cx: &App, c: (f32, f32), live: &[Wave]) {
    let Some(shot) = crate::capture::latest() else { return };
    let wb = window.bounds();
    let db = window.display(cx).map(|d| d.bounds()).unwrap_or(wb);
    let screen = Bounds { origin: db.origin - wb.origin, size: db.size };
    let (x0, y0) = (f32::from(screen.origin.x), f32::from(screen.origin.y));
    let (cols, rows) = ((f32::from(screen.size.width) / TILE).ceil() as i32, (f32::from(screen.size.height) / TILE).ceil() as i32);
    for j in 0..rows {
        for i in 0..cols {
            let (tx, ty) = (x0 + i as f32 * TILE, y0 + j as f32 * TILE);
            let (dx, dy) = (tx + TILE / 2.0 - c.0, ty + TILE / 2.0 - c.1);
            let rho = dx.hypot(dy);
            if rho < 1.0 {
                continue;
            }
            let a = dy.atan2(dx);
            let d = bend(rho, a, live);
            if d.abs() < 0.3 {
                continue;
            }
            let (ox, oy) = (d * dx / rho, d * dy / rho);
            let tile = Bounds { origin: point(px(tx), px(ty)), size: size(px(TILE), px(TILE)) };
            let from = Bounds { origin: point(screen.origin.x + px(ox), screen.origin.y + px(oy)), size: screen.size };
            let _ = window.paint_image(tile, from, gpui_kit::Corners::default(), shot.clone(), 0, false);
        }
    }
}

fn paint_world(window: &mut Window, cx: &App) {
    let Some(start) = arrival() else { return };
    let ms = ms_since(start) * SPEED;
    let (c, reach) = screen(window, cx);
    let mut live: Vec<Wave> = waves(ms - ignite_ms(), reach).collect();
    // derrière la crête principale, des vaguelettes plus courtes qui la suivent (comme sur l'eau), de plus en plus
    // espacées en s'éloignant
    if let Some(w) = live.iter().find(|w| w.kind == 0).copied() {
        let gap = 46.0 + 0.06 * w.r;
        for (j, g) in [(1.0_f32, 0.42_f32), (2.0, 0.22)] {
            if w.r - gap * j > 20.0 {
                live.push(Wave { r: w.r - gap * j, a: w.a * g, u: w.u, kind: 2, spin: w.spin + j });
            }
        }
    }
    refract(window, cx, c, &live);
    // la première vague par-dessus ses suivantes
    for w in live.iter().rev() {
        paint_wave(window, c, *w);
    }
    paint_ignition(window, c, ms, reach);
}

/// Entrée d'Alfred (voir le module) : plein écran, sous les plaques (elles reçoivent la lumière dans leur verre).
pub fn world_open(key: u32) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .with_animation(SharedString::from(format!("monde-{key}")), Animation::new(real(WORLD_MS)), |el, t| {
            if t >= 1.0 {
                // l'entrée est finie : la capture de l'écran est effacée
                crate::capture::clear();
                return el;
            }
            el.child(canvas(|_, _, _| (), |_: Bounds<Pixels>, _, window, cx| paint_world(window, cx)).size_full())
        })
        .into_any_element()
}

fn record(id: &str, b: Bounds<Pixels>, window: &Window, cx: &App) {
    let (c, reach) = screen(window, cx);
    let (x, y, w, h) = (f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height));
    let near = (c.0.clamp(x, x + w) - c.0).hypot(c.1.clamp(y, y + h) - c.1);
    let far = (x - c.0).abs().max((x + w - c.0).abs()).hypot((y - c.1).abs().max((y + h - c.1).abs()));
    let (dx, dy) = (x + w / 2.0 - c.0, y + h / 2.0 - c.1);
    let len = dx.hypot(dy);
    let (ux, uy) = if len > 1.0 { (dx / len, dy / len) } else { (0.0, -1.0) };
    let mid = dy.atan2(dx);
    let (mut lo, mut hi) = (0.0_f32, 0.0_f32);
    for (qx, qy) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
        let mut d = (qy - c.1).atan2(qx - c.0) - mid;
        while d > PI {
            d -= TAU;
        }
        while d < -PI {
            d += TAU;
        }
        lo = lo.min(d);
        hi = hi.max(d);
    }
    let mut all = GEOM.lock().unwrap();
    if all.len() > 400 {
        all.clear();
    }
    all.insert(id.to_string(), Geom { near, far, ux, uy, reach, a0: mid + lo - 0.03, a1: mid + hi + 0.03, inside: near < 1.0 });
}

/// Bande d'arc pleine, limitée au secteur de la plaque : un petit tracé, pas un cercle plein écran.
fn band(c: (f32, f32), r: f32, w: f32, g: &Geom, wave: Wave) -> Option<gpui_kit::Path<Pixels>> {
    if r < 2.0 {
        return None;
    }
    if g.inside || g.a1 - g.a0 > 5.5 {
        return circle(c, r, Some(w.min(r * 1.8)));
    }
    let (outer, inner) = (r + w / 2.0, (r - w / 2.0).max(0.0));
    let n = (((g.a1 - g.a0) * r / 22.0).ceil() as usize).clamp(4, 72);
    let at = |i: usize, rad: f32| {
        let a = g.a0 + (g.a1 - g.a0) * i as f32 / n as f32;
        let rad = (rad + ripple(a - wave.spin, wave.r, wave.u, wave.kind)).max(0.0);
        point(px(c.0 + rad * a.cos()), px(c.1 + rad * a.sin()))
    };
    let mut pb = PathBuilder::fill();
    pb.move_to(at(0, outer));
    for i in 1..=n {
        pb.line_to(at(i, outer));
    }
    for i in (0..=n).rev() {
        pb.line_to(at(i, inner));
    }
    pb.close();
    pb.build().ok()
}

fn paint_glass(window: &mut Window, c: (f32, f32), r: f32, a: f32, layers: &[Layer], g: &Geom, wave: Wave) {
    let k = swell(r);
    for &(dr, w, col, op) in layers {
        let alpha = a * op;
        if alpha < 0.004 {
            continue;
        }
        if let Some(p) = band(c, r + dr * k - REFRACT, w * k, g, wave) {
            window.paint_path(p, with_alpha(hue(col), alpha));
        }
    }
}

/// La lumière dans le verre : les vagues qui traversent la plaque (ou, pour une plaque tardive, un seul écho).
fn paint_card(b: Bounds<Pixels>, id: &str, window: &mut Window, cx: &App) {
    let Some((ms, world, g)) = since_hit(id) else { return };
    let (c, _) = screen(window, cx);
    let inner = Bounds { origin: point(b.origin.x + px(1.0), b.origin.y + px(1.0)), size: size((b.size.width - px(2.0)).max(px(0.0)), (b.size.height - px(2.0)).max(px(0.0))) };
    window.with_content_mask(Some(ContentMask { bounds: inner }), |window| {
        if world {
            for w in waves(ms + eta(g.near, g.reach), g.reach) {
                if w.r + 30.0 > g.near && w.r - 170.0 < g.far {
                    paint_glass(window, c, w.r, w.a * 0.9, if w.kind == 0 { GLASS_MAIN } else { GLASS_ECHO }, &g, w);
                }
            }
        } else if ms > 0.0 && ms < LATE_MS {
            let p = ms / LATE_MS;
            let r = g.near - 40.0 + (g.far - g.near + 80.0) * ease_out(p);
            paint_glass(window, c, r + REFRACT, (1.0 - p).powf(1.3) * (ms / 50.0).min(1.0) * 0.9, GLASS_MAIN, &g, Wave { r, a: 1.0, u: p * 0.3, kind: 0, spin: 0.0 });
        }
    });
}

/// Calque d'une plaque : note sa place (pour savoir quand le front l'atteint), entretient les images pendant sa
/// pose et y peint la lumière qui la traverse. Posé à côté de la plaque animée, jamais dedans : sa mesure ne bouge
/// pas avec elle.
pub fn materialize(id: &str) -> AnyElement {
    let key = id.to_string();
    div()
        .absolute()
        .inset_0()
        .with_animation(SharedString::from(format!("mat-{}-{id}", generation())), Animation::new(Duration::from_millis(span_ms(id))), move |el, t| {
            let (k1, k2) = (key.clone(), key.clone());
            // une fois posée, on note encore sa place (une plaque déplacée) sans rien peindre
            el.child(
                canvas(move |b: Bounds<Pixels>, window, cx| record(&k1, b, window, cx), move |b: Bounds<Pixels>, _, window, cx| {
                    if t < 1.0 {
                        paint_card(b, &k2, window, cx)
                    }
                })
                .size_full(),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eta_inverts_front() {
        for d in [50.0, 400.0, 900.0, 1000.0] {
            assert!((front(eta(d, 1000.0), 1000.0) - d).abs() < 0.5, "d={d}");
        }
        assert!(eta(1000.0, 1000.0) < 720.0, "le front sort de l'écran bien avant la fin");
        assert!(IGNITE_MS as f32 + eta(1000.0, 1000.0) + CARD_MS < REVEAL_SPAN_MS as f32, "la dernière plaque finit sa pose");
    }

    #[test]
    fn waves_are_ordered_and_die() {
        let v: Vec<Wave> = waves(420.0, 1000.0).collect();
        assert_eq!(v.len(), 3);
        assert!(v.windows(2).all(|w| w[0].r > w[1].r), "la première est la plus loin");
        assert_eq!(waves(TRAVEL_MS + 320.0, 1000.0).count(), 0, "plus rien à la fin");
        let end = WORLD_MS as f32 - IGNITE_MS as f32;
        assert!(waves(end, 1000.0).all(|w| w.a < 0.03), "éteintes quand la toile se retire");
    }

    #[test]
    fn wave_has_body() {
        let widest = PRIMARY.iter().filter(|l| l.2 != INK).map(|l| l.1).fold(0.0, f32::max);
        assert!(widest * swell(1000.0) > 180.0, "un corps, pas un trait");
        assert!(PRIMARY.iter().filter(|l| l.2 != VIOLET).all(|l| l.1 >= 3.0), "aucun filet d'un pixel, hors le liseré violet");
    }

    #[test]
    fn pose_is_readable_fast() {
        assert_eq!(rim(0.0), 0.0);
        assert!(rim(0.10) > 0.7);
        assert!(rim(1.0) < 1e-6);
        assert_eq!(fade(0.0), 0.0);
        assert!(fade(0.25) > 0.999);
        assert!(draw(0.5) > 0.999);
    }
}
