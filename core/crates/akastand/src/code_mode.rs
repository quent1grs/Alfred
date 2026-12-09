//! Code Mode MCP : au lieu de présenter au cerveau chaque outil de chaque serveur MCP (des milliers de mots à
//! chaque tour), Alfred n'en voit que trois :
//!
//! - `mcp__chercher` trouve les bons outils (nom, description, paramètres, accord requis ou non) ;
//! - `mcp__executer` lance un court script [Rhai](https://rhai.rs) qui enchaîne des outils autonomes en un tour ;
//! - `mcp__appeler` appelle un outil directement : seul chemin pour ceux qui demandent l'accord de Monsieur.
//!
//! Le script tourne dans un bac à sable : ni réseau, ni fichiers, ni modules, ni `eval` ; nombre d'opérations,
//! profondeur, tailles, durée (30 s) et appels d'outils (20) bornés. Chaque appel passe par `mcp.call`, donc par
//! la même politique que d'habitude : un outil qui n'est pas autonome est refusé dans le script.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use akastan_core::actions::{ActionService, Status};
use rhai::{Dynamic, Engine, EvalAltResult, Map, Position};
use serde_json::{Value, json};

/// Outils MCP connus : (serveur, outil, description, schéma).
pub type Tool = (String, String, String, Value);
pub type Tools = Vec<Tool>;

/// Ce que le cerveau voit des serveurs MCP.
#[derive(Clone, Default)]
pub struct McpView {
    pub tools: Tools,
    /// Outils autonomes par serveur (les autres demandent l'accord).
    pub autonomous: HashMap<String, Vec<String>>,
    /// Serveurs dont les résultats sont marqués non sensibles (les autres sont pseudonymisés pour un cerveau cloud).
    pub not_sensitive: Vec<String>,
}

impl McpView {
    pub fn is_sensitive(&self, server: &str) -> bool {
        !self.not_sensitive.iter().any(|s| s == server)
    }

    pub fn is_autonomous(&self, server: &str, tool: &str) -> bool {
        self.autonomous.get(server).is_some_and(|t| t.iter().any(|x| x == tool))
    }
}

const MAX_CALLS: usize = 20;
const MAX_SECS: u64 = 30;
const MAX_OUT: usize = 12_000;

pub const SEARCH_DESC: &str = "Trouver les outils des serveurs MCP de Monsieur (Notion, domotique, bourse…). Rend pour chacun le serveur, le nom, la description, les paramètres et s'il demande l'accord de Monsieur. Requête vide : la liste de tous les outils.";

pub const EXEC_DESC: &str = "Exécuter un court script Rhai qui enchaîne des outils MCP autonomes en un seul tour (trouve-les d'abord avec mcp__chercher). \
`outil(\"serveur\", \"nom\", #{ cle: \"valeur\" })` rend le résultat (objet ou liste si c'est du JSON, sinon texte). \
Syntaxe Rhai : `let x = 1;` `if x > 1 { } else { }` `for v in liste { }` objets `#{a: 1}` et `x.a`, listes `[1, 2]`, `liste.len()`, `liste.push(v)`, `liste.filter(|v| v.a > 1)`, `liste.map(|v| v.nom)`, chaînes `\"a\" + x` ou `` `texte ${x}` ``, `print(x)`. \
La dernière expression (sans point-virgule) est le résultat. Pas de réseau ni de fichiers ; 20 appels d'outils et 30 s au plus. Un outil qui demande l'accord de Monsieur passe par mcp__appeler. En cas d'erreur, corrige le script et relance.";

pub const CALL_DESC: &str = "Appeler un outil MCP directement (obligatoire pour ceux qui demandent l'accord de Monsieur : il est préparé puis validé par lui).";

/// Serveurs et outils connectés, en une ligne (le cerveau sait ainsi ce qui existe sans tout voir).
pub fn summary(view: &McpView) -> String {
    let mut servers: Vec<&str> = view.tools.iter().map(|t| t.0.as_str()).collect();
    servers.dedup();
    let parts: Vec<String> = servers
        .iter()
        .map(|s| {
            let names: Vec<String> = view.tools.iter().filter(|t| t.0 == *s).take(12).map(|t| if view.is_autonomous(s, &t.1) { t.1.clone() } else { format!("{}*", t.1) }).collect();
            format!("{s} : {}", names.join(", "))
        })
        .collect();
    format!("Serveurs connectés — {} (* : demande l'accord).", parts.join(" ; "))
}

