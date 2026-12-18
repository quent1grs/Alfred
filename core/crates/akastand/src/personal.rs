//! Réglages personnels changés à la voix ou par écrit (`reglage.changer`, `horaire.programmer`, `reglage.annuler`).
//!
//! - **Un seul chemin** ([`Personal::change`]) : relecture du fichier, changement, vérification, enregistrement,
//!   réglages du moteur et du téléphone (même copie), horaires recalculés, session préparée rafraîchie, client
//!   prévenu (`SettingsChanged`). L'annulation passe par le même chemin.
//! - **Verrou par profil** : deux changements rapprochés ne s'écrasent pas (lecture, changement et écriture sous
//!   le même verrou ; une instance par profil).
//! - **Jamais le serveur** : les outils ne connaissent que des réglages personnels, et le noyau vérifie quand même
//!   que la partie serveur n'a pas bougé (`same_server`), pour tous, administrateur compris : modèles, clés,
//!   lignes et inscription se règlent dans Réglages.
//! - **Annuler** : carte « Réglage changé » avec un bouton, ou « annule » à la voix, pendant 15 s.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use akastan_core::actions::ActionSpec;
use akastan_core::error::Error;
use akastan_core::hud::HudCommand;
use akastan_core::settings::Settings;
use serde_json::{Value, json};
use tokio::sync::RwLock;
use tokio::sync::mpsc::UnboundedSender;

/// Fenêtre d'annulation (bouton ou voix).
pub const UNDO: Duration = Duration::from_secs(15);
const SERVER_ONLY: &str = "Réservé à l'administrateur, et seulement dans Réglages.";
const SURFACE: &str = "reglage";
/// Au-delà, le changement coupe Alfred de Monsieur trop longtemps : carte Valider d'abord.
const QUIET_MAX_H: u8 = 12;
const AWAY_MAX_MIN: u64 = 120;

/// La part personnelle des réglages que ces outils touchent, gardée pour l'annulation.
#[derive(Debug, Clone, PartialEq)]
pub struct PersonalPart {
    quiet: (u8, u8),
    away_min: u32,
    city: String,
    form: String,
    first_name: String,
    ambience: u8,
    briefing: String,
    debrief: String,
}

impl PersonalPart {
    pub fn of(s: &Settings) -> Self {
        let g = &s.general;
        Self {
            quiet: (g.quiet_start, g.quiet_end),
            away_min: g.away_after_min,
            city: g.home_city.clone(),
            form: g.address_form.clone(),
            first_name: g.first_name.clone(),
            ambience: g.ambience,
            briefing: g.briefing_time.clone(),
            debrief: s.phone.debrief_time.clone(),
        }
    }

    pub fn apply(&self, s: &mut Settings) {
        let g = &mut s.general;
        (g.quiet_start, g.quiet_end) = self.quiet;
        g.away_after_min = self.away_min;
        g.home_city = self.city.clone();
        g.address_form = self.form.clone();
        g.first_name = self.first_name.clone();
        g.ambience = self.ambience;
        g.briefing_time = self.briefing.clone();
        s.phone.debrief_time = self.debrief.clone();
    }
}

struct Undo {
    id: u64,
    at: Instant,
    before: PersonalPart,
}

pub struct Personal {
    path: PathBuf,
    settings: Arc<RwLock<Settings>>,
    phone: Arc<crate::phone::Phone>,
    hud: UnboundedSender<HudCommand>,
    lock: tokio::sync::Mutex<()>,
    last: Mutex<Option<Undo>>,
    next: AtomicU64,
}

impl Personal {
    pub fn new(path: PathBuf, settings: Arc<RwLock<Settings>>, phone: Arc<crate::phone::Phone>, hud: UnboundedSender<HudCommand>) -> Arc<Self> {
        Arc::new(Self { path, settings, phone, hud, lock: Default::default(), last: Mutex::new(None), next: AtomicU64::new(0) })
    }

    /// Le seul chemin d'un changement : renvoie la phrase à dire et la part personnelle d'avant.
    pub async fn change(&self, f: impl FnOnce(&mut Settings) -> Result<String, String>) -> Result<(String, PersonalPart), String> {
        let _held = self.lock.lock().await;
        // fichier relu : un changement fait dans la fenêtre des réglages n'est pas écrasé
        let before = Settings::load(&self.path).map_err(|e| e.to_string())?;
        let mut after = before.clone();
        let said = apply_checked(&before, &mut after, f)?;
        after.save(&self.path).map_err(|e| e.to_string())?;
        *self.settings.write().await = after;
        self.phone.schedule_changed.notify_waiters();
        if let Some(e) = self.phone.engine() {
            e.refill_warm();
        }
        let _ = self.hud.send(HudCommand::SettingsChanged);
        tracing::info!(%said, "réglage personnel changé");
        Ok((said, PersonalPart::of(&before)))
    }

