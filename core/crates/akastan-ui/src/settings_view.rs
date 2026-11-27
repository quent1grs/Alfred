//! Fenêtre de réglages, dans l'esprit de Réglages Système de macOS : barre latérale avec recherche et icônes,
//! cartes groupées, libellé à gauche et contrôle à droite.
//!
//! Chaque modification est validée puis écrite aussitôt (`settings.toml`, écriture atomique) ; une valeur refusée
//! n'est pas enregistrée et le champ revient à la valeur précédente. Les secrets vont dans le trousseau et ne sont
//! jamais réaffichés.

use std::collections::HashMap;
use std::rc::Rc;

use akastan_core::hud::HudEvent;
use akastan_core::llm::SensitivePolicy;
use akastan_core::journal::Episode;
use akastan_core::notes::Note;
use akastan_core::secrets::{self, names};
use akastan_link::Remote;
use akastan_link::proto::{Check, DeviceInfo, Health, MedicReport, Request, Response};
use akastan_core::settings::{CalendarSource, McpServer, McpTransport, Provider, ProviderKind, Settings, SttMode};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, ClickEvent, Context, ElementId, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, Rgba, SharedString, StatefulInteractiveElement, Styled,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, div, point, prelude::FluentBuilder as _, px,
    rgb, rgba, size,
};
use tokio::sync::mpsc::UnboundedSender;

// ------------------------------------------------------------------ couleurs (macOS, mode sombre)

fn c_window() -> Rgba {
    rgb(0x1e1e1f)
}
fn c_sidebar() -> Rgba {
    rgb(0x262628)
}
fn c_card() -> Rgba {
    rgb(0x2b2b2e)
}
fn c_sep() -> Rgba {
    rgba(0xffffff14)
}
fn c_text() -> Rgba {
    rgb(0xf2f2f4)
}
fn c_muted() -> Rgba {
    rgba(0xebebf599)
}
fn c_faint() -> Rgba {
    rgba(0xebebf55c)
}
fn c_accent() -> Rgba {
    rgb(0x0a84ff)
}
fn c_danger() -> Rgba {
    rgb(0xff453a)
}
fn c_control() -> Rgba {
    rgba(0xffffff1f)
}

const FONT: &str = ".SystemUIFont";

// ------------------------------------------------------------------ pages

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    General,
    Brain,
    Mcp,
    Connectors,
    Voice,
    Phone,
    Memory,
    Privacy,
    Models,
    Map,
    Devices,
    Medic,
}

impl Page {
    const ALL: [Page; 12] = [Page::Medic, Page::Map, Page::General, Page::Models, Page::Brain, Page::Mcp, Page::Connectors, Page::Voice, Page::Phone, Page::Memory, Page::Devices, Page::Privacy];

    /// Page demandée par son nom court (outil `reglages_ouvrir` d'Alfred).
    fn from_key(k: &str) -> Option<Page> {
        Some(match k {
            "general" => Page::General,
            "cerveau" => Page::Brain,
            "mcp" => Page::Mcp,
            "connecteurs" => Page::Connectors,
            "voix" => Page::Voice,
            "telephone" => Page::Phone,
            "memoire" => Page::Memory,
            "confidentialite" => Page::Privacy,
            "modeles" => Page::Models,
            "connexions" => Page::Map,
            "appareils" => Page::Devices,
            "medic" => Page::Medic,
            _ => return None,
        })
    }

    fn title(self) -> &'static str {
        match self {
            Page::General => "Général",
            Page::Brain => "Cerveau",
            Page::Mcp => "Outils MCP",
            Page::Connectors => "Connecteurs",
            Page::Voice => "Voix",
            Page::Phone => "Téléphone",
            Page::Memory => "Mémoire d'Alfred",
            Page::Privacy => "Confidentialité",
            Page::Models => "Modèles par besoin",
            Page::Map => "Connexions",
            Page::Devices => "Appareils",
            Page::Medic => "Alfred Medic",
        }
    }
    fn glyph(self) -> &'static str {
        match self {
            Page::General => "⚙︎",
            Page::Brain => "✦",
            Page::Mcp => "⌘",
            Page::Connectors => "⇄",
            Page::Voice => "◉",
            Page::Phone => "☏",
            Page::Memory => "✎",
            Page::Privacy => "⛨",
            Page::Models => "◈",
            Page::Map => "◎",
            Page::Devices => "▭",
            Page::Medic => "✚",
        }
    }
    /// Couleur de la pastille, comme les icônes de Réglages Système.
    fn tint(self) -> Rgba {
        match self {
            Page::General => rgb(0x8e8e93),
            Page::Brain => rgb(0xbf5af2),
            Page::Mcp => rgb(0x5e5ce6),
            Page::Connectors => rgb(0x0a84ff),
            Page::Voice => rgb(0xff9f0a),
            Page::Phone => rgb(0x30d158),
            Page::Memory => rgb(0xff375f),
            Page::Privacy => rgb(0x64d2ff),
            Page::Models => rgb(0xac8e68),
            Page::Map => rgb(0x0a84ff),
            Page::Devices => rgb(0x8e8e93),
            Page::Medic => rgb(0xff453a),
        }
    }
    fn keywords(self) -> &'static str {
        match self {
            Page::General => "nom ville fuseau briefing heures calmes hud",
            Page::Brain => "fournisseur modèle claude openai ollama vigile clé api",
            Page::Mcp => "serveur outil commande http",
            Page::Connectors => "gmail mail agenda ical banque gocardless github trésorerie",
            Page::Voice => "elevenlabs alfred interruption reconnaissance whisper volume",
            Page::Phone => "linphone ovh sip appel portable phrase secrète débrief",
            Page::Memory => "mémoire notes souvenirs oublier préférences",
            Page::Models => "modèle besoin préréglage local qualité transcription fin de parole nuit téléphone",
            Page::Map => "carte connexions schéma cloud local",
            Page::Devices => "appareil appairage code mac windows linux retirer",
            Page::Medic => "medic santé état latence diagnostic essai",
            Page::Privacy => "sensible cloud anonymiser notification appel délai",
        }
    }
}

type Commit = Rc<dyn Fn(&mut SettingsWindow, String) -> Result<(), String>>;

struct Field {
    state: Entity<InputState>,
    commit: Commit,
    _sub: Subscription,
}

/// Réglages tenus par le noyau : chaque modification lui est envoyée ; ses réponses reviennent ici.
pub struct SettingsWindow {
    settings: Settings,
    /// Noms des secrets renseignés sur le noyau (jamais leurs valeurs).
    secrets: std::collections::HashSet<String>,
    /// Réglages reçus du noyau (sinon : « connexion… »).
    loaded: bool,
    outbox: UnboundedSender<Request>,
    /// Événements vers le noyau (réservé : boutons d'action dans les pages).
    _events: UnboundedSender<HudEvent>,
    page: Page,
    search: Entity<InputState>,
    fields: HashMap<String, Field>,
    toast: Option<(String, bool)>,
    notes_cache: Option<(Vec<Note>, Vec<Episode>)>,
    devices: Option<Vec<DeviceInfo>>,
    pair_code: Option<String>,
    medic: Option<MedicReport>,
    /// Résultats des essais (Alfred Medic) : besoin → (réussi, latence, détail).
    tries: HashMap<String, (bool, u32, String)>,
    /// Serveur MCP qu'Alfred vient de préparer : mis en avant.
    focus: String,
    /// Lignes d'Alfred Medic propres à cet appareil (micro, modèles, transcription).
    local: LocalChecks,
    _search_sub: Subscription,
    _pump: gpui_kit::Task<()>,
}

