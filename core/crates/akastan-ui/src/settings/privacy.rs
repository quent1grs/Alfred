//! Confidentialité et carte des connexions.

use super::*;

impl SettingsWindow {
    pub(super) fn privacy(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        // identifiants de sites pour le navigateur d'Alfred : une paire de secrets par site
        let mut sites = vec![self.text_row("sites", "Sites", "Séparés par des virgules, ex. impots.gouv.fr, ameli.fr.", s.browser.sites.join(", "), |s, v| {
            s.browser.sites = v.split(',').map(|x| x.trim().trim_start_matches("https://").trim_start_matches("www.").trim_end_matches('/').to_lowercase()).filter(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))).collect();
        }, window, cx)];
        for site in &s.browser.sites {
            sites.push(self.secret_row(format!("site:{site}:login"), &format!("{site} : identifiant"), window, cx));
            sites.push(self.secret_row(format!("site:{site}:password"), &format!("{site} : mot de passe"), window, cx));
        }
        // la conversation part-elle vers un modèle cloud ? (cerveau de la maison ou du téléphone)
        let cloud = s.conversation_in_cloud();
        let (state, caption) = if cloud {
            ("Active", "Votre cerveau de conversation est dans le cloud : mails, banque, agenda et serveurs MCP sensibles y partent pseudonymisés.")
        } else {
            ("Inutile", "Votre cerveau de conversation est local : rien ne quitte la maison.")
        };
        vec![
            group(Some("Données sensibles vers le cloud"), vec![
                row("Pseudonymisation", caption, div().text_size(px(13.0)).text_color(c_muted()).child(state)),
            ], Some("Noms, adresses, courriels, téléphones et IBAN sont remplacés en local (« [PERSON_1] ») avant l'envoi, puis remis dans les phrases d'Alfred. Les noms demandent le modèle local (Ollama) ; sans lui, seuls courriels, téléphones, IBAN et cartes sont masqués.")),
            group(Some("Identifiants de sites"), sites, Some("Pour le navigateur d'Alfred : le noyau les remplit lui-même sur ce site seulement ; le modèle ne les voit jamais. ⚠️ Pas de carte bancaire.")),
            div()
                .id("to-map")
                .flex()
                .items_center()
                .gap(px(10.0))
                .p(px(12.0))
                .rounded(px(10.0))
                .bg(c_card())
                .cursor_pointer()
                .hover(|d| d.bg(rgba(0xffffff0a)))
                .child(div().flex_1().text_size(px(12.0)).text_color(c_muted()).child("Ce qui sort de chez vous, service par service :"))
                .child(div().text_size(px(12.0)).text_color(c_accent()).child("Carte des connexions ›"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.page = Page::Map;
                    cx.notify();
                }))
                .into_any_element(),
        ]
    }

    pub(super) fn map(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let mut nodes: Vec<(String, String, bool, Page)> = Vec::new();
        if let Some(p) = s.provider(&s.brain.voice_provider) {
            nodes.push(("Cerveau".into(), p.label.clone(), self.is_cloud(&p.id), Page::Models));
        }
        nodes.push(("Vigile".into(), s.brain.vigile_model.clone(), false, Page::Brain));
        nodes.push(("Voix".into(), "ElevenLabs".into(), true, Page::Voice));
        nodes.push(("Écoute".into(), format!("Whisper {} · {}", s.voice.stt_device, if s.voice.endpoint == "smart_turn" { "Smart Turn" } else { "silence" }), false, Page::Models));
        if !s.mail.gmail_address.is_empty() {
            nodes.push(("Gmail".into(), s.mail.gmail_address.clone(), true, Page::Connectors));
        }
        nodes.push(("Agenda".into(), format!("{:?}", s.calendar.source).to_lowercase(), !matches!(s.calendar.source, CalendarSource::Mac), Page::Connectors));
        if self.secrets.contains(names::GOCARDLESS_SECRET_ID) {
            nodes.push(("Banque".into(), "GoCardless".into(), true, Page::Connectors));
        }
        if self.secrets.contains(names::GITHUB_TOKEN) {
            nodes.push(("GitHub".into(), s.github.login.clone(), true, Page::Connectors));
        }
        let engines: Vec<String> = self.engines_view().into_iter().filter(|e| e.enabled).map(|e| e.label).collect();
        nodes.push(("Internet".into(), if engines.is_empty() { "lecture de pages".into() } else { format!("{} + lecture", engines.join(", ")) }, true, Page::Connectors));
        if !s.markets.watchlist.is_empty() {
            nodes.push(("Marchés".into(), format!("{} valeur(s)", s.markets.watchlist.len()), true, Page::Connectors));
        }
        for m in &s.mcp {
            nodes.push((format!("MCP {}", m.name), if m.enabled { "activé".into() } else { "désactivé".into() }, matches!(m.transport, McpTransport::Http { .. }), Page::Mcp));
        }
        if !s.phone.linphone_to.is_empty() {
            nodes.push(("Linphone".into(), s.phone.linphone_to.clone(), true, Page::Phone));
        }
        if !s.phone.ovh_login.is_empty() {
            nodes.push(("Ligne OVH".into(), s.phone.mobile_to.clone(), true, Page::Phone));
        }
        let (w, h) = (600.0_f32, 440.0_f32);
        let (cxp, cyp) = (w / 2.0, h / 2.0);
        let n = nodes.len().max(1);
        let pos: Vec<(f32, f32)> = (0..nodes.len()).map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / n as f32;
            (cxp + 220.0 * a.cos(), cyp + 170.0 * a.sin())
        }).collect();
        let lines = pos.clone();
        let cloud_flags: Vec<bool> = nodes.iter().map(|n| n.2).collect();
        let canvas = gpui_kit::canvas(
            move |_, _, _| (),
            move |bounds: Bounds<gpui_kit::Pixels>, _, window, _| {
                let o = bounds.origin;
                for ((x, y), cloud) in lines.iter().zip(cloud_flags.iter()) {
                    let mut b = gpui_kit::PathBuilder::stroke(px(1.0));
                    b.move_to(point(o.x + px(cxp), o.y + px(cyp)));
                    b.line_to(point(o.x + px(*x), o.y + px(*y)));
                    if let Ok(p) = b.build() {
                        window.paint_path(p, if *cloud { rgba(0xff9f0a66) } else { rgba(0x30d15866) });
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let node = |id: String, title: String, sub: String, cloud: bool, x: f32, y: f32, page: Page, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(id))
                .absolute()
                .left(px(x - 70.0))
                .top(px(y - 24.0))
                .w(px(140.0))
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(9.0))
                .bg(c_card())
                .border(px(1.0))
                .border_color(if cloud { rgba(0xff9f0a99) } else { rgba(0x30d15899) })
                .cursor_pointer()
                .hover(|d| d.bg(rgba(0xffffff14)))
                .child(div().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_size(px(10.0)).text_color(c_muted()).truncate().child(format!("{} · {sub}", if cloud { "en ligne" } else { "local" })))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.page = page;
                    cx.notify();
                }))
        };
        let mut board = div().relative().w(px(w)).h(px(h)).child(canvas).child(
            div()
                .absolute()
                .left(px(cxp - 60.0))
                .top(px(cyp - 26.0))
                .w(px(120.0))
                .h(px(52.0))
                .rounded(px(26.0))
                .bg(c_accent())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child("Alfred"))
                .child(div().text_size(px(10.0)).child("noyau")),
        );
        for (i, ((title, sub, cloud, page), (x, y))) in nodes.into_iter().zip(pos).enumerate() {
            board = board.child(node(format!("map-{i}"), title, sub, cloud, x, y, page, cx));
        }
        vec![
            board.into_any_element(),
            div().px(px(4.0)).text_size(px(11.0)).text_color(c_muted()).child("Vert : local (rien ne sort de chez vous). Orange : service en ligne. Un clic ouvre le réglage ; l'état et les latences sont dans Alfred Medic.").into_any_element(),
        ]
    }
}

