//! Rappels, alarmes, pauses et veilles.

use super::*;

impl SettingsWindow {
    pub(super) fn reminders_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use chrono::Timelike as _;
        let s = self.draft.clone();
        let now = chrono::Utc::now();
        let status = if !s.alarms.enabled {
            "Coupées : rien ne sonne ; les rappels sont gardés pour le débrief.".to_string()
        } else if let Some(t) = s.alarms.paused(now) {
            format!("En pause jusqu'au {}", t.with_timezone(&chrono::Local).format("%d/%m à %H:%M"))
        } else {
            "Actives".to_string()
        };
        // demain 7 h (ou aujourd'hui, avant 7 h)
        let local = chrono::Local::now();
        let seven = local.date_naive().and_hms_opt(7, 0, 0).unwrap_or_default();
        let seven = if local.hour() < 7 { seven } else { seven + chrono::Duration::days(1) };
        let until_seven = seven.and_local_timezone(chrono::Local).earliest().map(|t| t.with_timezone(&chrono::Utc)).unwrap_or(now + chrono::Duration::hours(8));
        let pause = |this: &mut Self, until: Option<chrono::DateTime<chrono::Utc>>| {
            let _ = this.edit(|s| {
                s.alarms.enabled = true;
                s.alarms.paused_until = until.map(|t| t.to_rfc3339()).unwrap_or_default();
            });
        };
        let controls = div()
            .flex()
            .gap(px(6.0))
            .child(small_button("pause-1h", "1 h", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                pause(this, Some(chrono::Utc::now() + chrono::Duration::hours(1)));
                cx.notify();
            })))
            .child(small_button("pause-7h", "Jusqu'à 7 h", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                pause(this, Some(until_seven));
                cx.notify();
            })))
            .child(small_button("pause-off", "Reprendre", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                pause(this, None);
                cx.notify();
            })));
        let mut out = vec![
            group(Some("Alarmes et rappels"), vec![
                self.toggle_row("alarms-on", "Activés", &status, s.alarms.enabled, |s, v| s.alarms.enabled = v, cx),
                row("Ne pas déranger", "Rien ne sonne pendant la pause ; les rappels attendent le débrief.", controls),
            ], Some("À la voix aussi : « Alfred, pas d'alarme demain », « suspends les alarmes jusqu'à 9 h », « reporte de 10 minutes ».")),
            group(Some("Sonnerie"), vec![
                self.stepper_row("snooze", "Report", "Proposé par le bouton « Reporter ».", s.alarms.snooze_min as f64, 1.0, 60.0, 1.0, " min", |s, v| s.alarms.snooze_min = v as u32, cx),
                self.stepper_row("repeats", "Sonneries", "Une par minute, jusqu'à ce que vous répondiez.", s.alarms.repeats as f64, 1.0, 10.0, 1.0, "", |s, v| s.alarms.repeats = v as u8, cx),
                self.toggle_row("call-unanswered", "Appeler sans réponse", "Après la dernière sonnerie, Alfred vous appelle.", s.alarms.call_if_unanswered, |s, v| s.alarms.call_if_unanswered = v, cx),
            ], None),
            group(Some("Rappels d'Apple"), vec![
                self.toggle_row("apple-reminders", "Copier dans Rappels", "Chaque rappel d'Alfred arrive aussi dans l'app Rappels, donc sur votre iPhone et votre montre, même Alfred éteint.", s.alarms.apple_reminders, |s, v| s.alarms.apple_reminders = v, cx),
            ], Some("Noyau sur un Mac seulement. macOS demande l'autorisation au premier rappel ; c'est iCloud qui synchronise. Les alarmes quotidiennes restent chez Alfred.")),
        ];
        let Some(items) = self.reminders_cache.clone() else {
            self.fetch(Request::Reminders);
            out.push(loading("Lecture des rappels sur le noyau…"));
            return out;
        };
        let today = chrono::Local::now().date_naive();
        let mut rows: Vec<AnyElement> = items
            .iter()
            .map(|r| {
                let at = akastan_core::store::from_ms(r.due).with_timezone(&chrono::Local);
                let when = if at.date_naive() == today { at.format("%H:%M").to_string() } else if at.date_naive() == today.succ_opt().unwrap_or(today) { format!("demain {}", at.format("%H:%M")) } else { at.format("%d/%m %H:%M").to_string() };
                let alarm = r.kind == "alarme";
                let title = if r.text.is_empty() { if alarm { "Alarme".to_string() } else { "Rappel".to_string() } } else { r.text.clone() };
                let caption = format!("{}{}{}", if alarm { "Alarme" } else { "Rappel" }, if r.daily { " · tous les jours" } else { "" }, if r.active { "" } else { " · désactivée" });
                let (id1, id2, id3) = (r.id.clone(), r.id.clone(), r.id.clone());
                let active = r.active;
                let mut buttons = div().flex().gap(px(6.0)).flex_none();
                if alarm {
                    buttons = buttons.child(small_button(SharedString::from(format!("act-{}", r.id)), if active { "Désactiver" } else { "Activer" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::SetReminderActive { id: id1.clone(), active: !active });
                        this.reminders_cache = None;
                        cx.notify();
                    })));
                }
                if r.daily {
                    buttons = buttons.child(small_button(SharedString::from(format!("skip-{}", r.id)), "Sauter", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::SkipReminder { id: id2.clone() });
                        this.reminders_cache = None;
                        this.toast = Some(("Prochaine sonnerie sautée".into(), false));
                        cx.notify();
                    })));
                }
                buttons = buttons.child(small_button(SharedString::from(format!("del-{}", r.id)), "Supprimer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.send(Request::DeleteReminder { id: id3.clone() });
                    if let Some(l) = this.reminders_cache.as_mut() {
                        l.retain(|x| x.id != id3);
                    }
                    cx.notify();
                })));
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_none().w(px(84.0)).text_size(px(13.0)).text_color(if alarm && active { c_accent() } else { c_muted() }).child(when))
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().text_size(px(13.0)).truncate().child(title)).child(div().text_size(px(11.0)).text_color(c_muted()).child(caption)))
                    .child(buttons)
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucun rappel. Dites « Alfred, mets une alarme à 7 h 30 » ou « rappelle-moi dans 10 minutes de… ».").into_any_element());
        }
        out.push(group(Some("À venir"), rows, None));
        // veilles : consignes qu'Alfred exécute seul
        let Some(watches) = self.watches_cache.clone() else {
            self.fetch(Request::Watches);
            return out;
        };
        let mut rows: Vec<AnyElement> = watches
            .iter()
            .map(|w| {
                let (id1, id2, active) = (w.id.clone(), w.id.clone(), w.active);
                let next = akastan_core::store::from_ms(w.next).with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string();
                let caption = if !active {
                    format!("{} · suspendue", w.schedule)
                } else if w.last.is_empty() {
                    format!("{} · prochain passage {next}", w.schedule)
                } else {
                    format!("{} · dernier : {}", w.schedule, w.last.chars().take(90).collect::<String>())
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.0)).child(div().text_size(px(13.0)).child(w.instruction.clone())).child(div().text_size(px(11.0)).text_color(c_muted()).child(caption)))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap(px(6.0))
                            .child(small_button(SharedString::from(format!("wact-{}", w.id)), if active { "Suspendre" } else { "Reprendre" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.send(Request::SetWatchActive { id: id1.clone(), active: !active });
                                this.watches_cache = None;
                                cx.notify();
                            })))
                            .child(small_button(SharedString::from(format!("wdel-{}", w.id)), "Supprimer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.send(Request::DeleteWatch { id: id2.clone() });
                                if let Some(l) = this.watches_cache.as_mut() {
                                    l.retain(|x| x.id != id2);
                                }
                                cx.notify();
                            }))),
                    )
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucune veille. Dites « Alfred, préviens-moi si… » ou « chaque lundi à 8 h, dis-moi… ».").into_any_element());
        }
        out.push(group(Some("Veilles"), rows, Some("Alfred les exécute seul, en lecture seule, et ne vous prévient que si c'est nouveau. Chaque passage est un tour du cerveau : 30 minutes au moins entre deux, 48 passages par jour au plus.")));
        out
    }
}
