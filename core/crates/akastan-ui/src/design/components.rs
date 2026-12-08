//! Composants de base du design system « Alfred ». Chaque fonction prend la palette de la fenêtre et rend un élément
//! sans état : l'état (choix, valeur animée, saisie) appartient à l'écran qui s'en sert.

use std::f32::consts::PI;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    AnyElement, BoxShadow, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    PathBuilder, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Toggled, canvas, div, point,
    prelude::FluentBuilder as _, px,
};

use super::icons::{Brand, brand_icon};
use super::*;

// ------------------------------------------------------------------ matière et lumière

/// Reflet du bord supérieur : ombre intérieure d'un pixel, décalée vers le bas, sans flou. Elle suit la courbe des
/// coins, comme le liseré de lumière des fenêtres macOS.
pub fn inner_highlight(color: Rgba) -> BoxShadow {
    BoxShadow { color: color.into(), offset: point(px(0.0), px(1.0)), blur_radius: px(0.0), spread_radius: px(0.0), inset: true }
}

/// Halo atmosphérique : une lueur ronde très diffuse (ombre floutée d'un point), centrée sur l'élément qui la
/// porte. `radius` : rayon visible approximatif, en points. Le parent doit être `relative()`.
pub fn halo(color: Rgba, radius: f32) -> Div {
    div().absolute().top(gpui_kit::relative(0.5)).left(gpui_kit::relative(0.5)).size(px(2.0)).shadow(vec![BoxShadow {
        color: color.into(),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(radius),
        spread_radius: px(radius * 0.45),
        inset: false,
    }])
}

/// Verre taillé : surface translucide plus claire que le fond, bord net d'un pixel, arête du haut éclairée. Pour
/// les panneaux et les cartes.
pub fn panel(radius: f32, p: &Palette) -> Div {
    div()
        .relative()
        .rounded(px(radius))
        .bg(p.surface_fill())
        .border(px(BORDER))
        .border_color(p.line)
        .shadow(vec![inner_highlight(p.highlight)])
}

// ------------------------------------------------------------------ texte

/// Texte dans un style de la grille typographique.
pub fn text(t: impl Into<SharedString>, style: TypeStyle, color: Rgba) -> Div {
    div().text_size(px(style.size)).line_height(px(style.line)).text_color(color).child(t.into())
}

pub fn title(t: impl Into<SharedString>, p: &Palette) -> Div {
    text(t, TITLE, p.text).font_weight(FontWeight::SEMIBOLD)
}

pub fn heading(t: impl Into<SharedString>, p: &Palette) -> Div {
    text(t, HEADING, p.text).font_weight(FontWeight::SEMIBOLD)
}

pub fn subtitle(t: impl Into<SharedString>, p: &Palette) -> Div {
    text(t, SUBTITLE, p.text_secondary)
}

pub fn body(t: impl Into<SharedString>, p: &Palette) -> Div {
    text(t, BODY, p.text)
}

pub fn caption(t: impl Into<SharedString>, p: &Palette) -> Div {
    text(t, CAPTION, p.text_secondary)
}

// ------------------------------------------------------------------ boutons

pub use super::button::{later_link, light_button, primary_button, secondary_button};

// ------------------------------------------------------------------ saisie

/// Grand champ de saisie : 48 px, anneau d'accent quand il a le focus.
pub fn field(state: &Entity<InputState>, focused: bool, p: &Palette) -> Div {
    div()
        .h(px(FIELD))
        .px(px(S4))
        .flex()
        .items_center()
        .rounded(px(RADIUS_CONTROL))
        .bg(p.surface)
        .border(px(BORDER))
        .border_color(if focused { p.accent } else { p.line })
        // anneau d'accent diffus autour du champ actif
        .when(focused, |d| {
            d.bg(p.surface_hover).shadow(vec![gpui_kit::BoxShadow { color: alpha(p.accent, 0.28).into(), offset: gpui_kit::point(px(0.0), px(0.0)), blur_radius: px(0.0), spread_radius: px(3.0), inset: false }])
        })
        .text_size(px(SUBTITLE.size))
        .text_color(p.text)
        .child(Input::new(state).appearance(false).bordered(false).focus_bordered(false).h_full())
}