/// État des services de l'appareil, tenu par le client.
pub type LocalChecks = std::sync::Arc<std::sync::Mutex<Vec<Check>>>;

impl SettingsWindow {
    fn new(remote: Remote, events: UnboundedSender<HudEvent>, local: LocalChecks, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // une seule file vers le noyau : réponses appliquées à la fenêtre, erreurs affichées en bas
        let (outbox, mut rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
        let pump = cx.spawn(async move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
            while let Some(req) = rx.recv().await {
                let try_need = if let Request::Try { need } = &req { Some(need.clone()) } else { None };
                let r = remote.call(req).await;
                if this.update(cx, |w, cx| {
                    w.apply(r, try_need);
                    cx.notify();
                }).is_err() {
                    break;
                }
            }
        });
        let _ = outbox.send(Request::Settings);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Rechercher"));
        let sub = cx.subscribe_in(&search, window, |this: &mut Self, s, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                let q = s.read(cx).value().to_lowercase();
                if let Some(p) = Page::ALL.into_iter().find(|p| matches_query(*p, &q)) {
                    this.page = p;
                }
                cx.notify();
            }
        });
        Self {
            settings: Settings::default(),
            secrets: Default::default(),
            loaded: false,
            outbox,
            _events: events,
            page: Page::General,
            search,
            fields: HashMap::new(),
            toast: None,
            notes_cache: None,
            devices: None,
            pair_code: None,
            medic: None,
            tries: HashMap::new(),
            focus: String::new(),
            local,
            _search_sub: sub,
            _pump: pump,
        }
    }

    fn send(&self, req: Request) {
        let _ = self.outbox.send(req);
    }

    /// Réponse du noyau.
    fn apply(&mut self, r: Result<Response, String>, try_need: Option<String>) {
        match r {
            Err(e) => self.toast = Some((e, true)),
            Ok(Response::Done) => {}
            Ok(Response::Settings { settings, secrets }) => {
                self.settings = *settings;
                self.secrets = secrets.into_iter().collect();
                self.loaded = true;
                self.fields.clear();
            }
            Ok(Response::Memory { notes, episodes }) => self.notes_cache = Some((notes, episodes)),
            Ok(Response::Devices { devices }) => self.devices = Some(devices),
            Ok(Response::PairCode { code, .. }) => self.pair_code = Some(code),
            Ok(Response::Medic { report }) => self.medic = Some(report),
            Ok(Response::Tried { ok, latency_ms, detail }) => {
                if let Some(n) = try_need {
                    self.tries.insert(n, (ok, latency_ms, detail));
                }
            }
        }
    }

    /// Relit les réglages (Alfred a pu en changer) et va sur la page demandée.
    pub fn goto(&mut self, page: &str, focus: &str) {
        self.send(Request::Settings); // les champs reprendront les valeurs relues
        if let Some(p) = Page::from_key(page) {
            self.page = p;
        }
        self.focus = focus.to_string();
        self.notes_cache = None;
        if !focus.is_empty() {
            self.toast = Some((format!("Alfred a préparé « {focus} » : renseignez l'adresse ou la commande et la clé, puis activez-le."), false));
        }
    }

    /// Modifie, valide, enregistre ; rien ne change si la nouvelle version est refusée.
    fn edit(&mut self, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let mut next = self.settings.clone();
        f(&mut next);
        match next.validate() {
            Ok(()) => {
                self.settings = next.clone();
                self.toast = None;
                self.send(Request::PutSettings { settings: Box::new(next) });
                Ok(())
            }
            Err(e) => {
                self.toast = Some((e.to_string(), true));
                Err(e.to_string())
            }
        }
    }

    fn set_secret(&mut self, name: &str, value: &str) -> Result<(), String> {
        let v = value.trim();
        if v.is_empty() {
            return Ok(());
        }
        self.send(Request::SetSecret { name: name.into(), value: v.into() });
        self.secrets.insert(name.into());
        self.toast = Some(("Envoyé au coffre du noyau".into(), false));
        Ok(())
    }

    /// Champ texte (créé une fois, gardé ensuite). Validé à la sortie du champ ou avec Entrée.
    #[allow(clippy::too_many_arguments)]
    fn input(&mut self, key: &str, value: &str, placeholder: &str, masked: bool, commit: Commit, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.fields.contains_key(key) {
            let (v, p) = (value.to_string(), placeholder.to_string());
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(p).masked(masked).default_value(v));
            let k = key.to_string();
            let sub = cx.subscribe_in(&state, window, move |this: &mut Self, s, ev: &InputEvent, window, cx| {
                if !matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    return;
                }
                let Some(f) = this.fields.get(&k) else { return };
                let commit = f.commit.clone();
                let text = s.read(cx).value().to_string();
                // une valeur refusée reste affichée pour être corrigée (l'erreur s'affiche en bas) ;
                // un secret enregistré ne reste jamais à l'écran
                if commit(this, text).is_ok() && masked {
                    s.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                }
                cx.notify();
            });
            self.fields.insert(key.into(), Field { state, commit, _sub: sub });
        } else if let Some(f) = self.fields.get_mut(key) {
            f.commit = commit; // la fermeture peut viser un autre index après un retrait
        }
        Input::new(&self.fields[key].state).appearance(true).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn text_row(&mut self, key: &str, title: &str, caption: &str, value: String, write: fn(&mut Settings, String), window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let commit: Commit = Rc::new(move |this, v| this.edit(|s| write(s, v.trim().to_string())));
        let input = self.input(key, &value, "", false, commit, window, cx);
        row(title, caption, div().w(px(240.0)).child(input))
    }

    fn secret_row(&mut self, name: String, title: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let present = self.secrets.contains(&name);
        let n = name.clone();
        let commit: Commit = Rc::new(move |this, v| this.set_secret(&n, &v));
        let placeholder = if present { "•••••••• enregistré" } else { "Non renseigné" };
        let input = self.input(&format!("secret:{name}"), "", placeholder, true, commit, window, cx);
        let clear = name.clone();
        row(
            title,
            if present { "Dans le trousseau. Saisissez une nouvelle valeur pour la remplacer." } else { "Rangé dans le trousseau, jamais réaffiché." },
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(200.0)).child(input))
                .when(present, |d| {
                    d.child(small_button(SharedString::from(format!("clr-{name}")), "Effacer", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::DeleteSecret { name: clear.clone() });
                        this.secrets.remove(&clear);
                        cx.notify();
                    })))
                }),
        )
    }

    fn toggle_row(&self, id: &str, title: &str, caption: &str, on: bool, write: fn(&mut Settings, bool), cx: &mut Context<Self>) -> AnyElement {
        row(
            title,
            caption,
            toggle(SharedString::from(id.to_string()), on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| write(s, !on));
                cx.notify();
            })),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn stepper_row(&self, id: &str, title: &str, caption: &str, value: f64, min: f64, max: f64, step: f64, unit: &str, write: fn(&mut Settings, f64), cx: &mut Context<Self>) -> AnyElement {
        let id = id.to_string();
        let minus = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
            let _ = this.edit(|s| write(s, (value - step).max(min)));
            cx.notify();
        });
        let plus = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
            let _ = this.edit(|s| write(s, (value + step).min(max)));
            cx.notify();
        });
        let shown = if value.fract() == 0.0 { format!("{value:.0}") } else { format!("{value:.1}") };
        row(
            title,
            caption,
            div()
                .flex()
                .items_center()
                .h(px(24.0))
                .rounded(px(6.0))
                .bg(c_control())
                .child(step_button(SharedString::from(format!("{id}-m")), "−").on_click(minus))
                .child(div().min_w(px(56.0)).flex().justify_center().text_size(px(13.0)).child(format!("{shown}{unit}")))
                .child(step_button(SharedString::from(format!("{id}-p")), "+").on_click(plus)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn segmented_row(&self, id: &str, title: &str, caption: &str, options: &[(&'static str, &'static str)], selected: &str, write: fn(&mut Settings, &str), cx: &mut Context<Self>) -> AnyElement {
        let seg = div().flex().p(px(2.0)).gap(px(2.0)).rounded(px(7.0)).bg(c_control()).children(options.iter().map(|(value, label)| {
            let on = *value == selected;
            let v = *value;
            div()
                .id(SharedString::from(format!("{id}-{value}")))
                .px(px(12.0))
                .h(px(22.0))
                .flex()
                .items_center()
                .rounded(px(5.0))
                .text_size(px(12.0))
                .when(on, |d| d.bg(rgba(0xffffff33)).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                .cursor_pointer()
                .child(*label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| write(s, v));
                    cx.notify();
                }))
        }));
        row(title, caption, seg)
    }

    // -------------------------------------------------------------- pages

    fn general(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.settings.clone();
        vec![
            group(Some("Monsieur"), vec![
                self.text_row("name", "Nom", "Utilisé par Alfred avec parcimonie.", s.general.user_name.clone(), |s, v| s.general.user_name = v, window, cx),
                self.text_row("city", "Ville", "Pour la météo : seule la ville est envoyée.", s.general.home_city.clone(), |s, v| s.general.home_city = v, window, cx),
                self.text_row("tz", "Fuseau horaire", "Exemple : Europe/Paris.", s.general.timezone.clone(), |s, v| s.general.timezone = v, window, cx),
            ], None),
            group(Some("Rythme"), vec![
                self.text_row("brief", "Briefing du matin", "HH:MM. Vide pour le désactiver.", s.general.briefing_time.clone(), |s, v| s.general.briefing_time = v, window, cx),
                self.stepper_row("qs", "Heures calmes : début", "Seuls les appels urgents passent.", s.general.quiet_start as f64, 0.0, 23.0, 1.0, " h", |s, v| s.general.quiet_start = v as u8, cx),
                self.stepper_row("qe", "Heures calmes : fin", "", s.general.quiet_end as f64, 0.0, 23.0, 1.0, " h", |s, v| s.general.quiet_end = v as u8, cx),
            ], None),
            group(Some("Cet appareil"), vec![
                row(
                    "Ouvrir à l'ouverture de session",
                    "Alfred est là sans y penser.",
                    toggle("autostart", crate::autostart::enabled()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Err(e) = crate::autostart::set(!crate::autostart::enabled()) {
                            this.toast = Some((e, true));
                        }
                        cx.notify();
                    })),
                ),
            ], None),
            group(Some("Mises à jour"), vec![
                self.text_row("upd", "Adresse du manifeste", "HTTPS ; seule une mise à jour signée par votre clé est proposée.", s.general.update_url.clone(), |s, v| s.general.update_url = v, window, cx),
            ], None),
            group(Some("Présence"), vec![
                self.stepper_row("away", "Absent après", "Sans activité sur aucun appareil : Alfred appelle au lieu de parler.", s.general.away_after_min as f64, 1.0, 240.0, 1.0, " min", |s, v| s.general.away_after_min = v as u32, cx),
            ], None),
            group(Some("HUD"), vec![
                self.stepper_row("hide", "Disparition", "Après la fin de la conversation.", s.hud.hide_after_secs as f64, 2.0, 60.0, 1.0, " s", |s, v| s.hud.hide_after_secs = v as u32, cx),
            ], None),
        ]
    }

    fn brain(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.settings.clone();
        // choix du fournisseur d'Alfred : lignes à cocher, comme un menu de choix macOS
        let choices: Vec<AnyElement> = s
            .providers
            .iter()
            .filter(|p| p.enabled)
            .map(|p| {
                let on = p.id == s.brain.voice_provider;
                let id = p.id.clone();
                div()
                    .id(SharedString::from(format!("pick-{}", p.id)))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(14.0))
                    .h(px(40.0))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgba(0xffffff08)))
                    .child(radio(on))
                    .child(div().flex_1().text_size(px(13.0)).child(p.label.clone()))
                    .child(div().text_size(px(12.0)).text_color(c_faint()).child(p.model.clone()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let id = id.clone();
                        let _ = this.edit(|s| s.brain.voice_provider = id);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let mut out = vec![
            group(Some("Alfred parle avec"), choices, Some("Claude (abonnement) par défaut. Ajoutez n'importe quel service compatible OpenAI plus bas.")),
            group(None, vec![self.text_row("vigile", "Modèle du Vigile", "Toujours local : il lit vos mails et votre banque.", s.brain.vigile_model.clone(), |s, v| s.brain.vigile_model = v, window, cx)], None),
        ];
        for (i, p) in s.providers.iter().enumerate() {
            out.push(self.provider_group(i, p, window, cx));
        }
        out.push(
            div()
                .flex()
                .justify_end()
                .child(small_button("add-provider", "Ajouter un fournisseur compatible OpenAI…", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|st| {
                        let n = (1..).find(|n| !st.providers.iter().any(|p| p.id == format!("api-{n}"))).unwrap_or(1);
                        st.providers.push(Provider {
                            id: format!("api-{n}"),
                            label: format!("Fournisseur {n}"),
                            kind: ProviderKind::OpenAi,
                            base_url: "https://api.exemple.com/v1".into(),
                            model: "modele".into(),
                            local: false,
                            enabled: true,
                        });
                    });
                    cx.notify();
                })))
                .into_any_element(),
        );
        out
    }

    fn provider_group(&mut self, i: usize, p: &Provider, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fn at(s: &mut Settings, i: usize) -> Option<&mut Provider> {
            s.providers.get_mut(i)
        }
        let kind = match p.kind {
            ProviderKind::ClaudeCli => "Programme claude · abonnement",
            ProviderKind::OpenAi => "API compatible OpenAI",
            ProviderKind::Ollama => "Ollama · sur cette machine",
        };
        let id = p.id.clone();
        let builtin = matches!(p.id.as_str(), "claude" | "local");
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(14.0))
            .py(px(10.0))
            .child(div().size(px(26.0)).rounded(px(6.0)).bg(Page::Brain.tint()).flex().items_center().justify_center().text_size(px(13.0)).child("✦"))
            .child(div().flex().flex_col().child(div().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(p.label.clone())).child(div().text_size(px(11.0)).text_color(c_muted()).child(kind)))
            .child(div().flex_1())
            .when(!builtin, |d| {
                d.child(small_button(SharedString::from(format!("rm-{id}")), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let id = id.clone();
                    this.send(Request::DeleteSecret { name: secrets::provider_key(&id) });
                    let _ = this.edit(|s| {
                        s.providers.retain(|p| p.id != id);
                        if s.brain.voice_provider == id {
                            s.brain.voice_provider = "claude".into();
                        }
                    });
                    cx.notify();
                })))
            })
            .into_any_element();
        let key = |f: &str| format!("prov:{}:{f}", p.id);
        let mut rows = vec![header];
        let commit_label: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(p) = at(s, i) { p.label = v.trim().into() }));
        rows.push(row("Nom", "", div().w(px(240.0)).child(self.input(&key("label"), &p.label, "", false, commit_label, window, cx))));
        if p.kind != ProviderKind::ClaudeCli {
            let c: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(p) = at(s, i) { p.base_url = v.trim().into() }));
            rows.push(row("Adresse de l'API", "HTTPS pour un service distant.", div().w(px(240.0)).child(self.input(&key("url"), &p.base_url, "https://…/v1", false, c, window, cx))));
        }
        let c: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(p) = at(s, i) { p.model = v.trim().into() }));
        rows.push(row("Modèle", "Identifiant exact chez ce fournisseur.", div().w(px(240.0)).child(self.input(&key("model"), &p.model, "", false, c, window, cx))));
        if p.kind == ProviderKind::OpenAi {
            let local = p.local;
            rows.push(row(
                "Sur le réseau local",
                "Données sensibles permises (LM Studio, vLLM…).",
                toggle(SharedString::from(key("local")), local).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| if let Some(p) = at(s, i) { p.local = !local });
                    cx.notify();
                })),
            ));
            rows.push(self.secret_row(secrets::provider_key(&p.id), "Clé d'API", window, cx));
        }
        group(None, rows, None)
    }

    fn mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let servers = self.settings.mcp.clone();
        let mut out: Vec<AnyElement> = Vec::new();
        if servers.is_empty() {
            out.push(group(None, vec![div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucun serveur. Ajoutez-en un pour donner de nouveaux outils à Alfred.").into_any_element()], None));
        }
        for (i, m) in servers.iter().enumerate() {
            out.push(self.mcp_group(i, m, window, cx));
        }
        let add = |http: bool| {
            move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                let _ = this.edit(|st| {
                    let n = (1..).find(|n| !st.mcp.iter().any(|m| m.name == format!("serveur-{n}"))).unwrap_or(1);
                    st.mcp.push(McpServer {
                        name: format!("serveur-{n}"),
                        transport: if http { McpTransport::Http { url: "https://".into(), headers: vec![] } } else { McpTransport::Stdio { command: "npx".into(), args: vec![], env: vec![] } },
                        sensitive: true,
                        autonomous_tools: vec![],
                        enabled: true,
                    });
                });
                cx.notify();
            }
        };
        out.push(
            div()
                .flex()
                .justify_end()
                .gap(px(8.0))
                .child(small_button("add-mcp-http", "Serveur distant (HTTP)…", false).on_click(cx.listener(add(true))))
                .child(small_button("add-mcp-stdio", "Serveur local (commande)…", true).on_click(cx.listener(add(false))))
                .into_any_element(),
        );
        out
    }

    fn mcp_group(&mut self, i: usize, m: &McpServer, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fn at(s: &mut Settings, i: usize) -> Option<&mut McpServer> {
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
                this.send(Request::DeleteSecretPrefix { prefix: format!("mcp:{name}:") });
                let _ = this.edit(|s| s.mcp.retain(|m| m.name != name));
                cx.notify();
            })))
            .into_any_element();
        let key = |f: &str| format!("mcp:{i}:{}:{f}", m.name);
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
        let c: Commit = Rc::new(move |this, v| this.edit(|s| if let Some(m) = at(s, i) { m.name = v.trim().to_lowercase() }));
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
        rows.push(row(
            if is_stdio { "Variables secrètes" } else { "En-têtes secrets" },
            "Noms séparés par des virgules ; leurs valeurs vont dans le trousseau.",
            div().w(px(240.0)).child(self.input(&key("vars"), &vars.join(", "), "NOTION_TOKEN, …", false, c, window, cx)),
        ));
        for var in &vars {
            rows.push(self.secret_row(secrets::mcp_key(&m.name, var), &format!("Valeur de {var}"), window, cx));
        }
        let sensitive = m.sensitive;
        rows.push(row(
            "Contenu sensible",
            "Ce qu'il renvoie ne part jamais vers un modèle cloud sans votre accord.",
            toggle(SharedString::from(key("sens")), sensitive).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let _ = this.edit(|s| if let Some(m) = at(s, i) { m.sensitive = !sensitive });
                cx.notify();
            })),
        ));
        let c: Commit = Rc::new(move |this, v| {
            this.edit(|s| if let Some(m) = at(s, i) { m.autonomous_tools = v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect() })
        });
        rows.push(row(
            "Outils sans validation",
            "Les autres outils demandent votre accord.",
            div().w(px(240.0)).child(self.input(&key("auto"), &m.autonomous_tools.join(", "), "search, …", false, c, window, cx)),
        ));
        let g = group(None, rows, None);
        if self.focus == m.name {
            div().rounded(px(12.0)).border(px(2.0)).border_color(c_accent()).child(g).into_any_element()
        } else {
            g
        }
    }

    fn connectors(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.settings.clone();
        let cal = match s.calendar.source {
            CalendarSource::Auto => "auto",
            CalendarSource::Mac => "mac",
            CalendarSource::Ics => "ics",
        };
        vec![
            group(Some("Gmail"), vec![
                self.text_row("gmail", "Adresse", "Courrier reçu en temps réel.", s.mail.gmail_address.clone(), |s, v| s.mail.gmail_address = v, window, cx),
                self.secret_row(names::GMAIL_APP_PASSWORD.into(), "Mot de passe d'application", window, cx),
            ], None),
            group(Some("Agenda"), vec![
                self.segmented_row("cal", "Source", "", &[("auto", "Automatique"), ("mac", "Mac"), ("ics", "iCal")], cal, |s, v| {
                    s.calendar.source = match v {
                        "mac" => CalendarSource::Mac,
                        "ics" => CalendarSource::Ics,
                        _ => CalendarSource::Auto,
                    }
                }, cx),
                self.secret_row(names::CALENDAR_ICS_URL.into(), "Adresse iCal secrète", window, cx),
            ], None),
            group(Some("Banque"), vec![
                self.secret_row(names::GOCARDLESS_SECRET_ID.into(), "GoCardless : identifiant", window, cx),
                self.secret_row(names::GOCARDLESS_SECRET_KEY.into(), "GoCardless : clé", window, cx),
                self.stepper_row("treso", "Seuil de trésorerie", "Alfred vous prévient en dessous.", s.finance.treasury_threshold, 0.0, 100_000.0, 50.0, " €", |s, v| s.finance.treasury_threshold = v, cx),
                self.stepper_row("horizon", "Horizon", "Jours de projection.", s.finance.horizon_days as f64, 1.0, 60.0, 1.0, " j", |s, v| s.finance.horizon_days = v as u32, cx),
            ], None),
            group(Some("Internet"), vec![
                self.secret_row(names::STAAN_API_KEY.into(), "Clé Staan", window, cx),
                self.secret_row(names::BRAVE_API_KEY.into(), "Clé Brave Search (secours)", window, cx),
            ], Some("Recherche sur Internet : Staan en priorité (index européen, données dans l'UE), Brave en secours. La lecture d'une page marche sans clé ; ce qui vient du web demande votre accord avant toute action, et les adresses de la maison sont refusées.")),
            group(Some("Marchés"), vec![
                self.text_row("watch", "Valeurs suivies", "Symboles Yahoo séparés par des virgules : AIR.PA, ^FCHI, EURUSD=X, BTC-EUR…", s.markets.watchlist.join(", "), |s, v| s.markets.watchlist = v.split(',').map(|x| x.trim().to_uppercase()).filter(|x| !x.is_empty()).collect(), window, cx),
                self.stepper_row("mkt-alert", "Alerte de variation", "Une valeur qui bouge plus que cela dans la journée remonte au Vigile.", s.markets.alert_pct, 1.0, 50.0, 0.5, " %", |s, v| s.markets.alert_pct = v, cx),
            ], Some("Cours de Yahoo Finance (API publique non officielle, sans clé) ; seuls les symboles partent. Pris en compte au prochain démarrage du noyau.")),
            group(Some("GitHub"), vec![
                self.text_row("ghlogin", "Identifiant", "", s.github.login.clone(), |s, v| s.github.login = v, window, cx),
                self.secret_row(names::GITHUB_TOKEN.into(), "Jeton", window, cx),
            ], None),
        ]
    }

    fn voice(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.settings.clone();
        vec![
            group(Some("ElevenLabs"), vec![
                self.secret_row(names::ELEVENLABS_API_KEY.into(), "Clé d'API", window, cx),
                self.text_row("voice", "Voix", "Identifiant de « Paul K — Deep French Narrator ».", s.voice.elevenlabs_voice_id.clone(), |s, v| s.voice.elevenlabs_voice_id = v, window, cx),
                self.text_row("vmodel", "Modèle", "", s.voice.elevenlabs_model.clone(), |s, v| s.voice.elevenlabs_model = v, window, cx),
                self.stepper_row("gain", "Volume", "", (s.voice.gain * 100.0).round() as f64, 10.0, 100.0, 5.0, " %", |s, v| s.voice.gain = (v / 100.0) as f32, cx),
            ], None),
            group(Some("À la maison"), vec![
                self.toggle_row("wake", "Mot « Alfred »", "Écoute locale du mot d'appel.", s.voice.wake_word, |s, v| s.voice.wake_word = v, cx),
                self.toggle_row("barge", "Interruption", "Vous coupez Alfred quand il parle (avec un casque).", s.voice.local_barge_in, |s, v| s.voice.local_barge_in = v, cx),
                self.stepper_row("idle", "Fin de conversation", "Après ce silence.", s.voice.local_idle_secs as f64, 5.0, 120.0, 5.0, " s", |s, v| s.voice.local_idle_secs = v as u32, cx),
            ], None),
            group(Some("Reconnaissance au téléphone"), vec![
                self.toggle_row("stt", "ElevenLabs Scribe", "Réponses plus rapides et meilleure écoute sur la ligne OVH. Votre voix part chez ElevenLabs (sans conservation).", s.voice.stt_after_unlock == SttMode::Elevenlabs, |s, v| s.voice.stt_after_unlock = if v { SttMode::Elevenlabs } else { SttMode::Local }, cx),
            ], Some("Désactivé, tout est reconnu sur ce Mac (Whisper). La phrase secrète est toujours reconnue en local, et Scribe n'entend que ce qui suit.")),
        ]
    }

    fn phone(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.settings.clone();
        vec![
            group(Some("Linphone"), vec![
                self.text_row("lin", "Compte appelé", "Exemple : pseudo@sip.linphone.org.", s.phone.linphone_to.clone(), |s, v| s.phone.linphone_to = v, window, cx),
                self.stepper_row("ring", "Sonnerie", "Avant de passer à la ligne OVH.", s.phone.ring_seconds as f64, 10.0, 120.0, 5.0, " s", |s, v| s.phone.ring_seconds = v as u32, cx),
            ], Some("Appel HD (Opus). Sans réponse, Alfred appelle votre portable par la ligne OVH.")),
            group(Some("Ligne OVH de secours"), vec![
                self.text_row("ovhl", "Identifiant SIP", "", s.phone.ovh_login.clone(), |s, v| s.phone.ovh_login = v, window, cx),
                self.secret_row(names::OVH_SIP_PASSWORD.into(), "Mot de passe SIP", window, cx),
                self.text_row("ovhd", "Domaine", "", s.phone.ovh_domain.clone(), |s, v| s.phone.ovh_domain = v, window, cx),
                self.text_row("ovhp", "Proxy", "", s.phone.ovh_proxy.clone(), |s, v| s.phone.ovh_proxy = v, window, cx),
                self.text_row("mobile", "Portable appelé", "Seul numéro qu'Alfred peut appeler.", s.phone.mobile_to.clone(), |s, v| s.phone.mobile_to = v, window, cx),
            ], None),
            group(Some("Pendant l'appel"), vec![
                self.secret_row(names::VOICE_PASSPHRASE.into(), "Phrase secrète", window, cx),
                self.text_row("debrief", "Débrief quotidien", "HH:MM. Vide pour le désactiver.", s.phone.debrief_time.clone(), |s, v| s.phone.debrief_time = v, window, cx),
                self.stepper_row("maxmin", "Durée maximale", "", s.phone.max_minutes as f64, 1.0, 60.0, 1.0, " min", |s, v| s.phone.max_minutes = v as u32, cx),
            ], Some("Alfred ne dit rien de personnel avant d'avoir entendu la phrase secrète.")),
        ]
    }

    fn memory(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((notes, episodes)) = self.notes_cache.clone() else {
            self.send(Request::Memory);
            return vec![loading("Lecture de la mémoire sur le noyau…")];
        };
        let mut rows: Vec<AnyElement> = notes
            .iter()
            .map(|n| {
                let id = n.id.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(13.0)).child(n.text.clone()))
                            .child(div().text_size(px(11.0)).text_color(c_muted()).child(format!(
                                "Noté le {}{}",
                                akastan_core::store::from_ms(n.created_at).format("%d/%m/%Y"),
                                n.valid_until.map(|u| format!(" · vrai jusqu'au {}", akastan_core::store::from_ms(u).format("%d/%m/%Y"))).unwrap_or_default()
                            ))),
                    )
                    .child(small_button(SharedString::from(format!("forget-{}", n.id)), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some((n, _)) = this.notes_cache.as_mut() {
                            n.retain(|x| x.id != id);
                        }
                        this.send(Request::ForgetNote { id: id.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Rien encore. Dites « Alfred, retiens que… », ou laissez-le noter ce que vous lui confiez.").into_any_element());
        }
        let count = notes.len();
        let mut out = vec![group(Some("Ce qu'Alfred sait de vous"), rows, Some("Gardé chiffré sur le noyau et confié au cerveau à chaque conversation (au téléphone, seulement après la phrase secrète). Jamais de mot de passe ni de code. Chaque nuit, le modèle local fusionne les doublons et oublie les faits dépassés ; les contradictions vous sont posées en question."))];
        if count > 0 {
            out.push(
                div()
                    .flex()
                    .justify_end()
                    .child(small_button("forget-all", "Tout oublier", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::ClearNotes);
                        this.toast = Some((format!("{count} note(s) oubliée(s)"), false));
                        if let Some((n, _)) = this.notes_cache.as_mut() {
                            n.clear();
                        }
                        cx.notify();
                    })))
                    .into_any_element(),
            );
        }
        // conversations passées
        let mut rows: Vec<AnyElement> = episodes
            .iter()
            .rev()
            .map(|e| {
                let id = e.id.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(13.0)).child(e.summary.clone()))
                            .child(div().text_size(px(11.0)).text_color(c_muted()).child(format!("{} · {}", akastan_core::store::from_ms(e.started_at).format("%d/%m/%Y %H:%M"), e.channel))),
                    )
                    .child(small_button(SharedString::from(format!("forget-ep-{}", e.id)), "Oublier", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some((_, ep)) = this.notes_cache.as_mut() {
                            ep.retain(|x| x.id != id);
                        }
                        this.send(Request::ForgetEpisode { id: id.clone() });
                        cx.notify();
                    })))
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            rows.push(div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child("Aucun résumé encore : ils sont écrits la nuit qui suit chaque conversation.").into_any_element());
        }
        out.push(group(Some("Vos conversations"), rows, Some("Transcriptions gardées chiffrées sur le noyau 24 h au plus, résumées la nuit par le modèle local puis effacées. Résumés gardés 30 jours ; Alfred relit ceux des trois derniers jours. La phrase secrète n'est jamais enregistrée.")));
        out.push(
            div()
                .flex()
                .justify_end()
                .child(small_button("forget-history", "Effacer l'historique", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.send(Request::ClearHistory);
                    this.toast = Some(("Historique effacé".into(), false));
                    if let Some((_, ep)) = this.notes_cache.as_mut() {
                        ep.clear();
                    }
                    cx.notify();
                })))
                .into_any_element(),
        );
        out
    }

    /// Choix parmi une liste construite à la volée (fournisseurs…).
    #[allow(clippy::too_many_arguments)]
    fn choice_row(&self, id: &str, title: &str, caption: &str, options: Vec<(String, String)>, selected: &str, write: fn(&mut Settings, String), cx: &mut Context<Self>) -> AnyElement {
        let seg = div().flex().flex_wrap().p(px(2.0)).gap(px(2.0)).rounded(px(7.0)).bg(c_control()).children(options.into_iter().map(|(value, label)| {
            let on = value == selected;
            div()
                .id(SharedString::from(format!("{id}-{value}")))
                .px(px(10.0))
                .h(px(22.0))
                .flex()
                .items_center()
                .rounded(px(5.0))
                .text_size(px(12.0))
                .when(on, |d| d.bg(rgba(0xffffff33)).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(c_muted()).hover(|s| s.text_color(c_text())))
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let v = value.clone();
                    let _ = this.edit(|s| write(s, v));
                    cx.notify();
                }))
        }));
        row(title, caption, div().max_w(px(330.0)).child(seg))
    }

    fn providers(&self, filter: impl Fn(&Provider) -> bool) -> Vec<(String, String)> {
        self.settings.providers.iter().filter(|p| p.enabled && filter(p)).map(|p| (p.id.clone(), p.label.clone())).collect()
    }

    fn is_cloud(&self, id: &str) -> bool {
        self.settings.provider(id).is_some_and(|p| !(p.kind == ProviderKind::Ollama || p.local))
    }

    fn models(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.settings.clone();
        let presets = div()
            .flex()
            .gap(px(8.0))
            .children([("local", "Tout local"), ("equilibre", "Équilibré"), ("qualite", "Qualité maximale")].into_iter().map(|(k, label)| {
                small_button(SharedString::from(format!("preset-{k}")), label, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| s.apply_preset(k));
                    this.toast = Some((format!("Préréglage « {label} » appliqué ; chaque besoin reste modifiable."), false));
                    cx.notify();
                }))
            }))
            .into_any_element();
        let mut phone = vec![(String::new(), "Comme à la maison".to_string())];
        phone.extend(self.providers(|_| true));
        let night_cloud = self.is_cloud(&s.brain.night_provider);
        vec![
            group(Some("Préréglages"), vec![row("Appliquer", "« Tout local » : rien ne sort de chez vous (sauf la voix si ElevenLabs).", presets)], None),
            group(Some("Cerveau"), vec![
                self.choice_row("m-home", "Conversation à la maison", if self.is_cloud(&s.brain.voice_provider) { "En ligne : ce que vous dites part chez ce fournisseur." } else { "Local." }, self.providers(|_| true), &s.brain.voice_provider, |s, v| s.brain.voice_provider = v, cx),
                self.choice_row("m-phone", "Conversation au téléphone", "Peut différer (un modèle plus rapide).", phone, &s.brain.phone_provider, |s, v| s.brain.phone_provider = v, cx),
                self.choice_row("m-night", "Résumés et rangement de la nuit", if night_cloud { "⚠ En ligne : les transcriptions de la journée partent chez ce fournisseur." } else { "Local : les transcriptions ne sortent pas." }, self.providers(|p| p.kind != ProviderKind::ClaudeCli), &s.brain.night_provider, |s, v| s.brain.night_provider = v, cx),
                row("Vigile (tri des mails, de la banque…)", "Toujours local : il lit tout ce qui arrive. Modèle Ollama dans « Cerveau ».", div().text_size(px(12.0)).text_color(c_muted()).child(s.brain.vigile_model.clone())),
                self.toggle_row("m-warm", "Cerveau prêt d'avance", "1 à 3 s gagnées sur la première réponse ; ≈ 150 Mo de mémoire en permanence sur le noyau.", s.brain.warm_session, |s, v| s.brain.warm_session = v, cx),
            ], None),
            group(Some("Écoute et voix"), vec![
                self.segmented_row("m-stt", "Transcription sur l'appareil", if s.voice.stt_device == "scribe" { "⚠ Scribe : après « Alfred », votre phrase part chez ElevenLabs (via le noyau, sans conservation)." } else { "« Auto » : grand modèle avec accélération graphique, plus petit sinon. Votre voix ne quitte pas l'appareil." }, &[("auto", "Auto"), ("turbo", "Grand"), ("small", "Petit"), ("scribe", "Scribe")], &s.voice.stt_device, |s, v| s.voice.stt_device = v.into(), cx),
                self.segmented_row("m-end", "Fin de parole", "Smart Turn comprend qu'une phrase est finie ; « Silence » attend 0,7 s.", &[("smart_turn", "Smart Turn"), ("silence", "Silence")], &s.voice.endpoint, |s, v| s.voice.endpoint = v.into(), cx),
                self.toggle_row("m-unload", "Libérer la transcription au repos", "≈ 1 Go rendu après 10 min sans conversation ; ≈ 1 s de plus sur la demande suivante.", s.voice.unload_idle, |s, v| s.voice.unload_idle = v, cx),
                self.segmented_row("m-call", "Transcription des appels", "Après la phrase secrète (elle, toujours en local).", &[("local", "Whisper local"), ("elevenlabs", "ElevenLabs Scribe")], if s.voice.stt_after_unlock == SttMode::Local { "local" } else { "elevenlabs" }, |s, v| s.voice.stt_after_unlock = if v == "local" { SttMode::Local } else { SttMode::Elevenlabs }, cx),
                row("Voix d'Alfred", "ElevenLabs (clé et voix dans « Voix »).", div().text_size(px(12.0)).text_color(c_muted()).child("ElevenLabs")),
            ], Some("Toujours locaux, non réglables : le mot « Alfred » (sinon le micro partirait en continu) et la phrase secrète au téléphone.")),
        ]
    }

    fn devices_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(devices) = self.devices.clone() else {
            self.send(Request::Devices);
            return vec![loading("Liste des appareils…")];
        };
        let rows: Vec<AnyElement> = devices
            .iter()
            .map(|d| {
                let id = d.id.clone();
                let status = if d.current { "cet appareil".to_string() } else if d.online { "connecté".into() } else { format!("vu le {}", akastan_core::store::from_ms(d.last_seen).format("%d/%m %H:%M")) };
                row(&d.name, &format!("{} · {status}", d.platform), div().when(!d.current, |x| {
                    x.child(small_button(SharedString::from(format!("rm-dev-{}", d.id)), "Retirer", false).text_color(c_danger()).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.send(Request::RevokeDevice { id: id.clone() });
                        if let Some(l) = this.devices.as_mut() {
                            l.retain(|x| x.id != id);
                        }
                        cx.notify();
                    })))
                }))
            })
            .collect();
        let mut out = vec![group(Some("Vos appareils"), rows, Some("Chacun a sa propre clé ; « Retirer » la révoque aussitôt."))];
        let add = small_button("pair", "Ajouter un appareil…", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.send(Request::PairCode);
            cx.notify();
        }));
        let code = self.pair_code.clone();
        out.push(group(Some("Ajouter un appareil"), vec![
            row("Code d'appairage", "À saisir dans Akastan sur le nouvel appareil ; valable 10 minutes, une seule fois.", match &code {
                Some(c) => div().text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD).child(c.clone()).into_any_element(),
                None => add.into_any_element(),
            }),
        ], None));
        out
    }

    fn medic_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.medic.is_none() {
            self.send(Request::Medic);
        }
        let mut checks: Vec<Check> = self.local.lock().map(|l| l.clone()).unwrap_or_default();
        if let Some(r) = &self.medic {
            checks.extend(r.checks.iter().cloned());
        }
        let mut out = Vec::new();
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(small_button("medic-refresh", "Rafraîchir", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.medic = None;
                cx.notify();
            })))
            .children([("cerveau", "Essayer le cerveau"), ("voix", "Essayer la voix"), ("linphone", "Essayer Linphone"), ("ollama", "Essayer Ollama")].into_iter().map(|(need, label)| {
                small_button(SharedString::from(format!("try-{need}")), label, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.tries.insert(need.to_string(), (true, 0, "essai en cours…".into()));
                    this.send(Request::Try { need: need.into() });
                    cx.notify();
                }))
            }))
            .into_any_element();
        out.push(actions);
        let mut tries: Vec<_> = self.tries.iter().collect();
        tries.sort_by_key(|(k, _)| k.as_str());
        if !tries.is_empty() {
            out.push(group(Some("Essais"), tries.into_iter().map(|(k, (ok, ms, detail))| health_row(k, "", if detail.ends_with('…') { Health::Warn } else if *ok { Health::Ok } else { Health::Down }, (*ms > 0).then_some(*ms), detail, None)).collect(), None));
        }
        if checks.is_empty() {
            out.push(loading("Examen des services…"));
            return out;
        }
        let mut groups: Vec<String> = Vec::new();
        for c in &checks {
            if !groups.contains(&c.group) {
                groups.push(c.group.clone());
            }
        }
        for g in groups {
            let rows = checks.iter().filter(|c| c.group == g).map(|c| health_row(&c.name, &c.place, c.health, c.latency_ms, &c.detail, Some(c.cloud))).collect();
            let mut title = g.clone();
            if let Some(f) = title.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            out.push(group(Some(&title), rows, None));
        }
        out
    }

    fn map(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.settings.clone();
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
        nodes.push(("Internet".into(), if self.secrets.contains(names::STAAN_API_KEY) { "Staan + lecture".into() } else if self.secrets.contains(names::BRAVE_API_KEY) { "Brave + lecture".into() } else { "lecture de pages".into() }, true, Page::Connectors));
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
        let (w, h) = (620.0_f32, 460.0_f32);
        let (cxp, cyp) = (w / 2.0, h / 2.0);
        let n = nodes.len().max(1);
        let pos: Vec<(f32, f32)> = (0..nodes.len()).map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / n as f32;
            (cxp + 230.0 * a.cos(), cyp + 180.0 * a.sin())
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

    fn privacy(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.settings.clone();
        let pol = if s.brain.sensitive_policy == SensitivePolicy::Anonymize { "anonymize" } else { "ask" };
        vec![
            group(Some("Données sensibles vers le cloud"), vec![
                self.segmented_row("policy", "Politique", "Mails, banque et outils sensibles.", &[("ask", "Demander"), ("anonymize", "Pseudonymiser")], pol, |s, v| s.brain.sensitive_policy = if v == "anonymize" { SensitivePolicy::Anonymize } else { SensitivePolicy::Ask }, cx),
            ], Some("« Demander » bloque l'envoi jusqu'à votre accord. « Pseudonymiser » remplace noms, adresses et numéros en local avant l'envoi.")),
            group(Some("Discrétion"), vec![
                self.stepper_row("ncool", "Entre deux rappels", "Pour un même sujet.", s.antispam.notify_cooldown_min as f64, 5.0, 1440.0, 5.0, " min", |s, v| s.antispam.notify_cooldown_min = v as u32, cx),
                self.stepper_row("ccool", "Entre deux appels", "Pour un même sujet.", s.antispam.call_cooldown_min as f64, 5.0, 1440.0, 5.0, " min", |s, v| s.antispam.call_cooldown_min = v as u32, cx),
            ], None),
        ]
    }
}

