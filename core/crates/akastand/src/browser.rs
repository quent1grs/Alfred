//! Navigateur du noyau : Chrome (ou Chromium) sans écran, piloté par le protocole DevTools (`chromiumoxide`).
//! Alfred y lit et remplit des pages pour Monsieur ; le client ne voit qu'une carte (site, étape en cours).
//!
//! - **Profil à part** (`<noyau>/navigateur/profil`) : cookies et sessions restent sur le noyau, jamais mêlés au
//!   navigateur de Monsieur.
//! - **Ce que voit le modèle** : l'arbre d'accessibilité de la page (rôle, nom, valeur), numéroté ; pas le HTML.
//! - **Réseau local refusé** (box, imprimante, NAS, services du Mac lui-même…), comme pour `web.lire`, et pour
//!   **chaque requête** de la page (lien suivi, redirection, image, script), pas seulement la première adresse :
//!   une page piégée ne peut pas faire viser la box ni Ollama. Coût : une vérification d'adresse par site (gardée
//!   en mémoire), quelques millisecondes à la première requête vers un site.
//! - **Identifiants** : Alfred écrit `{{identifiant:site.fr}}` ou `{{motdepasse:site.fr}}` ; le noyau remplace par
//!   la valeur du coffre directement dans le champ, seulement sur ce site. Le modèle ne voit jamais la valeur.
//! - **Plancher** : un clic sur « payer », « commander », « supprimer », « envoyer »… passe toujours par une carte
//!   Valider, quoi qu'en dise le juge.
//!
//! Coût : rien au repos. Chrome démarre à la première page (1 à 2 s, quelques centaines de Mo de mémoire) et
//! s'arrête après 5 min sans usage. Chrome du Mac s'il est installé ; sinon Chromium est téléchargé une fois
//! (~150 Mo) dans le dossier du noyau.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use akastan_core::actions::{ActionSpec, Policy};
use akastan_core::error::Error;
use akastan_core::hud::{Card, CardKind, HudCommand};
use akastan_core::secrets::Vault;
use chromiumoxide::cdp::browser_protocol::accessibility::GetFullAxTreeParams;
use chromiumoxide::cdp::browser_protocol::dom::{BackendNodeId, ResolveNodeParams};
use chromiumoxide::cdp::browser_protocol::input::InsertTextParams;
use chromiumoxide::cdp::js_protocol::runtime::CallFunctionOnParams;
use chromiumoxide::{Browser, BrowserConfig, Page};
use futures::StreamExt;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

const IDLE: Duration = Duration::from_secs(300);
/// Texte de page gardé au plus pour le modèle (caractères).
const BUDGET: usize = 8000;

const INTERACTIVE: [&str; 15] = ["button", "link", "textbox", "searchbox", "combobox", "checkbox", "radio", "menuitem", "tab", "option", "switch", "slider", "spinbutton", "listbox", "menuitemcheckbox"];

/// Éléments numérotés de la dernière lecture : numéro → (rôle, nom). Lu par le plancher et le résumé des cartes.
static LABELS: LazyLock<Mutex<HashMap<u32, (String, String)>>> = LazyLock::new(Default::default);

/// Mots d'un bouton qui engagent : toujours une carte Valider.
pub static RISKY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(pa(y|yer|iement|yez)|acheter|achat|commander|commande|r[ée]server|souscri|abonner|confirmer|valider|envoyer|send|publier|post|supprimer|delete|effacer|virement|transf[ée]rer|signer|r[ée]silier|order|buy|purchase|checkout|submit|soumettre|d[ée]clarer)").unwrap()
});

static SECRET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{\s*(identifiant|motdepasse)\s*:\s*([A-Za-z0-9.-]+)\s*\}\}").unwrap());

/// Noms des secrets d'un site dans le coffre.
pub fn credential_name(kind: &str, site: &str) -> String {
    format!("site:{}:{}", site.trim().to_lowercase(), if kind == "identifiant" { "login" } else { "password" })
}

struct Live {
    browser: Browser,
    page: Page,
    handler: tokio::task::JoinHandle<()>,
    /// Garde du réseau local : chaque requête de la page passe par elle.
    guard: tokio::task::JoinHandle<()>,
    /// Ferme tout onglet ou fenêtre qu'un site ouvrirait (la garde n'est posée que sur l'onglet d'Alfred).
    popups: tokio::task::JoinHandle<()>,
    /// Relais de sortie : tout le trafic du navigateur, tous onglets confondus ([`egress_relay`]).
    relay: tokio::task::JoinHandle<()>,
    nodes: HashMap<u32, BackendNodeId>,
}

