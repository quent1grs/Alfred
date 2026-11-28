//! Client MCP : serveurs ajoutés dans les réglages, en `stdio` (programme lancé par Akastan) ou en HTTP
//! « streamable » (HTTPS). Les valeurs secrètes (variables d'environnement, en-têtes) viennent du trousseau.
//! Chaque serveur n'est lancé que lorsqu'Alfred en a besoin, puis arrêté à la fin de la conversation.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use akastan_core::secrets::{Vault, mcp_key};
use akastan_core::settings::{McpServer, McpTransport};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::{Error, Result};

const PROTOCOL: &str = "2025-06-18";
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct RemoteTool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[allow(clippy::large_enum_variant)] // une seule instance par serveur
enum Link {
    Stdio { _child: Child, stdin: ChildStdin, stdout: Lines<BufReader<ChildStdout>> },
    Http { http: reqwest::Client, url: String, headers: Vec<(String, String)>, session: Option<String> },
}

pub struct McpClient {
    pub server: McpServer,
    link: Mutex<Link>,
    ids: AtomicU64,
}

impl McpClient {
    pub async fn connect(server: &McpServer, vault: &Vault) -> Result<Self> {
        let link = match &server.transport {
            McpTransport::Stdio { command, args, env } => {
                let mut cmd = Command::new(command);
                cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
                for var in env {
                    if let Some(v) = vault.get(&mcp_key(&server.name, var)) {
                        cmd.env(var, v.expose());
                    }
                }
                let mut child = cmd.spawn().map_err(|e| Error::Mcp(format!("{} : lancement impossible ({e})", server.name)))?;
                let stdin = child.stdin.take().ok_or_else(|| Error::Mcp("stdin".into()))?;
                let stdout = BufReader::new(child.stdout.take().ok_or_else(|| Error::Mcp("stdout".into()))?).lines();
                Link::Stdio { _child: child, stdin, stdout }
            }
            McpTransport::Http { url, headers } => {
                let http = reqwest::Client::builder().timeout(TIMEOUT).build().map_err(|e| Error::Mcp(e.to_string()))?;
                let headers = headers.iter().filter_map(|h| vault.get(&mcp_key(&server.name, h)).map(|v| (h.clone(), v.expose().to_string()))).collect();
                Link::Http { http, url: url.clone(), headers, session: None }
            }
        };
        let c = Self { server: server.clone(), link: Mutex::new(link), ids: AtomicU64::new(0) };
        c.request("initialize", json!({"protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": {"name": "akastan", "version": env!("CARGO_PKG_VERSION")}})).await?;
        c.notify("notifications/initialized").await?;
        Ok(c)
    }

