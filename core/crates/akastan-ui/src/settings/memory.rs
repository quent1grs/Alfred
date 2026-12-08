//! Mémoire d'Alfred : mémoire de travail, personnes, autonomie, règles de silence, notes, conversations.

use super::*;

impl SettingsWindow {
    pub(super) fn memory(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((notes, episodes)) = self.notes_cache.clone() else {
            self.fetch(Request::Memory);
            return vec![loading("Lecture de la mémoire sur le noyau…")];
        };
        // mémoire de travail : les blocs qu'Alfred tient lui-même
        let block_rows: Vec<AnyElement> = self
            .blocks_cache
            .clone()
            .into_iter()
            .map(|b| {
                let name = b.name.clone();
                let empty = b.content.is_empty();
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(div().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).text_color(c_muted()).child(b.title.clone()))
                            .child(div().text_size(px(13.0)).text_color(if empty { c_muted() } else { rgb(0xf5f5f7) }).child(if empty { "Rien encore.".to_string() } else { b.content.clone() }))
                            .when(!empty, |d| d.child(div().text_size(px(11.0)).text_color(c_muted()).child(format!("Rangé le {}", akastan_core::store::from_ms(b.updated_at).format("%d/%m/%Y à %H:%M"))))),
                    )
                    .when(!empty, |d| {
                        d.child(small_button(SharedString::from(format!("block-{}", b.name)), "Vider", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.send(Request::ClearBlock { name: Some(name.clone()) });
                            if let Some(x) = this.blocks_cache.iter_mut().find(|x| x.name == name) {
                                x.content.clear();
                            }
                            cx.notify();
                        })))
                    })
                    .into_any_element()
            })
            .collect();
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
        let mut out = vec![];
        if !block_rows.is_empty() {
            out.push(group(Some("Sa mémoire de travail"), block_rows, Some("Ce qu'Alfred garde toujours en tête : il l'organise lui-même au fil des conversations, et le modèle local le range chaque nuit à partir de ses notes.")));
        }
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
        if !people_rows.is_empty() {
            out.push(group(Some("Les personnes"), people_rows, Some("Déduites chaque nuit de vos échanges (en-têtes des mails des 30 derniers jours, invités de l'agenda ; jamais le texte). Les contacts clés pèsent un peu plus quand ils vous écrivent. Une personne oubliée n'est jamais réapprise.")));
        }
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
        if !auto_rows.is_empty() {
            out.push(group(Some("Ce qu'Alfred fait seul"), auto_rows, Some("Accordé par vous, après quatre validations de suite sans retouche. Jamais un paiement, une suppression, un premier message à un inconnu ni un rendez-vous avec des invités extérieurs. Retirer : il redemandera votre accord.")));
        }
        if !rule_rows.is_empty() {
            out.push(group(Some("Quand ne pas vous déranger"), rule_rows, Some("Règles apprises de vos « Pas pertinent » et de « ne me dérange plus pour ça ».")));
        }
        out.push(group(Some("Ses notes datées"), rows, Some("Gardé chiffré sur le noyau et confié au cerveau à chaque conversation (au téléphone, seulement après la phrase secrète). Jamais de mot de passe ni de code. Chaque nuit, le modèle local fusionne les doublons et oublie les faits dépassés ; les contradictions vous sont posées en question.")));
        if count > 0 {
            out.push(
                div()
                    .flex()
                    .justify_end()
                    .child(small_button("forget-all", "Tout oublier", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::ClearNotes);
                        this.toast = Some((format!("{count} note(s) oubliée(s)"), false));
                        if let Some((n, _)) = this.notes_cache.as_mut() {
                            n.clear();
                        }
                        cx.notify();
                    })))
                    .into_any_element(),
            );
        }
        // conversations passées
        let mut rows: Vec<AnyElement> = episodes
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
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucun résumé encore : chacun est écrit sur le noyau 30 secondes après la fin d'une conversation.").into_any_element());
        }
        out.push(group(Some("Vos conversations"), rows, Some("30 secondes après chaque conversation, le modèle local du noyau la résume et efface sa transcription (24 h au plus sinon). Résumés gardés 30 jours ; Alfred relit d'office les plus récents des 7 derniers jours (3 800 caractères au plus) et retrouve les autres en cherchant dans sa mémoire. La phrase secrète n'est jamais enregistrée.")));
        out.push(
            div()
                .flex()
                .justify_end()
                .child(small_button("forget-history", "Effacer l'historique", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.send(Request::ClearHistory);
                    this.toast = Some(("Historique effacé".into(), false));
                    if let Some((_, ep)) = this.notes_cache.as_mut() {
                        ep.clear();
                    }
                    cx.notify();
                })))
                .into_any_element(),
        );
        out
    }
}
