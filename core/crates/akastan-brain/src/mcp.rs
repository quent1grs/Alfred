//! Client MCP : serveurs ajoutés dans les réglages, en `stdio` (programme lancé par Akastan) ou en HTTP
//! « streamable » (HTTPS). Les valeurs secrètes (variables d'environnement, en-têtes, clé, jetons OAuth) viennent
//! du coffre. Chaque serveur n'est lancé que lorsqu'Alfred en a besoin, puis arrêté à la fin de la conversation.
//!
//! Deux époques du protocole : la v2 (2026-07-28 : sans poignée de main ni session, version et capacités dans
//! `_meta` de chaque requête, en-têtes `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name`, `Mcp-Param-*`) d'abord ;
//! si le serveur ne la connaît pas, l'ancienne (`initialize`, `Mcp-Session-Id`).

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use akastan_core::secrets::{Vault, mcp_key};
use akastan_core::settings::{McpServer, McpTransport};
use base64::Engine as _;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::{Error, Result};

/// Version moderne du protocole.
pub const MODERN: &str = "2026-07-28";
/// Version proposée aux anciens serveurs (`initialize`).
const LEGACY: &str = "2025-11-25";
const TIMEOUT: Duration = Duration::from_secs(60);

/// `_meta` d'une requête v2 : version, capacités, identité du client.
pub fn meta(version: &str) -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": version,
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "akastan", "version": env!("CARGO_PKG_VERSION")},
    })
}

#[derive(Debug, Clone)]
pub struct RemoteTool {
    pub name: String,
    pub description: String,
    pub schema: Value,
    /// Le serveur le déclare en lecture seule (`annotations.readOnlyHint`) : une indication, pas une garantie.
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Era {
    Modern(String),
    Legacy(String),
}

#[allow(clippy::large_enum_variant)] // une seule instance par serveur
enum Link {
    Stdio { _child: Child, stdin: ChildStdin, stdout: Lines<BufReader<ChildStdout>> },
    Http { http: reqwest::Client, url: String, headers: Vec<(String, String)>, session: Option<String> },
    /// API REST (OpenAPI) : pas de JSON-RPC, un appel HTTP par outil.
    Rest { http: reqwest::Client, base: String, ops: HashMap<String, crate::rest::Op>, order: Vec<String>, cred: Option<crate::rest::Cred> },
}

pub struct McpClient {
    pub server: McpServer,
    link: Mutex<Link>,
    ids: AtomicU64,
    era: std::sync::Mutex<Era>,
    /// Paramètres d'outils à recopier en en-têtes (`x-mcp-header`) : outil → (paramètre, en-tête).
    header_params: std::sync::Mutex<HashMap<String, Vec<(String, String)>>>,
}

/// Réponse d'un serveur : résultat, ou erreur JSON-RPC (code, message, données).
enum Reply {
    Ok(Value),
    Rpc(i64, String, Value),
}

/// Valeur d'en-tête : ASCII imprimable tel quel, sinon `=?base64?…?=`.
fn header_value(v: &str) -> String {
    if v.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) && !v.starts_with(' ') && !v.ends_with(' ') {
        v.to_string()
    } else {
        format!("=?base64?{}?=", base64::engine::general_purpose::STANDARD.encode(v.as_bytes()))
    }
}

fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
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
                // service personnel : HTTPS vers Internet seulement (ni la machine du serveur, ni son réseau)
                let http = if akastan_core::settings::is_personal_mcp(&server.name) {
                    let u = url::Url::parse(url).map_err(|_| Error::Mcp(format!("{} : adresse invalide", server.name)))?;
                    crate::guard::check_url(&u).map_err(|e| Error::Mcp(format!("{} : {e}", server.name)))?;
                    crate::guard::client(TIMEOUT)
                } else {
                    reqwest::Client::builder().timeout(TIMEOUT).build()
                }
                .map_err(|e| Error::Mcp(e.to_string()))?;
                let mut hs: Vec<(String, String)> = headers.iter().filter_map(|h| vault.get(&mcp_key(&server.name, h)).map(|v| (h.clone(), v.expose().to_string()))).collect();
                let auth = crate::mcp_auth::header(&server.name, &server.auth, vault).await?;
                // diagnostic : présence et longueur de l'authentification, jamais sa valeur
                tracing::info!(serveur = %server.name, mode = ?server.auth, jointe = auth.is_some(), longueur = auth.as_ref().map_or(0, |h| h.1.len()), "MCP authentification");
                if let Some(h) = auth {
                    hs.retain(|(k, _)| !k.eq_ignore_ascii_case(&h.0));
                    hs.push(h);
                }
                Link::Http { http, url: url.clone(), headers: hs, session: None }
            }
            McpTransport::Rest { spec, base_url, .. } => {
                let guarded = akastan_core::settings::is_personal_mcp(&server.name);
                let named = |e: Error| Error::Mcp(format!("{} : {}", server.name, e.to_string().trim_start_matches("MCP : ")));
                let doc = crate::rest::fetch(spec, guarded).await.map_err(named)?;
                let api = crate::rest::parse(&doc, spec, base_url).map_err(named)?;
                crate::rest::checked(&api.base, guarded).map_err(named)?;
                let cred = crate::mcp_auth::rest_cred(&server.name, &server.auth, vault).await?;
                tracing::info!(serveur = %server.name, operations = api.ops.len(), ecartees = api.dropped, jointe = cred.is_some(), "API REST");
                let order = api.ops.iter().map(|o| o.name.clone()).collect();
                Link::Rest { http: crate::rest::http(guarded)?, base: api.base.clone(), ops: crate::rest::index(&api), order, cred }
            }
        };
        let rest = matches!(link, Link::Rest { .. });
        let c = Self { server: server.clone(), link: Mutex::new(link), ids: AtomicU64::new(0), era: std::sync::Mutex::new(Era::Modern(MODERN.into())), header_params: Default::default() };
        if !rest {
            c.negotiate().await?;
        }
        Ok(c)
    }

    /// v2 d'abord (`server/discover`) ; une erreur moderne reconnue reste en v2, tout autre échec passe à l'ancienne.
    async fn negotiate(&self) -> Result<()> {
        match self.raw("server/discover", json!({}), None).await {
            // certains serveurs se présentent en v2 mais n'y honorent pas l'authentification : la liste des
            // outils le dit ; refusée, on repasse à l'ancienne époque
            Ok(Reply::Ok(_)) => match self.raw("tools/list", json!({}), None).await {
                Err(Error::Mcp(m)) if m.contains("HTTP 401") || m.contains("HTTP 403") => {}
                _ => return Ok(()),
            },
            Ok(Reply::Rpc(-32022, _, data)) => {
                let supported: Vec<String> = data["supported"].as_array().or(data["supportedVersions"].as_array()).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
                if let Some(v) = supported.iter().filter(|v| v.as_str() >= "2026-01-01").max() {
                    *self.era.lock().unwrap() = Era::Modern(v.clone());
                    return Ok(());
                }
            }
            Ok(Reply::Rpc(-32020 | -32021, msg, _)) => return Err(Error::Mcp(format!("{} : {msg}", self.server.name))),
            Err(Error::Mcp(m)) if m.contains("HTTP 401") || m.contains("HTTP 403") => {
                return Err(Error::Mcp(format!("{} : authentification refusée (Réglages > Outils MCP)", self.server.name)));
            }
            _ => {}
        }
        // ancienne époque : poignée de main
        *self.era.lock().unwrap() = Era::Legacy(LEGACY.into());
        let r = self.request("initialize", json!({"protocolVersion": LEGACY, "capabilities": {}, "clientInfo": {"name": "akastan", "version": env!("CARGO_PKG_VERSION")}})).await?;
        if let Some(v) = r["protocolVersion"].as_str() {
            *self.era.lock().unwrap() = Era::Legacy(v.to_string());
        }
        self.notify("notifications/initialized").await
    }

    pub async fn list_tools(&self) -> Result<Vec<RemoteTool>> {
        if let Link::Rest { ops, order, .. } = &*self.link.lock().await {
            return Ok(order.iter().filter_map(|n| ops.get(n)).map(|o| RemoteTool { name: o.name.clone(), description: o.description.clone(), schema: o.schema.clone(), read_only: o.read_only }).collect());
        }
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        let mut headers = HashMap::new();
        for _ in 0..10 {
            let r = self.request("tools/list", cursor.as_ref().map_or_else(|| json!({}), |c| json!({"cursor": c}))).await?;
            for t in r["tools"].as_array().into_iter().flatten() {
                let name = t["name"].as_str().unwrap_or_default().to_string();
                if name.is_empty() {
                    continue;
                }
                let schema = if t["inputSchema"].is_object() { t["inputSchema"].clone() } else { json!({"type": "object"}) };
                // paramètres recopiés en en-têtes : une annotation invalide écarte l'outil
                let mut hp = Vec::new();
                let mut valid = true;
                for (p, def) in schema["properties"].as_object().into_iter().flatten() {
                    if let Some(h) = def.get("x-mcp-header") {
                        match h.as_str() {
                            Some(h) if token(h) => hp.push((p.clone(), h.to_string())),
                            _ => valid = false,
                        }
                    }
                }
                if !valid {
                    continue;
                }
                if !hp.is_empty() {
                    headers.insert(name.clone(), hp);
                }
                out.push(RemoteTool { name, description: t["description"].as_str().unwrap_or_default().chars().take(500).collect(), schema, read_only: t["annotations"]["readOnlyHint"].as_bool() == Some(true) });
            }
            cursor = r["nextCursor"].as_str().map(String::from);
            if cursor.is_none() {
                break;
            }
        }
        *self.header_params.lock().unwrap() = headers;
        Ok(out)
    }

    /// Appelle un outil ; renvoie le texte des contenus (borné).
    pub async fn call(&self, tool: &str, args: Value) -> Result<String> {
        let rest = match &*self.link.lock().await {
            Link::Rest { http, base, ops, cred, .. } => Some((http.clone(), base.clone(), ops.get(tool).cloned().ok_or_else(|| Error::Mcp(format!("outil inconnu : {tool}")))?, cred.clone())),
            _ => None,
        };
        if let Some((http, base, op, cred)) = rest {
            return crate::rest::call(&http, &base, &op, &args, cred.as_ref()).await;
        }
        let mut extra = vec![("Mcp-Name".to_string(), header_value(tool))];
        if let Some(hp) = self.header_params.lock().unwrap().get(tool) {
            for (p, h) in hp {
                let v = match &args[p] {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                };
                if let Some(v) = v {
                    extra.push((format!("Mcp-Param-{h}"), header_value(&v)));
                }
            }
        }
        let r = match self.raw("tools/call", json!({"name": tool, "arguments": args}), Some(extra)).await? {
            Reply::Ok(v) => v,
            Reply::Rpc(_, m, _) => return Err(Error::Mcp(m)),
        };
        if r["resultType"].as_str() == Some("input_required") {
            return Err(Error::Mcp("le serveur demande une précision qu'Akastan ne sait pas encore fournir".into()));
        }
        let text: String = r["content"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| if r["structuredContent"].is_null() { r.to_string() } else { r["structuredContent"].to_string() });
        let text: String = text.chars().take(12_000).collect();
        if r["isError"].as_bool() == Some(true) {
            return Err(Error::Mcp(text));
        }
        Ok(text)
    }

    async fn notify(&self, method: &str) -> Result<()> {
        let msg = json!({"jsonrpc": "2.0", "method": method});
        let era = self.era.lock().unwrap().clone();
        let mut link = self.link.lock().await;
        match &mut *link {
            Link::Rest { .. } => Ok(()),
            Link::Stdio { stdin, .. } => write_line(stdin, &msg).await,
            Link::Http { http, url, headers, session } => {
                let mut req = http.post(url.as_str()).header("Accept", "application/json, text/event-stream").json(&msg);
                for (k, v) in headers.iter() {
                    req = req.header(k.as_str(), v.as_str());
                }
                if let Era::Legacy(v) = &era {
                    req = req.header("MCP-Protocol-Version", v.as_str());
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
        match self.raw(method, params, None).await? {
            Reply::Ok(v) => Ok(v),
            Reply::Rpc(_, m, _) => Err(Error::Mcp(m)),
        }
    }

    /// Une requête JSON-RPC, selon l'époque du serveur.
    async fn raw(&self, method: &str, mut params: Value, extra: Option<Vec<(String, String)>>) -> Result<Reply> {
        let id = self.ids.fetch_add(1, Ordering::Relaxed) + 1;
        let era = self.era.lock().unwrap().clone();
        if let Era::Modern(v) = &era
            && let Some(p) = params.as_object_mut()
        {
            p.insert("_meta".into(), meta(v));
        }
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut link = self.link.lock().await;
        let reply = match &mut *link {
            Link::Rest { .. } => return Err(Error::Mcp("API REST : pas de JSON-RPC".into())),
            Link::Stdio { stdin, stdout, .. } => {
                write_line(stdin, &msg).await?;
                // la découverte v2 n'attend pas longtemps : un ancien serveur peut ne rien répondre
                let wait = if method == "server/discover" { Duration::from_secs(10) } else { TIMEOUT };
                tokio::time::timeout(wait, async {
                    loop {
                        let line = stdout.next_line().await.map_err(|e| Error::Mcp(e.to_string()))?.ok_or_else(|| Error::Mcp("serveur arrêté".into()))?;
                        if let Ok(v) = serde_json::from_str::<Value>(&line)
                            && v["id"] == json!(id)
                        {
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
                match &era {
                    Era::Modern(v) => {
                        req = req.header("MCP-Protocol-Version", v.as_str()).header("Mcp-Method", method);
                        for (k, v) in extra.iter().flatten() {
                            req = req.header(k.as_str(), v.as_str());
                        }
                    }
                    Era::Legacy(v) => {
                        if method != "initialize" {
                            req = req.header("MCP-Protocol-Version", v.as_str());
                        }
                        if let Some(s) = session.as_ref() {
                            req = req.header("Mcp-Session-Id", s.as_str());
                        }
                    }
                }
                let resp = req.send().await.map_err(|e| Error::Mcp(e.without_url().to_string()))?;
                if matches!(era, Era::Legacy(_))
                    && let Some(s) = resp.headers().get("mcp-session-id").and_then(|h| h.to_str().ok())
                {
                    *session = Some(s.to_string());
                }
                let status = resp.status();
                let sse = resp.headers().get("content-type").and_then(|h| h.to_str().ok()).is_some_and(|c| c.contains("event-stream"));
                let body = resp.text().await.map_err(|e| Error::Mcp(e.to_string()))?;
                let parsed: Option<Value> = if sse {
                    body.lines().filter_map(|l| l.strip_prefix("data:")).filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok()).find(|v| v["id"] == json!(id))
                } else {
                    serde_json::from_str(&body).ok()
                };
                match parsed {
                    // une erreur JSON-RPC (objet) peut arriver avec un 400 (v2)
                    Some(v) if v["error"].is_object() || status.is_success() => v,
                    // refus d'accès à la manière OAuth ({"error": "invalid_token", "error_description": …})
                    Some(v) if v["error"].is_string() => {
                        let why: String = v["error_description"].as_str().or(v["error"].as_str()).unwrap_or_default().chars().take(200).collect();
                        return Err(Error::Mcp(format!("HTTP {status} : {why}")));
                    }
                    _ => return Err(Error::Mcp(format!("HTTP {status}"))),
                }
            }
        };
        if let Some(err) = reply.get("error") {
            return Ok(Reply::Rpc(err["code"].as_i64().unwrap_or(0), err["message"].as_str().unwrap_or("erreur").chars().take(300).collect(), err["data"].clone()));
        }
        Ok(Reply::Ok(reply["result"].clone()))
    }
}

/// Erreur de liaison (pas de l'outil) : processus arrêté, tuyau cassé, session expirée ou inconnue du serveur
/// (HTTP 404, voir la spécification MCP).
fn broken(msg: &str) -> bool {
    let m = msg.to_lowercase();
    ["serveur arrêté", "session expirée", "http 404", "broken pipe", "connection reset"].iter().any(|k| m.contains(k))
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
    /// Connexions OAuth en cours, par `state` (10 minutes au plus).
    flows: Mutex<HashMap<String, crate::mcp_auth::Flow>>,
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

    pub async fn add_flow(&self, f: crate::mcp_auth::Flow) {
        let mut m = self.flows.lock().await;
        m.retain(|_, f| f.created.elapsed() < Duration::from_secs(600));
        m.insert(f.state.clone(), f);
    }

    /// Reprend la connexion en cours (une seule fois).
    pub async fn take_flow(&self, state: &str) -> Option<crate::mcp_auth::Flow> {
        self.flows.lock().await.remove(state).filter(|f| f.created.elapsed() < Duration::from_secs(600))
    }

    /// Oublie le client d'un serveur (nouvelle authentification).
    pub async fn forget(&self, server: &str) {
        self.clients.lock().await.remove(server);
    }

    pub async fn status(&self, server: &str) -> Option<McpStatus> {
        self.status.lock().await.get(server).cloned()
    }

    /// Client du serveur, connecté au besoin. Le verrou du cache n'est jamais tenu pendant la connexion (lancement
    /// d'un processus, poignée de main HTTP) : un serveur lent ne bloque pas les autres. Deux connexions
    /// simultanées au même serveur : la première insérée gagne, l'autre est abandonnée.
    pub async fn client(&self, server: &McpServer, vault: &Vault) -> Result<std::sync::Arc<McpClient>> {
        if let Some(cl) = self.clients.lock().await.get(&server.name) {
            return Ok(cl.clone());
        }
        let cl = std::sync::Arc::new(McpClient::connect(server, vault).await?);
        Ok(self.clients.lock().await.entry(server.name.clone()).or_insert(cl).clone())
    }

    /// Appel d'un outil ; sur une rupture (processus arrêté, session expirée), le client est retiré du cache pour
    /// que l'appel suivant se reconnecte proprement.
    pub async fn call(&self, server: &McpServer, vault: &Vault, tool: &str, args: Value) -> Result<String> {
        let cl = self.client(server, vault).await?;
        let r = cl.call(tool, args).await;
        if let Err(e) = &r {
            self.evict_if_broken(&server.name, &cl, e).await;
        }
        r
    }

    /// Liste des outils, avec la même éviction sur rupture.
    pub async fn list_tools(&self, server: &McpServer, vault: &Vault) -> Result<Vec<RemoteTool>> {
        let cl = self.client(server, vault).await?;
        let r = cl.list_tools().await;
        if let Err(e) = &r {
            self.evict_if_broken(&server.name, &cl, e).await;
        }
        r
    }

    async fn evict_if_broken(&self, name: &str, cl: &std::sync::Arc<McpClient>, e: &Error) {
        if !broken(&e.to_string()) {
            return;
        }
        let mut c = self.clients.lock().await;
        // seulement ce client-là : une reconnexion déjà faite par un autre appel reste
        if c.get(name).is_some_and(|x| std::sync::Arc::ptr_eq(x, cl)) {
            c.remove(name);
            tracing::info!(serveur = %name, "MCP : liaison rompue, reconnexion au prochain appel");
        }
    }

    /// Arrête tous les serveurs (fin de conversation).
    pub async fn close(&self) {
        self.clients.lock().await.clear();
    }
}

#[cfg(test)]
mod live {
    use super::*;

    #[test]
    fn broken_links_are_told_from_tool_errors() {
        assert!(broken("MCP : serveur arrêté"));
        assert!(broken("HTTP 404 Not Found"));
        assert!(broken("github : session expirée, reconnectez-vous"));
        assert!(!broken("outil inconnu : chercher"));
    }

    #[tokio::test]
    #[ignore]
    async fn talks_to_a_public_server() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let server = McpServer { name: "exa".into(), transport: McpTransport::Http { url: std::env::var("MCP_URL").unwrap_or_else(|_| "https://mcp.exa.ai/mcp".into()), headers: vec![] }, sensitive: false, autonomous_tools: vec![], enabled: true, auth: Default::default() };
        let c = McpClient::connect(&server, &Vault::in_memory()).await.unwrap();
        eprintln!("époque : {:?}", c.era.lock().unwrap());
        let tools = c.list_tools().await.unwrap();
        eprintln!("{} outil(s) : {}", tools.len(), tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", "));
        assert!(!tools.is_empty());
    }
}
