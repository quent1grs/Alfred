//! Téléphone : votre numéro, Linphone, ligne OVH de secours, pendant l'appel, par écrit, absence.

use super::*;

impl SettingsWindow {
    pub(super) fn phone(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = self.draft.clone();
        let admin = self.admin;
        let mut out = vec![
            group(Some("Votre numéro"), vec![
                self.text_row("mobile", "Portable appelé", "Format international, comme +33612345678. Seul numéro qu'Alfred peut appeler.", s.phone.mobile_to.clone(), |s, v| s.phone.mobile_to = v, window, cx),
            ], Some("Alfred vous appelle quand vous n'êtes pas devant l'ordinateur.")),
            group(Some("Linphone"), vec![
                self.text_row("lin", "Compte appelé", "Exemple : pseudo@sip.linphone.org.", s.phone.linphone_to.clone(), |s, v| s.phone.linphone_to = v, window, cx),
                self.stepper_row("ring", "Sonnerie", "Avant de passer à la ligne OVH.", s.phone.ring_seconds as f64, 10.0, 120.0, 5.0, " s", |s, v| s.phone.ring_seconds = v as u32, cx),
            ], Some("Appel HD (Opus). Sans réponse, Alfred appelle votre portable par la ligne OVH.")),
        ];
        if admin {
            out.push(group(Some("Ligne OVH de secours (serveur)"), vec![
                self.text_row("ovhl", "Identifiant SIP", "", s.phone.ovh_login.clone(), |s, v| s.phone.ovh_login = v, window, cx),
                self.secret_row(names::OVH_SIP_PASSWORD.into(), "Mot de passe SIP", window, cx),
                self.text_row("ovhd", "Domaine", "", s.phone.ovh_domain.clone(), |s, v| s.phone.ovh_domain = v, window, cx),
                self.text_row("ovhp", "Proxy", "", s.phone.ovh_proxy.clone(), |s, v| s.phone.ovh_proxy = v, window, cx),
                self.stepper_row("maxmin", "Durée maximale d'un appel", "Pour tous les comptes.", s.phone.max_minutes as f64, 1.0, 60.0, 1.0, " min", |s, v| s.phone.max_minutes = v as u32, cx),
            ], None));
            out.push(group(Some("Codes par SMS (OVH, serveur)"), vec![
                self.text_row("smsserv", "Compte SMS", "Comme sms-ab12345-1 (Espace client OVH → Télécom → SMS).", s.phone.sms_service.clone(), |s, v| s.phone.sms_service = v.trim().to_string(), window, cx),
                self.secret_row(names::OVH_API_APP_KEY.into(), "Clé d'application", window, cx),
                self.secret_row(names::OVH_API_APP_SECRET.into(), "Secret d'application", window, cx),
                self.secret_row(names::OVH_API_CONSUMER_KEY.into(), "Clé client", window, cx),
            ], Some("Vérifie le numéro de chacun par un code à 6 chiffres. Clés à créer sur eu.api.ovh.com/createToken avec le seul droit POST /sms/*/jobs ; chaque SMS est décompté de vos crédits OVH.")));
        }
        out.extend([
            group(Some("Pendant l'appel"), vec![
                self.secret_row(names::VOICE_PASSPHRASE.into(), "Phrase secrète", window, cx),
                self.text_row("debrief", "Débrief quotidien", "HH:MM. Vide pour le désactiver.", s.phone.debrief_time.clone(), |s, v| s.phone.debrief_time = v, window, cx),
            ], Some("Alfred ne dit rien de personnel avant d'avoir entendu la phrase secrète.")),
            group(Some("Par écrit"), vec![
                self.text_row("imsg", "iMessage et SMS", "Votre numéro ou adresse Apple : Alfred vous répond dans Messages, en SMS si vous lui écrivez en SMS. Demande l'accès complet au disque pour le noyau (akastand).", s.text.imessage_from.clone(), |s, v| s.text.imessage_from = v.trim().to_string(), window, cx),
            ], Some("Phrase secrète d'abord, comme au téléphone. En votre absence, une décision qui vous attend vous est signalée ici.")),
            group(Some("Absence"), vec![
                self.stepper_row("away", "Absent après", "Sans activité sur aucun de vos appareils, Alfred appelle au lieu de parler.", s.general.away_after_min as f64, 1.0, 240.0, 1.0, " min", |s, v| s.general.away_after_min = v as u32, cx),
            ], None),
        ]);
        out
    }
}
