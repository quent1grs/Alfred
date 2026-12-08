//! Carte Compagnon de l'accueil : une carte verticale en verre fumé qui se remplit pendant que l'utilisateur
//! répond. Prénom et formule y apparaissent en direct ; l'onde d'Alfred s'y allume à l'étape « Votre voix » ; des
//! badges de verre s'illuminent en bas quand le compte, les e-mails ou le téléphone sont connectés.
//!
//! Effet de verre : un reflet radial doux suit la souris sur la carte, et le liseré de 1 px s'éclaire du côté le plus
//! proche du curseur. Coût : la fenêtre d'accueil se redessine quand la souris bouge sur la carte ; le liseré fait
//! ~40 tracés courts par image.

use std::f32::consts::{FRAC_PI_2, PI};

use gpui_kit::{relative, 
    BoxShadow, Div, Entity, FontWeight, InteractiveElement, ParentElement, PathBuilder, Rgba, Stateful, Styled, canvas, div, linear_color_stop, linear_gradient, point,
    prelude::FluentBuilder as _, px,
};

use crate::design::components::text;
use crate::design::{Palette, TypeStyle, alpha, mix};
use crate::step_wave::StepWave;
use crate::welcome::alfred_mark;

/// Rayon des coins de la carte.
pub const CARD_RADIUS: f32 = 24.0;

