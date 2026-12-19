//! API REST décrite par un fichier OpenAPI (3.x, ou Swagger 2), en JSON ou en YAML : chaque opération devient
//! un outil d'Alfred, appelé comme un outil MCP. Les lectures (GET, HEAD) sont marquées en lecture seule ; les
//! écritures demandent l'accord de Monsieur.
//!
//! Service personnel d'un membre : fichier et adresse de base en HTTPS public seulement (voir [`crate::guard`]).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::{Error, Result};

const TIMEOUT: Duration = Duration::from_secs(30);
/// Fichier OpenAPI : 8 Mo au plus.
const MAX_SPEC: usize = 8 * 1024 * 1024;
/// Outils gardés par API (le cerveau n'a pas à en voir des milliers).
const MAX_OPS: usize = 150;
/// Schéma d'un outil, une fois sérialisé.
const MAX_SCHEMA: usize = 6_000;
const MAX_OUT: usize = 12_000;

fn err(m: impl Into<String>) -> Error {
    Error::Mcp(m.into())
}

/// Client HTTP : garde anti-SSRF pour un service personnel.
pub fn http(guarded: bool) -> Result<reqwest::Client> {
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

pub(crate) fn checked(u: &str, guarded: bool) -> Result<url::Url> {
    let url = url::Url::parse(u.trim()).map_err(|_| err(format!("adresse invalide : {u}")))?;
    if guarded {
        crate::guard::check_url(&url).map_err(err)?;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(err("pas d'identifiants dans l'adresse"));
    }
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]" | "::1"));
    if url.scheme() == "https" || (url.scheme() == "http" && local && !guarded) {
        Ok(url)
    } else {
        Err(err(format!("HTTPS obligatoire : {u}")))
    }
}

/// Télécharge et lit le fichier OpenAPI (JSON, sinon YAML).
pub async fn fetch(spec_url: &str, guarded: bool) -> Result<Value> {
    let u = checked(spec_url, guarded)?;
    let r = http(guarded)?.get(u).header("Accept", "application/json, application/yaml, text/yaml, */*").send().await.map_err(|e| err(e.without_url().to_string()))?;
    if !r.status().is_success() {
        return Err(err(format!("fichier OpenAPI inaccessible (HTTP {})", r.status().as_u16())));
    }
    if r.content_length().is_some_and(|n| n as usize > MAX_SPEC) {
        return Err(err("fichier OpenAPI trop gros (8 Mo au plus)"));
    }
    let body = r.bytes().await.map_err(|e| err(e.to_string()))?;
    if body.len() > MAX_SPEC {
        return Err(err("fichier OpenAPI trop gros (8 Mo au plus)"));
    }
    parse_doc(&String::from_utf8_lossy(&body))
}

pub fn parse_doc(text: &str) -> Result<Value> {
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => serde_saphyr::from_str(text).map_err(|e| err(format!("fichier OpenAPI illisible : {}", e.to_string().lines().next().unwrap_or_default())))?,
    };
    if !v["openapi"].is_string() && !v["swagger"].is_string() {
        return Err(err("ce fichier n'est pas une description OpenAPI ou Swagger"));
    }
    if !v["paths"].is_object() {
        return Err(err("description OpenAPI sans opérations (paths)"));
    }
    Ok(v)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Loc {
    Path,
    Query,
    Header,
}

/// Une opération de l'API, devenue outil.
#[derive(Debug, Clone)]
pub struct Op {
    pub name: String,
    pub description: String,
    pub schema: Value,
    pub read_only: bool,
    method: reqwest::Method,
    path: String,
    params: Vec<(String, Loc)>,
    body: bool,
}

#[derive(Debug, Clone)]
pub struct Api {
    pub base: String,
    pub ops: Vec<Op>,
    /// Opérations écartées au-delà de la limite.
    pub dropped: usize,
}

