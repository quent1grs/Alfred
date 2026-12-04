//! Ce qui est à l'écran du HUD, vu du noyau : les surfaces affichées (par Alfred ou d'elles-mêmes : trajet, lieu,
//! recherche, page…) et leur placement. Alfred s'en sert pour déplacer ou agrandir la bonne surface, et
//! `updatePlacement` ne change que les champs qu'il donne.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use akastan_core::hud::HudCommand;
use akastan_core::ui::{Placement, UiMessage};
use serde_json::{Value, json};

static SCREEN: LazyLock<Mutex<HashMap<String, Placement>>> = LazyLock::new(Default::default);
/// Nombre d'affichages (carte ou surface nouvelle) depuis le démarrage : un tour de conversation sait ainsi si
/// quelque chose vient d'apparaître à l'écran.
static SHOWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn shown_count() -> u64 {
    SHOWN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Suit une commande envoyée au HUD.
pub fn observe(cmd: &HudCommand) {
    if matches!(cmd, HudCommand::Show(_) | HudCommand::Ui(UiMessage::Create { .. })) {
        SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let mut s = SCREEN.lock().unwrap();
    match cmd {
        HudCommand::Ui(UiMessage::Create { surface }) => {
            s.insert(surface.id.clone(), surface.place.clone());
        }
        HudCommand::Ui(UiMessage::Place { surface_id, place }) => {
            if let Some(p) = s.get_mut(surface_id) {
                *p = place.clone();
            }
        }
        HudCommand::Ui(UiMessage::Delete { surface_id }) => {
            s.remove(surface_id);
        }
        HudCommand::Clear => s.clear(),
        HudCommand::ClearTransient => s.retain(|_, p| p.keep),
        _ => {}
    }
}

/// Monsieur a congédié une surface d'un geste.
pub fn dismissed(id: &str) {
    SCREEN.lock().unwrap().remove(id);
}

pub fn get(id: &str) -> Option<Placement> {
    SCREEN.lock().unwrap().get(id).cloned()
}

fn zone_name(p: &Placement) -> String {
    format!("{:?}", p.zone).to_lowercase()
}

/// Liste pour Alfred : identifiant, zone, largeur et hauteur (points ; `null` = taille par défaut / du contenu).
pub fn listing() -> Value {
    let s = SCREEN.lock().unwrap();
    let mut v: Vec<Value> = s.iter().map(|(id, p)| json!({"id": id, "zone": zone_name(p), "largeur": p.width_or_default().round(), "hauteur": p.height.map(|h| h.round())})).collect();
    v.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Value::Array(v)
}

/// Placement après `updatePlacement` : seuls les champs présents dans `hud` changent ; les autres gardent leur
/// valeur actuelle.
pub fn merge(old: &Placement, hud: &Value) -> Placement {
    let new = akastan_core::ui::placement(hud);
    let has = |a: &str, b: &str| hud.get(a).is_some() || hud.get(b).is_some();
    Placement {
        zone: if has("zone", "zone") { new.zone } else { old.zone },
        x: if has("x", "x") { new.x } else { old.x },
        y: if has("y", "y") { new.y } else { old.y },
        width: if has("largeur", "width") { new.width } else { old.width },
        height: if has("hauteur", "height") { new.height } else { old.height },
        importance: if has("importance", "importance") { new.importance } else { old.importance },
        ttl: if has("duree", "ttl") { new.ttl } else { old.ttl },
        keep: if has("garder", "keep") { new.keep } else { old.keep },
    }
    .sanitized()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_what_is_not_given() {
        let old = akastan_core::ui::placement(&json!({"zone": "centre", "largeur": 500, "garder": true}));
        let p = merge(&old, &json!({"hauteur": 700}));
        assert_eq!(p.width, Some(500.0));
        assert_eq!(p.height, Some(700.0));
        assert!(p.keep);
        assert_eq!(zone_name(&p), zone_name(&old));
        let q = merge(&old, &json!({"largeur": 900}));
        assert_eq!(q.width, Some(900.0));
    }
}