// ------------------------------------------------------------------ choix

/// Carte de choix (gros bouton radio) : titre, précision facultative, pastille à droite.
pub fn choice_card(id: impl Into<ElementId>, label: impl Into<SharedString>, detail: Option<&str>, selected: bool, p: &Palette) -> Stateful<Div> {
    let (hover, strong) = (p.surface_hover, p.line_strong);
    let label: SharedString = label.into();
    div()
        .id(id)
        .role(Role::RadioButton)
        .aria_label(label.clone())
        .aria_selected(selected)
        .when_some(detail, |d, t| d.aria_description(t.to_string()))
        .relative()
        .min_h(px(64.0))
        .px(px(S4))
        .py(px(S3))
        .flex()
        .items_center()
        .gap(px(S3))
        .rounded(px(RADIUS_CARD))
        .when(selected, |d| d.bg(p.accent_soft))
        .when(!selected, |d| d.bg(p.surface_fill()))
        .border(px(BORDER))
        .border_color(if selected { p.accent } else { p.line })
        .cursor_pointer()
        .when(!selected, |d| d.hover(move |s| s.bg(hover).border_color(strong)))
        .shadow(vec![inner_highlight(p.highlight)])
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(body(label, p).font_weight(FontWeight::MEDIUM))
                .when_some(detail, |d, t| d.child(caption(t.to_string(), p))),
        )
        .child(radio_dot(selected, p))
}

/// Pastille de choix : anneau, point d'accent quand elle est choisie.
pub fn radio_dot(selected: bool, p: &Palette) -> Div {
    div()
        .size(px(22.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border(px(BORDER))
        .border_color(if selected { p.accent } else { p.line_strong })
        .when(selected, |d| d.child(div().size(px(10.0)).rounded_full().bg(p.accent)))
}

/// Interrupteur. `on` va de 0 à 1 (valeur animée par l'appelant, ressort conseillé).
pub fn toggle(id: impl Into<ElementId>, on: f32, p: &Palette) -> Stateful<Div> {
    let on = on.clamp(0.0, 1.0);
    div()
        .id(id)
        .role(Role::Switch)
        .aria_toggled(if on > 0.5 { Toggled::True } else { Toggled::False })
        .relative()
        .w(px(42.0))
        .h(px(26.0))
        .flex_none()
        .rounded_full()
        .bg(mix(p.sunken, p.accent, on))
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .top(px(3.0))
                .left(px(3.0 + 16.0 * on))
                .size(px(20.0))
                .rounded_full()
                .bg(gpui_kit::rgb(0xffffff))
                .border(px(HAIRLINE))
                .border_color(alpha(gpui_kit::rgb(0x000000), 0.12)),
        )
}

// ------------------------------------------------------------------ progression

/// Points d'étapes. `current` peut être fractionnaire (valeur animée) : le point actif s'étire en pilule et glisse.
pub fn step_dots(total: usize, current: f32, p: &Palette) -> Div {
    div().flex().items_center().gap(px(6.0)).children((0..total).map(|i| {
        let near = (1.0 - (i as f32 - current).abs()).max(0.0);
        let done = (i as f32) < current - 0.5;
        div()
            .h(px(8.0))
            .w(px(8.0 + 16.0 * near))
            .rounded_full()
            .bg(if near > 0.0 { mix(p.sunken, p.accent, near) } else if done { alpha(p.accent, 0.45) } else { p.sunken })
    }))
}

// ------------------------------------------------------------------ comptes

/// Ligne de compte externe : icône du service, nom, adresse connectée ou bouton « Connecter ».
pub fn account_row(id: impl Into<ElementId>, service: &str, brand: Brand, address: Option<&str>, p: &Palette) -> Div {
    let id: ElementId = id.into();
    div()
        .min_h(px(64.0))
        .px(px(S4))
        .py(px(S3))
        .flex()
        .items_center()
        .gap(px(S3))
        .child(
            div()
                .size(px(36.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .relative()
                .rounded(px(RADIUS_CONTROL + 2.0))
                .bg(p.surface_hover)
                .border(px(BORDER))
                .border_color(p.line)
                .child(brand_icon(brand, 20.0)),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(body(service.to_string(), p).font_weight(FontWeight::MEDIUM))
                .child(caption(address.map_or("Pas encore connecté".to_string(), str::to_string), p)),
        )
        .child(match address {
            Some(_) => div()
                .flex()
                .items_center()
                .gap(px(S1))
                .text_size(px(CAPTION.size))
                .text_color(p.success)
                .font_weight(FontWeight::MEDIUM)
                .child("✓ Connecté")
                .into_any_element(),
            None => secondary_button(id, "Connecter", p).into_any_element(),
        })
}

// ------------------------------------------------------------------ réglages

/// Groupe de réglages : une carte, des lignes séparées par un filet.
pub fn group(rows: impl IntoIterator<Item = AnyElement>, p: &Palette) -> Div {
    let line = p.line;
    panel(RADIUS_CARD, p)
        .flex()
        .flex_col()
        .overflow_hidden()
        .children(rows.into_iter().enumerate().map(move |(i, r)| div().when(i > 0, |d| d.border_t(px(HAIRLINE)).border_color(line)).child(r)))
}

/// Ligne de réglage : libellé (et précision) à gauche, contrôle à droite.
pub fn setting_row(label: &str, detail: Option<&str>, control: AnyElement, p: &Palette) -> AnyElement {
    div()
        .min_h(px(52.0))
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S4))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(body(label.to_string(), p))
                .when_some(detail, |d, t| d.child(caption(t.to_string(), p))),
        )
        .child(control)
        .into_any_element()
}