/// Une adresse est-elle sur Internet (et pas sur le réseau local ni le Mac lui-même) ? `data:`, `blob:` et
/// `about:` restent dans la page. Résultat gardé par site.
async fn public_url(url: &str, seen: &tokio::sync::Mutex<HashMap<String, bool>>) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    match u.scheme() {
        "data" | "blob" | "about" => return true,
        "http" | "https" | "ws" | "wss" => {}
        _ => return false,
    }
    let Some(host) = u.host_str().map(|h| h.trim_start_matches('[').trim_end_matches(']').to_lowercase()) else { return false };
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return akastan_connectors::web::is_public(ip);
    }
    if let Some(ok) = seen.lock().await.get(&host) {
        return *ok;
    }
    let port = u.port_or_known_default().unwrap_or(443);
    let ok = match tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host.as_str(), port))).await {
        Ok(Ok(addrs)) => {
            let addrs: Vec<_> = addrs.collect();
            !addrs.is_empty() && addrs.iter().all(|a| akastan_connectors::web::is_public(a.ip()))
        }
        _ => false,
    };
    seen.lock().await.insert(host, ok);
    ok
}

/// Dans chaque page : `window.open` et les liens ou formulaires « nouvel onglet » restent dans l'onglet d'Alfred,
/// le seul que la garde du réseau surveille.
const SAME_TAB: &str = r#"(() => {
  const self_ = (el) => { if (el && el.target && el.target !== "_self") el.target = "_self"; };
  window.open = function (u) { if (u) { location.href = new URL(String(u), location.href).href; } return null; };
  document.addEventListener("click", (e) => self_(e.target && e.target.closest && e.target.closest("a[target], area[target]")), true);
  document.addEventListener("submit", (e) => self_(e.target), true);
})();"#;

/// Un onglet qui vient d'apparaître doit-il être fermé (toute page autre que celle d'Alfred) ?
fn stray(info: &chromiumoxide::cdp::browser_protocol::target::TargetInfo, ours: &chromiumoxide::cdp::browser_protocol::target::TargetId) -> bool {
    &info.target_id != ours && matches!(info.r#type.as_str(), "page" | "tab" | "other" | "webview" | "background_page")
}

/// Ferme aussitôt tout onglet ou fenêtre ouvert par un site : sans la garde du réseau, il pourrait joindre le
/// réseau local. (`--block-new-web-contents` les refuse déjà ; ceci en est le filet.)
async fn close_popups(browser: &Browser, page: Page) -> Result<tokio::task::JoinHandle<()>, String> {
    use chromiumoxide::cdp::browser_protocol::target::{CloseTargetParams, EventTargetCreated};
    let mut events = browser.event_listener::<EventTargetCreated>().await.map_err(|e| e.to_string())?;
    let ours = page.target_id().clone();
    Ok(tokio::spawn(async move {
        while let Some(ev) = events.next().await {
            if stray(&ev.target_info, &ours) {
                tracing::warn!("navigateur du noyau : onglet ouvert par un site, fermé");
                let _ = page.execute(CloseTargetParams::new(ev.target_info.target_id.clone())).await;
            }
        }
    }))
}

/// Relais de sortie du navigateur : tout son trafic (onglets, popups, liens « nouvel onglet », préconnexions,
/// WebSocket) passe par ici, sur le Mac même. Une adresse n'est jointe que si **toutes** ses adresses IP sont
/// publiques, et la connexion part vers l'IP vérifiée (pas de seconde résolution DNS à détourner). Le réseau local
/// et le Mac lui-même sont refusés.
async fn egress_relay() -> Result<(u16, tokio::task::JoinHandle<()>), String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| format!("relais du navigateur : {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    Ok((
        port,
        tokio::spawn(async move {
            while let Ok((sock, peer)) = listener.accept().await {
                // seul le navigateur, sur ce Mac, s'en sert
                if !peer.ip().is_loopback() {
                    continue;
                }
                tokio::spawn(async move {
                    if let Err(e) = relay(sock).await {
                        tracing::debug!(erreur = %e, "relais du navigateur");
                    }
                });
            }
        }),
    ))
}

