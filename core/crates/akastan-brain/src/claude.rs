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

impl ClaudeSession {
    pub async fn start(model: &str, system: &str, tools: ToolBox) -> Result<Self> {
        let claude = find_claude().ok_or_else(|| Error::Provider("programme « claude » introuvable".into()))?;
        let bridge = BridgeServer::start(tools)?;
        let mcp = json!({"mcpServers": {"akastan": {
            "type": "stdio",
            "command": current_exe()?,
            "args": ["mcp-bridge", bridge.address],
            "env": {TOKEN_ENV: bridge.token},
        }}});
        let dir = tempfile::Builder::new().prefix("akastan-claude-").tempdir().map_err(|e| Error::Provider(e.to_string()))?;
        let mut child = Command::new(claude)
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages"])
            .args(["--model", model, "--system-prompt", system])
            .args(["--tools", "", "--strict-mcp-config", "--setting-sources", "", "--no-session-persistence"])
            .args(["--permission-mode", "dontAsk", "--allowedTools", "mcp__akastan", "--effort", "low"])
            .arg("--mcp-config")
            .arg(mcp.to_string())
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
        Ok(Self { child, stdin, stdout, _bridge: bridge, _dir: dir, next_request: 0, notes: Vec::new() })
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
            match v["type"].as_str() {
                Some("stream_event") => {
                    let ev = &v["event"];
                    if ev["type"] == "content_block_delta" && ev["delta"]["type"] == "text_delta" && !interrupted
                        && let Some(t) = ev["delta"]["text"].as_str() {
                            let _ = out.send(t.to_string());
                        }
                }
                Some("result") => {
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

    async fn close(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}