/// Autorisations macOS de l'app Alfred sur ce Mac : micro, enregistrement de l'écran, accessibilité.
#[cfg(target_os = "macos")]
mod tcc {
    use objc2::runtime::AnyClass;
    use objc2::msg_send;
    use objc2_foundation::NSString;

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }

    /// Micro : `Some(true)` autorisé, `Some(false)` refusé, `None` pas encore demandé.
    pub fn microphone() -> Option<bool> {
        let class = AnyClass::get(c"AVCaptureDevice")?;
        let media = NSString::from_str("soun"); // AVMediaTypeAudio
        let status: isize = unsafe { msg_send![class, authorizationStatusForMediaType: &*media] };
        match status {
            3 => Some(true),
            0 => None,
            _ => Some(false),
        }
    }

    pub fn screen() -> bool {
        objc2_core_graphics::CGPreflightScreenCaptureAccess()
    }

    pub fn accessibility() -> bool {
        unsafe { AXIsProcessTrusted() }
    }
}

impl SettingsWindow {
    /// Tableau des autorisations : celles d'Alfred sur ce Mac et celles du noyau (agenda, rappels, disque).
    pub(super) fn permissions_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.caps.is_none() {
            self.fetch(Request::Capabilities);
        }
        let caps = self.caps.clone();
        #[cfg(target_os = "macos")]
        let (mic, screen, ax) = (tcc::microphone(), Some(tcc::screen()), Some(tcc::accessibility()));
        #[cfg(not(target_os = "macos"))]
        let (mic, screen, ax): (Option<bool>, Option<bool>, Option<bool>) = (None, None, None);
        let local = cfg!(target_os = "macos");
        let core = |f: fn(&akastan_link::proto::Capabilities) -> Option<bool>| caps.as_ref().and_then(f);
        let mac_core = caps.as_ref().map(|c| c.os == "macos");
        // (clé, nom, rôle, état, disponible, volet des Réglages Système)
        type Perm = (&'static str, &'static str, &'static str, Option<bool>, bool, &'static str);
        let list: [Perm; 6] = [
            ("mic", "Micro", "Alfred vous entend", mic, local, "Privacy_Microphone"),
            ("screen", "Écran", "Lecture de ce que vous regardez", screen, local, "Privacy_ScreenCapture"),
            ("ax", "Accessibilité", "Apprentissage et gestes dans les apps", ax, local, "Privacy_Accessibility"),
            ("cal", "Calendrier", "Agenda du Mac du noyau", core(|c| c.calendar_access), mac_core != Some(false), "Privacy_Calendars"),
            ("rem", "Rappels", "Rappels du Mac du noyau", core(|c| c.reminders_access), mac_core != Some(false), "Privacy_Reminders"),
            ("disk", "Accès complet au disque", "iMessage, pour le noyau (akastand)", core(|c| c.full_disk_access), mac_core != Some(false), "Privacy_AllFiles"),
        ];
        let rows = list
            .into_iter()
            .map(|(key, name, role, state, available, pane)| {
                let open = small_button(SharedString::from(format!("perm-{key}")), "Ouvrir les réglages", false).on_click(move |_: &ClickEvent, _, _| {
                    let _ = std::process::Command::new("open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}")).spawn();
                });
                let right = if !available {
                    unavailable()
                } else {
                    match state {
                        Some(true) => status_text("Autorisé", c_success()),
                        Some(false) => div().flex().items_center().gap(px(12.0)).child(status_text("Refusé", c_danger())).child(open).into_any_element(),
                        None => div().flex().items_center().gap(px(12.0)).child(status_text("Pas encore demandé", rgb(0x8e8e93))).child(open).into_any_element(),
                    }
                };
                line("", name, role, right).into_any_element()
            })
            .collect();
        let refresh = small_button("perm-refresh", "Actualiser", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.caps = None;
            this.failed.remove("caps");
            cx.notify();
        }));
        group_action("Autorisations macOS", refresh, rows, None)
    }
}