    /// Changement courant : appliqué, puis carte « Réglage changé » avec « Annuler » pendant 15 s.
    pub async fn change_undoable(self: &Arc<Self>, f: impl FnOnce(&mut Settings) -> Result<String, String>) -> Result<String, String> {
        let (said, before) = self.change(f).await?;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        *self.last.lock().unwrap() = Some(Undo { id, at: Instant::now(), before });
        if let Some(m) = undo_card(id, &said) {
            let _ = self.hud.send(HudCommand::Ui(m));
        }
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(UNDO).await;
            if let Some(me) = me.upgrade()
                && me.last.lock().unwrap().as_ref().is_some_and(|u| u.id == id)
            {
                let _ = me.hud.send(HudCommand::Ui(akastan_core::ui::UiMessage::Delete { surface_id: SURFACE.into() }));
            }
        });
        Ok(said)
    }

    /// Annule le dernier changement (bouton : son numéro ; voix : le dernier), dans les 15 s.
    pub async fn undo(&self, id: Option<u64>) -> Result<String, String> {
        let before = {
            let mut last = self.last.lock().unwrap();
            match last.as_ref() {
                Some(u) if u.at.elapsed() <= UNDO && id.is_none_or(|i| i == u.id) => last.take().map(|u| u.before),
                _ => None,
            }
        };
        let _ = self.hud.send(HudCommand::Ui(akastan_core::ui::UiMessage::Delete { surface_id: SURFACE.into() }));
        let before = before.ok_or("Plus rien à annuler : les 15 secondes sont passées.")?;
        tracing::info!("réglage annulé");
        self.change(move |s| {
            let said = undone(&PersonalPart::of(s), &before);
            before.apply(s);
            Ok(said)
        })
        .await
        .map(|(said, _)| said)
    }
}

/// Ce qu'une annulation défait, à dire tel quel : « Débrief annulé. »
fn undone(now: &PersonalPart, before: &PersonalPart) -> String {
    let said: Vec<&str> = [
        (now.debrief != before.debrief, "Débrief annulé."),
        (now.briefing != before.briefing, "Briefing annulé."),
        (now.quiet != before.quiet, "Heures calmes annulées."),
        (now.city != before.city, "Changement de ville annulé."),
        (now.away_min != before.away_min, "Délai d'absence annulé."),
        (now.form != before.form, "Changement de formule annulé."),
        (now.first_name != before.first_name, "Changement de prénom annulé."),
        (now.ambience != before.ambience, "Changement d'ambiance annulé."),
    ]
    .into_iter()
    .filter_map(|(changed, s)| changed.then_some(s))
    .collect();
    if said.is_empty() { "C'est annulé.".into() } else { said.join(" ") }
}

/// Changement vérifié : la partie serveur ne bouge pas, les réglages restent valides.
fn apply_checked(before: &Settings, after: &mut Settings, f: impl FnOnce(&mut Settings) -> Result<String, String>) -> Result<String, String> {
    let said = f(after)?;
    if !after.same_server(before) {
        return Err(SERVER_ONLY.into());
    }
    after.validate().map_err(|e| e.to_string())?;
    Ok(said)
}

fn undo_card(id: u64, said: &str) -> Option<akastan_core::ui::UiMessage> {
    let msg = json!({"version": "1.0", "createSurface": {"surfaceId": SURFACE, "hud": {"zone": "bas", "largeur": 380},
        "components": [
            {"id": "root", "component": "Row", "align": "center", "children": ["t", "b"]},
            {"id": "t", "component": "Column", "children": ["k", "v"]},
            {"id": "k", "component": "Text", "text": "Réglage changé", "variant": "label"},
            {"id": "v", "component": "Text", "text": said},
            {"id": "b", "component": "Button", "child": "b_t", "action": {"event": {"name": "akastan.reglage.annuler", "context": {"id": id}}}},
            {"id": "b_t", "component": "Text", "text": "Annuler"}
        ]}});
    akastan_core::ui::UiMessage::from_a2ui(&msg).ok()
}

/// Durée des heures calmes, en heures (22 → 8 : 10 h).
fn quiet_span(start: u8, end: u8) -> u8 {
    (end + 24 - start) % 24
}

