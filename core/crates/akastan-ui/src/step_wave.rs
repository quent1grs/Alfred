//! L'onde d'Alfred qui se construit au fil de l'accueil, au cœur de la Carte Compagnon (toute sa largeur, 72 px).
//!
//! À l'étape 1, une seule courbe fine, presque plate et pâle ; chaque étape ajoute de la matière (jusqu'à quatre
//! harmoniques entrelacées), de l'amplitude et de la lumière (violet sur les bords, blanc au centre). À chaque
//! changement d'étape, une impulsion traverse l'onde en 400 ms (ease-out). Complète, elle respire doucement avec un
//! halo violet. À l'étape « Votre voix », elle suit le micro.
//!
//! Vue à part, redessinée à 30 images par seconde (seule elle) ; immobile si « Réduire les animations » est actif ou
//! si la fenêtre n'est pas au premier plan. Par image : au plus 4 courbes × 12 segments.

use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

use gpui_kit::base::{Spring, spring};
use gpui_kit::{BoxShadow, Context, Entity, IntoElement, ParentElement, PathBuilder, Render, Rgba, Styled, Task, Window, canvas, div, point, px, relative};

use crate::design::{alpha, mix};
use crate::voice_calib::VoiceCalibration;

/// Hauteur de la zone de l'onde.
pub const WAVE_H: f32 = 72.0;

/// Segments par courbe (chacun a sa teinte : violet aux bords, blanc au centre).
const SEGMENTS: usize = 12;

pub struct StepWave {
    /// Clé du ressort de richesse (une par onde affichée).
    id: &'static str,
    /// Richesse visée, de 0 (étape 1) à 1 (dernière étape).
    target: f32,
    /// Dernier changement d'étape : départ de l'impulsion.
    pulsed: Instant,
    /// Écoute du micro (étape « Votre voix »).
    mic: Option<Entity<VoiceCalibration>>,
    /// Teinte de l'ambiance (bords de l'onde, halo).
    tint: Rgba,
    started: Instant,
    /// Hauteur affichée (72 px ; plus petite quand l'onde rejoint le HUD).
    pub height: f32,
    /// Passage au rendu du HUD (0 à 1), pendant l'atterrissage de la sortie.
    pub hud: f32,
    /// Accusé de réception (étape validée) : impulsion plus ample, 450 ms.
    acked: Instant,
    _tick: Task<()>,
}

impl StepWave {
    pub fn new(id: &'static str, cx: &mut Context<Self>) -> Self {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                if this.update(cx, |_, cx| if !cx.reduce_motion() { cx.notify() }).is_err() {
                    break;
                }
            }
        });
        let long_ago = Instant::now().checked_sub(Duration::from_secs(60)).unwrap_or_else(Instant::now);
        Self { id, target: 0.0, pulsed: long_ago, height: WAVE_H, hud: 0.0, acked: long_ago, mic: None, tint: gpui_kit::rgb(0x7c66dc), started: Instant::now(), _tick: tick }
    }

    /// Étape validée : une courte impulsion parcourt l'onde (amplitude et éclat qui retombent en 450 ms).
    pub fn ack(&mut self, cx: &mut Context<Self>) {
        self.acked = Instant::now();
        cx.notify();
    }

    /// Étape courante : `richness` de 0 à 1 ; `mic` pour suivre la voix ; `tint`, la teinte de l'ambiance.
    pub fn set(&mut self, richness: f32, mic: Option<Entity<VoiceCalibration>>, tint: Rgba, cx: &mut Context<Self>) {
        self.tint = tint;
        if (self.target - richness).abs() > f32::EPSILON {
            self.target = richness;
            self.pulsed = Instant::now();
            cx.notify();
        }
        self.mic = mic;
    }
}