/// Ligne d'Alfred Medic : pastille d'état, nom, lieu, latence, détail.
fn health_row(name: &str, place: &str, health: Health, latency: Option<u32>, detail: &str, cloud: Option<bool>) -> AnyElement {
    let color = match health {
        Health::Ok => rgb(0x30d158),
        Health::Warn => rgb(0xff9f0a),
        Health::Down => rgb(0xff453a),
        Health::Off => rgb(0x8e8e93),
    };
    let mut caption = String::new();
    if !place.is_empty() {
        caption.push_str(place);
    }
    if let Some(c) = cloud {
        if !caption.is_empty() {
            caption.push_str(" · ");
        }
        caption.push_str(if c { "en ligne" } else { "local" });
    }
    if !detail.is_empty() {
        if !caption.is_empty() {
            caption.push_str(" · ");
        }
        caption.push_str(detail);
    }
    div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(8.0))
        .child(div().size(px(9.0)).rounded_full().bg(color))
        .child(div().flex_1().flex().flex_col().gap(px(2.0)).child(div().text_size(px(13.0)).child(name.to_string())).child(div().text_size(px(11.0)).text_color(c_muted()).child(caption)))
        .child(div().text_size(px(12.0)).text_color(c_muted()).child(latency.map(|l| format!("{l} ms")).unwrap_or_default()))
        .into_any_element()
}