    pub async fn list_tools(&self) -> Result<Vec<RemoteTool>> {
        let r = self.request("tools/list", json!({})).await?;
        Ok(r["tools"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|t| RemoteTool {
                        name: t["name"].as_str().unwrap_or_default().into(),
                        description: t["description"].as_str().unwrap_or_default().chars().take(500).collect(),
                        schema: if t["inputSchema"].is_object() { t["inputSchema"].clone() } else { json!({"type": "object"}) },
                    })
                    .filter(|t| !t.name.is_empty())
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Appelle un outil ; renvoie le texte des contenus (borné).
    pub async fn call(&self, tool: &str, args: Value) -> Result<String> {
        let r = self.request("tools/call", json!({"name": tool, "arguments": args})).await?;
        let text: String = r["content"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_else(|| r.to_string());
        let text: String = text.chars().take(12_000).collect();
        if r["isError"].as_bool() == Some(true) {
            return Err(Error::Mcp(text));
        }
        Ok(text)
    }

    async fn notify(&self, method: &str) -> Result<()> {
        let msg = json!({"jsonrpc": "2.0", "method": method});
        let mut link = self.link.lock().await;
        match &mut *link {
            Link::Stdio { stdin, .. } => write_line(stdin, &msg).await,
            Link::Http { http, url, headers, session } => {
                let mut req = http.post(url.as_str()).header("Accept", "application/json, text/event-stream").json(&msg);
                for (k, v) in headers.iter() {
                    req = req.header(k.as_str(), v.as_str());
                }
                if let Some(s) = session {
                    req = req.header("Mcp-Session-Id", s.as_str());
                }
                req.send().await.map_err(|e| Error::Mcp(e.without_url().to_string()))?;
                Ok(())
            }
        }
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.ids.fetch_add(1, Ordering::Relaxed) + 1;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut link = self.link.lock().await;
        let reply = match &mut *link {
            Link::Stdio { stdin, stdout, .. } => {
                write_line(stdin, &msg).await?;
                tokio::time::timeout(TIMEOUT, async {
                    loop {
                        let line = stdout.next_line().await.map_err(|e| Error::Mcp(e.to_string()))?.ok_or_else(|| Error::Mcp("serveur arrêté".into()))?;
                        if let Ok(v) = serde_json::from_str::<Value>(&line)
                            && v["id"] == json!(id) {
                                return Ok::<Value, Error>(v);
                            }
                    }
                })
                .await
                .map_err(|_| Error::Mcp("délai dépassé".into()))??
            }
            Link::Http { http, url, headers, session } => {
                let mut req = http.post(url.as_str()).header("Accept", "application/json, text/event-stream").json(&msg);
                for (k, v) in headers.iter() {
                    req = req.header(k.as_str(), v.as_str());
                }
                if let Some(s) = session.as_ref() {
                    req = req.header("Mcp-Session-Id", s.as_str());
                }
                let resp = req.send().await.map_err(|e| Error::Mcp(e.without_url().to_string()))?;
                if let Some(s) = resp.headers().get("mcp-session-id").and_then(|h| h.to_str().ok()) {
                    *session = Some(s.to_string());
                }
                if !resp.status().is_success() {
                    return Err(Error::Mcp(format!("HTTP {}", resp.status())));
                }
                let sse = resp.headers().get("content-type").and_then(|h| h.to_str().ok()).is_some_and(|c| c.contains("event-stream"));
                let body = resp.text().await.map_err(|e| Error::Mcp(e.to_string()))?;
                if sse {
                    body.lines()
                        .filter_map(|l| l.strip_prefix("data:"))
                        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
                        .find(|v| v["id"] == json!(id))
                        .ok_or_else(|| Error::Mcp("réponse absente".into()))?
                } else {
                    serde_json::from_str(&body).map_err(|e| Error::Mcp(e.to_string()))?
                }
            }
        };
        if let Some(err) = reply.get("error") {
            return Err(Error::Mcp(err["message"].as_str().unwrap_or("erreur").chars().take(300).collect()));
        }
        Ok(reply["result"].clone())
    }
}

async fn write_line(stdin: &mut ChildStdin, v: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(v).map_err(|e| Error::Mcp(e.to_string()))?;
    line.push(b'\n');
    stdin.write_all(&line).await.map_err(|e| Error::Mcp(e.to_string()))?;
    stdin.flush().await.map_err(|e| Error::Mcp(e.to_string()))
}

/// Les serveurs d'une conversation, connectés à la demande.
#[derive(Default)]
pub struct McpHub {
    clients: Mutex<HashMap<String, std::sync::Arc<McpClient>>>,
    /// Dernier échange avec chaque serveur (Alfred Medic) : un serveur jamais joint n'est pas « connecté ».
    status: Mutex<HashMap<String, McpStatus>>,
}

#[derive(Debug, Clone)]
pub struct McpStatus {
    pub ok: bool,
    pub tools: usize,
    pub latency_ms: u32,
    pub error: String,
    pub at: i64,
}

impl McpHub {
    /// Note le résultat d'un échange (connexion, liste des outils, essai).
    pub async fn record(&self, server: &str, r: std::result::Result<usize, String>, latency_ms: u32) {
        let st = match r {
            Ok(tools) => McpStatus { ok: true, tools, latency_ms, error: String::new(), at: chrono::Utc::now().timestamp_millis() },
            Err(error) => McpStatus { ok: false, tools: 0, latency_ms, error, at: chrono::Utc::now().timestamp_millis() },
        };
        self.status.lock().await.insert(server.to_string(), st);
    }

    pub async fn status(&self, server: &str) -> Option<McpStatus> {
        self.status.lock().await.get(server).cloned()
    }

    pub async fn client(&self, server: &McpServer, vault: &Vault) -> Result<std::sync::Arc<McpClient>> {
        let mut c = self.clients.lock().await;
        if let Some(cl) = c.get(&server.name) {
            return Ok(cl.clone());
        }
        let cl = std::sync::Arc::new(McpClient::connect(server, vault).await?);
        c.insert(server.name.clone(), cl.clone());
        Ok(cl)
    }

    /// Arrête tous les serveurs (fin de conversation).
    pub async fn close(&self) {
        self.clients.lock().await.clear();
    }
}
