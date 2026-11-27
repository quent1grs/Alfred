//! Boîte à outils d'Alfred : ce que le cerveau (quel qu'il soit) peut appeler.
//!
//! Chaque outil est une fermeture asynchrone. Les outils qui lisent du contenu externe (mail, GitHub, MCP…)
//! « contaminent » la conversation : ensuite, toute action en écriture passe par la validation de Monsieur
//! (voir `akastan_core::actions`).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// Ensemble d'outils d'une conversation, avec son état de contamination.
#[derive(Clone, Default)]
pub struct ToolBox {
    tools: Arc<BTreeMap<String, Tool>>,
    tainted: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
}

impl ToolBox {
    pub fn new(tools: Vec<Tool>) -> Self {
        Self { tools: Arc::new(tools.into_iter().map(|t| (t.spec.name.clone(), t)).collect()), ..Default::default() }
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
