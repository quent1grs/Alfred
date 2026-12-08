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
            adv,
        ]
    }
}
