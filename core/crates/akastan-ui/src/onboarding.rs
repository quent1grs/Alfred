//! Assistant de démarrage : appairage avec le noyau, surnom, cerveau, voix, écoute, vérification par Alfred Medic.
//! Chaque étape se reprend ensuite dans les réglages.

use std::collections::HashMap;

use akastan_core::secrets::names;
use akastan_core::settings::{ProviderKind, Settings};
use akastan_link::Remote;
use akastan_link::proto::{Health, ProfileChoice, Request, Response};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, AsyncApp, Bounds, ClickEvent, Context, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task,
    TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions, div, point, prelude::FluentBuilder as _, px, rgb,
    rgba, size,
};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};

use crate::settings::LocalChecks;
use crate::{LinkState, PairRequest};

const STEPS: [&str; 6] = ["Appairage", "Vous", "Cerveau", "Voix", "Écoute", "Vérification"];

pub struct Wizard {
    remote: Remote,
    state: watch::Receiver<LinkState>,
    pair: UnboundedSender<PairRequest>,
    local: LocalChecks,
    step: usize,
    core: Entity<InputState>,
    code: Entity<InputState>,
    new_nickname: Entity<InputState>,
    nickname: Entity<InputState>,
    claude_token: Entity<InputState>,
    openrouter_key: Entity<InputState>,
    eleven_key: Entity<InputState>,
    voice_id: Entity<InputState>,
    new_profile: bool,
    settings: Option<Settings>,
    secrets: Vec<String>,
    tries: HashMap<String, (bool, u32, String)>,
    medic: Option<Vec<(String, Health, String)>>,
    message: Option<(String, bool)>,
    busy: bool,
    handle: AnyWindowHandle,
    _watch: Task<()>,
}

fn input(window: &mut Window, cx: &mut Context<Wizard>, placeholder: &str, value: &str, masked: bool) -> Entity<InputState> {
    let (p, v) = (placeholder.to_string(), value.to_string());
    cx.new(|cx| InputState::new(window, cx).placeholder(p).masked(masked).default_value(v))
}

