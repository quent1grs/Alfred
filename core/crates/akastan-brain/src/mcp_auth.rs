//! Authentification des serveurs MCP distants, détectée à partir de la seule adresse :
//!
//! - le serveur répond sans rien demander : aucune authentification ;
//! - il répond 401 et annonce ses métadonnées de ressource protégée (RFC 9728) : OAuth 2.1 — inscription du client
//!   (RFC 7591, `application_type: native`), autorisation dans le navigateur avec PKCE S256 et retour sur la boucle
//!   locale de l'appareil, paramètre `resource` (RFC 8707), vérification de l'émetteur (RFC 9207) ; jetons dans le
//!   coffre, renouvelés seuls ;
//! - il répond 401 sans OAuth : une clé, essayée en `Authorization: Bearer`, puis `x-api-key`, puis brute.
//!
//! Toutes les adresses d'autorisation doivent être en HTTPS (sauf la machine elle-même).

use std::time::Duration;

use akastan_core::secrets::Vault;
use akastan_core::settings::McpAuth;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Error, Result};

const TIMEOUT: Duration = Duration::from_secs(20);

fn err(m: impl Into<String>) -> Error {
    Error::Mcp(m.into())
}

/// `guarded` : service personnel d'un membre, garde anti-SSRF (voir [`crate::guard`]).
fn http(guarded: bool) -> Result<reqwest::Client> {
    if guarded {
        return crate::guard::client(TIMEOUT).map_err(|e| err(e.to_string()));
    }
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(3))
        .user_agent(concat!("Akastan/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| err(e.to_string()))
}

/// HTTPS, ou la machine elle-même.
fn safe_url(u: &str, guarded: bool) -> Result<url::Url> {
    let url = url::Url::parse(u.trim()).map_err(|_| err(format!("adresse invalide : {u}")))?;
    if guarded {
        crate::guard::check_url(&url).map_err(err)?;
    }
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]" | "::1"));
    if url.scheme() == "https" || (url.scheme() == "http" && local) {
        if !url.username().is_empty() || url.password().is_some() {
            return Err(err("pas d'identifiants dans l'adresse"));
        }
        Ok(url)
    } else {
        Err(err(format!("HTTPS obligatoire : {u}")))
    }
}

/// Nom de secret de la clé et des jetons d'un serveur.
pub fn key_name(server: &str) -> String {
    akastan_core::secrets::mcp_key(server, "__key")
}
pub fn oauth_name(server: &str) -> String {
    akastan_core::secrets::mcp_key(server, "__oauth")
}

/// Une requête MCP minimale (compatible avec les deux époques du protocole), pour voir si le serveur ouvre.
async fn knock(http: &reqwest::Client, url: &str, header: Option<(&str, &str)>) -> Result<reqwest::Response> {
    let mut req = http
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", crate::mcp::MODERN)
        .header("Mcp-Method", "server/discover")
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": crate::mcp::meta(crate::mcp::MODERN)}}));
    if let Some((k, v)) = header {
        req = req.header(k, v);
    }
    req.send().await.map_err(|e| err(e.without_url().to_string()))
}

/// Frappe à la porte avec la version moderne ; un serveur qui ne la comprend pas (erreur autre qu'un refus
/// d'accès : 400, 404, 502…) est interrogé à l'ancienne (`initialize`), pour juger de l'authentification.
async fn probe(http: &reqwest::Client, url: &str, header: Option<(&str, &str)>) -> Result<reqwest::Response> {
    let r = knock(http, url, header).await?;
    let s = r.status().as_u16();
    if s < 400 || s == 401 || s == 403 {
        return Ok(r);
    }
    legacy(http, url, header).await
}