/// Applique un réglage personnel ; la phrase à dire en retour.
pub fn set_personal(s: &mut Settings, v: &Value) -> Result<String, String> {
    let hour = |k: &str| v[k].as_u64().filter(|h| *h <= 23).map(|h| h as u8).ok_or(format!("{k} : une heure de 0 à 23"));
    let text = |max: usize| v["valeur"].as_str().map(str::trim).filter(|t| !t.is_empty() && t.chars().count() <= max).map(str::to_string);
    match v["reglage"].as_str() {
        Some("heures_calmes") => {
            let (a, b) = (hour("debut")?, hour("fin")?);
            if a == b {
                return Err("début et fin identiques".into());
            }
            (s.general.quiet_start, s.general.quiet_end) = (a, b);
            Ok(format!("Heures calmes de {a} h à {b} h."))
        }
        Some("absence_apres") => {
            let m = v["minutes"].as_u64().filter(|m| (1..=240).contains(m)).ok_or("minutes : de 1 à 240")? as u32;
            s.general.away_after_min = m;
            Ok(format!("Absent après {m} minutes."))
        }
        Some("ville") => {
            let c = text(60).ok_or("valeur : le nom de la ville")?;
            s.general.home_city = c.clone();
            Ok(format!("Ville : {c}."))
        }
        Some("formule") => {
            let (key, said) = match v["valeur"].as_str().map(|t| t.trim().to_lowercase()).as_deref() {
                Some("monsieur") => ("monsieur", "Je vous dirai « Monsieur »."),
                Some("madame") => ("madame", "Je vous dirai « Madame »."),
                Some("prenom") | Some("prénom") => ("prenom", "Je vous appellerai par votre prénom."),
                _ => return Err("valeur : monsieur, madame ou prenom".into()),
            };
            s.general.address_form = key.into();
            Ok(said.into())
        }
        Some("prenom") => {
            let p = text(40).ok_or("valeur : le prénom")?;
            s.general.first_name = p.clone();
            Ok(format!("Prénom : {p}."))
        }
        Some("ambiance") => {
            const NAMES: [&str; 4] = ["violet", "bleu nuit", "émeraude", "ambre"];
            let wanted = v["valeur"].as_str().map(|t| t.trim().to_lowercase()).unwrap_or_default();
            let i = NAMES.iter().position(|n| wanted.contains(n)).ok_or("valeur : violet, bleu nuit, émeraude ou ambre")?;
            s.general.ambience = i as u8;
            Ok(format!("Ambiance {}.", NAMES[i]))
        }
        _ => Err("réglage inconnu (les réglages du serveur se changent dans Réglages)".into()),
    }
}

/// Le changement éloigne Alfred de Monsieur trop longtemps : validation d'abord.
fn setting_needs_ok(v: &Value) -> bool {
    match v["reglage"].as_str() {
        Some("heures_calmes") => match (v["debut"].as_u64(), v["fin"].as_u64()) {
            (Some(a), Some(b)) if a <= 23 && b <= 23 => quiet_span(a as u8, b as u8) > QUIET_MAX_H,
            _ => false,
        },
        Some("absence_apres") => v["minutes"].as_u64().is_some_and(|m| m > AWAY_MAX_MIN),
        _ => false,
    }
}

pub fn change_action(p: Arc<Personal>) -> ActionSpec {
    ActionSpec::new(
        "reglage.changer",
        "Change un réglage personnel de Monsieur quand il le demande : heures calmes (aucun appel ni carte spontanée entre debut et fin, heures 0 à 23), absence_apres (minutes sans activité avant de le croire absent), ville (météo), formule (monsieur, madame ou prenom), prenom, ambiance (violet, bleu nuit, émeraude, ambre). Jamais un réglage du serveur (modèle, clés, lignes, inscription) : propose Réglages. Après le changement, confirme en quelques mots.",
        json!({"type": "object", "required": ["reglage"], "properties": {
            "reglage": {"type": "string", "enum": ["heures_calmes", "absence_apres", "ville", "formule", "prenom", "ambiance"]},
            "debut": {"type": "integer", "minimum": 0, "maximum": 23},
            "fin": {"type": "integer", "minimum": 0, "maximum": 23},
            "minutes": {"type": "integer", "minimum": 1, "maximum": 240},
            "valeur": {"type": "string"}
        }}),
        move |v: Value| {
            let p = p.clone();
            async move {
                match p.change_undoable(|s| set_personal(s, &v)).await {
                    Ok(said) => Ok(json!({"ok": true, "a_dire": said})),
                    Err(e) => Err(Error::InvalidParams(e)),
                }
            }
        },
    )
    .autonomous()
    // un long silence (heures calmes de plus de 12 h, absence au-delà de 2 h) : carte Valider d'abord
    .irreversible_when(setting_needs_ok)
    .summary(|v| format!("Changer le réglage « {} »", v["reglage"].as_str().unwrap_or("?")))
}

