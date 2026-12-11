//! Services intégrés (Gmail, agenda, banque, Internet, marchés, GitHub, cartes, PetKit) et la page E-mails et agenda.

use super::*;

impl SettingsWindow {
    pub(super) fn connectors(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.fetch(Request::Medic);
        }
        if self.caps.is_none() {
            self.fetch(Request::Capabilities);
        }
        if self.sso_google.is_none() {
            self.fetch(Request::SsoProviders);
        }
        let mut out = vec![self.google_group(window, cx)];

        // sur le Mac du noyau : agenda et rappels (EventKit), Messages
        let caps = self.caps.clone().unwrap_or_default();
        let known = self.caps.is_some();
        let mut mac = Vec::new();
        let st = self.service_state("Agenda", self.service_configured("agenda"));
        let info = self.service_info("agenda").into_iter().next().unwrap_or_default();
        mac.push(if known && !caps.eventkit {
            line("▦", "Agenda et rappels du Mac", "Calendrier et Rappels du Mac du noyau", unavailable()).into_any_element()
        } else {
            self.connection_card("agenda", "▦", rgb(0), "Agenda", "Agendas du Mac, iCloud ou adresse iCal", vec![info], st, Dialog::Service("agenda"), window, cx)
        });
        let imsg = self.draft.text.imessage_from.clone();
        mac.push(if known && !caps.imessage {
            line("✉", "iMessage", "Messages du Mac du noyau", unavailable()).into_any_element()
        } else {
            let go = small_button("cfg-imsg", if imsg.is_empty() { "Configurer" } else { "Modifier" }, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Phone;
                cx.notify();
            }));
            line("✉", "iMessage", if imsg.is_empty() { "Alfred vous répond dans Messages" } else { &imsg }, go).into_any_element()
        });
        out.push(group(Some("Sur le Mac du noyau"), mac, None));

        // services : ceux du serveur (Internet, cartes, PetKit) sont réglés par l'administrateur
        let admin = self.admin;
        let mut rows = Vec::new();
        for (id, title, glyph, tint, purpose, medic, _) in SERVICES.into_iter().filter(|s| s.0 != "gmail" && s.0 != "agenda" && (admin || !matches!(s.0, "internet" | "cartes" | "petkit"))) {
            let st = self.service_state(medic, self.service_configured(id));
            let info = self.service_info(id);
            rows.push(self.connection_card(id, glyph, rgb(tint), title, purpose, info, st, Dialog::Service(id), window, cx));
        }
        out.push(group(Some("Services"), rows, None));
        out.push(
            text_link("to-mcp", "Un autre service ? Ajoutez un outil MCP ›")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.page = Page::Mcp;
                    cx.notify();
                }))
                .into_any_element(),
        );
        out
    }

    /// Comptes Google : un bouton pour en relier un (OAuth dans le navigateur), puis une ligne par compte avec ses
    /// mails et son agenda ; l'adresse IMAP manuelle en dernier recours.
    fn google_group(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let accounts = self.draft.mail.google_accounts.clone();
        let ready = self.sso_google != Some(false);
        let busy = self.google_busy;
        let connect = div()
            .id("google-connect")
            .h(px(32.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(8.0))
            .border(px(ds::BORDER))
            .border_color(P.secondary_border)
            .bg(P.secondary_fill)
            .text_size(px(ds::CAPTION.size))
            .font_weight(FontWeight::MEDIUM)
            .text_color(P.secondary_text)
            .child(crate::design::icons::brand_icon(crate::design::icons::Brand::Google, 14.0))
            .child(if busy { "Connexion dans le navigateur…" } else { "Connecter un compte Google" })
            .when(ready && !busy, |d| {
                d.cursor_pointer().hover(|s| s.bg(P.secondary_hover)).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.link_google(cx)))
            })
            .when(!ready, |d| d.opacity(0.5));
        let primary = accounts.iter().find(|a| a.mail).map(|a| a.email.clone());
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, a) in accounts.iter().enumerate() {
            let (mail, cal, email) = (a.mail, a.calendar, a.email.clone());
            let sub = if primary.as_deref() == Some(a.email.as_str()) { "Boîte principale : recherche, brouillons, envois" } else if a.mail { "Mails surveillés : Vigile et factures" } else { "" };
            let right = div()
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(labeled_toggle(SharedString::from(format!("g-mail-{i}")), "Mails", mail).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.save_part(move |s| if let Some(x) = s.mail.google_accounts.get_mut(i) { x.mail = !mail }, &[], &[]);
                    cx.notify();
                })))
                .child(labeled_toggle(SharedString::from(format!("g-cal-{i}")), "Agenda", cal).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.save_part(move |s| if let Some(x) = s.mail.google_accounts.get_mut(i) { x.calendar = !cal }, &[], &[]);
                    cx.notify();
                })))
                .child(small_button(SharedString::from(format!("g-out-{i}")), "Déconnecter", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let e = email.clone();
                    this.save_part(move |s| s.mail.google_accounts.retain(|x| x.email != e), &[], &[]);
                    this.toast = Some((format!("{email} déconnecté."), false));
                    cx.notify();
                })));
            rows.push(line(crate::design::icons::brand_icon(crate::design::icons::Brand::Google, 16.0), &a.email, sub, right).into_any_element());
        }
        // connexion manuelle (mot de passe d'application) : une ligne si elle sert, sinon un lien discret
        let manual = !self.draft.mail.gmail_address.is_empty();
        if manual {
            let st = self.service_state("Gmail", self.service_configured("gmail"));
            let addr = self.draft.mail.gmail_address.clone();
            rows.push(self.connection_card("gmail", "✉", rgb(0), &addr, "", vec!["IMAP · mot de passe d'application".into()], st, Dialog::Service("gmail"), window, cx));
        }
        if rows.is_empty() {
            rows.push(line("", if ready { "Aucun compte relié" } else { "Connexion Google pas encore ouverte" }, if ready { "Mails (Vigile, factures) et agenda, en un clic." } else { "L'administrateur règle d'abord les identifiants Google (Administration)." }, div()).into_any_element());
        }
        let mut el = div().flex().flex_col().child(group_action("Comptes Google", connect, rows, None));
        if !manual {
            let opened = self.dialog == Some(Dialog::Service("gmail"));
            el = el.child(text_link("imap-manual", if opened { "Connexion IMAP manuelle ▾" } else { "Connexion IMAP manuelle ›" }).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if opened {
                    this.close_dialog(false);
                } else {
                    if this.dialog.is_some() {
                        this.close_dialog(false);
                    }
                    this.open_dialog(Dialog::Service("gmail"));
                }
                cx.notify();
            })));
            if let Some(p) = self.inline_panel(Dialog::Service("gmail"), window, cx) {
                el = el.child(p);
            }
        }
        el.into_any_element()
    }

    /// Relie un compte Google : la fenêtre de Google s'ouvre dans le navigateur ; au retour, le noyau reconstruit
    /// le profil et les réglages sont relus.
    fn link_google(&mut self, cx: &mut Context<Self>) {
        let add = !self.draft.mail.google_accounts.is_empty();
        let fut = crate::live::link_google(self.remote.clone(), add);
        self.google_busy = true;
        self.toast = None;
        cx.spawn(async move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
            let r = fut.await;
            let ok = r.is_ok();
            let _ = this.update(cx, |w, cx| {
                w.google_busy = false;
                w.toast = Some(match r {
                    Ok(email) => (format!("{email} relié. Alfred lit ses mails et son agenda d'ici quelques secondes."), false),
                    Err(e) => (e, true),
                });
                cx.notify();
            });
            if ok {
                // le profil se reconstruit : réglages relus une fois la liaison rouverte
                cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
                let _ = this.update(cx, |w, _| w.send(Request::Settings));
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn service_configured(&self, id: &str) -> bool {
        let s = &self.draft;
        let has = |n: &str| self.secrets.contains(n) || self.pending_secrets.contains_key(n);
        match id {
            "gmail" => !s.mail.gmail_address.is_empty() && has(names::GMAIL_APP_PASSWORD),
            "agenda" => s.calendar.source == CalendarSource::Mac || has(names::CALENDAR_ICS_URL) || self.medic.as_ref().is_some_and(|m| m.checks.iter().any(|c| c.group == "connecteurs" && c.name == "Agenda")),
            "banque" => (has(names::GOCARDLESS_SECRET_ID) && has(names::GOCARDLESS_SECRET_KEY) && !s.bank.account_ids.is_empty()) || (!s.bank.enablebanking_app_id.is_empty() && has(names::ENABLEBANKING_KEY)),
            "internet" => self.engines_view().iter().any(|e| e.enabled && (!e.needs_key || has(&e.key_name()))),
            "marches" => !s.markets.watchlist.is_empty(),
            "github" => has(names::GITHUB_TOKEN),
            "cartes" => true, // serveurs publics sans clé ; Navitia en plus
            "petkit" => has(names::PETKIT_EMAIL) && has(names::PETKIT_PASSWORD),
            _ => false,
        }
    }

    /// Banques Enable Banking : celles reliées (fin de l'accès), et en relier ou renouveler une.
    pub(super) fn bank_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.bank_links.is_none() {
            self.bank_links = Some(Vec::new());
            self.fetch(Request::BankLinks);
        }
        let mut rows: Vec<AnyElement> = self
            .bank_links
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|b| row(&b.bank, &format!("{} compte{} · accès jusqu'au {}", b.accounts, if b.accounts > 1 { "s" } else { "" }, fr_date(&b.until)), div()))
            .collect();
        let commit: Commit = Rc::new(|this, v| {
            this.bank_name = v.trim().to_string();
            Ok(())
        });
        let input = self.input("bank-name", "", "Revolut, Société Générale…", false, commit, window, cx);
        let link = small_button("bank-link", "Relier…", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            if !this.bank_name.is_empty() {
                this.send(Request::BankLink { bank: this.bank_name.clone(), country: "FR".into() });
            }
            cx.notify();
        }));
        rows.push(row("Relier ou renouveler une banque", "Son nom tel qu'Enable Banking le connaît ; l'accord s'ouvre dans le navigateur.", div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(link)));
        if let Some(bank) = self.bank_waiting.clone() {
            let commit: Commit = Rc::new(|this, v| {
                this.bank_return = v.trim().to_string();
                Ok(())
            });
            let input = self.input("bank-return", "", "https://localhost/akastan?…", true, commit, window, cx);
            let done = small_button("bank-code", "Valider", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if !this.bank_return.is_empty() {
                    this.send(Request::BankCode { url: this.bank_return.clone() });
                    this.bank_waiting = None;
                    this.bank_links = None; // relue après l'enregistrement
                }
                cx.notify();
            }));
            rows.push(row(&format!("Adresse de retour ({bank})"), "À la fin, la page « localhost » ne s'affiche pas : copiez son adresse ici.", div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(done)));
        }
        rows.push(self.stepper_row("bank-poll", "Lecture toutes les", "La plupart des banques limitent à 4 lectures par jour et par compte.", self.draft.bank.poll_minutes as f64, 60.0, 1440.0, 30.0, " min", |s, v| s.bank.poll_minutes = v as u32, cx));
        rows
    }

    /// Champs d'un service intégré (dans sa fenêtre de configuration).
    pub(super) fn service_rows(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> (Vec<AnyElement>, Option<&'static str>) {
        let s = self.draft.clone();
        match id {
            "gmail" => (vec![
                self.text_row("gmail", "Adresse Gmail", "Courrier reçu en temps réel.", s.mail.gmail_address.clone(), |s, v| s.mail.gmail_address = v, window, cx),
                self.secret_row(names::GMAIL_APP_PASSWORD.into(), "Mot de passe d'application", window, cx),
                self.list_row("std-senders", "Courrier ordinaire", "Expéditeurs que le Vigile ne lit pas en détail (lettres d'information, notifications).", &s.mail.standard_senders, |s, v| s.mail.standard_senders = v, window, cx),
            ], Some("Mot de passe d'application : myaccount.google.com › Sécurité › Mots de passe des applications (validation en deux étapes requise).")),
            "agenda" => {
                let cal = match s.calendar.source {
                    CalendarSource::Auto => "auto",
                    CalendarSource::Mac => "mac",
                    CalendarSource::Ics => "ics",
                };
                (vec![
                    self.segmented_row("cal", "Source", "« Mac » lit tous les agendas configurés sur le Mac du noyau (iCloud, Google…).", &[("auto", "Automatique"), ("mac", "Mac"), ("ics", "iCal")], cal, |s, v| {
                        s.calendar.source = match v {
                            "mac" => CalendarSource::Mac,
                            "ics" => CalendarSource::Ics,
                            _ => CalendarSource::Auto,
                        }
                    }, cx),
                    self.secret_row(names::CALENDAR_ICS_URL.into(), "Adresse iCal secrète", window, cx),
                    self.list_row("cal-excl", "Agendas ignorés", "Noms d'agendas du Mac qu'Alfred ne lit pas (Anniversaires, Jours fériés…).", &s.calendar.mac_exclude, |s, v| s.calendar.mac_exclude = v, window, cx),
                ], Some("L'adresse iCal secrète se trouve dans les réglages de partage de votre agenda."))
            }
            "banque" if !s.bank.enablebanking_app_id.is_empty() => (self.bank_rows(window, cx), Some("Accès en lecture seule à vos comptes (Enable Banking, DSP2). Chaque banque donne son accord pour 180 jours environ ; renouvelez-le ici.")),
            "banque" => (vec![
                self.secret_row(names::GOCARDLESS_SECRET_ID.into(), "Identifiant GoCardless", window, cx),
                self.secret_row(names::GOCARDLESS_SECRET_KEY.into(), "Clé GoCardless", window, cx),
                self.text_row("bank-acc", "Comptes", "Identifiants de comptes GoCardless, séparés par des virgules (obtenus en reliant la banque).", s.bank.account_ids.join(", "), |s, v| s.bank.account_ids = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(), window, cx),
                self.stepper_row("bank-poll", "Lecture toutes les", "La plupart des banques limitent à 4 lectures par jour et par compte.", s.bank.poll_minutes as f64, 60.0, 1440.0, 30.0, " min", |s, v| s.bank.poll_minutes = v as u32, cx),
            ], Some("Seuil d'alerte dans Général › Alertes de trésorerie. Accès en lecture seule à vos comptes (GoCardless Bank Account Data).")),
            "internet" => (self.engine_rows(window, cx), Some("Moteurs essayés de haut en bas : si l'un échoue, le suivant prend le relais. Ce qui vient du web demande votre accord avant toute action. La lecture de pages marche sans moteur.")),
            "marches" => (vec![
                self.text_row("watch", "Valeurs suivies", "Symboles séparés par des virgules : AIR.PA, ^FCHI, EURUSD=X, BTC-EUR…", s.markets.watchlist.join(", "), |s, v| s.markets.watchlist = v.split(',').map(|x| x.trim().to_uppercase()).filter(|x| !x.is_empty()).collect(), window, cx),
                self.stepper_row("mkt-alert", "Alerte de variation", "Une valeur qui bouge plus que cela dans la journée remonte au Vigile.", s.markets.alert_pct, 1.0, 50.0, 0.5, " %", |s, v| s.markets.alert_pct = v, cx),
            ], Some("Yahoo Finance (API publique non officielle, sans clé) ; seuls les symboles partent.")),
            "cartes" => (vec![
                self.secret_row(names::NAVITIA_API_KEY.into(), "Clé Navitia (transports en commun)", window, cx),
                self.secret_row(names::MAPTILER_KEY.into(), "Clé MapTiler (carte sombre)", window, cx),
                self.text_row("maps-contact", "Contact pour Nominatim", "Adresse e-mail envoyée avec chaque recherche d'adresse, comme le demande la charte d'OpenStreetMap (facultatif).", s.maps.contact.clone(), |s, v| s.maps.contact = v.trim().to_string(), window, cx),
                self.text_row("maps-nominatim", "Serveur d'adresses (Nominatim)", "", s.maps.nominatim_url.clone(), |s, v| s.maps.nominatim_url = v.trim().to_string(), window, cx),
                self.text_row("maps-osrm", "Serveur d'itinéraires (OSRM)", "{profil} devient car, bike ou foot.", s.maps.osrm_url.clone(), |s, v| s.maps.osrm_url = v.trim().to_string(), window, cx),
                self.text_row("maps-overpass", "Serveur de lieux (Overpass)", "", s.maps.overpass_url.clone(), |s, v| s.maps.overpass_url = v.trim().to_string(), window, cx),
            ], Some("OpenStreetMap fonctionne sans clé. Avec une clé MapTiler (cloud.maptiler.com), les cartes du HUD passent en sombre ; MapTiler voit alors la zone affichée. Clé Navitia gratuite sur navitia.io (SNCF, TCL et la plupart des réseaux). Seules les adresses demandées partent.")),
            "petkit" => (vec![
                self.secret_row(names::PETKIT_EMAIL.into(), "E-mail du compte PetKit", window, cx),
                self.secret_row(names::PETKIT_PASSWORD.into(), "Mot de passe PetKit", window, cx),
            ], Some("Conseil : créez un compte PetKit pour Alfred et partagez-lui la litière depuis l'application (Partage familial) ; se connecter avec votre compte principal peut déconnecter votre téléphone. Le mot de passe part haché, en HTTPS, vers le serveur européen de PetKit.")),
            "github" => (vec![
                self.text_row("ghlogin", "Identifiant", "", s.github.login.clone(), |s, v| s.github.login = v, window, cx),
                self.secret_row(names::GITHUB_TOKEN.into(), "Jeton d'accès", window, cx),
                self.stepper_row("gh-poll", "Lecture toutes les", "", s.github.poll_minutes as f64, 1.0, 120.0, 1.0, " min", |s, v| s.github.poll_minutes = v as u32, cx),
                self.stepper_row("gh-hook", "Port des webhooks", "0 = désactivé. Signature HMAC obligatoire (secret ci-dessous).", s.github.webhook_port as f64, 0.0, 65535.0, 1.0, "", |s, v| s.github.webhook_port = v as u16, cx),
                self.secret_row(names::GITHUB_WEBHOOK_SECRET.into(), "Secret des webhooks", window, cx),
            ], Some("Jeton à créer sur github.com › Settings › Developer settings (droits : notifications, repo en lecture).")),
            _ => (Vec::new(), None),
        }
    }

    /// État d'un service d'après Alfred Medic (sinon d'après sa configuration).
    /// « Connecté » seulement après un vrai échange réussi ; configuré mais pas encore joint : « Prêt ».
    pub(super) fn service_state(&self, medic_name: &str, configured: bool) -> (&'static str, Rgba, String) {
        if !configured {
            return ("À configurer", rgb(0x8e8e93), String::new());
        }
        if let Some(c) = self.medic.as_ref().and_then(|m| m.checks.iter().find(|c| c.group == "connecteurs" && c.name == medic_name)) {
            return match c.health {
                Health::Ok if c.latency_ms.is_none() => ("Prêt", rgb(0x64d2ff), c.detail.clone()),
                Health::Ok => ("Connecté", c_success(), c.detail.clone()),
                Health::Warn => ("À vérifier", c_warning(), c.detail.clone()),
                Health::Down => ("Erreur", c_danger(), c.detail.clone()),
                Health::Off => ("Désactivé", rgb(0x8e8e93), c.detail.clone()),
            };
        }
        ("Configuré", rgb(0x64d2ff), String::new())
    }

    /// Infos du moment d'un service intégré (sans secret).
    pub(super) fn service_info(&self, id: &str) -> Vec<String> {
        let s = &self.draft;
        let has = |n: &str| self.secrets.contains(n);
        match id {
            "gmail" => vec![if s.mail.gmail_address.is_empty() { "Aucune adresse".into() } else { s.mail.gmail_address.clone() }],
            "agenda" => vec![match s.calendar.source {
                CalendarSource::Mac => "Agendas du Mac".into(),
                CalendarSource::Ics => "Adresse iCal".into(),
                CalendarSource::Auto if has(names::CALENDAR_ICS_URL) => "Automatique · adresse iCal".into(),
                CalendarSource::Auto => "Automatique · agendas du Mac s'ils sont autorisés".into(),
            }],
            "banque" => vec![format!("{} compte(s) · alerte sous {:.0} €", s.bank.account_ids.len(), s.finance.treasury_threshold)],
            "internet" => {
                let e: Vec<String> = self.engines_view().into_iter().filter(|e| e.enabled).map(|e| e.label).collect();
                vec![if e.is_empty() { "Lecture de pages seulement".into() } else { format!("Moteurs : {}", e.join(" › ")) }]
            }
            "marches" => vec![if s.markets.watchlist.is_empty() { "Aucune valeur suivie".into() } else { format!("{} · alerte à {} %", s.markets.watchlist.iter().take(4).cloned().collect::<Vec<_>>().join(", "), s.markets.alert_pct) }],
            "github" => vec![if s.github.login.is_empty() { "Aucun compte".into() } else { format!("@{}", s.github.login) }],
            "petkit" => vec![if has(names::PETKIT_EMAIL) { "Compte renseigné".into() } else { "Aucun compte".into() }],
            "cartes" => vec![if has(names::NAVITIA_API_KEY) { "OpenStreetMap · transports en commun".into() } else { "OpenStreetMap · sans transports en commun".into() }],
            _ => Vec::new(),
        }
    }

    /// Anciennes clés Staan / Brave vues comme des moteurs (tant qu'aucun moteur n'est enregistré).
    pub(super) fn legacy_engines(&self) -> Vec<SearchEngine> {
        ["staan", "brave"].into_iter().map(SearchEngine::preset).filter(|e| self.secrets.contains(&e.key_name())).collect()
    }

    /// Moteur `id` enregistré tel qu'il est dans le brouillon (ou retiré s'il n'y est plus), dans l'ordre du
    /// brouillon ; les autres moteurs gardent leur version enregistrée.
    pub(super) fn save_engine(&mut self, id: &str, deletes: &[String]) {
        let order: Vec<String> = self.draft.search.engines.iter().map(|e| e.id.clone()).collect();
        let eng = self.draft.search.engines.iter().find(|e| e.id == id).cloned();
        let legacy = self.legacy_engines();
        let key: Vec<String> = eng.iter().map(|e| e.key_name()).collect();
        self.save_part(
            move |s| {
                if s.search.engines.is_empty() {
                    s.search.engines = legacy.clone();
                }
                let saved = s.search.engines.clone();
                s.search.engines = order.iter().filter_map(|i| if eng.as_ref().is_some_and(|e| &e.id == i) { eng.clone() } else { saved.iter().find(|x| &x.id == i).cloned() }).collect();
            },
            &key,
            deletes,
        );
    }

    /// Moteurs affichés : ceux des réglages, sinon les anciennes clés Staan / Brave.
    pub(super) fn engines_view(&self) -> Vec<SearchEngine> {
        if !self.draft.search.engines.is_empty() {
            return self.draft.search.engines.clone();
        }
        let has = |n: &str| self.secrets.contains(n) || self.pending_secrets.contains_key(n);
        ["staan", "brave"].into_iter().map(SearchEngine::preset).filter(|e| has(&e.key_name())).collect()
    }

    /// Liste des moteurs de recherche : ordre, activation, clé, description de l'API ; ajout depuis un modèle.
    pub(super) fn engine_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let engines = self.draft.search.engines.clone();
        let n = engines.len();
        let mut out = Vec::new();
        if engines.is_empty() {
            out.push(div().px(px(14.0)).py(px(14.0)).text_size(px(12.0)).text_color(c_muted()).child("Aucun moteur : Alfred lit les pages qu'on lui donne mais ne cherche pas. Ajoutez-en un ci-dessous.").into_any_element());
        }
        for (i, e) in engines.iter().enumerate() {
            let enabled = e.enabled;
            let help = SEARCH_PRESETS.iter().find(|p| p.0 == e.id.split('-').next().unwrap_or_default()).map_or("", |p| p.2);
            let saved = { let l = if self.settings.search.engines.is_empty() { self.legacy_engines() } else { self.settings.search.engines.clone() }; l.into_iter().find(|x| x.id == e.id) };
            let changed = saved.as_ref() != Some(e) || self.pending_secrets.contains_key(&e.key_name());
            let eid = e.id.clone();
            let head = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(14.0))
                .py(px(10.0))
                .child(div().text_size(px(12.0)).text_color(c_muted()).child(format!("{}.", i + 1)))
                .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).truncate().child(e.label.clone())).child(div().text_size(px(11.0)).text_color(c_muted()).child(help.to_string())))
                .child({
                    let id = eid.clone();
                    let known = saved.is_some();
                    toggle(SharedString::from(format!("eng-on-{i}")), enabled).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let _ = this.edit(|s| if let Some(e) = s.search.engines.get_mut(i) { e.enabled = !enabled });
                        if known {
                            // activer / couper : enregistré tout de suite
                            let (id, legacy) = (id.clone(), this.legacy_engines());
                            this.save_part(move |s| {
                                if s.search.engines.is_empty() {
                                    s.search.engines = legacy.clone();
                                }
                                if let Some(e) = s.search.engines.iter_mut().find(|e| e.id == id) {
                                    e.enabled = !enabled;
                                }
                            }, &[], &[]);
                        }
                        cx.notify();
                    }))
                })
                .when(i > 0, |d| {
                    d.child(small_button(SharedString::from(format!("eng-up-{i}")), "↑", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let _ = this.edit(|s| s.search.engines.swap(i, i - 1));
                        this.save_engine("", &[]); // l'ordre seul
                        this.fields.retain(|k, _| !k.starts_with("eng:"));
                        cx.notify();
                    })))
                })
                .when(i + 1 < n, |d| {
                    d.child(small_button(SharedString::from(format!("eng-down-{i}")), "↓", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let _ = this.edit(|s| s.search.engines.swap(i, i + 1));
                        this.save_engine("", &[]);
                        this.fields.retain(|k, _| !k.starts_with("eng:"));
                        cx.notify();
                    })))
                })
                .child(if changed {
                    let id = eid.clone();
                    small_button(SharedString::from(format!("eng-save-{i}")), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_engine(&id, &[]);
                        cx.notify();
                    })).into_any_element()
                } else {
                    pill("✓ Enregistré", c_success())
                })
                .child({
                    let id = eid.clone();
                    small_button(SharedString::from(format!("eng-rm-{i}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let key = this.draft.search.engines.iter().find(|e| e.id == id).map(|e| e.key_name());
                        let _ = this.edit(|s| s.search.engines.retain(|e| e.id != id));
                        this.save_engine(&id, key.as_slice());
                        this.fields.retain(|k, _| !k.starts_with("eng:"));
                        cx.notify();
                    }))
                })
                .into_any_element();
            let mut rows = vec![head];
            let custom = e.id.starts_with("moteur") || e.id.starts_with("custom");
            if custom || e.id.starts_with("searxng") || e.id.starts_with("google") {
                rows.push(self.engine_field(i, "url", "Adresse", "HTTPS ; {q} = la requête, {key} = la clé.", &e.url, |e, v| e.url = v, window, cx));
            }
            if e.needs_key {
                rows.push(self.secret_row(e.key_name(), "Clé", window, cx));
            }
            let mut adv = vec![
                self.engine_field(i, "label", "Nom", "", &e.label, |e, v| e.label = v, window, cx),
                self.engine_field(i, "method", "Méthode", "GET ou POST.", &e.method, |e, v| e.method = v.to_uppercase(), window, cx),
                self.engine_field(i, "body", "Corps (POST)", "JSON avec {q}.", &e.body, |e, v| e.body = v, window, cx),
                self.engine_field(i, "auth", "En-tête de la clé", "Exemple : Authorization (vide : clé dans l'adresse ou aucune).", &e.auth_header, |e, v| e.auth_header = v, window, cx),
                self.engine_field(i, "authv", "Valeur de l'en-tête", "Exemple : Bearer {key}.", &e.auth_value, |e, v| e.auth_value = v, window, cx),
                self.engine_field(i, "results", "Liste des résultats", "Chemin dans la réponse JSON : web.results, items, organic…", &e.results, |e, v| e.results = v, window, cx),
                self.engine_field(i, "title", "Titre", "Champ de chaque résultat.", &e.title, |e, v| e.title = v, window, cx),
                self.engine_field(i, "link", "Adresse du résultat", "url, link…", &e.link, |e, v| e.link = v, window, cx),
                self.engine_field(i, "snippet", "Extrait", "snippet, content… (a+b pour plusieurs).", &e.snippet, |e, v| e.snippet = v, window, cx),
                self.engine_field(i, "image", "Image", "Facultatif : thumbnail.src…", &e.image, |e, v| e.image = v, window, cx),
            ];
            if !custom && !e.id.starts_with("searxng") && !e.id.starts_with("google") {
                adv.insert(1, self.engine_field(i, "url", "Adresse", "HTTPS ; {q} = la requête, {key} = la clé.", &e.url, |e, v| e.url = v, window, cx));
            }
            let needs = e.needs_key;
            adv.push(row(
                "Demande une clé",
                "La clé va dans le coffre du noyau et ne part que vers ce moteur.",
                toggle(SharedString::from(format!("eng-key-{i}")), needs).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| if let Some(e) = s.search.engines.get_mut(i) { e.needs_key = !needs });
                    cx.notify();
                })),
            ));
            if custom {
                rows.extend(adv);
            } else {
                rows.push(self.advanced(&format!("eng-{i}-{}", e.id), adv, cx));
            }
            out.push(div().flex().flex_col().children(rows).into_any_element());
        }
        let mut add = div().flex().flex_wrap().gap(px(6.0)).px(px(14.0)).py(px(12.0)).child(div().w_full().text_size(px(12.0)).text_color(c_muted()).child("Ajouter un moteur :"));
        for (kind, label, _) in SEARCH_PRESETS {
            add = add.child(small_button(SharedString::from(format!("eng-add-{kind}")), label, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let mut e = SearchEngine::preset(kind);
                let base = e.id.clone();
                let mut k = 2;
                while this.draft.search.engines.iter().any(|x| x.id == e.id) {
                    e.id = format!("{base}-{k}");
                    k += 1;
                }
                let _ = this.edit(|s| s.search.engines.push(e));
                cx.notify();
            })));
        }
        out.push(add.into_any_element());
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn engine_field(&mut self, i: usize, f: &str, title: &str, caption: &str, value: &str, write: fn(&mut SearchEngine, String), window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = self.draft.search.engines.get(i).map(|e| e.id.clone()).unwrap_or_default();
        let commit: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(e) = s.search.engines.get_mut(i) { write(e, v.trim().to_string()) }));
        let input = self.input(&format!("eng:{id}:{f}"), value, "", false, commit, window, cx);
        row(title, caption, div().w(px(280.0)).child(input))
    }
}
