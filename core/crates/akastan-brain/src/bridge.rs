//! Pont MCP interne : les outils d'Akastan exposés au programme `claude`.
//!
//! `claude` lance `akastan mcp-bridge <adresse>` comme serveur MCP stdio ; ce petit processus relaie
//! `tools/list` et `tools/call` vers Akastan par une socket locale (fichier 0600 dans un dossier privé sous
//! Unix, tube nommé sous Windows). Le premier message doit porter un jeton aléatoire propre à la session :
//! aucun autre programme ne peut s'y brancher utilement. Aucun port réseau n'est ouvert.

use std::path::PathBuf;
use std::sync::Arc;

use interprocess::local_socket::tokio::{Stream, prelude::*};
use interprocess::local_socket::{GenericFilePath, GenericNamespaced, ListenerOptions, Name};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::tools::ToolBox;
use crate::{Error, Result};

pub const TOKEN_ENV: &str = "AKASTAN_BRIDGE_TOKEN";

/// Côté Akastan : écoute pendant la durée d'une session `claude`.
pub struct BridgeServer {
    pub address: String,
    pub token: String,
    task: JoinHandle<()>,
    _dir: Option<tempfile::TempDir>,
    /// Arrêt des outils en cours (tour annulé) ; remplacé après chaque arrêt.
    stop: Arc<std::sync::Mutex<CancellationToken>>,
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
        let stop: Arc<std::sync::Mutex<CancellationToken>> = Arc::default();
        let stops = stop.clone();
        let task = tokio::spawn(async move {
            while let Ok(conn) = listener.accept().await {
                let (tools, expected, stops) = (tools.clone(), expected.clone(), stops.clone());
                tokio::spawn(async move {
                    if let Err(e) = serve(conn, tools, &expected, stops).await {
                        tracing::debug!(erreur = %e, "connexion du pont fermée");
                    }
                });
            }
        });
        Ok(Self { address, token, task, _dir: dir, stop })
    }

    /// Tour annulé (Monsieur a repris la parole) : les outils en cours s'arrêtent sur-le-champ et rendent une erreur
    /// à `claude` (19/12, 12:44 : une recherche Gmail continuait 34 s après le tour et bloquait la suivante). Les
    /// demandes suivantes ne sont pas touchées.
    pub fn cancel_running(&self) {
        let mut s = self.stop.lock().unwrap_or_else(|e| e.into_inner());
        s.cancel();
        *s = CancellationToken::new();
    }
}

