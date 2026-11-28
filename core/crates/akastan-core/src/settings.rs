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
            alarms: Alarms::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    pub user_name: String,
    pub timezone: String,
    /// Ville pour la météo (seule la ville est envoyée à Open-Meteo).
    pub home_city: String,
    /// Point de départ des trajets (envoyé à OpenStreetMap seulement au calcul d'un trajet ; vide = la ville).
    pub home_address: String,
    /// Heures calmes : seules les alertes d'appel passent.
    pub quiet_start: u8,
    pub quiet_end: u8,
    /// Briefing du matin (« HH:MM », vide = désactivé).
    pub briefing_time: String,
    /// Absent après ce temps sans activité sur aucun appareil (minutes) : Alfred appelle au lieu de parler.
    pub away_after_min: u32,
    /// Manifeste de mise à jour signé (HTTPS ; vide = pas de vérification).
    pub update_url: String,
}

impl Default for General {
    fn default() -> Self {
        Self {
            user_name: "Monsieur".into(),
            timezone: "Europe/Paris".into(),
            home_city: String::new(),
            home_address: String::new(),
            quiet_start: 23,
            quiet_end: 7,
            briefing_time: "07:30".into(),
            away_after_min: 10,
            update_url: String::new(),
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
}

impl Default for Brain {
    fn default() -> Self {
        Self {
            voice_provider: "claude".into(),
            local_provider: "local".into(),
            vigile_model: "qwen3:8b".into(),
            sensitive_policy: SensitivePolicy::Ask,
            timeout_secs: 120,
            phone_provider: String::new(),
            night_provider: "local".into(),
            warm_session: false,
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
            },
            Provider {
                id: "local".into(),
                label: "Ollama (local)".into(),
                kind: ProviderKind::Ollama,
                base_url: "http://127.0.0.1:11434".into(),
                model: "qwen3:8b".into(),
                local: true,
                enabled: true,
            },
        ]
    }

    /// La clé d'API, si ce fournisseur en a une, est dans le coffre sous [`crate::secrets::provider_key`].
    pub fn needs_key(&self) -> bool {
        self.kind == ProviderKind::OpenAi && !self.local
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case")]
pub enum McpTransport {
    /// Programme lancé par Akastan ; `env` liste les variables dont la valeur est dans le coffre.
    Stdio { command: String, #[serde(default)] args: Vec<String>, #[serde(default)] env: Vec<String> },
    /// Serveur MCP distant (HTTP « streamable ») ; `headers` liste les en-têtes dont la valeur est dans le coffre.
    Http { url: String, #[serde(default)] headers: Vec<String> },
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mail {
    pub gmail_address: String,
    /// Expéditeurs traités comme du courrier ordinaire (pas d'analyse approfondie).
    pub standard_senders: Vec<String>,
}

impl Default for Mail {
    fn default() -> Self {
        Self {
            gmail_address: String::new(),
            standard_senders: vec!["notifications@github.com".into(), "noreply@github.com".into()],
        }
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
    /// DSP2 : la plupart des banques limitent à 4 lectures par jour et par compte.
    pub poll_minutes: u32,
}

impl Default for Bank {
    fn default() -> Self {
        Self { account_ids: Vec::new(), poll_minutes: 360 }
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
    pub hide_after_secs: u32,
}

impl Default for Hud {
    fn default() -> Self {
        Self { display: 0, hide_after_secs: 8 }
    }
}

impl Settings {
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
                self.brain.voice_provider = "claude".into();
                self.brain.phone_provider = String::new();
                self.brain.night_provider = self.brain.local_provider.clone();
                self.voice.stt_after_unlock = SttMode::Elevenlabs;
                self.voice.stt_device = "turbo".into();
                self.brain.warm_session = true;
            }
            _ => {
                self.brain.voice_provider = "claude".into();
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

    pub fn tz(&self) -> chrono_tz::Tz {
        self.general.timezone.parse().unwrap_or(chrono_tz::Europe::Paris)
    }

    /// Vérifie tout ce qui vient de l'utilisateur avant de l'accepter.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::Config(m));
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
        if self.provider(&self.brain.voice_provider).is_none() {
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
                McpTransport::Stdio { command, env, .. } => {
                    if command.trim().is_empty() {
                        return bad(format!("{} : commande manquante", m.name));
                    }
                    if let Some(v) = env.iter().find(|v| !ENV_VAR.is_match(v)) {
                        return bad(format!("{} : variable invalide {v}", m.name));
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
