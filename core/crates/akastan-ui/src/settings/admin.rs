//! Administration du noyau (comptes administrateurs seulement) : connexion Google et Discord, comptes de la
//! famille, invitations. Les appareils se gèrent dans « Appareils ».

use super::*;
use akastan_link::proto::AccountInfo;

impl SettingsWindow {
    /// Champ de la page Administration : la saisie reste dans `admin_draft` jusqu'au bouton de son groupe.
    fn admin_input(&mut self, key: &str, value: &str, placeholder: &str, masked: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let k = key.to_string();
        let commit: Commit = Rc::new(move |this, v| {
            this.admin_draft.insert(k.clone(), v);
            Ok(())
        });
        div().w(px(220.0)).child(self.input(key, value, placeholder, masked, commit, window, cx)).into_any_element()
    }

    pub(super) fn admin_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(cfg) = self.sso_cfg.clone() else {
            return vec![loading("Réglages de connexion…")];
        };
        let Some((accounts, invited)) = self.accounts_cache.clone() else {
            self.fetch(Request::Accounts);
            return vec![loading("Comptes…")];
        };
        let mut out = Vec::new();

        // connexion Google et Discord
        let secret_hint = |set: bool| if set { "•••••• (enregistré)" } else { "secret du client" };
        let rows = vec![
            row("Google : identifiant du client", "Google Cloud → Identifiants → Application de bureau.", self.admin_input("g-id", &cfg.google_client_id, "…apps.googleusercontent.com", false, window, cx)),
            row("Google : secret du client", "Gardé sur le noyau seulement.", self.admin_input("g-secret", "", secret_hint(cfg.google_secret_set), true, window, cx)),
            row("Discord : identifiant du client", "discord.com/developers → OAuth2.", self.admin_input("d-id", &cfg.discord_client_id, "123456789012345678", false, window, cx)),
            row("Discord : secret du client", "Gardé sur le noyau seulement.", self.admin_input("d-secret", "", secret_hint(cfg.discord_secret_set), true, window, cx)),
            row("", "", small_button("sso-save", "Enregistrer", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                let d = this.admin_draft.clone();
                let cfg = this.sso_cfg.clone().unwrap_or_default();
                for (p, id_key, sec_key, old) in [("google", "g-id", "g-secret", cfg.google_client_id), ("discord", "d-id", "d-secret", cfg.discord_client_id)] {
                    let id = d.get(id_key).cloned().unwrap_or(old);
                    let secret = d.get(sec_key).cloned().filter(|s| !s.trim().is_empty());
                    if !id.trim().is_empty() || secret.is_some() {
                        this.send(Request::PutSsoConfig { provider: p.into(), client_id: id, client_secret: secret });
                    }
                }
                this.admin_draft.retain(|k, _| !k.ends_with("secret"));
                this.fields.retain(|k, _| !k.ends_with("secret"));
                this.send(Request::SsoConfig);
                this.toast = Some(("Connexion enregistrée.".into(), false));
                cx.notify();
            }))),
        ];
        let footer = format!(
            "Adresse de retour à déclarer chez Discord (Redirects) : http://127.0.0.1:{}/callback. Chez Google, passez l'écran de consentement « En production » : en mode « Test », l'accès à Gmail expire tous les 7 jours.",
            cfg.callback_port
        );
        out.push(group(Some("Connexion des comptes"), rows, Some(footer.as_str())));

        // inscription : ouverte à tous, ou domaines d'entreprise admis sans accord
        let (public, domains) = (cfg.public_signup, cfg.allowed_domains.clone());
        let save_signup = move |this: &mut Self, public: bool| {
            this.send(Request::PutSignup { public_signup: public, allowed_domains: domains.clone() });
            this.send(Request::SsoConfig);
        };
        let save_toggle = save_signup.clone();
        // domaines en pastilles supprimables ; « Ajouter » enregistre aussitôt
        let chips = cfg.allowed_domains.iter().map(|d| {
            let dom = d.clone();
            let all = cfg.allowed_domains.clone();
            div()
                .id(SharedString::from(format!("dom-{d}")))
                .h(px(26.0))
                .pl(px(10.0))
                .pr(px(4.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .rounded(px(6.0))
                .bg(c_card())
                .border(px(1.0))
                .border_color(c_sep())
                .text_size(px(ds::CAPTION.size))
                .child(d.clone())
                .child(
                    div()
                        .id(SharedString::from(format!("dom-x-{d}")))
                        .size(px(18.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .text_color(c_muted())
                        .hover(|s| s.bg(P.secondary_hover).text_color(c_text()))
                        .cursor_pointer()
                        .child("×")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let list: Vec<String> = all.iter().filter(|x| **x != dom).cloned().collect();
                            this.send(Request::PutSignup { public_signup: public, allowed_domains: list });
                            this.send(Request::SsoConfig);
                            cx.notify();
                        })),
                )
                .into_any_element()
        }).collect::<Vec<_>>();
        let known = cfg.allowed_domains.clone();
        let add_domain = move |this: &mut Self| {
            let typed = this.admin_draft.remove("domains").unwrap_or_default();
            let mut list = known.clone();
            for d in typed.split([',', ' ', ';']).map(|d| d.trim().to_lowercase()).filter(|d| !d.is_empty()) {
                if !list.contains(&d) {
                    list.push(d);
                }
            }
            this.fields.remove("domains");
            this.send(Request::PutSignup { public_signup: public, allowed_domains: list });
            this.send(Request::SsoConfig);
        };
        let rows = vec![
            row("Inscription ouverte", "Toute personne qui se connecte entre aussitôt.", toggle("signup-public", public).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                save_toggle(this, !public);
                cx.notify();
            }))),
            row("Domaines de l'entreprise", "Une adresse vérifiée de ces domaines entre sans accord.", div().flex().items_center().gap(px(8.0)).child(self.admin_input("domains", "", "boite.fr", false, window, cx)).child(small_button("domains-go", "Ajouter", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                add_domain(this);
                cx.notify();
            })))),
            div().py(px(10.0)).flex().flex_wrap().gap(px(6.0)).when(cfg.allowed_domains.is_empty(), |d| d.child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child("Aucun domaine."))).children(chips).into_any_element(),
        ];
        out.push(group(Some("Inscription"), rows, Some("Les autres attendent votre accord, sauf si l'inscription est ouverte.")));

        // comptes
        let mut rows: Vec<AnyElement> = Vec::new();
        for a in accounts.iter() {
            rows.push(self.account_row(a, cx));
        }
        if rows.is_empty() {
            rows.push(row("Aucun compte", "Le premier qui se connecte (Google ou Discord) devient administrateur et garde le profil actuel.", div()));
        }
        out.push(group(Some("Comptes"), rows, Some("Chaque membre a son propre Alfred : ses mails, son agenda, sa mémoire, sa voix. Une personne non invitée attend votre accord.")));

        // invitations
        let mut rows = vec![row("Inviter par courriel", "Entre aussitôt avec cette adresse vérifiée.", div().flex().items_center().gap(px(8.0)).child(self.admin_input("invite", "", "prenom@exemple.fr", false, window, cx)).child(small_button("invite-go", "Inviter", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            let email = this.admin_draft.remove("invite").unwrap_or_default();
            if email.trim().is_empty() {
                return;
            }
            this.fields.remove("invite");
            this.send(Request::Invite { email });
            this.accounts_cache = None;
            this.failed.remove("accounts");
            cx.notify();
        }))))];
        for e in invited {
            let em = e.clone();
            rows.push(row(&e, "invitation en attente", small_button(SharedString::from(format!("uninv-{e}")), "Retirer", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.send(Request::Uninvite { email: em.clone() });
                if let Some((_, inv)) = this.accounts_cache.as_mut() {
                    inv.retain(|x| *x != em);
                }
                cx.notify();
            }))));
        }
        out.push(group(Some("Invitations"), rows, None));
        out
    }

    fn account_row(&mut self, a: &AccountInfo, cx: &mut Context<Self>) -> AnyElement {
        let who = if a.name.is_empty() { a.email.clone() } else { format!("{} · {}", a.name, a.email) };
        let provider = if a.provider == "google" { "Google" } else { "Discord" };
        let state = match a.status.as_str() {
            "en_attente" => "attend votre accord",
            "suspendu" => "suspendu",
            _ if a.role == "admin" => "administrateur",
            _ => "membre",
        };
        let id = a.id.clone();
        let mut buttons = div().flex().items_center().gap(px(6.0));
        let update = move |id: String, role: Option<&'static str>, active: Option<bool>| {
            move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.send(Request::AccountUpdate { id: id.clone(), role: role.map(String::from), active });
                this.send(Request::Accounts);
                cx.notify();
            }
        };
        match a.status.as_str() {
            "en_attente" => buttons = buttons.child(small_button(SharedString::from(format!("acc-ok-{id}")), "Accepter", false).on_click(cx.listener(update(id.clone(), None, Some(true))))),
            "suspendu" => buttons = buttons.child(small_button(SharedString::from(format!("acc-on-{id}")), "Réactiver", false).on_click(cx.listener(update(id.clone(), None, Some(true))))),
            _ => {
                let (label, role) = if a.role == "admin" { ("Membre", "membre") } else { ("Admin", "admin") };
                buttons = buttons
                    .child(small_button(SharedString::from(format!("acc-role-{id}")), label, false).on_click(cx.listener(update(id.clone(), Some(role), None))))
                    .child(small_button(SharedString::from(format!("acc-off-{id}")), "Suspendre", false).on_click(cx.listener(update(id.clone(), None, Some(false)))));
            }
        }
        let rid = id.clone();
        buttons = buttons.child(small_button(SharedString::from(format!("acc-rm-{id}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.send(Request::AccountRemove { id: rid.clone() });
            if let Some((list, _)) = this.accounts_cache.as_mut() {
                list.retain(|x| x.id != rid);
            }
            cx.notify();
        })));
        row(&who, &format!("{provider} · {state}"), buttons)
    }
}
