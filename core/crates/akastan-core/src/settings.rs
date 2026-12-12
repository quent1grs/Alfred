//! Réglages non secrets d'Akastan : `settings.toml` dans le dossier de configuration du système
//! (macOS : `~/Library/Application Support/fr.Akastan.Akastan`, Windows : `%APPDATA%\Akastan\Akastan\config`,
//! Linux : `~/.config/akastan`). Les secrets sont dans le trousseau ([`crate::secrets`]).

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::llm::SensitivePolicy;

static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_-]{0,31}$").unwrap());
static ENV_VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_-]{0,63}$").unwrap());
static HHMM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([01]?\d|2[0-3]):[0-5]\d$").unwrap());

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub general: General,
    pub brain: Brain,
    pub providers: Vec<Provider>,
    pub mcp: Vec<McpServer>,
    pub mail: Mail,
    pub calendar: Calendar,
    pub bank: Bank,
    pub github: Github,
    pub voice: Voice,
    pub phone: Phone,
    pub finance: Finance,
    pub antispam: AntiSpam,
    pub hud: Hud,
    pub markets: Markets,
    pub alarms: Alarms,
    pub search: Search,
    pub maps: Maps,
    pub messages: Messages,
    pub text: TextChannel,
    pub learning: Learning,
    pub browser: BrowserSites,
}

/// Navigateur du noyau : sites dont les identifiants sont au coffre (`site:<site>:login`, `site:<site>:password`),
/// remplis par le noyau sur ce site seulement, jamais montrés au modèle.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserSites {
    pub sites: Vec<String>,
}

/// Période d'apprentissage du début : Alfred regarde tout ce que fait Monsieur sur le Mac, sans qu'il ait à le
/// demander, pour apprendre ses habitudes et sa façon de faire. Terminée quand `learned_days` atteint `days`.
/// ⚠️ Pendant la période, le texte des champs ordinaires est relevé (jamais celui d'un champ secret), gardé
/// chiffré sur le noyau, résumé chaque nuit par le modèle de la nuit puis effacé.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Learning {
    /// Monsieur peut la mettre en pause (Réglages > Général, ou à la voix).
    pub enabled: bool,
    /// Journées actives à observer pour avoir « entièrement appris ».
    pub days: u32,
    /// Journées actives déjà apprises (tenu par le noyau, la nuit).
    pub learned_days: u32,
    /// Apps jamais relevées (noms tels que dans le Dock ; comparaison sans casse, nom partiel admis).
    pub exclude_apps: Vec<String>,
}

impl Default for Learning {
    fn default() -> Self {
        Self { enabled: true, days: 14, learned_days: 0, exclude_apps: vec!["1Password".into(), "Trousseaux d'accès".into(), "Keychain Access".into()] }
    }
}

impl Learning {
    /// La période court encore (active et pas terminée).
    pub fn running(&self) -> bool {
        self.enabled && self.learned_days < self.days
    }
    /// Geste dans une app exclue (jamais gardé).
    pub fn excluded(&self, app: &str) -> bool {
        let app = app.to_lowercase();
        !app.is_empty() && self.exclude_apps.iter().map(|x| x.trim().to_lowercase()).any(|x| !x.is_empty() && app.contains(&x))
    }
    /// Avancement, de 0 à 1.
    pub fn progress(&self) -> f32 {
        if self.days == 0 { 1.0 } else { (self.learned_days as f32 / self.days as f32).min(1.0) }
    }
}

/// Canal écrit quand Monsieur n'est pas devant le Mac, porté par le noyau (iMessage, ou SMS quand il écrit en
/// SMS). Phrase secrète d'abord (la même qu'au téléphone) ; un seul expéditeur écouté.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextChannel {
    /// iMessage : numéro ou adresse Apple de Monsieur, seul expéditeur lu (vide : canal fermé). ⚠️ Le noyau a
    /// besoin de l'accès complet au disque pour lire les messages reçus.
    pub imessage_from: String,
}

/// Messages envoyés par Alfred (app Messages du Mac).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Messages {
    /// Contacts sans iPhone (noms ou numéros) : toujours en SMS, jamais en iMessage.
    pub sms_contacts: Vec<String>,
}

/// Cartes : serveurs OpenStreetMap pour les adresses (Nominatim), les itinéraires (OSRM) et les lieux autour
/// (Overpass) ; serveurs publics par défaut, remplaçables par les vôtres. Transports en commun : Navitia (clé
/// gratuite, `names::NAVITIA_API_KEY`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Maps {
    pub nominatim_url: String,
    /// `{profil}` devient car, bike ou foot.
    pub osrm_url: String,
    pub overpass_url: String,
    /// Adresse de contact envoyée à Nominatim (sa charte d'usage la demande ; vide : aucune).
    pub contact: String,
}

impl Default for Maps {
    fn default() -> Self {
        Self {
            nominatim_url: "https://nominatim.openstreetmap.org".into(),
            osrm_url: "https://routing.openstreetmap.de/routed-{profil}".into(),
            overpass_url: "https://overpass-api.de/api/interpreter".into(),
            contact: String::new(),
        }
    }
}

/// Moteurs de recherche web d'Alfred, essayés dans l'ordre (le suivant prend le relais si l'un échoue).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Search {
    pub engines: Vec<SearchEngine>,
}

/// Un moteur de recherche décrit par son API : n'importe lequel (modèles prêts pour les plus courants).
///
/// `{q}` est remplacé par la requête (encodée pour l'adresse, échappée pour le corps JSON), `{key}` par la clé du
/// coffre (`search:<id>`). Les champs de résultat sont des chemins pointés (`web.results`, `title`) ; un chemin
/// qui traverse une liste en joint les valeurs (`extra_snippets.chunk`), et `a+b` concatène plusieurs champs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchEngine {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    /// GET ou POST.
    pub method: String,
    /// Adresse avec `{q}` (et éventuellement `{key}`).
    pub url: String,
    /// Corps JSON d'un POST (avec `{q}`).
    pub body: String,
    /// En-tête d'authentification (vide : aucun, ou clé dans l'adresse) et sa valeur (« Bearer {key} »).
    pub auth_header: String,
    pub auth_value: String,
    /// Le moteur demande une clé.
    pub needs_key: bool,
    /// Chemin de la liste de résultats, puis des champs de chaque résultat.
    pub results: String,
    pub title: String,
    pub link: String,
    pub snippet: String,
    pub image: String,
}

