//! Outils de la phase 5 : retoucher une action préparée à la voix (« plutôt à 15 h »), et l'autonomie progressive
//! (accordée par Monsieur sur proposition, listée, retirée). Voir `akastan_core::autonomy`.

use std::sync::{Arc, Mutex, OnceLock};

use akastan_core::actions::{ActionService, ActionSpec};
use akastan_core::autonomy;
use akastan_core::store::Db;
use serde_json::{Value, json};

/// Carte de confirmation à l'écran (identifiant, apparition), tenue par le moteur.
pub type Visible = Arc<Mutex<Option<(String, std::time::Instant)>>>;

pub fn actions(db: Db, service: Arc<OnceLock<ActionService>>, visible: Visible) -> Vec<ActionSpec> {
    let (d1, d2, d3) = (db.clone(), db.clone(), db);
    vec![
        // proposée par le noyau après 4 validations sans retouche ; jamais appelée par Alfred lui-même
        ActionSpec::new("autonomie.accorder", "Accorder à Alfred de faire seul une action qu'il prépare.", json!({"type": "object", "required": ["action"], "properties": {"action": {"type": "string"}, "personne": {"type": "string"}}}), move |p: Value| {
            let db = d1.clone();
            async move {
                let (a, who) = (p["action"].as_str().unwrap_or_default(), p["personne"].as_str().unwrap_or_default());
                if autonomy::never(a, &json!({})) {
                    return Err(akastan_core::error::Error::InvalidParams("jamais en autonomie".into()));
                }
                autonomy::grant(&db, a, who).await?;
                Ok(json!({"ok": true}))
            }
        })
        .hidden()
        .summary(|p| format!("Désormais, {} sans vous demander", autonomy::label(p["action"].as_str().unwrap_or_default(), p["personne"].as_str().unwrap_or_default()))),
        ActionSpec::new("autonomie.lister", "Ce que Monsieur t'a permis de faire seul (actions que tu préparais et qu'il validait toujours telles quelles).", json!({"type": "object", "properties": {}}), move |_| {
            let db = d2.clone();
            async move {
                let l = autonomy::list(&db).await?;
                Ok(json!(l.iter().map(|g| json!({"action": g.action, "personne": g.person, "libelle": autonomy::label(&g.action, &g.person)})).collect::<Vec<_>>()))
            }
        })
        .read_only(),
        ActionSpec::new("autonomie.retirer", "Ne plus faire seul une action (Monsieur veut de nouveau valider) : action et personne telles que données par autonomie__lister.", json!({"type": "object", "required": ["action"], "properties": {"action": {"type": "string"}, "personne": {"type": "string"}}}), move |p: Value| {
            let db = d3.clone();
            async move {
                let done = autonomy::revoke(&db, p["action"].as_str().unwrap_or_default(), p["personne"].as_str().unwrap_or_default()).await?;
                Ok(json!({"ok": done}))
            }
        })
        .autonomous()
        .taint_safe()
        .summary(|p| format!("Ne plus {} sans vous demander", autonomy::label(p["action"].as_str().unwrap_or_default(), p["personne"].as_str().unwrap_or_default()))),
        ActionSpec::new(
            "action.modifier",
            "Retoucher l'action en attente de validation (la carte « Confirmer » à l'écran, ou celle d'identifiant `id`) quand Monsieur demande un changement (« plutôt à 15 h », « ajoute que je serai en retard ») : seulement les champs changés, avec leurs nouvelles valeurs (mêmes noms que les paramètres de l'action). La carte est remplacée ; rien ne part sans son accord.",
            json!({"type": "object", "required": ["modifications"], "properties": {"id": {"type": "string"}, "modifications": {"type": "object"}}}),
            move |p: Value| {
                let (service, visible) = (service.clone(), visible.clone());
                async move {
                    let Some(s) = service.get() else { return Err(akastan_core::error::Error::Other("actions indisponibles".into())) };
                    let id = p["id"].as_str().filter(|x| !x.is_empty()).map(String::from).or_else(|| visible.lock().unwrap().as_ref().map(|(i, _)| i.clone()));
                    let Some(id) = id else { return Err(akastan_core::error::Error::InvalidParams("aucune action en attente à l'écran".into())) };
                    let o = s.modify(&id, &p["modifications"]).await?;
                    Ok(json!({"statut": format!("{:?}", o.status).to_lowercase(), "resume": o.summary}))
                }
            },
        )
        .autonomous()
        // ne fait rien partir : la version retouchée attend toujours l'accord de Monsieur
        .taint_safe()
        .summary(|_| "Retoucher l'action en attente".into()),
    ]
}
