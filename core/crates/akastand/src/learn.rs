//! « Regarde-moi faire » (phase 6) : Monsieur montre une tâche une fois, sur tout le Mac ; Alfred en tire un
//! **savoir-faire** écrit en intention (pas en clics) : ce qu'il cherche à obtenir, ce qui le déclenche, les
//! valeurs qui changent d'une fois à l'autre et d'où elles viennent, les conditions. Il pose ses questions quand
//! il doute, au bon moment, et propose de s'en charger seul après quelques réussites sans retouche.
//!
//! Le relevé des gestes est fait par le client (`akastan/src/learn.rs`), seulement en mode apprentissage ; le
//! noyau garde la démonstration en mémoire vive le temps de l'analyse, puis seulement le savoir-faire.

use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use akastan_core::actions::ActionSpec;
use akastan_core::error::Error;
use akastan_core::store::Db;
use serde_json::{Value, json};

const KEY: &str = "savoir_faire";
/// Réussites sans retouche avant de proposer de s'en charger seul.
const TRUST: u64 = 3;

struct Recording {
    id: u64,
    started: Instant,
    goal: String,
    steps: Vec<Value>,
}

static REC: LazyLock<Mutex<Option<Recording>>> = LazyLock::new(Default::default);

/// Gestes reçus du client.
pub fn received(steps: Vec<Value>) {
    if let Some(r) = REC.lock().unwrap().as_mut() {
        r.steps.extend(steps.into_iter().take(500));
        r.steps.truncate(2000);
    }
}

static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Début d'une démonstration ; renvoie son numéro (pour l'arrêt automatique).
pub fn start(goal: &str) -> u64 {
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *REC.lock().unwrap() = Some(Recording { id, started: Instant::now(), goal: goal.chars().take(200).collect(), steps: Vec::new() });
    id
}

/// Arrêt automatique (20 min) : seulement si c'est toujours la même démonstration ; `true` si arrêtée.
pub fn expire(id: u64) -> bool {
    let mut g = REC.lock().unwrap();
    if g.as_ref().is_some_and(|r| r.id == id) {
        *g = None;
        return true;
    }
    false
}

/// Fin de la démonstration : (but annoncé, gestes en lignes lisibles, durée en secondes).
pub fn stop() -> Option<(String, Vec<String>, u64)> {
    let r = REC.lock().unwrap().take()?;
    Some((r.goal, compact(&r.steps), r.started.elapsed().as_secs()))
}

/// Gestes en lignes courtes : fenêtres répétées et clics sans nom retirés, 200 lignes au plus.
pub fn compact(steps: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().chars().take(200).collect::<String>();
    for v in steps {
        let line = match v["geste"].as_str().unwrap_or_default() {
            "fenetre" => format!("{} — {}", s(v, "app"), s(v, "fenetre")),
            "page" => format!("  page : {} ({})", s(v, "titre"), s(v, "url")),
            "clic" if !s(v, "nom").is_empty() => format!("  clic : {} « {} »", s(v, "role"), s(v, "nom")),
            "saisie" => format!("  saisie dans « {} » : {}", s(v, "champ"), s(v, "texte")),
            _ => continue,
        };
        if out.last() != Some(&line) {
            out.push(line);
        }
    }
    if out.len() > 200 {
        let n = out.len();
        out.drain(100..n - 100);
        out.insert(100, "  … (milieu retiré)".into());
    }
    out
}

fn slug(name: &str) -> String {
    akastan_voice::text::normalize(name).replace(' ', "-").chars().take(60).collect()
}

