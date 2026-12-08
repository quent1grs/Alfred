//! Intérieur des cartes d'information, choisi par Monsieur sur maquettes : météo en tuiles (« Bento »),
//! calendrier du mois cliquable, mouvements de trésorerie à venir, réponse seule à une question. Le cadre et
//! l'en-tête des cartes ne changent pas (voir `hud_view`). Police du système ; une couleur n'a qu'un sens.

use akastan_core::hud::{CalItem, Movement, Rain, WeatherDay};
use chrono::{Datelike, NaiveDate, Timelike};
use gpui_kit::{AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString, Styled, div, linear_color_stop, linear_gradient, prelude::*, px, relative, rgba};

use crate::theme;

// — briques —

fn small(t: impl Into<SharedString>) -> gpui_kit::Div {
    div().text_size(px(11.5)).line_height(px(15.0)).text_color(theme::faint()).child(t.into())
}

fn text(size: f32, weight: FontWeight, color: Rgba, t: impl Into<SharedString>) -> gpui_kit::Div {
    div().text_size(px(size)).line_height(px(size * 1.25)).font_weight(weight).text_color(color).child(t.into())
}

fn fmt_amount(v: f64) -> String {
    let n = v.abs().round() as i64;
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    format!("{}{out} €", if v < 0.0 { "−" } else { "" })
}

fn icon_color(icon: &str) -> Rgba {
    match icon {
        "☀︎" | "☀" => rgba(0xffd60aff),
        "☂︎" | "☂" | "🌧" => rgba(0x5ac8faff),
        "❄︎" | "❄" => rgba(0xe5f4ffff),
        "⚡︎" | "⚡" => rgba(0xff9f0aff),
        _ => theme::text(),
    }
}

// — météo en tuiles —

/// Maintenant (température, picto, ciel) · pluie à venir · jours suivants avec l'écart de température en barres.
pub fn weather(now: Option<f64>, condition: &str, icon: &str, rain: Option<&Rain>, days: &[WeatherDay]) -> AnyElement {
    // blocs séparés par l'espace et la typographie, sans cadre
    let now_tile = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(small("Maintenant"))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(text(44.0, FontWeight::LIGHT, theme::text(), now.map(|t| format!("{}°", t.round())).unwrap_or_else(|| "—".into())))
                .child(text(26.0, FontWeight::NORMAL, icon_color(icon), icon.to_string())),
        )
        .child(text(12.5, FontWeight::NORMAL, theme::muted(), condition.to_string()));
    let rain_tile = div().flex_1().min_w_0().flex().flex_col().child(small("Pluie")).child(match rain {
        Some(r) => div()
            .flex()
            .flex_col()
            .child(text(24.0, FontWeight::SEMIBOLD, theme::text(), r.at.clone()))
            .child(small(if r.mm > 0.0 { format!("{} % · {} mm", r.pct, format!("{:.1}", r.mm).replace('.', ",")) } else { format!("{} %", r.pct) })),
        None => div().flex().flex_col().child(text(20.0, FontWeight::SEMIBOLD, theme::text(), "Aucune")).child(small("pas de pluie prévue")),
    });
    let (lo, hi) = days.iter().fold((f64::MAX, f64::MIN), |(a, b), d| (a.min(d.lo), b.max(d.hi)));
    let span = (hi - lo).max(1.0);
    let rows = days.iter().map(|d| {
        let (l, r) = (((d.lo - lo) / span) as f32, ((d.hi - lo) / span) as f32);
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .py(px(3.0))
            .child(div().w(px(36.0)).flex_none().text_size(px(13.5)).text_color(theme::text()).child(d.label.clone()))
            .child(div().w(px(20.0)).flex_none().text_size(px(13.5)).text_color(icon_color(&d.icon)).child(d.icon.clone()))
            .child(div().w(px(28.0)).flex_none().flex().justify_end().text_size(px(13.5)).text_color(theme::faint()).child(format!("{}°", d.lo.round())))
            .child(
                div()
                    .flex_1()
                    .h(px(5.0))
                    .rounded(px(3.0))
                    .bg(theme::ink(0.102))
                    .relative()
                    .child(div().absolute().top_0().bottom_0().left(relative(l)).w(relative((r - l).max(0.04))).rounded(px(3.0)).bg(linear_gradient(90.0, linear_color_stop(rgba(0x5ac8faff), 0.0), linear_color_stop(rgba(0xff9f0aff), 1.0)))),
            )
            .child(div().w(px(28.0)).flex_none().flex().justify_end().text_size(px(13.5)).text_color(theme::text()).child(format!("{}°", d.hi.round())))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(div().flex().gap(px(20.0)).child(now_tile).child(rain_tile))
        .when(!days.is_empty(), |d| d.child(div().flex().flex_col().children(rows)))
        .into_any_element()
}

// — agenda de la semaine, cliquable —

/// Jour choisi dans l'agenda (par défaut : aujourd'hui).
#[derive(Clone, Copy, Default)]
struct CalView {
    day: Option<NaiveDate>,
}

static CAL_VIEWS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, CalView>>> = std::sync::LazyLock::new(Default::default);

fn cal_view(id: &str) -> CalView {
    CAL_VIEWS.lock().unwrap().get(id).copied().unwrap_or_default()
}

fn cal_update(id: &str, f: impl FnOnce(&mut CalView)) {
    let mut g = CAL_VIEWS.lock().unwrap();
    if g.len() > 50 {
        g.clear();
    }
    f(g.entry(id.to_string()).or_default());
}

const MONTHS_SHORT: [&str; 12] = ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];
const DAYS: [&str; 7] = ["Lundi", "Mardi", "Mercredi", "Jeudi", "Vendredi", "Samedi", "Dimanche"];
const LETTERS: [&str; 7] = ["L", "M", "M", "J", "V", "S", "D"];

