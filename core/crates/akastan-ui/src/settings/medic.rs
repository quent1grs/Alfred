//! État d'Alfred et Alfred Medic.

use super::*;

impl SettingsWindow {
    pub(super) fn home(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.fetch(Request::Medic);
        }
        let checks: Vec<Check> = self.local.lock().map(|l| l.clone()).unwrap_or_default().into_iter().chain(self.medic.iter().flat_map(|m| m.checks.clone())).collect();
        let (ok, warn, down) = checks.iter().fold((0, 0, 0), |(o, w, d), c| match c.health {
            Health::Ok => (o + 1, w, d),
            Health::Warn => (o, w + 1, d),
            Health::Down => (o, w, d + 1),
            Health::Off => (o, w, d),
        });
        let presence = checks.iter().find(|c| c.name == "Présence").map(|c| c.detail.clone()).unwrap_or_default();
        let version = checks.iter().find(|c| c.name == "Noyau").map(|c| c.detail.split(" · ").next().unwrap_or_default().to_string()).unwrap_or_default();
        let nickname = self.draft.general.user_name.clone();
        let hero = div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .p(px(18.0))
            .rounded(px(14.0))
            .bg(c_card())
            .border(px(0.5))
            .border_color(rgba(0xffffff14))
            .child(div().size(px(54.0)).rounded_full().bg(c_accent()).flex().items_center().justify_center().text_size(px(24.0)).text_color(rgb(0xffffff)).child("A"))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(div().text_size(px(18.0)).font_weight(FontWeight::SEMIBOLD).child(format!("Alfred, au service de {nickname}")))
                    .child(div().text_size(px(12.0)).text_color(c_muted()).child(if presence.is_empty() { "Connexion au noyau…".to_string() } else { presence }))
                    .when(!version.is_empty(), |d| d.child(div().text_size(px(11.0)).text_color(c_faint()).child(format!("Noyau {version}")))),
            )
            .child(pill(if self.loaded { "Connecté" } else { "Hors ligne" }, if self.loaded { c_success() } else { c_danger() }));
        let health = div()
            .id("home-health")
            .flex()
            .items_center()
            .gap(px(14.0))
            .p(px(14.0))
            .rounded(px(12.0))
            .bg(c_card())
            .cursor_pointer()
            .hover(|d| d.bg(rgba(0xffffff0a)))
            .child(div().flex_1().text_size(px(13.0)).child(if down > 0 { format!("{down} service(s) en erreur") } else if warn > 0 { format!("{warn} point(s) à vérifier") } else { "Tout fonctionne".to_string() }))
            .child(pill(&format!("{ok} ok"), c_success()))
            .when(warn > 0, |d| d.child(pill(&format!("{warn} à vérifier"), c_warning())))
            .when(down > 0, |d| d.child(pill(&format!("{down} en erreur"), c_danger())))
            .child(div().text_size(px(12.0)).text_color(c_muted()).child("Alfred Medic ›"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Medic;
                cx.notify();
            }));
        let problems: Vec<AnyElement> = checks.iter().filter(|c| matches!(c.health, Health::Down | Health::Warn)).take(5).map(|c| health_row(&c.name, &c.place, c.health, c.latency_ms, &c.detail, Some(c.cloud))).collect();
        let action = |id: &'static str, label: &'static str, sub: &'static str| {
            div()
                .id(id)
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .p(px(12.0))
                .rounded(px(10.0))
                .bg(c_card())
                .cursor_pointer()
                .hover(|d| d.bg(rgba(0xffffff12)))
                .child(div().text_size(px(13.0)).font_weight(FontWeight::MEDIUM).child(label))
                .child(div().text_size(px(11.0)).text_color(c_muted()).child(sub))
        };
        let actions = div()
            .flex()
            .gap(px(10.0))
            .child(action("qa-talk", "Parler à Alfred", "ou dites « Alfred »").on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                let _ = this._events.send(HudEvent::Summon);
            })))
            .child(action("qa-service", "Ajouter un service", "Gmail, banque, marchés…").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Connectors;
                cx.notify();
            })))
            .child(action("qa-device", "Ajouter un appareil", "un code à saisir").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Devices;
                this.send(Request::PairCode);
                cx.notify();
            })))
            .child(action("qa-models", "Choisir les modèles", "un modèle par besoin").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Models;
                cx.notify();
            })));
        let mut out = vec![hero.into_any_element(), health.into_any_element()];
        if !problems.is_empty() {
            out.push(group(Some("À regarder"), problems, None));
        }
        out.push(div().flex().flex_col().gap(px(6.0)).child(div().px(px(4.0)).text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child("Raccourcis")).child(actions).into_any_element());
        out
    }

    pub(super) fn medic_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.fetch(Request::Medic);
        }
        let mut checks: Vec<Check> = self.local.lock().map(|l| l.clone()).unwrap_or_default();
        if let Some(r) = &self.medic {
            checks.extend(r.checks.iter().cloned());
        }
        let mut out = Vec::new();
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(small_button("medic-refresh", "Rafraîchir", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.medic = None;
                this.failed.clear();
                cx.notify();
            })))
            .children([("cerveau", "Essayer le cerveau"), ("voix", "Essayer la voix"), ("linphone", "Essayer Linphone"), ("ollama", "Essayer Ollama")].into_iter().map(|(need, label)| {
                small_button(SharedString::from(format!("try-{need}")), label, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.tries.insert(need.to_string(), (true, 0, "essai en cours…".into()));
                    this.send(Request::Try { need: need.into() });
                    cx.notify();
                }))
            }))
            .into_any_element();
        out.push(actions);
        let mut tries: Vec<_> = self.tries.iter().collect();
        tries.sort_by_key(|(k, _)| k.as_str());
        if !tries.is_empty() {
            out.push(group(Some("Essais"), tries.into_iter().map(|(k, (ok, ms, detail))| health_row(k, "", if detail.ends_with('…') { Health::Warn } else if *ok { Health::Ok } else { Health::Down }, (*ms > 0).then_some(*ms), detail, None)).collect(), None));
        }
        if checks.is_empty() {
            out.push(loading("Examen des services…"));
            return out;
        }
        let mut groups: Vec<String> = Vec::new();
        for c in &checks {
            if !groups.contains(&c.group) {
                groups.push(c.group.clone());
            }
        }
        for g in groups {
            let rows = checks.iter().filter(|c| c.group == g).map(|c| health_row(&c.name, &c.place, c.health, c.latency_ms, &c.detail, Some(c.cloud))).collect();
            let mut title = g.clone();
            if let Some(f) = title.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            out.push(group(Some(&title), rows, None));
        }
        out
    }
}
