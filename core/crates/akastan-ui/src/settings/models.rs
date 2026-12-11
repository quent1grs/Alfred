//! Modèles par besoin et fournisseurs d'intelligence.

use super::*;

impl SettingsWindow {
    pub(super) fn models(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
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
                self.choice_row("m-local", "Modèle local (Vigile, données sensibles)", "Ollama du noyau ou serveur de votre réseau compatible OpenAI (vLLM, LM Studio, ferme de modèles…). Il lit tout ce qui arrive : jamais en ligne.", self.providers(|p| p.kind == ProviderKind::Ollama || p.local), &s.brain.local_provider, |s, v| s.brain.local_provider = v, cx),
                row("Vigile (tri des mails, de la banque…)", "Modèle du fournisseur local (pour Ollama : réglable dans « Cerveau »).", div().text_size(px(12.0)).text_color(c_muted()).child(match s.provider(&s.brain.local_provider) { Some(p) if p.kind != ProviderKind::Ollama => p.model.clone(), _ => s.brain.vigile_model.clone() })),
                self.choice_row("m-heavy", "Cerveau fort", "Appelé pour une tâche qui demande de la réflexion ; vide : la conversation fait tout.", { let mut v = vec![(String::new(), "Aucun".to_string())]; v.extend(self.providers(|_| true)); v }, &s.brain.heavy_provider, |s, v| s.brain.heavy_provider = v, cx),
                self.stepper_row("m-timeout", "Délai de réponse", "Au-delà, la demande est abandonnée.", s.brain.timeout_secs as f64, 30.0, 600.0, 10.0, " s", |s, v| s.brain.timeout_secs = v as u64, cx),
                self.toggle_row("m-warm", "Cerveau prêt d'avance", "1 à 3 s gagnées sur la première réponse ; ≈ 150 Mo de mémoire en permanence sur le noyau.", s.brain.warm_session, |s, v| s.brain.warm_session = v, cx),
                self.stepper_row("m-budget", "Plafond mensuel", "Au-delà, les veilles s'arrêtent jusqu'au mois suivant ; les conversations continuent. 0 = aucun. Coûts dans Alfred Medic.", s.brain.monthly_budget_usd, 0.0, 500.0, 5.0, " $", |s, v| s.brain.monthly_budget_usd = v, cx),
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

    pub(super) fn brain(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let to_models = div()
            .id("to-models")
            .flex()
            .items_center()
            .gap(px(10.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(c_card())
            .cursor_pointer()
            .hover(|d| d.bg(rgba(0xffffff0a)))
            .child(div().flex_1().text_size(px(12.0)).text_color(c_muted()).child("Ici, les fournisseurs disponibles. Pour choisir lequel sert à quoi (conversation, téléphone, nuit…) :"))
            .child(div().text_size(px(12.0)).text_color(c_accent()).child("Modèles par besoin ›"))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.page = Page::Models;
                cx.notify();
            }))
            .into_any_element();
        let vigile = vec![self.text_row("vigile", "Modèle du Vigile", "Modèle Ollama du noyau ; toujours local : il lit vos mails et votre banque.", s.brain.vigile_model.clone(), |s, v| s.brain.vigile_model = v, window, cx)];
        let mut out = vec![to_models, self.advanced("vigile", vigile, cx)];
        let mut cards = Vec::new();
        for (i, p) in s.providers.iter().enumerate() {
            let kind = match p.kind {
                ProviderKind::ClaudeCli => "Abonnement Claude",
                ProviderKind::OpenAi if p.local => "Compatible OpenAI · local",
                ProviderKind::OpenAi => "Compatible OpenAI · en ligne",
                ProviderKind::Ollama => "Ollama · sur le noyau",
                ProviderKind::Anthropic => "API Anthropic · en ligne",
            };
            let ready = match p.kind {
                ProviderKind::OpenAi | ProviderKind::Anthropic if !p.local => self.secrets.contains(&secrets::provider_key(&p.id)) || self.pending_secrets.contains_key(&secrets::provider_key(&p.id)),
                _ => true,
            };
            let st = if !p.enabled { ("Désactivé", rgb(0x8e8e93), String::new()) } else if ready { ("Prêt", c_success(), String::new()) } else { ("Clé manquante", c_warning(), String::new()) };
            cards.push(self.connection_card(&format!("prov-{i}"), "✦", Page::Brain.tint(), &p.label, kind, vec![format!("Modèle : {}", p.model)], st, Dialog::Provider(i), window, cx));
        }
        out.extend(tiles(cards));
        out.push(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(div().text_size(px(12.0)).text_color(c_muted()).child("Ajouter :"))
                .children(CATALOGUE.iter().enumerate().map(|(n, c)| {
                    small_button(SharedString::from(format!("add-prov-{n}")), c.label, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let c = &CATALOGUE[n];
                        this.open_dialog(Dialog::Provider(this.draft.providers.len()));
                        let _ = this.edit(|st| {
                            let p = c.provider(&st.providers);
                            st.providers.push(p);
                        });
                        cx.notify();
                    }))
                }))
                .into_any_element(),
        );
        out
    }

    pub(super) fn provider_group(&mut self, i: usize, p: &Provider, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        pub(super) fn at(s: &mut Settings, i: usize) -> Option<&mut Provider> {
            s.providers.get_mut(i)
        }
        let kind = match p.kind {
            ProviderKind::ClaudeCli => "Programme claude · abonnement",
            ProviderKind::OpenAi => "API compatible OpenAI",
            ProviderKind::Ollama => "Ollama · sur cette machine",
            ProviderKind::Anthropic => "API Messages d'Anthropic · clé d'API",
        };
        let id = p.id.clone();
        // seul le modèle local en service reste : le Vigile en a besoin (en choisir un autre dans « Modèles par besoin »)
        let builtin = p.id == self.draft.brain.local_provider;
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
                    this.delete_secret(&secrets::provider_key(&id));
                    let _ = this.edit(|s| s.forget_provider(&id));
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
        let loading = self.models_loading.contains(&p.id);
        let fetch = {
            let pid = p.id.clone();
            small_button(SharedString::from(key("list")), if loading { "Lecture…" } else { "Voir les modèles" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let Some(p) = this.draft.provider(&pid).cloned() else { return };
                let key = this.pending_secrets.get(&secrets::provider_key(&pid)).cloned();
                this.models_loading.insert(pid.clone());
                this.send(Request::ProviderModels { provider: Box::new(p), key });
                cx.notify();
            }))
        };
        rows.push(row("Modèle", "Identifiant exact chez ce fournisseur, ou choisi dans sa liste.", div().flex().items_center().gap(px(8.0)).child(div().w(px(240.0)).child(self.input(&key("model"), &p.model, "", false, c, window, cx))).child(fetch)));
        if let Some(list) = self.provider_models.get(&p.id) {
            let q = p.model.to_lowercase();
            let near: Vec<&String> = list.iter().filter(|m| q.is_empty() || m.to_lowercase().contains(&q)).collect();
            let shown: Vec<&String> = if near.len() > 1 { near } else { list.iter().collect() };
            let more = shown.len().saturating_sub(30);
            let chips = div().flex().flex_wrap().gap(px(6.0)).children(shown.into_iter().take(30).enumerate().map(|(n, m)| {
                let (m, on) = (m.clone(), *m == p.model);
                small_button(SharedString::from(format!("{}-m{n}", key("chip"))), &m.clone(), on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let m = m.clone();
                    this.fields.remove(&format!("prov:{}:model", this.draft.providers.get(i).map(|p| p.id.clone()).unwrap_or_default()));
                    let _ = this.edit(|s| if let Some(p) = at(s, i) { p.model = m });
                    cx.notify();
                }))
            }));
            let hint = if more > 0 { format!("{} modèles ; {more} de plus : tapez une partie du nom pour filtrer.", list.len()) } else { format!("{} modèles chez ce fournisseur.", list.len()) };
            rows.push(row("", &hint, chips));
        }
        if matches!(p.kind, ProviderKind::OpenAi | ProviderKind::Ollama) {
            let chips = div().flex().flex_wrap().gap(px(6.0)).children([("", "Auto"), ("none", "Aucune"), ("low", "Faible"), ("medium", "Moyenne"), ("high", "Forte")].into_iter().map(|(v, label)| {
                chip(SharedString::from(format!("{}-{v}", key("effort"))), label, p.reasoning_effort == v).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let _ = this.edit(|s| if let Some(p) = s.providers.get_mut(i) { p.reasoning_effort = v.into() });
                    cx.notify();
                }))
            }));
            rows.push(row("Réflexion", "Moins de réflexion : premier mot plus tôt. « Auto » : le fournisseur décide.", chips));
        }
        if p.kind == ProviderKind::Anthropic {
            rows.push(self.secret_row(secrets::provider_key(&p.id), "Clé d'API", window, cx));
        }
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

    pub(super) fn providers(&self, filter: impl Fn(&Provider) -> bool) -> Vec<(String, String)> {
        self.draft.providers.iter().filter(|p| p.enabled && filter(p)).map(|p| (p.id.clone(), p.label.clone())).collect()
    }

    pub(super) fn is_cloud(&self, id: &str) -> bool {
        self.draft.provider(id).is_some_and(|p| !(p.kind == ProviderKind::Ollama || p.local))
    }
}