impl Render for StepWave {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let still = cx.reduce_motion() || !window.is_window_active();
        let t = if still { 0.0 } else { self.started.elapsed().as_secs_f32() };
        let since = if still { 60.0 } else { self.pulsed.elapsed().as_secs_f32() };
        let r = spring(self.id, self.target, Spring::new(Duration::from_millis(700)).with_damping(0.9), window, cx).clamp(0.0, 1.0);
        let mic = self.mic.as_ref().map(|c| c.read(cx).level()).unwrap_or(0.0).min(1.0);
        // impulsion : 400 ms, ease-out, de gauche à droite
        // l'accusé de réception (450 ms) l'emporte s'il est plus récent
        let acked = if still { 60.0 } else { self.acked.elapsed().as_secs_f32() };
        let (since, len, gain) = if acked < since { (acked, 0.45, 1.4) } else { (since, 0.4, 1.0) };
        let k = (since / len).clamp(0.0, 1.0);
        let (pulse_at, pulse) = (-0.15 + 1.3 * (1.0 - (1.0 - k).powi(3)), if k < 1.0 { gain * (1.0 - k) * (1.0 - k).sqrt() } else { 0.0 });
        let wh = self.height;
        let hud = self.hud;
        let breath = (TAU * t / 4.5).sin();
        let accent = self.tint;
        // halo violet subtil, seulement vers la fin
        // halo diffus de la teinte derrière le centre : l'onde émet sa propre lumière, plus fort quand elle s'anime
        let halo = 0.55 + 0.45 * r;
        div()
            .relative()
            .w_full()
            .h(px(wh))
            .child(div().absolute().left(relative(0.25)).top(px(wh * 0.35)).w(relative(0.5)).h(px(wh * 0.3)).rounded_full().shadow(vec![BoxShadow {
                color: alpha(accent, (0.22 + 0.06 * breath) * halo + 0.25 * mic).into(),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(48.0),
                spread_radius: px(6.0),
                inset: false,
            }]))
            .child(
                canvas(|_, _, _| {}, move |bounds, _, window, _| paint_wave(window, bounds, Look { r, t, mic, pulse, pulse_at, tint: accent, hud }))
                .absolute()
                .inset_0(),
            )
    }
}

/// Ce que montre l'onde à un instant donné.
#[derive(Clone, Copy)]
pub struct Look {
    /// Richesse, 0 (une courbe pâle) à 1 (quatre courbes lumineuses).
    pub r: f32,
    /// Horloge de l'ondulation (secondes).
    pub t: f32,
    /// Niveau du micro, 0 à 1.
    pub mic: f32,
    /// Impulsion : intensité (0 à 1) et position (0 à 1, de gauche à droite).
    pub pulse: f32,
    pub pulse_at: f32,
    /// Teinte des bords (le centre tire vers le blanc).
    pub tint: Rgba,
    /// Rendu du HUD (0 : onboarding, 1 : HUD) : sans fond derrière ; indigo profond sur fond clair, cœur blanc et
    /// pervenche lumineux sur fond sombre ([`crate::theme::light`]) ; voile et micro-ombre sous le tracé.
    pub hud: f32,
}

impl Look {
    /// L'onde complète, au repos, à l'instant `t`.
    pub fn rest(t: f32, tint: Rgba) -> Self {
        Self { r: 1.0, t, mic: 0.0, pulse: 0.0, pulse_at: 0.0, tint, hud: 0.0 }
    }
}