/// Remplace les `$ref` locaux (`#/…`) par leur cible ; `depth` compte les références suivies (4 au plus : les
/// schémas récursifs s'arrêtent là).
fn resolve(doc: &Value, v: &Value, depth: usize) -> Value {
    if depth > 4 {
        return json!({});
    }
    match v {
        Value::Object(o) => {
            if let Some(r) = o.get("$ref").and_then(|r| r.as_str()) {
                return match r.strip_prefix('#').and_then(|p| doc.pointer(p)) {
                    Some(t) => resolve(doc, t, depth + 1),
                    None => json!({}),
                };
            }
            Value::Object(o.iter().map(|(k, x)| (k.clone(), resolve(doc, x, depth))).collect())
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| resolve(doc, x, depth)).collect()),
        _ => v.clone(),
    }
}

fn tool_name(raw: &str) -> String {
    let mut s: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    let s = s.trim_matches('_').to_string();
    s.chars().take(64).collect()
}

/// Adresse de base : celle des réglages, sinon `servers[0]` (OpenAPI 3) ou `host` + `basePath` (Swagger 2).
fn base_url(doc: &Value, spec_url: &str, over: &str) -> Result<String> {
    let raw = if !over.trim().is_empty() {
        over.trim().to_string()
    } else if let Some(s) = doc["servers"][0]["url"].as_str() {
        // variables `{x}` : leur valeur par défaut
        let mut u = s.to_string();
        for (k, v) in doc["servers"][0]["variables"].as_object().into_iter().flatten() {
            if let Some(d) = v["default"].as_str() {
                u = u.replace(&format!("{{{k}}}"), d);
            }
        }
        u
    } else if let Some(h) = doc["host"].as_str() {
        let scheme = if doc["schemes"].as_array().is_some_and(|a| a.iter().any(|x| x == "https")) || doc["schemes"].is_null() { "https" } else { "http" };
        format!("{scheme}://{h}{}", doc["basePath"].as_str().unwrap_or(""))
    } else {
        String::new()
    };
    // adresse relative : par rapport au fichier OpenAPI
    let spec = url::Url::parse(spec_url).map_err(|_| err("adresse du fichier invalide"))?;
    let u = spec.join(&raw).map_err(|_| err(format!("adresse de base invalide : {raw}")))?;
    Ok(u.as_str().trim_end_matches('/').to_string())
}

/// Clés d'un schéma inutiles au cerveau pour appeler l'opération : exemples, documentation externe, XML.
const NOISE: [&str; 6] = ["example", "examples", "externalDocs", "xml", "x-examples", "deprecated"];

/// Schéma d'entrée allégé : sans exemples ni documentation annexe, descriptions imbriquées raccourcies (120
/// caractères). Le cerveau garde les noms, types, valeurs permises et champs requis.
fn compact(v: &Value) -> Value {
    compact_in(v, false)
}

/// `fields` : `v` est la table `properties` d'un schéma, dont les clés sont des noms de champs (un champ nommé
/// « example » y reste).
fn compact_in(v: &Value, fields: bool) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| fields || !NOISE.contains(&k.as_str()))
                .map(|(k, x)| match (k.as_str(), x) {
                    ("description", Value::String(d)) if !fields => (k.clone(), Value::String(d.chars().take(120).collect())),
                    _ => (k.clone(), compact_in(x, !fields && k == "properties")),
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|x| compact_in(x, false)).collect()),
        _ => v.clone(),
    }
}

