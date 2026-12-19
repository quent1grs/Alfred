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
        let server = self.scope_server && self.admin;
        // Autorisations Mac : les permissions et les apps que l'apprentissage ne regarde pas
        if self.svc_tab == 2 && !server {
            let ex = self.draft.learning.exclude_apps.clone();
            return vec![
                self.permissions_group(cx),
                group(Some("Apprentissage"), vec![self.chips_row("svc-excl", "Apps exclues", "Jamais regardées.", &ex, |s, v| s.learning.exclude_apps = v, window, cx)], None),
            ];
        }
        let caps = self.caps.clone().unwrap_or_default();
        let known = self.caps.is_some();
        let ready = self.sso_google != Some(false);
        let accounts = self.draft.mail.google_accounts.clone();
        let mut active: Vec<AnyElement> = Vec::new();
        let mut catalog: Vec<AnyElement> = Vec::new();
        let connect_google = move |this: &mut Self, cx: &mut Context<Self>| {
            if ready {
                this.link_google(cx);
            } else {
                this.inspect_google(GoogleView::Gmail); // l'inspecteur dit quoi régler d'abord
            }
        };
        if !server && accounts.is_empty() && !self.service_configured("gmail") {
            // aucun compte Google : un seul bouton, Gmail et l'agenda ensemble, sans clé à saisir (la fenêtre de
            // Google s'ouvre ; au retour, Alfred s'en sert tout de suite, sans redémarrer)
            let busy = self.google_busy;
            let text = if busy { "Connexion en cours : validez dans la fenêtre de Google." } else { "Gmail et l'agenda en un clic. Non connecté." };
            catalog.push(self.catalog_card("google", app_logo("", true), "Google", text, (!busy).then(|| Box::new(connect_google) as Connect), cx));
        } else if !server {
            // Gmail : les boîtes ; Google Agenda : les agendas (chacun ne règle que lui-même)
            let manual = self.service_configured("gmail");
            let mut tags: Vec<String> = accounts.iter().filter(|a| a.mail).map(|a| a.email.clone()).collect();
            if let Some(first) = tags.first_mut() {
                *first = format!("{first} · Principale");
            }
            if manual {
                tags.push(format!("{} · IMAP manuel", self.draft.mail.gmail_address));
            }
            if !tags.is_empty() {
                let quick = small_button("q-box", "+ Boîte", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    connect_google(this, cx);
                    cx.notify();
                }));
                let st = self.gmail_state();
                active.push(self.svc_line("gmail", app_logo("", true), "Gmail", tags, st, Some(quick.into_any_element()), self.google_view == Some(GoogleView::Gmail), |this| this.inspect_google(GoogleView::Gmail), cx));
            } else {
                catalog.push(self.catalog_card("gmail", app_logo("", true), "Gmail", "Boîtes triées par le Vigile, factures repérées.", Some(Box::new(connect_google)), cx));
            }
            let cal: Vec<String> = accounts.iter().filter(|a| a.calendar).map(|a| a.email.clone()).collect();
            if !cal.is_empty() {
                let quick = small_button("q-cal", "+ Agenda", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.inspect_google(GoogleView::Calendar);
                    cx.notify();
                }));
                let st = self.google_cal_state();
                active.push(self.svc_line("gcal", app_logo("", true), "Google Agenda", cal, st, Some(quick.into_any_element()), self.google_view == Some(GoogleView::Calendar), |this| this.inspect_google(GoogleView::Calendar), cx));
            } else {
                catalog.push(self.catalog_card("gcal", app_logo("", true), "Google Agenda", "Rendez-vous et conflits, en lecture seule.", Some(Box::new(connect_google)), cx));
            }
        }
        // services du profil, ou du serveur (Internet, cartes, PetKit : l'administrateur)
        for (id, title, glyph, _tint, purpose, medic, _) in SERVICES.into_iter().filter(|s| s.0 != "gmail" && matches!(s.0, "internet" | "cartes" | "petkit") == server) {
            let unavailable_here = id == "agenda" && known && !caps.eventkit && !self.draft.calendar.source.eq(&CalendarSource::Ics);
            let configured = self.service_configured(id) && !(id == "cartes" && !self.admin);
            if configured && !unavailable_here {
                let st = self.service_state(medic, true);
                let tags: Vec<String> = self.service_info(id).into_iter().filter(|l| !l.is_empty()).take(2).collect();
                let d = Dialog::Service(id);
                let selected = self.google_view.is_none() && self.dialog.as_ref() == Some(&d);
                active.push(self.svc_line(id, app_logo(glyph, false), title, tags, Some((st.0.to_string(), st.1)), None, selected, move |this| this.inspect(d.clone()), cx));
            } else {
                let d = Dialog::Service(id);
                let go: Option<Connect> = if unavailable_here { None } else { Some(Box::new(move |this: &mut Self, _: &mut Context<Self>| this.inspect(d.clone()))) };
                catalog.push(self.catalog_card(id, app_logo(glyph, false), title, purpose, go, cx));
            }
        }
        if !server {
            let imsg = !self.draft.text.imessage_from.is_empty();
            if !imsg {
                let go: Option<Connect> = if known && !caps.imessage {
                    None
                } else {
                    Some(Box::new(|this: &mut Self, _: &mut Context<Self>| {
                        this.svc_tab = 0; // réglé dans Téléphone et messages, sous la liste
                        this.page = Page::Phone;
                    }))
                };
                catalog.push(self.catalog_card("imessage", app_logo("✉", false), "iMessage", "Alfred vous répond dans Messages.", go, cx));
            }
        }
        // Actifs et Catalogue : même grille de cartes, 2 colonnes, 1 sous 640 px de liste
        let win_w = window.viewport_size().width / px(1.0);
        let list_w = (win_w - 220.0 - 56.0).min(880.0 - 56.0);
        let cols = if list_w < 640.0 { 1 } else { 2 };
        if self.svc_tab == 1 {
            return vec![div().grid().grid_cols(cols).gap(px(12.0)).children(catalog).into_any_element()];
        }
        if active.is_empty() {
            return vec![group(
                None,
                vec![line("", "Aucun service connecté", "Voir le catalogue disponible.", small_button("to-cat", "Catalogue", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.svc_tab = 1;
                    cx.notify();
                })))
                .into_any_element()],
                None,
            )];
        }
        vec![div().grid().grid_cols(cols).gap(px(12.0)).children(active).into_any_element()]
    }

    /// Relie un compte Google : la fenêtre de Google s'ouvre dans le navigateur du système ; au retour, le noyau
    /// monte le compte à chaud (même chemin qu'à la voix) et les réglages sont relus.
    pub(super) fn link_google(&mut self, cx: &mut Context<Self>) {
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
                    Ok(email) => (format!("{email} connecté : Alfred s'en sert tout de suite."), false),
                    Err(e) => (e, true),
                });
                cx.notify();
            });
            if ok {
                // compte monté à chaud : réglages relus (liste des comptes, état)
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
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
        rows.push(row("Relier ou renouveler une banque", "Nom chez Enable Banking ; accord dans le navigateur.", div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(link)));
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
            rows.push(row(&format!("Adresse de retour ({bank})"), "Collez ici l'adresse de la page « localhost » finale.", div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(done)));
        }
        rows.push(self.stepper_row("bank-poll", "Lecture toutes les", "4 lectures par jour et par compte, en général.", self.draft.bank.poll_minutes as f64, 60.0, 1440.0, 30.0, " min", |s, v| s.bank.poll_minutes = v as u32, cx));
        rows
    }

    /// Champs d'un service intégré (dans sa fenêtre de configuration).
    pub(super) fn service_rows(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> (Vec<AnyElement>, Option<&'static str>) {
        let s = self.draft.clone();
        match id {
            "gmail" => (vec![
                self.text_row("gmail", "Adresse Gmail", "Courrier reçu en temps réel.", s.mail.gmail_address.clone(), |s, v| s.mail.gmail_address = v, window, cx),
                self.secret_row(names::GMAIL_APP_PASSWORD.into(), "Mot de passe d'application", window, cx),
                self.list_row("std-senders", "Courrier ordinaire", "Expéditeurs que le Vigile survole (lettres, notifications).", &s.mail.standard_senders, |s, v| s.mail.standard_senders = v, window, cx),
            ], Some("À créer sur myaccount.google.com › Sécurité.")),
            "agenda" => {
                let cal = match s.calendar.source {
                    CalendarSource::Auto => "auto",
                    CalendarSource::Mac => "mac",
                    CalendarSource::Ics => "ics",
                };
                (vec![
                    self.segmented_row("cal", "Source", "« Mac » : tous les agendas du Mac du noyau.", &[("auto", "Automatique"), ("mac", "Mac"), ("ics", "iCal")], cal, |s, v| {
                        s.calendar.source = match v {
                            "mac" => CalendarSource::Mac,
                            "ics" => CalendarSource::Ics,
                            _ => CalendarSource::Auto,
                        }
                    }, cx),
                    self.secret_row(names::CALENDAR_ICS_URL.into(), "Adresse iCal secrète", window, cx),
                    self.list_row("cal-excl", "Agendas ignorés", "Agendas du Mac qu'Alfred ne lit pas.", &s.calendar.mac_exclude, |s, v| s.calendar.mac_exclude = v, window, cx),
                ], Some("Adresse iCal secrète, dans le partage de votre agenda."))
            }
            "banque" if !s.bank.enablebanking_app_id.is_empty() => (self.bank_rows(window, cx), Some("Accès en lecture seule à vos comptes (Enable Banking, DSP2). Chaque banque donne son accord pour 180 jours environ ; renouvelez-le ici.")),
            "banque" => (vec![
                self.secret_row(names::GOCARDLESS_SECRET_ID.into(), "Identifiant GoCardless", window, cx),
                self.secret_row(names::GOCARDLESS_SECRET_KEY.into(), "Clé GoCardless", window, cx),
                self.text_row("bank-acc", "Comptes", "Comptes GoCardless, séparés par des virgules.", s.bank.account_ids.join(", "), |s, v| s.bank.account_ids = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(), window, cx),
                self.stepper_row("bank-poll", "Lecture toutes les", "4 lectures par jour et par compte, en général.", s.bank.poll_minutes as f64, 60.0, 1440.0, 30.0, " min", |s, v| s.bank.poll_minutes = v as u32, cx),
            ], Some("Lecture seule. Seuil d'alerte dans Général.")),
            "internet" => (self.engine_rows(window, cx), Some("Essayés dans l'ordre ; le web n'agit jamais sans accord.")),
            "marches" => (vec![
                self.text_row("watch", "Valeurs suivies", "Symboles : AIR.PA, ^FCHI, EURUSD=X, BTC-EUR…", s.markets.watchlist.join(", "), |s, v| s.markets.watchlist = v.split(',').map(|x| x.trim().to_uppercase()).filter(|x| !x.is_empty()).collect(), window, cx),
                self.stepper_row("mkt-alert", "Alerte de variation", "Variation du jour qui remonte au Vigile.", s.markets.alert_pct, 1.0, 50.0, 0.5, " %", |s, v| s.markets.alert_pct = v, cx),
            ], Some("Yahoo Finance, sans clé ; seuls les symboles partent.")),
            "cartes" => (vec![
                self.secret_row(names::NAVITIA_API_KEY.into(), "Clé Navitia (transports en commun)", window, cx),
                self.secret_row(names::MAPTILER_KEY.into(), "Clé MapTiler (carte sombre)", window, cx),
                self.text_row("maps-contact", "Contact pour Nominatim", "Facultatif ; demandé par la charte OpenStreetMap.", s.maps.contact.clone(), |s, v| s.maps.contact = v.trim().to_string(), window, cx),
                self.text_row("maps-nominatim", "Serveur d'adresses (Nominatim)", "", s.maps.nominatim_url.clone(), |s, v| s.maps.nominatim_url = v.trim().to_string(), window, cx),
                self.text_row("maps-osrm", "Serveur d'itinéraires (OSRM)", "{profil} devient car, bike ou foot.", s.maps.osrm_url.clone(), |s, v| s.maps.osrm_url = v.trim().to_string(), window, cx),
                self.text_row("maps-overpass", "Serveur de lieux (Overpass)", "", s.maps.overpass_url.clone(), |s, v| s.maps.overpass_url = v.trim().to_string(), window, cx),
            ], Some("OpenStreetMap sans clé ; MapTiler pour les cartes sombres.")),
            "petkit" => (vec![
                self.secret_row(names::PETKIT_EMAIL.into(), "E-mail du compte PetKit", window, cx),
                self.secret_row(names::PETKIT_PASSWORD.into(), "Mot de passe PetKit", window, cx),
            ], Some("Créez un compte PetKit dédié et partagez-lui la litière.")),
            "github" => (vec![
                self.text_row("ghlogin", "Identifiant", "", s.github.login.clone(), |s, v| s.github.login = v, window, cx),
                self.secret_row(names::GITHUB_TOKEN.into(), "Jeton d'accès", window, cx),
                self.stepper_row("gh-poll", "Lecture toutes les", "", s.github.poll_minutes as f64, 1.0, 120.0, 1.0, " min", |s, v| s.github.poll_minutes = v as u32, cx),
                self.stepper_row("gh-hook", "Port des webhooks", "0 = désactivé. Signature HMAC obligatoire.", s.github.webhook_port as f64, 0.0, 65535.0, 1.0, "", |s, v| s.github.webhook_port = v as u16, cx),
                self.secret_row(names::GITHUB_WEBHOOK_SECRET.into(), "Secret des webhooks", window, cx),
            ], Some("Jeton GitHub : notifications et repo en lecture.")),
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
            out.push(div().px(px(14.0)).py(px(14.0)).text_size(px(12.0)).text_color(c_muted()).child("Aucun moteur : Alfred lit les pages mais ne cherche pas.").into_any_element());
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
                self.engine_field(i, "auth", "En-tête de la clé", "Exemple : Authorization (vide si aucune).", &e.auth_header, |e, v| e.auth_header = v, window, cx),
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
                "Gardée dans le coffre ; ne part que vers ce moteur.",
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
        field_row(title, caption, 280.0, input)
    }
}
