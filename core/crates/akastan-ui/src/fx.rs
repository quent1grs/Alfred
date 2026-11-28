//! Pose des plaques quand Alfred apparaît : elles apparaissent, les plus proches du centre d'abord (fondu, léger glissé vers l'extérieur,
//! arête qui s'allume puis s'éteint). Une plaque qui arrive plus tard a sa propre pose, courte. Rien ne bouge au
//! repos.
//!
//! L'ancienne entrée (vagues, rond de lumière, déformation de l'écran) est gardée dans le skill
//! `.claude/skills/hud-entree-vagues`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{Animation, AnimationExt as _, AnyElement, App, Bounds, IntoElement, ParentElement, Pixels, SharedString, Styled, Window, canvas, div};

/// Les plaques commencent à se poser peu après l'apparition d'Alfred.
const SETTLE_MS: f32 = 80.0;
/// Écart entre la plaque la plus proche du centre et la plus éloignée.
const SPREAD_MS: f32 = 320.0;
/// Pose d'une plaque.
const CARD_MS: f32 = 420.0;
/// Pose d'une plaque arrivée plus tard.
const LATE_MS: f32 = 320.0;
/// Animation qui entretient la pose d'une plaque présente à l'arrivée d'Alfred (attente comprise).
const REVEAL_SPAN_MS: u64 = (SETTLE_MS + SPREAD_MS + CARD_MS) as u64 + 120;

/// Place d'une plaque par rapport au centre de l'écran.
#[derive(Clone, Copy)]
struct Geom {
    near: f32,
    ux: f32,
    uy: f32,
    reach: f32,
}

static ARRIVAL: Mutex<Option<Instant>> = Mutex::new(None);
/// Numéro de l'apparition en cours : les animations repartent à chaque apparition d'Alfred.
static GENERATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static FIRST_SEEN: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);
static GEOM: LazyLock<Mutex<HashMap<String, Geom>>> = LazyLock::new(Default::default);

/// Alfred apparaît maintenant.
pub fn mark_arrival() {
    *ARRIVAL.lock().unwrap() = Some(Instant::now());
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Numéro de l'apparition en cours (clé des animations).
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

fn ms_since(t: Instant) -> f32 {
    let now = Instant::now();
    if now >= t { now.duration_since(t).as_secs_f32() * 1000.0 } else { -(t.duration_since(now).as_secs_f32() * 1000.0) }
}

/// (ms depuis le début de la pose de `id`, posée avec Alfred ?, place) ; rien tant que sa place est inconnue.
fn since_hit(id: &str) -> Option<(f32, bool, Geom)> {
    let first = first_seen(id);
    let g = *GEOM.lock().unwrap().get(id)?;
    if let Some(a) = arrival() {
        let delay = SETTLE_MS + SPREAD_MS * (g.near / g.reach.max(1.0)).clamp(0.0, 1.0);
        let hit = a + Duration::from_secs_f32(delay / 1000.0);
        if first <= hit {
            return Some((ms_since(hit), true, g));
        }
    }
    Some((ms_since(first), false, g))
}

/// Pose de la plaque `id`, de 0 à 1.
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
        Some(a) if first <= a + Duration::from_millis(REVEAL_SPAN_MS) => REVEAL_SPAN_MS,
        _ => LATE_MS as u64 + 60,
    }
}

pub fn ease_out(p: f32) -> f32 {
    1.0 - (1.0 - p.clamp(0.0, 1.0)).powi(4)
}

/// Opacité de la plaque : pleine au quart de la pose. Le texte est lisible tout de suite.
pub fn fade(p: f32) -> f32 {
    ease_out(p / 0.25)
}

/// Lumière dans l'arête : s'allume au début de la pose, puis s'éteint.
pub fn rim(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    (p / 0.10).min(1.0) * (1.0 - p) * (1.0 - p)
}

/// Décalage de la plaque : elle part un peu vers le centre et se pose vers l'extérieur.
pub fn offset(id: &str) -> (f32, f32) {
    let Some((ms, world, g)) = since_hit(id) else { return (0.0, 0.0) };
    let (span, dist) = if world { (CARD_MS, 12.0) } else { (LATE_MS, 8.0) };
    let k = dist * (1.0 - ease_out(ms / span));
    (-g.ux * k, -g.uy * k)
}

fn record(id: &str, b: Bounds<Pixels>, window: &Window, cx: &App) {
    let wb = window.bounds();
    let db = window.display(cx).map(|d| d.bounds()).unwrap_or(wb);
    let (w, h) = (f32::from(db.size.width), f32::from(db.size.height));
    let c = (f32::from(db.origin.x) + w / 2.0 - f32::from(wb.origin.x), f32::from(db.origin.y) + h / 2.0 - f32::from(wb.origin.y));
    let (x, y, bw, bh) = (f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height));
    let near = (c.0.clamp(x, x + bw) - c.0).hypot(c.1.clamp(y, y + bh) - c.1);
    let (dx, dy) = (x + bw / 2.0 - c.0, y + bh / 2.0 - c.1);
    let len = dx.hypot(dy);
    let (ux, uy) = if len > 1.0 { (dx / len, dy / len) } else { (0.0, -1.0) };
    let mut all = GEOM.lock().unwrap();
    if all.len() > 400 {
        all.clear();
    }
    all.insert(id.to_string(), Geom { near, ux, uy, reach: (w * w + h * h).sqrt() / 2.0 });
}

/// Calque d'une plaque : note sa place (pour l'ordre de pose) et entretient les images pendant sa pose. Posé à côté
/// de la plaque animée, jamais dedans : sa mesure ne bouge pas avec elle.
pub fn materialize(id: &str) -> AnyElement {
    let key = id.to_string();
    div()
        .absolute()
        .inset_0()
        .with_animation(SharedString::from(format!("mat-{}-{id}", generation())), Animation::new(Duration::from_millis(span_ms(id))), move |el, _| {
            let k = key.clone();
            el.child(canvas(move |b: Bounds<Pixels>, window, cx| record(&k, b, window, cx), |_, _, _, _| {}).size_full())
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_card_finishes_its_pose() {
        assert!(SETTLE_MS + SPREAD_MS + CARD_MS < REVEAL_SPAN_MS as f32);
    }

    #[test]
    fn pose_is_readable_fast() {
        assert_eq!(rim(0.0), 0.0);
        assert!(rim(0.10) > 0.7);
        assert!(rim(1.0) < 1e-6);
        assert_eq!(fade(0.0), 0.0);
        assert!(fade(0.25) > 0.999);
    }
}