/// Lit les opérations de la description. Seules les entrées sont résolues (paramètres, corps) : les schémas de
/// réponse, souvent les plus gros, ne sont jamais développés ni montrés au cerveau.
pub fn parse(doc: &Value, spec_url: &str, base_override: &str) -> Result<Api> {
    let base = base_url(doc, spec_url, base_override)?;
    let mut ops = Vec::new();
    let mut names = HashSet::new();
    let mut total = 0;
    const METHODS: [&str; 6] = ["get", "post", "put", "patch", "delete", "head"];
    for (path, item) in doc["paths"].as_object().into_iter().flatten() {
        if ops.len() >= MAX_OPS {
            // au-delà de la limite : compter sans résoudre (une grosse API ne coûte pas plus)
            total += METHODS.iter().filter(|m| item.get(**m).is_some()).count();
            continue;
        }
        // chemin décrit ailleurs (`$ref`) : suivi une fois
        let item = match item.get("$ref") {
            Some(_) => resolve(doc, item, 0),
            None => item.clone(),
        };
        let shared: Vec<Value> = compact(&resolve(doc, &item["parameters"], 0)).as_array().cloned().unwrap_or_default();
        for m in METHODS {
            let Some(raw) = item.get(m).filter(|o| o.is_object()) else { continue };
            let mut entry = raw.clone();
            if let Some(o) = entry.as_object_mut() {
                for k in ["responses", "callbacks", "security", "servers"] {
                    o.remove(k);
                }
            }
            let op = &compact(&resolve(doc, &entry, 0));
            total += 1;
            if ops.len() >= MAX_OPS {
                continue;
            }
            let mut props = Map::new();
            let mut required: Vec<String> = Vec::new();
            let mut params = Vec::new();
            let mut body = false;
            // paramètres de l'opération, puis ceux du chemin qu'elle ne redéfinit pas
            let own: Vec<Value> = op["parameters"].as_array().cloned().unwrap_or_default();
            let mut all = own.clone();
            for p in &shared {
                if !own.iter().any(|o| o["name"] == p["name"] && o["in"] == p["in"]) {
                    all.push(p.clone());
                }
            }
            for p in all {
                let Some(name) = p["name"].as_str().map(String::from) else { continue };
                let loc = match p["in"].as_str() {
                    Some("path") => Loc::Path,
                    Some("query") => Loc::Query,
                    Some("header") if !name.eq_ignore_ascii_case("authorization") => Loc::Header,
                    Some("body") => {
                        // Swagger 2
                        props.insert("body".into(), p["schema"].clone());
                        if p["required"].as_bool() == Some(true) {
                            required.push("body".into());
                        }
                        body = true;
                        continue;
                    }
                    _ => continue,
                };
                let mut s = if p["schema"].is_object() { p["schema"].clone() } else { json!({"type": p["type"].as_str().unwrap_or("string")}) };
                if let (Some(o), Some(d)) = (s.as_object_mut(), p["description"].as_str()) {
                    o.insert("description".into(), Value::String(d.chars().take(200).collect()));
                }
                if loc == Loc::Path || p["required"].as_bool() == Some(true) {
                    required.push(name.clone());
                }
                props.insert(name.clone(), s);
                params.push((name, loc));
            }
            let rb = &op["requestBody"];
            if let Some(content) = rb["content"].as_object() {
                let schema = content.iter().find(|(k, _)| k.contains("json")).or_else(|| content.iter().next()).map(|(_, v)| v["schema"].clone()).unwrap_or(json!({}));
                props.insert("body".into(), schema);
                if rb["required"].as_bool() == Some(true) {
                    required.push("body".into());
                }
                body = true;
            }
            let mut schema = json!({"type": "object", "properties": props, "required": required});
            if schema.to_string().len() > MAX_SCHEMA {
                // trop détaillé : le corps reste libre, décrit en une phrase
                if let Some(b) = schema["properties"].get_mut("body") {
                    *b = json!({"type": "object", "description": "Corps JSON de la requête (voir la documentation de l'API)."});
                }
            }
            let raw = op["operationId"].as_str().map(String::from).unwrap_or_else(|| format!("{m}_{path}"));
            let mut name = tool_name(&raw);
            if name.is_empty() {
                name = tool_name(&format!("{m}_{}", ops.len()));
            }
            let mut n = name.clone();
            let mut i = 2;
            while !names.insert(n.clone()) {
                n = format!("{}_{i}", name.chars().take(60).collect::<String>());
                i += 1;
            }
            let summary = op["summary"].as_str().or(op["description"].as_str()).unwrap_or_default();
            let description: String = format!("{} {path} — {summary}", m.to_uppercase()).chars().take(500).collect();
            ops.push(Op {
                name: n,
                description,
                schema,
                read_only: matches!(m, "get" | "head"),
                method: reqwest::Method::from_bytes(m.to_uppercase().as_bytes()).unwrap_or(reqwest::Method::GET),
                path: path.clone(),
                params,
                body,
            });
        }
    }
    if ops.is_empty() {
        return Err(err("aucune opération dans cette description OpenAPI"));
    }
    Ok(Api { base, dropped: total - ops.len(), ops })
}