/// L'onde officielle d'Alfred, dans `bounds` : jusqu'à quatre courbes douces entrelacées, effilées aux bords,
/// teinte aux bords et blanc au centre. Les amplitudes et les traits suivent la hauteur (72 px = taille de
/// référence) : la même onde sert du mini-logo (16 px) à la Carte Compagnon.
pub fn paint_wave(window: &mut Window, bounds: gpui_kit::Bounds<gpui_kit::Pixels>, look: Look) {
    let Look { r, t, mic, pulse, pulse_at, tint: accent, hud } = look;
    let white = gpui_kit::rgb(0xffffff);
    // HUD, sans fond derrière : indigo riche (lisible sur blanc), cœur pervenche au centre, secondaires indigo/violet
    let (indigo, indigo_soft, lavender, violet) = (gpui_kit::rgb(0x4338ca), gpui_kit::rgb(0x6366f1), gpui_kit::rgb(0xa5b4fc), gpui_kit::rgb(0x8b5cf6));
    // fond derrière le HUD : 1 clair (onde indigo), 0 sombre (onde blanche et pervenche)
    let light = crate::theme::light();
    let shade = gpui_kit::rgb(0x0f0f23);
    let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let sc = h / WAVE_H;
    // traits absolus (2 / 1 / 0,7 px), un peu plus fins seulement pour les mini-logos
    let thin = if h >= 28.0 { 1.0 } else { 0.7 };
    let mid = y0 + h / 2.0;
    let breath = (TAU * t / 4.5).sin();
    // moins de segments en petit : la teinte reste lisible, le coût baisse
    let (segments, per) = if w < 80.0 { (6, 6) } else { (SEGMENTS, 8) };
    let mix_rgba = |a: Rgba, b: Rgba, k: f32| Rgba { r: a.r + (b.r - a.r) * k, g: a.g + (b.g - a.g) * k, b: a.b + (b.b - a.b) * k, a: a.a + (b.a - a.a) * k };
    // trois courbes : la principale, lumineuse (2 px), et deux secondaires plus douces (1 px, 0,7 px)
    for c in 0..3 {
        let cf = c as f32;
        // chaque harmonique arrive en fondu quand la richesse la rejoint
        let presence = if c == 0 { 1.0 } else { (0.45 + r * 2.0 - 0.4 * cf).clamp(0.0, 1.0) };
        if presence <= 0.01 {
            continue;
        }
        let amp = sc * ((1.5 + 13.0 * r) * (1.0 - 0.18 * cf) * (1.0 + 0.12 * breath * r + 0.25 * pulse) + 16.0 * mic);
        let freq = 1.3 + 0.55 * cf;
        let speed = 0.5 + 0.22 * cf;
        let width = thin * ([2.0, 1.0, 0.7][c] + ([2.2, 1.3, 1.0][c] - [2.0, 1.0, 0.7][c]) * hud);
        let base_alpha = [0.55 + 0.45 * r, 0.32 + 0.38 * r, 0.22 + 0.3 * r][c] * presence;
        let y_at = |u: f32| {
            let env = (PI * u).sin().max(0.0).powf(1.3);
            let bump = pulse * (-((u - pulse_at) / 0.09).powi(2)).exp();
            mid - env * (amp + 9.0 * sc * bump) * (TAU * freq * u + t * speed + cf * 1.7).sin() - 3.0 * sc * bump * env
        };
        let trace = |seg: usize, dy: f32, wd: f32| {
            let mut path = PathBuilder::stroke(px(wd));
            for s in 0..=per {
                let u = (seg * per + s) as f32 / (segments * per) as f32;
                let pt = point(px(x0 + w * u), px(y_at(u) + dy));
                if s == 0 { path.move_to(pt) } else { path.line_to(pt) }
            }
            path.build().ok()
        };
        for seg in 0..segments {
            let u = (seg as f32 + 0.5) / segments as f32;
            let center = (PI * u).sin().max(0.0);
            let bump = pulse * (-((u - pulse_at) / 0.12).powi(2)).exp();
            // onboarding : teinte aux bords, blanc au centre, plus lumineux quand l'onde s'enrichit
            let whiten = if c == 0 { 0.45 + 0.45 * r } else { 0.15 + 0.2 * r };
            let soft = alpha(mix(accent, white, (center * whiten + 0.5 * bump).min(1.0)), (base_alpha * (0.35 + 0.65 * center) + 0.4 * bump).min(1.0));
            // HUD : extrémités qui s'effacent jusqu'à 0
            let fade = (u / 0.2).min((1.0 - u) / 0.2).clamp(0.0, 1.0);
            let fade = fade * fade * (3.0 - 2.0 * fade);
            // sur fond clair : indigo profond ; sur fond sombre : cœur blanc pur, secondaires pervenche lumineux
            let on_light = match c {
                0 => alpha(mix(indigo, indigo_soft, (center.powi(3) * 0.6 + 0.4 * bump).min(1.0)), 0.95 * fade),
                1 => alpha(indigo_soft, 0.55 * presence * fade),
                _ => alpha(violet, 0.38 * presence * fade),
            };
            let on_dark = match c {
                0 => alpha(mix(lavender, white, (0.5 + center * 0.5 + bump).min(1.0)), 0.97 * fade),
                1 => alpha(lavender, 0.62 * presence * fade),
                _ => alpha(lavender, 0.40 * presence * fade),
            };
            let lit = mix_rgba(on_dark, on_light, light);
            let color = mix_rgba(soft, lit, hud);
            let weight = hud * fade * if c == 0 { 1.0 } else { 0.6 * presence };
            if hud > 0.01 {
                // contraste local diffus : un voile large et très doux sous le tracé (lisible même devant un onglet)
                if let Some(p) = trace(seg, 0.8, width + 6.0) {
                    window.paint_path(p, mix_rgba(alpha(indigo, 0.22 * weight), alpha(shade, 0.07 * weight), light));
                }
                // micro-ombre nette qui suit le tracé (fond clair), plus légère sur fond sombre
                if let Some(p) = trace(seg, 1.2, width + 1.6) {
                    window.paint_path(p, alpha(shade, (0.12 + 0.13 * light) * weight));
                }
            }
            if let Some(p) = trace(seg, 0.0, width) {
                window.paint_path(p, color);
            }
        }
    }
}

/// L'onde à sa place dans le HUD, flottant seule en haut au centre (8 px sous le bord), sans fond : centre vertical
/// (depuis le haut de l'écran), largeur, hauteur. L'onboarding y fait atterrir son onde à la sortie.
pub const HUD_WAVE_Y: f32 = 30.0;
pub const HUD_WAVE_W: f32 = 180.0;
pub const HUD_WAVE_H: f32 = 44.0;