fn week_start(today: NaiveDate, offset: i32) -> NaiveDate {
    today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64) + chrono::Duration::weeks(offset as i64)
}

/// Case d'un jour de la semaine : lettre au-dessus (gris léger), chiffre ; le jour choisi est cerclé finement ; un
/// seul petit point de la couleur d'ambiance s'il y a des rendez-vous. Un clic choisit le jour.
fn day_cell(id: &str, d: NaiveDate, evs: usize, _colors: Vec<Rgba>, selected: bool, today: bool, letter: Option<&'static str>) -> AnyElement {
    let id = id.to_string();
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.0))
        .cursor_pointer()
        .when_some(letter, |c, l| c.child(div().text_size(px(11.0)).text_color(theme::ink(0.349)).child(l)))
        .child(
            div()
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .when(selected, |c| c.border(px(1.0)).border_color(theme::ink(0.702)).bg(theme::ink(0.059)))
                .when(!selected, |c| c.hover(|s| s.bg(theme::ink(0.051))))
                .text_size(px(13.5))
                .font_weight(if selected || today { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .text_color(if selected { theme::ink(1.000) } else if today { theme::accent_light() } else { theme::muted() })
                .child(d.day().to_string()),
        )
        .child(div().size(px(4.0)).rounded_full().when(evs > 0, |c| c.bg(theme::accent())))
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            cal_update(&id, |v| v.day = Some(d));
            cx.stop_propagation();
            window.refresh();
        })
        .into_any_element()
}

