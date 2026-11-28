//! Mini-outils du HUD : une surface composée par Alfred peut porter un court script Rhai. Un bouton dont l'action
//! s'appelle `local.<fonction>` appelle `fn <fonction>(data, ctx)` du script, qui rend le modèle de données modifié ;
//! le HUD se met à jour aussitôt, sans tour du cerveau (instantané, aucun coût d'abonnement). Calculette,
//! compteur, convertisseur, liste à cocher, minuteur fractionné…
//!
//! Même bac à sable que Code Mode : ni réseau, ni fichiers, ni outils ; opérations, tailles et durée bornées. Le
//! script ne peut que transformer les données de sa propre surface.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use akastan_core::ui::UiMessage;
use rhai::{Dynamic, Scope};
use serde_json::{Value, json};

const MAX_WIDGETS: usize = 8;
const MAX_SCRIPT: usize = 8_000;

struct Widget {
    /// Source du script (vérifiée à l'installation, recompilée à chaque appel : quelques microsecondes).
    script: String,
    data: Value,
}

#[derive(Default)]
pub struct Widgets {
    map: Mutex<HashMap<String, Widget>>,
}

pub static WIDGETS: LazyLock<Widgets> = LazyLock::new(Widgets::default);

impl Widgets {
    /// Associe un script à une surface (compilé tout de suite : une erreur revient à Alfred pour qu'il corrige).
    pub fn install(&self, surface: &str, script: &str, data: Value) -> Result<(), String> {
        if script.len() > MAX_SCRIPT {
            return Err("script trop long".into());
        }
        crate::code_mode::sandbox().compile(script).map_err(|e| format!("script : {e}"))?;
        let mut m = self.map.lock().unwrap();
        if !m.contains_key(surface) && m.len() >= MAX_WIDGETS {
            return Err("trop de mini-outils ouverts".into());
        }
        m.insert(surface.to_string(), Widget { script: script.to_string(), data: if data.is_object() { data } else { json!({}) } });
        Ok(())
    }

    pub fn remove(&self, surface: &str) {
        self.map.lock().unwrap().remove(surface);
    }

    pub fn has(&self, surface: &str) -> bool {
        self.map.lock().unwrap().contains_key(surface)
    }

    /// Un bouton `local.<f>` : appelle `f(data, ctx)` ; rend les mises à jour du modèle de données (clés changées).
    pub fn run(&self, surface: &str, action: &str, ctx: &Value) -> Result<Vec<UiMessage>, String> {
        let f = action.strip_prefix("local.").ok_or("action non locale")?;
        if f.is_empty() || !f.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("fonction invalide : {f}"));
        }
        let mut m = self.map.lock().unwrap();
        let w = m.get_mut(surface).ok_or("mini-outil introuvable")?;
        let engine = crate::code_mode::sandbox();
        let ast = engine.compile(&w.script).map_err(|e| e.to_string())?;
        let data = rhai::serde::to_dynamic(&w.data).map_err(|e| e.to_string())?;
        let c = rhai::serde::to_dynamic(ctx).map_err(|e| e.to_string())?;
        let out: Dynamic = engine.call_fn(&mut Scope::new(), &ast, f, (data, c)).map_err(|e| e.to_string().chars().take(300).collect::<String>())?;
        let next: Value = rhai::serde::from_dynamic(&out).map_err(|e| e.to_string())?;
        let Value::Object(next) = next else { return Err(format!("{f} doit rendre les données (un objet)")) };
        if serde_json::to_string(&next).map_or(0, |s| s.len()) > akastan_core::ui::MAX_DATA {
            return Err("données trop grosses".into());
        }
        let old = w.data.as_object().cloned().unwrap_or_default();
        let updates = next
            .iter()
            .filter(|(k, v)| old.get(*k) != Some(*v))
            .map(|(k, v)| UiMessage::Data { surface_id: surface.to_string(), path: format!("/{}", k.replace('~', "~0").replace('/', "~1")), value: v.clone() })
            .collect();
        w.data = Value::Object(next);
        Ok(updates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_runs_locally() {
        let w = Widgets::default();
        w.install("c", "fn plus(data, ctx) { data.n += ctx.pas; data } fn raz(data, ctx) { data.n = 0; data }", json!({"n": 1, "titre": "Tasses"})).unwrap();
        let up = w.run("c", "local.plus", &json!({"pas": 2})).unwrap();
        assert_eq!(up, vec![UiMessage::Data { surface_id: "c".into(), path: "/n".into(), value: json!(3) }]);
        assert!(w.run("c", "local.raz", &json!({})).is_ok());
        assert!(w.run("c", "local.inconnue", &json!({})).is_err());
        assert!(w.run("c", "plus", &json!({})).is_err());
        assert!(w.install("d", "fn f(data, ctx) { loop {} }", json!({})).is_ok());
        assert!(w.run("d", "local.f", &json!({})).is_err(), "boucle bornée");
        assert!(w.install("e", "fn f( {", json!({})).is_err(), "erreur de syntaxe rendue");
    }
}
