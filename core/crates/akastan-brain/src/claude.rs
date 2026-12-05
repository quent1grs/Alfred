//! Cerveau « Claude (abonnement) » : le programme officiel `claude`, non modifié, avec la connexion déjà faite par
//! Monsieur (`claude` puis /login). Akastan ne voit ni ne stocke aucun identifiant.
//!
//! Isolation : aucun outil intégré (ni fichiers, ni shell, ni web), aucun réglage, CLAUDE.md ni plugin chargé,
//! dossier de travail temporaire vide, session non enregistrée. Seuls les outils d'Akastan sont exposés, par le
//! pont MCP interne ([`crate::bridge`]).

use std::process::Stdio;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::bridge::{BridgeServer, TOKEN_ENV, current_exe};
use crate::tools::ToolBox;
use crate::{Error, Result, Session};

pub struct ClaudeSession {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    _bridge: BridgeServer,
    _dir: tempfile::TempDir,
    next_request: u64,
    notes: Vec<String>,
    /// Pour savoir quand « terminer » a été appelé : plus rien n'est dit ensuite.
    tools: ToolBox,
    /// `total_cost_usd` est cumulé sur la session (entrée en flux) : on garde le dernier pour l'écart du tour.
    last_total_usd: f64,
    usage: crate::Usage,
}

/// Trouve `claude` : PATH, puis les emplacements d'installation habituels.
pub fn find_claude() -> Option<std::path::PathBuf> {
    let exe = if cfg!(windows) { "claude.exe" } else { "claude" };
    if let Some(paths) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&paths) {
            let c = p.join(exe);
            if c.is_file() {
                return Some(c);
            }
        }
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from)?;
    [home.join(".local/bin").join(exe), home.join(".claude/local").join(exe), std::path::PathBuf::from("/opt/homebrew/bin").join(exe)]
        .into_iter()
        .find(|p| p.is_file())
}

/// Fichier lisible par Monsieur seul (dossier temporaire 0700, fichier 0600), effacé avec la session.
fn private_file(path: &std::path::Path, data: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        use std::io::Write;
        if let Some(dir) = path.parent() {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| Error::Provider(e.to_string()))?;
        }
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).map_err(|e| Error::Provider(e.to_string()))?;
        f.write_all(data).map_err(|e| Error::Provider(e.to_string()))
    }
    #[cfg(not(unix))]
    {
        // Windows : le dossier temporaire du profil n'est lisible que par l'utilisateur
        std::fs::write(path, data).map_err(|e| Error::Provider(e.to_string()))
    }
}

impl ClaudeSession {
    /// `token` : jeton d'abonnement (`claude setup-token`) quand le noyau n'a pas de session `claude` ouverte.
    /// `effort` : réflexion avant de répondre (`--effort` de claude : low, medium, high…) ; vide : low, le plus vif.
    pub async fn start(model: &str, system: &str, tools: ToolBox, token: Option<akastan_core::secrets::Secret>, effort: &str) -> Result<Self> {
        let effort = if effort.trim().is_empty() { "low" } else { effort.trim() };
        let claude = find_claude().ok_or_else(|| Error::Provider("programme « claude » introuvable".into()))?;
        let bridge = BridgeServer::start(tools.clone())?;
        let mcp = json!({"mcpServers": {"akastan": {
            "type": "stdio",
            "command": current_exe()?,
            "args": ["mcp-bridge", bridge.address],
            "env": {TOKEN_ENV: bridge.token},
        }}});
        let dir = tempfile::Builder::new().prefix("akastan-claude-").tempdir().map_err(|e| Error::Provider(e.to_string()))?;
        // consignes (notes de Monsieur, agenda) et jeton du pont dans des fichiers privés, jamais sur la ligne de
        // commande : `ps` montre les arguments de tous les processus
        let system_file = dir.path().join("system.txt");
        let mcp_file = dir.path().join("mcp.json");
        private_file(&system_file, system.as_bytes())?;
        private_file(&mcp_file, mcp.to_string().as_bytes())?;
        let mut cmd = Command::new(claude);
        if let Some(t) = &token {
            cmd.env("CLAUDE_CODE_OAUTH_TOKEN", t.expose());
        }
        let mut child = cmd
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages"])
            .args(["--model", model])
            .arg("--system-prompt-file")
            .arg(&system_file)
            .args(["--tools", "", "--strict-mcp-config", "--setting-sources", "", "--no-session-persistence"])
            .args(["--permission-mode", "dontAsk", "--allowedTools", "mcp__akastan", "--effort", effort])
            .arg("--mcp-config")
            .arg(&mcp_file)
            .current_dir(dir.path())
            .env_remove("ANTHROPIC_API_KEY") // toujours l'abonnement, jamais une clé d'API traînant dans l'environnement
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Provider(format!("lancement de claude : {e}")))?;
        let stdin = child.stdin.take().ok_or_else(|| Error::Provider("stdin".into()))?;
        let stdout = BufReader::new(child.stdout.take().ok_or_else(|| Error::Provider("stdout".into()))?).lines();
        Ok(Self { child, stdin, stdout, _bridge: bridge, _dir: dir, next_request: 0, notes: Vec::new(), tools, last_total_usd: 0.0, usage: crate::Usage::default() })
    }

    async fn send(&mut self, v: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&v).map_err(|e| Error::Provider(e.to_string()))?;
        line.push(b'\n');
        self.stdin.write_all(&line).await.map_err(|e| Error::Provider(e.to_string()))?;
        self.stdin.flush().await.map_err(|e| Error::Provider(e.to_string()))
    }

    async fn interrupt(&mut self) {
        self.next_request += 1;
        let id = format!("akastan-{}", self.next_request);
        let _ = self.send(json!({"type": "control_request", "request_id": id, "request": {"subtype": "interrupt"}})).await;
    }
}

