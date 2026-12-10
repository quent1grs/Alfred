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
            let mut cfg = BrowserConfig::builder().chrome_executable(exe).window_size(1280, 900).request_timeout(Duration::from_secs(30)).arg("--lang=fr-FR");
            if cfg!(target_os = "linux") {
                // service systemd (NoNewPrivileges) : pas de bac à sable setuid de Chromium
                cfg = cfg.no_sandbox().arg("--disable-dev-shm-usage");
            }
            // profil gardé dans le dossier du profil (/var/lib/akastand/navigateur/profil sur un serveur) : les sessions
            // des sites tiennent après un redémarrage, et chaque membre a le sien
            cfg = cfg.user_data_dir(self.dir.join("profil"));
            let cfg = cfg.build()?;
            let (browser, mut handler) = Browser::launch(cfg).await.map_err(|e| format!("lancement du navigateur : {e}"))?;
            let handler = tokio::spawn(async move { while handler.next().await.is_some() {} });
            let page = browser.new_page("about:blank").await.map_err(|e| e.to_string())?;
            let guard = match guard_network(page.clone()).await {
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
            *g = Some(Live { browser, page, handler, guard, nodes: HashMap::new() });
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