/// Authentification annoncée par la description (la première utilisable).
#[derive(Debug, Clone, PartialEq)]
pub enum Security {
    None,
    Bearer,
    Header(String),
    Query(String),
    Oauth { auth_url: String, token_url: String, scopes: Vec<String> },
}

pub fn security(doc: &Value) -> Security {
    let schemes = doc["components"]["securitySchemes"].as_object().or(doc["securityDefinitions"].as_object());
    let Some(schemes) = schemes else { return Security::None };
    let mut found = Vec::new();
    for (_, s) in schemes {
        let s = resolve(doc, s, 0);
        match (s["type"].as_str(), s["scheme"].as_str(), s["in"].as_str()) {
            (Some("http"), Some(sc), _) if sc.eq_ignore_ascii_case("bearer") => found.push(Security::Bearer),
            (Some("apiKey"), _, Some("header")) => {
                let h = s["name"].as_str().unwrap_or("X-API-Key");
                found.push(if h.eq_ignore_ascii_case("authorization") { Security::Bearer } else { Security::Header(h.into()) })
            }
            (Some("apiKey"), _, Some("query")) => found.push(Security::Query(s["name"].as_str().unwrap_or("api_key").into())),
            (Some("oauth2"), _, _) => {
                // OpenAPI 3 : flows.authorizationCode ; Swagger 2 : flow « accessCode »
                let f = if s["flows"]["authorizationCode"].is_object() { s["flows"]["authorizationCode"].clone() } else if s["flow"] == "accessCode" { s.clone() } else { continue };
                let (Some(a), Some(t)) = (f["authorizationUrl"].as_str(), f["tokenUrl"].as_str()) else { continue };
                let scopes = f["scopes"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
                found.push(Security::Oauth { auth_url: a.into(), token_url: t.into(), scopes });
            }
            _ => {}
        }
    }
    // une clé simple d'abord (rien à déclarer chez le fournisseur), OAuth sinon
    found.iter().find(|s| !matches!(s, Security::Oauth { .. })).or(found.first()).cloned().unwrap_or(Security::None)
}

/// Authentification jointe à chaque appel.
#[derive(Debug, Clone)]
pub enum Cred {
    Header(String, String),
    Query(String, String),
}

/// Encodage d'un segment de chemin (tout sauf les caractères non réservés).
fn segment(v: &str) -> String {
    v.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(a) => Some(a.iter().filter_map(scalar).collect::<Vec<_>>().join(",")),
        _ => None,
    }
}

/// Adresse d'un appel : chemin rempli, paramètres de requête.
fn request_url(base: &str, op: &Op, args: &Value, cred: Option<&Cred>) -> Result<url::Url> {
    let mut path = op.path.clone();
    for (n, loc) in &op.params {
        if *loc == Loc::Path {
            let v = scalar(&args[n]).ok_or_else(|| err(format!("paramètre manquant : {n}")))?;
            path = path.replace(&format!("{{{n}}}"), &segment(&v));
        }
    }
    let mut u = url::Url::parse(&format!("{base}{path}")).map_err(|_| err("adresse d'appel invalide"))?;
    {
        let mut q = u.query_pairs_mut();
        for (n, loc) in &op.params {
            if *loc == Loc::Query
                && let Some(v) = scalar(&args[n])
            {
                q.append_pair(n, &v);
            }
        }
        if let Some(Cred::Query(k, v)) = cred {
            q.append_pair(k, v);
        }
    }
    if u.query() == Some("") {
        u.set_query(None);
    }
    Ok(u)
}

