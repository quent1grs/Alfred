//! Pont MCP interne : les outils d'Akastan exposés au programme `claude`.
//!
//! `claude` lance `akastan mcp-bridge <adresse>` comme serveur MCP stdio ; ce petit processus relaie
//! `tools/list` et `tools/call` vers Akastan par une socket locale (fichier 0600 dans un dossier privé sous
//! Unix, tube nommé sous Windows). Le premier message doit porter un jeton aléatoire propre à la session :
//! aucun autre programme ne peut s'y brancher utilement. Aucun port réseau n'est ouvert.

use std::path::PathBuf;

use interprocess::local_socket::tokio::{Stream, prelude::*};
use interprocess::local_socket::{GenericFilePath, GenericNamespaced, ListenerOptions, Name};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::task::JoinHandle;

use crate::tools::ToolBox;
use crate::{Error, Result};

pub const TOKEN_ENV: &str = "AKASTAN_BRIDGE_TOKEN";

/// Côté Akastan : écoute pendant la durée d'une session `claude`.
pub struct BridgeServer {
    pub address: String,
    pub token: String,
    task: JoinHandle<()>,
    _dir: Option<tempfile::TempDir>,
}

impl Drop for BridgeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn name_of(address: &str) -> std::io::Result<Name<'_>> {
    if cfg!(windows) { address.to_ns_name::<GenericNamespaced>() } else { address.to_fs_name::<GenericFilePath>() }
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("aléa du système");
    hex::encode(b)
}

/// Comparaison en temps constant.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl BridgeServer {
    pub fn start(tools: ToolBox) -> Result<Self> {
        let token = random_hex(32);
        let (address, dir) = if cfg!(windows) {
            (format!("akastan-{}", random_hex(12)), None)
        } else {
            let dir = tempfile::Builder::new().prefix("akastan-").tempdir().map_err(|e| Error::Bridge(e.to_string()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).map_err(|e| Error::Bridge(e.to_string()))?;
            }
            (dir.path().join("bridge.sock").to_string_lossy().into_owned(), Some(dir))
        };
        let listener = ListenerOptions::new()
            .name(name_of(&address).map_err(|e| Error::Bridge(e.to_string()))?)
            .create_tokio()
            .map_err(|e| Error::Bridge(e.to_string()))?;
        let expected = token.clone();
        let task = tokio::spawn(async move {
            while let Ok(conn) = listener.accept().await {
                let (tools, expected) = (tools.clone(), expected.clone());
                tokio::spawn(async move {
                    if let Err(e) = serve(conn, tools, &expected).await {
                        tracing::debug!(erreur = %e, "connexion du pont fermée");
                    }
                });
            }
        });
        Ok(Self { address, token, task, _dir: dir })
    }
}

async fn serve(conn: Stream, tools: ToolBox, expected: &str) -> std::io::Result<()> {
    let (rx, mut tx) = tokio::io::split(conn);
    let mut lines = BufReader::new(rx).lines();
    let Some(first) = lines.next_line().await? else { return Ok(()) };
    let ok = serde_json::from_str::<Value>(&first).ok().and_then(|v| v["token"].as_str().map(|t| same(t, expected))).unwrap_or(false);
    if !ok {
        tracing::warn!("pont MCP : jeton refusé");
        return Ok(());
    }
    while let Some(line) = lines.next_line().await? {
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
        let result = match req["method"].as_str() {
            Some("list") => json!(tools.specs().into_iter().map(|t| json!({"name": t.name, "description": t.description, "inputSchema": t.parameters})).collect::<Vec<_>>()),
            Some("call") => tools.call(req["name"].as_str().unwrap_or_default(), req["args"].clone()).await,
            _ => json!({"erreur": "méthode inconnue"}),
        };
        let mut out = serde_json::to_vec(&json!({"id": req["id"], "result": result}))?;
        out.push(b'\n');
        tx.write_all(&out).await?;
    }
    Ok(())
}

/// Côté `claude` : `akastan mcp-bridge <adresse>`, serveur MCP stdio minimal qui relaie vers Akastan.
pub async fn run_bridge_process(address: String) -> Result<()> {
    let token = std::env::var(TOKEN_ENV).map_err(|_| Error::Bridge("jeton absent".into()))?;
    let conn = Stream::connect(name_of(&address).map_err(|e| Error::Bridge(e.to_string()))?).await.map_err(|e| Error::Bridge(e.to_string()))?;
    let (rx, mut tx) = tokio::io::split(conn);
    let mut upstream = BufReader::new(rx).lines();
    tx.write_all(format!("{}\n", json!({"token": token})).as_bytes()).await.map_err(|e| Error::Bridge(e.to_string()))?;

    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    let mut next = 0u64;
    while let Some(line) = stdin.next_line().await.map_err(|e| Error::Bridge(e.to_string()))? {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or_default();
        let result = match method {
            "initialize" => Some(json!({
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "akastan", "version": env!("CARGO_PKG_VERSION")}
            })),
            "ping" => Some(json!({})),
            "tools/list" | "tools/call" => {
                next += 1;
                let req = if method == "tools/list" {
                    json!({"id": next, "method": "list"})
                } else {
                    json!({"id": next, "method": "call", "name": msg["params"]["name"], "args": msg["params"]["arguments"]})
                };
                tx.write_all(format!("{req}\n").as_bytes()).await.map_err(|e| Error::Bridge(e.to_string()))?;
                let reply = upstream.next_line().await.map_err(|e| Error::Bridge(e.to_string()))?.unwrap_or_default();
                let r: Value = serde_json::from_str(&reply).unwrap_or(json!({}));
                Some(if method == "tools/list" {
                    json!({"tools": r["result"]})
                } else {
                    let text = match &r["result"] {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    json!({"content": [{"type": "text", "text": text}], "isError": r["result"].get("erreur").is_some()})
                })
            }
            _ => None, // notifications : pas de réponse
        };
        if let (Some(id), Some(result)) = (id, result) {
            let mut out = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": id, "result": result})).unwrap_or_default();
            out.push(b'\n');
            stdout.write_all(&out).await.map_err(|e| Error::Bridge(e.to_string()))?;
            stdout.flush().await.map_err(|e| Error::Bridge(e.to_string()))?;
        }
    }
    Ok(())
}

/// Chemin de l'exécutable d'Akastan, pour que `claude` lance le pont.
pub fn current_exe() -> Result<PathBuf> {
    std::env::current_exe().map_err(|e| Error::Bridge(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Tool;

    #[tokio::test]
    async fn rejects_wrong_token_and_serves_right_one() {
        let tb = ToolBox::new(vec![Tool::new("ping", "test", json!({"type": "object"}), |_, _| async { json!({"pong": true}) })]);
        let server = BridgeServer::start(tb).unwrap();
        // mauvais jeton : la connexion est fermée sans réponse
        let bad = Stream::connect(name_of(&server.address).unwrap()).await.unwrap();
        let (rx, mut tx) = tokio::io::split(bad);
        tx.write_all(b"{\"token\":\"faux\"}\n{\"id\":1,\"method\":\"list\"}\n").await.unwrap();
        assert!(BufReader::new(rx).lines().next_line().await.unwrap().is_none());
        // bon jeton
        let good = Stream::connect(name_of(&server.address).unwrap()).await.unwrap();
        let (rx, mut tx) = tokio::io::split(good);
        tx.write_all(format!("{}\n{}\n", json!({"token": server.token}), json!({"id": 1, "method": "call", "name": "ping", "args": {}})).as_bytes()).await.unwrap();
        let line = BufReader::new(rx).lines().next_line().await.unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["result"]["pong"], true);
    }
}
