//! Comptes et services, Outils MCP : portée (Mon espace / Serveur Akastan), onglets, lignes de service et
//! sous-page de détail en pleine largeur (« ← Retour » et fil d'Ariane), qui remplace la liste.

use super::*;
use crate::design::icons::{Brand, brand_icon};

/// Sous cette largeur de fenêtre, les champs du détail passent titre au-dessus, champ en pleine largeur.
pub(super) const NARROW_W: f32 = 860.0;

/// Ce que montre l'inspecteur hors des réglages enregistrés à part : les comptes Google.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GoogleView {
    Gmail,
    Calendar,
}

/// Logo d'une app (28 × 28) : marque, ou pictogramme sur une tuile sombre.
pub(super) fn app_logo(glyph: &str, google: bool) -> AnyElement {
    div()
        .flex_none()
        .size(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .bg(rgb(0x1c1f26))
        .border(px(1.0))
        .border_color(c_sep())
        .text_size(px(14.0))
        .text_color(c_text())
        .map(|d| if google { d.child(brand_icon(Brand::Google, 16.0)) } else { d.child(glyph.to_string()) })
        .into_any_element()
}

/// Pastille neutre (adresse liée, « Principale », « IMAP manuel »).
pub(super) fn tag(text: &str) -> AnyElement {
    // jamais plus large que sa carte : coupée proprement (…) plutôt que de déborder
    div()
        .flex_none()
        .min_w_0()
        .max_w_full()
        .px(px(7.0))
        .h(px(20.0))
        .flex()
        .items_center()
        .rounded(px(5.0))
        .bg(rgba(0xffffff0d))
        .text_size(px(11.0))
        .text_color(c_muted())
        .child(div().min_w_0().truncate().child(text.to_string()))
        .into_any_element()
}

/// Voyant d'état : point lumineux (halo doux) et mot.
pub(super) fn light(text: &str, color: Rgba) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(div().size(px(7.0)).rounded_full().bg(color).shadow(vec![gpui_kit::BoxShadow { color: Rgba { a: 0.6, ..color }.into(), offset: gpui_kit::point(px(0.0), px(0.0)), blur_radius: px(6.0), spread_radius: px(0.0), inset: false }]))
        .child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).whitespace_nowrap().child(text.to_string()))
        .into_any_element()
}

/// Badge de portée.
pub(super) fn scope_badge(personal: bool) -> AnyElement {
    div()
        .flex_none()
        .px(px(7.0))
        .py(px(1.0))
        .rounded(px(5.0))
        .border(px(ds::HAIRLINE))
        .border_color(c_sep())
        .text_size(px(11.0))
        .text_color(c_muted())
        .child(if personal { "Personnel" } else { "Serveur" })
        .into_any_element()
}

impl SettingsWindow {
    /// Section dont la liste ouvre l'inspecteur à droite.
    pub(super) fn inspector_section(&self) -> bool {
        matches!(self.page.section(), Section::Services | Section::Mcp)
    }

    pub(super) fn inspector_open(&self) -> bool {
        self.inspector_section() && (self.google_view.is_some() || self.dialog.as_ref().is_some_and(|d| matches!(d, Dialog::Service(_) | Dialog::Mcp(_))))
    }

    /// Ouvre un service ou un MCP dans l'inspecteur (referme ce qui l'occupait).
    pub(super) fn inspect(&mut self, d: Dialog) {
        self.google_view = None;
        if self.dialog.as_ref() == Some(&d) {
            return;
        }
        if self.dialog.is_some() {
            self.close_dialog(false);
        }
        self.open_dialog(d);
    }

    pub(super) fn inspect_google(&mut self, v: GoogleView) {
        if self.dialog.is_some() {
            self.close_dialog(false);
        }
        self.google_view = Some(v);
    }

    pub(super) fn close_inspector(&mut self) {
        if self.dialog.is_some() {
            self.close_dialog(false);
        }
        self.google_view = None;
    }