/// Adresse publique à joindre pour `host:port`, ou refus (réseau local, Mac lui-même, nom inconnu).
async fn public_addr(host: &str, port: u16) -> Option<std::net::SocketAddr> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<std::net::SocketAddr> = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => vec![(ip, port).into()],
        Err(_) => tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, port))).await.ok()?.ok()?.collect(),
    };
    (!addrs.is_empty() && addrs.iter().all(|a| akastan_connectors::web::is_public(a.ip()))).then(|| addrs[0])
}

/// `hôte:port` (crochets IPv6 compris).
fn host_port(s: &str, default: u16) -> Option<(String, u16)> {
    let (h, p) = match s.rsplit_once(':') {
        Some((h, _)) if !h.ends_with(']') && h.contains(':') => (s, None), // IPv6 nue
        Some((h, p)) => (h, Some(p)),
        None => (s, None),
    };
    let port = match p {
        Some(p) => p.parse().ok()?,
        None => default,
    };
    (!h.is_empty()).then(|| (h.to_string(), port))
}

/// Refus du relais (réseau local, Mac lui-même, adresse illisible).
async fn refuse(sock: &mut tokio::net::TcpStream) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    tracing::warn!("navigateur du noyau : connexion vers le réseau local refusée");
    sock.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await
}

