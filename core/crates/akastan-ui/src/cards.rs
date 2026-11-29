//! Intérieur des cartes d'information, choisi par Monsieur sur maquettes : météo en tuiles (« Bento »),
//! calendrier du mois cliquable, mouvements de trésorerie à venir, réponse seule à une question. Le cadre et
//! l'en-tête des cartes ne changent pas (voir `hud_view`). Police du système ; une couleur n'a qu'un sens.

use akastan_core::hud::{CalItem, Movement, Rain, WeatherDay};
use chrono::{Datelike, NaiveDate};
use gpui_kit::{AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString, Styled, div, linear_color_stop, linear_gradient, prelude::*, px, relative, rgba};

use crate::theme;

// — briques —

fn tile() -> gpui_kit::Div {
    div().min_w_0().rounded(px(8.0)).bg(rgba(0xffffff0a)).border(px(1.0)).border_color(rgba(0xffffff12)).p(px(10.0)).flex().flex_col()
}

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
        if i > 0 && (d.len() - i) % 3 == 0 {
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
    let now_tile = tile()
        .flex_1()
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
    let rain_tile = tile().flex_1().child(small("Pluie")).child(match rain {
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
                    .bg(rgba(0xffffff1a))
                    .relative()
                    .child(div().absolute().top_0().bottom_0().left(relative(l)).w(relative((r - l).max(0.04))).rounded(px(3.0)).bg(linear_gradient(90.0, linear_color_stop(rgba(0x5ac8faff), 0.0), linear_color_stop(rgba(0xff9f0aff), 1.0)))),
            )
            .child(div().w(px(28.0)).flex_none().flex().justify_end().text_size(px(13.5)).text_color(theme::text()).child(format!("{}°", d.hi.round())))
    });
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(div().flex().gap(px(8.0)).child(now_tile).child(rain_tile))
        .when(!days.is_empty(), |d| d.child(tile().children(rows)))
        .into_any_element()
}

// — calendrier du mois, cliquable —

/// Vue d'un calendrier : semaine (par défaut), mois ou jour ; décalage depuis la période courante ; jour choisi.
#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Week,
    Month,
    Day,
}

#[derive(Clone, Copy, Default)]
struct CalView {
    mode: Mode,
    offset: i32,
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

const MONTHS: [&str; 12] = ["Janvier", "Février", "Mars", "Avril", "Mai", "Juin", "Juillet", "Août", "Septembre", "Octobre", "Novembre", "Décembre"];
const MONTHS_SHORT: [&str; 12] = ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];
const DAYS: [&str; 7] = ["Lundi", "Mardi", "Mercredi", "Jeudi", "Vendredi", "Samedi", "Dimanche"];
const LETTERS: [&str; 7] = ["L", "M", "M", "J", "V", "S", "D"];
/// Couleurs des rendez-vous, attribuées par titre (le même rendez-vous garde sa couleur).
const DOTS: [u32; 5] = [0x29e0ffff, 0x30d158ff, 0xff9f0aff, 0xbf5af2ff, 0x0a84ffff];

fn dot_color(title: &str) -> Rgba {
    let h = title.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    rgba(DOTS[(h % DOTS.len() as u32) as usize])
}

fn month_start(today: NaiveDate, offset: i32) -> NaiveDate {
    let m0 = today.year() * 12 + today.month0() as i32 + offset;
    NaiveDate::from_ymd_opt(m0.div_euclid(12), m0.rem_euclid(12) as u32 + 1, 1).unwrap_or(today)
}

fn week_start(today: NaiveDate, offset: i32) -> NaiveDate {
    today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64) + chrono::Duration::weeks(offset as i64)
}

fn arrow(id: String, label: &'static str, step: i32) -> AnyElement {
    div()
        .size(px(26.0))
        .rounded(px(7.0))
        .bg(rgba(0xffffff0d))
        .border(px(1.0))
        .border_color(rgba(0xffffff1a))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.0))
        .text_color(theme::text())
        .cursor_pointer()
        .child(label)
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            cal_update(&id, |v| {
                v.offset += step;
                v.day = None;
            });
            cx.stop_propagation();
            window.refresh();
        })
        .into_any_element()
}

/// Petit sélecteur M / S / J (mois, semaine, jour), à côté des flèches.
fn modes(id: &str, current: Mode) -> AnyElement {
    div()
        .flex()
        .p(px(1.0))
        .rounded(px(6.0))
        .bg(rgba(0xffffff0d))
        .border(px(1.0))
        .border_color(rgba(0xffffff1a))
        .children([("M", Mode::Month), ("S", Mode::Week), ("J", Mode::Day)].into_iter().map(|(label, m)| {
            let on = m == current;
            let id = id.to_string();
            div()
                .w(px(20.0))
                .h(px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .text_size(px(11.0))
                .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .text_color(if on { theme::accent_light() } else { theme::muted() })
                .when(on, |d| d.bg(rgba(0x29e0ff26)))
                .child(label)
                .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
                    cal_update(&id, |v| {
                        if v.mode != m {
                            v.mode = m;
                            v.offset = 0;
                        }
                    });
                    cx.stop_propagation();
                    window.refresh();
                })
        }))
        .into_any_element()
}