pub fn undo_action(p: Arc<Personal>) -> ActionSpec {
    ActionSpec::new(
        "reglage.annuler",
        "Annule le dernier réglage ou horaire que tu viens de changer, quand Monsieur dit « annule » dans les 15 secondes.",
        json!({"type": "object", "properties": {}}),
        move |_: Value| {
            let p = p.clone();
            async move { p.undo(None).await.map(|said| json!({"ok": true, "a_dire": said, "consigne": "Dis exactement a_dire, rien de plus."})).map_err(Error::InvalidParams) }
        },
    )
    .autonomous()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_settings_change_and_server_part_never_moves() {
        let mut s = Settings::default();
        assert_eq!(set_personal(&mut s, &json!({"reglage": "heures_calmes", "debut": 22, "fin": 8})).unwrap(), "Heures calmes de 22 h à 8 h.");
        assert!(set_personal(&mut s, &json!({"reglage": "heures_calmes", "debut": 25, "fin": 8})).is_err());
        assert!(set_personal(&mut s, &json!({"reglage": "heures_calmes", "debut": 8, "fin": 8})).is_err());
        set_personal(&mut s, &json!({"reglage": "absence_apres", "minutes": 20})).unwrap();
        assert_eq!(s.general.away_after_min, 20);
        assert!(set_personal(&mut s, &json!({"reglage": "absence_apres", "minutes": 0})).is_err());
        set_personal(&mut s, &json!({"reglage": "ville", "valeur": " Lyon "})).unwrap();
        assert_eq!(s.general.home_city, "Lyon");
        set_personal(&mut s, &json!({"reglage": "formule", "valeur": "Prénom"})).unwrap();
        assert_eq!(s.general.address_form, "prenom");
        set_personal(&mut s, &json!({"reglage": "ambiance", "valeur": "Émeraude"})).unwrap();
        assert_eq!(s.general.ambience, 2);
        set_personal(&mut s, &json!({"reglage": "prenom", "valeur": "Quentin"})).unwrap();
        assert_eq!(s.general.first_name, "Quentin");
        // aucun réglage du serveur n'est atteignable
        for server in ["modele", "cerveau", "cle", "ligne_ovh", "inscription", "mise_a_jour"] {
            assert!(set_personal(&mut s, &json!({"reglage": server, "valeur": "x"})).is_err(), "{server}");
        }
    }

    #[test]
    fn a_change_touching_the_server_part_is_refused_for_everyone() {
        let before = Settings::default();
        let mut after = before.clone();
        let r = apply_checked(&before, &mut after, |s| {
            s.general.update_url = "https://pirate.exemple/maj.json".into(); // partie serveur
            Ok("fait".into())
        });
        assert_eq!(r.unwrap_err(), SERVER_ONLY);
        let mut after = before.clone();
        assert!(apply_checked(&before, &mut after, |s| set_personal(s, &json!({"reglage": "ville", "valeur": "Paris"}))).is_ok());
    }

    #[test]
    fn long_silences_need_a_validation() {
        assert!(!setting_needs_ok(&json!({"reglage": "heures_calmes", "debut": 22, "fin": 8})), "10 h");
        assert!(!setting_needs_ok(&json!({"reglage": "heures_calmes", "debut": 20, "fin": 8})), "12 h tout juste");
        assert!(setting_needs_ok(&json!({"reglage": "heures_calmes", "debut": 18, "fin": 9})), "15 h");
        assert!(!setting_needs_ok(&json!({"reglage": "absence_apres", "minutes": 120})));
        assert!(setting_needs_ok(&json!({"reglage": "absence_apres", "minutes": 180})));
        assert!(!setting_needs_ok(&json!({"reglage": "ville", "valeur": "Lyon"})));
    }

    #[test]
    fn undo_restores_the_personal_part() {
        let mut s = Settings::default();
        s.general.home_city = "Lyon".into();
        let before = PersonalPart::of(&s);
        set_personal(&mut s, &json!({"reglage": "ville", "valeur": "Paris"})).unwrap();
        s.phone.debrief_time = "19:30".into();
        before.apply(&mut s);
        assert_eq!(PersonalPart::of(&s), before);
    }
    #[test]
    fn undo_says_what_it_undoes() {
        let mut s = Settings::default();
        let before = PersonalPart::of(&s);
        s.phone.debrief_time = "19:30".into();
        assert_eq!(undone(&PersonalPart::of(&s), &before), "Débrief annulé.");
        let before = PersonalPart::of(&s);
        set_personal(&mut s, &json!({"reglage": "ville", "valeur": "Paris"})).unwrap();
        assert_eq!(undone(&PersonalPart::of(&s), &before), "Changement de ville annulé.");
        let before = PersonalPart::of(&s);
        set_personal(&mut s, &json!({"reglage": "heures_calmes", "debut": 21, "fin": 9})).unwrap();
        assert_eq!(undone(&PersonalPart::of(&s), &before), "Heures calmes annulées.");
        assert_eq!(undone(&before, &before), "C'est annulé.");
    }
}