/// Une connexion du navigateur : `CONNECT hôte:port` (HTTPS, WebSocket) ou requête HTTP en clair à adresse
/// complète.
async fn relay(mut sock: tokio::net::TcpStream) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut head = Vec::with_capacity(1024);
    let mut buf = [0u8; 2048];
    let end = loop {
        let n = sock.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if head.len() > 32 * 1024 {
            return Ok(());
        }
    };
    let text = String::from_utf8_lossy(&head[..end]).to_string();
    let mut first = text.lines().next().unwrap_or_default().split_whitespace();
    let (method, target, version) = (first.next().unwrap_or_default(), first.next().unwrap_or_default(), first.next().unwrap_or("HTTP/1.1"));

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = host_port(target, 443) else { return refuse(&mut sock).await };
        let Some(addr) = public_addr(&host, port).await else { return refuse(&mut sock).await };
        let mut up = tokio::net::TcpStream::connect(addr).await?;
        sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
        up.write_all(&head[end..]).await?;
        tokio::io::copy_bidirectional(&mut sock, &mut up).await?;
        return Ok(());
    }
    // HTTP en clair : adresse complète, réécrite en chemin seul pour le site
    let Ok(url) = reqwest::Url::parse(target) else { return refuse(&mut sock).await };
    if url.scheme() != "http" {
        return refuse(&mut sock).await;
    }
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else { return refuse(&mut sock).await };
    let Some(addr) = public_addr(host, port).await else { return refuse(&mut sock).await };
    let mut up = tokio::net::TcpStream::connect(addr).await?;
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let mut out = format!("{method} {path} {version}\r\n");
    for line in text.lines().skip(1).filter(|l| !l.is_empty()) {
        let name = line.split(':').next().unwrap_or_default().trim().to_ascii_lowercase();
        if !matches!(name.as_str(), "proxy-connection" | "proxy-authorization" | "connection" | "keep-alive") {
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    out.push_str("Connection: close\r\n\r\n");
    up.write_all(out.as_bytes()).await?;
    up.write_all(&head[end..]).await?;
    tokio::io::copy_bidirectional(&mut sock, &mut up).await?;
    Ok(())
}


/// Intercepte chaque requête de la page : poursuivie si l'adresse est publique, refusée sinon.
async fn guard_network(page: Page) -> Result<tokio::task::JoinHandle<()>, String> {
    use chromiumoxide::cdp::browser_protocol::fetch::{ContinueRequestParams, EnableParams, EventRequestPaused, FailRequestParams, RequestPattern};
    use chromiumoxide::cdp::browser_protocol::network::ErrorReason;
    let mut events = page.event_listener::<EventRequestPaused>().await.map_err(|e| e.to_string())?;
    page.execute(EnableParams::builder().pattern(RequestPattern::builder().url_pattern("*").build()).build()).await.map_err(|e| format!("garde du réseau : {e}"))?;
    let seen: Arc<tokio::sync::Mutex<HashMap<String, bool>>> = Default::default();
    Ok(tokio::spawn(async move {
        while let Some(ev) = events.next().await {
            let (page, seen) = (page.clone(), seen.clone());
            tokio::spawn(async move {
                if public_url(&ev.request.url, &seen).await {
                    let _ = page.execute(ContinueRequestParams::new(ev.request_id.clone())).await;
                } else {
                    tracing::warn!("navigateur du noyau : requête vers le réseau local refusée");
                    let _ = page.execute(FailRequestParams::new(ev.request_id.clone(), ErrorReason::BlockedByClient)).await;
                }
            });
        }
    }))
}

pub struct CoreBrowser {
    dir: PathBuf,
    vault: Vault,
    hud: UnboundedSender<HudCommand>,
    live: tokio::sync::Mutex<Option<Live>>,
    used: Mutex<Instant>,
}

impl CoreBrowser {
    pub fn new(dir: PathBuf, vault: Vault, hud: UnboundedSender<HudCommand>) -> Arc<Self> {
        let me = Arc::new(Self { dir, vault, hud, live: Default::default(), used: Mutex::new(Instant::now()) });
        let w = Arc::downgrade(&me);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(me) = w.upgrade() else { return };
                if me.used.lock().unwrap().elapsed() > IDLE {
                    me.close().await;
                }
            }
        });
        me
    }

    fn card(&self, site: &str, step: &str) {
        let _ = self.hud.send(HudCommand::Show(Card::new("navigateur", CardKind::Info, site).meta(step)));
    }

    async fn executable(&self) -> Result<PathBuf, String> {
        if let Some(p) = installed() {
            return Ok(p);
        }
        if cfg!(target_os = "linux") {
            return Err("navigateur indisponible sur ce serveur (Chromium absent)".into());
        }
        // aucun navigateur (Mac) : Chromium téléchargé une fois dans le dossier du noyau
        let path = self.dir.join("chromium");
        tokio::fs::create_dir_all(&path).await.map_err(|e| e.to_string())?;
        let opts = chromiumoxide::fetcher::BrowserFetcherOptions::builder().with_path(&path).build().map_err(|e| e.to_string())?;
        let got = chromiumoxide::fetcher::BrowserFetcher::new(opts).fetch().await.map_err(|e| format!("téléchargement de Chromium : {e}"))?;
        Ok(got.executable_path)
    }

    async fn ensure(&self) -> Result<tokio::sync::MappedMutexGuard<'_, Live>, String> {
        *self.used.lock().unwrap() = Instant::now();
        let mut g = self.live.lock().await;
        if g.as_ref().is_some_and(|l| l.handler.is_finished()) {
            *g = None;
        }
        if g.is_none() {
            let exe = self.executable().await?;
            let mut cfg = BrowserConfig::builder().chrome_executable(exe).window_size(1280, 900).request_timeout(Duration::from_secs(30)).arg(("lang", "fr-FR"));
            if cfg!(target_os = "linux") {
                // service systemd (NoNewPrivileges) : pas de bac à sable setuid de Chromium
                cfg = cfg.no_sandbox().arg("disable-dev-shm-usage");
            }
            // profil gardé dans le dossier du profil (/var/lib/akastand/navigateur/profil sur un serveur) : les sessions
            // des sites tiennent après un redémarrage, et chaque membre a le sien
            cfg = cfg.user_data_dir(self.dir.join("profil"));
            // tout le trafic passe par le relais de sortie, le Mac lui-même compris (`<-loopback>` : Chromium
            // contournerait sinon le relais pour localhost) ; un onglet ouvert par un site n'y échappe pas
            let (relay_port, relay) = egress_relay().await?;
            // (chromiumoxide ajoute lui-même les « -- » devant chaque option)
            cfg = cfg.arg(format!("proxy-server=http://127.0.0.1:{relay_port}")).arg(("proxy-bypass-list", "<-loopback>")).arg("block-new-web-contents");
            let cfg = match cfg.build() {
                Ok(c) => c,
                Err(e) => {
                    relay.abort();
                    return Err(e);
                }
            };
            let (browser, mut handler) = match Browser::launch(cfg).await {
                Ok(b) => b,
                Err(e) => {
                    relay.abort();
                    return Err(format!("lancement du navigateur : {e}"));
                }
            };
            let handler = tokio::spawn(async move { while handler.next().await.is_some() {} });
            let page = browser.new_page("about:blank").await.map_err(|e| e.to_string())?;
            let guarded = async {
                page.evaluate_on_new_document(SAME_TAB).await.map_err(|e| format!("garde des onglets : {e}"))?;
                let popups = close_popups(&browser, page.clone()).await?;

                match guard_network(page.clone()).await {
                    Ok(g) => Ok((g, popups)),
                    Err(e) => {
                        popups.abort();
                        Err(e)
                    }
                }
            };
            let (guard, popups) = match guarded.await {
                Ok(g) => g,
                Err(e) => {
                    // sans garde, pas de navigateur
                    let mut browser = browser;
                    let _ = browser.kill().await;
                    handler.abort();
                    return Err(e);
                }
            };
            tracing::info!("navigateur du noyau lancé");
            *g = Some(Live { browser, page, handler, guard, popups, relay, nodes: HashMap::new() });
        }
        Ok(tokio::sync::MutexGuard::map(g, |o| o.as_mut().expect("lancé ci-dessus")))
    }

    pub async fn close(&self) {
        let Some(mut l) = self.live.lock().await.take() else { return };
        let _ = l.browser.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), l.browser.wait()).await;
        let _ = l.browser.kill().await;
        l.handler.abort();
        l.guard.abort();
        l.popups.abort();
        l.relay.abort();
        LABELS.lock().unwrap().clear();
        let _ = self.hud.send(HudCommand::Remove("navigateur".into()));
        tracing::info!("navigateur du noyau arrêté");
    }

    pub async fn open(&self, url: &str) -> Result<Value, String> {
        let u = reqwest::Url::parse(url.trim()).map_err(|_| "adresse invalide")?;
        if !matches!(u.scheme(), "http" | "https") {
            return Err("seules les pages web (http, https) s'ouvrent".into());
        }
        let host = u.host_str().ok_or("adresse sans site")?.to_string();
        let addrs = tokio::net::lookup_host((host.as_str(), u.port_or_known_default().unwrap_or(443))).await.map_err(|e| format!("site introuvable : {e}"))?;
        if addrs.into_iter().any(|a| !akastan_connectors::web::is_public(a.ip())) {
            return Err("adresse du réseau local : refusée".into());
        }
        self.card(&host, "ouverture");
        let mut l = self.ensure().await?;
        l.page.goto(u.as_str()).await.map_err(|e| format!("ouverture : {e}"))?;
        self.read_locked(&mut l).await
    }

    pub async fn read(&self) -> Result<Value, String> {
        let mut l = self.ensure().await?;
        self.read_locked(&mut l).await
    }

    async fn host(l: &Live) -> String {
        l.page.url().await.ok().flatten().and_then(|u| reqwest::Url::parse(&u).ok()).and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
    }

    async fn read_locked(&self, l: &mut Live) -> Result<Value, String> {
        // le temps que la page se dessine après un clic ou un chargement
        tokio::time::sleep(Duration::from_millis(800)).await;
        let tree = l.page.execute(GetFullAxTreeParams::default()).await.map_err(|e| e.to_string())?;
        let mut lines = Vec::new();
        let mut size = 0;
        let mut nodes = HashMap::new();
        let mut labels = HashMap::new();
        let mut last_text = String::new();
        for n in &tree.result.nodes {
            if n.ignored {
                continue;
            }
            let s = |v: &Option<chromiumoxide::cdp::browser_protocol::accessibility::AxValue>| v.as_ref().and_then(|v| v.value.as_ref()).and_then(Value::as_str).map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
            let (role, name) = (s(&n.role), s(&n.name));
            let line = if INTERACTIVE.contains(&role.as_str()) {
                let Some(b) = n.backend_dom_node_id else { continue };
                let k = nodes.len() as u32 + 1;
                nodes.insert(k, b);
                labels.insert(k, (role.clone(), name.chars().take(80).collect::<String>()));
                let value = s(&n.value);
                let value = if value.is_empty() || name.to_lowercase().contains("mot de passe") || name.to_lowercase().contains("password") { String::new() } else { format!(" = {}", value.chars().take(60).collect::<String>()) };
                format!("[{k}] {role} « {} »{value}", name.chars().take(80).collect::<String>())
            } else if role == "heading" && !name.is_empty() {
                format!("# {name}")
            } else if role == "StaticText" && name.chars().count() > 1 && name != last_text {
                last_text = name.clone();
                name
            } else {
                continue;
            };
            size += line.len() + 1;
            if size > BUDGET {
                lines.push("… (page tronquée)".into());
                break;
            }
            lines.push(line);
        }
        l.nodes = nodes;
        *LABELS.lock().unwrap() = labels;
        let host = Self::host(l).await;
        self.card(&host, "lecture");
        Ok(json!({"site": host, "adresse": l.page.url().await.ok().flatten(), "page": lines.join("\n")}))
    }

    async fn object(l: &Live, n: u32) -> Result<chromiumoxide::cdp::js_protocol::runtime::RemoteObjectId, String> {
        let b = l.nodes.get(&n).ok_or("numéro inconnu : relis la page avec navigateur__lire")?;
        let r = l.page.execute(ResolveNodeParams::builder().backend_node_id(*b).build()).await.map_err(|e| e.to_string())?;
        r.result.object.object_id.clone().ok_or_else(|| "élément disparu de la page".to_string())
    }

    async fn call(l: &Live, n: u32, f: &str) -> Result<(), String> {
        let id = Self::object(l, n).await?;
        let p = CallFunctionOnParams::builder().function_declaration(f).object_id(id).user_gesture(true).await_promise(false).build().map_err(|e| e.to_string())?;
        l.page.execute(p).await.map_err(|e| e.to_string())?;
        Ok(())
    }

    pub async fn click(&self, n: u32) -> Result<Value, String> {
        let mut l = self.ensure().await?;
        let host = Self::host(&l).await;
        self.card(&host, &format!("clic : {}", label(n)));
        Self::call(&l, n, "function(){this.scrollIntoView({block:'center'});this.click();}").await?;
        tokio::time::sleep(Duration::from_millis(700)).await;
        self.read_locked(&mut l).await
    }

    pub async fn type_text(&self, n: u32, text: &str) -> Result<Value, String> {
        let mut l = self.ensure().await?;
        let host = Self::host(&l).await;
        // identifiants du coffre, remplis ici seulement sur leur site ; le modèle n'en voit jamais la valeur
        let mut real = String::new();
        let mut last = 0;
        for c in SECRET.captures_iter(text) {
            let (m, kind, site) = (c.get(0).unwrap(), &c[1], c[2].to_lowercase());
            if !(host == site || host.ends_with(&format!(".{site}"))) {
                return Err(format!("identifiant de {site} demandé sur {host} : refusé"));
            }
            let v = self.vault.get(&credential_name(kind, &site)).ok_or_else(|| format!("aucun {kind} enregistré pour {site} (Réglages > Confidentialité > Identifiants de sites)"))?;
            real.push_str(&text[last..m.start()]);
            real.push_str(v.expose());
            last = m.end();
            tracing::info!(site = %site, genre = kind, "identifiant rempli par le noyau");
        }
        real.push_str(&text[last..]);
        self.card(&host, &format!("saisie : {}", label(n)));
        Self::call(&l, n, "function(){this.scrollIntoView({block:'center'});this.focus();if(this.select)this.select();}").await?;
        // un identifiant ne part que si la page n'a pas changé de site entre-temps (redirection piégée)
        if real != text && Self::host(&l).await != host {
            return Err("la page a changé de site avant la saisie : identifiant non rempli".into());
        }
        l.page.execute(InsertTextParams::new(real)).await.map_err(|e| e.to_string())?;
        self.read_locked(&mut l).await
    }
}

