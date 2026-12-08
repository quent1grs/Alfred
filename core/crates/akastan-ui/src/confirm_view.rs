//! Demande de validation : petite fenêtre flottante cliquable en haut à gauche (le reste du HUD laisse passer
//! les clics), avec 15 secondes pour accepter ; sans réponse, l'action est annulée (rien ne part sans un oui).
//! Une action préparée par Alfred de lui-même (`lasting`) n'a pas de compte à rebours : elle reste jusqu'à la
//! décision ou l'expiration fixée par le moteur, avec l'aperçu du brouillon.
//! Monsieur peut aussi répondre « oui », « non » ou « plus tard » à voix haute, une fois la carte à l'écran depuis
//! 0,9 s (vérifié par le moteur).

use std::time::{Duration, Instant};

use akastan_core::hud::{Confirm, HudEvent};
use gpui_kit::{Context, FontWeight, prelude::FluentBuilder as _, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, Styled, Window, div, px, relative};
use tokio::sync::mpsc::UnboundedSender;

use crate::{hud_view, theme};

/// Marge autour de la carte dans sa fenêtre (son arête reste nette).
/// Marge transparente autour de la carte, pour que son ombre ne soit pas coupée par la fenêtre.
pub const MARGIN: f32 = 36.0;
pub const WIDTH: f32 = 440.0 + 2.0 * MARGIN;
pub const HEIGHT: f32 = 184.0 + 2.0 * MARGIN;
/// Place réservée à l'aperçu d'une action préparée (6 lignes au plus).
const DETAIL_H: f32 = 140.0;

/// Hauteur de la fenêtre selon la demande (avec ou sans aperçu).
pub fn height(c: &Confirm) -> f32 {
    if c.detail.trim().is_empty() { HEIGHT } else { HEIGHT + DETAIL_H }
}
/// Temps laissé pour accepter.
pub const TIMEOUT: Duration = Duration::from_secs(15);

pub struct ConfirmView {
    pub confirm: Confirm,
    events: UnboundedSender<HudEvent>,
    opened: Instant,
    ticking: bool,
    expired: bool,
}

impl ConfirmView {
    pub fn new(confirm: Confirm, events: UnboundedSender<HudEvent>) -> Self {
        Self { confirm, events, opened: Instant::now(), ticking: false, expired: false }
    }
}

fn button(id: &'static str, label: &'static str, primary: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    let b = div()
        .id(id)
        .h(px(30.0))
        .px(px(14.0))
        .flex()
        .items_center()
        .rounded(px(8.0))
        .cursor_pointer()
        .font_family(theme::DISPLAY)
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD);
    // comme les surfaces (Courses) : action principale pleine et contrastée, secondaire discrète sans bordure
    if primary {
        b.bg(theme::primary()).text_color(theme::on_primary()).hover(|s| s.bg(theme::alpha(theme::primary(), 0.88))).child(label)
    } else {
        b.text_color(theme::muted()).hover(|s| s.bg(theme::inset())).child(label)
    }
}

impl Render for ConfirmView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lasting = self.confirm.lasting;
        // compte à rebours : un rafraîchissement par 100 ms pendant 15 s, puis plus rien (aucun pour une action préparée)
        if !self.ticking && !lasting {
            self.ticking = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(100)).await;
                    let alive = this.update(cx, |v, cx| {
                        cx.notify();
                        !v.expired
                    });
                    if !matches!(alive, Ok(true)) {
                        break;
                    }
                }
            })
            .detach();
        }
        let left = TIMEOUT.saturating_sub(self.opened.elapsed());
        if left.is_zero() && !self.expired && !lasting {
            // délai écoulé : refus (jamais d'action sans accord explicite)
            self.expired = true;
            let _ = self.events.send(HudEvent::Decide { action_id: self.confirm.action_id.clone(), approve: false });
        }
        let frac = left.as_secs_f32() / TIMEOUT.as_secs_f32();
        let id = self.confirm.action_id.clone();
        let (yes_tx, no_tx) = (self.events.clone(), self.events.clone());
        let (yes_id, no_id) = (id.clone(), id.clone());
        let key = format!("confirm-{id}");
        // même langage que les cartes du HUD
        // compacte : la hauteur suit le contenu (la fenêtre, transparente, peut être plus haute)
        let card = hud_view::frame(hud_view::Tone::Neutral)
            .w_full()
            .px(px(theme::PAD))
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().font_family(theme::DISPLAY).text_size(px(11.5)).line_height(px(13.0)).font_weight(FontWeight::MEDIUM).text_color(theme::alpha(theme::accent_light(), 0.75)).child(if lasting { "PRÊT À VALIDER" } else { "CONFIRMATION" }))
                    .when(!lasting, |d| d.child(div().text_size(px(12.0)).line_height(px(13.0)).text_color(theme::faint()).child(format!("{} s", left.as_secs_f32().ceil() as u32)))),
            )
            // barre qui se vide : le temps restant pour accepter
            .when(!lasting, |d| d.child(div().h(px(2.0)).w_full().rounded(px(1.0)).bg(theme::alpha(theme::accent(), 0.15)).child(div().h_full().w(relative(frac)).rounded(px(1.0)).bg(theme::alpha(theme::accent(), 0.8)))))
            .child(div().flex_1().text_size(px(15.0)).line_height(px(22.0)).child(if lasting { self.confirm.text.lines().next().unwrap_or_default().to_string() } else { self.confirm.text.clone() }))
            // aperçu du brouillon : ce qui partira, mot pour mot
            .when(!self.confirm.detail.trim().is_empty(), |d| {
                d.child(div().max_h(px(DETAIL_H - 14.0)).overflow_hidden().px(px(12.0)).py(px(8.0)).rounded(px(8.0)).bg(theme::inset()).text_size(px(13.0)).line_height(px(19.0)).text_color(theme::muted()).child(self.confirm.detail.clone()))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(button("yes", "Confirmer", true).on_mouse_down(MouseButton::Left, move |_, _, _| {
                        let _ = yes_tx.send(HudEvent::Decide { action_id: yes_id.clone(), approve: true });
                    }))
                    .child(button("no", if lasting { "Ignorer" } else { "Annuler" }, false).on_mouse_down(MouseButton::Left, move |_, _, _| {
                        let _ = no_tx.send(HudEvent::Decide { action_id: no_id.clone(), approve: false });
                    }))
                    // action prête : la retoucher à la voix (Alfred demande quoi changer, la carte est remplacée)
                    .when(lasting, |d| {
                        let (tx, id) = (self.events.clone(), id.clone());
                        d.child(button("edit", "Modifier", false).on_mouse_down(MouseButton::Left, move |_, _, _| {
                            let _ = tx.send(HudEvent::Action { surface: "confirmation".into(), component: "modifier".into(), name: "akastan.action.modifier".into(), context: serde_json::json!({"id": id}) });
                        }))
                    })
                    .child(div().text_size(px(12.0)).text_color(theme::faint()).child(if lasting { "ou à la voix" } else { "ou dites « oui »" })),
            );
        div().size_full().p(px(MARGIN)).font_family(theme::DISPLAY).text_color(theme::text()).child(hud_view::arrive(&key, card))
    }
}