/// Case d'un jour (semaine ou mois) : numéro, points des rendez-vous ; un clic la choisit.
fn day_cell(id: &str, d: NaiveDate, _evs: usize, colors: Vec<Rgba>, selected: bool, today: bool, letter: Option<&'static str>) -> AnyElement {
    let id = id.to_string();
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .py(px(5.0))
        .rounded(px(7.0))
        .cursor_pointer()
        .when(selected, |c| c.bg(theme::accent()))
        .when(!selected, |c| c.hover(|s| s.bg(rgba(0xffffff14))))
        .when_some(letter, |c, l| c.child(div().text_size(px(11.0)).text_color(if selected { rgba(0x03141aff) } else { theme::faint() }).child(l)))
        .child(
            div()
                .text_size(px(if letter.is_some() { 15.0 } else { 12.5 }))
                .font_weight(if selected || today { FontWeight::BOLD } else { FontWeight::NORMAL })
                .text_color(if selected { rgba(0x03141aff) } else if today { theme::accent_light() } else { theme::text() })
                .child(d.day().to_string()),
        )
        .child(div().h(px(4.0)).mt(px(2.0)).flex().gap(px(2.0)).children(colors.into_iter().take(3).map(|c| div().size(px(4.0)).rounded_full().bg(if selected { rgba(0x03141aff) } else { c }))))
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            cal_update(&id, |v| v.day = Some(d));
            cx.stop_propagation();
            window.refresh();
        })
        .into_any_element()
}

/// Le calendrier : une semaine par défaut ; Mois / Semaine / Jour au choix ; un jour cliqué montre ses rendez-vous.
pub fn calendar(card_id: &str, today: &str, events: &[CalItem]) -> AnyElement {
    let Ok(today) = NaiveDate::parse_from_str(today, "%Y-%m-%d") else { return div().into_any_element() };
    let view = cal_view(card_id);
    let on = |d: NaiveDate| -> Vec<&CalItem> {
        let k = d.format("%Y-%m-%d").to_string();
        let mut v: Vec<&CalItem> = events.iter().filter(|e| e.date == k).collect();
        v.sort_by(|a, b| a.time.cmp(&b.time));
        v
    };
    let colors = |d: NaiveDate| on(d).iter().map(|e| dot_color(&e.title)).collect::<Vec<_>>();
    // période affichée et jour choisi (par défaut : aujourd'hui s'il est dedans, sinon le premier jour)
    let (title, selected, grid): (String, NaiveDate, Option<AnyElement>) = match view.mode {
        Mode::Day => {
            let d = today + chrono::Duration::days(view.offset as i64);
            (format!("{} {} {}", DAYS[d.weekday().num_days_from_monday() as usize], d.day(), MONTHS[d.month0() as usize].to_lowercase()), d, None)
        }
        Mode::Week => {
            let first = week_start(today, view.offset);
            let last = first + chrono::Duration::days(6);
            let sel = view.day.unwrap_or(if view.offset == 0 { today } else { first });
            let row = div().flex().gap(px(3.0)).children((0..7).map(|i| {
                let d = first + chrono::Duration::days(i);
                day_cell(card_id, d, on(d).len(), colors(d), d == sel, d == today, Some(LETTERS[i as usize]))
            }));
            let title = if first.month() == last.month() {
                format!("{} – {} {}", first.day(), last.day(), MONTHS_SHORT[last.month0() as usize])
            } else {
                format!("{} {} – {} {}", first.day(), MONTHS_SHORT[first.month0() as usize], last.day(), MONTHS_SHORT[last.month0() as usize])
            };
            (title, sel, Some(row.into_any_element()))
        }
        Mode::Month => {
            let first = month_start(today, view.offset);
            let sel = view.day.unwrap_or(if view.offset == 0 { today } else { first });
            let days_in = (month_start(today, view.offset + 1) - first).num_days();
            let lead = first.weekday().num_days_from_monday() as i64;
            let mut cells: Vec<AnyElement> = (0..lead).map(|_| div().flex_1().into_any_element()).collect();
            for n in 0..days_in {
                let d = first + chrono::Duration::days(n);
                cells.push(day_cell(card_id, d, on(d).len(), colors(d), d == sel, d == today, None));
            }
            let mut rows: Vec<AnyElement> = vec![div().flex().gap(px(3.0)).children(LETTERS.iter().map(|l| div().flex_1().flex().justify_center().child(small(*l)))).into_any_element()];
            let mut it = cells.into_iter().peekable();
            while it.peek().is_some() {
                let row: Vec<AnyElement> = it.by_ref().take(7).collect();
                let pad = 7 - row.len();
                rows.push(div().flex().gap(px(3.0)).children(row).children((0..pad).map(|_| div().flex_1())).into_any_element());
            }
            (format!("{} {}", MONTHS[first.month0() as usize], first.year()), sel, Some(div().flex().flex_col().gap(px(2.0)).children(rows).into_any_element()))
        }
    };
    let day_events = on(selected);
    let label = format!("{}{} {} {}", if selected == today { "AUJOURD'HUI · " } else { "" }, DAYS[selected.weekday().num_days_from_monday() as usize].to_uppercase(), selected.day(), MONTHS[selected.month0() as usize].to_uppercase());
    let list = day_events.iter().map(|e| {
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(7.0))
            .child(div().w(px(3.0)).h(px(28.0)).rounded(px(2.0)).bg(dot_color(&e.title)))
            .child(div().w(px(46.0)).flex_none().text_size(px(13.5)).text_color(theme::muted()).child(if e.time.is_empty() { "journée".to_string() } else { e.time.clone() }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().text_size(px(13.5)).text_color(theme::text()).child(e.title.clone()))
                    .when(!e.place.is_empty(), |d| d.child(div().truncate().child(small(e.place.clone())))),
            )
    });
    let id = card_id.to_string();
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(text(15.0, FontWeight::SEMIBOLD, theme::text(), title))
                .child(div().flex().items_center().gap(px(6.0)).child(modes(card_id, view.mode)).child(arrow(id.clone(), "‹", -1)).child(arrow(id, "›", 1))),
        )
        .children(grid)
        .child(
            div()
                .when(view.mode != Mode::Day, |d| d.pt(px(10.0)).border_t(px(1.0)).border_color(rgba(0xffffff12)))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .when(view.mode != Mode::Day, |d| d.child(small(label)))
                .when(day_events.is_empty(), |d| d.child(div().py(px(6.0)).child(small("Rien de prévu"))))
                .children(list),
        )
        .into_any_element()
}

