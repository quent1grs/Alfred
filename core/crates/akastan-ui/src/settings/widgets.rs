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
        .py(px(10.0))
        .child(div().size(px(9.0)).rounded_full().bg(color))
        .child(div().flex_1().flex().flex_col().gap(px(2.0)).child(div().text_size(px(13.0)).child(name.to_string())).child(div().text_size(px(11.0)).text_color(c_muted()).child(caption)))
        .child(div().text_size(px(12.0)).text_color(c_muted()).child(latency.map(|l| format!("{l} ms")).unwrap_or_default()))
        .into_any_element()
}

/// Bloc d'attente (données en route depuis le noyau).
pub(super) fn loading(text: &str) -> AnyElement {
    group(None, vec![div().py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child(text.to_string()).into_any_element()], None)
}

thread_local! {
    /// Vrai pendant le rendu du tiroir inspecteur (368 px) : les champs s'y empilent sous leur titre.
    static STACKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Empile les champs de formulaire tant qu'il vit (rendu du tiroir inspecteur).
pub(super) struct StackGuard;

impl StackGuard {
    pub(super) fn new() -> Self {
        STACKED.with(|c| c.set(true));
        StackGuard
    }
}

impl Drop for StackGuard {
    fn drop(&mut self) {
        STACKED.with(|c| c.set(false));
    }
}

fn stacked() -> bool {
    STACKED.with(|c| c.get())
}

fn row_label(title: &str, caption: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(div().text_size(px(ds::BODY.size)).line_height(px(ds::BODY.line)).child(title.to_string()))
        .when(!caption.is_empty(), |d| d.child(div().text_size(px(ds::CAPTION.size)).line_height(px(ds::CAPTION.line)).text_color(c_muted()).child(caption.to_string())))
}

pub(super) fn row(title: &str, caption: &str, control: impl IntoElement) -> AnyElement {
    // le titre garde 140 px au moins ; faute de place, le contrôle passe à la ligne au lieu d'écraser le texte
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(ds::S4))
        .gap_y(px(8.0))
        .min_h(px(48.0))
        .py(px(ds::S3))
        .child(row_label(title, caption).flex_1().min_w(px(140.0)))
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// Ligne à champ texte : le champ s'adapte (jusqu'à `max` px) ; dans l'inspecteur, titre au-dessus et champ en pleine largeur.
pub(super) fn field_row(title: &str, caption: &str, max: f32, field: impl IntoElement) -> AnyElement {
    if stacked() {
        return div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .py(px(ds::S3))
            .child(row_label(title, caption))
            .child(div().w_full().child(field))
            .into_any_element();
    }
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(ds::S4))
        .min_h(px(48.0))
        .py(px(ds::S3))
        .child(row_label(title, caption).flex_1().min_w(px(140.0)))
        .child(div().flex_1().min_w(px(120.0)).max_w(px(max)).child(field))
        .into_any_element()
}

pub(super) fn group(title: Option<&str>, rows: Vec<AnyElement>, footer: Option<&str>) -> AnyElement {
    // encadré façon Linear / réglages de macOS : un titre au-dessus, les lignes dans une surface unie, filets internes
    let last = rows.len().saturating_sub(1);
    div()
        .flex()
        .flex_col()
        .when_some(title, |d, t| d.child(div().pb(px(ds::S2)).px(px(2.0)).text_size(px(ds::CAPTION.size)).font_weight(FontWeight::SEMIBOLD).text_color(c_muted()).child(t.to_string())))
        .when(!rows.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .bg(c_group())
                    .border(px(ds::HAIRLINE))
                    .border_color(c_group_border())
                    .rounded(px(10.0))
                    .children(rows.into_iter().enumerate().map(move |(i, r)| div().px(px(16.0)).py(px(2.0)).when(i < last, |d| d.border_b(px(ds::HAIRLINE)).border_color(c_inner_sep())).child(r))),
            )
        })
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
        .rounded(px(7.0))
        .border(px(ds::BORDER))
        .text_size(px(ds::CAPTION.size))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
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