async fn serve(conn: Stream, tools: ToolBox, expected: &str, stops: Arc<std::sync::Mutex<CancellationToken>>) -> std::io::Result<()> {
    let (rx, tx) = tokio::io::split(conn);
    let mut lines = BufReader::new(rx).lines();
    let Some(first) = lines.next_line().await? else { return Ok(()) };
    let ok = serde_json::from_str::<Value>(&first).ok().and_then(|v| v["token"].as_str().map(|t| same(t, expected))).unwrap_or(false);
    if !ok {
        tracing::warn!("pont MCP : jeton refusé");
        return Ok(());
    }
    // lectures en même temps (`claude` lance ensemble les outils marqués `readOnlyHint`) ; tout le reste passe un par
    // un, dans l'ordre d'arrivée (verrou équitable) ; chaque réponse part dès qu'elle est prête, avec son numéro
    let tx = std::sync::Arc::new(tokio::sync::Mutex::new(tx));
    let writes = std::sync::Arc::new(tokio::sync::Mutex::new(()));
    let mut running = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
        let (tools, tx, writes) = (tools.clone(), tx.clone(), writes.clone());
        let stop = stops.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let name = req["name"].as_str().unwrap_or_default().to_string();
        // pris ici, avant la tâche : l'ordre des écritures est celui des demandes
        let turn = match req["method"].as_str() {
            Some("call") if !tools.is_read_only_call(&name, &req["args"]) => Some(writes.lock_owned().await),
            _ => None,
        };
        running.spawn(async move {
            let result = match req["method"].as_str() {
                Some("list") => json!(tools.specs().into_iter().map(|t| {
                    let ro = tools.is_read_only(&t.name);
                    json!({"name": t.name, "description": t.description, "inputSchema": t.parameters, "annotations": {"readOnlyHint": ro}})
                }).collect::<Vec<_>>()),
                // tour annulé : l'outil est abandonné (sa connexion, son verrou lâchés), `claude` reçoit une erreur
                Some("call") => tokio::select! {
                    r = tools.call(&name, req["args"].clone()) => r,
                    _ = stop.cancelled() => json!({"erreur": "outil arrêté : Monsieur a repris la parole"}),
                },
                _ => json!({"erreur": "méthode inconnue"}),
            };
            drop(turn);
            let mut out = serde_json::to_vec(&json!({"id": req["id"], "result": result})).unwrap_or_default();
            out.push(b'\n');
            let _ = tx.lock().await.write_all(&out).await;
        });
        while running.try_join_next().is_some() {}
    }
    while running.join_next().await.is_some() {}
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
    let stdout = std::sync::Arc::new(tokio::sync::Mutex::new(tokio::io::stdout()));
    // demandes relayées en attente de leur réponse : numéro interne → (identifiant JSON-RPC, méthode) ; plusieurs
    // à la fois, les réponses dans l'ordre où Akastan les rend
    let pending: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u64, (Value, bool)>>> = Default::default();
    let replies = {
        let (pending, stdout) = (pending.clone(), stdout.clone());
        tokio::spawn(async move {
            while let Ok(Some(reply)) = upstream.next_line().await {
                let r: Value = serde_json::from_str(&reply).unwrap_or(json!({}));
                let Some((id, list)) = r["id"].as_u64().and_then(|n| pending.lock().unwrap().remove(&n)) else { continue };
                let result = if list {
                    json!({"tools": r["result"]})
                } else {
                    let text = match &r["result"] {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    json!({"content": [{"type": "text", "text": text}], "isError": r["result"].get("erreur").is_some()})
                };
                if write_rpc(&stdout, id, result).await.is_err() {
                    return;
                }
            }
        })
    };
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
                let Some(id) = id else { continue };
                next += 1;
                let req = if method == "tools/list" {
                    json!({"id": next, "method": "list"})
                } else {
                    json!({"id": next, "method": "call", "name": msg["params"]["name"], "args": msg["params"]["arguments"]})
                };
                pending.lock().unwrap().insert(next, (id, method == "tools/list"));
                tx.write_all(format!("{req}\n").as_bytes()).await.map_err(|e| Error::Bridge(e.to_string()))?;
                continue;
            }
            _ => None, // notifications : pas de réponse
        };
        if let (Some(id), Some(result)) = (id, result) {
            write_rpc(&stdout, id, result).await.map_err(|e| Error::Bridge(e.to_string()))?;
        }
    }
    replies.abort();
    Ok(())
}

