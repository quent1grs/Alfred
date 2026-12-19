//! Boîte à outils d'Alfred : ce que le cerveau (quel qu'il soit) peut appeler.
//!
//! Chaque outil est une fermeture asynchrone. Les outils qui lisent du contenu externe (mail, GitHub, MCP…)
//! « contaminent » la conversation : ensuite, toute action en écriture passe par la validation de Monsieur
//! (voir `akastan_core::actions`).
//!
//! Les outils « sensibles » (mails, banque, agenda, serveurs MCP marqués sensibles) sont pseudonymisés en local
//! quand la conversation part vers un modèle cloud : noms, adresses, numéros et IBAN deviennent `[PERSON_1]`,
//! `[EMAIL_1]`… ; les arguments des outils et les phrases d'Alfred sont restaurés avant d'agir ou de parler.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

use akastan_core::anonymizer::{NameBook, Tokenizer, restore};
use akastan_core::llm::ToolSpec;
use serde_json::Value;

pub type ToolFuture = Pin<Box<dyn Future<Output = Value> + Send>>;
pub type ToolFn = Arc<dyn Fn(Value, CallCtx) -> ToolFuture + Send + Sync>;
/// Le résultat de cet appel (selon ses arguments) est-il sensible ?
pub type SensitiveFn = Arc<dyn Fn(&Value) -> bool + Send + Sync>;
/// Outil monté après l'ouverture de la session (compte relié en cours de conversation), retrouvé par son nom.
pub type LateFn = Arc<dyn Fn(&str) -> Option<Tool> + Send + Sync>;
/// Domaine d'un outil rangé derrière la passerelle ; `None` : montré directement au cerveau.
pub type DomainFn = Arc<dyn Fn(&str) -> Option<&'static str> + Send + Sync>;

/// Passerelle : liste les outils rangés d'un domaine (noms, rôles, paramètres).
pub const LIST_TOOL: &str = "outils_lister";
/// Passerelle : appelle un outil rangé, avec les mêmes règles qu'un outil direct.
pub const CALL_TOOL: &str = "outils_appeler";

/// Outils rares rangés par domaine : le cerveau voit les outils du quotidien et deux outils fixes pour les autres
/// (la liste ne change jamais pendant une session : le cache de `claude` reste valable).
#[derive(Clone)]
struct Gateway {
    domain: DomainFn,
    /// Index d'une ligne par domaine : (domaine, ce qu'on y trouve).
    summaries: Arc<Vec<(&'static str, &'static str)>>,
}

/// Contexte transmis à chaque appel d'outil.
#[derive(Clone, Copy, Debug)]
pub struct CallCtx {
    /// Du contenu externe est déjà entré dans la conversation.
    pub tainted: bool,
}

#[derive(Clone)]
pub struct Tool {
    pub spec: ToolSpec,
    pub run: ToolFn,
    /// Le résultat apporte du contenu externe (non fiable) dans la conversation.
    pub taints: bool,
    /// Fin de conversation après la dernière phrase (raccrocher, « merci Alfred »).
    pub ends_conversation: bool,
    /// Résultat pseudonymisé avant d'aller vers un modèle cloud (`None` : jamais).
    pub sensitive: Option<SensitiveFn>,
    /// Ne change rien (lecture, affichage de ce qui est lu) : peut tourner en même temps que d'autres lectures du
    /// même tour. Une écriture, une validation ou une action sur le Mac ne l'est jamais.
    pub read_only: bool,
}

