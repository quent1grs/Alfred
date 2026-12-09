//! Voix d'Alfred et conversation.

use super::*;

impl SettingsWindow {
    pub(super) fn voice(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let adv = vec![self.text_row("vmodel", "Modèle ElevenLabs", "", s.voice.elevenlabs_model.clone(), |s, v| s.voice.elevenlabs_model = v, window, cx)];
        let adv = self.advanced("voice", adv, cx);
        vec![
            group(Some("Voix d'Alfred"), vec![
                self.secret_row(names::ELEVENLABS_API_KEY.into(), "Clé ElevenLabs", window, cx),
                self.text_row("voice", "Voix", "Identifiant de la voix ElevenLabs.", s.voice.elevenlabs_voice_id.clone(), |s, v| s.voice.elevenlabs_voice_id = v, window, cx),
                self.stepper_row("gain", "Volume", "", (s.voice.gain * 100.0).round() as f64, 10.0, 100.0, 5.0, " %", |s, v| s.voice.gain = (v / 100.0) as f32, cx),
            ], Some("Seul le texte qu'Alfred prononce part chez ElevenLabs.")),
            group(Some("Conversation"), vec![
                self.toggle_row("wake", "Mot « Alfred »", "Écoute locale du mot d'appel sur vos appareils.", s.voice.wake_word, |s, v| s.voice.wake_word = v, cx),
                self.toggle_row("barge", "Interruption", "Vous coupez Alfred quand il parle. Toujours possible avec l'annulation d'écho du Mac ; sinon, à activer avec un casque.", s.voice.local_barge_in, |s, v| s.voice.local_barge_in = v, cx),
                self.stepper_row("idle", "Fin de conversation", "Après ce silence.", s.voice.local_idle_secs as f64, 5.0, 120.0, 5.0, " s", |s, v| s.voice.local_idle_secs = v as u32, cx),
            ], Some("Transcription et fin de parole : Modèles par besoin.")),
            self.voice_id_group(cx),
            self.open_space_group(cx),
            adv,
        ]
    }

    /// Empreinte de la voix de Monsieur : enregistrée ou non, et l'enregistrement lui-même.
    fn voice_id_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let known = self.secrets.contains(names::VOICE_ID);
        let mut rows = vec![row(
            "Empreinte de votre voix",
            if known { "Enregistrée sur votre noyau, chiffrée. Le son n'est jamais gardé." } else { "Pas encore enregistrée : Alfred répond à toute voix qui dit « Alfred »." },
            small_button("voice-id-start", if known { "Recommencer" } else { "Enregistrer ma voix" }, !known).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.start_voice_id(cx))),
        )];
        if let Some((c, _)) = &self.calib {
            rows.push(div().px(px(ds::S4)).py(px(ds::S3)).child(c.clone()).into_any_element());
        }
        group(Some("Votre voix"), rows, Some("Quatre phrases lues à voix haute, environ 15 s. Sert à ne répondre qu'à vous dans un bureau partagé."))
    }

    /// Mode open space : il demande l'empreinte de la voix (sinon un collègue pourrait parler à Alfred).
    fn open_space_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let known = self.secrets.contains(names::VOICE_ID);
        let row = if known || self.draft.voice.open_space {
            self.toggle_row("openspace", "Mode open space", "Alfred ne répond qu'à votre voix, reste bref à voix haute et montre ses alertes en cartes silencieuses.", self.draft.voice.open_space, |s, v| s.voice.open_space = v, cx)
        } else {
            row("Mode open space", "Enregistrez d'abord votre voix ci-dessus : Alfred ne doit répondre qu'à vous.", div())
        };
        group(Some("Bureau partagé"), vec![row], Some("Maintenez ⌥ Espace pour parler à voix basse sans dire « Alfred » ; relâchez pour envoyer. Un appui bref ouvre simplement la conversation."))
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
