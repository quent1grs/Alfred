//! Briques des réglages : rangées, groupes, boutons, interrupteurs, champs, cartes de connexion.

use super::*;
use gpui_kit::{Div, Stateful};

/// Anciennes fiches : désormais des lignes plates dans un seul groupe, séparées d'un filet.
pub(super) fn tiles(cards: Vec<AnyElement>) -> Vec<AnyElement> {
    if cards.is_empty() { Vec::new() } else { vec![group(None, cards, None)] }
}

/// Ligne de liste façon Linear / GitHub : icône sobre de 18 px, titre, sous-titre d'une ligne ; à droite, ce qu'on
/// y met (statut discret, interrupteur, bouton secondaire).
pub(super) fn line(icon: impl IntoElement, title: &str, sub: &str, right: impl IntoElement) -> Div {
    div()
        .w_full()
        .min_h(px(52.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .py(px(8.0))
        .child(div().flex_none().size(px(18.0)).flex().items_center().justify_center().text_size(px(14.0)).text_color(c_muted()).child(icon))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(div().text_size(px(ds::BODY.size)).font_weight(FontWeight::MEDIUM).truncate().child(title.to_string()))
                .when(!sub.is_empty(), |d| d.child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).truncate().child(sub.to_string()))),
        )
        .child(div().flex_none().flex().items_center().gap(px(10.0)).child(right))
}

/// Statut discret : un point de couleur et un mot.
pub(super) fn status_text(text: &str, color: Rgba) -> AnyElement {
    div().flex().items_center().gap(px(6.0)).child(div().size(px(6.0)).rounded_full().bg(color)).child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(text.to_string())).into_any_element()
}

/// Capacité absente du noyau (agenda du Mac sur un serveur Linux…).
pub(super) fn unavailable() -> AnyElement {
    div().px(px(8.0)).py(px(2.0)).rounded(px(6.0)).border(px(ds::HAIRLINE)).border_color(c_sep()).text_size(px(11.0)).text_color(c_muted()).child("Indisponible sur ce serveur").into_any_element()
}

/// Interrupteur précédé de son nom (« Mails », « Agenda ») sur une ligne.
pub(super) fn labeled_toggle(id: impl Into<ElementId>, label: &str, on: bool) -> Stateful<Div> {
    div().id(id).flex().items_center().gap(px(6.0)).cursor_pointer().child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(label.to_string())).child(ds::components::toggle("t", if on { 1.0 } else { 0.0 }, &P))
}

/// Groupe avec une action alignée à droite de son titre (« + Ajouter », « Connecter un compte Google »).
pub(super) fn group_action(title: &str, action: impl IntoElement, rows: Vec<AnyElement>, footer: Option<&str>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .child(div().pb(px(ds::S2)).flex().items_center().child(div().flex_1().text_size(px(ds::BODY.size)).font_weight(FontWeight::SEMIBOLD).child(title.to_string())).child(action))
        .child(group(None, rows, footer))
        .into_any_element()
}

/// Lien discret (texte accentué, sans bouton).
pub(super) fn text_link(id: impl Into<ElementId>, label: &str) -> Stateful<Div> {
    div().id(id).py(px(ds::S2)).text_size(px(ds::CAPTION.size)).text_color(c_muted()).cursor_pointer().hover(|s| s.text_color(c_text())).child(label.to_string())
}

/// Pastille d'état (« Connecté », « À configurer »…).
pub(super) fn pill(text: &str, color: Rgba) -> AnyElement {
    let bg = Rgba { a: 0.16, ..color };
    div().px(px(8.0)).py(px(2.0)).rounded_full().bg(bg).text_size(px(11.0)).font_weight(FontWeight::MEDIUM).text_color(color).child(text.to_string()).into_any_element()
}