/// Poignée de main à l'ancienne (`initialize`), que tous les serveurs comprennent.
async fn legacy(http: &reqwest::Client, url: &str, header: Option<(&str, &str)>) -> Result<reqwest::Response> {
    let mut req = http
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "akastan", "version": env!("CARGO_PKG_VERSION")}}}));
    if let Some((k, v)) = header {
        req = req.header(k, v);
    }
    req.send().await.map_err(|e| err(e.without_url().to_string()))
}

/// Liste des outils (version moderne) : certains serveurs se présentent sans clé mais la réclament ici.
async fn tools_probe(http: &reqwest::Client, url: &str, header: Option<(&str, &str)>) -> Result<reqwest::Response> {
    let mut req = http
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", crate::mcp::MODERN)
        .header("Mcp-Method", "tools/list")
        .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"_meta": crate::mcp::meta(crate::mcp::MODERN)}}));
    if let Some((k, v)) = header {
        req = req.header(k, v);
    }
    req.send().await.map_err(|e| err(e.without_url().to_string()))
}

fn param<'a>(www: &'a str, name: &str) -> Option<&'a str> {
    let i = www.find(&format!("{name}=\""))? + name.len() + 2;
    let rest = &www[i..];
    Some(&rest[..rest.find('"')?])
}

/// Métadonnées de ressource protégée : celles du 401, sinon les adresses connues.
async fn resource_metadata(http: &reqwest::Client, url: &url::Url, www: &str, guarded: bool) -> Option<Value> {
    let mut candidates = Vec::new();
    if let Some(m) = param(www, "resource_metadata") {
        candidates.push(m.to_string());
    }
    let origin = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/');
    if !path.is_empty() {
        candidates.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
    }
    candidates.push(format!("{origin}/.well-known/oauth-protected-resource"));
    for c in candidates {
        if safe_url(&c, guarded).is_err() {
            continue;
        }
        if let Ok(r) = http.get(&c).header("Accept", "application/json").send().await
            && r.status().is_success()
            && let Ok(v) = r.json::<Value>().await
            && v["authorization_servers"].as_array().is_some_and(|a| !a.is_empty())
        {
            return Some(v);
        }
    }
    None
}

/// Résultat de la détection.
#[derive(Debug, Clone, PartialEq)]
pub enum Detected {
    None,
    Key,
    Oauth,
}

/// Ce que demande le serveur, d'après sa seule adresse.
pub async fn detect(url: &str, guarded: bool) -> Result<(Detected, String)> {
    let u = safe_url(url, guarded)?;
    let http = http(guarded)?;
    let mut r = probe(&http, u.as_str(), None).await?;
    let mut status = r.status().as_u16();
    if status < 400 {
        // présentation libre : la liste des outils dit si une clé est exigée
        let t = tools_probe(&http, u.as_str(), None).await?;
        if matches!(t.status().as_u16(), 401 | 403) {
            status = t.status().as_u16();
            r = t;
        }
    }
    if status != 401 && status != 403 {
        return Ok((Detected::None, "le serveur répond sans authentification".into()));
    }
    let www = r.headers().get("www-authenticate").and_then(|h| h.to_str().ok()).unwrap_or_default().to_string();
    if resource_metadata(&http, &u, &www, guarded).await.is_some() {
        return Ok((Detected::Oauth, "connexion par votre compte (OAuth)".into()));
    }
    Ok((Detected::Key, "clé d'accès demandée".into()))
}

/// Essaie la clé dans les en-têtes habituels ; rend celui que le serveur accepte.
pub async fn try_key(url: &str, key: &str, guarded: bool) -> Result<McpAuth> {
    let u = safe_url(url, guarded)?;
    let http = http(guarded)?;
    let key = key.trim();
    if key.is_empty() || key.chars().any(|c| c.is_control()) {
        return Err(err("clé vide ou invalide"));
    }
    for (header, prefix) in [("Authorization", "Bearer "), ("x-api-key", ""), ("Authorization", "")] {
        let v = format!("{prefix}{key}");
        let h = Some((header, v.as_str()));
        // acceptée si le serveur l'admet à l'ancienne, ou en moderne jusqu'à la liste des outils
        let old_ok = legacy(&http, u.as_str(), h).await?.status().as_u16() < 400;
        let new_ok = !old_ok && knock(&http, u.as_str(), h).await?.status().as_u16() < 400 && tools_probe(&http, u.as_str(), h).await?.status().as_u16() < 400;
        if old_ok || new_ok {
            return Ok(McpAuth::Key { header: header.into(), prefix: prefix.into() });
        }
    }
    Err(err("le serveur refuse cette clé"))
}

