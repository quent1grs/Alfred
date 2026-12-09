//! Appareils, appairage et mises à jour.

use super::*;

impl SettingsWindow {
    pub(super) fn devices_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(devices) = self.devices.clone() else {
            self.fetch(Request::Devices);
            return vec![loading("Liste des appareils…")];
        };
        let rows: Vec<AnyElement> = devices
            .iter()
            .map(|d| {
                let id = d.id.clone();
                let status = if d.current { "cet appareil".to_string() } else if d.online { "connecté".into() } else { format!("vu le {}", akastan_core::store::from_ms(d.last_seen).format("%d/%m %H:%M")) };
                row(&d.name, &format!("{} · {status}", d.platform), div().when(!d.current, |x| {
                    x.child(small_button(SharedString::from(format!("rm-dev-{}", d.id)), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::RevokeDevice { id: id.clone() });
                        if let Some(l) = this.devices.as_mut() {
                            l.retain(|x| x.id != id);
                        }
                        cx.notify();
                    })))
                }))
            })
            .collect();
        let this_device = group(Some("Cet appareil"), vec![row(
            "Ouvrir à l'ouverture de session",
            "Alfred est là sans y penser.",
            toggle("autostart", crate::autostart::enabled()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Err(e) = crate::autostart::set(!crate::autostart::enabled()) {
                    this.toast = Some((e, true));
                }
                cx.notify();
            })),
        )], None);
        let mut out = vec![this_device, group(Some("Vos appareils"), rows, Some("Chacun a sa propre clé ; « Retirer » la révoque aussitôt."))];
        let add = small_button("pair", "Ajouter un appareil…", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.send(Request::PairCode);
            cx.notify();
        }));
        let code = self.pair_code.clone();
        let mut rows = vec![row("Code d'appairage", "Sur le même Wi-Fi : à saisir dans Akastan sur le nouvel appareil.", match &code {
            // le texte ne se sélectionne pas : bouton « Copier » à côté
            Some((c, _)) => {
                let typed = c.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD).child(c.clone()))
                    .child(small_button("copy-code", "Copier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(typed.clone()));
                        this.toast = Some(("Code copié.".into(), false));
                        cx.notify();
                    })))
                    .into_any_element()
            }
            None => add.into_any_element(),
        })];
        if let Some((_, inv)) = code.filter(|(_, i)| !i.is_empty()) {
            let copy = small_button("copy-inv", "Copier l'invitation", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(inv.clone()));
                this.toast = Some(("Invitation copiée : envoyez-la au nouvel appareil.".into(), false));
                cx.notify();
            }));
            rows.push(row("De n'importe où", "L'invitation joint ce noyau sans être à la maison : collez-la dans Akastan sur le nouvel appareil.", copy));
        }
        out.push(group(Some("Ajouter un appareil"), rows, Some("Valable 10 minutes, une seule fois. Le lien est chiffré de bout en bout ; aucun port n'est ouvert sur la box.")));
        if self.loaded {
            let url = self.draft.general.update_url.clone();
            out.push(group(Some("Mises à jour"), vec![
                self.text_row("upd", "Adresse du manifeste", "HTTPS ; seule une mise à jour signée par votre clé est proposée.", url, |s, v| s.general.update_url = v, window, cx),
            ], Some("Le noyau vérifie chaque jour et vous prévient ; l'installation reste votre geste.")));
        }
        out
    }
}
