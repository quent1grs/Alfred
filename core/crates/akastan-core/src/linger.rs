//! Persistance apprise des cartes du HUD (phase 4) : combien de temps une carte reste après le départ d'Alfred,
//! par type de carte et moment de la journée. Par défaut 0 s : le HUD part avec Alfred. Rien ne se règle :
//! - fermée aussitôt (moins de 3 s après son arrivée ou après le départ d'Alfred) : durée raccourcie de 30 % ;
//! - survolée ou épinglée une fois Alfred parti, ou redemandée moins de 2 min après sa disparition : durée
//!   allongée de 30 % (8 s la première fois).
//!
//! Bornes : 0 s à 5 min ; sous 3 s, la carte repart avec Alfred.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Durée maximale après le départ d'Alfred (secondes).
pub const MAX_SECS: u32 = 300;
/// Première durée quand une carte qui partait avec Alfred doit rester.
pub const FIRST_SECS: u32 = 8;
/// Sous ce seuil, la carte repart avec Alfred.
pub const FLOOR_SECS: u32 = 3;
/// Fermée moins de 3 s après son arrivée (ou après le départ d'Alfred) : « fermée aussitôt ».
pub const QUICK_MS: u128 = 3_000;
/// Redemandée moins de 2 min après sa disparition : elle est partie trop tôt.
pub const REASK_MS: u128 = 120_000;
/// Une carte reste au moins 4 s après son arrivée, même si Alfred part avant.
pub const MIN_SHOWN_MS: u64 = 4_000;
/// Contenu dense (agenda, trésorerie, longue liste) : au moins 20 s de lecture après le départ d'Alfred.
pub const DENSE_SECS: u32 = 20;

/// Moment de la journée (heure locale).
pub fn moment(hour: u32) -> &'static str {
    match hour {
        5..=10 => "matin",
        11..=17 => "journee",
        _ => "soir",
    }
}

/// Type d'une carte d'après son identifiant : le mot avant le premier tiret ou chiffre (« alerte-loyer » →
/// « alerte », « ajoute-1733… » → « ajoute », « meteo » → « meteo »).
pub fn kind_of(id: &str) -> String {
    let k: String = id.chars().take_while(|c| *c != '-' && *c != '_' && !c.is_ascii_digit()).collect();
    if k.is_empty() { id.chars().take(24).collect() } else { k }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Linger {
    /// « type@moment » → secondes.
    #[serde(default)]
    pub secs: BTreeMap<String, u32>,
}

impl Linger {
    fn key(kind: &str, moment: &str) -> String {
        format!("{kind}@{moment}")
    }

    pub fn get(&self, kind: &str, moment: &str) -> u32 {
        self.secs.get(&Self::key(kind, moment)).copied().unwrap_or(0)
    }

    /// Fermée aussitôt : 30 % de moins ; sous 3 s, repart avec Alfred. `true` si la valeur change.
    pub fn shorter(&mut self, kind: &str, moment: &str) -> bool {
        let k = Self::key(kind, moment);
        let Some(v) = self.secs.get(&k).copied() else { return false };
        let n = (v as f32 * 0.7).round() as u32;
        if n < FLOOR_SECS {
            self.secs.remove(&k);
        } else {
            self.secs.insert(k, n);
        }
        true
    }

    /// Regardée ou redemandée : 30 % de plus (8 s la première fois), au plus 5 min. `true` si la valeur change.
    pub fn longer(&mut self, kind: &str, moment: &str) -> bool {
        let k = Self::key(kind, moment);
        let v = self.secs.get(&k).copied().unwrap_or(0);
        let n = if v == 0 { FIRST_SECS } else { ((v as f32 * 1.3).round() as u32).min(MAX_SECS) };
        if n == v {
            return false;
        }
        // au plus 64 entrées (8 types × 3 moments, avec de la marge) : on oublie les plus petites
        if !self.secs.contains_key(&k) && self.secs.len() >= 64
            && let Some(min) = self.secs.iter().min_by_key(|(_, s)| **s).map(|(k, _)| k.clone())
        {
            self.secs.remove(&min);
        }
        self.secs.insert(k, n);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_both_ways_within_bounds() {
        let mut l = Linger::default();
        assert_eq!(l.get("meteo", "matin"), 0);
        assert!(!l.shorter("meteo", "matin"), "déjà au plus court");
        assert!(l.longer("meteo", "matin"));
        assert_eq!(l.get("meteo", "matin"), FIRST_SECS);
        assert_eq!(l.get("meteo", "soir"), 0, "par moment de la journée");
        l.longer("meteo", "matin");
        assert_eq!(l.get("meteo", "matin"), 10);
        for _ in 0..40 {
            l.longer("meteo", "matin");
        }
        assert_eq!(l.get("meteo", "matin"), MAX_SECS);
        let mut l = Linger::default();
        l.longer("agenda", "journee"); // 8
        l.shorter("agenda", "journee"); // 6
        l.shorter("agenda", "journee"); // 4
        l.shorter("agenda", "journee"); // 3
        l.shorter("agenda", "journee"); // 2 → repart avec Alfred
        assert_eq!(l.get("agenda", "journee"), 0);
        assert!(l.secs.is_empty());
    }

    #[test]
    fn kinds_and_moments() {
        assert_eq!(kind_of("alerte-loyer"), "alerte");
        assert_eq!(kind_of("ajoute-1733673600000"), "ajoute");
        assert_eq!(kind_of("meteo"), "meteo");
        assert_eq!(moment(7), "matin");
        assert_eq!(moment(14), "journee");
        assert_eq!(moment(22), "soir");
        assert_eq!(moment(2), "soir");
    }
}