/// Appelle une opération ; rend le corps de la réponse (borné).
pub async fn call(http: &reqwest::Client, base: &str, op: &Op, args: &Value, cred: Option<&Cred>) -> Result<String> {
    let u = request_url(base, op, args, cred)?;
    let mut req = http.request(op.method.clone(), u).header("Accept", "application/json, text/plain, */*");
    for (n, loc) in &op.params {
        if *loc == Loc::Header
            && let Some(v) = scalar(&args[n]).filter(|v| v.chars().all(|c| c.is_ascii() && !c.is_ascii_control()))
        {
            req = req.header(n.as_str(), v);
        }
    }
    if let Some(Cred::Header(k, v)) = cred {
        req = req.header(k.as_str(), v.as_str());
    }
    if op.body && !args["body"].is_null() {
        req = req.json(&args["body"]);
    }
    let r = req.send().await.map_err(|e| err(e.without_url().to_string()))?;
    let status = r.status();
    let text = r.text().await.map_err(|e| err(e.to_string()))?;
    let text: String = text.chars().take(MAX_OUT).collect();
    if !status.is_success() {
        let why: String = text.chars().take(300).collect();
        return Err(err(format!("HTTP {} : {why}", status.as_u16())));
    }
    Ok(if text.is_empty() { format!("HTTP {} : fait", status.as_u16()) } else { text })
}

