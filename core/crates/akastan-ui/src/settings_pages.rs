//! Pages grand public des réglages : Profil (formule, âge), Compte, E-mails et agenda, empreinte vocale, numéro de
//! téléphone, et la page d'entrée d'« Avancé ». Elles parlent aux services (`crate::services`, maquettes pour
//! l'instant) et au profil gardé sur ce Mac ; ce qui concerne le noyau passe par le brouillon, comme le reste.

use gpui_kit::{Div, Stateful};

use super::*;
use crate::design::icons::{Brand, brand_icon};
use crate::services::{Address, AgeRange, MailAccount, MailProvider, Pending, SignIn, format_french, international};
use crate::voice_calib::{CalibrationDone, VoiceCalibration};

/// Pastille de choix compacte (formule, âge).
fn chip(id: impl Into<ElementId>, label: &str, on: bool) -> Stateful<Div> {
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
    /// Lance une opération de service ; la réponse revient dans la fenêtre, le profil est réécrit ensuite.
    fn run<T: Send + 'static>(&mut self, key: &str, fut: Pending<T>, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Result<T, String>) + 'static) {
        self.svc_busy.insert(key.to_string());
        self.svc_msg = None;
        let key = key.to_string();
        cx.spawn(async move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
            let r = fut.await;
            let _ = this.update(cx, |w, cx| {
                w.svc_busy.remove(&key);
                then(w, r);
                w.profile.save();
                cx.notify();
            });
        })
        .detach();
    }

    fn busy(&self, key: &str) -> bool {
        self.svc_busy.contains(key)
    }

    fn svc_line(&self) -> Option<AnyElement> {
        self.svc_msg.clone().map(|(m, err)| {
            div().px(px(ds::S1)).text_size(px(ds::CAPTION.size)).text_color(if err { c_warning() } else { c_success() }).child(m).into_any_element()
        })
    }

    // -------------------------------------------------------------- Profil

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
                row("Votre âge", "Pour régler la taille du texte et le débit de la voix.", ages),
            ],
            Some("Gardé sur ce Mac. Votre âge ne sert à rien d'autre."),
        )]
    }

    // -------------------------------------------------------------- Compte

    pub(super) fn account_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(addr) = self.profile.account.clone() {
            out.push(group(
                Some("Compte Akastan"),
                vec![row(
                    "Connecté",
                    &addr,
                    small_button("acc-out", "Se déconnecter", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.profile.account = None;
                        this.profile.save();
                        this.svc_msg = Some(("Déconnecté. Vos réglages restent sur ce Mac.".into(), false));
                        cx.notify();
                    })),
                )],
                Some("Seuls vos réglages sont sauvegardés. Votre empreinte vocale ne quitte jamais ce Mac."),
            ));
        } else {
            let (apple, google) = (self.busy("acc-apple"), self.busy("acc-google"));
            let buttons = div()
                .flex()
                .gap(px(ds::S2))
                .child(small_button("acc-apple", if apple { "Connexion…" } else { "Continuer avec Apple" }, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let f = this.services.account.sign_in(SignIn::Apple);
                    this.run("acc-apple", f, cx, Self::signed_in);
                })))
                .child(small_button("acc-google", if google { "Connexion…" } else { "Continuer avec Google" }, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let f = this.services.account.sign_in(SignIn::Google);
                    this.run("acc-google", f, cx, Self::signed_in);
                })));
            let email = self.account_email.clone();
            let commit: Commit = Rc::new(|this, v| {
                this.account_email = v.trim().to_string();
                Ok(())
            });
            let email_field = self.input("acc-email", &email, "vous@exemple.fr", false, commit, window, cx);
            let sending = self.busy("acc-send");
            let mut rows = vec![
                row("Avec Apple ou Google", "La connexion s'ouvre dans votre navigateur.", buttons),
                row(
                    "Avec mon e-mail",
                    "Un code à 6 chiffres, sans mot de passe.",
                    div().flex().gap(px(ds::S2)).child(div().w(px(200.0)).child(email_field)).child(small_button("acc-send", if sending { "Envoi…" } else { "Recevoir un code" }, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let email = this.account_email.clone();
                        let f = this.services.account.send_code(email.clone());
                        this.run("acc-send", f, cx, move |w, r| match r {
                            Ok(()) => {
                                w.svc_msg = Some((format!("Code envoyé à {email}."), false));
                                w.code_sent_to = Some(email);
                            }
                            Err(e) => w.svc_msg = Some((e, true)),
                        });
                    }))),
                ),
            ];
            if let Some(to) = self.code_sent_to.clone() {
                let commit: Commit = Rc::new(|this, v| {
                    this.account_code = v.chars().filter(char::is_ascii_digit).take(6).collect();
                    Ok(())
                });
                let code_field = self.input("acc-code", "", "123456", false, commit, window, cx);
                let checking = self.busy("acc-verify");
                rows.push(row(
                    "Code reçu",
                    &format!("Envoyé à {to}."),
                    div().flex().gap(px(ds::S2)).child(div().w(px(120.0)).child(code_field)).child(small_button("acc-verify", if checking { "Vérification…" } else { "Valider" }, true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let f = this.services.account.verify_code(to.clone(), this.account_code.clone());
                        this.run("acc-verify", f, cx, Self::signed_in);
                    }))),
                ));
            }
            out.push(group(Some("Gardez vos réglages en sécurité"), rows, Some("Facultatif. Seuls vos réglages sont sauvegardés ; votre empreinte vocale ne quitte jamais ce Mac.")));
        }
        out.extend(self.svc_line());
        out
    }

    fn signed_in(&mut self, r: Result<String, String>) {
        match r {
            Ok(addr) => {
                self.svc_msg = Some((format!("✓ Connecté : {addr}"), false));
                self.profile.account = Some(addr);
                self.code_sent_to = None;
            }
            Err(e) => self.svc_msg = Some((e, true)),
        }
    }

    // -------------------------------------------------------------- E-mails et agenda

    pub(super) fn mail_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = MailProvider::ALL
            .into_iter()
            .map(|prov| {
                let linked: Vec<String> = self.profile.mails.iter().filter(|m| m.provider == prov).map(|m| m.address.clone()).collect();
                let key = format!("mail-{prov:?}");
                let busy = self.busy(&key);
                let icon = div()
                    .size(px(36.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .bg(P.surface_hover)
                    .border(px(ds::BORDER))
                    .border_color(P.line)
                    .map(|d| match prov {
                        MailProvider::Google => d.child(brand_icon(Brand::Google, 20.0)),
                        MailProvider::Microsoft => d.child(brand_icon(Brand::Microsoft, 20.0)),
                        MailProvider::ICloud => d.child(brand_icon(Brand::ICloud, 20.0)),
                        MailProvider::Other => d.text_size(px(16.0)).text_color(P.text_secondary).child("@"),
                    });
                let caption = if linked.is_empty() { "Pas encore connecté".to_string() } else { linked.join(" · ") };
                let k = key.clone();
                let control = div()
                    .flex()
                    .items_center()
                    .gap(px(ds::S2))
                    .when(!linked.is_empty(), |d| d.child(pill("✓ Connecté", c_success())))
                    .child(small_button(SharedString::from(key), if busy { "Connexion…" } else if linked.is_empty() { "Connecter" } else { "Ajouter" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let f = this.services.mail.connect(prov);
                        this.run(&k, f, cx, move |w, r| match r {
                            Ok(address) => {
                                if !w.profile.mails.iter().any(|m| m.address == address) {
                                    w.profile.mails.push(MailAccount { provider: prov, address: address.clone() });
                                }
                                w.svc_msg = Some((format!("✓ {address}"), false));
                            }
                            Err(e) => w.svc_msg = Some((e, true)),
                        });
                    })));
                div()
                    .min_h(px(64.0))
                    .px(px(ds::S4))
                    .py(px(ds::S3))
                    .flex()
                    .items_center()
                    .gap(px(ds::S3))
                    .child(icon)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(ds::BODY.size)).font_weight(FontWeight::MEDIUM).child(prov.label()))
                            .child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(caption)),
                    )
                    .child(control)
                    .into_any_element()
            })
            .collect();
        let mut out = vec![group(Some("Vos comptes"), rows, Some("La connexion s'ouvre dans votre navigateur. Alfred lit vos e-mails et votre agenda ; il n'envoie rien sans votre accord."))];
        out.extend(self.svc_line());
        out.push(
            div()
                .flex()
                .justify_end()
                .child(small_button("mail-adv", "Réglages techniques (Gmail, agenda iCal)…", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.page = Page::Connectors;
                    cx.notify();
                })))
                .into_any_element(),
        );
        out
    }

    // -------------------------------------------------------------- Voix

    pub(super) fn voice_print_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let caption = match &self.profile.voice_enrolled {
            Some(d) => format!("Enregistrée le {d}. Elle reste sur ce Mac."),
            None => "Pas encore enregistrée : en attendant, Alfred répond à toutes les voix.".into(),
        };
        let open = self.calib.is_some();
        let label = if open { "Fermer" } else if self.profile.voice_enrolled.is_some() { "Recommencer" } else { "Enregistrer ma voix" };
        let mut rows = vec![row(
            "Votre voix",
            &caption,
            small_button("voice-redo", label, !open && self.profile.voice_enrolled.is_none()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(c) = this.calib.take() {
                    c.update(cx, |c, _| c.stop());
                    this._calib_sub = None;
                } else {
                    let services = this.services.clone();
                    let calib = cx.new(|_| VoiceCalibration::new(services));
                    this._calib_sub = Some(cx.subscribe(&calib, |this, _, ev: &CalibrationDone, cx| {
                        this.profile.voice_enrolled = Some(ev.0.clone());
                        this.profile.save();
                        cx.notify();
                    }));
                    this.calib = Some(calib);
                }
                cx.notify();
            })),
        )];
        if let Some(c) = self.calib.clone() {
            rows.push(div().px(px(ds::S4)).py(px(ds::S4)).child(c).into_any_element());
        }
        group(Some("Reconnaissance de votre voix"), rows, Some("Trois phrases à lire, environ 45 secondes. Le son ne quitte jamais ce Mac."))
    }

    // -------------------------------------------------------------- Téléphone

    pub(super) fn phone_number_group(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.phone_input.is_empty()
            && let Some(n) = &self.profile.phone
        {
            self.phone_input = format_french(n);
        }
        let value = self.phone_input.clone();
        let commit: Commit = Rc::new(|this, v| {
            this.phone_input = v;
            Ok(())
        });
        let field = self.input("p-phone", &value, "06 12 34 56 78", false, commit, window, cx);
        let intl = international(&self.phone_input);
        let formatted = format_french(&self.phone_input);
        let calling = self.busy("phone-test");
        let verified = self.profile.phone_verified && self.profile.phone == intl;
        let caption = match (&intl, verified) {
            (Some(_), true) => format!("✓ {formatted} · vérifié par un appel"),
            (Some(_), false) => format!("{formatted} · pas encore vérifié"),
            (None, _) if !self.phone_input.trim().is_empty() => "Numéro incomplet : 10 chiffres, comme 06 12 34 56 78.".into(),
            _ => "Alfred vous appelle quand vous n'êtes pas devant l'ordinateur.".into(),
        };
        let control = div()
            .flex()
            .items_center()
            .gap(px(ds::S2))
            .child(div().h(px(32.0)).px(px(ds::S2)).flex().items_center().rounded(px(8.0)).bg(P.secondary_fill).border(px(ds::BORDER)).border_color(P.secondary_border).text_size(px(ds::CAPTION.size)).child("🇫🇷 +33"))
            .child(div().w(px(170.0)).child(field));
        let test = small_button("phone-test", if calling { "Appel en cours…" } else { "Alfred m'appelle pour essayer" }, intl.is_some() && !verified).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let Some(n) = international(&this.phone_input) else {
                this.svc_msg = Some(("Numéro incomplet : 10 chiffres, comme 06 12 34 56 78.".into(), true));
                cx.notify();
                return;
            };
            let f = this.services.phone.test_call(n.clone());
            this.run("phone-test", f, cx, move |w, r| match r {
                Ok(()) => {
                    w.profile.phone = Some(n.clone());
                    w.profile.phone_verified = true;
                    let _ = w.edit(|s| s.phone.mobile_to = n);
                    w.svc_msg = Some(("✓ Numéro vérifié. Pensez à « Enregistrer ».".into(), false));
                }
                Err(e) => w.svc_msg = Some((e, true)),
            });
        }));
        let mut rows = vec![row("Votre portable", &caption, control), row("Essai", "Un vrai appel, d'une dizaine de secondes.", test)];
        if let Some(l) = self.svc_line() {
            rows.push(div().px(px(ds::S3)).py(px(ds::S2)).child(l).into_any_element());
        }
        group(Some("Votre numéro"), rows, None)
    }

    // -------------------------------------------------------------- Avancé

    pub(super) fn advanced_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let describe = |p: Page| match p {
            Page::Home => "État des services, version, actions rapides.",
            Page::Reminders => "Rappels, alarmes, veilles et pauses.",
            Page::Memory => "Ce qu'Alfred a retenu ; tout s'efface ici.",
            Page::Models => "Quel modèle pour quel besoin.",
            Page::Brain => "Fournisseurs d'intelligence et leurs clés.",
            Page::Connectors => "Gmail, agenda, banque, Internet, marchés…",
            Page::Mcp => "Serveurs d'outils supplémentaires.",
            Page::Map => "Ce qui sort de chez vous, service par service.",
            Page::Medic => "Diagnostic et essais de chaque service.",
            Page::Devices => "Appairage, appareils, mises à jour.",
            _ => "",
        };
        let cards: Vec<AnyElement> = Page::ADVANCED
            .into_iter()
            .map(|p| {
                ds::components::panel(ds::RADIUS_CARD, &P)
                    .id(SharedString::from(format!("adv-{}", p.title())))
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(ds::S3))
                    .p(px(ds::S4))
                    .cursor_pointer()
                    .hover(|d| d.bg(P.surface_hover).border_color(P.line_strong))
                    .child(div().size(px(32.0)).flex_none().rounded(px(8.0)).bg(P.surface_hover).border(px(ds::BORDER)).border_color(P.line).flex().items_center().justify_center().text_size(px(14.0)).text_color(P.text_secondary).child(p.glyph()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(ds::BODY.size)).font_weight(FontWeight::MEDIUM).child(p.title()))
                            .child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(describe(p))),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.page = p;
                        if matches!(p, Page::Home | Page::Connectors | Page::Medic) {
                            this.medic = None;
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let mut out = vec![div().px(px(ds::S1)).text_size(px(ds::CAPTION.size)).text_color(c_muted()).child("Pour les curieux : rien ici n'est nécessaire au quotidien. Alfred règle tout seul l'appairage et son cerveau.").into_any_element()];
        out.extend(tiles(cards));
        out
    }
}