impl Default for SearchEngine {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            enabled: true,
            method: "GET".into(),
            url: "https://".into(),
            body: String::new(),
            auth_header: String::new(),
            auth_value: String::new(),
            needs_key: false,
            results: "results".into(),
            title: "title".into(),
            link: "url".into(),
            snippet: "snippet".into(),
            image: String::new(),
        }
    }
}

/// Modèles prêts : (identifiant, nom, aide).
pub const SEARCH_PRESETS: [(&str, &str, &str); 9] = [
    ("brave", "Brave Search", "Clé : api-dashboard.search.brave.com (offre gratuite)."),
    ("staan", "Staan", "Index européen, données dans l'UE. Clé : staan.ai."),
    ("searxng", "SearXNG", "Métamoteur libre, sur votre instance (format JSON activé) ; sans clé."),
    ("tavily", "Tavily", "Recherche pensée pour les assistants. Clé : app.tavily.com."),
    ("serper", "Google (Serper)", "Résultats Google. Clé : serper.dev."),
    ("google", "Google (Programmable Search)", "Clé et identifiant de moteur (cx) : programmablesearchengine.google.com ; remplacez VOTRE_CX dans l'adresse."),
    ("kagi", "Kagi", "Clé : kagi.com/settings?p=api."),
    ("exa", "Exa", "Recherche sémantique. Clé : dashboard.exa.ai."),
    ("custom", "Autre moteur", "Décrivez son API : adresse avec {q}, authentification, chemins des résultats."),
];