/// Outils qui répondent à la requête (mots cherchés dans le nom et la description).
pub fn search(view: &McpView, query: &str) -> Value {
    let words: Vec<String> = query.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(String::from).collect();
    let mut scored: Vec<(usize, &Tool)> = view
        .tools
        .iter()
        .map(|t| {
            let hay = format!("{} {} {}", t.0, t.1, t.2).to_lowercase();
            (words.iter().filter(|w| hay.contains(w.as_str())).count(), t)
        })
        .filter(|(s, _)| words.is_empty() || *s > 0)
        .collect();
    scored.sort_by_key(|x| std::cmp::Reverse(x.0));
    if words.is_empty() {
        let list: Vec<Value> = scored.iter().take(80).map(|(_, t)| json!({"serveur": t.0, "outil": t.1, "description": t.2.chars().take(100).collect::<String>(), "accord": !view.is_autonomous(&t.0, &t.1)})).collect();
        return json!({"outils": list, "total": view.tools.len()});
    }
    let list: Vec<Value> = scored
        .iter()
        .take(8)
        .map(|(_, t)| json!({"serveur": t.0, "outil": t.1, "description": t.2, "parametres": t.3.get("properties").cloned().unwrap_or(json!({})), "requis": t.3.get("required").cloned().unwrap_or(json!([])), "accord": !view.is_autonomous(&t.0, &t.1)}))
        .collect();
    json!({"outils": list})
}

fn fail(msg: impl Into<String>) -> Box<EvalAltResult> {
    Box::new(EvalAltResult::ErrorRuntime(Dynamic::from(msg.into()), Position::NONE))
}

/// Le moteur du bac à sable (sans les fonctions d'outils).
pub(crate) fn sandbox() -> Engine {
    let mut e = Engine::new();
    e.set_max_operations(500_000);
    e.set_max_call_levels(32);
    e.set_max_expr_depths(64, 32);
    e.set_max_string_size(200_000);
    e.set_max_array_size(5_000);
    e.set_max_map_size(5_000);
    e.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
    e.disable_symbol("eval");
    let t0 = Instant::now();
    e.on_progress(move |_| if t0.elapsed() > Duration::from_secs(MAX_SECS) { Some(Dynamic::from("durée dépassée (30 s)")) } else { None });
    e
}

/// Résultat d'outil vers le script : JSON si possible, sinon texte.
fn to_script(text: &str) -> Dynamic {
    serde_json::from_str::<Value>(text).ok().and_then(|v| rhai::serde::to_dynamic(v).ok()).unwrap_or_else(|| Dynamic::from(text.to_string()))
}

/// Exécute le script ; `call` fait un appel d'outil (bloquant, depuis le fil du script).
fn run(script: &str, view: &McpView, call: impl Fn(&str, &str, Value) -> Result<String, String> + 'static) -> Value {
    let mut engine = sandbox();
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let l = logs.clone();
    engine.on_print(move |s| {
        let mut l = l.lock().unwrap();
        if l.len() < 50 {
            l.push(s.chars().take(500).collect());
        }
    });
    let known: Vec<(String, String)> = view.tools.iter().map(|t| (t.0.clone(), t.1.clone())).collect();
    let view2 = view.clone();
    let calls = Arc::new(Mutex::new(0usize));
    let call = Arc::new(call);
    let invoke = move |server: &str, tool: &str, args: Map| -> Result<Dynamic, Box<EvalAltResult>> {
        if !known.iter().any(|(s, t)| s == server && t == tool) {
            return Err(fail(format!("outil inconnu : {server}.{tool} (vois mcp__chercher)")));
        }
        if !view2.is_autonomous(server, tool) {
            return Err(fail(format!("{server}.{tool} demande l'accord de Monsieur : appelle-le avec mcp__appeler, hors du script")));
        }
        {
            let mut n = calls.lock().unwrap();
            *n += 1;
            if *n > MAX_CALLS {
                return Err(fail("plus de 20 appels d'outils dans un script"));
            }
        }
        let args: Value = rhai::serde::from_dynamic(&Dynamic::from_map(args)).map_err(|e| fail(format!("arguments : {e}")))?;
        let text = call(server, tool, args).map_err(fail)?;
        Ok(to_script(&text))
    };
    let i2 = invoke.clone();
    engine.register_fn("outil", move |s: &str, t: &str, a: Map| invoke(s, t, a));
    engine.register_fn("outil", move |s: &str, t: &str| i2(s, t, Map::new()));
    let t0 = Instant::now();
    let r = engine.eval::<Dynamic>(script);
    let logs = logs.lock().unwrap().clone();
    let ms = t0.elapsed().as_millis() as u64;
    match r {
        Ok(v) => {
            let mut out: Value = rhai::serde::from_dynamic(&v).unwrap_or_else(|_| Value::String(v.to_string()));
            let s = out.to_string();
            if s.chars().count() > MAX_OUT {
                out = Value::String(s.chars().take(MAX_OUT).collect::<String>() + "… (tronqué)");
            }
            json!({"resultat": out, "journal": logs, "ms": ms})
        }
        Err(e) => json!({"erreur": e.to_string().chars().take(600).collect::<String>(), "journal": logs}),
    }
}