/// Fournisseurs proposés à l'ajout : adresse préremplie, le modèle se choisit ensuite dans la liste du fournisseur.
pub(crate) struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub name: &'static str,
    pub kind: ProviderKind,
    pub url: &'static str,
    pub model: &'static str,
    pub local: bool,
}

impl Preset {
    /// Fournisseur prêt à enregistrer, sous un identifiant libre parmi `taken`.
    pub fn provider(&self, taken: &[Provider]) -> Provider {
        let id = (0..).map(|k| if k == 0 { self.id.to_string() } else { format!("{}-{k}", self.id) }).find(|id| !taken.iter().any(|p| p.id == *id)).unwrap_or_default();
        Provider { id, label: self.name.into(), kind: self.kind, base_url: self.url.into(), model: self.model.into(), local: self.local, enabled: true, reasoning_effort: String::new() }
    }

}

const fn api(id: &'static str, label: &'static str, url: &'static str, model: &'static str) -> Preset {
    Preset { id, label, name: label, kind: ProviderKind::OpenAi, url, model, local: false }
}

pub(crate) const CATALOGUE: [Preset; 11] = [
    Preset { id: "ferme", label: "Ferme sur site (vLLM, LM Studio, TGI…)", name: "Ferme de modèles", kind: ProviderKind::OpenAi, url: "http://192.168.1.10:8000/v1", model: "modele", local: true },
    Preset { id: "ollama", label: "Ollama sur un autre serveur", name: "Ollama du réseau", kind: ProviderKind::Ollama, url: "http://192.168.1.10:11434", model: "qwen3:8b", local: true },
    api("openai", "OpenAI", "https://api.openai.com/v1", "gpt-4.1"),
    // API native (Messages), pas la couche compatible OpenAI d'Anthropic, réservée aux essais
    Preset { id: "anthropic", label: "Anthropic (API Claude)", name: "Anthropic", kind: ProviderKind::Anthropic, url: "https://api.anthropic.com/v1", model: "claude-sonnet-5-5", local: false },
    api("mistral", "Mistral", "https://api.mistral.ai/v1", "mistral-large-latest"),
    api("gemini", "Google Gemini", "https://generativelanguage.googleapis.com/v1beta/openai", "gemini-2.5-flash"),
    api("groq", "Groq", "https://api.groq.com/openai/v1", "llama-3.3-70b-versatile"),
    api("openrouter", "OpenRouter", "https://openrouter.ai/api/v1", "openrouter/auto"),
    api("deepseek", "DeepSeek", "https://api.deepseek.com/v1", "deepseek-chat"),
    api("api", "Autre API compatible OpenAI", "https://api.exemple.com/v1", "modele"),
    Preset { id: "claude", label: "Abonnement Claude (programme claude)", name: "Claude (abonnement)", kind: ProviderKind::ClaudeCli, url: "", model: "claude-sonnet-5-5", local: false },
];
