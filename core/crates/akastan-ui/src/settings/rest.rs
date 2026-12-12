//! API REST (OpenAPI) dans « MCP & API REST » : description, adresse de base, authentification (clé en en-tête
//! ou en paramètre, jeton Bearer, OAuth 2), puis le catalogue d'outils comme pour un serveur MCP.

use super::*;

impl SettingsWindow {
    pub(super) fn rest_group(&mut self, i: usize, m: &McpServer, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fn at(s: &mut Settings, i: usize) -> Option<&mut McpServer> {
            s.mcp.get_mut(i)
        }
        let McpTransport::Rest { spec, base_url, client_id } = m.transport.clone() else { return div().into_any_element() };
        let name = m.name.clone();
        let key = |f: &str| format!("mcp:{i}:{f}");
        let header = row(
            "API REST",
            "",
            small_button(SharedString::from(format!("rm-mcp-{name}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let name = name.clone();
                this.delete_secret_prefix(&format!("mcp:{name}:"));
                let _ = this.edit(|s| s.mcp.retain(|m| m.name != name));
                this.fields.retain(|k, _| !k.starts_with("mcp:"));
                cx.notify();
            })),
        );
        let mut rows = vec![header];
        let c: Commit = Rc::new(move |this, v| {
            let mut name = v.trim().to_lowercase();
            let personal = this.draft.mcp.get(i).is_some_and(|m| akastan_core::settings::is_personal_mcp(&m.name));
            if personal && !akastan_core::settings::is_personal_mcp(&name) {
                name = format!("{}{name}", akastan_core::settings::PERSONAL_MCP);
            }
            this.edit(|s| if let Some(m) = at(s, i) { m.name = name })
        });
        rows.push(field_row("Nom", "Minuscules, chiffres, - ou _.", 240.0, self.input(&key("name"), &m.name, "", false, c, window, cx)));
        // nouvelle description : l'authentification est relue
        let n = m.name.clone();
        let c: Commit = Rc::new(move |this, v| {
            this.mcp_detect.remove(&n);
            this.edit(|s| {
                if let Some(m) = at(s, i) {
                    if let McpTransport::Rest { spec, .. } = &mut m.transport {
                        *spec = v.trim().into();
                    }
                    m.auth = McpAuth::Auto;
                }
            })
        });
        rows.push(field_row("Description OpenAPI", "Adresse HTTPS du fichier JSON ou YAML.", 280.0, self.input(&key("spec"), &spec, "https://…/openapi.json", false, c, window, cx)));
        let c: Commit = Rc::new(move |this, v| {
            this.edit(|s| {
                if let Some(m) = at(s, i)
                    && let McpTransport::Rest { base_url, .. } = &mut m.transport
                {
                    *base_url = v.trim().into();
                }
            })
        });
        rows.push(field_row("Adresse de base", "Facultative : sinon celle du fichier.", 280.0, self.input(&key("base"), &base_url, "https://api.…", false, c, window, cx)));
        rows.push(self.rest_auth_row(m, &spec, window, cx));
        if matches!(m.auth, McpAuth::Oauth) {
            let c: Commit = Rc::new(move |this, v| {
                this.edit(|s| {
                    if let Some(m) = at(s, i)
                        && let McpTransport::Rest { client_id, .. } = &mut m.transport
                    {
                        *client_id = v.trim().into();
                    }
                })
            });
            rows.push(field_row("Identifiant client OAuth", "Application déclarée chez le fournisseur.", 280.0, self.input(&key("client"), &client_id, "client_id", false, c, window, cx)));
            rows.push(self.secret_row(secrets::mcp_key(&m.name, "__client_secret"), "Secret client (facultatif)", window, cx));
            rows.push(row("Adresse de retour", "À déclarer chez le fournisseur (port libre).", div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child("http://127.0.0.1/callback")));
        }
        let sensitive = m.sensitive;
        let adv = vec![row(
            "Contenu sensible",
            "Cerveau en ligne : accord à chaque appel, données masquées.",
            toggle(SharedString::from(key("sens")), sensitive).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| if let Some(m) = at(s, i) { m.sensitive = !sensitive });
                cx.notify();
            })),
        )];
        let adv = self.advanced(&format!("mcp-{i}"), adv, cx);
        let tools = self.mcp_tool_rows(m, cx);
        let catalog = self.mcp_catalog(m, cx);
        div().flex().flex_col().gap(px(6.0)).child(group(None, rows, Some("Lectures (GET) sans validation ; écritures avec votre accord."))).child(catalog).when_some(tools, |d, t| d.child(t)).child(adv).into_any_element()
    }

    /// Connexion d'une API REST : lue dans la description OpenAPI, puis une clé ou « Se connecter… ».
    fn rest_auth_row(&mut self, m: &McpServer, spec: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let name = m.name.clone();
        let busy = self.mcp_busy.contains(&name);
        let complete = spec.starts_with("https://") && spec.len() > 12 || spec.starts_with("http://127.0.0.1") || spec.starts_with("http://localhost");
        let b = |id: &str| SharedString::from(format!("{id}-{name}"));
        let saved = self.settings.mcp.iter().any(|x| x.name == name);
        let has_key = self.secrets.contains(&format!("mcp:{name}:__key"));
        let signed_in = self.secrets.contains(&format!("mcp:{name}:__oauth"));
        let signout = move |this: &mut Self, name: &str| {
            this.send(Request::McpSignOut { name: name.to_string() });
            this.secrets.remove(&format!("mcp:{name}:__key"));
            this.secrets.remove(&format!("mcp:{name}:__oauth"));
        };
        let control: AnyElement = match &m.auth {
            McpAuth::Auto if busy => pill("Lecture du fichier…", rgb(0x8e8e93)),
            McpAuth::Auto if complete && saved && !self.mcp_detect.contains_key(&name) => {
                // détection lancée d'elle-même une fois l'API enregistrée avec une adresse complète
                self.mcp_busy.insert(name.clone());
                self.send(Request::RestDetect { name: name.clone(), spec: spec.to_string() });
                pill("Lecture du fichier…", rgb(0x8e8e93))
            }
            McpAuth::Auto => pill(if complete { "En attente" } else { "Adresse d'abord" }, rgb(0x8e8e93)),
            McpAuth::None => pill("Aucune nécessaire", c_success()),
            McpAuth::Oauth if signed_in => {
                let n = name.clone();
                div().flex().items_center().gap(px(8.0)).child(pill("✓ Connecté (compte)", c_success())).child(small_button(b("mcp-out"), "Se déconnecter", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    signout(this, &n);
                    cx.notify();
                }))).into_any_element()
            }
            McpAuth::Oauth => {
                let ready = matches!(&m.transport, McpTransport::Rest { client_id, .. } if !client_id.is_empty());
                let n = name.clone();
                small_button(b("mcp-login"), "Se connecter…", true)
                    .when(ready, |x| x.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.oauth_login(n.clone(), None);
                        cx.notify();
                    })))
                    .when(!ready, |x| x.opacity(0.5).cursor_default())
                    .into_any_element()
            }
            McpAuth::Key { .. } | McpAuth::Query { .. } if !has_key || self.open.contains(&format!("renew:{name}")) => {
                let n = name.clone();
                let commit: Commit = Rc::new(move |this, v| {
                    this.mcp_keys.insert(n.clone(), v.trim().to_string());
                    Ok(())
                });
                let input = self.input(&format!("mcpkey:{name}"), "", if has_key { "Nouvelle clé ou jeton" } else { "Coller la clé ici" }, true, commit, window, cx);
                let n = name.clone();
                div().w_full().flex().items_center().gap(px(8.0)).child(div().flex_1().min_w(px(140.0)).child(input)).child(small_button(b("mcp-key"), "Enregistrer", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(k) = this.mcp_keys.get(&n).cloned().filter(|k| !k.is_empty()) {
                        this.mcp_busy.insert(n.clone());
                        this.send(Request::RestSetKey { name: n.clone(), key: k });
                        this.open.remove(&format!("renew:{n}"));
                        this.fields.remove(&format!("mcpkey:{n}"));
                    }
                    cx.notify();
                }))).into_any_element()
            }
            McpAuth::Key { .. } | McpAuth::Query { .. } => {
                let (n, r) = (name.clone(), name.clone());
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().text_size(px(ds::CAPTION.size)).text_color(c_muted()).child("•••••••• enregistrée"))
                    .child(small_button(b("mcp-renew"), "Renouveler", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open.insert(format!("renew:{r}"));
                        cx.notify();
                    })))
                    .child(small_button(b("mcp-out"), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        signout(this, &n);
                        cx.notify();
                    })))
                    .into_any_element()
            }
        };
        let caption = match (&m.auth, self.mcp_detect.get(&name)) {
            (_, Some((_, d))) => d.clone(),
            (McpAuth::Key { header, prefix }, _) => format!("Clé envoyée en {header}{}.", if prefix.is_empty() { String::new() } else { format!(" ({})", prefix.trim()) }),
            (McpAuth::Query { param }, _) => format!("Clé ajoutée à l'adresse (?{param}=…)."),
            (McpAuth::Oauth, _) => "OAuth 2 : jetons dans le coffre du noyau.".into(),
            (McpAuth::None, _) => "L'API répond sans authentification.".into(),
            (McpAuth::Auto, _) => "Lue dans la description OpenAPI.".into(),
        };
        let n = name.clone();
        let redetect = small_button(b("mcp-redetect"), "↻", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.mcp_detect.remove(&n);
            this.mcp_busy.remove(&n);
            this.set_mcp_auth(&n, McpAuth::Auto);
            cx.notify();
        }));
        row("Connexion", &caption, div().flex().items_center().gap(px(6.0)).child(control).when(!busy && complete, |d| d.child(redetect)))
    }
}