/// Une connexion OAuth en cours (entre l'ouverture du navigateur et le retour).
#[derive(Debug, Clone)]
pub struct Flow {
    pub server: String,
    pub state: String,
    verifier: String,
    redirect: String,
    client_id: String,
    client_secret: Option<String>,
    token_endpoint: String,
    issuer: String,
    iss_required: bool,
    resource: String,
    scope: String,
    pub created: std::time::Instant,
}

/// Jetons OAuth d'un serveur (gardés dans le coffre, en JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Échéance (secondes Unix).
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Option<String>,
    pub token_endpoint: String,
    pub issuer: String,
    pub resource: String,
    #[serde(default)]
    pub scope: String,
}

fn random(n: usize) -> Result<String> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|e| err(e.to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

fn challenge(verifier: &str) -> String {
    use sha2::Digest;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
}

/// Adresse canonique de la ressource (RFC 8707) : sans fragment ni barre finale.
fn canonical(u: &url::Url) -> String {
    let mut c = u.clone();
    c.set_fragment(None);
    c.set_query(None);
    c.as_str().trim_end_matches('/').to_string()
}

/// Métadonnées du serveur d'autorisation (RFC 8414, puis OpenID).
async fn as_metadata(http: &reqwest::Client, issuer: &str, guarded: bool) -> Result<Value> {
    let iu = safe_url(issuer, guarded)?;
    let origin = iu.origin().ascii_serialization();
    let path = iu.path().trim_end_matches('/');
    let mut c = vec![format!("{origin}/.well-known/oauth-authorization-server{path}"), format!("{origin}/.well-known/openid-configuration{path}")];
    if !path.is_empty() {
        c.push(format!("{origin}{path}/.well-known/openid-configuration"));
    }
    for u in c {
        if let Ok(r) = http.get(&u).header("Accept", "application/json").send().await
            && r.status().is_success()
            && let Ok(v) = r.json::<Value>().await
            && v["authorization_endpoint"].is_string()
            && v["token_endpoint"].is_string()
        {
            return Ok(v);
        }
    }
    Err(err("serveur d'autorisation introuvable"))
}

/// Prépare la connexion : découverte, inscription du client, adresse à ouvrir dans le navigateur.
pub async fn start(server: &str, url: &str, port: u16) -> Result<(Flow, String)> {
    let guarded = akastan_core::settings::is_personal_mcp(server);
    let u = safe_url(url, guarded)?;
    let http = http(guarded)?;
    let r = knock(&http, u.as_str(), None).await?;
    let www = r.headers().get("www-authenticate").and_then(|h| h.to_str().ok()).unwrap_or_default().to_string();
    let prm = resource_metadata(&http, &u, &www, guarded).await.ok_or_else(|| err("ce serveur n'annonce pas de connexion OAuth"))?;
    let issuer = prm["authorization_servers"][0].as_str().ok_or_else(|| err("serveur d'autorisation absent"))?.to_string();
    let meta = as_metadata(&http, &issuer, guarded).await?;
    let auth_ep = meta["authorization_endpoint"].as_str().unwrap_or_default().to_string();
    let token_ep = meta["token_endpoint"].as_str().unwrap_or_default().to_string();
    safe_url(&auth_ep, guarded)?;
    safe_url(&token_ep, guarded)?;
    if let Some(m) = meta["code_challenge_methods_supported"].as_array()
        && !m.iter().any(|x| x == "S256")
    {
        return Err(err("le serveur d'autorisation ne gère pas PKCE S256"));
    }
    let redirect = format!("http://127.0.0.1:{port}/callback");
    // inscription du client (l'inscription dynamique est encore la seule possible pour une app sans site)
    let reg = meta["registration_endpoint"].as_str().ok_or_else(|| err("ce serveur n'accepte pas l'inscription automatique d'applications"))?;
    safe_url(reg, guarded)?;
    let rr = http
        .post(reg)
        .json(&json!({
            "client_name": "Akastan (Alfred)",
            "redirect_uris": [redirect],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
            "application_type": "native",
        }))
        .send()
        .await
        .map_err(|e| err(e.without_url().to_string()))?;
    if !rr.status().is_success() {
        return Err(err(format!("inscription refusée (HTTP {})", rr.status())));
    }
    let reg: Value = rr.json().await.map_err(|e| err(e.to_string()))?;
    let client_id = reg["client_id"].as_str().ok_or_else(|| err("inscription sans identifiant"))?.to_string();
    let client_secret = reg["client_secret"].as_str().map(String::from);
    let scope = param(&www, "scope").map(String::from).unwrap_or_else(|| prm["scopes_supported"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ")).unwrap_or_default());
    let resource = canonical(&u);
    let verifier = random(48)?;
    let state = random(24)?;
    let mut au = url::Url::parse(&auth_ep).map_err(|_| err("adresse d'autorisation invalide"))?;
    {
        let mut q = au.query_pairs_mut();
        q.append_pair("response_type", "code").append_pair("client_id", &client_id).append_pair("redirect_uri", &redirect).append_pair("code_challenge", &challenge(&verifier)).append_pair("code_challenge_method", "S256").append_pair("state", &state).append_pair("resource", &resource);
        if !scope.is_empty() {
            q.append_pair("scope", &scope);
        }
    }
    let iss_required = meta["authorization_response_iss_parameter_supported"].as_bool() == Some(true);
    let issuer = meta["issuer"].as_str().unwrap_or(&issuer).to_string();
    let flow = Flow { server: server.into(), state, verifier, redirect, client_id, client_secret, token_endpoint: token_ep, issuer, iss_required, resource, scope, created: std::time::Instant::now() };
    Ok((flow, au.to_string()))
}

async fn token_request(form: &[(&str, &str)], endpoint: &str, guarded: bool) -> Result<Value> {
    let r = http(guarded)?.post(endpoint).header("Accept", "application/json").form(form).send().await.map_err(|e| err(e.without_url().to_string()))?;
    let ok = r.status().is_success();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if !ok || !v["access_token"].is_string() {
        return Err(err(format!("jeton refusé : {}", v["error_description"].as_str().or(v["error"].as_str()).unwrap_or("réponse invalide"))));
    }
    Ok(v)
}

fn expires(v: &Value) -> Option<i64> {
    v["expires_in"].as_i64().map(|s| chrono::Utc::now().timestamp() + s)
}

/// Retour du navigateur : vérifie l'émetteur, échange le code contre les jetons.
pub async fn finish(flow: &Flow, code: &str, iss: Option<&str>) -> Result<Tokens> {
    match iss {
        Some(i) if !flow.issuer.is_empty() && i != flow.issuer => return Err(err("émetteur inattendu : connexion refusée")),
        None if flow.iss_required => return Err(err("émetteur absent : connexion refusée")),
        _ => {}
    }
    let mut form = vec![("grant_type", "authorization_code"), ("code", code), ("redirect_uri", flow.redirect.as_str()), ("client_id", flow.client_id.as_str()), ("code_verifier", flow.verifier.as_str())];
    if !flow.resource.is_empty() {
        form.push(("resource", flow.resource.as_str()));
    }
    if let Some(s) = &flow.client_secret {
        form.push(("client_secret", s));
    }
    let v = token_request(&form, &flow.token_endpoint, akastan_core::settings::is_personal_mcp(&flow.server)).await?;
    Ok(Tokens {
        access_token: v["access_token"].as_str().unwrap_or_default().into(),
        refresh_token: v["refresh_token"].as_str().map(String::from),
        expires_at: expires(&v),
        client_id: flow.client_id.clone(),
        client_secret: flow.client_secret.clone(),
        token_endpoint: flow.token_endpoint.clone(),
        issuer: flow.issuer.clone(),
        resource: flow.resource.clone(),
        scope: v["scope"].as_str().unwrap_or(&flow.scope).to_string(),
    })
}

/// Jeton d'accès valable (renouvelé s'il expire dans moins d'une minute).
pub async fn access_token(server: &str, vault: &Vault) -> Result<String> {
    let raw = vault.get(&oauth_name(server)).ok_or_else(|| err(format!("{server} : connexion à refaire (Réglages > Outils MCP)")))?;
    let mut t: Tokens = serde_json::from_str(raw.expose()).map_err(|_| err("jetons illisibles : connexion à refaire"))?;
    let soon = t.expires_at.is_some_and(|e| e - chrono::Utc::now().timestamp() < 60);
    if !soon {
        return Ok(t.access_token);
    }
    let Some(refresh) = t.refresh_token.clone() else { return Err(err(format!("{server} : session expirée, reconnectez-vous"))) };
    let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", refresh.as_str()), ("client_id", t.client_id.as_str())];
    if !t.resource.is_empty() {
        form.push(("resource", t.resource.as_str()));
    }
    if let Some(s) = &t.client_secret {
        form.push(("client_secret", s));
    }
    let v = token_request(&form, &t.token_endpoint, akastan_core::settings::is_personal_mcp(server)).await?;
    t.access_token = v["access_token"].as_str().unwrap_or_default().into();
    if let Some(r) = v["refresh_token"].as_str() {
        t.refresh_token = Some(r.into()); // rotation
    }
    t.expires_at = expires(&v);
    let _ = vault.set(&oauth_name(server), &serde_json::to_string(&t).unwrap_or_default());
    Ok(t.access_token)
}

/// Authentification d'une API REST : en-tête (clé, jeton OAuth) ou paramètre d'adresse.
pub async fn rest_cred(server: &str, auth: &McpAuth, vault: &Vault) -> Result<Option<crate::rest::Cred>> {
    use crate::rest::Cred;
    Ok(match auth {
        McpAuth::Query { param } => vault.get(&key_name(server)).map(|k| Cred::Query(param.clone(), k.expose().to_string())),
        other => header(server, other, vault).await?.map(|(k, v)| Cred::Header(k, v)),
    })
}

/// Nom de secret du secret client OAuth d'une API REST (facultatif : PKCE suffit à beaucoup de fournisseurs).
pub fn client_secret_name(server: &str) -> String {
    akastan_core::secrets::mcp_key(server, "__client_secret")
}

/// Connexion OAuth 2 d'une API REST : application déclarée chez le fournisseur (identifiant, secret éventuel),
/// adresses lues dans la description OpenAPI. PKCE S256, retour sur la boucle locale de l'appareil.
#[allow(clippy::too_many_arguments)]
pub async fn start_manual(server: &str, auth_url: &str, token_url: &str, scopes: &[String], client_id: &str, client_secret: Option<String>, port: u16) -> Result<(Flow, String)> {
    let guarded = akastan_core::settings::is_personal_mcp(server);
    if client_id.trim().is_empty() {
        return Err(err("identifiant de l'application OAuth manquant"));
    }
    let mut au = safe_url(auth_url, guarded)?;
    safe_url(token_url, guarded)?;
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let verifier = random(48)?;
    let state = random(24)?;
    let scope = scopes.join(" ");
    {
        let mut q = au.query_pairs_mut();
        q.append_pair("response_type", "code").append_pair("client_id", client_id.trim()).append_pair("redirect_uri", &redirect).append_pair("code_challenge", &challenge(&verifier)).append_pair("code_challenge_method", "S256").append_pair("state", &state);
        if !scope.is_empty() {
            q.append_pair("scope", &scope);
        }
    }
    let flow = Flow { server: server.into(), state, verifier, redirect, client_id: client_id.trim().into(), client_secret, token_endpoint: token_url.into(), issuer: String::new(), iss_required: false, resource: String::new(), scope, created: std::time::Instant::now() };
    Ok((flow, au.to_string()))
}

/// En-tête d'authentification d'un serveur, d'après son réglage.
pub async fn header(server: &str, auth: &McpAuth, vault: &Vault) -> Result<Option<(String, String)>> {
    Ok(match auth {
        McpAuth::Auto | McpAuth::None | McpAuth::Query { .. } => None,
        McpAuth::Key { header, prefix } => vault.get(&key_name(server)).map(|k| (header.clone(), format!("{prefix}{}", k.expose()))),
        McpAuth::Oauth => Some(("Authorization".into(), format!("Bearer {}", access_token(server, vault).await?))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_and_params() {
        // base64url(sha256) sans remplissage (valeur calculée à part)
        assert_eq!(challenge("dBjftJeZ4CVP-mJ0SuL3Ne2EPfnCbBtN_aQRGVLkxM"), "R9Eml8mhs1z8M0Luo5uEPwjJSf_j8-DbDPdmvURGZlw");
        let www = r#"Bearer error="invalid_token", resource_metadata="https://mcp.x.com/.well-known/oauth-protected-resource", scope="read write""#;
        assert_eq!(param(www, "resource_metadata"), Some("https://mcp.x.com/.well-known/oauth-protected-resource"));
        assert_eq!(param(www, "scope"), Some("read write"));
        assert_eq!(canonical(&url::Url::parse("https://mcp.x.com/mcp/#a").unwrap()), "https://mcp.x.com/mcp");
        assert!(safe_url("http://evil.com/a", false).is_err());
        assert!(safe_url("http://127.0.0.1:3000/mcp", false).is_ok());
        assert!(safe_url("https://u:p@x.com/", false).is_err());
        // service personnel : ni la machine, ni le réseau local
        assert!(safe_url("http://127.0.0.1:3000/mcp", true).is_err());
        assert!(safe_url("https://10.0.0.5/as", true).is_err());
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Serveurs publics : Notion (OAuth) ; Exa (ouvert ou par clé selon l'offre).
    #[tokio::test]
    #[ignore]
    async fn detects_real_servers() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (d, why) = detect("https://mcp.notion.com/mcp", false).await.unwrap();
        eprintln!("notion : {d:?} ({why})");
        assert_eq!(d, Detected::Oauth);
        let (flow, url) = start("notion", "https://mcp.notion.com/mcp", 47999).await.unwrap();
        eprintln!("autorisation : {}", url.split('?').next().unwrap());
        assert!(url.contains("code_challenge_method=S256") && url.contains("resource="));
        assert_eq!(flow.redirect, "http://127.0.0.1:47999/callback");
        let (d, why) = detect("https://mcp.exa.ai/mcp", false).await.unwrap();
        eprintln!("exa : {d:?} ({why})");
    }
}

#[cfg(test)]
mod live_detect {
    /// Détection réelle d'un serveur distant : `AKASTAN_MCP_URL=… cargo test -p akastan-brain live_detect -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn detect_remote() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let url = std::env::var("AKASTAN_MCP_URL").unwrap();
        let r = super::detect(&url, false).await;
        eprintln!("détection : {:?}", r.map(|(d, s)| (format!("{d:?}"), s)));
    }
}