/// Ligne d'Alfred Medic : pastille d'état, nom, lieu, latence, détail.
pub(super) fn health_row(name: &str, place: &str, health: Health, latency: Option<u32>, detail: &str, cloud: Option<bool>) -> AnyElement {
    let color = match health {
        Health::Ok => c_success(),
        Health::Warn => c_warning(),
        Health::Down => c_danger(),
        Health::Off => rgb(0x8e8e93),
    };
    let mut caption = String::new();
    if !place.is_empty() {
        caption.push_str(place);
    }
    if let Some(c) = cloud {
        if !caption.is_empty() {
            caption.push_str(" · ");
        }
        caption.push_str(if c { "en ligne" } else { "local" });
    }
    if !detail.is_empty() {
        if !caption.is_empty() {
            caption.push_str(" · ");
        }
        caption.push_str(detail);
    }
    div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(8.0))
        .child(div().size(px(9.0)).rounded_full().bg(color))
        .child(div().flex_1().flex().flex_col().gap(px(2.0)).child(div().text_size(px(13.0)).child(name.to_string())).child(div().text_size(px(11.0)).text_color(c_muted()).child(caption)))
        .child(div().text_size(px(12.0)).text_color(c_muted()).child(latency.map(|l| format!("{l} ms")).unwrap_or_default()))
        .into_any_element()
}

/// Bloc d'attente (données en route depuis le noyau).
pub(super) fn loading(text: &str) -> AnyElement {
    group(None, vec![div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child(text.to_string()).into_any_element()], None)
}

pub(super) fn row(title: &str, caption: &str, control: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(ds::S4))
        .min_h(px(48.0))
        .py(px(ds::S3))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(ds::BODY.size)).line_height(px(ds::BODY.line)).child(title.to_string()))
                .when(!caption.is_empty(), |d| d.child(div().text_size(px(ds::CAPTION.size)).line_height(px(ds::CAPTION.line)).text_color(c_muted()).child(caption.to_string()))),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

pub(super) fn group(title: Option<&str>, rows: Vec<AnyElement>, footer: Option<&str>) -> AnyElement {
    // plat, façon réglages de GitHub : un titre, des lignes séparées d'un filet, pas de carte
    div()
        .flex()
        .flex_col()
        .when_some(title, |d, t| d.child(div().pb(px(ds::S2)).text_size(px(ds::BODY.size)).font_weight(FontWeight::SEMIBOLD).child(t.to_string())))
        .child(
            div()
                .flex()
                .flex_col()
                .when(!rows.is_empty(), |d| d.border_t(px(ds::HAIRLINE)).border_color(c_sep()))
                .children(rows.into_iter().map(|r| div().border_b(px(ds::HAIRLINE)).border_color(c_sep()).child(r))),
        )
        .when_some(footer, |d, f| d.child(div().pt(px(ds::S2)).text_size(px(ds::CAPTION.size)).line_height(px(ds::CAPTION.line)).text_color(c_muted()).child(f.to_string())))
        .into_any_element()
}

/// Interrupteur du design system.
pub(super) fn toggle(id: impl Into<ElementId>, on: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    ds::components::toggle(id, if on { 1.0 } else { 0.0 }, &P)
}