async fn all(db: &Db) -> serde_json::Map<String, Value> {
    db.kv_get(KEY).await.ok().flatten().and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

/// Ce qu'Alfred sait faire, pour ses connaissances de début de conversation, avec les questions en suspens.
pub async fn prompt(db: &Db) -> String {
    let skills = all(db).await;
    if skills.is_empty() {
        return String::new();
    }
    let mut s = String::from("\nSes savoir-faire appris en le regardant (savoir_faire__lister pour le détail) :");
    let mut questions = Vec::new();
    for (k, v) in &skills {
        s.push_str(&format!("\n- {k} : {}", v["intention"].as_str().unwrap_or_default()));
        if v["autonome"].as_bool() == Some(true) {
            s.push_str(" (il t'a confié de le faire seul)");
        }
        for q in v["questions"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            questions.push(format!("{k} : {q}"));
        }
    }
    if !questions.is_empty() {
        s.push_str("\nQuestions que tu gardes pour lui (une seule à la fois, à un moment calme d'une conversation, jamais en pleine demande ; savoir_faire__enregistrer avec la réponse) :");
        for q in questions.iter().take(5) {
            s.push_str(&format!("\n- {q}"));
        }
    }
    s
}

pub fn actions(db: Db) -> Vec<ActionSpec> {
    let (d1, d2, d3, d4) = (db.clone(), db.clone(), db.clone(), db);
    vec![
        ActionSpec::new(
            "savoir_faire.enregistrer",
            "Enregistre (ou met à jour, même nom) un savoir-faire tiré d'une démonstration de Monsieur ou de ses réponses : écrit en intention, jamais en clics. Les questions restées floues y sont gardées pour plus tard ; retire celles qui ont leur réponse.",
            json!({"type": "object", "required": ["nom", "intention", "etapes"], "properties": {
                "nom": {"type": "string", "description": "court, ex. « déclaration Urssaf du mois »"},
                "intention": {"type": "string", "description": "ce que Monsieur cherche à obtenir, en une phrase"},
                "declencheur": {"type": "string", "description": "ce qui la déclenche (mail reçu, date, demande…)"},
                "variables": {"type": "array", "items": {"type": "object", "properties": {"nom": {"type": "string"}, "source": {"type": "string", "description": "d'où vient la valeur (mail de…, relevé bancaire, à demander…)"}}}},
                "conditions": {"type": "array", "items": {"type": "string"}},
                "etapes": {"type": "array", "items": {"type": "string"}, "description": "en intention : « se connecter à l'espace Urssaf », « déclarer le chiffre d'affaires du mois »"},
                "ou": {"type": "string", "enum": ["web", "mac"], "description": "web : refaite dans ton navigateur ; mac : dans les apps du Mac de Monsieur"},
                "questions": {"type": "array", "items": {"type": "string"}}
            }}),
            move |p: Value| {
                let db = d1.clone();
                async move {
                    let name = p["nom"].as_str().unwrap_or_default().trim().to_string();
                    let k = slug(&name);
                    if k.is_empty() {
                        return Err(Error::InvalidParams("nom ?".into()));
                    }
                    let mut map = all(&db).await;
                    let old = map.get(&k).cloned().unwrap_or(json!({}));
                    let mut v = json!({
                        "nom": name, "intention": p["intention"], "declencheur": p["declencheur"], "variables": p["variables"],
                        "conditions": p["conditions"], "etapes": p["etapes"], "ou": p["ou"], "questions": p["questions"],
                        "reussites": old["reussites"].as_u64().unwrap_or(0), "autonome": old["autonome"].as_bool().unwrap_or(false),
                        "cree_le": old.get("cree_le").cloned().unwrap_or(json!(chrono::Utc::now().to_rfc3339())),
                    });
                    if let Some(o) = v.as_object_mut() {
                        o.retain(|_, x| !x.is_null());
                    }
                    map.insert(k.clone(), v);
                    db.kv_set(KEY, &Value::Object(map)).await?;
                    Ok(json!({"ok": true, "nom": k, "a_dire": "C'est noté."}))
                }
            },
        )
        .autonomous()
        .taint_safe(),
        ActionSpec::new("savoir_faire.lister", "Les savoir-faire appris, en détail (étapes, variables, conditions, questions, réussites).", json!({"type": "object", "properties": {}}), move |_| {
            let db = d2.clone();
            async move { Ok(Value::Object(all(&db).await)) }
        })
        .read_only(),
        ActionSpec::new(
            "savoir_faire.bilan",
            "Après avoir refait un savoir-faire : retouche = true si Monsieur a dû corriger quelque chose (dis ce qu'il a corrigé dans lecon, et mets le savoir-faire à jour). Au bout de 3 réussites sans retouche, propose-lui de t'en charger seul (jamais pour l'argent ni l'irréversible).",
            json!({"type": "object", "required": ["nom", "retouche"], "properties": {"nom": {"type": "string"}, "retouche": {"type": "boolean"}, "lecon": {"type": "string"}}}),
            move |p: Value| {
                let db = d3.clone();
                async move {
                    let k = slug(p["nom"].as_str().unwrap_or_default());
                    let mut map = all(&db).await;
                    let v = map.get_mut(&k).ok_or_else(|| Error::InvalidParams(format!("savoir-faire inconnu : {k}")))?;
                    let n = if p["retouche"].as_bool().unwrap_or(false) { 0 } else { v["reussites"].as_u64().unwrap_or(0) + 1 };
                    v["reussites"] = json!(n);
                    if let Some(l) = p["lecon"].as_str().filter(|l| !l.trim().is_empty()) {
                        let mut ls = v["lecons"].as_array().cloned().unwrap_or_default();
                        ls.push(json!(l.chars().take(300).collect::<String>()));
                        v["lecons"] = json!(ls);
                    }
                    let propose = n >= TRUST && v["autonome"].as_bool() != Some(true);
                    db.kv_set(KEY, &Value::Object(map)).await?;
                    Ok(json!({"reussites_sans_retouche": n, "proposer_de_le_faire_seul": propose}))
                }
            },
        )
        .autonomous()
        .taint_safe(),
        ActionSpec::new(
            "savoir_faire.confier",
            "Monsieur te confie (seul = true) ou te reprend (seul = false) un savoir-faire : tu le fais alors sans lui demander, à son déclencheur. Les paiements, envois et suppressions gardent toujours leur carte Valider.",
            json!({"type": "object", "required": ["nom", "seul"], "properties": {"nom": {"type": "string"}, "seul": {"type": "boolean"}}}),
            move |p: Value| {
                let db = d4.clone();
                async move {
                    let k = slug(p["nom"].as_str().unwrap_or_default());
                    let mut map = all(&db).await;
                    let v = map.get_mut(&k).ok_or_else(|| Error::InvalidParams(format!("savoir-faire inconnu : {k}")))?;
                    v["autonome"] = json!(p["seul"].as_bool().unwrap_or(false));
                    db.kv_set(KEY, &Value::Object(map)).await?;
                    Ok(json!({"ok": true}))
                }
            },
        )
        // confier une tâche : c'est Monsieur qui décide, une carte le confirme toujours
        .irreversible()
        .summary(|p| if p["seul"].as_bool() == Some(true) { format!("Confier à Alfred : {}", p["nom"].as_str().unwrap_or("?")) } else { format!("Reprendre à Alfred : {}", p["nom"].as_str().unwrap_or("?")) }),
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn compacts_steps() {
        let steps = vec![
            json!({"geste": "fenetre", "app": "Safari", "fenetre": "Urssaf"}),
            json!({"geste": "fenetre", "app": "Safari", "fenetre": "Urssaf"}),
            json!({"geste": "clic", "role": "Button", "nom": ""}),
            json!({"geste": "clic", "role": "Button", "nom": "Déclarer"}),
            json!({"geste": "saisie", "champ": "Chiffre d'affaires", "texte": "4 200"}),
        ];
        assert_eq!(super::compact(&steps), vec!["Safari — Urssaf", "  clic : Button « Déclarer »", "  saisie dans « Chiffre d'affaires » : 4 200"]);
        assert_eq!(super::slug("Déclaration Urssaf du mois"), "declaration-urssaf-du-mois");
    }
}
