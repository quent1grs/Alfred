//! Serveurs MCP : liste, réglages, connexion (clé ou OAuth), outils autorisés sans validation.

use super::*;

impl SettingsWindow {
    pub(super) fn mcp(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.fetch(Request::Medic);
        }
        let servers = self.draft.mcp.clone();
        // un membre ne voit et n'ajoute que ses services personnels (« moi-… », HTTPS public)
        let admin = self.admin;
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, m) in servers.iter().enumerate() {
            let target = match &m.transport {
                McpTransport::Http { url, .. } => url.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_string(),
                McpTransport::Stdio { command, args, .. } => std::iter::once(command.clone()).chain(args.iter().cloned()).collect::<Vec<_>>().join(" "),
            };
            let personal = akastan_core::settings::is_personal_mcp(&m.name);
            let st = if m.enabled { self.service_state(&format!("MCP {}", m.name), true) } else { ("Désactivé", rgb(0x8e8e93), String::new()) };
            let (on, name) = (m.enabled, m.name.clone());
            let right = div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(div().px(px(7.0)).py(px(1.0)).rounded(px(5.0)).border(px(ds::HAIRLINE)).border_color(c_sep()).text_size(px(11.0)).text_color(c_muted()).child(if personal { "Personnel" } else { "Serveur" }))
                .when(on, |d| d.child(status_text(st.0, st.1)))
                .child(toggle(SharedString::from(format!("mcp-on-{i}")), on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let n = name.clone();
                    this.save_part(move |s| if let Some(x) = s.mcp.iter_mut().find(|x| x.name == n) { x.enabled = !on }, &[], &[]);
                    if let Some(x) = this.draft.mcp.get_mut(i) {
                        x.enabled = !on;
                    }
                    cx.notify();
                })))
                .child(small_button(SharedString::from(format!("mcp-edit-{i}")), "Modifier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_dialog(Dialog::Mcp(i));
                    cx.notify();
                })));
            rows.push(line("⌘", &m.name, &target, right).into_any_element());
        }
        if rows.is_empty() {
            rows.push(line("", "Aucun outil", "Un outil MCP donne de nouvelles capacités à Alfred : Notion, Linear, domotique…", div()).into_any_element());
        }
        // (personnel, distant)
        let add = |personal: bool, http: bool| {
            move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.open.remove("mcp-scope");
                this.open_dialog(Dialog::Mcp(this.draft.mcp.len()));
                let pre = if personal || !this.admin { akastan_core::settings::PERSONAL_MCP } else { "" };
                let n = (1..).find(|n| !this.draft.mcp.iter().any(|m| m.name == format!("{pre}serveur-{n}"))).unwrap_or(1);
                this.draft.mcp.push(McpServer {
                    name: format!("{pre}serveur-{n}"),
                    transport: if http { McpTransport::Http { url: "https://".into(), headers: vec![] } } else { McpTransport::Stdio { command: "npx".into(), args: vec![], env: vec![] } },
                    sensitive: true,
                    autonomous_tools: vec![],
                    enabled: true,
                    auth: Default::default(),
                });
                cx.notify();
            }
        };
        // un seul bouton ; l'administrateur dit pour qui est l'outil
        let choosing = admin && self.open.contains("mcp-scope");
        let add_button = small_button("add-mcp", "+ Ajouter", false);
        let add_button = if admin {
            add_button.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if !this.open.remove("mcp-scope") {
                    this.open.insert("mcp-scope".into());
                }
                cx.notify();
            }))
        } else {
            add_button.on_click(cx.listener(add(true, true)))
        };
        let mut out = vec![group_action("Installés", add_button, rows, None)];
        if choosing {
            out.push(group(Some("Pour qui est cet outil ?"), vec![
                row("Personnel", "Pour vous seul, clé dans votre coffre. HTTPS.", chip("mcp-p", "Choisir", false).on_click(cx.listener(add(true, true)))),
                row("Serveur, distant", "Pour tous les comptes. HTTPS.", chip("mcp-sh", "Choisir", false).on_click(cx.listener(add(false, true)))),
                row("Serveur, programme local", "Pour tous les comptes. Lancé sur le noyau (npx, uvx…).", chip("mcp-ss", "Choisir", false).on_click(cx.listener(add(false, false)))),
            ], None));
        }
        out
    }

    pub(super) fn mcp_group(&mut self, i: usize, m: &McpServer, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        pub(super) fn at(s: &mut Settings, i: usize) -> Option<&mut McpServer> {
            s.mcp.get_mut(i)
        }
        let name = m.name.clone();
        let (is_stdio, target, vars) = match &m.transport {
            McpTransport::Stdio { command, args, env } => (true, std::iter::once(command.clone()).chain(args.iter().cloned()).collect::<Vec<_>>().join(" "), env.clone()),
            McpTransport::Http { url, headers } => (false, url.clone(), headers.clone()),
        };
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(14.0))
            .py(px(10.0))
            .child(div().size(px(26.0)).rounded(px(6.0)).bg(Page::Mcp.tint()).flex().items_center().justify_center().text_size(px(13.0)).child("⌘"))
            .child(div().flex().flex_col().child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(m.name.clone())).child(div().text_size(px(11.0)).text_color(c_muted()).child(if is_stdio { "Commande locale" } else { "Serveur distant" })))
            .child(div().flex_1())
            .child(small_button(SharedString::from(format!("rm-mcp-{name}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let name = name.clone();
                this.delete_secret_prefix(&format!("mcp:{name}:"));
                let _ = this.edit(|s| s.mcp.retain(|m| m.name != name));
                this.fields.retain(|k, _| !k.starts_with("mcp:"));
                cx.notify();
            })))
            .into_any_element();
        // clé stable pendant qu'on renomme le serveur (sinon chaque lettre recrée le champ et lui fait perdre la main)
        let key = |f: &str| format!("mcp:{i}:{f}");
        let mut rows = vec![header];
        let enabled = m.enabled;
        rows.push(row(
            "Activé",
            if enabled { "Ses outils sont proposés à Alfred." } else { "Renseignez-le, puis activez-le." },
            toggle(SharedString::from(key("on")), enabled).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| if let Some(m) = at(s, i) { m.enabled = !enabled });
                cx.notify();
            })),
        ));
        let c: Commit = Rc::new(move |this, v| {
            let mut name = v.trim().to_lowercase();
            // le préfixe personnel ne se retire pas, et ne s'invente pas pour un service du serveur
            let personal = this.draft.mcp.get(i).is_some_and(|m| akastan_core::settings::is_personal_mcp(&m.name));
            if personal && !akastan_core::settings::is_personal_mcp(&name) {
                name = format!("{}{name}", akastan_core::settings::PERSONAL_MCP);
            }
            this.edit(|s| if let Some(m) = at(s, i) { m.name = name })
        });
        rows.push(row("Nom", "Minuscules, chiffres, - ou _.", div().w(px(240.0)).child(self.input(&key("name"), &m.name, "", false, c, window, cx))));
        let c: Commit = Rc::new(move |this, v| {
            this.edit(|s| {
                if let Some(m) = at(s, i) {
                    match &mut m.transport {
                        McpTransport::Stdio { command, args, .. } => {
                            let mut parts = v.split_whitespace().map(String::from);
                            *command = parts.next().unwrap_or_default();
                            *args = parts.collect();
                        }
                        McpTransport::Http { url, .. } => *url = v.trim().into(),
                    }
                }
            })
        });
        rows.push(row(
            if is_stdio { "Commande" } else { "Adresse" },
            if is_stdio { "Programme lancé par Akastan, avec ses arguments." } else { "HTTPS obligatoire." },
            div().w(px(280.0)).child(self.input(&key("target"), &target, "", false, c, window, cx)),
        ));
        let c: Commit = Rc::new(move |this, v| {
            let list: Vec<String> = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            this.edit(|s| {
                if let Some(m) = at(s, i) {
                    match &mut m.transport {
                        McpTransport::Stdio { env, .. } => *env = list,
                        McpTransport::Http { headers, .. } => *headers = list,
                    }
                }
            })
        });
        let vars_row = row(
            if is_stdio { "Variables secrètes" } else { "En-têtes supplémentaires" },
            if is_stdio { "Noms séparés par des virgules ; leurs valeurs vont dans le trousseau." } else { "Rarement utile : en-têtes secrets en plus de la connexion détectée." },
            div().w(px(240.0)).child(self.input(&key("vars"), &vars.join(", "), if is_stdio { "NOTION_TOKEN, …" } else { "X-Workspace, …" }, false, c, window, cx)),
        );
        let mut var_rows = Vec::new();
        for var in &vars {
            var_rows.push(self.secret_row(secrets::mcp_key(&m.name, var), &format!("Valeur de {var}"), window, cx));
        }
        let mut adv = Vec::new();
        if is_stdio {
            rows.push(vars_row);
            rows.extend(var_rows);
        } else {
            rows.push(self.mcp_auth_row(m, &target, window, cx));
            adv.push(vars_row);
            adv.extend(var_rows);
        }
        let sensitive = m.sensitive;
        adv.push(row(
            "Contenu sensible",
            "Avec un cerveau cloud, chaque appel demande votre accord et ce qu'il renvoie part pseudonymisé.",
            toggle(SharedString::from(key("sens")), sensitive).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| if let Some(m) = at(s, i) { m.sensitive = !sensitive });
                cx.notify();
            })),
        ));
        let c: Commit = Rc::new(move |this, v| {
            this.edit(|s| if let Some(m) = at(s, i) { m.autonomous_tools = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect() })
        });
        adv.push(row(
            "Outils sans validation",
            "Les autres outils demandent votre accord.",
            div().w(px(240.0)).child(self.input(&key("auto"), &m.autonomous_tools.join(", "), "search, …", false, c, window, cx)),
        ));
        let adv = self.advanced(&format!("mcp-{i}"), adv, cx);
        let tools = self.mcp_tool_rows(m, cx);
        let g = div().flex().flex_col().gap(px(6.0)).child(group(None, rows, None)).when_some(tools, |d, t| d.child(t)).child(adv).into_any_element();
        if self.focus == m.name {
            div().rounded(px(12.0)).border(px(2.0)).border_color(c_accent()).child(g).into_any_element()
        } else {
            g
        }
    }

    /// Authentification d'un serveur MCP établie : enregistrée tout de suite avec le serveur tel qu'il est saisi.
    pub(super) fn set_mcp_auth(&mut self, name: &str, auth: McpAuth) {
        let Some(srv) = self.draft.mcp.iter_mut().find(|m| m.name == name) else { return };
        srv.auth = auth;
        let srv = srv.clone();
        self.save_part(
            move |s| match s.mcp.iter_mut().find(|m| m.name == srv.name) {
                Some(x) => *x = srv.clone(),
                None => s.mcp.push(srv.clone()),
            },
            &[],
            &[],
        );
    }

    /// Connexion OAuth : écoute le retour du navigateur sur cet appareil, puis ouvre la page de connexion.
    pub(super) fn mcp_login(&mut self, name: String, url: String) {
        let listener = match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(l) => l,
            Err(e) => {
                self.toast = Some((format!("retour de connexion impossible : {e}"), true));
                return;
            }
        };
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let outbox = self.outbox.clone();
        let n = name.clone();
        // une seule écoute par serveur : relancer « Se connecter… » arrête la précédente (son port est abandonné)
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Some(old) = self.mcp_listeners.insert(name.clone(), stop.clone()) {
            old.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
            while std::time::Instant::now() < deadline && !stop.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        use std::io::{Read, Write};
                        let _ = sock.set_nonblocking(false);
                        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                        let mut buf = [0u8; 4096];
                        let len = sock.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..len]);
                        let path = req.split_whitespace().nth(1).unwrap_or_default().to_string();
                        if !path.starts_with("/callback") {
                            let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                            continue;
                        }
                        let q: HashMap<String, String> = url::Url::parse(&format!("http://127.0.0.1{path}")).map(|u| u.query_pairs().into_owned().collect()).unwrap_or_default();
                        let ok = q.contains_key("code") && q.contains_key("state");
                        let page = if ok { "Connexion réussie : vous pouvez fermer cette page et revenir à Akastan." } else { "Connexion refusée ou annulée." };
                        let body = format!("<!doctype html><meta charset=utf-8><title>Akastan</title><body style=\"font:16px system-ui;background:#1e1e1f;color:#f2f2f4;display:grid;place-items:center;height:90vh\">{page}</body>");
                        let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
                        if ok {
                            let _ = outbox.send(Request::McpOauthFinish { name: n.clone(), state: q["state"].clone(), code: q["code"].clone(), iss: q.get("iss").cloned() });
                        }
                        return;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(std::time::Duration::from_millis(200)),
                    Err(_) => return,
                }
            }
        });
        self.mcp_busy.insert(name.clone());
        self.send(Request::McpOauthStart { name, url, port });
    }

    /// Outils d'un serveur : un interrupteur « sans validation » chacun (enregistré aussitôt).
    pub(super) fn mcp_tool_rows(&mut self, m: &McpServer, cx: &mut Context<Self>) -> Option<AnyElement> {
        let saved = self.settings.mcp.iter().any(|x| x.name == m.name);
        let ready = !matches!((&m.transport, &m.auth), (McpTransport::Http { .. }, McpAuth::Auto));
        let Some(tools) = self.mcp_tools.get(&m.name).cloned() else {
            let ask = format!("tools:{}", m.name);
            if saved && ready && m.enabled && !self.mcp_busy.contains(&ask) && self.mcp_tools_asked.insert(m.name.clone()) {
                self.mcp_busy.insert(ask);
                self.send(Request::McpTools { name: m.name.clone() });
            }
            return None;
        };
        let name = m.name.clone();
        let mut rows = Vec::new();
        let ro: Vec<String> = tools.iter().filter(|t| t.read_only).map(|t| t.name.clone()).collect();
        if !ro.is_empty() {
            let n = name.clone();
            rows.push(row(
                "Outils en lecture seule",
                "Déclarés comme tels par le serveur : les autoriser sans validation.",
                small_button(SharedString::from(format!("ro-{name}")), "Autoriser", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let ro = ro.clone();
                    this.set_mcp_autonomous(&n, move |list| {
                        for t in &ro {
                            if !list.contains(t) {
                                list.push(t.clone());
                            }
                        }
                    });
                    cx.notify();
                })),
            ));
        }
        for (k, t) in tools.iter().enumerate() {
            let on = m.autonomous_tools.contains(&t.name);
            let (n, tn) = (name.clone(), t.name.clone());
            let caption = format!("{}{}", if t.read_only { "Lecture seule. " } else { "" }, t.description);
            rows.push(row(
                &t.name,
                &caption,
                div().flex().items_center().gap(px(8.0)).child(div().text_size(px(11.0)).text_color(c_muted()).child(if on { "sans validation" } else { "avec votre accord" })).child(toggle(SharedString::from(format!("tool-{name}-{k}")), on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let tn = tn.clone();
                    this.set_mcp_autonomous(&n, move |list| {
                        if on {
                            list.retain(|x| *x != tn);
                        } else if !list.contains(&tn) {
                            list.push(tn.clone());
                        }
                    });
                    cx.notify();
                }))),
            ));
        }
        Some(group(Some("Outils"), rows, Some("Un outil « avec votre accord » est préparé par Alfred puis attend votre feu vert.")))
    }

    /// Change la liste des outils autonomes d'un serveur et l'enregistre tout de suite.
    pub(super) fn set_mcp_autonomous(&mut self, name: &str, f: impl Fn(&mut Vec<String>) + 'static) {
        if let Some(m) = self.draft.mcp.iter_mut().find(|m| m.name == name) {
            f(&mut m.autonomous_tools);
        }
        let n = name.to_string();
        self.save_part(
            move |s| {
                if let Some(m) = s.mcp.iter_mut().find(|m| m.name == n) {
                    f(&mut m.autonomous_tools);
                }
            },
            &[],
            &[],
        );
        self.fields.retain(|k, _| !k.ends_with(":auto"));
    }

    /// Rangée « Connexion » d'un serveur distant : détectée d'après l'adresse, puis une clé ou « Se connecter ».
    pub(super) fn mcp_auth_row(&mut self, m: &McpServer, url: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let name = m.name.clone();
        let busy = self.mcp_busy.contains(&name);
        let complete = url.starts_with("https://") && url.len() > 12 || url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
        let b = |id: &str| SharedString::from(format!("{id}-{name}"));
        let signout = |this: &mut Self, name: &str| {
            this.send(Request::McpSignOut { name: name.to_string() });
            this.mcp_detect.remove(name);
            this.set_mcp_auth(name, McpAuth::Auto);
        };
        let control: AnyElement = match &m.auth {
            McpAuth::Oauth => {
                let n = name.clone();
                div().flex().items_center().gap(px(8.0)).child(pill("✓ Connecté (compte)", c_success())).child(small_button(b("mcp-out"), "Se déconnecter", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    signout(this, &n);
                    cx.notify();
                }))).into_any_element()
            }
            McpAuth::Key { .. } if !self.secrets.contains(&format!("mcp:{name}:__key")) => {
                // réglée sur une clé, mais aucune clé dans le coffre (serveur renommé, clé effacée) : la redemander
                let n = name.clone();
                let commit: Commit = Rc::new(move |this, v| {
                    this.mcp_keys.insert(n.clone(), v.trim().to_string());
                    Ok(())
                });
                let input = self.input(&format!("mcpkey:{name}"), "", "Clé manquante : la coller ici", true, commit, window, cx);
                let (n, u) = (name.clone(), url.to_string());
                div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(small_button(b("mcp-key"), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(k) = this.mcp_keys.get(&n).cloned().filter(|k| !k.is_empty()) {
                        this.mcp_busy.insert(n.clone());
                        this.send(Request::McpSetKey { name: n.clone(), url: u.clone(), key: k });
                    }
                    cx.notify();
                }))).into_any_element()
            }
            McpAuth::Key { .. } => {
                let n = name.clone();
                div().flex().items_center().gap(px(8.0)).child(pill("✓ Clé enregistrée", c_success())).child(small_button(b("mcp-out"), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    signout(this, &n);
                    cx.notify();
                }))).into_any_element()
            }
            McpAuth::None => pill("Aucune nécessaire", c_success()),
            McpAuth::Auto if busy => pill("Vérification…", rgb(0x8e8e93)),
            McpAuth::Auto => match self.mcp_detect.get(&name).map(|d| d.0.clone()).as_deref() {
                Some("oauth") => {
                    // connexion par le navigateur, ou une clé d'accès du service (jeton d'API)
                    let (n, u) = (name.clone(), url.to_string());
                    let login = small_button(b("mcp-login"), "Se connecter…", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mcp_login(n.clone(), u.clone());
                        cx.notify();
                    }));
                    let n = name.clone();
                    let commit: Commit = Rc::new(move |this, v| {
                        this.mcp_keys.insert(n.clone(), v.trim().to_string());
                        Ok(())
                    });
                    let input = self.input(&format!("mcpkey:{name}"), "", "ou coller une clé", true, commit, window, cx);
                    let (n, u) = (name.clone(), url.to_string());
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(login)
                        .child(div().w(px(170.0)).child(input))
                        .child(small_button(b("mcp-key"), "Enregistrer", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(k) = this.mcp_keys.get(&n).cloned().filter(|k| !k.is_empty()) {
                                this.mcp_busy.insert(n.clone());
                                this.send(Request::McpSetKey { name: n.clone(), url: u.clone(), key: k });
                            }
                            cx.notify();
                        })))
                        .into_any_element()
                }
                Some("key") => {
                    let n = name.clone();
                    let commit: Commit = Rc::new(move |this, v| {
                        this.mcp_keys.insert(n.clone(), v.trim().to_string());
                        Ok(())
                    });
                    let input = self.input(&format!("mcpkey:{name}"), "", "Coller la clé ici", true, commit, window, cx);
                    let (n, u) = (name.clone(), url.to_string());
                    div().flex().items_center().gap(px(8.0)).child(div().w(px(200.0)).child(input)).child(small_button(b("mcp-key"), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(k) = this.mcp_keys.get(&n).cloned().filter(|k| !k.is_empty()) {
                            this.mcp_busy.insert(n.clone());
                            this.send(Request::McpSetKey { name: n.clone(), url: u.clone(), key: k });
                        }
                        cx.notify();
                    }))).into_any_element()
                }
                _ if complete => {
                    // détection lancée d'elle-même dès que l'adresse est complète
                    self.mcp_busy.insert(name.clone());
                    self.send(Request::McpDetect { name: name.clone(), url: url.to_string() });
                    pill("Vérification…", rgb(0x8e8e93))
                }
                _ => pill("Adresse d'abord", rgb(0x8e8e93)),
            },
        };
        let caption = match &m.auth {
            McpAuth::Oauth => "Jetons dans le coffre du noyau, renouvelés seuls.".to_string(),
            McpAuth::Key { header, prefix } => format!("Envoyée en {header}{}.", if prefix.is_empty() { String::new() } else { format!(" ({})", prefix.trim()) }),
            McpAuth::None => "Le serveur répond sans authentification.".into(),
            McpAuth::Auto => self.mcp_detect.get(&name).map(|d| d.1.clone()).unwrap_or_else(|| "Détectée d'après l'adresse.".into()),
        };
        let redetect = {
            let n = name.clone();
            small_button(b("mcp-redetect"), "↻", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mcp_detect.remove(&n);
                this.mcp_busy.remove(&n);
                cx.notify();
            }))
        };
        row("Connexion", &caption, div().flex().items_center().gap(px(6.0)).child(control).when(matches!(m.auth, McpAuth::Auto) && !busy, |d| d.child(redetect)))
    }
}