pub fn calendar(card_id: &str, today: &str, events: &[CalItem]) -> AnyElement {
    let Ok(today) = NaiveDate::parse_from_str(today, "%Y-%m-%d") else { return div().into_any_element() };
    let view = cal_view(card_id);
    let on = |d: NaiveDate| -> Vec<&CalItem> {
        let k = d.format("%Y-%m-%d").to_string();
        let mut v: Vec<&CalItem> = events.iter().filter(|e| e.date == k).collect();
        v.sort_by(|a, b| a.time.cmp(&b.time));
        v
    };
    // la semaine en cours ; un clic sur un jour le choisit
    let first = week_start(today, 0);
    let selected = view.day.filter(|d| (*d - first).num_days() >= 0 && (*d - first).num_days() < 7).unwrap_or(today);
    let week = div().flex().gap(px(2.0)).children((0..7).map(|i| {
        let d = first + chrono::Duration::days(i);
        day_cell(card_id, d, on(d).len(), Vec::new(), d == selected, d == today, Some(LETTERS[i as usize]))
    }));
    let day_events = on(selected);
    let n = day_events.len();
    let title = format!("{} {} {}", DAYS[selected.weekday().num_days_from_monday() as usize], selected.day(), MONTHS_SHORT[selected.month0() as usize]);
    let count = match n {
        0 => "Rien de prévu".to_string(),
        1 => "1 événement".to_string(),
        n => format!("{n} événements"),
    };
    // passé / prochain : seulement pour aujourd'hui, à l'heure locale
    let now = chrono::Local::now();
    let is_today = selected == today && now.date_naive() == today;
    let minutes = |t: &str| -> Option<i64> {
        let (h, m) = t.split_once(':')?;
        Some(h.trim().parse::<i64>().ok()? * 60 + m.trim().parse::<i64>().ok()?)
    };
    let now_min = (now.hour() * 60 + now.minute()) as i64;
    let next = if is_today { day_events.iter().position(|e| minutes(&e.time).is_some_and(|m| m >= now_min)) } else { None };
    let tnum = gpui_kit::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
    let list = day_events.iter().enumerate().map(|(i, e)| {
        let at = minutes(&e.time);
        let past = is_today && at.is_some_and(|m| m < now_min);
        let is_next = next == Some(i);
        let delay = at.filter(|_| is_next).map(|m| {
            let d = m - now_min;
            if d < 60 { format!("Dans {d} min") } else if d % 60 == 0 || d >= 180 { format!("Dans {}h", (d + 30) / 60) } else { format!("Dans {}h{:02}", d / 60, d % 60) }
        });
        div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .px(px(12.0))
            .py(px(if is_next { 10.0 } else { 7.0 }))
            .rounded(px(10.0))
            .when(is_next, |d| d.bg(theme::ink(0.059)))
            .when(past, |d| d.opacity(0.45))
            .child(
                div()
                    .w(px(40.0))
                    .flex_none()
                    .font_features(tnum.clone())
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::muted())
                    .child(if e.time.is_empty() { "Jour".to_string() } else { e.time.clone() }),
            )
            .child(div().w(px(2.0)).h(px(24.0)).flex_none().rounded(px(1.0)).bg(if is_next { theme::accent() } else { theme::ink(0.200) }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().text_size(px(13.5)).line_height(px(18.0)).font_weight(FontWeight::MEDIUM).text_color(theme::text()).child(e.title.clone()))
                    .when(!e.place.is_empty(), |d| d.child(div().truncate().text_size(px(12.0)).line_height(px(16.0)).text_color(theme::faint()).child(e.place.clone()))),
            )
            .when_some(delay, |d, t| {
                d.child(div().flex_none().px(px(8.0)).py(px(2.0)).rounded_full().bg(theme::alpha(theme::accent(), 0.16)).text_size(px(11.5)).font_weight(FontWeight::MEDIUM).text_color(theme::accent_light()).child(t))
            })
    });
    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        // une seule ligne d'en-tête : le jour, et le nombre d'événements
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .child(text(15.0, FontWeight::SEMIBOLD, theme::ink(1.000), title))
                .child(div().text_size(px(12.0)).text_color(theme::faint()).child(count)),
        )
        .child(week)
        .child(div().flex().flex_col().gap(px(2.0)).children(list))
        .into_any_element()
}

// — trésorerie : mouvements à venir —