impl SearchEngine {
    /// Moteur prêt à l'emploi (sauf « custom », à décrire).
    pub fn preset(kind: &str) -> Self {
        let label = SEARCH_PRESETS.iter().find(|p| p.0 == kind).map_or("Autre moteur", |p| p.1).to_string();
        let base = Self { id: kind.to_string(), label, ..Self::default() };
        let s = |v: &str| v.to_string();
        match kind {
            "brave" => Self { url: s("https://api.search.brave.com/res/v1/web/search?q={q}&count=6&search_lang=fr&country=FR&safesearch=moderate"), auth_header: s("X-Subscription-Token"), auth_value: s("{key}"), needs_key: true, results: s("web.results"), snippet: s("description"), image: s("thumbnail.src"), ..base },
            "staan" => Self { url: s("https://api.staan.ai/v2/search/web?q={q}&market=fr-FR&extra_snippets=true&max_snippets=2"), auth_header: s("Authorization"), auth_value: s("Bearer {key}"), needs_key: true, results: s("web.results"), snippet: s("snippet+extra_snippets.chunk"), image: s("thumbnail.src"), ..base },
            "searxng" => Self { url: s("https://searx.example.org/search?q={q}&format=json&language=fr"), results: s("results"), snippet: s("content"), image: s("thumbnail"), ..base },
            "tavily" => Self { method: s("POST"), url: s("https://api.tavily.com/search"), body: s(r#"{"query":"{q}","max_results":6}"#), auth_header: s("Authorization"), auth_value: s("Bearer {key}"), needs_key: true, results: s("results"), snippet: s("content"), ..base },
            "serper" => Self { method: s("POST"), url: s("https://google.serper.dev/search"), body: s(r#"{"q":"{q}","gl":"fr","hl":"fr","num":6}"#), auth_header: s("X-API-KEY"), auth_value: s("{key}"), needs_key: true, results: s("organic"), link: s("link"), image: s("imageUrl"), ..base },
            "google" => Self { url: s("https://www.googleapis.com/customsearch/v1?key={key}&cx=VOTRE_CX&q={q}&num=6&hl=fr"), needs_key: true, results: s("items"), link: s("link"), image: s("pagemap.cse_image.src"), ..base },
            "kagi" => Self { url: s("https://kagi.com/api/v0/search?q={q}&limit=6"), auth_header: s("Authorization"), auth_value: s("Bot {key}"), needs_key: true, results: s("data"), image: s("thumbnail.url"), ..base },
            "exa" => Self { method: s("POST"), url: s("https://api.exa.ai/search"), body: s(r#"{"query":"{q}","numResults":6,"contents":{"highlights":true}}"#), auth_header: s("x-api-key"), auth_value: s("{key}"), needs_key: true, results: s("results"), snippet: s("highlights"), image: s("image"), ..base },
            _ => Self { id: s("moteur"), ..base },
        }
    }

    /// Nom du secret qui porte sa clé (les anciennes clés Brave et Staan restent valables).
    pub fn key_name(&self) -> String {
        match self.id.as_str() {
            "brave" => crate::secrets::names::BRAVE_API_KEY.into(),
            "staan" => crate::secrets::names::STAAN_API_KEY.into(),
            id => format!("search:{id}"),
        }
    }

    /// Adresse refusée : ni HTTPS ni la machine du noyau.
    pub fn check(&self) -> std::result::Result<(), String> {
        if !ID.is_match(&self.id) {
            return Err(format!("identifiant de moteur invalide : {} (minuscules, chiffres, - ou _)", self.id));
        }
        let url = self.url.trim();
        if !url.starts_with("https://") && !crate::llm::is_local_url(url) {
            return Err(format!("{} : HTTPS obligatoire", self.label));
        }
        if url.contains('@') {
            return Err(format!("{} : pas d'identifiants dans l'adresse", self.label));
        }
        if !url.contains("{q}") && !self.body.contains("{q}") {
            return Err(format!("{} : {{q}} (la requête) doit figurer dans l'adresse ou le corps", self.label));
        }
        if !matches!(self.method.as_str(), "GET" | "POST") {
            return Err(format!("{} : méthode GET ou POST", self.label));
        }
        if self.method == "POST" && !self.body.trim().is_empty() && serde_json::from_str::<serde_json::Value>(&self.body.replace("{q}", "x").replace("{key}", "x")).is_err() {
            return Err(format!("{} : corps JSON invalide", self.label));
        }
        if !self.auth_header.is_empty() && !self.auth_header.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(format!("{} : nom d'en-tête invalide", self.label));
        }
        if self.link.trim().is_empty() {
            return Err(format!("{} : chemin de l'adresse des résultats manquant", self.label));
        }
        Ok(())
    }
}

/// Rappels et alarmes : tout couper, suspendre jusqu'à une heure, sonnerie, report, copie dans Rappels d'Apple.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Alarms {
    /// Interrupteur général : faux, aucune alarme ne sonne et aucun rappel n'est dit (gardés pour le débrief).
    pub enabled: bool,
    /// « Ne pas déranger » jusqu'à cette date (RFC 3339 ; vide = pas de pause).
    pub paused_until: String,
    /// Report proposé (minutes).
    pub snooze_min: u32,
    /// Nombre de sonneries (une par minute) avant d'abandonner.
    pub repeats: u8,
    /// Sans réponse après les sonneries : Alfred appelle.
    pub call_if_unanswered: bool,
    /// Copie des rappels dans l'app Rappels d'Apple (noyau sur Mac) : notification sur l'iPhone.
    pub apple_reminders: bool,
}

impl Default for Alarms {
    fn default() -> Self {
        Self { enabled: true, paused_until: String::new(), snooze_min: 10, repeats: 3, call_if_unanswered: true, apple_reminders: false }
    }
}

impl Alarms {
    /// Fin de la pause en cours, s'il y en a une.
    pub fn paused(&self, now: chrono::DateTime<chrono::Utc>) -> Option<chrono::DateTime<chrono::Utc>> {
        chrono::DateTime::parse_from_rfc3339(self.paused_until.trim()).ok().map(|d| d.with_timezone(&chrono::Utc)).filter(|d| *d > now)
    }
    /// Rien ne doit sonner maintenant.
    pub fn silenced(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        !self.enabled || self.paused(now).is_some()
    }
}

/// Marchés suivis (symboles Yahoo Finance : « AIR.PA », « ^FCHI », « EURUSD=X », « BTC-EUR »).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Markets {
    pub watchlist: Vec<String>,
    /// Variation du jour (%) qui fait remonter une valeur au Vigile.
    pub alert_pct: f64,
}

impl Default for Markets {
    fn default() -> Self {
        Self { watchlist: Vec::new(), alert_pct: 5.0 }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            general: General::default(),
            brain: Brain::default(),
            providers: Provider::defaults(),
            mcp: Vec::new(),
            mail: Mail::default(),
            calendar: Calendar::default(),
            bank: Bank::default(),
            github: Github::default(),
            voice: Voice::default(),
            phone: Phone::default(),
            finance: Finance::default(),
            antispam: AntiSpam::default(),
            hud: Hud::default(),
            markets: Markets::default(),
            search: Search::default(),
            maps: Maps::default(),
            messages: Messages::default(),
            text: TextChannel::default(),
            learning: Learning::default(),
            browser: BrowserSites::default(),
            alarms: Alarms::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    pub user_name: String,
    /// Prénom, formule (« monsieur », « madame », « prenom ») et ambiance (0 à 3) : choisis à l'accueil,
    /// gardés ici pour que chaque appareil de la personne les retrouve.
    pub first_name: String,
    pub address_form: String,
    pub ambience: u8,
    pub timezone: String,
    /// Ville pour la météo (seule la ville est envoyée à Open-Meteo).
    pub home_city: String,
    /// Point de départ des trajets (envoyé à OpenStreetMap seulement au calcul d'un trajet ; vide = la ville).
    pub home_address: String,
    /// Heures calmes : aucune alerte ne réveille (elles attendent le matin) ; alarmes et appels demandés sonnent.
    pub quiet_start: u8,
    pub quiet_end: u8,
    /// Briefing du matin (« HH:MM », vide = désactivé).
    pub briefing_time: String,
    /// Absent après ce temps sans activité sur aucun appareil (minutes) : Alfred appelle au lieu de parler.
    pub away_after_min: u32,
    /// Manifeste de mise à jour signé (HTTPS ; vide = pas de vérification).
    pub update_url: String,
    /// macOS : le Mac ne se met pas en veille tant qu'il est sur secteur (`caffeinate -s`), pour que briefing,
    /// débrief, alarmes et veilles arrivent à l'heure. Un peu plus d'énergie ; l'écran s'éteint comme d'habitude.
    pub keep_awake_on_ac: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            user_name: "Monsieur".into(),
            first_name: String::new(),
            address_form: String::new(),
            ambience: 0,
            timezone: "Europe/Paris".into(),
            home_city: String::new(),
            home_address: String::new(),
            quiet_start: 23,
            quiet_end: 7,
            briefing_time: "07:30".into(),
            away_after_min: 10,
            update_url: String::new(),
            keep_awake_on_ac: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Brain {
    /// Fournisseur qui fait parler Alfred (identifiant d'un [`Provider`]).
    pub voice_provider: String,
    /// Fournisseur local pour le Vigile et les données sensibles (doit être un Ollama local).
    pub local_provider: String,
    pub vigile_model: String,
    pub sensitive_policy: SensitivePolicy,
    pub timeout_secs: u64,
    /// Conversation au téléphone (vide : comme à la maison).
    pub phone_provider: String,
    /// Résumés et rangement de la nuit (local par défaut : les transcriptions ne sortent pas).
    pub night_provider: String,
    /// Garder une session du cerveau prête d'avance (≈ 150 Mo en permanence ; ~1–3 s gagnées).
    pub warm_session: bool,
    /// Cerveau fort (identifiant d'un [`Provider`]) que le cerveau de la conversation appelle pour une tâche qui
    /// demande de la réflexion (outil `cerveau_fort`). Vide : pas de cerveau fort, la conversation fait tout.
    pub heavy_provider: String,
    /// Plafond mensuel (dollars, équivalent API) au-delà duquel les veilles s'arrêtent jusqu'au mois suivant ;
    /// les conversations continuent. 0 = pas de plafond.
    pub monthly_budget_usd: f64,
}

impl Default for Brain {
    fn default() -> Self {
        Self {
            // rien d'imposé : tout reste local tant que l'administrateur n'a pas choisi un fournisseur en ligne
            voice_provider: "local".into(),
            local_provider: "local".into(),
            vigile_model: "qwen3:8b".into(),
            sensitive_policy: SensitivePolicy::Ask,
            timeout_secs: 120,
            phone_provider: String::new(),
            night_provider: "local".into(),
            warm_session: false,
            heavy_provider: String::new(),
            monthly_budget_usd: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Le programme `claude` (abonnement Claude), sans outils intégrés.
    ClaudeCli,
    /// N'importe quelle API compatible OpenAI (`/v1/chat/completions`) : Eden AI, Mistral, OpenRouter, LM Studio…
    OpenAi,
    /// Ollama (local uniquement).
    Ollama,
    /// API Messages d'Anthropic en direct (clé d'API) : modèles Claude sans le programme `claude`.
    Anthropic,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub label: String,
    pub kind: ProviderKind,
    #[serde(default)]
    pub base_url: String,
    pub model: String,
    /// `true` : le fournisseur tourne sur la machine ou le réseau local (données sensibles permises).
    #[serde(default)]
    pub local: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Réflexion avant de répondre (`reasoning_effort` des API compatibles OpenAI : « none », « low »…). Vide :
    /// non envoyé, le fournisseur décide. Moins de réflexion, premier mot plus tôt.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning_effort: String,
}

/// Comment Akastan s'authentifie auprès d'un serveur MCP distant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum McpAuth {
    /// Pas encore détectée.
    #[default]
    Auto,
    /// Le serveur répond sans authentification.
    None,
    /// Clé fixe (coffre : `mcp:<nom>:__key`) envoyée dans `header`, précédée de `prefix` (« Bearer »).
    Key { header: String, prefix: String },
    /// Clé fixe (coffre : `mcp:<nom>:__key`) ajoutée à l'adresse en paramètre `param` (API REST).
    Query { param: String },
    /// OAuth 2.1 (jetons dans le coffre : `mcp:<nom>:__oauth`, renouvelés seuls).
    Oauth,
}

fn yes() -> bool {
    true
}

impl Provider {
    pub fn defaults() -> Vec<Provider> {
        vec![
            Provider {
                id: "claude".into(),
                label: "Claude (abonnement)".into(),
                kind: ProviderKind::ClaudeCli,
                base_url: String::new(),
                model: "claude-sonnet-5-5".into(),
                local: false,
                enabled: true,
                reasoning_effort: String::new(),
            },
            Provider {
                id: "local".into(),
                label: "Ollama (local)".into(),
                kind: ProviderKind::Ollama,
                base_url: "http://127.0.0.1:11434".into(),
                model: "qwen3:8b".into(),
                local: true,
                enabled: true,
                reasoning_effort: String::new(),
            },
        ]
    }

    /// La clé d'API, si ce fournisseur en a une, est dans le coffre sous [`crate::secrets::provider_key`].
    pub fn needs_key(&self) -> bool {
        (self.kind == ProviderKind::OpenAi && !self.local) || self.kind == ProviderKind::Anthropic
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case")]
pub enum McpTransport {
    /// Programme lancé par Akastan ; `env` liste les variables dont la valeur est dans le coffre.
    Stdio { command: String, #[serde(default)] args: Vec<String>, #[serde(default)] env: Vec<String> },
    /// Serveur MCP distant (HTTP « streamable ») ; `headers` liste les en-têtes dont la valeur est dans le coffre.
    Http { url: String, #[serde(default)] headers: Vec<String> },
    /// API REST décrite par un fichier OpenAPI (`spec`, JSON ou YAML) : chaque opération devient un outil.
    /// `base_url` remplace l'adresse annoncée par le fichier ; `client_id` : application OAuth 2 déclarée chez le
    /// fournisseur (son secret éventuel est dans le coffre, `mcp:<nom>:__client_secret`).
    Rest {
        spec: String,
        #[serde(default)]
        base_url: String,
        #[serde(default)]
        client_id: String,
    },
}

impl McpTransport {
    pub fn is_rest(&self) -> bool {
        matches!(self, McpTransport::Rest { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServer {
    pub name: String,
    #[serde(flatten)]
    pub transport: McpTransport,
    /// Contenu sensible par défaut : il ne part jamais vers un modèle cloud sans feu vert.
    #[serde(default = "yes")]
    pub sensitive: bool,
    /// Outils utilisables sans validation (les autres demandent l'accord de Monsieur).
    #[serde(default)]
    pub autonomous_tools: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Authentification d'un serveur distant, détectée à partir de son adresse.
    #[serde(default)]
    pub auth: McpAuth,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mail {
    /// Adresse Gmail ouverte par mot de passe d'application (connexion manuelle, IMAP).
    pub gmail_address: String,
    /// Expéditeurs traités comme du courrier ordinaire (pas d'analyse approfondie).
    pub standard_senders: Vec<String>,
    /// Comptes Google reliés par OAuth (« Connecter un compte Google »), dans l'ordre : le premier dont les mails
    /// sont suivis est la boîte principale (recherche, brouillons, envois).
    pub google_accounts: Vec<GoogleAccount>,
}

impl Default for Mail {
    fn default() -> Self {
        Self {
            gmail_address: String::new(),
            standard_senders: vec!["notifications@github.com".into(), "noreply@github.com".into()],
            google_accounts: Vec::new(),
        }
    }
}

impl Mail {
    /// Adresse de Monsieur : le premier compte Google dont les mails sont suivis, sinon l'adresse manuelle.
    pub fn primary_address(&self) -> String {
        self.google_accounts.iter().find(|a| a.mail).map(|a| a.email.clone()).unwrap_or_else(|| self.gmail_address.clone())
    }
}

/// Compte Google relié : ses jetons sont dans le coffre du profil ([`crate::secrets::google_key`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GoogleAccount {
    pub email: String,
    /// Mails suivis (Vigile et factures).
    pub mail: bool,
    /// Agenda Google lu.
    pub calendar: bool,
}

impl Default for GoogleAccount {
    fn default() -> Self {
        Self { email: String::new(), mail: true, calendar: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarSource {
    /// Agenda du Mac s'il est autorisé, sinon iCal.
    #[default]
    Auto,
    Mac,
    Ics,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Calendar {
    pub source: CalendarSource,
    pub mac_exclude: Vec<String>,
}

impl Default for Calendar {
    fn default() -> Self {
        Self { source: CalendarSource::Auto, mac_exclude: vec!["Birthdays".into(), "Anniversaires".into()] }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bank {
    pub account_ids: Vec<String>,
    /// Identifiant de l'application Enable Banking (sa clé privée est dans le trousseau).
    pub enablebanking_app_id: String,
    /// DSP2 : la plupart des banques limitent à 4 lectures par jour et par compte.
    pub poll_minutes: u32,
}

impl Default for Bank {
    fn default() -> Self {
        Self { account_ids: Vec::new(), enablebanking_app_id: String::new(), poll_minutes: 360 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Github {
    pub login: String,
    pub poll_minutes: u32,
    /// Port local des webhooks (0 = désactivé). Signature HMAC obligatoire.
    pub webhook_port: u16,
}

impl Default for Github {
    fn default() -> Self {
        Self { login: String::new(), poll_minutes: 10, webhook_port: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Voice {
    pub elevenlabs_voice_id: String,
    pub elevenlabs_model: String,
    /// Volume de la voix (0.0 – 1.0).
    pub gain: f32,
    /// « Alfred » réveille l'assistant (écoute locale, à la maison seulement).
    pub wake_word: bool,
    /// Interruption forcée sans annulation d'écho (avec un casque) ; avec elle, toujours possible.
    pub local_barge_in: bool,
    /// Silence après lequel la conversation sur le Mac se termine.
    pub local_idle_secs: u32,
    /// Reconnaissance après la phrase secrète : ElevenLabs Scribe ou Whisper local tout l'appel.
    pub stt_after_unlock: SttMode,
    /// Transcription sur l'appareil : `auto` (selon la machine), `turbo` (Whisper large-v3-turbo), `small`, ou
    /// `scribe` (ElevenLabs, via le noyau : la phrase quitte l'appareil après « Alfred »).
    pub stt_device: String,
    /// Fin de parole : `smart_turn` (sémantique, local) ou `silence`.
    pub endpoint: String,
    /// Libérer le gros modèle de transcription de l'appareil après 10 min sans conversation (≈ 1 Go rendu,
    /// ≈ 1 s de plus sur la demande suivante).
    pub unload_idle: bool,
    /// Mode open space (phase 6.4) : mot « Alfred » soumis à l'empreinte de la voix, réponses vocales courtes,
    /// alertes en cartes silencieuses, interruption au casque seulement sans empreinte.
    pub open_space: bool,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            elevenlabs_voice_id: String::new(),
            elevenlabs_model: "eleven_flash_v2_5".into(),
            gain: 0.85,
            wake_word: true,
            local_barge_in: false,
            local_idle_secs: 25,
            stt_after_unlock: SttMode::Local,
            stt_device: "auto".into(),
            endpoint: "smart_turn".into(),
            unload_idle: false,
            open_space: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttMode {
    Elevenlabs,
    #[default]
    Local,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phone {
    /// Compte Linphone appelé en premier (ex. `pseudo@sip.linphone.org`).
    pub linphone_to: String,
    /// Ligne OVH de secours, si Linphone ne répond pas.
    pub ovh_login: String,
    pub ovh_domain: String,
    pub ovh_proxy: String,
    pub ovh_number: String,
    /// Seul numéro de portable appelé (+33…).
    pub mobile_to: String,
    /// Compte SMS OVH (`sms-ab12345-1`) : envoi du code qui vérifie le numéro.
    pub sms_service: String,
    pub ring_seconds: u32,
    pub max_minutes: u32,
    /// Débrief quotidien par téléphone (« HH:MM », vide = désactivé).
    pub debrief_time: String,
}

impl Default for Phone {
    fn default() -> Self {
        Self {
            linphone_to: String::new(),
            ovh_login: String::new(),
            ovh_domain: String::new(),
            ovh_proxy: String::new(),
            ovh_number: String::new(),
            mobile_to: String::new(),
            sms_service: String::new(),
            ring_seconds: 45,
            max_minutes: 10,
            debrief_time: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Finance {
    pub treasury_threshold: f64,
    pub horizon_days: u32,
    pub currency: String,
}

impl Default for Finance {
    fn default() -> Self {
        Self { treasury_threshold: 200.0, horizon_days: 10, currency: "EUR".into() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AntiSpam {
    pub notify_cooldown_min: u32,
    pub call_cooldown_min: u32,
}

impl Default for AntiSpam {
    fn default() -> Self {
        Self { notify_cooldown_min: 120, call_cooldown_min: 30 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hud {
    /// Écran du HUD (0 = écran principal).
    pub display: u32,
    /// Délai avant que le HUD disparaisse une fois la conversation finie.
    /// Plus utilisé (phase 4 : le HUD part avec Alfred, persistance apprise) ; gardé pour relire les anciens réglages.
    pub hide_after_secs: u32,
}

impl Default for Hud {
    fn default() -> Self {
        Self { display: 0, hide_after_secs: 8 }
    }
}

/// Préfixe des serveurs MCP personnels : réglés par la personne, en HTTPS seulement, clés dans son coffre.
pub const PERSONAL_MCP: &str = "moi-";

pub fn is_personal_mcp(name: &str) -> bool {
    name.starts_with(PERSONAL_MCP)
}

impl Settings {
    /// Reprend de `from` tout ce qui appartient au serveur (l'administrateur le règle, les membres non) :
    /// modèles et fournisseurs, serveurs MCP, cartes, recherche, ligne téléphonique,
    /// mise à jour et veille. Le reste (prénom, voix, e-mails, numéro, rappels…) est personnel.
    pub fn adopt_server(&mut self, from: &Settings) {
        self.brain = from.brain.clone();
        self.providers = from.providers.clone();
        // MCP : ceux du serveur viennent de l'administrateur, ceux de la personne (« moi-… ») restent
        let mine: Vec<McpServer> = self.mcp.iter().filter(|m| is_personal_mcp(&m.name)).cloned().collect();
        self.mcp = from.mcp.iter().filter(|m| !is_personal_mcp(&m.name)).cloned().chain(mine).collect();
        self.maps = from.maps.clone();
        self.search = from.search.clone();
        self.general.update_url = from.general.update_url.clone();
        self.general.keep_awake_on_ac = from.general.keep_awake_on_ac;
        let (p, f) = (&mut self.phone, &from.phone);
        p.ovh_login = f.ovh_login.clone();
        p.ovh_domain = f.ovh_domain.clone();
        p.ovh_proxy = f.ovh_proxy.clone();
        p.ovh_number = f.ovh_number.clone();
        p.sms_service = f.sms_service.clone();
        p.max_minutes = f.max_minutes;
    }

    /// Mêmes réglages du serveur que `other` ?
    pub fn same_server(&self, other: &Settings) -> bool {
        let mut a = self.clone();
        a.adopt_server(other);
        a == *self
    }

    /// Copie montrée à un membre : la partie serveur remise aux valeurs par défaut (rien de l'administrateur ne sort).
    pub fn for_member(&self) -> Settings {
        let mut s = self.clone();
        s.adopt_server(&Settings::default());
        s
    }

    /// Dossier de configuration du système pour Akastan.
    pub fn config_dir() -> Result<PathBuf> {
        directories::ProjectDirs::from("fr", "Akastan", "Akastan")
            .map(|d| d.config_dir().to_path_buf())
            .ok_or_else(|| Error::Config("dossier de configuration introuvable".into()))
    }

    /// Dossier des données (base chiffrée, modèles).
    pub fn data_dir() -> Result<PathBuf> {
        directories::ProjectDirs::from("fr", "Akastan", "Akastan")
            .map(|d| d.data_dir().to_path_buf())
            .ok_or_else(|| Error::Config("dossier de données introuvable".into()))
    }

    pub fn default_path() -> Result<PathBuf> {
        Ok(Self::config_dir()?.join("settings.toml"))
    }

    /// Lit le fichier ; valeurs par défaut s'il n'existe pas encore.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(s) => {
                let settings: Settings = toml::from_str(&s).map_err(|e| Error::Config(e.message().to_string()))?;
                settings.validate()?;
                Ok(settings)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Écriture atomique (fichier temporaire puis renommage), lisible par l'utilisateur seul.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let text = toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))?;
        let dir = path.parent().ok_or_else(|| Error::Config("chemin invalide".into()))?;
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Fournisseur en ligne choisi par l'administrateur : celui de la conversation s'il l'est déjà, sinon le
    /// premier actif de la liste (aucun nom de fournisseur imposé).
    pub fn cloud_choice(&self) -> Option<String> {
        let cloud = |p: &Provider| p.enabled && p.kind != ProviderKind::Ollama && !p.local;
        if self.provider(&self.brain.voice_provider).is_some_and(cloud) {
            return Some(self.brain.voice_provider.clone());
        }
        self.providers.iter().find(|p| cloud(p)).map(|p| p.id.clone())
    }

    /// Un fournisseur retiré : chaque besoin qui s'en servait revient au modèle local.
    pub fn forget_provider(&mut self, id: &str) {
        self.providers.retain(|p| p.id != id);
        let local = self.brain.local_provider.clone();
        for need in [&mut self.brain.voice_provider, &mut self.brain.night_provider] {
            if need == id {
                *need = local.clone();
            }
        }
        for need in [&mut self.brain.phone_provider, &mut self.brain.heavy_provider] {
            if need == id {
                need.clear();
            }
        }
    }

    /// Préréglages : `local` (rien ne sort, sauf la voix ElevenLabs si elle est choisie), `equilibre`
    /// (réglage d'origine), `qualite` (meilleurs modèles en ligne). Chaque besoin reste modifiable ensuite.
    pub fn apply_preset(&mut self, preset: &str) {
        match preset {
            "local" => {
                self.brain.voice_provider = self.brain.local_provider.clone();
                self.brain.phone_provider = String::new();
                self.brain.night_provider = self.brain.local_provider.clone();
                self.voice.stt_after_unlock = SttMode::Local;
                self.voice.stt_device = "auto".into();
            }
            "qualite" => {
                if let Some(p) = self.cloud_choice() {
                    self.brain.voice_provider = p;
                }
                self.brain.phone_provider = String::new();
                self.brain.night_provider = self.brain.local_provider.clone();
                self.voice.stt_after_unlock = SttMode::Elevenlabs;
                self.voice.stt_device = "turbo".into();
                self.brain.warm_session = true;
            }
            _ => {
                if let Some(p) = self.cloud_choice() {
                    self.brain.voice_provider = p;
                }
                self.brain.phone_provider = String::new();
                self.brain.night_provider = self.brain.local_provider.clone();
                self.voice.stt_after_unlock = SttMode::Local;
                self.voice.stt_device = "auto".into();
                self.brain.warm_session = false;
            }
        }
        self.voice.endpoint = "smart_turn".into();
    }

    /// Fournisseur de la conversation au téléphone.
    pub fn phone_provider_id(&self) -> &str {
        if self.brain.phone_provider.trim().is_empty() { &self.brain.voice_provider } else { &self.brain.phone_provider }
    }

    pub fn provider(&self, id: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.id == id && p.enabled)
    }

    /// La conversation (à la maison ou au téléphone) part vers un modèle hors de la machine : ni Ollama, ni
    /// fournisseur marqué local. Fournisseur introuvable : compté comme cloud (prudence).
    pub fn conversation_in_cloud(&self) -> bool {
        [self.brain.voice_provider.as_str(), self.phone_provider_id()]
            .iter()
            .any(|id| self.provider(id).is_none_or(|p| !(p.kind == ProviderKind::Ollama || p.local)))
    }

    pub fn tz(&self) -> chrono_tz::Tz {
        self.general.timezone.parse().unwrap_or(chrono_tz::Europe::Paris)
    }

    /// Vérifie tout ce qui vient de l'utilisateur avant de l'accepter.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::Config(m));
        for (label, u) in [("Nominatim", &self.maps.nominatim_url), ("OSRM", &self.maps.osrm_url), ("Overpass", &self.maps.overpass_url)] {
            if !u.starts_with("https://") || u.chars().any(char::is_whitespace) {
                return bad(format!("cartes : adresse {label} en https:// attendue"));
            }
        }
        if self.general.timezone.parse::<chrono_tz::Tz>().is_err() {
            return bad(format!("fuseau horaire inconnu : {}", self.general.timezone));
        }
        if self.general.quiet_start > 23 || self.general.quiet_end > 23 {
            return bad("heures calmes entre 0 et 23".into());
        }
        for (label, t) in [("briefing", &self.general.briefing_time), ("débrief", &self.phone.debrief_time)] {
            if !t.is_empty() && !HHMM.is_match(t) {
                return bad(format!("{label} : heure attendue au format HH:MM"));
            }
        }
        let mut ids = std::collections::HashSet::new();
        for p in &self.providers {
            if !ID.is_match(&p.id) {
                return bad(format!("identifiant de fournisseur invalide : {}", p.id));
            }
            if !ids.insert(&p.id) {
                return bad(format!("fournisseur en double : {}", p.id));
            }
            match p.kind {
                ProviderKind::ClaudeCli => {}
                ProviderKind::Ollama => {
                    if !crate::llm::is_local_url(&p.base_url) {
                        return bad(format!("{} : Ollama doit être à une adresse locale", p.label));
                    }
                }
                ProviderKind::Anthropic => {
                    if !p.base_url.trim().is_empty() && !p.base_url.starts_with("https://") {
                        return bad(format!("{} : HTTPS obligatoire", p.label));
                    }
                }
                ProviderKind::OpenAi => {
                    let local = crate::llm::is_local_url(&p.base_url);
                    if p.local && !local {
                        return bad(format!("{} : marqué local mais l'adresse ne l'est pas", p.label));
                    }
                    if !local && !p.base_url.starts_with("https://") {
                        return bad(format!("{} : HTTPS obligatoire pour un fournisseur distant", p.label));
                    }
                }
            }
            if p.model.trim().is_empty() {
                return bad(format!("{} : modèle manquant", p.label));
            }
        }
        // vide : aucun cerveau choisi pour l'instant (« Configurer plus tard ») ; Alfred renvoie alors vers les Réglages
        if !self.brain.voice_provider.is_empty() && self.provider(&self.brain.voice_provider).is_none() {
            return bad(format!("fournisseur d'Alfred inconnu : {}", self.brain.voice_provider));
        }
        match self.provider(&self.brain.local_provider) {
            Some(p) if p.local => {}
            _ => return bad("le fournisseur local doit exister et être local".into()),
        }
        let mut names = std::collections::HashSet::new();
        for m in &self.mcp {
            if !ID.is_match(&m.name) {
                return bad(format!("nom de serveur MCP invalide : {} (minuscules, chiffres, - ou _)", m.name));
            }
            if !names.insert(&m.name) {
                return bad(format!("serveur MCP en double : {}", m.name));
            }
            match &m.transport {
                McpTransport::Stdio { .. } if is_personal_mcp(&m.name) => {
                    return bad(format!("{} : un service personnel est une adresse HTTPS, jamais un programme lancé sur le serveur", m.name));
                }
                McpTransport::Http { url, .. } if is_personal_mcp(&m.name) && !url.starts_with("https://") => {
                    return bad(format!("{} : HTTPS obligatoire", m.name));
                }
                McpTransport::Stdio { command, env, .. } => {
                    if command.trim().is_empty() {
                        return bad(format!("{} : commande manquante", m.name));
                    }
                    if let Some(v) = env.iter().find(|v| !ENV_VAR.is_match(v)) {
                        return bad(format!("{} : variable invalide {v}", m.name));
                    }
                }
                McpTransport::Rest { spec, base_url, client_id } => {
                    let personal = is_personal_mcp(&m.name);
                    for u in [spec, base_url].into_iter().filter(|u| !u.is_empty()) {
                        if !u.starts_with("https://") && (personal || !crate::llm::is_local_url(u)) {
                            return bad(format!("{} : HTTPS obligatoire", m.name));
                        }
                    }
                    if client_id.chars().any(|c| c.is_control() || c.is_whitespace()) {
                        return bad(format!("{} : identifiant OAuth invalide", m.name));
                    }
                }
                McpTransport::Http { url, headers } => {
                    if !url.starts_with("https://") && !crate::llm::is_local_url(url) {
                        return bad(format!("{} : HTTPS obligatoire", m.name));
                    }
                    if let Some(h) = headers.iter().find(|v| !ENV_VAR.is_match(v)) {
                        return bad(format!("{} : en-tête invalide {h}", m.name));
                    }
                }
            }
        }
        let mut engines = std::collections::HashSet::new();
        for g in &self.search.engines {
            g.check().map_err(Error::Config)?;
            if !engines.insert(&g.id) {
                return bad(format!("moteur de recherche en double : {}", g.id));
            }
        }
        if !self.general.update_url.is_empty() && !self.general.update_url.starts_with("https://") {
            return bad("adresse de mise à jour : HTTPS obligatoire".into());
        }
        if !matches!(self.voice.stt_device.as_str(), "auto" | "turbo" | "small" | "scribe") {
            return bad("transcription de l'appareil : auto, turbo, small ou scribe".into());
        }
        if !matches!(self.voice.endpoint.as_str(), "smart_turn" | "silence") {
            return bad("fin de parole : smart_turn ou silence".into());
        }
        if !(0.0..=1.0).contains(&self.voice.gain) {
            return bad("volume de la voix entre 0 et 1".into());
        }
        if !self.phone.mobile_to.is_empty()
            && !self.phone.mobile_to.chars().all(|c| c.is_ascii_digit() || c == '+' || c == ' ')
        {
            return bad("numéro de portable invalide".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learning_skips_excluded_apps_and_primary_mail_follows_google() {
        let l = Learning { exclude_apps: vec!["1password".into(), " ".into()], ..Default::default() };
        assert!(l.excluded("1Password 8") && !l.excluded("Safari") && !l.excluded(""));
        let mut m = Mail { gmail_address: "manuel@x.fr".into(), ..Default::default() };
        assert_eq!(m.primary_address(), "manuel@x.fr");
        m.google_accounts = vec![GoogleAccount { email: "a@gmail.com".into(), mail: false, calendar: true }, GoogleAccount { email: "b@gmail.com".into(), ..Default::default() }];
        assert_eq!(m.primary_address(), "b@gmail.com");
    }

    #[test]
    fn server_part_is_split_from_personal_part() {
        let mut admin = Settings::default();
        admin.brain.voice_provider = "anthropic".into();
        admin.phone.ovh_login = "ligne-boite".into();
        admin.phone.mobile_to = "+33600000001".into();
        admin.general.user_name = "Admin".into();
        let mut member = Settings::default();
        member.general.user_name = "Ana".into();
        member.phone.mobile_to = "+33600000002".into();
        member.brain.voice_provider = "pirate".into();
        assert!(!member.same_server(&admin));
        member.adopt_server(&admin);
        // la partie serveur vient de l'administrateur, le personnel reste
        assert_eq!(member.brain.voice_provider, "anthropic");
        assert_eq!(member.phone.ovh_login, "ligne-boite");
        assert_eq!(member.general.user_name, "Ana");
        assert_eq!(member.phone.mobile_to, "+33600000002");
        assert!(member.same_server(&admin));
        // MCP : ceux du serveur remplacés, le personnel gardé
        admin.brain = Settings::default().brain;
        admin.mcp = vec![McpServer { name: "notion".into(), transport: McpTransport::Http { url: "https://a".into(), headers: vec![] }, sensitive: true, autonomous_tools: vec![], enabled: true, auth: Default::default() }];
        member.mcp = vec![McpServer { name: "moi-linear".into(), transport: McpTransport::Http { url: "https://b".into(), headers: vec![] }, sensitive: true, autonomous_tools: vec![], enabled: true, auth: Default::default() }];
        member.adopt_server(&admin);
        assert_eq!(member.mcp.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["notion", "moi-linear"]);
        member.validate().unwrap();
        member.mcp[1].transport = McpTransport::Stdio { command: "sh".into(), args: vec![], env: vec![] };
        assert!(member.validate().unwrap_err().to_string().contains("jamais un programme"), "un programme personnel est refusé");
        // vue d'un membre : rien de la partie serveur
        let seen = admin.for_member();
        assert_eq!(seen.phone.ovh_login, "");
        assert_eq!(seen.brain, Settings::default().brain);
        assert_eq!(seen.general.user_name, "Admin");
    }

    #[test]
    fn defaults_are_valid_and_roundtrip() {
        let s = Settings::default();
        s.validate().unwrap();
        let dir = std::env::temp_dir().join(format!("akastan-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("settings.toml");
        let mut s2 = s.clone();
        s2.mcp.push(McpServer {
            name: "notion".into(),
            transport: McpTransport::Http { url: "https://mcp.notion.com/mcp".into(), headers: vec!["Authorization".into()] },
            sensitive: true,
            autonomous_tools: vec!["search".into()],
            enabled: true,
            auth: McpAuth::Key { header: "Authorization".into(), prefix: "Bearer ".into() },
        });
        s2.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_file_gives_defaults() {
        assert_eq!(Settings::load(Path::new("/nonexistent/akastan.toml")).unwrap(), Settings::default());
    }

    #[test]
    fn rejects_remote_http_provider_and_bad_times() {
        let mut s = Settings::default();
        s.providers.push(Provider {
            id: "x".into(),
            label: "X".into(),
            kind: ProviderKind::OpenAi,
            base_url: "http://api.example.com/v1".into(),
            model: "m".into(),
            local: false,
            enabled: true,
            reasoning_effort: String::new(),
        });
        assert!(s.validate().is_err());
        let mut s = Settings::default();
        s.phone.debrief_time = "25:00".into();
        assert!(s.validate().is_err());
        let mut s = Settings::default();
        s.providers[1].base_url = "http://10.0.0.5:11434".into();
        s.validate().unwrap(); // réseau privé = local
        s.providers[1].base_url = "https://ollama.example.com".into();
        assert!(s.validate().is_err());
    }

    #[test]
    fn partial_file_keeps_defaults() {
        let s: Settings = toml::from_str("[general]\nhome_city = \"Lyon\"\n").unwrap();
        assert_eq!(s.general.home_city, "Lyon");
        assert_eq!(s.general.timezone, "Europe/Paris");
        assert_eq!(s.providers.len(), 2);
    }
}