async fn write_rpc(stdout: &tokio::sync::Mutex<tokio::io::Stdout>, id: Value, result: Value) -> std::io::Result<()> {
    let mut out = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": id, "result": result})).unwrap_or_default();
    out.push(b'\n');
    let mut o = stdout.lock().await;
    o.write_all(&out).await?;
    o.flush().await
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

    /// Deux lectures de 150 ms demandées ensemble : deux réponses en ~150 ms ; la liste déclare `readOnlyHint`.
    #[tokio::test]
    async fn cancelled_turn_stops_running_tools() {
        let tb = ToolBox::new(vec![Tool::new("gmail", "", json!({"type": "object"}), |_, _| async {
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            json!({"ok": true})
        })
        .read_only()]);
        let server = BridgeServer::start(tb).unwrap();
        let conn = Stream::connect(name_of(&server.address).unwrap()).await.unwrap();
        let (rx, mut tx) = tokio::io::split(conn);
        let mut lines = BufReader::new(rx).lines();
        tx.write_all(format!("{}\n{}\n", json!({"token": server.token}), json!({"id": 1, "method": "call", "name": "gmail", "args": {}})).as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let t = std::time::Instant::now();
        server.cancel_running();
        let r: Value = serde_json::from_str(&tokio::time::timeout(std::time::Duration::from_secs(1), lines.next_line()).await.expect("outil arrêté").unwrap().unwrap()).unwrap();
        assert_eq!(r["id"], 1);
        assert!(r["result"]["erreur"].is_string() && t.elapsed() < std::time::Duration::from_millis(200));
    }

    /// Par la passerelle : un outil rangé s'arrête aussi net quand Monsieur reprend la parole ; deux lectures
    /// rangées partent ensemble.
    #[tokio::test]
    async fn gateway_calls_stop_and_read_together() {
        let slow = |n: &str, ms: u64| Tool::new(n, "", json!({"type": "object"}), move |_, _| async move {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            json!({"ok": true})
        })
        .read_only();
        let tb = ToolBox::new(vec![slow("rare_long", 20_000), slow("rare_a", 150), slow("rare_b", 150)]).with_gateway(|n| n.starts_with("rare_").then_some("rares"), &[("rares", "x")]);
        let server = BridgeServer::start(tb).unwrap();
        let conn = Stream::connect(name_of(&server.address).unwrap()).await.unwrap();
        let (rx, mut tx) = tokio::io::split(conn);
        let mut lines = BufReader::new(rx).lines();
        let via = |id: u32, n: &str| json!({"id": id, "method": "call", "name": crate::tools::CALL_TOOL, "args": {"nom": n}});
        tx.write_all(format!("{}\n{}\n", json!({"token": server.token}), via(1, "rare_long")).as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let t = std::time::Instant::now();
        server.cancel_running();
        let r: Value = serde_json::from_str(&tokio::time::timeout(std::time::Duration::from_secs(1), lines.next_line()).await.expect("outil arrêté").unwrap().unwrap()).unwrap();
        assert!(r["result"]["erreur"].is_string() && t.elapsed() < std::time::Duration::from_millis(200));
        let t = std::time::Instant::now();
        tx.write_all(format!("{}\n{}\n", via(2, "rare_a"), via(3, "rare_b")).as_bytes()).await.unwrap();
        for _ in 0..2 {
            lines.next_line().await.unwrap().unwrap();
        }
        assert!(t.elapsed() < std::time::Duration::from_millis(260), "lectures rangées en parallèle : {:?}", t.elapsed());
    }

    #[tokio::test]
    async fn reads_are_served_together() {
        let slow = |n: &str| Tool::new(n, "", json!({"type": "object"}), |_, _| async {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            json!({"ok": true})
        });
        let tb = ToolBox::new(vec![slow("agenda").read_only(), slow("meteo").read_only(), slow("ecrire")]);
        let server = BridgeServer::start(tb).unwrap();
        let conn = Stream::connect(name_of(&server.address).unwrap()).await.unwrap();
        let (rx, mut tx) = tokio::io::split(conn);
        let mut lines = BufReader::new(rx).lines();
        tx.write_all(format!("{}\n{}\n", json!({"token": server.token}), json!({"id": 1, "method": "list"})).as_bytes()).await.unwrap();
        let list: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let hint = |n: &str| list["result"].as_array().unwrap().iter().find(|t| t["name"] == n).unwrap()["annotations"]["readOnlyHint"].clone();
        assert_eq!((hint("agenda"), hint("ecrire")), (json!(true), json!(false)));

        let t = std::time::Instant::now();
        let calls = format!("{}\n{}\n", json!({"id": 2, "method": "call", "name": "agenda", "args": {}}), json!({"id": 3, "method": "call", "name": "meteo", "args": {}}));
        tx.write_all(calls.as_bytes()).await.unwrap();
        let mut ids = vec![];
        for _ in 0..2 {
            let r: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            ids.push(r["id"].as_u64().unwrap());
        }
        ids.sort();
        assert_eq!(ids, [2, 3]);
        assert!(t.elapsed() < std::time::Duration::from_millis(260), "en parallèle : {:?}", t.elapsed());
    }
}