/// Ce que la carte montre.
pub struct Card {
    pub w: f32,
    pub h: f32,
    /// Prénom tapé (en direct), et sa présence de 0 à 1 (fondu).
    pub name: String,
    pub name_in: f32,
    /// « Bonjour Monsieur » selon la formule choisie, et sa présence.
    pub greeting: Option<String>,
    pub greeting_in: f32,
    /// L'onde (absente pendant la sortie : elle quitte la carte pour rejoindre le HUD).
    pub wave: Option<Entity<StepWave>>,
    pub wave_in: f32,
    /// Badges du bas : libellé, connecté.
    pub badges: [(&'static str, bool); 3],
    pub tint: Rgba,
    /// Souris, en coordonnées de la carte.
    pub pointer: Option<(f32, f32)>,
    /// Reflet diagonal qui traverse le verre (0 à 1 ; négatif : aucun).
    pub shimmer: f32,
    /// Entrée des éléments (prénom, formule, badges Akastan / E-mails / Téléphone), 0 à 1 : 0,92 à 1,0 et fondu.
    pub pops: [f32; 5],
    /// Opacité du contenu (le repli final l'efface plus vite que la carte).
    pub content: f32,
}

pub fn companion_card(c: Card) -> Stateful<Div> {
    let p = Palette::dark();
    let white = gpui_kit::rgb(0xffffff);
    let (w, h, tint) = (c.w, c.h, c.tint);
    let light = mix(white, tint, 0.35);
    // reflet : sous la souris, sinon posé en haut à gauche, plus faible
    let (hx, hy, ho) = match c.pointer {
        Some((x, y)) => (x, y, 0.13),
        None => (w * 0.28, -h * 0.08, 0.07),
    };
    let pointer = c.pointer;
    let pop = |i: usize| 1.0 - (1.0 - c.pops[i]).powi(3);
    let grow = |i: usize| 0.92 + 0.08 * pop(i);
    div()
        .id("companion-card")
        .relative()
        .w(px(w))
        .h(px(h))
        .rounded(px(CARD_RADIUS))
        .overflow_hidden()
        // verre : léger dégradé diagonal plutôt qu'un aplat
        .bg(linear_gradient(135.0, linear_color_stop(alpha(white, 0.065), 0.0), linear_color_stop(alpha(white, 0.015), 1.0)))
        .shadow(vec![BoxShadow { color: gpui_kit::hsla(0.0, 0.0, 0.0, 0.45), offset: point(px(0.0), px(30.0)), blur_radius: px(70.0), spread_radius: px(-10.0), inset: false }])
        // lumière de la teinte, en haut
        .child(div().absolute().inset_0().bg(linear_gradient(180.0, linear_color_stop(alpha(tint, 0.16), 0.0), linear_color_stop(alpha(tint, 0.0), 0.65))))
        // reflet radial qui suit la souris
        .child(div().absolute().left(px(hx - 70.0)).top(px(hy - 70.0)).size(px(140.0)).rounded_full().shadow(vec![BoxShadow {
            color: alpha(light, ho).into(),
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(150.0),
            spread_radius: px(40.0),
            inset: false,
        }]))
        // reflet diagonal (sortie) : une bande de lumière en cloche qui traverse la carte en biais
        .when(c.shimmer >= 0.0, |d| {
            let sh = c.shimmer;
            d.child(
                canvas(|_, _, _| {}, move |b, _, window, _| {
                    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
                    let slant = 0.55 * h;
                    let center = -140.0 + sh * (w + slant + 280.0);
                    let bright = mix(white, tint, 0.2);
                    for i in -6i32..=6 {
                        let (a, b2) = (center + i as f32 * 12.0 - 6.0, center + i as f32 * 12.0 + 6.0);
                        let o = 0.16 * (-(i as f32 / 3.0).powi(2)).exp();
                        let mut path = PathBuilder::fill();
                        path.move_to(point(px(x0 + a), px(y0)));
                        path.line_to(point(px(x0 + b2), px(y0)));
                        path.line_to(point(px(x0 + b2 - slant), px(y0 + h)));
                        path.line_to(point(px(x0 + a - slant), px(y0 + h)));
                        path.close();
                        if let Ok(path) = path.build() {
                            window.paint_path(path, alpha(bright, o));
                        }
                    }
                })
                .absolute()
                .inset_0(),
            )
        })
        // liseré de 1 px, plus clair près du curseur
        .child(
            canvas(|_, _, _| {}, move |b, _, window, _| {
                let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
                let pts = perimeter(x0 + 0.5, y0 + 0.5, w - 1.0, h - 1.0, CARD_RADIUS - 0.5);
                let per = 4;
                let mut i = 0;
                while i + per < pts.len() {
                    let (mx, my) = pts[i + per / 2];
                    let near = pointer.map(|(px_, py_)| {
                        let d = ((mx - x0 - px_).powi(2) + (my - y0 - py_).powi(2)).sqrt();
                        (-(d / 120.0).powi(2)).exp()
                    });
                    let a = 0.10 + 0.45 * near.unwrap_or(0.0) + if near.is_none() && my - y0 < h * 0.3 { 0.05 } else { 0.0 };
                    let mut path = PathBuilder::stroke(px(1.0));
                    for (k, &(x, y)) in pts[i..=i + per].iter().enumerate() {
                        if k == 0 { path.move_to(point(px(x), px(y))) } else { path.line_to(point(px(x), px(y))) }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, alpha(light, a));
                    }
                    i += per;
                }
            })
            .absolute()
            .inset_0(),
        )
        // filet lumineux sur le bord supérieur
        .child(div().absolute().top_0().left(px(CARD_RADIUS)).right(px(CARD_RADIUS)).h(px(1.0)).bg(linear_gradient(
            90.0,
            linear_color_stop(alpha(white, 0.0), 0.0),
            linear_color_stop(alpha(white, 0.18), 0.5),
        )))
        .child(div().absolute().top_0().left(relative(0.5)).right(px(CARD_RADIUS)).h(px(1.0)).bg(linear_gradient(
            90.0,
            linear_color_stop(alpha(white, 0.18), 0.0),
            linear_color_stop(alpha(white, 0.0), 1.0),
        )))
        .child(
            div()
                .absolute()
                .inset_0()
                .p(px(28.0))
                .flex()
                .flex_col()
                .opacity(c.content)
                // en-tête
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().flex().items_center().gap(px(8.0)).child(alfred_mark(&p, 0.16, 1.0, 0.0)).child(text("Alfred", TypeStyle { size: 12.0, line: 16.0 }, alpha(white, 0.55)).font_weight(FontWeight::MEDIUM)))
                        .child(text("AKASTAN", TypeStyle { size: 10.0, line: 14.0 }, alpha(white, 0.28)).font_weight(FontWeight::SEMIBOLD)),
                )
                // l'onde d'Alfred, moitié haute, sur un halo radial de la teinte
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(110.0))
                        .flex()
                        .items_center()
                        .child(div().absolute().left(relative(0.2)).right(relative(0.2)).top(relative(0.38)).h(relative(0.24)).rounded_full().shadow(vec![BoxShadow {
                            color: alpha(tint, 0.30).into(),
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(70.0),
                            spread_radius: px(16.0),
                            inset: false,
                        }]))
                        .child(div().w_full().opacity(c.wave_in).children(c.wave.clone())),
                )
                // séparation fine, puis prénom et formule
                .child(div().h(px(1.0)).w_full().bg(alpha(white, 0.08)))
                .child(
                    div()
                        .mt(px(18.0))
                        .relative()
                        .h(px(64.0))
                        .child(text("Votre prénom", TypeStyle { size: 26.0, line: 32.0 }, alpha(white, 0.14)).font_weight(FontWeight::MEDIUM).absolute().top_0().opacity(1.0 - c.name_in))
                        .child(
                            text(c.name.clone(), TypeStyle { size: 26.0 * grow(0), line: 32.0 }, gpui_kit::rgb(0xf4f4f6))
                                .font_weight(FontWeight::MEDIUM)
                                .absolute()
                                .top(px(6.0 * (1.0 - c.name_in)))
                                .opacity(c.name_in * pop(0))
                                .truncate()
                                .w_full(),
                        )
                        .when_some(c.greeting.clone(), |d, g| {
                            d.child(text(g, TypeStyle { size: 14.0 * grow(1), line: 20.0 }, alpha(white, 0.58)).absolute().top(px(38.0 + 6.0 * (1.0 - c.greeting_in))).opacity(c.greeting_in * pop(1)))
                        }),
                )
                // statuts : une ligne d'icônes fines, éteintes (25 %) tant que l'étape n'est pas validée
                .child(div().mt(px(14.0)).h(px(1.0)).w_full().bg(alpha(white, 0.08)))
                .child(div().mt(px(14.0)).flex().justify_between().children(c.badges.iter().enumerate().map(|(i, &(label, on))| {
                    let (g, o) = (grow(2 + i), pop(2 + i));
                    let lit = if on { 0.25 + 0.75 * o } else { 0.25 };
                    let ink = if on { mix(white, tint, 0.15) } else { white };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .opacity(lit)
                        .child(
                            div()
                                .relative()
                                .size(px(18.0 * g))
                                .when(on, |d| {
                                    d.child(div().absolute().inset_0().rounded_full().shadow(vec![BoxShadow {
                                        color: alpha(tint, 0.5 * o).into(),
                                        offset: point(px(0.0), px(0.0)),
                                        blur_radius: px(12.0),
                                        spread_radius: px(0.0),
                                        inset: false,
                                    }]))
                                })
                                .child(canvas(|_, _, _| {}, move |b, _, window, _| status_icon(window, b, i, ink)).absolute().inset_0()),
                        )
                        .child(text(label, TypeStyle { size: 11.5 * g, line: 14.0 }, ink))
                }))),
        )
}