impl Tool {
    pub fn new<F, Fut>(name: &str, description: &str, parameters: Value, f: F) -> Self
    where
        F: Fn(Value, CallCtx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Value> + Send + 'static,
    {
        Self {
            spec: ToolSpec { name: name.into(), description: description.into(), parameters },
            run: Arc::new(move |v, c| Box::pin(f(v, c))),
            taints: false,
            ends_conversation: false,
            sensitive: None,
            read_only: false,
        }
    }
    /// Lecture seule : exécutable en parallèle des autres lectures du même tour.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }
    /// Résultat toujours sensible (mails, banque, agenda).
    pub fn sensitive(self) -> Self {
        self.sensitive_if(|_| true)
    }
    /// Résultat sensible selon les arguments (serveur MCP appelé, par exemple).
    pub fn sensitive_if(mut self, f: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self {
        self.sensitive = Some(Arc::new(f));
        self
    }
    pub fn tainting(mut self) -> Self {
        self.taints = true;
        self
    }
    pub fn ending(mut self) -> Self {
        self.ends_conversation = true;
        self
    }
}

/// Un appel en cours ; relâché même si l'appel est annulé en route.
struct Busy {
    running: Arc<AtomicUsize>,
    since: Arc<AtomicI64>,
}

impl Busy {
    fn start(running: &Arc<AtomicUsize>, since: &Arc<AtomicI64>) -> Self {
        if running.fetch_add(1, Ordering::Relaxed) == 0 {
            since.store(now_ms(), Ordering::Relaxed);
        }
        Self { running: running.clone(), since: since.clone() }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if self.running.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.since.store(0, Ordering::Relaxed);
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Pseudonymisation d'une conversation : une seule table pour toute la conversation (même valeur, même jeton).
#[derive(Default)]
struct Guard {
    /// Une session cloud utilise cette boîte : les résultats sensibles sont pseudonymisés.
    on: AtomicBool,
    tok: Mutex<Tokenizer>,
    /// Noms connus à masquer (personnes relevées, profil) : recherche instantanée, sans modèle.
    names: Mutex<Option<Arc<NameBook>>>,
}

/// Ensemble d'outils d'une conversation, avec son état de contamination.
#[derive(Clone, Default)]
pub struct ToolBox {
    guard: Arc<Guard>,
    tools: Arc<BTreeMap<String, Tool>>,
    tainted: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    /// Appels en cours, et depuis quand (ms depuis l'époque Unix, 0 : aucun) : pour l'accusé de réception à voix
    /// haute quand un outil prend du temps.
    running: Arc<AtomicUsize>,
    busy_since: Arc<AtomicI64>,
    gateway: Option<Gateway>,
    /// Outils montés en cours de session : appelés par la passerelle seulement (la liste vue par le cerveau ne
    /// change pas, le cache de `claude` reste valable).
    late: Option<LateFn>,
}

impl ToolBox {
    pub fn new(tools: Vec<Tool>) -> Self {
        Self { tools: Arc::new(tools.into_iter().map(|t| (t.spec.name.clone(), t)).collect()), ..Default::default() }
    }

    /// La même boîte (même état de contamination) avec un outil de plus.
    pub fn with(&self, tool: Tool) -> Self {
        let mut map = (*self.tools).clone();
        map.insert(tool.spec.name.clone(), tool);
        Self { tools: Arc::new(map), ..self.clone() }
    }

    /// Depuis combien de millisecondes au moins un outil travaille (`None` : aucun).
    pub fn busy_ms(&self) -> Option<i64> {
        let since = self.busy_since.load(Ordering::Relaxed);
        (since > 0).then(|| now_ms() - since)
    }

    /// Range les outils dont `domain` donne un domaine derrière [`LIST_TOOL`] et [`CALL_TOOL`] ; `summaries` :
    /// une ligne par domaine pour l'index (domaines sans outil présent : omis).
    pub fn with_gateway(mut self, domain: impl Fn(&str) -> Option<&'static str> + Send + Sync + 'static, summaries: &[(&'static str, &'static str)]) -> Self {
        self.gateway = Some(Gateway { domain: Arc::new(domain), summaries: Arc::new(summaries.to_vec()) });
        self
    }

    /// Voir [`ToolBox::late`] ; sans passerelle, sans effet.
    pub fn with_late(mut self, find: impl Fn(&str) -> Option<Tool> + Send + Sync + 'static) -> Self {
        self.late = Some(Arc::new(find));
        self
    }

    /// Outil de la boîte, ou monté depuis (par la passerelle seulement).
    fn find(&self, name: &str, gateway: bool) -> Option<Tool> {
        if let Some(t) = self.tools.get(name) {
            return Some(t.clone());
        }
        if !gateway || name == LIST_TOOL || name == CALL_TOOL {
            return None;
        }
        self.late.as_ref().and_then(|f| f(name))
    }

    /// Domaine d'un outil rangé derrière la passerelle.
    fn hidden(&self, name: &str) -> Option<&'static str> {
        self.gateway.as_ref().and_then(|g| (g.domain)(name))
    }

    /// Domaines présents, dans l'ordre de l'index.
    fn domains(&self) -> Vec<(&'static str, &'static str)> {
        let Some(g) = &self.gateway else { return Vec::new() };
        g.summaries.iter().copied().filter(|(d, _)| self.tools.keys().any(|n| (g.domain)(n) == Some(*d))).collect()
    }

    /// L'outil existe et ne fait que lire (voir [`Tool::read_only`]) ; lister la passerelle aussi.
    pub fn is_read_only(&self, name: &str) -> bool {
        (name == LIST_TOOL && self.gateway.is_some()) || self.tools.get(name).is_some_and(|t| t.read_only)
    }

    /// Comme [`ToolBox::is_read_only`], paramètres compris : par la passerelle, c'est l'outil appelé qui compte
    /// (deux lectures passées par elle partent ensemble, une écriture reste seule et dans l'ordre).
    pub fn is_read_only_call(&self, name: &str, args: &Value) -> bool {
        match name {
            CALL_TOOL if self.gateway.is_some() => args["nom"].as_str().is_some_and(|n| n != CALL_TOOL && n != LIST_TOOL && self.find(n, true).is_some_and(|t| t.read_only)),
            _ => self.is_read_only(name),
        }
    }

    /// Ce que voit le cerveau : les outils directs, et la passerelle s'il y a des outils rangés.
    pub fn specs(&self) -> Vec<ToolSpec> {
        let mut out: Vec<ToolSpec> = self.tools.values().filter(|t| self.hidden(&t.spec.name).is_none()).map(|t| t.spec.clone()).collect();
        let domains = self.domains();
        if !domains.is_empty() {
            let index = domains.iter().map(|(d, what)| format!("{d} : {what}")).collect::<Vec<_>>().join(" ; ");
            let names: Vec<&str> = domains.iter().map(|(d, _)| *d).collect();
            out.push(ToolSpec {
                name: LIST_TOOL.into(),
                description: format!("Outils moins courants, rangés par domaine : outils_lister(domaine) donne leurs noms, rôles et paramètres, puis outils_appeler. Un outil cité ailleurs mais absent de ta liste est ici. Domaines — {index}."),
                parameters: serde_json::json!({"type": "object", "required": ["domaine"], "properties": {"domaine": {"type": "string", "enum": names}}}),
            });
            out.push(ToolSpec {
                name: CALL_TOOL.into(),
                description: "Appelle un outil rangé (nom exact donné par outils_lister) avec ses paramètres : mêmes règles et mêmes accords de Monsieur qu'un outil direct.".into(),
                parameters: serde_json::json!({"type": "object", "required": ["nom"], "properties": {"nom": {"type": "string"}, "arguments": {"type": "object"}}}),
            });
        }
        out
    }

    /// Outils rangés derrière la passerelle (pour mesurer ce qu'elle épargne au cerveau).
    pub fn hidden_specs(&self) -> Vec<ToolSpec> {
        self.tools.values().filter(|t| self.hidden(&t.spec.name).is_some()).map(|t| t.spec.clone()).collect()
    }

    /// Outils rangés d'un domaine, avec leurs paramètres.
    fn list_domain(&self, domain: &str) -> Value {
        let tools: Vec<Value> = self.tools.values().filter(|t| self.hidden(&t.spec.name) == Some(domain)).map(|t| serde_json::json!({"nom": t.spec.name, "description": t.spec.description, "parametres": t.spec.parameters})).collect();
        if tools.is_empty() {
            return serde_json::json!({"erreur": format!("domaine inconnu : {domain}"), "domaines": self.domains().iter().map(|(d, _)| *d).collect::<Vec<_>>()});
        }
        serde_json::json!({"domaine": domain, "outils": tools})
    }

    pub fn tainted(&self) -> bool {
        self.tainted.load(Ordering::Relaxed)
    }

    /// Marque la conversation comme contaminée (contenu externe ajouté par le moteur).
    pub fn taint(&self) {
        self.tainted.store(true, Ordering::Relaxed);
    }

    /// Carnet des noms connus pour la pseudonymisation (sans lui : expressions régulières seules).
    pub fn set_names(&self, names: Arc<NameBook>) {
        *self.guard.names.lock().unwrap_or_else(|e| e.into_inner()) = Some(names);
    }

    /// Une session cloud s'ouvre sur cette boîte : pseudonymisation des résultats sensibles et des notes.
    pub fn protect_for_cloud(&self) {
        self.guard.on.store(true, Ordering::Relaxed);
    }

    pub fn protected(&self) -> bool {
        self.guard.on.load(Ordering::Relaxed)
    }

    /// Remet les vraies valeurs à la place des jetons (phrases d'Alfred, arguments d'outils).
    pub fn restore(&self, text: &str) -> String {
        if !text.contains('[') {
            return text.to_string();
        }
        let tok = self.guard.tok.lock().unwrap_or_else(|e| e.into_inner());
        restore(text, tok.mapping())
    }

    /// Pseudonymise un texte qui va vers le cloud (rien si aucune session cloud n'utilise cette boîte) :
    /// expressions régulières puis noms connus, en local et sans attendre aucun modèle (moins d'une milliseconde ;
    /// le modèle local expirait à chaque réveil et retardait la voix de 4 s).
    pub async fn protect(&self, text: &str) -> String {
        self.shield(text, true)
    }

    fn shield(&self, text: &str, audit: bool) -> String {
        if !self.protected() || text.trim().is_empty() {
            return text.to_string();
        }
        let names = self.guard.names.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|b| b.index());
        let mut tok = self.guard.tok.lock().unwrap_or_else(|e| e.into_inner());
        let out = tok.regex_pass(text);
        let out = match names {
            Some(index) => tok.names_pass(&out, &index),
            None => out,
        };
        if audit {
            tracing::info!(target: "akastan::audit", jetons = tok.mapping().len(), "contenu sensible pseudonymisé avant le cloud");
        }
        out
    }

    fn restore_value(&self, v: Value) -> Value {
        match v {
            Value::String(t) => Value::String(self.restore(&t)),
            Value::Array(a) => Value::Array(a.into_iter().map(|x| self.restore_value(x)).collect()),
            Value::Object(o) => Value::Object(o.into_iter().map(|(k, x)| (k, self.restore_value(x))).collect()),
            other => other,
        }
    }

    /// Même pseudonymisation, sans ligne d'audit : pour la consigne de la conversation, à son ouverture.
    pub fn protect_quick(&self, text: &str) -> String {
        self.shield(text, false)
    }

    async fn protect_value(&self, v: Value) -> Value {
        let raw = v.to_string();
        let safe = self.protect(&raw).await;
        if safe == raw { v } else { serde_json::from_str(&safe).unwrap_or(Value::String(safe)) }
    }

    /// Un outil de fin de conversation a été appelé.
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    /// Appelle un outil ; renvoie toujours du JSON (une erreur devient `{"erreur": …}` pour le modèle).
    pub async fn call(&self, name: &str, args: Value) -> Value {
        let args = if args.is_object() { args } else { Value::Object(Default::default()) };
        // le modèle cloud ne connaît que les jetons : l'outil reçoit les vraies valeurs
        let args = if self.protected() { self.restore_value(args) } else { args };
        match name {
            LIST_TOOL if self.gateway.is_some() => self.list_domain(args["domaine"].as_str().unwrap_or_default()),
            // par la passerelle : exactement le même chemin qu'un appel direct (pseudonymisation, contamination,
            // fin de conversation ; accords et juge vivent dans l'outil lui-même)
            CALL_TOOL if self.gateway.is_some() => match args["nom"].as_str() {
                Some(n) if n != CALL_TOOL && n != LIST_TOOL => {
                    let inner = if args["arguments"].is_object() { args["arguments"].clone() } else { Value::Object(Default::default()) };
                    self.run(n, inner, true).await
                }
                _ => serde_json::json!({"erreur": "nom d'outil manquant (voir outils_lister)"}),
            },
            _ => self.run(name, args, false).await,
        }
    }

    async fn run(&self, name: &str, args: Value, gateway: bool) -> Value {
        let Some(tool) = self.find(name, gateway) else {
            return serde_json::json!({"erreur": format!("outil inconnu : {name}")});
        };
        tracing::info!(outil = name, passerelle = gateway, "appel d'outil");
        let _busy = Busy::start(&self.running, &self.busy_since);
        let sensitive = tool.sensitive.as_ref().is_some_and(|f| f(&args));
        let mut out = (tool.run)(args, CallCtx { tainted: self.tainted() }).await;
        if sensitive && self.protected() {
            out = self.protect_value(out).await;
        }
        if tool.taints {
            self.taint();
        }
        if tool.ends_conversation {
            self.ended.store(true, Ordering::Relaxed);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn busy_while_a_tool_runs_and_added_tool_shares_taint() {
        let slow = Tool::new("lent", "", json!({}), |_, _| async {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            json!({})
        });
        let b = ToolBox::new(vec![slow]);
        assert!(b.busy_ms().is_none());
        let b2 = b.clone();
        let h = tokio::spawn(async move { b2.call("lent", json!({})).await });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert!(b.busy_ms().is_some());
        h.await.unwrap();
        assert!(b.busy_ms().is_none());
        let more = b.with(Tool::new("autre", "", json!({}), |_, _| async { json!({}) }).tainting());
        more.call("autre", json!({})).await;
        assert!(b.tainted());
        assert_eq!(more.specs().len(), 2);
    }

    fn gated(tools: Vec<Tool>) -> ToolBox {
        ToolBox::new(tools).with_gateway(|n| n.starts_with("rare_").then_some("rares"), &[("rares", "outils rares"), ("vide", "aucun outil")])
    }

    /// Les outils rangés n'apparaissent plus, la passerelle oui (index sans domaine vide) ; lister puis appeler passe
    /// par l'outil lui-même.
    #[tokio::test]
    async fn gateway_routes_hidden_tools() {
        let tb = gated(vec![
            Tool::new("courant", "", json!({}), |_, _| async { json!("direct") }),
            Tool::new("rare_echo", "Renvoie ses paramètres.", json!({"type": "object", "properties": {"x": {"type": "integer"}}}), |v, _| async move { v }),
        ]);
        let names: Vec<String> = tb.specs().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["courant", LIST_TOOL, CALL_TOOL]);
        let index = &tb.specs()[1].description;
        assert!(index.contains("rares : outils rares") && !index.contains("vide"), "{index}");
        let listed = tb.call(LIST_TOOL, json!({"domaine": "rares"})).await;
        assert_eq!(listed["outils"][0]["nom"], "rare_echo");
        assert_eq!(listed["outils"][0]["parametres"]["properties"]["x"]["type"], "integer");
        assert_eq!(tb.call(LIST_TOOL, json!({"domaine": "inconnu"})).await["domaines"][0], "rares");
        assert_eq!(tb.call(CALL_TOOL, json!({"nom": "rare_echo", "arguments": {"x": 3}})).await, json!({"x": 3}));
        assert!(tb.call(CALL_TOOL, json!({"nom": CALL_TOOL})).await["erreur"].is_string(), "jamais la passerelle par elle-même");
        assert!(tb.call(CALL_TOOL, json!({"nom": "absent"})).await["erreur"].is_string());
    }

    /// Par la passerelle, mêmes garde-fous qu'en direct : pseudonymisation des résultats sensibles (et des
    /// paramètres rendus en clair à l'outil), contamination, fin de conversation, lecture seule selon l'outil appelé.
    #[tokio::test]
    async fn gateway_keeps_every_guard() {
        let tb = gated(vec![
            Tool::new("rare_mails", "", json!({}), |_, _| async { json!({"de": "jean@exemple.fr"}) }).sensitive().tainting().read_only(),
            Tool::new("rare_ecrire", "", json!({}), |v, c| async move { json!({"recu": v["a"], "contamine": c.tainted}) }),
            Tool::new("rare_fin", "", json!({}), |_, _| async { json!({"ok": true}) }).ending(),
        ]);
        tb.protect_for_cloud();
        assert!(!tb.tainted());
        assert_eq!(tb.call(CALL_TOOL, json!({"nom": "rare_mails"})).await["de"], "[EMAIL_1]");
        assert!(tb.tainted(), "contenu externe lu par la passerelle");
        let out = tb.call(CALL_TOOL, json!({"nom": "rare_ecrire", "arguments": {"a": "[EMAIL_1]"}})).await;
        assert_eq!(out, json!({"recu": "jean@exemple.fr", "contamine": true}));
        assert!(tb.is_read_only_call(CALL_TOOL, &json!({"nom": "rare_mails"})) && !tb.is_read_only_call(CALL_TOOL, &json!({"nom": "rare_ecrire"})));
        assert!(tb.is_read_only(LIST_TOOL) && !tb.is_read_only(CALL_TOOL));
        tb.call(CALL_TOOL, json!({"nom": "rare_fin"})).await;
        assert!(tb.ended());
    }

    /// Outil monté en cours de session (compte relié pendant la conversation) : invisible dans la liste du cerveau
    /// (cache gardé), joignable par la passerelle seulement, avec les mêmes garde-fous qu'un outil de départ.
    #[tokio::test]
    async fn late_tools_answer_through_the_gateway_only() {
        let tb = gated(vec![Tool::new("courant", "", json!({}), |_, _| async { json!(1) })]).with_late(|n| {
            (n == "gmail__search").then(|| Tool::new("gmail__search", "", json!({}), |_, _| async { json!({"de": "jean@exemple.fr"}) }).sensitive().tainting().read_only())
        });
        let before: Vec<String> = tb.specs().into_iter().map(|s| s.name).collect();
        assert_eq!(before, ["courant"], "pas de passerelle sans outil rangé, et rien de monté n'apparaît");
        let tb = gated(vec![
            Tool::new("courant", "", json!({}), |_, _| async { json!(1) }),
            Tool::new("rare_x", "", json!({}), |_, _| async { json!(1) }),
        ])
        .with_late(|n| (n == "gmail__search").then(|| Tool::new("gmail__search", "", json!({}), |_, _| async { json!({"de": "jean@exemple.fr"}) }).sensitive().tainting().read_only()));
        let names: Vec<String> = tb.specs().into_iter().map(|s| s.name).collect();
        assert!(!names.iter().any(|n| n == "gmail__search"), "liste du cerveau inchangée");
        assert!(tb.call("gmail__search", json!({})).await["erreur"].is_string(), "en direct : inconnu (la session ne le connaît pas)");
        assert!(tb.is_read_only_call(CALL_TOOL, &json!({"nom": "gmail__search"})), "lecture : part avec les autres lectures");
        tb.protect_for_cloud();
        let out = tb.call(CALL_TOOL, json!({"nom": "gmail__search"})).await;
        assert!(!out.to_string().contains("jean@exemple.fr"), "pseudonymisé : {out}");
        assert!(tb.tainted(), "contenu externe marqué");
        assert!(tb.call(CALL_TOOL, json!({"nom": "absent"})).await["erreur"].is_string());
    }

    /// Sans passerelle, les noms réservés ne sont que des outils inconnus.
    #[tokio::test]
    async fn no_gateway_without_hidden_tools() {
        let tb = ToolBox::new(vec![Tool::new("a", "", json!({}), |_, _| async { json!(1) })]);
        assert_eq!(tb.specs().len(), 1);
        assert!(tb.call(CALL_TOOL, json!({"nom": "a"})).await["erreur"].is_string());
        assert!(!tb.is_read_only(LIST_TOOL));
    }

    #[tokio::test]
    async fn taint_propagates() {
        let tb = ToolBox::new(vec![
            Tool::new("lire", "", json!({}), |_, _| async { json!("contenu") }).tainting(),
            Tool::new("ecrire", "", json!({}), |_, c| async move { json!({"tainted": c.tainted}) }),
        ]);
        assert_eq!(tb.call("ecrire", json!({})).await["tainted"], false);
        tb.call("lire", json!({})).await;
        assert_eq!(tb.call("ecrire", json!({})).await["tainted"], true);
        assert!(tb.call("absent", json!({})).await["erreur"].is_string());
    }

    #[tokio::test]
    async fn sensitive_results_are_pseudonymised_only_for_the_cloud() {
        let tb = ToolBox::new(vec![
            Tool::new("mails", "", json!({}), |_, _| async { json!({"de": "jean@exemple.fr", "objet": "RDV"}) }).sensitive(),
            Tool::new("meteo", "", json!({}), |_, _| async { json!({"contact": "meteo@exemple.fr"}) }),
            Tool::new("ecrire", "", json!({}), |v, _| async move { v }),
        ]);
        // conversation locale : rien ne change
        assert_eq!(tb.call("mails", json!({})).await["de"], "jean@exemple.fr");
        tb.protect_for_cloud();
        let book = Arc::new(NameBook::default());
        book.set_people(["Jean Dupont".to_string()]);
        tb.set_names(book);
        let out = tb.call("mails", json!({})).await;
        assert_eq!(out["de"], "[EMAIL_1]"); // « jean » minuscule dans l'adresse : déjà un jeton
        assert_eq!(out["objet"], "RDV");
        assert_eq!(tb.call("meteo", json!({})).await["contact"], "meteo@exemple.fr"); // pas sensible
        // l'outil reçoit la vraie adresse, la phrase d'Alfred aussi
        assert_eq!(tb.call("ecrire", json!({"a": "[EMAIL_1]"})).await["a"], "jean@exemple.fr");
        assert_eq!(tb.restore("Réponse à [EMAIL_1]."), "Réponse à jean@exemple.fr.");
        assert!(tb.protect("Jean Dupont a écrit").await.contains("[PERSON_1]"));
    }

    /// Pseudonymisation sans aucun modèle : noms connus (accents et casse ignorés), IBAN et courriels masqués en
    /// moins de 5 ms, même sur un long texte.
    #[tokio::test]
    async fn protect_is_instant_without_a_model() {
        let tb = ToolBox::new(vec![]);
        tb.protect_for_cloud();
        let book = Arc::new(NameBook::default());
        book.set_people((0..500).map(|i| format!("Prénom{i} Nom{i}")).chain(["Hélène Martin".to_string()]));
        tb.set_names(book);
        let text = "Helene MARTIN écrit depuis helene@exemple.fr pour l'IBAN FR76 3000 6000 0112 3456 7890 189. ".repeat(40);
        let t = std::time::Instant::now();
        let out = tb.protect(&text).await;
        let took = t.elapsed();
        assert!(!out.contains("MARTIN") && !out.contains("helene@") && !out.contains("FR76"), "{}", &out[..200]);
        assert!(out.starts_with("[PERSON_1] écrit depuis [EMAIL_1] pour l'IBAN [IBAN_1]."), "{}", &out[..120]);
        assert!(took < std::time::Duration::from_millis(5), "{took:?}");
        assert_eq!(tb.restore(&out), text);
    }
}