/// Bloc d'attente (données en route depuis le noyau).
fn loading(text: &str) -> AnyElement {
    group(None, vec![div().px(px(14.0)).py(px(18.0)).text_size(px(13.0)).text_color(c_muted()).child(text.to_string()).into_any_element()], None)
}

fn matches_query(p: Page, q: &str) -> bool {
    q.is_empty() || p.title().to_lowercase().contains(q) || p.keywords().contains(q)
}

// ------------------------------------------------------------------ éléments

fn row(title: &str, caption: &str, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(16.0))
        .px(px(14.0))
        .min_h(px(44.0))
        .py(px(8.0))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(13.0)).child(title.to_string()))
                .when(!caption.is_empty(), |d| d.child(div().text_size(px(11.0)).text_color(c_muted()).child(caption.to_string()))),
        )
        .child(control)
        .into_any_element()
}

fn group(title: Option<&str>, rows: Vec<AnyElement>, footer: Option<&str>) -> AnyElement {
    let n = rows.len();
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .when_some(title, |d, t| d.child(div().px(px(4.0)).text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(t.to_string())))
        .child(
            div()
                .flex()
                .flex_col()
                .rounded(px(10.0))
                .bg(c_card())
                .border(px(0.5))
                .border_color(rgba(0xffffff0f))
                .children(rows.into_iter().enumerate().map(move |(i, r)| {
                    div().when(i + 1 < n, |d| d.border_b(px(0.5)).border_color(c_sep())).child(r)
                })),
        )
        .when_some(footer, |d, f| d.child(div().px(px(4.0)).text_size(px(11.0)).text_color(c_muted()).child(f.to_string())))
        .into_any_element()
}