// — trésorerie : mouvements à venir —

/// Le solde aujourd'hui et à l'échéance, puis les prochains mouvements en barres (rouge : sortie, vert : entrée).
pub fn movements(balance: f64, projected: f64, until: &str, threshold: Option<f64>, items: &[Movement]) -> AnyElement {
    let max = items.iter().map(|m| m.amount.abs()).fold(1.0, f64::max);
    let below = threshold.is_some_and(|t| projected < t);
    let rows = items.iter().map(|m| {
        let out = m.amount < 0.0;
        let color = if out { rgba(0xff6b6bff) } else { theme::ok() };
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
                .child(div().flex().flex_col().items_end().child(small(if until.is_empty() { "Après".to_string() } else { until.to_string() })).child(text(20.0, FontWeight::SEMIBOLD, if below { rgba(0xff6b6bff) } else { theme::text() }, fmt_amount(projected)))),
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
        .bg(if on { rgba(0x29e0ffaa) } else { rgba(0xffffff22) })
        .child(div().absolute().top(px(2.0)).left(px(if on { 18.0 } else { 2.0 })).size(px(18.0)).rounded_full().bg(if on { rgba(0xffffffff) } else { rgba(0xcfd6e0ff) }))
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
            .border_color(rgba(0xffffff0d))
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
            .child(div().w(px(70.0)).flex_none().flex().justify_center().px(px(6.0)).py(px(2.0)).rounded_full().bg(rgba(0xffffff12)).text_size(px(13.0)).text_color(theme::muted()).child(if r.when.is_empty() { r.time.clone() } else { format!("{} {}", r.when, r.time) }))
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
            d.child(div().mt(px(4.0)).flex().child(div().px(px(8.0)).py(px(3.0)).rounded_full().border(px(1.0)).border_color(rgba(0xffffff1f)).bg(rgba(0xffffff0d)).text_size(px(12.0)).text_color(theme::muted()).child(format!("◎ {source}"))))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_navigation_and_amounts() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
        assert_eq!(month_start(d, 0), NaiveDate::from_ymd_opt(2026, 11, 1).unwrap());
        assert_eq!(month_start(d, 2), NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        assert_eq!(month_start(d, -11), NaiveDate::from_ymd_opt(2025, 12, 1).unwrap());
        assert_eq!(week_start(d, 0), NaiveDate::from_ymd_opt(2026, 11, 23).unwrap(), "le lundi de la semaine");
        assert_eq!(week_start(d, 1), NaiveDate::from_ymd_opt(2026, 11, 30).unwrap());
        assert_eq!(fmt_amount(-1240.4), "−1\u{202f}240 €");
        assert_eq!(dot_color("Dentiste"), dot_color("Dentiste"));
    }
}
