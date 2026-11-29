//! Demande de validation : petite fenêtre flottante cliquable (le reste du HUD laisse passer les clics).
//! Monsieur peut aussi répondre « je confirme » à voix haute.

use akastan_core::hud::{Confirm, HudEvent};
use gpui_kit::{Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, Styled, Window, div, px};
use tokio::sync::mpsc::UnboundedSender;

use crate::{hud_view, theme};

/// Marge autour de la carte dans sa fenêtre (son arête reste nette).
pub const MARGIN: f32 = 2.0;
pub const WIDTH: f32 = 440.0 + 2.0 * MARGIN;
pub const HEIGHT: f32 = 168.0 + 2.0 * MARGIN;

pub struct ConfirmView {
    pub confirm: Confirm,
    events: UnboundedSender<HudEvent>,
}

impl ConfirmView {
    pub fn new(confirm: Confirm, events: UnboundedSender<HudEvent>) -> Self {
        Self { confirm, events }
    }
}

fn button(id: &'static str, label: &'static str, primary: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    let b = div()
        .id(id)
        .h(px(30.0))
        .px(px(14.0))
        .flex()
        .items_center()
        .rounded(px(theme::RADIUS_XS))
        .border(px(1.0))
        .cursor_pointer()
        .font_family(theme::DISPLAY)
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD);
    // boutons fins, comme les cartes : un contour, pas d'aplat
    if primary {
        b.border_color(theme::alpha(theme::accent(), 0.70)).text_color(theme::accent_light()).hover(|s| s.bg(theme::alpha(theme::accent(), 0.12))).child(label)
    } else {
        b.border_color(theme::alpha(theme::accent(), 0.22)).text_color(theme::muted()).hover(|s| s.border_color(theme::alpha(theme::accent(), 0.5))).child(label)
    }
}

impl Render for ConfirmView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.confirm.action_id.clone();
        let (yes_tx, no_tx) = (self.events.clone(), self.events.clone());
        let (yes_id, no_id) = (id.clone(), id.clone());
        let key = format!("confirm-{id}");
        // même langage que les cartes du HUD
        let card = hud_view::frame(hud_view::Tone::Neutral)
            .size_full()
            .p(px(theme::PAD))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().font_family(theme::DISPLAY).text_size(px(11.5)).line_height(px(13.0)).font_weight(FontWeight::MEDIUM).text_color(theme::alpha(theme::accent_light(), 0.75)).child("CONFIRMATION"))
            .child(div().flex_1().text_size(px(15.0)).line_height(px(22.0)).child(self.confirm.text.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(button("yes", "Confirmer", true).on_mouse_down(MouseButton::Left, move |_, _, _| {
                        let _ = yes_tx.send(HudEvent::Decide { action_id: yes_id.clone(), approve: true });
                    }))
                    .child(button("no", "Annuler", false).on_mouse_down(MouseButton::Left, move |_, _, _| {
                        let _ = no_tx.send(HudEvent::Decide { action_id: no_id.clone(), approve: false });
                    }))
                    .child(div().text_size(px(12.0)).text_color(theme::faint()).child("ou dites « je confirme »")),
            );
        div().size_full().p(px(MARGIN)).font_family(theme::DISPLAY).text_color(theme::text()).child(hud_view::arrive(&key, card))
    }
}