/// Le solde aujourd'hui et à l'échéance, puis les prochains mouvements en barres (rouge : sortie, vert : entrée).
pub fn movements(balance: f64, projected: f64, until: &str, threshold: Option<f64>, items: &[Movement]) -> AnyElement {
    let max = items.iter().map(|m| m.amount.abs()).fold(1.0, f64::max);
    let below = threshold.is_some_and(|t| projected < t);
    let rows = items.iter().map(|m| {
        let out = m.amount < 0.0;
        let color = if out { rgba(0xe5484dff) } else { theme::ok() };
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(44.0)).flex_none().child(small(m.date.clone())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(div().truncate().text_size(px(13.5)).text_color(theme::text()).child(m.label.clone()))
                    .child(div().h(px(6.0)).w(relative(((m.amount.abs() / max) as f32).max(0.04))).rounded(px(3.0)).bg(color)),
            )
            .child(div().w(px(84.0)).flex_none().flex().justify_end().text_size(px(13.5)).font_weight(FontWeight::MEDIUM).text_color(color).child(format!("{}{}", if out { "" } else { "+" }, fmt_amount(m.amount))))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .justify_between()
                .items_end()
                .child(div().flex().flex_col().child(small("Aujourd'hui")).child(text(20.0, FontWeight::SEMIBOLD, theme::text(), fmt_amount(balance))))
                .child(div().flex().flex_col().items_end().child(small(if until.is_empty() { "Après".to_string() } else { until.to_string() })).child(text(20.0, FontWeight::SEMIBOLD, if below { rgba(0xe5484dff) } else { theme::text() }, fmt_amount(projected)))),
        )
        .when(items.is_empty(), |d| d.child(small("Aucun mouvement prévu")))
        .children(rows)
        .when_some(threshold, |d, t| d.child(small(format!("Seuil {}{}", fmt_amount(t), if below { " · dépassé" } else { "" }))))
        .into_any_element()
}

// — alarmes et rappels, façon Réveil —

thread_local! {
    /// Vers le noyau : les interrupteurs des alarmes (posé à chaque rendu du HUD).
    static EVENTS: std::cell::RefCell<Option<tokio::sync::mpsc::UnboundedSender<akastan_core::hud::HudEvent>>> = const { std::cell::RefCell::new(None) };
    /// État montré tout de suite après un clic, en attendant la carte à jour du noyau.
    static PENDING: std::cell::RefCell<std::collections::HashMap<String, bool>> = std::cell::RefCell::new(Default::default());
}

pub fn set_events(tx: Option<tokio::sync::mpsc::UnboundedSender<akastan_core::hud::HudEvent>>) {
    EVENTS.with(|e| *e.borrow_mut() = tx);
}

fn switch(card_id: &str, id: &str, on: bool) -> AnyElement {
    let (card, id) = (card_id.to_string(), id.to_string());
    div()
        .w(px(38.0))
        .h(px(22.0))
        .flex_none()
        .rounded_full()
        .relative()
        .cursor_pointer()
        .bg(if on { theme::accent() } else { theme::ink(0.133) })
        .child(div().absolute().top(px(2.0)).left(px(if on { 18.0 } else { 2.0 })).size(px(18.0)).rounded_full().bg(rgba(0xffffffff)))
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            PENDING.with(|p| p.borrow_mut().insert(id.clone(), !on));
            EVENTS.with(|e| {
                if let Some(tx) = e.borrow().as_ref() {
                    let _ = tx.send(akastan_core::hud::HudEvent::Action {
                        surface: card.clone(),
                        component: id.clone(),
                        name: "akastan.alarme.activer".into(),
                        context: serde_json::json!({"id": id, "actif": !on}),
                    });
                }
            });
            cx.stop_propagation();
            window.refresh();
        })
        .into_any_element()
}