/// Petit bouton des lignes de réglage : même matière que les boutons du design system, en plus compact (32 px).
pub(super) fn small_button(id: impl Into<ElementId>, label: &str, primary: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    let base = div()
        .id(id)
        .relative()
        .h(px(32.0))
        .px(px(ds::S4 - 2.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .border(px(ds::BORDER))
        .text_size(px(ds::CAPTION.size))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(label.to_string());
    if primary {
        let (hover, hover_border, pressed) = (P.button_fill(true), P.button_border_hover, P.button_fill_pressed());
        base.bg(P.button_fill(false))
            .border_color(P.button_border)
            .shadow(vec![ds::components::inner_highlight(P.button_bevel)])
            .text_color(P.on_accent)
            .font_weight(FontWeight::SEMIBOLD)
            .hover(move |s| s.bg(hover).border_color(hover_border))
            .active(move |s| s.top(px(1.0)).bg(pressed))
    } else {
        let (hover, hover_border) = (P.secondary_hover, P.line_strong);
        base.bg(P.secondary_fill)
            .border_color(P.secondary_border)
            .shadow(vec![ds::components::inner_highlight(P.secondary_bevel)])
            .text_color(P.secondary_text)
            .hover(move |s| s.bg(hover).border_color(hover_border))
            .active(|s| s.top(px(1.0)).opacity(0.85))
    }
}

pub(super) fn step_button(id: impl Into<ElementId>, label: &'static str) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .w(px(30.0))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(15.0))
        .text_color(c_muted())
        .rounded(px(7.0))
        .hover(|s| s.bg(P.secondary_hover).text_color(c_text()))
        .cursor_pointer()
        .child(label)
}

/// Pastille de choix compacte (formule, âge).
pub(super) fn chip(id: impl Into<ElementId>, label: &str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(32.0))
        .px(px(ds::S3))
        .flex()
        .items_center()
        .rounded(px(8.0))
        .border(px(ds::BORDER))
        .text_size(px(ds::CAPTION.size))
        .when(on, |d| d.bg(P.accent_soft).border_color(P.accent).text_color(P.text).font_weight(FontWeight::MEDIUM))
        .when(!on, |d| d.bg(P.secondary_fill).border_color(P.secondary_border).text_color(P.secondary_text).hover(|s| s.bg(P.secondary_hover)))
        .cursor_pointer()
        .child(label.to_string())
}

impl SettingsWindow {
    /// Champ texte (créé une fois, gardé ensuite). Validé à la sortie du champ ou avec Entrée.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn input(&mut self, key: &str, value: &str, placeholder: &str, masked: bool, commit: Commit, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.fields.contains_key(key) {
            let (v, p) = (value.to_string(), placeholder.to_string());
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(p).masked(masked).default_value(v));
            let k = key.to_string();
            let sub = cx.subscribe_in(&state, window, move |this: &mut Self, s, ev: &InputEvent, window, cx| {
                if !matches!(ev, InputEvent::Change | InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    return;
                }
                let Some(f) = this.fields.get(&k) else { return };
                let commit = f.commit.clone();
                let text = s.read(cx).value().to_string();
                // le brouillon suit la saisie ; il part au noyau à la sortie du champ (ou après une pause de frappe)
                let _ = commit(this, text);
                let wait = if matches!(ev, InputEvent::Change) { 1200 } else { 0 };
                this.autosave_at = Some(std::time::Instant::now() + std::time::Duration::from_millis(wait));
                let _ = (masked, &window);
                cx.notify();
            });
            self.fields.insert(key.into(), Field { state, commit, _sub: sub });
        } else if let Some(f) = self.fields.get_mut(key) {
            f.commit = commit; // la fermeture peut viser un autre index après un retrait
        }
        Input::new(&self.fields[key].state).appearance(true).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn text_row(&mut self, key: &str, title: &str, caption: &str, value: String, write: fn(&mut Settings, String), window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let commit: Commit = Rc::new(move |this, v| this.edit(|s| write(s, v.trim().to_string())));
        let input = self.input(key, &value, "", false, commit, window, cx);
        row(title, caption, div().w(px(260.0)).child(input))
    }

    /// Liste saisie en une ligne, séparée par des virgules.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn list_row(&mut self, key: &str, title: &str, caption: &str, value: &[String], write: fn(&mut Settings, Vec<String>), window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let commit: Commit = Rc::new(move |this, v| this.edit(|s| write(s, v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())));
        let input = self.input(key, &value.join(", "), "Séparés par des virgules", false, commit, window, cx);
        row(title, caption, div().w(px(260.0)).child(input))
    }

    /// Clé ou mot de passe : « ✓ Enregistrée » avec Remplacer / Retirer ; le champ n'apparaît que pour saisir.
    pub(super) fn secret_row(&mut self, name: String, title: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let present = self.secrets.contains(&name) && !self.pending_deletes.contains(&name);
        let replacing = self.open.contains(&format!("replace:{name}"));
        let staged = self.pending_secrets.contains_key(&name);
        if self.pending_deletes.contains(&name) {
            let undo = name.clone();
            return row(
                title,
                "Sera retirée à l'enregistrement.",
                div().flex().items_center().gap(px(8.0)).child(pill("À retirer", c_warning())).child(small_button(SharedString::from(format!("undo-{name}")), "Garder", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pending_deletes.remove(&undo);
                    cx.notify();
                }))),
            );
        }
        if present && !replacing && !staged {
            let (r, d) = (name.clone(), name.clone());
            return row(
                title,
                "Dans le coffre du noyau, jamais réaffichée.",
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(pill("✓ Enregistrée", c_success()))
                    .child(small_button(SharedString::from(format!("rep-{name}")), "Remplacer", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open.insert(format!("replace:{r}"));
                        cx.notify();
                    })))
                    .child(small_button(SharedString::from(format!("clr-{name}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_part(|_| {}, &[], std::slice::from_ref(&d));
                        cx.notify();
                    }))),
            );
        }
        let n = name.clone();
        let commit: Commit = Rc::new(move |this, v| this.set_secret(&n, &v));
        let input = self.input(&format!("secret:{name}"), "", "Coller ici", true, commit, window, cx);
        let cancel = name.clone();
        row(
            title,
            if staged { "Cliquez sur Enregistrer : elle part au coffre du noyau." } else { "Envoyée au coffre du noyau, jamais réaffichée." },
            div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).when(staged, |d| {
                let n = name.clone();
                d.child(small_button(SharedString::from(format!("save-{name}")), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.save_part(|_| {}, std::slice::from_ref(&n), &[]);
                    cx.notify();
                })))
            }).when(replacing, |d| {
                d.child(small_button(SharedString::from(format!("cancel-{name}")), "Annuler", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open.remove(&format!("replace:{cancel}"));
                    this.pending_secrets.remove(&cancel);
                    this.fields.remove(&format!("secret:{cancel}"));
                    cx.notify();
                })))
            }),
        )
    }

    /// Options avancées repliées (divulgation progressive).
    pub(super) fn advanced(&mut self, id: &str, rows: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("adv:{id}");
        let opened = self.open.contains(&key);
        let k = key.clone();
        let head = div()
            .id(SharedString::from(key))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(4.0))
            .text_size(px(12.0))
            .text_color(c_muted())
            .cursor_pointer()
            .hover(|d| d.text_color(c_text()))
            .child(if opened { "▾ Options avancées" } else { "▸ Options avancées" })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.open.remove(&k) {
                    this.open.insert(k.clone());
                }
                cx.notify();
            }));
        div().flex().flex_col().gap(px(6.0)).child(head).when(opened, |d| d.child(group(None, rows, None))).into_any_element()
    }

    pub(super) fn toggle_row(&self, id: &str, title: &str, caption: &str, on: bool, write: fn(&mut Settings, bool), cx: &mut Context<Self>) -> AnyElement {
        row(
            title,
            caption,
            toggle(SharedString::from(id.to_string()), on).aria_label(title.to_string()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| write(s, !on));
                cx.notify();
            })),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn stepper_row(&self, id: &str, title: &str, caption: &str, value: f64, min: f64, max: f64, step: f64, unit: &str, write: fn(&mut Settings, f64), cx: &mut Context<Self>) -> AnyElement {
        let id = id.to_string();
        let minus = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
            let _ = this.edit(|s| write(s, (value - step).max(min)));
            cx.notify();
        });
        let plus = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
            let _ = this.edit(|s| write(s, (value + step).min(max)));
            cx.notify();
        });
        let shown = if value.fract() == 0.0 { format!("{value:.0}") } else { format!("{value:.1}") };
        row(
            title,
            caption,
            div()
                .flex()
                .items_center()
                .h(px(32.0))
                .rounded(px(8.0))
                .bg(c_control())
                .border(px(ds::BORDER))
                .border_color(P.secondary_border)
                .child(step_button(SharedString::from(format!("{id}-m")), "−").on_click(minus))
                .child(div().min_w(px(56.0)).flex().justify_center().text_size(px(13.0)).child(format!("{shown}{unit}")))
                .child(step_button(SharedString::from(format!("{id}-p")), "+").on_click(plus)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn segmented_row(&self, id: &str, title: &str, caption: &str, options: &[(&'static str, &'static str)], selected: &str, write: fn(&mut Settings, &str), cx: &mut Context<Self>) -> AnyElement {
        let seg = div().flex().p(px(2.0)).gap(px(2.0)).rounded(px(9.0)).bg(P.sunken).border(px(ds::BORDER)).border_color(P.line).children(options.iter().map(|(value, label)| {
            let on = *value == selected;
            let v = *value;
            div()
                .id(SharedString::from(format!("{id}-{value}")))
                .px(px(ds::S3))
                .h(px(28.0))
                .flex()
                .items_center()
                .rounded(px(7.0))
                .text_size(px(ds::CAPTION.size))
                .when(on, |d| d.bg(P.secondary_hover).border(px(ds::BORDER)).border_color(P.line_strong).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                .cursor_pointer()
                .child(*label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| write(s, v));
                    cx.notify();
                }))
        }));
        row(title, caption, seg)
    }

    /// Choix parmi une liste construite à la volée (fournisseurs…).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn choice_row(&self, id: &str, title: &str, caption: &str, options: Vec<(String, String)>, selected: &str, write: fn(&mut Settings, String), cx: &mut Context<Self>) -> AnyElement {
        let seg = div().flex().flex_wrap().p(px(2.0)).gap(px(2.0)).rounded(px(7.0)).bg(c_control()).children(options.into_iter().map(|(value, label)| {
            let on = value == selected;
            div()
                .id(SharedString::from(format!("{id}-{value}")))
                .px(px(10.0))
                .h(px(22.0))
                .flex()
                .items_center()
                .rounded(px(5.0))
                .text_size(px(12.0))
                .when(on, |d| d.bg(rgba(0xffffff33)).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let v = value.clone();
                    let _ = this.edit(|s| write(s, v));
                    cx.notify();
                }))
        }));
        row(title, caption, div().max_w(px(330.0)).child(seg))
    }

    /// Ligne d'une connexion : icône, nom, une ligne d'infos ; à droite, statut discret et « Configurer » ou
    /// « Modifier », qui ouvre la fenêtre de réglage de ce service (enregistrée à part).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn connection_card(&mut self, key: &str, glyph: &str, _tint: Rgba, name: &str, purpose: &str, info: Vec<String>, state: (&'static str, Rgba, String), dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let todo = state.0 == "À configurer";
        let sub = info.into_iter().find(|l| !l.is_empty()).unwrap_or_else(|| purpose.to_string());
        let opened = self.dialog.as_ref() == Some(&dialog);
        let d = dialog.clone();
        let open = small_button(SharedString::from(format!("cfg-{key}")), if opened { "Replier" } else if todo { "Configurer" } else { "Modifier" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.dialog.as_ref() == Some(&d) {
                this.close_dialog(false);
            } else {
                if this.dialog.is_some() {
                    this.close_dialog(false);
                }
                this.open_dialog(d.clone());
            }
            cx.notify();
        }));
        let panel = self.inline_panel(dialog, window, cx);
        div()
            .flex()
            .flex_col()
            .child(line(glyph.to_string(), name, &sub, div().flex().items_center().gap(px(12.0)).when(!todo, |d| d.child(status_text(state.0, state.1))).child(open)))
            .when_some(panel, |d, p| d.child(p))
            .into_any_element()
    }
}
