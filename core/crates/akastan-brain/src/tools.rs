//! Boîte à outils d'Alfred : ce que le cerveau (quel qu'il soit) peut appeler.
//!
//! Chaque outil est une fermeture asynchrone. Les outils qui lisent du contenu externe (mail, GitHub, MCP…)
//! « contaminent » la conversation : ensuite, toute action en écriture passe par la validation de Monsieur
//! (voir `akastan_core::actions`).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

use akastan_core::llm::ToolSpec;
use serde_json::Value;

pub type ToolFuture = Pin<Box<dyn Future<Output = Value> + Send>>;
pub type ToolFn = Arc<dyn Fn(Value, CallCtx) -> ToolFuture + Send + Sync>;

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
        }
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

/// Ensemble d'outils d'une conversation, avec son état de contamination.
#[derive(Clone, Default)]
pub struct ToolBox {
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
        tracing::info!(outil = name, "appel d'outil");
        let _busy = Busy::start(&self.running, &self.busy_since);
        let out = (tool.run)(args, CallCtx { tainted: self.tainted() }).await;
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
}
