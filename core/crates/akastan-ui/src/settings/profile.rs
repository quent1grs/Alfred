//! Profil : qui vous êtes, où vous êtes, le rythme de la journée, l'apprentissage, la discrétion.

use super::*;
use crate::services::{Address, AgeRange};

impl SettingsWindow {
    pub(super) fn general(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let mut out = self.profile_groups(window, cx);
        out.extend(vec![
            group(Some("Où vous êtes"), vec![
                self.text_row("name", "Alfred vous appelle", "Suit votre formule ; modifiable à la main.", s.general.user_name.clone(), |s, v| s.general.user_name = v, window, cx),
                self.text_row("city", "Ville", "Pour la météo : seule la ville est envoyée.", s.general.home_city.clone(), |s, v| s.general.home_city = v, window, cx),
                self.text_row("address", "Adresse", "Départ des trajets : envoyée à OpenStreetMap seulement quand vous demandez un trajet.", s.general.home_address.clone(), |s, v| s.general.home_address = v, window, cx),
                self.text_row("tz", "Fuseau horaire", "Exemple : Europe/Paris.", s.general.timezone.clone(), |s, v| s.general.timezone = v, window, cx),
            ], None),
            group(Some("Rythme de la journée"), vec![
                self.text_row("brief", "Briefing du matin", "HH:MM. Vide pour le désactiver.", s.general.briefing_time.clone(), |s, v| s.general.briefing_time = v, window, cx),
                self.stepper_row("qs", "Heures calmes : début", "Aucune alerte ne vous réveille ; alarmes et appels demandés sonnent.", s.general.quiet_start as f64, 0.0, 23.0, 1.0, " h", |s, v| s.general.quiet_start = v as u8, cx),
                self.stepper_row("qe", "Heures calmes : fin", "", s.general.quiet_end as f64, 0.0, 23.0, 1.0, " h", |s, v| s.general.quiet_end = v as u8, cx),
                self.toggle_row("awake", "Mac éveillé sur secteur", "Briefing, débrief et alarmes à l'heure. Un peu plus d'énergie ; l'écran s'éteint comme d'habitude. Pris en compte au prochain démarrage du noyau.", s.general.keep_awake_on_ac, |s, v| s.general.keep_awake_on_ac = v, cx),
            ], None),
            group(Some("Il apprend de vous"), vec![
                self.toggle_row("learn", "Apprentissage du début", &crate::tray::learning_text(s.learning.progress(), s.learning.running()), s.learning.enabled, |s, v| s.learning.enabled = v, cx),
                self.stepper_row("learnd", "Durée", "Journées actives observées avant d'avoir tout appris.", s.learning.days as f64, 3.0, 60.0, 1.0, " j", |s, v| s.learning.days = v as u32, cx),
            ], Some("Pendant cette période, Alfred regarde ce que vous faites sur le Mac (apps, fenêtres, clics, texte des champs, jamais un mot de passe) pour apprendre vos habitudes. Gardé chiffré sur le noyau, résumé chaque nuit puis effacé.")),
            group(Some("Discrétion"), vec![
                self.stepper_row("ncool", "Entre deux rappels", "Pour un même sujet.", s.antispam.notify_cooldown_min as f64, 5.0, 1440.0, 5.0, " min", |s, v| s.antispam.notify_cooldown_min = v as u32, cx),
                self.stepper_row("ccool", "Entre deux appels", "Pour un même sujet.", s.antispam.call_cooldown_min as f64, 5.0, 1440.0, 5.0, " min", |s, v| s.antispam.call_cooldown_min = v as u32, cx),
            ], Some("Alfred ne revient sur un même sujet qu'après ce délai, sauf si la situation s'aggrave.")),
        ]);
        out
    }

    pub(super) fn profile_groups(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let name = self.profile.name.clone();
        let commit: Commit = Rc::new(|this, v| {
            this.profile.name = v.trim().to_string();
            this.profile.save();
            if this.profile.address == Some(Address::FirstName) {
                let call = this.profile.call();
                return this.edit(|s| s.general.user_name = call);
            }
            Ok(())
        });
        let name_field = self.input("p-name", &name, "Votre prénom", false, commit, window, cx);
        let current = self.profile.address;
        let forms = div().flex().gap(px(ds::S2)).children(Address::ALL.into_iter().map(|a| {
            chip(SharedString::from(format!("p-form-{a:?}")), a.label(), current == Some(a)).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.profile.address = Some(a);
                this.profile.save();
                let call = this.profile.call();
                if !call.is_empty() {
                    let _ = this.edit(|s| s.general.user_name = call);
                }
                cx.notify();
            }))
        }));
        let age = self.profile.age;
        let ages = div().flex().flex_wrap().justify_end().gap(px(ds::S2)).max_w(px(320.0)).children(AgeRange::ALL.into_iter().map(|a| {
            chip(SharedString::from(format!("p-age-{a:?}")), a.label(), age == Some(a)).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.profile.age = Some(a);
                this.profile.save();
                cx.notify();
            }))
        }));
        vec![group(
            Some("Vous"),
            vec![
                row("Prénom", "", div().w(px(260.0)).child(name_field)),
                row("Comment dois-je m'adresser à vous ?", "", forms),
                row("Votre âge", "", ages),
            ],
            Some("Gardé sur ce Mac ; rien n'en part."),
        )]
    }
}