impl Wizard {
    fn new(remote: Remote, state: watch::Receiver<LinkState>, pair: UnboundedSender<PairRequest>, local: LocalChecks, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut st = state.clone();
        let watch = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                let s = st.borrow_and_update().clone();
                let alive = this.update(cx, |w, cx| {
                    if s.paired && s.connected && w.step == 0 {
                        w.step = 1;
                        w.load(cx);
                    }
                    cx.notify();
                });
                if alive.is_err() || st.changed().await.is_err() {
                    break;
                }
            }
        });
        let paired = state.borrow().paired;
        let mut w = Self {
            core: input(window, cx, "facultatif (ex. 192.168.1.20:47470)", "", false),
            code: input(window, cx, "123456-ABCD2345 ou akastan:…", "", false),
            new_nickname: input(window, cx, "Monsieur, Madame, un prénom…", "", false),
            nickname: input(window, cx, "Monsieur", "", false),
            claude_token: input(window, cx, "facultatif : jeton « claude setup-token »", "", true),
            openrouter_key: input(window, cx, "clé OpenRouter (sk-or-…)", "", true),
            eleven_key: input(window, cx, "clé d'API ElevenLabs", "", true),
            voice_id: input(window, cx, "identifiant de la voix", "", false),
            remote,
            state,
            pair,
            local,
            step: if paired { 1 } else { 0 },
            new_profile: false,
            settings: None,
            secrets: Vec::new(),
            tries: HashMap::new(),
            medic: None,
            message: None,
            busy: false,
            handle: window.window_handle(),
            _watch: watch,
        };
        if paired {
            w.load(cx);
        }
        w
    }

    /// Requête au noyau ; la réponse revient dans la fenêtre.
    fn call(&mut self, req: Request, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Result<Response, String>, &mut Window, &mut Context<Self>) + 'static) {
        let remote = self.remote.clone();
        let handle = self.handle;
        self.busy = true;
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let r = remote.call(req).await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |w, cx| {
                    w.busy = false;
                    then(w, r, window, cx);
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.call(Request::Settings, cx, |w, r, window, cx| {
            if let Ok(Response::Settings { settings, secrets }) = r {
                w.nickname.update(cx, |i, cx| i.set_value(settings.general.user_name.clone(), window, cx));
                w.voice_id.update(cx, |i, cx| i.set_value(settings.voice.elevenlabs_voice_id.clone(), window, cx));
                w.settings = Some(*settings);
                w.secrets = secrets;
            }
        });
    }

    fn put(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        let Some(mut s) = self.settings.clone() else { return };
        f(&mut s);
        if let Err(e) = s.validate() {
            self.message = Some((e.to_string(), true));
            return;
        }
        self.settings = Some(s.clone());
        self.call(Request::PutSettings { settings: Box::new(s) }, cx, |w, r, _, _| {
            if let Err(e) = r {
                w.message = Some((e, true));
            }
        });
    }

    fn secret(&mut self, name: &str, field: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let v = field.read(cx).value().trim().to_string();
        if v.is_empty() {
            return;
        }
        field.update(cx, |i, cx| i.set_value(String::new(), window, cx));
        self.secrets.push(name.into());
        self.call(Request::SetSecret { name: name.into(), value: v }, cx, |w, r, _, _| {
            if let Err(e) = r {
                w.message = Some((e, true));
            }
        });
    }

    fn try_need(&mut self, need: &'static str, cx: &mut Context<Self>) {
        self.tries.insert(need.into(), (true, 0, "essai en cours…".into()));
        self.call(Request::Try { need: need.into() }, cx, move |w, r, _, _| {
            let v = match r {
                Ok(Response::Tried { ok, latency_ms, detail }) => (ok, latency_ms, detail),
                Ok(_) => (false, 0, String::new()),
                Err(e) => (false, 0, e),
            };
            w.tries.insert(need.into(), v);
        });
    }

    fn do_pair(&mut self, cx: &mut Context<Self>) {
        let core = self.core.read(cx).value().trim().to_string();
        let code = self.code.read(cx).value().trim().to_string();
        let profile = if self.new_profile {
            ProfileChoice::New { nickname: self.new_nickname.read(cx).value().trim().to_string() }
        } else {
            ProfileChoice::Existing { id: akastan_core::profiles::MAIN.into() }
        };
        let (tx, rx) = oneshot::channel();
        if self.pair.send(PairRequest { core, code, profile, trust_new: false, reply: tx }).is_err() {
            return;
        }
        self.busy = true;
        self.message = Some(("Appairage…".into(), false));
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let r = rx.await.unwrap_or_else(|_| Err("client arrêté".into()));
            let _ = this.update(cx, |w, cx| {
                w.busy = false;
                w.message = Some(match r {
                    Ok(nick) => (format!("Appairé. Bonjour, {nick}."), false),
                    Err(e) => (e, true),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Alfred doit être là sans qu'on y pense : ouverture avec la session (réglable dans Général)
        if let Err(e) = crate::autostart::set(true) {
            tracing_warn(&e);
        }
        self.call(Request::Onboarded, cx, |_, _, window, _| window.remove_window());
        let _ = window;
    }

    fn body(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let st = self.state.borrow().clone();
        let col = || div().flex().flex_col().gap(px(14.0));
        match self.step {
            0 => col()
                .child(text("Associez cet appareil à votre noyau Alfred (la machine où il tourne en permanence)."))
                .child(field("Code ou invitation", Input::new(&self.code).into_any_element()))
                .child(field("Adresse directe du noyau (facultatif)", Input::new(&self.core).into_any_element()))
                .child(hint("Sur le noyau : « akastand pair », ou Réglages > Appareils sur un appareil déjà associé. Sur ce même Mac, l'appairage se fait seul."))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(chip("p-main", "Profil principal", !self.new_profile).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                            w.new_profile = false;
                            cx.notify();
                        })))
                        .child(chip("p-new", "Nouvelle personne", self.new_profile).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                            w.new_profile = true;
                            cx.notify();
                        }))),
                )
                .when(self.new_profile, |d| d.child(field("Comment Alfred vous appellera", Input::new(&self.new_nickname).into_any_element())))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(button("pair", "Appairer", true).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                            w.do_pair(cx);
                            cx.notify();
                        })))
                        .when(crate::autostart::bundled_core().is_some(), |d| {
                            d.child(button("install-core", "Installer le noyau sur cet appareil", false).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                                // le noyau démarre, crée son code ; l'appareil s'appaire alors tout seul
                                w.message = Some(match crate::autostart::install_core() {
                                    Ok(m) => (format!("{m} Appairage automatique en cours…"), false),
                                    Err(e) => (e, true),
                                });
                                cx.notify();
                            })))
                        }),
                )
                .child(hint("Un seul appareil, toujours allumé ? Installez-y le noyau : Alfred y tournera en permanence."))
                .into_any_element(),
            _ if !st.connected => col().child(text("Connexion au noyau…")).child(hint(&st.problem)).into_any_element(),
            1 => col()
                .child(text("Comment Alfred doit-il s'adresser à vous ?"))
                .child(field("Surnom", Input::new(&self.nickname).into_any_element()))
                .child(hint("« Monsieur », « Madame », un prénom… Alfred l'emploie avec parcimonie."))
                .into_any_element(),
            2 => {
                let s = self.settings.clone().unwrap_or_default();
                let providers: Vec<_> = s.providers.iter().filter(|p| p.enabled).cloned().collect();
                let mut c = col().child(text("Quel cerveau pour Alfred ? (Les autres besoins se règlent ensuite dans « Modèles par besoin ».)"));
                for p in providers {
                    let on = p.id == s.brain.voice_provider;
                    let id = p.id.clone();
                    let sub = match p.kind {
                        ProviderKind::ClaudeCli => "abonnement Claude · en ligne",
                        ProviderKind::Ollama => "sur le noyau · local",
                        ProviderKind::OpenAi if p.local => "serveur à vous · local",
                        ProviderKind::OpenAi => "clé d'API · en ligne",
                        ProviderKind::Anthropic => "API Anthropic · en ligne",
                    };
                    c = c.child(chip(SharedString::from(format!("b-{id}")), &format!("{} — {sub}", p.label), on).on_click(cx.listener(move |w, _: &ClickEvent, _, cx| {
                        let id = id.clone();
                        w.put(cx, |s| s.brain.voice_provider = id);
                        cx.notify();
                    })));
                }
                // OpenRouter : des centaines de modèles avec une seule clé, préréglé
                let or_on = s.brain.voice_provider == "openrouter";
                c = c.child(chip("b-openrouter-preset", "OpenRouter — une clé, des centaines de modèles", or_on).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                    w.put(cx, |s| {
                        if !s.providers.iter().any(|p| p.id == "openrouter") {
                            s.providers.push(akastan_core::settings::Provider { id: "openrouter".into(), label: "OpenRouter".into(), kind: ProviderKind::OpenAi, base_url: "https://openrouter.ai/api/v1".into(), model: "openrouter/auto".into(), local: false, enabled: true, reasoning_effort: String::new() });
                        }
                        s.brain.voice_provider = "openrouter".into();
                    });
                    cx.notify();
                })));
                if or_on {
                    c = c.child(field("Clé OpenRouter", Input::new(&self.openrouter_key).into_any_element())).child(hint("openrouter.ai > Keys. Elle part dans le coffre du noyau."));
                }
                c.child(field("Jeton d'abonnement (noyau sur un serveur)", Input::new(&self.claude_token).into_any_element()))
                    .child(hint("Seulement si le noyau n'a pas de session « claude » : lancez « claude setup-token » sur votre poste et collez le jeton. Il va dans le coffre du noyau."))
                    .child(button("try-b", "Essayer le cerveau", false).on_click(cx.listener(|w, _: &ClickEvent, window, cx| {
                        let f = w.claude_token.clone();
                        w.secret(names::CLAUDE_TOKEN, &f, window, cx);
                        let k = w.openrouter_key.clone();
                        w.secret(&akastan_core::secrets::provider_key("openrouter"), &k, window, cx);
                        w.try_need("cerveau", cx);
                        cx.notify();
                    })))
                    .child(result(self.tries.get("cerveau")))
                    .into_any_element()
            }
            3 => col()
                .child(text("La voix d'Alfred (ElevenLabs)."))
                .child(field(if self.secrets.iter().any(|s| s == names::ELEVENLABS_API_KEY) { "Clé d'API (déjà enregistrée)" } else { "Clé d'API" }, Input::new(&self.eleven_key).into_any_element()))
                .child(field("Voix", Input::new(&self.voice_id).into_any_element()))
                .child(hint("La clé part dans le coffre du noyau et n'est plus jamais affichée. Seul le texte qu'Alfred prononce est envoyé à ElevenLabs."))
                .child(button("try-v", "Essayer la voix", false).on_click(cx.listener(|w, _: &ClickEvent, window, cx| {
                    let f = w.eleven_key.clone();
                    w.secret(names::ELEVENLABS_API_KEY, &f, window, cx);
                    let v = w.voice_id.read(cx).value().trim().to_string();
                    w.put(cx, |s| s.voice.elevenlabs_voice_id = v);
                    w.try_need("voix", cx);
                    cx.notify();
                })))
                .child(result(self.tries.get("voix")))
                .into_any_element(),
            4 => {
                let s = self.settings.clone().unwrap_or_default();
                col()
                    .child(text("L'écoute, sur cet appareil : votre voix ne le quitte pas, seul le texte part au noyau."))
                    .child(
                        div().flex().gap(px(8.0)).children([("auto", "Auto"), ("turbo", "Grand modèle"), ("small", "Petit modèle"), ("scribe", "Scribe (en ligne)")].into_iter().map(|(k, l)| {
                            chip(SharedString::from(format!("stt-{k}")), l, s.voice.stt_device == k).on_click(cx.listener(move |w, _: &ClickEvent, _, cx| {
                                w.put(cx, |s| s.voice.stt_device = k.into());
                                cx.notify();
                            }))
                        })),
                    )
                    .child(hint("« Auto » : grand modèle avec accélération graphique (Mac Apple Silicon), petit sinon. Le mot « Alfred » est toujours détecté sur l'appareil."))
                    .child(
                        div().flex().gap(px(8.0)).children([("smart_turn", "Smart Turn"), ("silence", "Silence")].into_iter().map(|(k, l)| {
                            chip(SharedString::from(format!("end-{k}")), l, s.voice.endpoint == k).on_click(cx.listener(move |w, _: &ClickEvent, _, cx| {
                                w.put(cx, |s| s.voice.endpoint = k.into());
                                cx.notify();
                            }))
                        })),
                    )
                    .child(hint("Smart Turn comprend qu'une phrase est finie, et vous laisse hésiter."))
                    .into_any_element()
            }
            _ => {
                if self.medic.is_none() && !self.busy {
                    self.call(Request::Medic, cx, |w, r, _, _| {
                        if let Ok(Response::Medic { report }) = r {
                            w.medic = Some(report.checks.into_iter().map(|c| (c.name, c.health, c.detail)).collect());
                        }
                    });
                }
                let mut rows: Vec<(String, Health, String)> = self.local.lock().map(|l| l.iter().map(|c| (c.name.clone(), c.health, c.detail.clone())).collect()).unwrap_or_default();
                rows.extend(self.medic.clone().unwrap_or_default());
                let ready = rows.iter().all(|(_, h, _)| *h != Health::Down);
                col()
                    .child(text(if ready { "Tout est prêt." } else { "Quelques points restent à régler (en rouge) ; vous pourrez y revenir dans Alfred Medic." }))
                    .children(rows.into_iter().map(|(n, h, d)| {
                        let color = match h {
                            Health::Ok => rgb(0x30d158),
                            Health::Warn => rgb(0xff9f0a),
                            Health::Down => rgb(0xff453a),
                            Health::Off => rgb(0x8e8e93),
                        };
                        div().flex().items_center().gap(px(10.0)).child(div().size(px(8.0)).rounded_full().bg(color)).child(div().text_size(px(13.0)).child(n)).child(div().text_size(px(11.0)).text_color(rgba(0xebebf599)).child(d))
                    }))
                    .child(button("finish", "Alfred est prêt", true).on_click(cx.listener(|w, _: &ClickEvent, window, cx| w.finish(window, cx))))
                    .into_any_element()
            }
        }
        .into_any_element()
    }
}

