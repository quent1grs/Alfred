//! Demande de validation : petite fenêtre flottante cliquable (le reste du HUD laisse passer les clics).
//! Monsieur peut aussi répondre « je confirme » à voix haute.

use std::time::Duration;

use akastan_core::hud::{Confirm, HudEvent};
use gpui_kit::{
    Animation, AnimationExt as _, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Render, Styled, Window, div, px,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::theme;

pub const WIDTH: f32 = 440.0;
pub const HEIGHT: f32 = 150.0;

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
    let (bg, hover) = if primary { (theme::accent(), gpui_kit::rgba(0x3395ffff)) } else { (gpui_kit::rgba(0xffffff14), gpui_kit::rgba(0xffffff29)) };
    div()
        .id(id)
        .h(px(28.0))
        .px(px(14.0))
        .flex()
        .items_center()
        .rounded(px(theme::RADIUS))
        .border(px(0.5))
        .border_color(if primary { theme::accent() } else { theme::border() })
        .bg(bg)
        .hover(move |s| s.bg(hover))
        .cursor_pointer()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .child(label)
}

impl Render for ConfirmView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.confirm.action_id.clone();
        let (yes_tx, no_tx) = (self.events.clone(), self.events.clone());
        let (yes_id, no_id) = (id.clone(), id.clone());
        div()
            .size_full()
            .font_family(theme::FONT)
            .text_color(theme::text())
            .bg(theme::glass())
            .border(px(0.5))
            .border_color(theme::border())
            .rounded(px(theme::RADIUS))
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::muted()).child("Confirmation demandée"))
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
            )
            .with_animation(
                gpui_kit::SharedString::from(format!("confirm-{id}")),
                Animation::new(Duration::from_millis(380)).with_easing(gpui_kit::ease_out_quint()),
                |el, t| el.opacity(t),
            )
    }
}