/// Icônes de statut, au trait fin (1,2 px), dessinées dans `b` (18 px) : 0 Akastan (l'onde dans un cercle),
/// 1 e-mails (enveloppe), 2 téléphone (combiné de smartphone).
fn status_icon(window: &mut gpui_kit::Window, b: gpui_kit::Bounds<gpui_kit::Pixels>, which: usize, ink: Rgba) {
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let s = f32::from(b.size.width) / 18.0;
    let p = |x: f32, y: f32| point(px(x0 + x * s), px(y0 + y * s));
    let stroke = |window: &mut gpui_kit::Window, pts: &[(f32, f32)], close: bool| {
        let mut pb = PathBuilder::stroke(px(1.2));
        for (k, &(x, y)) in pts.iter().enumerate() {
            if k == 0 { pb.move_to(p(x, y)) } else { pb.line_to(p(x, y)) }
        }
        if close {
            pb.close();
        }
        if let Ok(path) = pb.build() {
            window.paint_path(path, ink);
        }
    };
    match which {
        0 => {
            let ring: Vec<(f32, f32)> = (0..=32).map(|k| {
                let a = std::f32::consts::TAU * k as f32 / 32.0;
                (9.0 + 7.5 * a.cos(), 9.0 + 7.5 * a.sin())
            }).collect();
            stroke(window, &ring, false);
            let wave: Vec<(f32, f32)> = (0..=16).map(|k| {
                let u = k as f32 / 16.0;
                (4.5 + 9.0 * u, 9.0 - 2.2 * (PI * u).sin() * (2.0 * PI * u * 1.5).sin())
            }).collect();
            stroke(window, &wave, false);
        }
        1 => {
            stroke(window, &[(2.0, 4.5), (16.0, 4.5), (16.0, 13.5), (2.0, 13.5)], true);
            stroke(window, &[(2.5, 5.0), (9.0, 10.0), (15.5, 5.0)], false);
        }
        _ => {
            stroke(window, &[(5.5, 2.0), (12.5, 2.0), (12.5, 16.0), (5.5, 16.0)], true);
            stroke(window, &[(8.0, 13.8), (10.0, 13.8)], false);
        }
    }
}

/// Points du pourtour d'un rectangle arrondi, dans le sens des aiguilles d'une montre depuis le haut gauche.
fn perimeter(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<(f32, f32)> {
    let mut pts = Vec::with_capacity(200);
    let line = |pts: &mut Vec<(f32, f32)>, a: (f32, f32), b: (f32, f32)| {
        let n = (((b.0 - a.0).abs() + (b.1 - a.1).abs()) / 14.0).ceil().max(1.0) as usize;
        for s in 0..n {
            let k = s as f32 / n as f32;
            pts.push((a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k));
        }
    };
    let arc = |pts: &mut Vec<(f32, f32)>, cx: f32, cy: f32, from: f32| {
        for s in 0..6 {
            let a = from + FRAC_PI_2 * s as f32 / 6.0;
            pts.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    };
    line(&mut pts, (x + r, y), (x + w - r, y));
    arc(&mut pts, x + w - r, y + r, -FRAC_PI_2);
    line(&mut pts, (x + w, y + r), (x + w, y + h - r));
    arc(&mut pts, x + w - r, y + h - r, 0.0);
    line(&mut pts, (x + w - r, y + h), (x + r, y + h));
    arc(&mut pts, x + r, y + h - r, FRAC_PI_2);
    line(&mut pts, (x, y + h - r), (x, y + r));
    arc(&mut pts, x + r, y + r, PI);
    pts.push((x + r, y));
    pts
}