fn text(t: &str) -> AnyElement {
    div().text_size(px(14.0)).child(t.to_string()).into_any_element()
}

fn hint(t: &str) -> AnyElement {
    div().text_size(px(11.0)).text_color(rgba(0xebebf599)).child(t.to_string()).into_any_element()
}

fn field(label: &str, control: AnyElement) -> AnyElement {
    div().flex().flex_col().gap(px(4.0)).child(div().text_size(px(12.0)).text_color(rgba(0xebebf5cc)).child(label.to_string())).child(control).into_any_element()
}

fn result(r: Option<&(bool, u32, String)>) -> AnyElement {
    match r {
        None => div().into_any_element(),
        Some((ok, ms, detail)) => div()
            .text_size(px(12.0))
            .text_color(if detail.ends_with('…') { rgba(0xebebf599) } else if *ok { rgb(0x30d158) } else { rgb(0xff453a) })
            .child(if *ms > 0 { format!("{detail} ({ms} ms)") } else { detail.clone() })
            .into_any_element(),
    }
}

fn button(id: &'static str, label: &str, primary: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .bg(if primary { rgb(0x0a84ff) } else { rgba(0xffffff1f) })
        .cursor_pointer()
        .child(label.to_string())
}

fn chip(id: impl Into<gpui_kit::ElementId>, label: &str, on: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .text_size(px(12.0))
        .border(px(1.0))
        .border_color(if on { rgb(0x0a84ff) } else { rgba(0xffffff1f) })
        .when(on, |d| d.bg(rgba(0x0a84ff33)))
        .cursor_pointer()
        .child(label.to_string())
}

