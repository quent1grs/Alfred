//! Voix d'Alfred et conversation.

use super::*;

impl SettingsWindow {
    pub(super) fn voice(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        // voix choisie par son nom (liste du compte ElevenLabs du serveur) ; l'identifiant brut reste en avancé
        if self.voices.is_none() {
            self.fetch(Request::Voices);
        }
        let current = s.voice.elevenlabs_voice_id.clone();
        let voice_row = match self.voices.clone().filter(|v| !v.is_empty()) {
            Some(mut list) => {
                if !current.is_empty() && !list.iter().any(|(id, _)| *id == current) {
                    list.insert(0, (current.clone(), "Voix actuelle".into()));
                }
                let tried = self.tries.get("voix").cloned();
                let caption = match &tried {
                    Some((_, _, d)) if d.ends_with('…') => d.clone(),
                    Some((true, _, _)) => "Écoutée sur le Mac du noyau.".into(),
                    Some((false, _, d)) => d.clone(),
                    None => String::new(),
                };
                row("Voix", &caption, self.voice_picker(list, cx))
            }
            None => row("Voix", if self.failed.contains("voices") { "Liste des voix indisponible (clé ElevenLabs du serveur)." } else { "Chargement des voix…" }, small_button("voice-listen", "Écouter", false).opacity(0.4).cursor_default()),
        };
        let adv = vec![
            self.text_row("voice", "Identifiant de la voix", "", s.voice.elevenlabs_voice_id.clone(), |s, v| s.voice.elevenlabs_voice_id = v, window, cx),
            self.text_row("vmodel", "Modèle ElevenLabs", "", s.voice.elevenlabs_model.clone(), |s, v| s.voice.elevenlabs_model = v, window, cx),
        ];
        let adv = self.advanced("voice", adv, cx);
        let mut main = Vec::new();
        if self.admin {
            main.push(self.secret_row(names::ELEVENLABS_API_KEY.into(), "Clé ElevenLabs", window, cx));
        }
        main.push(voice_row);
        main.push(self.stepper_row("gain", "Volume", "", (s.voice.gain * 100.0).round() as f64, 10.0, 100.0, 5.0, " %", |s, v| s.voice.gain = (v / 100.0) as f32, cx));
        vec![
            group(Some("Voix d'Alfred"), main, Some("Seul le texte prononcé part chez ElevenLabs.")),
            group(Some("Conversation"), vec![
                self.toggle_row("wake", "Mot « Alfred »", "Écoute locale du mot d'appel sur vos appareils.", s.voice.wake_word, |s, v| s.voice.wake_word = v, cx),
                self.toggle_row("barge", "Interruption", "Vous coupez Alfred quand il parle.", s.voice.local_barge_in, |s, v| s.voice.local_barge_in = v, cx),
                self.stepper_row("idle", "Fin de conversation", "Après ce silence.", s.voice.local_idle_secs as f64, 5.0, 120.0, 5.0, " s", |s, v| s.voice.local_idle_secs = v as u32, cx),
            ], Some("Transcription et fin de parole : Modèles par besoin.")),
            self.voice_id_group(cx),
            self.open_space_group(cx),
            adv,
        ]
    }

    /// Sélecteur fermé (« The curator ▾ ») qui ouvre une liste défilante, et « Écouter » : la voix dit une phrase.
    fn voice_picker(&mut self, list: Vec<(String, String)>, cx: &mut Context<Self>) -> AnyElement {
        let current = self.draft.voice.elevenlabs_voice_id.clone();
        let pick: Pick = Rc::new(|this, v| {
            let _ = this.edit(|s| s.voice.elevenlabs_voice_id = v);
            this.tries.remove("voix");
        });
        let picker = self.dropdown("voice", 200.0, list, &current, pick, cx);
        let listen = small_button("voice-listen", "Écouter", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            // la voix enregistrée dit « Bonjour, je suis Alfred. » sur le Mac du noyau
            this.autosave();
            this.tries.insert("voix".into(), (true, 0, "Écoute en cours…".into()));
            this.send(Request::Try { need: "voix".into() });
            cx.notify();
        }));
        div().flex().items_center().gap(px(8.0)).child(picker).child(listen).into_any_element()
    }

    /// Empreinte de la voix de Monsieur : enregistrée ou non, et l'enregistrement lui-même.
    fn voice_id_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let known = self.secrets.contains(names::VOICE_ID);
        let mut rows = vec![row(
            "Empreinte de votre voix",
            if known { "Chiffrée sur le noyau ; le son n'est jamais gardé." } else { "Non enregistrée : Alfred répond à toute voix." },
            small_button("voice-id-start", if known { "Recommencer" } else { "Enregistrer ma voix" }, !known).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.start_voice_id(cx))),
        )];
        if let Some((c, _)) = &self.calib {
            rows.push(div().px(px(ds::S4)).py(px(ds::S3)).child(c.clone()).into_any_element());
        }
        group(Some("Votre voix"), rows, Some("Quatre phrases, environ 15 s."))
    }

    /// Mode open space : il demande l'empreinte de la voix (sinon un collègue pourrait parler à Alfred).
    fn open_space_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let known = self.secrets.contains(names::VOICE_ID);
        let row = if known || self.draft.voice.open_space {
            self.toggle_row("openspace", "Mode open space", "Votre voix seulement, réponses brèves, alertes muettes.", self.draft.voice.open_space, |s, v| s.voice.open_space = v, cx)
        } else {
            row("Mode open space", "Enregistrez d'abord votre voix ci-dessus.", div())
        };
        group(Some("Bureau partagé"), vec![row], Some("Maintenez ⌥ Espace pour parler sans dire « Alfred »."))
    }

    fn start_voice_id(&mut self, cx: &mut Context<Self>) {
        if let Some((c, _)) = &self.calib {
            c.update(cx, |c, cx| c.restart(cx));
            return;
        }
        let services = crate::services::Services { voice: std::sync::Arc::new(crate::enroll::LocalEnrollment::new(self.remote.clone())), ..crate::services::Services::mock() };
        let calib = cx.new(|_| crate::voice_calib::VoiceCalibration::new(services));
        let sub = cx.subscribe(&calib, |this: &mut Self, _, _: &crate::voice_calib::CalibrationDone, cx| {
            this.secrets.insert(names::VOICE_ID.to_string());
            this.toast = Some(("Votre voix est enregistrée.".into(), false));
            cx.notify();
        });
        calib.update(cx, |c, cx| c.start(cx));
        self.calib = Some((calib, sub));
        cx.notify();
    }
}