/// Interrupteur macOS.
fn toggle(id: impl Into<ElementId>, on: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .w(px(38.0))
        .h(px(22.0))
        .p(px(2.0))
        .rounded_full()
        .bg(if on { c_accent() } else { rgba(0xffffff29) })
        .flex()
        .when(on, |d| d.justify_end())
        .cursor_pointer()
        .child(div().size(px(18.0)).rounded_full().bg(rgb(0xffffff)).shadow_sm())
}

fn radio(on: bool) -> impl IntoElement {
    div()
        .size(px(16.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| d.bg(c_accent()).child(div().size(px(6.0)).rounded_full().bg(rgb(0xffffff))))
        .when(!on, |d| d.border(px(1.0)).border_color(rgba(0xffffff40)))
}

fn small_button(id: impl Into<ElementId>, label: &str, primary: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .h(px(24.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .bg(if primary { c_accent() } else { c_control() })
        .hover(move |s| s.bg(if primary { rgb(0x3395ff) } else { rgba(0xffffff2e) }))
        .cursor_pointer()
        .child(label.to_string())
}

fn step_button(id: impl Into<ElementId>, label: &'static str) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .w(px(26.0))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.0))
        .text_color(c_muted())
        .rounded(px(6.0))
        .hover(|s| s.bg(rgba(0xffffff1a)).text_color(c_text()))
        .cursor_pointer()
        .child(label)
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().to_lowercase();
        let page = self.page;
        let sidebar = div()
            .w(px(220.0))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pt(px(48.0))
            .px(px(10.0))
            .bg(c_sidebar())
            .border_r(px(0.5))
            .border_color(rgba(0x00000066))
            .child(div().mb(px(10.0)).child(Input::new(&self.search).cleanable(true)))
            .children(Page::ALL.into_iter().filter(|p| matches_query(*p, &query)).map(|p| {
                let on = p == page;
                div()
                    .id(SharedString::from(format!("nav-{}", p.title())))
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .when(on, |d| d.bg(c_accent()))
                    .when(!on, |d| d.hover(|s| s.bg(rgba(0xffffff0d))))
                    .cursor_pointer()
                    .child(div().size(px(20.0)).rounded(px(5.0)).bg(p.tint()).flex().items_center().justify_center().text_size(px(11.0)).text_color(rgb(0xffffff)).child(p.glyph()))
                    .child(div().text_size(px(13.0)).child(p.title()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.page = p;
                        this.notes_cache = None; // relue à chaque visite (Alfred a pu noter entre-temps)
                        cx.notify();
                    }))
            }));

        let groups = match page {
            Page::General => self.general(window, cx),
            Page::Brain => self.brain(window, cx),
            Page::Mcp => self.mcp(window, cx),
            Page::Connectors => self.connectors(window, cx),
            Page::Voice => self.voice(window, cx),
            Page::Phone => self.phone(window, cx),
            Page::Memory => self.memory(cx),
            Page::Privacy => self.privacy(cx),
            Page::Models => self.models(cx),
            Page::Map => self.map(cx),
            Page::Devices => self.devices_page(cx),
            Page::Medic => self.medic_page(cx),
        };
        let groups = if self.loaded || matches!(page, Page::Devices | Page::Medic) { groups } else { vec![loading("Connexion au noyau…")] };
        let toast = self.toast.clone();
        let content = div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(52.0))
                    .flex()
                    .items_center()
                    .px(px(28.0))
                    .border_b(px(0.5))
                    .border_color(c_sep())
                    .child(div().text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).child(page.title())),
            )
            .child(
                div()
                    .id("content")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(div().flex().flex_col().gap(px(22.0)).px(px(28.0)).py(px(22.0)).max_w(px(680.0)).children(groups)),
            )
            .when_some(toast, |d, (msg, err)| {
                d.child(
                    div()
                        .px(px(28.0))
                        .py(px(9.0))
                        .border_t(px(0.5))
                        .border_color(c_sep())
                        .text_size(px(12.0))
                        .text_color(if err { c_danger() } else { c_muted() })
                        .child(msg),
                )
            });

        div().size_full().flex().font_family(FONT).text_color(c_text()).bg(c_window()).child(sidebar).child(content)
    }
}

pub fn open(remote: Remote, events: UnboundedSender<HudEvent>, local: LocalChecks, cx: &mut App) -> Option<(AnyWindowHandle, Entity<SettingsWindow>)> {
    let bounds = Bounds::centered(None, size(px(860.0), px(620.0)), cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Réglages d'Akastan".into()), appears_transparent: true, traffic_light_position: Some(point(px(16.0), px(18.0))) }),
        window_min_size: Some(size(px(760.0), px(480.0))),
        focus: true,
        ..Default::default()
    };
    gpui_kit::open_window(opts, cx, move |window, cx| cx.new(|cx| SettingsWindow::new(remote, events, local, window, cx))).ok()
}