    /// Portée à droite du titre : un membre ne voit que « Mon espace ».
    pub(super) fn scope_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let opts: Vec<(bool, &str)> = if self.admin { vec![(false, "Mon espace"), (true, "Serveur Akastan")] } else { vec![(false, "Mon espace")] };
        let cur = self.scope_server && self.admin;
        div()
            .flex_none()
            .flex()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(8.0))
            .bg(rgb(0x111216))
            .border(px(1.0))
            .border_color(c_sep())
            .children(opts.into_iter().map(|(v, label)| {
                let on = v == cur;
                div()
                    .id(SharedString::from(format!("scope-{v}")))
                    .px(px(10.0))
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .text_size(px(ds::CAPTION.size))
                    .whitespace_nowrap()
                    .when(on, |d| d.bg(rgb(0x1c1f26)).text_color(c_text()).font_weight(FontWeight::MEDIUM))
                    .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                    .cursor_pointer()
                    .child(label.to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.scope_server != v {
                            this.scope_server = v;
                            this.close_inspector();
                            this.svc_tab = 0;
                        }
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    /// Onglets sous le titre de Comptes et services.
    pub(super) fn service_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = vec![(0u8, "Actifs"), (1, "Catalogue disponible")];
        if !self.scope_server {
            tabs.push((2, "Autorisations Mac"));
        }
        div()
            .flex()
            .items_end()
            .gap(px(20.0))
            .children(tabs.into_iter().map(|(n, label)| {
                let on = self.svc_tab == n;
                div()
                    .id(SharedString::from(format!("tab-{n}")))
                    .h(px(34.0))
                    .flex()
                    .items_center()
                    .border_b(px(2.0))
                    .border_color(if on { c_accent() } else { rgba(0x00000000) })
                    .text_size(px(13.0))
                    .whitespace_nowrap()
                    .when(on, |d| d.text_color(c_text()).font_weight(FontWeight::MEDIUM))
                    .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.svc_tab = n;
                        this.close_inspector();
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    /// Carte de service (onglet Actifs) : logo, nom, voyant, ajout rapide et chevron en haut ; pastilles des
    /// comptes dessous, qui passent à la ligne sans jamais toucher le voyant. Un clic ouvre son détail.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn svc_line(&self, id: &str, logo: AnyElement, name: &str, tags: Vec<String>, state: Option<(String, Rgba)>, quick: Option<AnyElement>, _selected: bool, open: impl Fn(&mut Self) + 'static, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(SharedString::from(format!("svc-{id}")))
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(14.0))
            .rounded(px(10.0))
            .bg(c_group())
            .border(px(1.0))
            .border_color(c_group_border())
            .hover(|s| s.bg(rgb(0x1c1f26)))
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(logo)
                    .child(div().flex_1().min_w_0().text_size(px(ds::BODY.size)).font_weight(FontWeight::MEDIUM).truncate().child(name.to_string()))
                    .child(div().flex_none().flex().items_center().gap(px(10.0)).when_some(state, |d, (t, c)| d.child(light(&t, c))).when_some(quick, |d, q| d.child(q)).child(div().text_size(px(13.0)).text_color(c_faint()).child("›"))),
            )
            .when(!tags.is_empty(), |d| d.child(div().flex().flex_wrap().gap(px(6.0)).children(tags.iter().map(|t| tag(t)))))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                open(this);
                cx.notify();
            }))
            .into_any_element()
    }

    /// Carte du catalogue : logo, nom, une ligne de description, « + Connecter ».
    pub(super) fn catalog_card(&self, id: &str, logo: AnyElement, name: &str, desc: &str, connect: Option<Connect>, cx: &mut Context<Self>) -> AnyElement {
        self.catalog_card_with(id, logo, name, desc, "+ Connecter", connect, cx)
    }

    /// Carte du catalogue avec un autre libellé de bouton (« + Choisir »).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn catalog_card_with(&self, id: &str, logo: AnyElement, name: &str, desc: &str, label: &str, connect: Option<Connect>, cx: &mut Context<Self>) -> AnyElement {
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.0))
            .p(px(14.0))
            .rounded(px(10.0))
            .bg(c_group())
            .border(px(1.0))
            .border_color(c_group_border())
            .child(logo)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().text_size(px(ds::BODY.size)).font_weight(FontWeight::MEDIUM).truncate().child(name.to_string()))
                    .child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).truncate().child(desc.to_string())),
            )
            .child(match connect {
                Some(connect) => small_button(SharedString::from(format!("cat-{id}")), label, false)
                    .flex_none()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        connect(this, cx);
                        cx.notify();
                    }))
                    .into_any_element(),
                None => unavailable(),
            })
            .into_any_element()
    }

    /// Sous-page de détail, en pleine largeur à la place de la liste : barre « ← Retour » et fil d'Ariane,
    /// en-tête (logo, nom, portée, voyant), puis le contenu du service ou du MCP choisi.
    pub(super) fn inspector(&mut self, narrow: bool, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.inspector_open() {
            return None;
        }
        // fenêtre étroite : champs empilés (titre au-dessus, champ en pleine largeur)
        let _stack = narrow.then(StackGuard::new);
        let section = self.page.section().title();
        let (logo, name, personal, state, body): (AnyElement, String, bool, Option<(String, Rgba)>, Vec<AnyElement>) = if let Some(v) = self.google_view {
            let body = self.google_inspector(v, cx);
            let (n, st) = match v {
                GoogleView::Gmail => ("Gmail", self.gmail_state()),
                GoogleView::Calendar => ("Google Agenda", self.google_cal_state()),
            };
            (app_logo("", true), n.into(), true, st, body)
        } else {
            let d = self.dialog.clone()?;
            match &d {
                Dialog::Service(id) => {
                    let spec = SERVICES.iter().find(|x| x.0 == *id)?;
                    let st = self.service_state(spec.5, self.service_configured(id));
                    let personal = !matches!(*id, "internet" | "cartes" | "petkit");
                    let name = if *id == "gmail" { "Adresse IMAP manuelle".to_string() } else { spec.1.to_string() };
                    let panel = self.inline_panel(d.clone(), window, cx)?;
                    (app_logo(spec.2, false), name, personal, Some((st.0.to_string(), st.1)), vec![panel])
                }
                Dialog::Mcp(i) => {
                    let m = self.draft.mcp.get(*i)?.clone();
                    let personal = akastan_core::settings::is_personal_mcp(&m.name);
                    let st = self.mcp_light(&m);
                    let panel = self.inline_panel(d.clone(), window, cx)?;
                    (app_logo(if m.transport.is_rest() { "{ }" } else { "⌘" }, false), m.name.clone(), personal, Some(st), vec![panel])
                }
                Dialog::Provider(_) => return None,
            }
        };
        let crumb = format!("{section} / {name}");
        let back = div()
            .id("insp-close")
            .flex_none()
            .h(px(28.0))
            .px(px(8.0))
            .ml(px(-8.0))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .text_size(px(ds::CAPTION.size))
            .text_color(c_muted())
            .hover(|s| s.bg(rgb(0x1c1f26)).text_color(c_text()))
            .cursor_pointer()
            .whitespace_nowrap()
            .child(format!("← {section}"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.close_inspector();
                cx.notify();
            }));
        let bar = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(back)
            .child(div().flex_1().min_w_0().flex().justify_end().child(div().min_w_0().truncate().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(crumb)));
        let head = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .pb(px(16.0))
            .border_b(px(1.0))
            .border_color(c_sep())
            .child(logo)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(div().text_size(px(ds::TITLE.size)).line_height(px(ds::TITLE.line)).font_weight(FontWeight::SEMIBOLD).truncate().child(name))
                    .child(div().flex().flex_wrap().items_center().gap(px(8.0)).child(scope_badge(personal)).when_some(state, |d, (t, c)| d.child(light(&t, c)))),
            );
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(16.0))
                .child(bar)
                .child(head)
                .children(body)
                .into_any_element(),
        )
    }

    /// Voyant d'un MCP : dernier essai (avec sa latence) s'il y en a un, sinon l'état d'Alfred Medic.
    pub(super) fn mcp_light(&self, m: &McpServer) -> (String, Rgba) {
        if !m.enabled {
            return ("Désactivé".into(), rgb(0x8e8e93));
        }
        match self.tries.get(&format!("mcp:{}", m.name)) {
            Some((_, _, d)) if d.ends_with('…') => ("Essai…".into(), c_muted()),
            Some((true, ms, _)) => (if *ms > 0 { format!("Connecté · {ms} ms") } else { "Connecté".into() }, c_success()),
            Some((false, _, _)) => ("Erreur".into(), c_danger()),
            None => {
                let st = self.service_state(&format!("MCP {}", m.name), true);
                (st.0.into(), st.1)
            }
        }
    }

    pub(super) fn gmail_state(&self) -> Option<(String, Rgba)> {
        let any = self.draft.mail.google_accounts.iter().any(|a| a.mail) || self.service_configured("gmail");
        any.then(|| {
            let st = self.service_state("Gmail", true);
            (if st.0 == "Connecté" { "Synchronisé".into() } else { st.0.into() }, st.1)
        })
    }

    pub(super) fn google_cal_state(&self) -> Option<(String, Rgba)> {
        self.draft.mail.google_accounts.iter().any(|a| a.calendar).then(|| ("Actif".into(), c_success()))
    }

    /// Gmail : les boîtes (Google ou IMAP) ; Google Agenda : les agendas. Chacun ne règle que lui-même.
    fn google_inspector(&mut self, v: GoogleView, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let accounts = self.draft.mail.google_accounts.clone();
        let primary = accounts.iter().find(|a| a.mail).map(|a| a.email.clone());
        let ready = self.sso_google != Some(false);
        let busy = self.google_busy;
        let mail = v == GoogleView::Gmail;
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut others: Vec<AnyElement> = Vec::new();
        for (i, a) in accounts.iter().enumerate() {
            let on = if mail { a.mail } else { a.calendar };
            let email = a.email.clone();
            if on {
                let mut tags = vec!["Google OAuth".to_string()];
                if mail {
                    if primary.as_deref() == Some(a.email.as_str()) {
                        tags.push("Principale".into());
                    }
                    tags.push("Vigile & Factures".into());
                }
                let other = if mail { a.calendar } else { a.mail };
                let out = small_button(SharedString::from(format!("g-rm-{mail}-{i}")), if other { "Retirer" } else { "Déconnecter" }, false).flex_none().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let e = email.clone();
                    // l'autre usage du compte (agenda ou mails) le garde relié
                    this.save_part(
                        move |s| {
                            if let Some(x) = s.mail.google_accounts.iter_mut().find(|x| x.email == e) {
                                if mail { x.mail = false } else { x.calendar = false }
                            }
                            s.mail.google_accounts.retain(|x| x.mail || x.calendar);
                        },
                        &[],
                        &[],
                    );
                    cx.notify();
                }));
                rows.push(account_row(&a.email, tags, if mail { self.gmail_state() } else { self.google_cal_state() }, out.into_any_element()));
            } else {
                let add = small_button(SharedString::from(format!("g-add-{mail}-{i}")), if mail { "+ Boîte" } else { "+ Agenda" }, false).flex_none().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let e = email.clone();
                    this.save_part(move |s| if let Some(x) = s.mail.google_accounts.iter_mut().find(|x| x.email == e) { if mail { x.mail = true } else { x.calendar = true } }, &[], &[]);
                    cx.notify();
                }));
                others.push(account_row(&a.email, vec!["Google OAuth".into()], None, add.into_any_element()));
            }
        }
        if mail && !self.draft.mail.gmail_address.is_empty() {
            let st = self.service_state("Gmail", self.service_configured("gmail"));
            let edit = small_button("imap-edit", "Modifier", false).flex_none().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.inspect(Dialog::Service("gmail"));
                cx.notify();
            }));
            rows.push(account_row(&self.draft.mail.gmail_address.clone(), vec!["IMAP manuel".into()], Some((st.0.into(), st.1)), edit.into_any_element()));
        }
        if rows.is_empty() {
            rows.push(div().py(px(14.0)).text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(if mail { "Aucune boîte reliée." } else { "Aucun agenda Google relié." }).into_any_element());
        }
        let label = if busy { "Connexion dans le navigateur…" } else if mail { "+ Ajouter une boîte Google" } else { "+ Ajouter un agenda Google" };
        let add = small_button("g-oauth", label, true).when(ready && !busy, |b| b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.link_google(cx)))).when(!ready || busy, |b| b.opacity(0.5).cursor_default());
        let mut out = vec![
            group(Some(if mail { "Boîtes connectées" } else { "Agendas connectés" }), rows, None),
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(add)
                .when(!ready, |d| d.child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child("Identifiants Google à régler dans Administration.")))
                .when(mail, |d| {
                    d.child(text_link("imap-manual", "+ Adresse IMAP manuelle").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.inspect(Dialog::Service("gmail"));
                        cx.notify();
                    })))
                })
                .into_any_element(),
        ];
        if !others.is_empty() {
            out.push(group(Some(if mail { "Comptes Google sans boîte suivie" } else { "Comptes Google sans agenda" }), others, None));
        }
        out.push(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child(if mail { "Tri par le Vigile et repérage des factures sur chaque boîte suivie." } else { "Rendez-vous à venir et conflits, en lecture seule." }).into_any_element());
        out
    }
}

/// Compte dans l'inspecteur : logo du fournisseur, adresse, voyant, pastilles ; action à droite.
fn account_row(email: &str, tags: Vec<String>, state: Option<(String, Rgba)>, action: AnyElement) -> AnyElement {
    // adresse IMAP manuelle : enveloppe neutre, pas le logo Google
    let icon = if tags.iter().any(|t| t == "IMAP manuel") { Brand::Mail } else { Brand::Google };
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .py(px(10.0))
        .child(div().flex_none().child(brand_icon(icon, 16.0)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().flex().items_center().gap(px(8.0)).child(div().min_w_0().truncate().text_size(px(13.0)).child(email.to_string())).when_some(state, |d, (t, c)| d.child(light(&t, c))))
                .child(div().flex().flex_wrap().gap(px(4.0)).children(tags.iter().map(|t| tag(t)))),
        )
        .child(action)
        .into_any_element()
}