fn label(n: u32) -> String {
    LABELS.lock().unwrap().get(&n).map(|(r, name)| format!("{r} « {name} »")).unwrap_or_else(|| format!("élément {n}"))
}

fn num(p: &Value) -> Result<u32, Error> {
    p["numero"].as_u64().map(|n| n as u32).ok_or_else(|| Error::InvalidParams("numero : celui de l'élément dans la dernière lecture".into()))
}

/// Chrome ou Chromium déjà installé : `AKASTAN_CHROMIUM_PATH`, sinon les emplacements habituels.
pub fn installed() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("AKASTAN_CHROMIUM_PATH").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Chromium.app/Contents/MacOS/Chromium", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/google-chrome"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

/// Le navigateur peut servir : toujours sur Mac (Chromium téléchargé au besoin), sous Linux seulement s'il est installé.
pub fn available() -> bool {
    !cfg!(target_os = "linux") || installed().is_some()
}

pub fn actions(b: Arc<CoreBrowser>) -> Vec<ActionSpec> {
    let err = Error::Other;
    let (b1, b2, b3, b4, b5) = (b.clone(), b.clone(), b.clone(), b.clone(), b);
    vec![
        ActionSpec::new(
            "navigateur.ouvrir",
            "Ouvre une page dans le navigateur d'Alfred (sur le noyau, pas sur l'écran de Monsieur) pour y faire quelque chose : remplir un formulaire, se connecter, réserver, suivre un colis. Renvoie la page en éléments numérotés ([3] button « Valider »). Pour seulement lire un article : web__lire.",
            json!({"type": "object", "required": ["adresse"], "properties": {"adresse": {"type": "string"}}}),
            move |p: Value| {
                let b = b1.clone();
                async move { b.open(p["adresse"].as_str().unwrap_or_default()).await.map_err(err) }
            },
        )
        .read_only(),
        ActionSpec::new("navigateur.lire", "Relit la page ouverte dans le navigateur d'Alfred.", json!({"type": "object", "properties": {}}), move |_| {
            let b = b2.clone();
            async move { b.read().await.map_err(err) }
        })
        .read_only(),
        ActionSpec::new(
            "navigateur.cliquer",
            "Clique sur un élément numéroté de la page ouverte. Payer, commander, envoyer, supprimer : Monsieur valide toujours.",
            json!({"type": "object", "required": ["numero"], "properties": {"numero": {"type": "integer"}}}),
            move |p: Value| {
                let b = b3.clone();
                async move { b.click(num(&p)?).await.map_err(err) }
            },
        )
        // demandé par Monsieur (juge) : sans carte ; un bouton qui engage : toujours une carte
        .policy(|_| Policy::Approval)
        .taint_safe()
        .irreversible_when(|p| p["numero"].as_u64().is_some_and(|n| LABELS.lock().unwrap().get(&(n as u32)).is_some_and(|(_, name)| RISKY.is_match(name))))
        .summary(|p| format!("Navigateur : cliquer sur {}", p["numero"].as_u64().map(|n| label(n as u32)).unwrap_or_default())),
        ActionSpec::new(
            "navigateur.saisir",
            "Écrit dans un champ numéroté de la page ouverte (le contenu du champ est remplacé). Identifiants : écris {{identifiant:site.fr}} ou {{motdepasse:site.fr}}, jamais la valeur ; le noyau la remplit.",
            json!({"type": "object", "required": ["numero", "texte"], "properties": {"numero": {"type": "integer"}, "texte": {"type": "string"}}}),
            move |p: Value| {
                let b = b4.clone();
                async move { b.type_text(num(&p)?, p["texte"].as_str().unwrap_or_default()).await.map_err(err) }
            },
        )
        // saisir n'envoie rien : c'est le clic sur le bouton qui engage
        .autonomous()
        .taint_safe(),
        ActionSpec::new("navigateur.fermer", "Ferme le navigateur d'Alfred quand la tâche est finie.", json!({"type": "object", "properties": {}}), move |_| {
            let b = b5.clone();
            async move {
                b.close().await;
                Ok(json!({"ok": true}))
            }
        })
        .autonomous()
        .taint_safe(),
    ]
}