/// `mcp__executer` : le script tourne sur un fil à part ; chaque appel d'outil repasse par `mcp.call`.
pub async fn execute(actions: ActionService, view: McpView, script: String, tainted: bool) -> Value {
    if script.len() > 20_000 {
        return json!({"erreur": "script trop long"});
    }
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let call = move |server: &str, tool: &str, args: Value| -> Result<String, String> {
            let o = handle.block_on(actions.request("mcp.call", json!({"server": server, "tool": tool, "args": args}), "alfred", tainted)).map_err(|e| e.to_string())?;
            match o.status {
                Status::Executed | Status::Noop => Ok(o.data.as_ref().and_then(|d| d["resultat"].as_str().map(String::from)).unwrap_or_else(|| o.data.map(|d| d.to_string()).unwrap_or_default())),
                Status::Pending => Err(format!("{server}.{tool} demande l'accord de Monsieur : appelle-le avec mcp__appeler")),
                _ => Err(o.error.unwrap_or_else(|| "échec de l'outil".into())),
            }
        };
        run(&script, &view, call)
    })
    .await
    .unwrap_or_else(|e| json!({"erreur": e.to_string()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> McpView {
        McpView {
            tools: vec![
                ("notion".into(), "search".into(), "Chercher des pages Notion".into(), json!({"type": "object", "properties": {"query": {"type": "string"}}})),
                ("notion".into(), "create_page".into(), "Créer une page".into(), json!({"type": "object"})),
            ],
            autonomous: HashMap::from([("notion".to_string(), vec!["search".to_string()])]),
            not_sensitive: vec![],
        }
    }

    #[test]
    fn finds_tools() {
        let r = search(&view(), "pages notion");
        assert_eq!(r["outils"][0]["outil"], "search");
        assert_eq!(r["outils"][0]["accord"], false);
        assert_eq!(search(&view(), "")["total"], 2);
    }

    #[test]
    fn chains_tools_in_a_script() {
        let r = run(
            r#"
            let r = outil("notion", "search", #{ query: "lyon" });
            let titres = r.results.map(|p| p.title);
            print(titres.len());
            titres
            "#,
            &view(),
            |_, _, a| Ok(json!({"results": [{"title": format!("A {}", a["query"].as_str().unwrap())}, {"title": "B"}]}).to_string()),
        );
        assert_eq!(r["resultat"], json!(["A lyon", "B"]), "{r}");
        assert_eq!(r["journal"], json!(["2"]));
    }

    #[test]
    fn sandbox_holds() {
        let ok = |_: &str, _: &str, _: Value| Ok::<String, String>("x".into());
        // un outil qui demande l'accord est refusé dans le script
        assert!(run(r#"outil("notion", "create_page", #{})"#, &view(), ok)["erreur"].as_str().unwrap().contains("accord"));
        // outil inconnu
        assert!(run(r#"outil("notion", "rm", #{})"#, &view(), ok)["erreur"].as_str().unwrap().contains("inconnu"));
        // boucle infinie : bornée
        assert!(run("loop { }", &view(), ok)["erreur"].is_string());
        // pas d'eval ni d'import
        assert!(run(r#"eval("1")"#, &view(), ok)["erreur"].is_string());
        assert!(run(r#"import "x" as y; 1"#, &view(), ok)["erreur"].is_string());
        // nombre d'appels borné
        assert!(run(r#"for i in 0..30 { outil("notion", "search"); }"#, &view(), ok)["erreur"].as_str().unwrap().contains("20"));
    }
}