/// Les opérations par nom.
pub fn index(api: &Api) -> HashMap<String, Op> {
    api.ops.iter().map(|o| (o.name.clone(), o.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PETS: &str = r#"
openapi: 3.0.0
info: {title: Pets, version: "1"}
servers:
  - url: https://api.{region}.pets.example/v1
    variables: {region: {default: eu}}
components:
  securitySchemes:
    key: {type: apiKey, in: query, name: token}
  schemas:
    Pet:
      type: object
      properties: {name: {type: string}, parent: {$ref: '#/components/schemas/Pet'}}
paths:
  /pets/{id}:
    parameters:
      - {name: id, in: path, required: true, schema: {type: string}}
    get:
      operationId: getPet
      summary: Un animal
      parameters:
        - {name: lang, in: query, schema: {type: string}}
    delete:
      summary: Supprimer
  /pets:
    post:
      operationId: add pet!
      requestBody:
        required: true
        content: {application/json: {schema: {$ref: '#/components/schemas/Pet'}}}
"#;

    #[test]
    fn openapi_yaml_becomes_tools() {
        let doc = parse_doc(PETS).unwrap();
        let api = parse(&doc, "https://pets.example/openapi.yaml", "").unwrap();
        assert_eq!(api.base, "https://api.eu.pets.example/v1");
        let ops = index(&api);
        let mut names: Vec<&str> = ops.keys().map(|n| n.as_str()).collect();
        names.sort();
        assert_eq!(names, ["add_pet", "delete_pets_id", "getPet"]);
        let get = &ops["getPet"];
        assert!(get.read_only && !ops["delete_pets_id"].read_only && !ops["add_pet"].read_only);
        assert_eq!(get.schema["required"], json!(["id"]));
        // référence récursive résolue à profondeur bornée, corps obligatoire
        assert_eq!(ops["add_pet"].schema["properties"]["body"]["properties"]["name"]["type"], "string");
        assert_eq!(ops["add_pet"].schema["required"], json!(["body"]));
        assert_eq!(security(&doc), Security::Query("token".into()));
        let u = request_url(&api.base, get, &json!({"id": "a b/../c", "lang": "fr"}), Some(&Cred::Query("token".into(), "s3cr3t".into()))).unwrap();
        assert_eq!(u.as_str(), "https://api.eu.pets.example/v1/pets/a%20b%2F..%2Fc?lang=fr&token=s3cr3t");
        assert!(request_url(&api.base, get, &json!({}), None).is_err());
    }

    /// Les réponses (souvent énormes) ne sont jamais développées ni montrées ; les exemples et la documentation
    /// annexe des entrées sont retirés, un champ nommé « example » reste.
    #[test]
    fn responses_and_examples_stay_out_of_tool_schemas() {
        let big: Map<String, Value> = (0..300).map(|i| (format!("champ_{i}"), json!({"type": "string", "description": "x".repeat(200)}))).collect();
        let doc = json!({
            "openapi": "3.0.0", "servers": [{"url": "https://api.example"}],
            "components": {"schemas": {"Gros": {"type": "object", "properties": big}, "Note": {"type": "object", "properties": {
                "texte": {"type": "string", "example": "Bonjour", "description": "d".repeat(400)},
                "example": {"type": "string"}
            }, "example": {"texte": "Bonjour"}}}},
            "paths": {"/notes": {"post": {
                "operationId": "ajouter", "summary": "Ajouter une note",
                "requestBody": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Note"}}}},
                "responses": {"200": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Gros"}}}}},
                "externalDocs": {"url": "https://docs.example"}
            }}}
        });
        let api = parse(&doc, "https://api.example/openapi.json", "").unwrap();
        let op = &api.ops[0];
        let text = op.schema.to_string();
        assert!(!text.contains("champ_") && !text.contains("Bonjour") && !text.contains("docs.example"), "{text}");
        let body = &op.schema["properties"]["body"]["properties"];
        assert_eq!(body["texte"]["description"].as_str().unwrap().chars().count(), 120);
        assert_eq!(body["example"]["type"], "string", "un champ nommé « example » reste");
        assert!(text.len() < 400, "{} octets", text.len());
    }

    #[test]
    fn swagger2_and_security_kinds() {
        let doc = parse_doc(r#"{"swagger":"2.0","host":"x.example","basePath":"/api","paths":{"/a":{"post":{"parameters":[{"in":"body","name":"b","required":true,"schema":{"type":"object"}}]}}},
            "securityDefinitions":{"o":{"type":"oauth2","flow":"accessCode","authorizationUrl":"https://x.example/auth","tokenUrl":"https://x.example/token","scopes":{"read":"r"}},"h":{"type":"apiKey","in":"header","name":"X-Key"}}}"#).unwrap();
        let api = parse(&doc, "https://x.example/swagger.json", "").unwrap();
        assert_eq!(api.base, "https://x.example/api");
        assert!(api.ops[0].body);
        assert_eq!(security(&doc), Security::Header("X-Key".into()));
        let only_oauth = parse_doc(r#"{"openapi":"3.1.0","paths":{},"components":{"securitySchemes":{"o":{"type":"oauth2","flows":{"authorizationCode":{"authorizationUrl":"https://a","tokenUrl":"https://t","scopes":{"s":"x"}}}}}}}"#).unwrap();
        assert_eq!(security(&only_oauth), Security::Oauth { auth_url: "https://a".into(), token_url: "https://t".into(), scopes: vec!["s".into()] });
        assert!(parse_doc(r#"{"hello": 1}"#).is_err());
    }

    #[test]
    fn personal_services_stay_on_public_https() {
        assert!(checked("http://127.0.0.1/openapi.json", true).is_err());
        assert!(checked("https://10.0.0.2/openapi.json", true).is_err());
        assert!(checked("http://127.0.0.1:8080/openapi.json", false).is_ok());
        assert!(checked("http://example.com/openapi.json", false).is_err());
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// API publique réelle : `cargo test -p akastan-brain rest::live -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn petstore() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let spec = "https://petstore3.swagger.io/api/v3/openapi.json";
        let doc = fetch(spec, true).await.unwrap();
        let api = parse(&doc, spec, "").unwrap();
        eprintln!("base {} · {} opérations · sécurité {:?}", api.base, api.ops.len(), security(&doc));
        let ops = index(&api);
        let out = call(&http(true).unwrap(), &api.base, &ops["findPetsByStatus"], &json!({"status": "available"}), None).await.unwrap();
        eprintln!("réponse : {}…", out.chars().take(120).collect::<String>());
        assert!(out.starts_with('['));
    }
}
