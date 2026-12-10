//! Compte : adresse, façon de se connecter, mot de passe (compte e-mail), déconnexion de cet appareil.

use super::*;

impl SettingsWindow {
    pub(super) fn account_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(me) = self.me.clone() else {
            return vec![loading("Lecture du compte…")];
        };
        let Some(a) = me else {
            return vec![loading("Cet appareil n'est relié à aucun compte : votre serveur Alfred ne demande pas de connexion.")];
        };
        let how = match a.provider.as_str() {
            "google" => "Google",
            "discord" => "Discord",
            _ => "E-mail et mot de passe",
        };
        let role = if a.role == "admin" { "Administrateur : vous réglez le serveur pour tout le monde." } else { "Membre : le serveur est réglé par son administrateur." };
        let mut out = vec![group(
            Some("Votre compte"),
            vec![
                row("Adresse", "", div().text_size(px(13.0)).child(a.email.clone())),
                row("Connexion", "", div().text_size(px(13.0)).child(how)),
                row("Rôle", role, div()),
            ],
            None,
        )];
        if a.provider == "email" {
            let pw = self.pw.get_or_insert_with(|| {
                let mk = |ph: &'static str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(ph).masked(true));
                [mk("Mot de passe actuel", window, cx), mk("Nouveau (10 caractères au moins)", window, cx), mk("Confirmez le nouveau", window, cx)]
            });
            let [cur, new, again] = pw.clone();
            let field = |e: &Entity<InputState>| div().w(px(260.0)).child(Input::new(e));
            out.push(group(
                Some("Mot de passe"),
                vec![
                    row("Actuel", "", field(&cur)),
                    row("Nouveau", "", field(&new)),
                    row("Confirmation", "", field(&again)),
                    row(
                        "",
                        "",
                        small_button("pw-change", "Changer le mot de passe", true).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            let (c, n, r) = (cur.read(cx).value().to_string(), new.read(cx).value().to_string(), again.read(cx).value().to_string());
                            if n.chars().count() < 10 {
                                this.toast = Some(("Le nouveau mot de passe doit faire 10 caractères au moins.".into(), true));
                            } else if n != r {
                                this.toast = Some(("La confirmation ne correspond pas au nouveau mot de passe.".into(), true));
                            } else {
                                this.pw_pending = true;
                                this.send(Request::PasswordChange { current: akastan_link::proto::Password(c), new: akastan_link::proto::Password(n) });
                                for e in [&cur, &new, &again] {
                                    e.update(cx, |s, cx| s.set_value("", window, cx));
                                }
                            }
                            cx.notify();
                        })),
                    ),
                ],
                Some("Le mot de passe ne quitte cet appareil que chiffré, vers votre serveur Alfred, qui n'en garde qu'une empreinte."),
            ));
        }
        out.push(group(
            Some("Cet appareil"),
            vec![row(
                "Se déconnecter",
                "Cet appareil revient à l'écran de connexion. Vos données restent sur le serveur.",
                small_button("sign-out", "Se déconnecter", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.send(Request::SignOut);
                    this.me = Some(None);
                    this.toast = Some(("Déconnecté : reconnectez-vous depuis l'écran d'accueil.".into(), false));
                    cx.notify();
                })),
            )],
            None,
        ));
        out
    }
}
