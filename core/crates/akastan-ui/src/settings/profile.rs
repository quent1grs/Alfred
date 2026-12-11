//! Profil : qui vous êtes, où vous êtes, le rythme de la journée, l'apprentissage, la discrétion.

use super::*;
use crate::services::Address;

impl SettingsWindow {
    pub(super) fn general(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let mut out = self.profile_groups(window, cx);
        out.extend(vec![
            group(Some("Où vous êtes"), vec![
                self.text_row("city", "Ville", "Pour la météo : seule la ville est envoyée.", s.general.home_city.clone(), |s, v| s.general.home_city = v, window, cx),
                self.text_row("address", "Adresse", "Départ des trajets : envoyée à OpenStreetMap seulement quand vous demandez un trajet.", s.general.home_address.clone(), |s, v| s.general.home_address = v, window, cx),
                self.text_row("tz", "Fuseau horaire", "Exemple : Europe/Paris.", s.general.timezone.clone(), |s, v| s.general.timezone = v, window, cx),
            ], None),
            group(Some("Horaires"), vec![
                self.text_row("brief", "Briefing du matin", "HH:MM. Vide pour le désactiver.", s.general.briefing_time.clone(), |s, v| s.general.briefing_time = v, window, cx),
                self.text_row("debrief", "Débrief du soir", "HH:MM. Vide pour le désactiver.", s.phone.debrief_time.clone(), |s, v| s.phone.debrief_time = v, window, cx),
                self.stepper_row("qs", "Heures calmes : début", "Aucune alerte ne vous réveille ; alarmes et appels demandés sonnent.", s.general.quiet_start as f64, 0.0, 23.0, 1.0, " h", |s, v| s.general.quiet_start = v as u8, cx),
                self.stepper_row("qe", "Heures calmes : fin", "", s.general.quiet_end as f64, 0.0, 23.0, 1.0, " h", |s, v| s.general.quiet_end = v as u8, cx),
                self.stepper_row("away", "Absent après", "Sans activité sur aucun de vos appareils, Alfred appelle au lieu de parler.", s.general.away_after_min as f64, 1.0, 240.0, 1.0, " min", |s, v| s.general.away_after_min = v as u32, cx),
            ], None),
            group(Some("Alertes de trésorerie"), vec![
                self.stepper_row("treso", "Seuil", "Alfred vous prévient quand le solde projeté passe en dessous.", s.finance.treasury_threshold, 0.0, 100_000.0, 50.0, "", |s, v| s.finance.treasury_threshold = v, cx),
                self.stepper_row("horizon", "Horizon", "Jours de projection (prélèvements et virements à venir).", s.finance.horizon_days as f64, 1.0, 60.0, 1.0, " j", |s, v| s.finance.horizon_days = v as u32, cx),
                self.segmented_row("currency", "Devise", "", &[("EUR", "€"), ("USD", "$"), ("GBP", "£"), ("CHF", "CHF")], &s.finance.currency, |s, v| s.finance.currency = v.into(), cx),
            ], Some("Lit votre banque (Comptes et services). Sans banque reliée, rien ne se déclenche.")),
            group(Some("Discrétion"), vec![
                self.stepper_row("ncool", "Entre deux rappels", "Pour un même sujet.", s.antispam.notify_cooldown_min as f64, 5.0, 1440.0, 5.0, " min", |s, v| s.antispam.notify_cooldown_min = v as u32, cx),
                self.stepper_row("ccool", "Entre deux appels", "Pour un même sujet.", s.antispam.call_cooldown_min as f64, 5.0, 1440.0, 5.0, " min", |s, v| s.antispam.call_cooldown_min = v as u32, cx),
            ], Some("Alfred ne revient sur un même sujet qu'après ce délai, sauf si la situation s'aggrave.")),
        ]);
        out
    }

