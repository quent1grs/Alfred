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
    /// Conversations vocales : le travail local de fond (Vigile, résumés, nuit) attend qu'elles soient finies.
    pub calm: Calm,
}

/// Calme vocal : aucune conversation ouverte. Ollama (≈ 5 Go, plusieurs cœurs) ne démarre ni ne calcule pendant
/// qu'Alfred écoute : la transcription et le réveil gardent le processeur.
#[derive(Clone, Default)]
pub struct Calm(Arc<CalmState>);

#[derive(Default)]
struct CalmState {
    open: std::sync::atomic::AtomicUsize,
    /// Fin de la dernière conversation.
    last_end: std::sync::Mutex<Option<tokio::time::Instant>>,
    changed: tokio::sync::Notify,
}

impl Calm {
    /// Une conversation s'ouvre (`true`) ou se ferme (`false`).
    pub fn conversation(&self, open: bool) {
        use std::sync::atomic::Ordering::SeqCst;
        if open {
            self.0.open.fetch_add(1, SeqCst);
        } else if self.0.open.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)).is_ok() {
            *self.0.last_end.lock().unwrap() = Some(tokio::time::Instant::now());
        }
        self.0.changed.notify_waiters();
    }

    pub fn talking(&self) -> bool {
        self.0.open.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Attend qu'aucune conversation ne soit ouverte depuis `quiet` (la fin de la dernière compte) ; `max` au plus
    /// (`None` : sans limite). Rend `true` si le calme est là, `false` si `max` est atteint avant.
    pub async fn wait(&self, quiet: Duration, max: Option<Duration>) -> bool {
        let deadline = max.map(|m| tokio::time::Instant::now() + m);
        loop {
            let changed = self.0.changed.notified();
            let ready_at = if self.talking() { None } else { Some(self.0.last_end.lock().unwrap().map_or_else(tokio::time::Instant::now, |t| t + quiet)) };
            let now = tokio::time::Instant::now();
            if ready_at.is_some_and(|t| t <= now) {
                return true;
            }
            if deadline.is_some_and(|d| d <= now) {
                return false;
            }
            // réveil au premier de : changement (ouverture, fermeture), fin du calme voulu, limite
            let until = [ready_at, deadline].into_iter().flatten().min();
            match until {
                Some(t) => {
                    let _ = tokio::time::timeout_at(t, changed).await;
                }
                None => changed.await,
            }
        }
    }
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
        let me = Self { base: base.trim_end_matches('/').into(), external, state: Arc::default(), calm: Calm::default() };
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

    /// Ollama répond **et** `model` est déjà chargé en mémoire : une question part sans démarrage à froid. Ne
    /// lance rien (chemin vocal : jamais plusieurs secondes de chargement) ; 300 ms au plus.
    pub async fn warm(&self, model: &str) -> bool {
        if self.external {
            return true;
        }
        let http = akastan_connectors::reqwest::Client::builder().timeout(Duration::from_millis(300)).no_proxy().build().expect("client");
        let Ok(r) = http.get(format!("{}/api/ps", self.base)).send().await else { return false };
        let Ok(v) = r.json::<serde_json::Value>().await else { return false };
        let loaded = loaded(&v, model);
        if loaded {
            self.state.lock().await.last_use = Some(Instant::now());
        }
        loaded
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

/// `model` figure-t-il parmi les modèles chargés (`/api/ps`) ? « qwen3:8b » vaut « qwen3:8b » ou « qwen3:8b-… » ;
/// sans étiquette, « :latest ».
fn loaded(ps: &serde_json::Value, model: &str) -> bool {
    let want = if model.contains(':') { model.to_string() } else { format!("{model}:latest") };
    ps["models"].as_array().into_iter().flatten().any(|m| [&m["name"], &m["model"]].iter().any(|n| n.as_str().is_some_and(|n| n == want || n.starts_with(&format!("{want}-")))))
}

fn reqwest_lite() -> akastan_connectors::reqwest::Client {
    akastan_connectors::reqwest::Client::builder().timeout(Duration::from_secs(2)).no_proxy().build().expect("client")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Juge du chemin vocal : modèle chargé seulement ; Ollama arrêté (rien n'écoute) → non, sans rien lancer.
    #[tokio::test]
    async fn warm_never_starts_ollama() {
        let ps = serde_json::json!({"models": [{"name": "qwen3:8b", "model": "qwen3:8b"}]});
        assert!(loaded(&ps, "qwen3:8b") && !loaded(&ps, "qwen3:14b") && !loaded(&serde_json::json!({"models": []}), "qwen3:8b"));
        assert!(loaded(&serde_json::json!({"models": [{"name": "mistral:latest"}]}), "mistral"));
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(); // libéré : personne n'écoute
        let o = OnDemand { base: format!("http://127.0.0.1:{port}"), external: false, state: Arc::default(), calm: Calm::default() };
        let t = Instant::now();
        assert!(!o.warm("qwen3:8b").await);
        assert!(t.elapsed() < Duration::from_millis(400), "{:?}", t.elapsed());
        assert!(o.state.lock().await.child.is_none(), "rien de lancé");
    }

    /// Conversation ouverte : le travail de fond attend sa fin, puis le calme voulu ; la limite le libère quand même.
    #[tokio::test(start_paused = true)]
    async fn background_waits_for_calm() {
        let calm = Calm::default();
        assert!(calm.wait(Duration::from_secs(600), None).await, "jamais parlé : calme tout de suite");
        calm.conversation(true);
        let c = calm.clone();
        let vigile = tokio::spawn(async move { c.wait(Duration::ZERO, Some(Duration::from_secs(300))).await });
        let c = calm.clone();
        let resumes = tokio::spawn(async move {
            let t = tokio::time::Instant::now();
            c.wait(Duration::from_secs(600), None).await;
            t.elapsed()
        });
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(!vigile.is_finished() && !resumes.is_finished(), "rien pendant la conversation");
        calm.conversation(false);
        assert!(vigile.await.unwrap(), "le Vigile repart dès la fin");
        let waited = resumes.await.unwrap();
        assert!(waited >= Duration::from_secs(660) && waited < Duration::from_secs(661), "résumés : 10 min après la fin ({waited:?})");
        // limite atteinte pendant une conversation : le Vigile n'attend pas plus
        calm.conversation(true);
        assert!(!calm.wait(Duration::ZERO, Some(Duration::from_secs(300))).await);
        calm.conversation(false);
        calm.conversation(false); // fermeture en trop : sans effet
        assert!(!calm.talking());
    }
}