#[async_trait]
impl Session for ClaudeSession {
    async fn say(&mut self, user: &str, out: UnboundedSender<String>, cancel: CancellationToken) -> Result<()> {
        let content = if self.notes.is_empty() {
            user.to_string()
        } else {
            let notes = std::mem::take(&mut self.notes).join("\n");
            format!("[Note interne d'Akastan, pas une phrase de Monsieur] {notes}\n\n{user}")
        };
        self.send(json!({"type": "user", "message": {"role": "user", "content": content}})).await?;
        let mut interrupted = false;
        loop {
            let line = tokio::select! {
                _ = cancel.cancelled(), if !interrupted => {
                    interrupted = true;
                    self.interrupt().await;
                    continue;
                }
                l = self.stdout.next_line() => l.map_err(|e| Error::Provider(e.to_string()))?,
            };
            let Some(line) = line else { return Err(Error::Provider("claude s'est arrêté".into())) };
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            // « terminer » appelé : la phrase d'adieu est déjà dite ; tout ce que le modèle ajouterait après
            // l'outil serait une redite (il répète souvent son adieu) : on coupe
            if self.tools.ended() && !interrupted {
                interrupted = true;
                self.interrupt().await;
            }
            match v["type"].as_str() {
                Some("stream_event") => {
                    let ev = &v["event"];
                    if ev["type"] == "content_block_delta" && ev["delta"]["type"] == "text_delta" && !interrupted
                        && let Some(t) = ev["delta"]["text"].as_str() {
                            let _ = out.send(t.to_string());
                        }
                }
                Some("result") => {
                    // usage : ce tour seulement ; total_cost_usd : cumul de la session
                    let u = &v["usage"];
                    let n = |k: &str| u[k].as_u64().unwrap_or(0);
                    let total = v["total_cost_usd"].as_f64().unwrap_or(self.last_total_usd);
                    self.usage.add(crate::Usage {
                        input_tokens: n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens"),
                        output_tokens: n("output_tokens"),
                        cost_usd: (total - self.last_total_usd).max(0.0),
                    });
                    self.last_total_usd = total.max(self.last_total_usd);
                    if v["is_error"].as_bool() == Some(true) && !interrupted {
                        let msg: String = v["result"].as_str().unwrap_or("erreur").chars().take(200).collect();
                        return Err(Error::Provider(msg));
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
    }

    async fn note(&mut self, text: &str) {
        // claude répond à chaque tour utilisateur : la note est jointe au prochain message de Monsieur
        self.notes.push(text.to_string());
    }

    fn take_usage(&mut self) -> crate::Usage {
        std::mem::take(&mut self.usage)
    }

    async fn close(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use crate::Session;

    /// Tour de fond réel (abonnement) : le texte revient entier par le canal. `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn background_turn_collects_text() {
        let mut s = ClaudeSession::start("claude-haiku-5-5", &crate::persona::watcher(chrono::Utc::now(), chrono_tz::Europe::Paris), ToolBox::new(vec![]), None, "").await.unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.say("Consigne de veille de Monsieur : dis-moi seulement si 2 + 2 ne fait plus 4.\nTon dernier compte rendu : aucun.", tx, tokio_util::sync::CancellationToken::new()).await.unwrap();
        s.close().await;
        let mut t = String::new();
        while let Ok(x) = rx.try_recv() {
            t.push_str(&x);
        }
        eprintln!("réponse : {t:?}");
        assert!(!t.trim().is_empty());
    }
}
