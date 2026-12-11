//! Mémoire d'Alfred : mémoire de travail, personnes, autonomie, règles de silence, notes, conversations.

use super::*;

impl SettingsWindow {
    pub(super) fn memory(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((notes, episodes)) = self.notes_cache.clone() else {
            self.fetch(Request::Memory);
            return vec![loading("Lecture de la mémoire sur le noyau…")];
        };
        // mémoire de travail : une ligne repliée par catégorie (Monsieur, Ses préférences…)
        let mut folds: Vec<AnyElement> = Vec::new();
        for b in self.blocks_cache.clone() {
            let name = b.name.clone();
            let empty = b.content.is_empty();
            let sub = if empty { "Vide".to_string() } else { format!("{} caractères · rangé le {}", b.content.chars().count(), akastan_core::store::from_ms(b.updated_at).format("%d/%m/%Y")) };
            let clear = (!empty).then(|| {
                small_button(SharedString::from(format!("block-{}", b.name)), "Vider", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.send(Request::ClearBlock { name: Some(name.clone()) });
                    if let Some(x) = this.blocks_cache.iter_mut().find(|x| x.name == name) {
                        x.content.clear();
                    }
                    cx.notify();
                }))
                .into_any_element()
            });
            let body = if empty { vec![] } else { vec![div().pb(px(12.0)).text_size(px(ds::CAPTION.size)).line_height(px(18.0)).text_color(c_text()).child(b.content.clone()).into_any_element()] };
            folds.push(self.fold(&format!("mem:{}", b.name), &b.title, &sub, clear, body, cx));
        }
        let mut rows: Vec<AnyElement> = notes
            .iter()
            .map(|n| {
                let id = n.id.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(13.0)).child(n.text.clone()))
                            .child(div().text_size(px(11.0)).text_color(c_muted()).child(format!(
                                "Noté le {}{}",
                                akastan_core::store::from_ms(n.created_at).format("%d/%m/%Y"),
                                n.valid_until.map(|u| format!(" · vrai jusqu'au {}", akastan_core::store::from_ms(u).format("%d/%m/%Y"))).unwrap_or_default()
                            ))),
                    )
                    .child(small_button(SharedString::from(format!("forget-{}", n.id)), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some((n, _)) = this.notes_cache.as_mut() {
                            n.retain(|x| x.id != id);
                        }
                        this.send(Request::ForgetNote { id: id.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Rien encore. Dites « Alfred, retiens que… », ou laissez-le noter ce que vous lui confiez.").into_any_element());
        }
        let count = notes.len();
        // personnes : déduites des échanges, jamais saisies
        let people_rows: Vec<AnyElement> = self
            .people_cache
            .clone()
            .into_iter()
            .map(|p| {
                let addr = p.address.clone();
                let label = if p.name.is_empty() { p.address.clone() } else { format!("{} · {}", p.name, p.address) };
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_1().min_w_0().text_size(px(13.0)).child(label))
                    .when(p.key, |d| d.child(div().text_size(px(11.0)).text_color(c_muted()).child("contact clé")))
                    .child(small_button(SharedString::from(format!("forget-person-{}", p.address)), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.people_cache.retain(|x| x.address != addr);
                        this.send(Request::ForgetPerson { address: addr.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        let people_n = people_rows.len();
        folds.push(self.fold("mem:people", "Les personnes", &format!("{people_n} · déduites de vos échanges, jamais du texte"), None, people_rows, cx));
        let rule_rows: Vec<AnyElement> = self
            .rules_cache
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, r)| {
                let text = r.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_1().min_w_0().text_size(px(13.0)).child(r))
                    .child(small_button(SharedString::from(format!("forget-rule-{i}")), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.rules_cache.retain(|x| *x != text);
                        this.send(Request::ForgetRule { text: text.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        let auto_rows: Vec<AnyElement> = self
            .autonomy_cache
            .clone()
            .into_iter()
            .enumerate()
            .map(|(i, g)| {
                let label = akastan_core::autonomy::label(&g.action, &g.person);
                let (action, person) = (g.action.clone(), g.person.clone());
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(div().flex_1().min_w_0().text_size(px(13.0)).child(akastan_core::autonomy::capitalized(&label)))
                    .child(small_button(SharedString::from(format!("revoke-{i}")), "Retirer", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.autonomy_cache.retain(|x| !(x.action == action && x.person == person));
                        this.send(Request::RevokeAutonomy { action: action.clone(), person: person.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        let auto_n = auto_rows.len();
        folds.push(self.fold("mem:auto", "Ce qu'Alfred fait seul", &format!("{auto_n} accord(s)"), None, auto_rows, cx));
        let rule_n = rule_rows.len();
        folds.push(self.fold("mem:rules", "Quand ne pas vous déranger", &format!("{rule_n} règle(s)"), None, rule_rows, cx));
        let forget_all = (count > 0).then(|| {
            small_button("forget-all", "Tout oublier", false)
                .text_color(c_danger())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.send(Request::ClearNotes);
                    this.toast = Some((format!("{count} note(s) oubliée(s)"), false));
                    if let Some((n, _)) = this.notes_cache.as_mut() {
                        n.clear();
                    }
                    cx.notify();
                }))
                .into_any_element()
        });
        folds.push(self.fold("mem:notes", "Notes datées", &format!("{count} note(s)"), forget_all, rows, cx));
        // conversations passées
        let rows: Vec<AnyElement> = episodes
            .iter()
            .rev()
            .map(|e| {
                let id = e.id.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(13.0)).child(e.summary.clone()))
                            .child(div().text_size(px(11.0)).text_color(c_muted()).child(format!("{} · {}", akastan_core::store::from_ms(e.started_at).format("%d/%m/%Y %H:%M"), e.channel))),
                    )
                    .child(small_button(SharedString::from(format!("forget-ep-{}", e.id)), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some((_, ep)) = this.notes_cache.as_mut() {
                            ep.retain(|x| x.id != id);
                        }
                        this.send(Request::ForgetEpisode { id: id.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        let ep_n = episodes.len();
        let clear_history = (ep_n > 0).then(|| {
            small_button("forget-history", "Effacer", false)
                .text_color(c_danger())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.send(Request::ClearHistory);
                    this.toast = Some(("Historique effacé".into(), false));
                    if let Some((_, ep)) = this.notes_cache.as_mut() {
                        ep.clear();
                    }
                    cx.notify();
                }))
                .into_any_element()
        });
        folds.push(self.fold("mem:episodes", "Conversations", &format!("{ep_n} résumé(s) · gardés 30 jours"), clear_history, rows, cx));
        vec![group(Some("Mémoire d'Alfred"), folds, Some("Chiffrée sur le noyau. Jamais de mot de passe ni de code. Rangée chaque nuit par le modèle local."))]
    }

    /// Ligne repliée : titre, résumé, « Afficher » et une action ; le contenu se déplie dessous.
    fn fold(&mut self, key: &str, title: &str, sub: &str, action: Option<AnyElement>, body: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let opened = self.open.contains(key);
        let has = !body.is_empty();
        let k = key.to_string();
        let show = has.then(|| {
            small_button(SharedString::from(format!("show-{key}")), if opened { "Masquer" } else { "Afficher" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.open.remove(&k) {
                    this.open.insert(k.clone());
                }
                cx.notify();
            }))
        });
        div()
            .flex()
            .flex_col()
            .child(line("", title, sub, div().flex().items_center().gap(px(8.0)).children(show).children(action)))
            .when(opened && has, |d| d.child(div().pl(px(30.0)).flex().flex_col().children(body)))
            .into_any_element()
    }
}