    /// Apprentissage et Mac du noyau (section Système et confidentialité).
    pub(super) fn learning_groups(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        vec![
            group(Some("Il apprend de vous"), vec![
                self.toggle_row("learn", "Apprentissage du début", &crate::tray::learning_text(s.learning.progress(), s.learning.running()), s.learning.enabled, |s, v| s.learning.enabled = v, cx),
                self.stepper_row("learnd", "Durée", "Journées actives observées avant d'avoir tout appris.", s.learning.days as f64, 3.0, 60.0, 1.0, " j", |s, v| s.learning.days = v as u32, cx),
                row("Avancement", "", div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(format!("{} / {} journées", s.learning.learned_days.min(s.learning.days), s.learning.days))),
                self.list_row("learn-excl", "Apps exclues", "Jamais regardées (noms séparés par des virgules).", &s.learning.exclude_apps, |s, v| s.learning.exclude_apps = v, window, cx),
            ], Some("Apps, fenêtres, clics et champs, jamais un mot de passe. Chiffré sur le noyau, résumé chaque nuit puis effacé.")),
            group(Some("Mac du noyau"), vec![
                self.toggle_row("awake", "Éveillé sur secteur", "Briefing, débrief et alarmes à l'heure. Un peu plus d'énergie ; l'écran s'éteint comme d'habitude. Pris en compte au prochain démarrage du noyau.", s.general.keep_awake_on_ac, |s, v| s.general.keep_awake_on_ac = v, cx),
            ], None),
        ]
    }

    pub(super) fn profile_groups(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let name = self.profile.name.clone();
        let commit: Commit = Rc::new(|this, v| {
            let old = std::mem::replace(&mut this.profile.name, v.trim().to_string());
            this.profile.save();
            let p = this.profile.clone();
            // appellation personnalisée : le prénom ne l'écrase pas
            let custom = this.profile.address.is_none() && { let u = this.draft.general.user_name.trim(); !u.is_empty() && u != old };
            let keep = this.draft.general.user_name.clone();
            this.edit(|s| {
                p.write_to(&mut s.general);
                if custom {
                    s.general.user_name = keep;
                }
            })
        });
        let name_field = self.input("p-name", &name, "Votre prénom", false, commit, window, cx);
        let current = self.profile.address;
        let custom = current.is_none() && (self.open.contains("custom-call") || !self.draft.general.user_name.trim().is_empty());
        // contrôle segmenté sur une ligne : Monsieur | Madame | Prénom | Personnalisé
        let seg = |id: SharedString, label: String, on: bool| {
            div()
                .id(id)
                .flex_none()
                .px(px(10.0))
                .h(px(28.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .text_size(px(ds::CAPTION.size))
                .whitespace_nowrap()
                .when(on, |d| d.bg(P.secondary_hover).border(px(ds::BORDER)).border_color(P.line_strong).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                .cursor_pointer()
                .child(label)
        };
        let forms = div()
            .flex()
            .flex_none()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(8.0))
            .bg(c_card())
            .border(px(1.0))
            .border_color(c_sep())
            .children(Address::ALL.into_iter().map(|a| {
                let label = if a.label().starts_with("Par ") { "Prénom".to_string() } else { a.label().to_string() };
                seg(SharedString::from(format!("p-form-{a:?}")), label, current == Some(a)).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.profile.address = Some(a);
                    this.profile.save();
                    this.open.remove("custom-call");
                    this.fields.remove("call");
                    let p = this.profile.clone();
                    let _ = this.edit(|s| p.write_to(&mut s.general));
                    cx.notify();
                }))
            }))
            .child(seg("p-form-custom".into(), "Personnalisé".into(), custom).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.profile.address = None;
                this.profile.save();
                this.open.insert("custom-call".into());
                let _ = this.edit(|s| s.general.address_form.clear());
                cx.notify();
            })));
        let mut rows = vec![
            row("Prénom", "Pour vos e-mails et signatures.", div().w(px(240.0)).child(name_field)),
            row("Alfred vous appelle", "", forms),
        ];
        if custom {
            let call = self.draft.general.user_name.clone();
            let c: Commit = Rc::new(|this, v| this.edit(|s| s.general.user_name = v.trim().to_string()));
            rows.push(row("Appellation", "Par exemple « Docteur ».", div().w(px(240.0)).child(self.input("call", &call, "Votre appellation", false, c, window, cx))));
        }
        vec![group(
            Some("Identité"),
            rows,
            Some("Gardé par votre serveur Alfred : vos autres appareils le retrouvent."),
        )]
    }
}