// ------------------------------------------------------------------ retours

/// Message bref de confirmation (« Enregistré »). L'appelant l'anime (opacité et position).
pub fn toast(message: &str, p: &Palette) -> Div {
    div()
        .h(px(36.0))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S2))
        .relative()
        .rounded_full()
        .bg(p.surface_fill())
        .border(px(BORDER))
        .border_color(p.line_strong)
        .shadow(vec![inner_highlight(p.highlight)])
        .text_size(px(CAPTION.size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text)
        .child(div().text_color(p.success).child("✓"))
        .child(message.to_string())
}

/// Onde vocale : trois sinusoïdes superposées dont l'amplitude suit le niveau du micro (0 à 1), effilées aux
/// extrémités. `phase` avance avec le temps (l'appelant demande une image tant qu'elle bouge).
pub fn voice_meter(level: f32, phase: f32, p: &Palette) -> impl IntoElement {
    let level = level.clamp(0.0, 1.0);
    let colors = [alpha(p.accent, 0.25), alpha(p.accent, 0.5), p.accent];
    let base = p.line_strong;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (x0, w) = (f32::from(bounds.origin.x), f32::from(bounds.size.width));
            let mid = f32::from(bounds.origin.y) + f32::from(bounds.size.height) / 2.0;
            let amp = f32::from(bounds.size.height) * 0.42 * (0.06 + 0.94 * level);
            // ligne de repos, toujours visible : l'onde ne disparaît jamais tout à fait
            let mut rest = PathBuilder::stroke(px(1.0));
            rest.move_to(point(px(x0), px(mid)));
            rest.line_to(point(px(x0 + w), px(mid)));
            if let Ok(path) = rest.build() {
                window.paint_path(path, base);
            }
            for (k, color) in colors.into_iter().enumerate() {
                let (freq, speed, scale) = [(1.6, 1.0, 0.55), (2.3, -1.4, 0.8), (3.1, 1.9, 1.0)][k];
                let mut path = PathBuilder::stroke(px(if k == 2 { 2.0 } else { 1.5 }));
                let steps = 96;
                for s in 0..=steps {
                    let u = s as f32 / steps as f32;
                    let taper = (PI * u).sin().max(0.0).powf(1.6); // sin(π) sort à peine négatif : sans max, NaN
                    let y = mid - amp * scale * taper * (2.0 * PI * freq * u + phase * speed).sin();
                    let pt = point(px(x0 + w * u), px(y));
                    if s == 0 { path.move_to(pt) } else { path.line_to(pt) }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .w_full()
    .h(px(72.0))
}
