//! Boutons du design system « Alfred » : rectangles aux coins de 10 px, compacts, en verre taillé.
//!
//! - **Principal** : verre teinté violet profond en dégradé, bord net, biseau lumineux sur la tranche du haut,
//!   ombre courte et sombre dessous (aucun halo). Au survol il s'éclaircit ; au clic il s'enfonce d'un pixel.
//! - **Secondaire** : verre fumé, bord net, tranche du haut plus claire.
//! - **Tertiaire** (« Plus tard ») : texte seul, qui révèle un léger verre au survol.
//!
//! Un seul bouton principal par écran.

use gpui_kit::{
    BoxShadow, Div, ElementId, FontWeight, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, Role, point, prelude::FluentBuilder as _, px,
};

use super::*;

/// Hauteur d'un bouton standard.
pub const BUTTON_H: f32 = 40.0;
/// Hauteur du bouton principal.
pub const BUTTON_PRIMARY_H: f32 = 44.0;
/// Coins des boutons.
pub const BUTTON_RADIUS: f32 = 10.0;
/// Marge horizontale des boutons.
pub const BUTTON_PAD: f32 = 20.0;
/// Taille du libellé.
pub const BUTTON_TEXT: f32 = 14.0;

/// Biseau : ligne de lumière d'un pixel sur la tranche du haut (ombre intérieure décalée, sans flou).
fn bevel(color: Rgba) -> BoxShadow {
    BoxShadow { color: color.into(), offset: point(px(0.0), px(1.0)), blur_radius: px(0.0), spread_radius: px(0.0), inset: true }
}

/// Ombre portée courte et sombre : le bouton est posé, il ne brille pas.
fn drop(strength: f32) -> BoxShadow {
    BoxShadow { color: alpha(gpui_kit::rgb(0x000000), 0.45 * strength).into(), offset: point(px(0.0), px(1.0)), blur_radius: px(2.0), spread_radius: px(0.0), inset: false }
}

/// Bouton principal.
pub fn primary_button(id: impl Into<ElementId>, label: impl Into<SharedString>, enabled: bool, p: &Palette) -> Stateful<Div> {
    let label: SharedString = label.into();
    let (hover_fill, hover_border, pressed_fill) = (p.button_fill(true), p.button_border_hover, p.button_fill_pressed());
    let bevel_light = bevel(p.button_bevel);
    let (rest, pressed) = (vec![bevel_light.clone(), drop(1.0)], vec![bevel(alpha(p.button_bevel, 0.4)), drop(0.4)]);
    div()
        .id(id)
        .relative()
        .h(px(BUTTON_PRIMARY_H))
        .px(px(BUTTON_PAD))
        .min_w(px(148.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(BUTTON_RADIUS))
        .bg(p.button_fill(false))
        .border(px(BORDER))
        .border_color(p.button_border)
        .shadow(rest)
        .text_color(p.on_accent)
        .text_size(px(BUTTON_TEXT))
        .font_weight(FontWeight::SEMIBOLD)
        // VoiceOver : bouton nommé par son libellé
        .role(Role::Button)
        .aria_label(label.clone())
        .when(!enabled, |d| d.aria_description("Indisponible pour l'instant"))
        .child(label)
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(hover_fill).border_color(hover_border))
                // enfoncement mécanique : un pixel vers le bas, surface assombrie, biseau et ombre presque éteints
                .active(move |s| s.top(px(1.0)).bg(pressed_fill).shadow(pressed))
        })
        .when(!enabled, |d| d.opacity(0.4))
}

/// Bouton clair : l'action d'entrée sur fond sombre (blanc pur, texte presque noir, flèche discrète), comme les
/// interfaces sombres haut de gamme. Survol gris très clair, pression : un pixel vers le bas, gris plus soutenu.
pub fn light_button(id: impl Into<ElementId>, label: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    let label: SharedString = label.into();
    let ink = gpui_kit::rgb(0x09090b);
    div()
        .id(id)
        .relative()
        .h(px(46.0))
        .px(px(32.0))
        .min_w(px(176.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .rounded(px(12.0))
        .bg(gpui_kit::rgb(0xffffff))
        .shadow(vec![drop(1.0)])
        .text_color(ink)
        .text_size(px(BUTTON_TEXT))
        .font_weight(FontWeight::SEMIBOLD)
        .role(Role::Button)
        .aria_label(label.clone())
        .when(!enabled, |d| d.aria_description("Indisponible pour l'instant"))
        .child(label)
        .child(div().text_color(alpha(ink, 0.55)).child("→"))
        .when(enabled, |d| {
            d.cursor_pointer()
                // survol : léger grossissement (~2 %, GPUI n'a pas d'échelle) et gris très clair
                .hover(|s| s.bg(gpui_kit::rgb(0xe4e4e7)).h(px(47.0)).px(px(34.0)))
                .active(|s| s.top(px(1.0)).bg(gpui_kit::rgb(0xd4d4d8)))
        })
        .when(!enabled, |d| d.opacity(0.35))
}

/// Bouton secondaire (« Retour », « Connecter », « Recommencer »).
pub fn secondary_button(id: impl Into<ElementId>, label: impl Into<SharedString>, p: &Palette) -> Stateful<Div> {
    let label: SharedString = label.into();
    let (hover, hover_border) = (p.secondary_hover, p.line_strong);
    div()
        .id(id)
        .relative()
        .h(px(BUTTON_H))
        .px(px(BUTTON_PAD))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(BUTTON_RADIUS))
        .bg(p.secondary_fill)
        .border(px(BORDER))
        .border_color(p.secondary_border)
        .shadow(vec![bevel(p.secondary_bevel)])
        .text_color(p.secondary_text)
        .text_size(px(BUTTON_TEXT))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(hover).border_color(hover_border))
        .active(move |s| s.top(px(1.0)).opacity(0.85))
        .role(Role::Button)
        .aria_label(label.clone())
        .child(label)
}

/// Bouton tertiaire (« Plus tard ») : sans bord au repos.
pub fn later_link(id: impl Into<ElementId>, label: impl Into<SharedString>, p: &Palette) -> Stateful<Div> {
    let label: SharedString = label.into();
    let (hover_bg, hover_text) = (p.tertiary_hover, p.text);
    div()
        .id(id)
        .h(px(BUTTON_H))
        .px(px(BUTTON_PAD - 6.0))
        .flex()
        .items_center()
        .rounded(px(BUTTON_RADIUS))
        .text_size(px(BUTTON_TEXT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text_secondary)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_text))
        .active(move |s| s.opacity(0.8))
        .role(Role::Button)
        .aria_label(label.clone())
        .child(label)
}