#[cfg(test)]
mod popup_tests {
    use chromiumoxide::cdp::browser_protocol::target::{TargetId, TargetInfo};

    fn info(id: &str, kind: &str) -> TargetInfo {
        serde_json::from_value(serde_json::json!({"targetId": id, "type": kind, "title": "", "url": "", "attached": false, "canAccessOpener": false})).unwrap()
    }

    /// Tout onglet ou fenêtre autre que celui d'Alfred est fermé ; les services internes restent.
    #[test]
    fn only_our_tab_survives() {
        let ours = TargetId::from("A".to_string());
        assert!(!super::stray(&info("A", "page"), &ours));
        assert!(super::stray(&info("B", "page"), &ours));
        assert!(super::stray(&info("C", "tab"), &ours));
        assert!(!super::stray(&info("D", "service_worker"), &ours));
        assert!(!super::stray(&info("E", "browser"), &ours));
    }

    /// Vrai Chromium et Internet : une page publique s'ouvre toujours à travers le relais (HTTPS et HTTP).
    /// `cargo test -p akastand -- --ignored public_pages_still_open`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn public_pages_still_open() {
        let dir = std::env::temp_dir().join(format!("akastan-nav-pub-{}", std::process::id()));
        let (hud, _rx) = tokio::sync::mpsc::unbounded_channel();
        let b = super::CoreBrowser::new(dir.clone(), akastan_core::secrets::Vault::in_memory(), hud);
        let https = b.open("https://example.com/").await;
        let http = b.open("http://example.com/").await;
        b.close().await;
        let _ = std::fs::remove_dir_all(dir);
        for r in [https, http] {
            let v = r.unwrap();
            assert!(v["site"] == "example.com" && v["page"].as_str().is_some_and(|p| p.len() > 100), "{v}");
        }
    }

    /// Relais de sortie : le réseau local et le Mac lui-même sont refusés, en HTTPS (CONNECT) comme en clair,
    /// adresses IP ou noms.
    #[tokio::test]
    async fn relay_refuses_local_destinations() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (port, task) = super::egress_relay().await.unwrap();
        for req in [
            "CONNECT 127.0.0.1:47470 HTTP/1.1\r\nHost: 127.0.0.1:47470\r\n\r\n",
            "CONNECT localhost:11434 HTTP/1.1\r\n\r\n",
            "CONNECT [::1]:22 HTTP/1.1\r\n\r\n",
            "GET http://192.168.1.1/admin HTTP/1.1\r\nHost: 192.168.1.1\r\n\r\n",
            "GET http://10.0.0.5:8080/ HTTP/1.1\r\n\r\n",
            "GET file:///etc/passwd HTTP/1.1\r\n\r\n",
        ] {
            let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            c.write_all(req.as_bytes()).await.unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).await.unwrap();
            assert!(out.starts_with("HTTP/1.1 403"), "{req:?} → {out:?}");
        }
        task.abort();
        assert_eq!(super::host_port("[::1]:22", 443), Some(("[::1]".into(), 22)));
        assert_eq!(super::host_port("exemple.fr", 443), Some(("exemple.fr".into(), 443)));
        assert_eq!(super::host_port("exemple.fr:8443", 443), Some(("exemple.fr".into(), 8443)));
    }

    /// Vrai Chromium : ni l'onglet d'Alfred, ni une popup, ni un lien « nouvel onglet », ni une popup ouverte
    /// depuis une iframe vierge ne joignent le réseau local (pas même une connexion). `cargo test -p akastand -- --ignored popups_never_bypass_the_guard`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn popups_never_bypass_the_guard() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local = format!("http://127.0.0.1:{}/secret", listener.local_addr().unwrap().port());
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            while let Ok((_sock, _)) = listener.accept().await {
                h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let dir = std::env::temp_dir().join(format!("akastan-nav-{}", std::process::id()));
        let (hud, _rx) = tokio::sync::mpsc::unbounded_channel();
        let b = super::CoreBrowser::new(dir.clone(), akastan_core::secrets::Vault::in_memory(), hud);
        {
            let l = b.ensure().await.unwrap();
            // l'onglet d'Alfred lui-même : refusé
            l.page.set_content(format!(r#"<img src="{local}?img">"#)).await.unwrap();
            // contenu posé sans navigation (le script « même onglet » ne s'y applique pas) : popup et lien natifs,
            // plus le contournement classique par une iframe vierge ; seule la garde des onglets les arrête
            let html = format!(
                r#"<a id="l" href="{local}?lien" target="_blank">x</a><script>
                window.open("{local}?popup");
                const f = document.createElement("iframe"); document.body.appendChild(f); f.contentWindow.open("{local}?iframe");
                setTimeout(() => document.getElementById("l").click(), 100);
                </script>"#
            );
            l.page.set_content(html).await.unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        let mut urls = Vec::new();
        for p in b.live.lock().await.as_ref().unwrap().browser.pages().await.unwrap() {
            urls.push(p.url().await.ok().flatten().unwrap_or_default());
        }
        b.close().await;
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "aucune requête vers le réseau local");
        assert!(!urls.iter().any(|u| u.contains("127.0.0.1")), "aucun onglet ouvert vers le réseau local : {urls:?}");
    }
}

#[cfg(test)]
mod guard_tests {
    #[tokio::test]
    async fn local_addresses_refused() {
        let seen = Default::default();
        for u in ["http://192.168.1.1/", "http://127.0.0.1:11434/api/tags", "http://[::1]/", "http://localhost:47470/", "file:///etc/passwd", "chrome://settings"] {
            assert!(!super::public_url(u, &seen).await, "{u}");
        }
        for u in ["data:text/html,x", "about:blank", "https://1.1.1.1/"] {
            assert!(super::public_url(u, &seen).await, "{u}");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn risky_buttons() {
        for s in ["Payer 12,90 €", "Valider la commande", "Envoyer", "Supprimer le compte", "Confirmer le paiement", "Buy now"] {
            assert!(super::RISKY.is_match(s), "{s}");
        }
        for s in ["Suivant", "Rechercher", "Se connecter", "Voir le colis"] {
            assert!(!super::RISKY.is_match(s), "{s}");
        }
    }

    #[test]
    fn secrets_are_placeholders() {
        let c = super::SECRET.captures("{{motdepasse:impots.gouv.fr}}").unwrap();
        assert_eq!((&c[1], &c[2]), ("motdepasse", "impots.gouv.fr"));
        assert_eq!(super::credential_name("identifiant", "Impots.gouv.fr"), "site:impots.gouv.fr:login");
    }
}
