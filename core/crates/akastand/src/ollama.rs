//! Ollama à la demande : lancé seulement quand le Vigile a quelque chose à trier, arrêté après 10 min sans
//! usage. S'il tournait déjà (lancé par Monsieur), Akastan ne l'arrête pas.

use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};
use tokio::sync::Mutex;

const IDLE: Duration = Duration::from_secs(600);

#[derive(Default)]
struct State {
    child: Option<Child>,
    last_use: Option<Instant>,
}

#[derive(Clone)]
pub struct OnDemand {
    base: String,
    /// Serveur tenu par quelqu'un d'autre (ferme de modèles, autre machine) : jamais lancé ni arrêté ici.
    external: bool,
    state: Arc<Mutex<State>>,
}

impl OnDemand {
    pub fn new(base: &str) -> Self {
        Self::with(base, false)
    }

    /// Modèle local hors Ollama (serveur compatible OpenAI) : supposé en marche, rien à lancer.
    pub fn external(base: &str) -> Self {
        Self::with(base, true)
    }

    fn with(base: &str, external: bool) -> Self {
        let me = Self { base: base.trim_end_matches('/').into(), external, state: Arc::default() };
        let m = me.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let mut s = m.state.lock().await;
                if s.child.is_some() && s.last_use.is_some_and(|t| t.elapsed() > IDLE)
                    && let Some(c) = s.child.take() {
                        shutdown(c).await;
                        tracing::info!("Ollama arrêté (inactif)");
                    }
            }
        });
        me
    }

    /// Arrête Ollama s'il a été lancé par Akastan (fermeture d'Akastan).
    pub async fn stop(&self) {
        if let Some(c) = self.state.lock().await.child.take() {
            shutdown(c).await;
            tracing::info!("Ollama arrêté");
        }
    }

    async fn up(&self) -> bool {
        let http = reqwest_lite();
        http.get(format!("{}/api/version", self.base)).send().await.is_ok_and(|r| r.status().is_success())
    }

    /// Garantit qu'Ollama répond ; `false` s'il n'est pas installé.
    pub async fn ensure(&self) -> bool {
        if self.external {
            return true;
        }
        let mut s = self.state.lock().await;
        s.last_use = Some(Instant::now());
        if self.up().await {
            return true;
        }
        if s.child.is_none() {
            let exe = ["/opt/homebrew/bin/ollama", "/usr/local/bin/ollama", "ollama"].into_iter().find(|p| !p.starts_with('/') || std::path::Path::new(p).exists());
            let Some(exe) = exe else { return false };
            match Command::new(exe).arg("serve").stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).spawn() {
                Ok(c) => {
                    tracing::info!("Ollama lancé pour le Vigile");
                    s.child = Some(c);
                }
                Err(_) => return false,
            }
        }
        for _ in 0..40 {
            if self.up().await {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        false
    }
}

/// Arrêt propre : SIGTERM laisse Ollama fermer ses processus de modèle (`llama-server`) ; un arrêt brutal les
/// laisserait orphelins, chacun avec plusieurs Go de mémoire. Forcé au bout de 5 s.
async fn shutdown(mut c: Child) {
    #[cfg(unix)]
    if let Some(pid) = c.id() {
        // SAFETY : signal envoyé à notre propre processus enfant.
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
        if tokio::time::timeout(Duration::from_secs(5), c.wait()).await.is_ok() {
            return;
        }
    }
    let _ = c.kill().await;
}

fn reqwest_lite() -> akastan_connectors::reqwest::Client {
    akastan_connectors::reqwest::Client::builder().timeout(Duration::from_secs(2)).no_proxy().build().expect("client")
}