impl Render for Wizard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let step = self.step;
        let body = self.body(window, cx);
        let paired = self.state.borrow().paired;
        let message = self.message.clone();
        let nav = div()
            .flex()
            .justify_between()
            .child(div().when(step > 1 || (step == 1 && !paired), |d| {
                d.child(button("back", "Précédent", false).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                    w.step = w.step.saturating_sub(1).max(if w.state.borrow().paired { 1 } else { 0 });
                    cx.notify();
                })))
            }))
            .child(div().when((1..5).contains(&step), |d| {
                d.child(button("next", "Suivant", true).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                    if w.step == 1 {
                        let nick = w.nickname.read(cx).value().trim().to_string();
                        if !nick.is_empty() {
                            w.put(cx, |s| s.general.user_name = nick);
                        }
                    }
                    w.step = (w.step + 1).min(STEPS.len() - 1);
                    if w.step == STEPS.len() - 1 {
                        w.medic = None;
                    }
                    cx.notify();
                })))
            }));
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .px(px(32.0))
            .pt(px(44.0))
            .pb(px(24.0))
            .bg(rgb(0x1e1e1f))
            .text_color(rgb(0xf2f2f4))
            .font_family(".SystemUIFont")
            .child(div().flex().gap(px(6.0)).children(STEPS.iter().enumerate().map(|(i, s)| {
                div().text_size(px(11.0)).px(px(8.0)).py(px(3.0)).rounded(px(5.0)).when(i == step, |d| d.bg(rgb(0x0a84ff))).when(i != step, |d| d.text_color(rgba(0xebebf55c))).child(*s)
            })))
            .child(div().text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD).child(STEPS[step]))
            .child(div().id("wizard-body").flex_1().overflow_y_scroll().child(body))
            .when_some(message, |d, (m, err)| d.child(div().text_size(px(12.0)).text_color(if err { rgb(0xff453a) } else { rgb(0x30d158) }).child(m)))
            .child(nav)
    }
}

pub fn open(remote: Remote, state: watch::Receiver<LinkState>, pair: UnboundedSender<PairRequest>, local: LocalChecks, cx: &mut App) -> Option<AnyWindowHandle> {
    let bounds = Bounds::centered(None, size(px(620.0), px(560.0)), cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Bienvenue — Alfred".into()), appears_transparent: true, traffic_light_position: Some(point(px(16.0), px(18.0))) }),
        focus: true,
        ..Default::default()
    };
    gpui_kit::open_window(opts, cx, move |window, cx| cx.new(|cx| Wizard::new(remote, state, pair, local, window, cx))).ok().map(|(h, _)| h)
}

fn tracing_warn(e: &str) {
    eprintln!("akastan : ouverture automatique : {e}");
}