/// Barre de progression fine (4 px) remplie d'indigo, pourcentage en chiffres tabulaires à droite.
pub(super) fn progress_bar(frac: f32) -> AnyElement {
    let f = frac.clamp(0.0, 1.0);
    div()
        .w(px(200.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(div().flex_1().h(px(4.0)).rounded_full().bg(rgba(0xffffff1a)).child(div().h_full().w(gpui_kit::relative(f)).rounded_full().bg(c_accent())))
        .child(div().w(px(36.0)).flex().justify_end().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(format!("{} %", (f * 100.0).round() as u32)))
        .into_any_element()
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
        field_row(title, caption, 260.0, input)
    }

    /// Liste saisie en une ligne, séparée par des virgules.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn list_row(&mut self, key: &str, title: &str, caption: &str, value: &[String], write: fn(&mut Settings, Vec<String>), window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let commit: Commit = Rc::new(move |this, v| this.edit(|s| write(s, v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())));
        let input = self.input(key, &value.join(", "), "Séparés par des virgules", false, commit, window, cx);
        field_row(title, caption, 260.0, input)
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

    /// Choix parmi une liste construite à la volée (fournisseurs…) : menu déroulant fermé sur une ligne.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn choice_row(&self, id: &str, title: &str, caption: &str, options: Vec<(String, String)>, selected: &str, write: fn(&mut Settings, String), cx: &mut Context<Self>) -> AnyElement {
        let pick: Pick = Rc::new(move |this, v| {
            let _ = this.edit(|s| write(s, v));
        });
        row(title, caption, self.dropdown(id, 220.0, options, selected, pick, cx))
    }

    /// Menu déroulant : bouton fermé (« Claude (abonnement) ▾ »), liste défilante de 280 px au plus, refermée au
    /// choix ou au clic à côté. Un seul ouvert à la fois (clé `menu:<id>` dans `open`).
    pub(super) fn dropdown(&self, id: &str, width: f32, options: Vec<(String, String)>, selected: &str, pick: Pick, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("menu:{id}");
        let opened = self.open.contains(&key);
        let shown = options.iter().find(|(v, _)| v == selected).map(|(_, l)| l.clone()).unwrap_or_else(|| if selected.is_empty() { "Aucun".into() } else { selected.to_string() });
        let k = key.clone();
        let button = div()
            .id(SharedString::from(format!("dd-{id}")))
            .h(px(32.0))
            .w(px(width))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(7.0))
            .border(px(1.0))
            .border_color(P.secondary_border)
            .bg(P.secondary_fill)
            .cursor_pointer()
            .hover(|s| s.bg(P.secondary_hover))
            .child(div().flex_1().min_w_0().truncate().text_size(px(ds::CAPTION.size)).text_color(P.secondary_text).child(shown))
            .child(div().text_size(px(10.0)).text_color(c_muted()).child("▾"))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let was = this.open.contains(&k);
                this.open.retain(|o| !o.starts_with("menu:"));
                if !was {
                    this.open.insert(k.clone());
                }
                cx.notify();
            }));
        let menu = opened.then(|| {
            let sel = selected.to_string();
            let items = options.into_iter().enumerate().map(|(n, (value, label))| {
                let on = value == sel;
                let (pick, k) = (pick.clone(), key.clone());
                div()
                    .id(SharedString::from(format!("{id}-opt-{n}")))
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(6.0))
                    .text_size(px(ds::CAPTION.size))
                    .when(on, |d| d.bg(P.accent_soft).font_weight(FontWeight::MEDIUM))
                    .when(!on, |d| d.hover(|s| s.bg(P.secondary_hover)))
                    .cursor_pointer()
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(on, |d| d.child(div().text_size(px(11.0)).text_color(c_accent()).child("✓")))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pick(this, value.clone());
                        this.open.remove(&k);
                        cx.notify();
                    }))
            });
            let k = key.clone();
            gpui_kit::deferred(
                gpui_kit::anchored().snap_to_window_with_margin(px(8.0)).child(
                    div()
                        .id(SharedString::from(format!("{id}-menu")))
                        .occlude()
                        .mt(px(4.0))
                        .w(px(width.max(240.0)))
                        .max_h(px(280.0))
                        .overflow_y_scroll()
                        .p(px(4.0))
                        .rounded(px(8.0))
                        .bg(c_card())
                        .border(px(1.0))
                        .border_color(rgba(0xffffff1f))
                        .shadow_lg()
                        .on_mouse_down_out(cx.listener(move |this, _: &gpui_kit::MouseDownEvent, _, cx| {
                            this.open.remove(&k);
                            cx.notify();
                        }))
                        .children(items),
                ),
            )
            .with_priority(1)
        });
        div().flex().flex_col().child(button).children(menu).into_any_element()
    }

    /// Pastille supprimable (« 1Password × »).
    pub(super) fn removable_chip(&self, id: String, label: &str, remove: impl Fn(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        div()
            .h(px(26.0))
            .pl(px(10.0))
            .pr(px(4.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .rounded(px(6.0))
            .bg(P.secondary_fill)
            .border(px(1.0))
            .border_color(P.secondary_border)
            .text_size(px(ds::CAPTION.size))
            .child(label.to_string())
            .child(
                div()
                    .id(SharedString::from(id))
                    .size(px(18.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .text_color(c_muted())
                    .hover(|s| s.bg(P.secondary_hover).text_color(c_text()))
                    .cursor_pointer()
                    .child("×")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        remove(this, cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// Liste en pastilles avec « + Ajouter » (champ qui s'ouvre sous la ligne). Enregistrée aussitôt.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn chips_row(&mut self, key: &str, title: &str, caption: &str, values: &[String], write: fn(&mut Settings, Vec<String>), window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let adding = self.open.contains(&format!("add:{key}"));
        let chips: Vec<AnyElement> = values
            .iter()
            .map(|v| {
                let (all, gone) = (values.to_vec(), v.clone());
                self.removable_chip(format!("{key}-x-{v}"), v, move |this, _| {
                    let list = all.iter().filter(|x| **x != gone).cloned().collect();
                    let _ = this.edit(|s| write(s, list));
                }, cx)
            })
            .collect();
        let k = key.to_string();
        let add = small_button(SharedString::from(format!("{key}-add")), if adding { "Fermer" } else { "+ Ajouter" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let o = format!("add:{k}");
            if !this.open.remove(&o) {
                this.open.insert(o);
            }
            this.fields.remove(&format!("{k}-new"));
            this.admin_draft.remove(&format!("{k}-new"));
            cx.notify();
        }));
        let mut body = div().flex().flex_col().child(row(title, caption, add)).child(
            div().pb(px(12.0)).flex().flex_wrap().gap(px(6.0)).when(values.is_empty(), |d| d.child(div().text_size(px(ds::CAPTION.size)).text_color(c_faint()).child("Aucune."))).children(chips),
        );
        if adding {
            let fk = format!("{key}-new");
            let field = self.admin_input(&fk, "", "Nom", false, window, cx);
            let (k, list) = (key.to_string(), values.to_vec());
            let ok = small_button(SharedString::from(format!("{key}-ok")), "Ajouter", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let fk = format!("{k}-new");
                let typed = this.admin_draft.remove(&fk).unwrap_or_default();
                let mut l = list.clone();
                for t in typed.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                    if !l.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                        l.push(t.to_string());
                    }
                }
                let _ = this.edit(|s| write(s, l));
                this.fields.remove(&fk);
                this.open.remove(&format!("add:{k}"));
                cx.notify();
            }));
            body = body.child(div().pb(px(12.0)).flex().items_center().gap(px(8.0)).child(field).child(ok));
        }
        body.into_any_element()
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
