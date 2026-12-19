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

    /// L'outil existe et ne fait que lire (voir [`Tool::read_only`]).
    pub fn is_read_only(&self, name: &str) -> bool {
        self.tools.get(name).is_some_and(|t| t.read_only)
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools.values().map(|t| t.spec.clone()).collect()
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
        let Some(tool) = self.tools.get(name) else {
            return serde_json::json!({"erreur": format!("outil inconnu : {name}")});
        };
        let args = if args.is_object() { args } else { Value::Object(Default::default()) };
        // le modèle cloud ne connaît que les jetons : l'outil reçoit les vraies valeurs
        let args = if self.protected() { self.restore_value(args) } else { args };
        tracing::info!(outil = name, "appel d'outil");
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