/// Les alarmes en grandes heures (jours de répétition, interrupteur), puis les rappels en lignes.
pub fn alarms(card_id: &str, items: &[akastan_core::hud::AlarmItem]) -> AnyElement {
    let (alarms, reminders): (Vec<_>, Vec<_>) = items.iter().partition(|a| a.alarm);
    let rows = alarms.iter().map(|a| {
        // l'état cliqué s'affiche aussitôt ; la carte du noyau le confirme ensuite
        let on = PENDING.with(|p| {
            let mut p = p.borrow_mut();
            match p.get(&a.id).copied() {
                Some(v) if v == a.active => {
                    p.remove(&a.id);
                    v
                }
                Some(v) => v,
                None => a.active,
            }
        });
        let dim = |c: Rgba| if on { c } else { theme::alpha(c, 0.4) };
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .py(px(8.0))
            .border_b(px(1.0))
            .border_color(theme::ink(0.051))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(div().flex().items_end().gap(px(8.0)).child(text(38.0, FontWeight::LIGHT, dim(theme::text()), a.time.clone())).when(!a.when.is_empty(), |d| d.child(div().pb(px(5.0)).child(small(a.when.clone())))))
                    .child(if a.daily {
                        div().flex().gap(px(3.0)).mt(px(3.0)).children(LETTERS.iter().map(|l| div().w(px(14.0)).flex().justify_center().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(dim(theme::accent_light())).child(*l)))
                    } else {
                        div().mt(px(3.0)).child(small(if a.when.is_empty() { "aujourd'hui, une fois" } else { "une fois" }))
                    }),
            )
            .when(!a.label.is_empty(), |d| d.child(div().max_w(px(110.0)).truncate().child(small(a.label.clone()))))
            .child(switch(card_id, &a.id, on))
    });
    let rems = reminders.iter().map(|r| {
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .py(px(5.0))
            .child(div().w(px(70.0)).flex_none().flex().justify_center().px(px(6.0)).py(px(2.0)).rounded_full().bg(theme::ink(0.071)).text_size(px(13.0)).text_color(theme::muted()).child(if r.when.is_empty() { r.time.clone() } else { format!("{} {}", r.when, r.time) }))
            .child(div().flex_1().min_w_0().truncate().text_size(px(15.0)).text_color(theme::text()).child(r.label.clone()))
    });
    div()
        .flex()
        .flex_col()
        .children(rows)
        .when(!reminders.is_empty(), |d| d.child(div().mt(px(12.0)).mb(px(2.0)).child(small("RAPPELS"))))
        .children(rems)
        .into_any_element()
}

// — réponse seule —

/// La réponse en grand, un détail, la source en petit.
pub fn answer(answer: &str, detail: &str, source: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(text(24.0, FontWeight::SEMIBOLD, theme::text(), answer.to_string()))
        .when(!detail.is_empty(), |d| d.child(text(14.0, FontWeight::NORMAL, theme::muted(), detail.to_string())))
        .when(!source.is_empty(), |d| {
            d.child(div().mt(px(4.0)).flex().child(div().px(px(8.0)).py(px(3.0)).rounded_full().border(px(1.0)).border_color(theme::ink(0.122)).bg(theme::ink(0.051)).text_size(px(12.0)).text_color(theme::muted()).child(format!("◎ {source}"))))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn week_and_amounts() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
        assert_eq!(week_start(d, 0), NaiveDate::from_ymd_opt(2026, 11, 23).unwrap(), "le lundi de la semaine");
        assert_eq!(week_start(d, 1), NaiveDate::from_ymd_opt(2026, 11, 30).unwrap());
        assert_eq!(fmt_amount(-1240.4), "−1\u{202f}240 €");
    }
}

/// « Pas pertinent » au pied d'une carte d'alerte : discret, sans bordure ; Alfred retient la leçon (règle
/// personnelle du Vigile) et retire la carte.
pub fn not_relevant(card_id: &str) -> AnyElement {
    let card = card_id.to_string();
    div()
        .id(SharedString::from(format!("pas-pertinent-{card_id}")))
        .flex()
        .justify_end()
        .child(
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .text_size(px(12.0))
                .text_color(theme::faint())
                .cursor_pointer()
                .hover(|s| s.bg(theme::inset()).text_color(theme::muted()))
                .child("Pas pertinent"),
        )
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            EVENTS.with(|e| {
                if let Some(tx) = e.borrow().as_ref() {
                    let _ = tx.send(akastan_core::hud::HudEvent::Action {
                        surface: card.clone(),
                        component: "pas-pertinent".into(),
                        name: "akastan.alerte.pas_pertinent".into(),
                        context: serde_json::json!({"carte": card}),
                    });
                }
            });
            cx.stop_propagation();
            window.refresh();
        })
        .into_any_element()
}
