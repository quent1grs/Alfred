//! Reprise, une seule fois, des réglages de la version Python (`backend/.env`, `mcp_servers.json`) :
//! les valeurs ordinaires vont dans `settings.toml`, les secrets dans le trousseau.
//! Le rapport ne contient que des noms de clés, jamais de valeurs.

use std::collections::BTreeMap;
use std::path::Path;

use zeroize::Zeroizing;

use crate::error::Result;
use crate::llm::SensitivePolicy;
use crate::secrets::{self, names, Vault};
use crate::settings::{McpServer, McpTransport, Provider, ProviderKind, Settings};

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    /// Réglages repris dans `settings.toml`.
    pub settings: Vec<String>,
    /// Secrets rangés dans le trousseau.
    pub secrets: Vec<String>,
    /// Clés laissées de côté (fonctions abandonnées : Discord, WhatsApp, API locale…).
    pub ignored: Vec<String>,
}

/// Lit un fichier `.env` : `CLÉ=valeur`, guillemets retirés, commentaires `# …` ignorés.
pub fn parse_env(text: &str) -> BTreeMap<String, Zeroizing<String>> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        let v = if let Some(q) = v.strip_prefix('"').and_then(|r| r.split_once('"')) {
            q.0.to_string()
        } else if let Some(q) = v.strip_prefix('\'').and_then(|r| r.split_once('\'')) {
            q.0.to_string()
        } else {
            // commentaire en fin de ligne : précédé d'un espace
            v.split(" #").next().unwrap_or_default().trim().to_string()
        };
        if !v.is_empty() {
            out.insert(k.trim().to_string(), Zeroizing::new(v));
        }
    }
    out
}

fn strip_model_prefix(m: &str) -> String {
    m.split_once('/').filter(|(p, _)| p.starts_with("ollama")).map_or(m, |(_, r)| r).to_string()
}

fn list(v: &str) -> Vec<String> {
    let v = v.trim();
    if v.starts_with('[')
        && let Ok(l) = serde_json::from_str::<Vec<String>>(v) {
            return l;
        }
    v.trim_matches(['[', ']']).split(',').map(|s| s.trim().trim_matches(['"', '\'']).to_string()).filter(|s| !s.is_empty()).collect()
}

fn truthy(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "oui" | "on" | "yes")
}

/// Applique le contenu d'un `.env` aux réglages et au coffre.
pub fn apply_env(env: &BTreeMap<String, Zeroizing<String>>, s: &mut Settings, vault: &Vault) -> Result<Report> {
    let mut r = Report::default();
    let secret = |name: &str, key: &str, value: &str, r: &mut Report| -> Result<()> {
        vault.set(name, value)?;
        r.secrets.push(key.to_string());
        Ok(())
    };
    let get = |k: &str| env.get(k).map(|v| v.as_str());
    let eden_key = get("AKASTAN_EDENAI_API_KEY").or(get("EDEN-AI_API_KEY"));

    for (key, value) in env {
        let v = value.as_str();
        let short = key.strip_prefix("AKASTAN_").unwrap_or(key);
        let mut took = true;
        match short {
            "USER_NAME" => s.general.user_name = v.into(),
            "TIMEZONE" => s.general.timezone = v.into(),
            "HOME_CITY" => s.general.home_city = v.into(),
            "TREASURY_THRESHOLD" => s.finance.treasury_threshold = v.parse().unwrap_or(s.finance.treasury_threshold),
            "TREASURY_HORIZON_DAYS" => s.finance.horizon_days = v.parse().unwrap_or(s.finance.horizon_days),
            "CURRENCY" => s.finance.currency = v.into(),
            "SENSITIVE_CLOUD_POLICY" => {
                s.brain.sensitive_policy = if v == "anonymize" { SensitivePolicy::Anonymize } else { SensitivePolicy::Ask }
            }
            "VIGILE_MODEL" => s.brain.vigile_model = strip_model_prefix(v),
            "LOCAL_MODEL" => {
                if let Some(p) = s.providers.iter_mut().find(|p| p.id == "local") {
                    p.model = strip_model_prefix(v);
                }
            }
            "LOCAL_API_BASE" => {
                if let Some(p) = s.providers.iter_mut().find(|p| p.id == "local") {
                    p.base_url = v.replace("localhost", "127.0.0.1");
                }
            }
            "VOICE_CLAUDE_MODEL" => {
                if let Some(p) = s.providers.iter_mut().find(|p| p.id == "claude") {
                    p.model = v.into();
                }
            }
            "VOICE_BRAIN" => s.brain.voice_provider = v.into(),
            "EDENAI_MODEL" | "EDENAI_API_KEY" | "EDEN-AI_API_KEY" | "SMARTAGT_MODEL" | "SMARTAGT_API_KEY"
            | "SMARTAGT_BASE_URL" | "EDENAI_BASE_URL" => took = false, // traités plus bas
            "ELEVENLABS_API_KEY" => secret(names::ELEVENLABS_API_KEY, key, v, &mut r)?,
            "ELEVENLABS_VOICE_ID" => s.voice.elevenlabs_voice_id = v.into(),
            "ELEVENLABS_MODEL" => s.voice.elevenlabs_model = v.into(),
            "VOICE_PASSPHRASE" => secret(names::VOICE_PASSPHRASE, key, v, &mut r)?,
            "VOICE_DEBRIEF_TIME" => s.phone.debrief_time = v.into(),
            "VOICE_WAKE_WORD" => s.voice.wake_word = truthy(v),
            "VOICE_LOCAL_BARGE_IN" => s.voice.local_barge_in = truthy(v),
            "VOICE_LOCAL_IDLE_SECS" => s.voice.local_idle_secs = v.parse().unwrap_or(s.voice.local_idle_secs),
            "VOICE_MAX_MINUTES" => s.phone.max_minutes = v.parse().unwrap_or(s.phone.max_minutes),
            "VOICE_RING_SECONDS" => s.phone.ring_seconds = v.parse().unwrap_or(s.phone.ring_seconds),
            "SIP_TO" => s.phone.linphone_to = v.trim_start_matches("sip:").into(),
            "OVH_SIP_LOGIN" => s.phone.ovh_login = v.into(),
            "OVH_SIP_DOMAIN" => s.phone.ovh_domain = v.into(),
            "OVH_SIP_PROXY" => s.phone.ovh_proxy = v.into(),
            "OVH_NUMBER" => s.phone.ovh_number = v.into(),
            "OVH_SIP_PASSWORD" => secret(names::OVH_SIP_PASSWORD, key, v, &mut r)?,
            "PHONE_TO" => s.phone.mobile_to = v.into(),
            "GMAIL_ADDRESS" => s.mail.gmail_address = v.into(),
            "GMAIL_APP_PASSWORD" => secret(names::GMAIL_APP_PASSWORD, key, v, &mut r)?,
            "CALENDAR_ICS_URL" => secret(names::CALENDAR_ICS_URL, key, v, &mut r)?,
            "CALENDAR_SOURCE" => {
                s.calendar.source = match v {
                    "mac" => crate::settings::CalendarSource::Mac,
                    "ics" => crate::settings::CalendarSource::Ics,
                    _ => crate::settings::CalendarSource::Auto,
                }
            }
            "GITHUB_LOGIN" => s.github.login = v.into(),
            "GITHUB_TOKEN" => secret(names::GITHUB_TOKEN, key, v, &mut r)?,
            "GITHUB_WEBHOOK_SECRET" => secret(names::GITHUB_WEBHOOK_SECRET, key, v, &mut r)?,
            "GOCARDLESS_SECRET_ID" => secret(names::GOCARDLESS_SECRET_ID, key, v, &mut r)?,
            "GOCARDLESS_SECRET_KEY" => secret(names::GOCARDLESS_SECRET_KEY, key, v, &mut r)?,
            "GOCARDLESS_ACCOUNT_IDS" => s.bank.account_ids = list(v),
            "POLL_BANK_MIN" => s.bank.poll_minutes = v.parse().unwrap_or(s.bank.poll_minutes),
            "POLL_GITHUB_MIN" => s.github.poll_minutes = v.parse().unwrap_or(s.github.poll_minutes),
            "NOTIFY_COOLDOWN_MIN" => s.antispam.notify_cooldown_min = v.parse().unwrap_or(s.antispam.notify_cooldown_min),
            "CALL_COOLDOWN_MIN" => s.antispam.call_cooldown_min = v.parse().unwrap_or(s.antispam.call_cooldown_min),
            _ => {
                took = false;
                r.ignored.push(key.clone());
            }
        }
        if took && !r.secrets.contains(key) {
            r.settings.push(key.clone());
        }
    }

    // fournisseurs compatibles OpenAI de la version Python
    let mut add_provider = |id: &str, label: &str, base: &str, model: Option<&str>, key: Option<&str>, r: &mut Report| -> Result<()> {
        let Some(model) = model else { return Ok(()) };
        if !s.providers.iter().any(|p| p.id == id) {
            s.providers.push(Provider {
                id: id.into(),
                label: label.into(),
                kind: ProviderKind::OpenAi,
                base_url: base.into(),
                model: model.into(),
                local: false,
                enabled: true,
                reasoning_effort: String::new(),
            });
        }
        r.settings.push(format!("fournisseur {id}"));
        if let Some(k) = key {
            vault.set(&secrets::provider_key(id), k)?;
            r.secrets.push(format!("clé {id}"));
        }
        Ok(())
    };
    add_provider(
        "eden",
        "Eden AI",
        get("AKASTAN_EDENAI_BASE_URL").unwrap_or("https://api.edenai.run/v3/llm"),
        get("AKASTAN_EDENAI_MODEL").or(eden_key.map(|_| "mistral/mistral-medium-latest@eu")),
        eden_key,
        &mut r,
    )?;
    add_provider(
        "smartagt",
        "SmartAGT",
        get("AKASTAN_SMARTAGT_BASE_URL").unwrap_or("https://gateway-smartagt.htlab.tech/v1"),
        get("AKASTAN_SMARTAGT_MODEL"),
        get("AKASTAN_SMARTAGT_API_KEY"),
        &mut r,
    )?;
    if s.provider(&s.brain.voice_provider).is_none() {
        s.brain.voice_provider = "claude".into();
    }
    r.ignored.retain(|k| !k.contains("EDEN") && !k.contains("SMARTAGT"));
    Ok(r)
}

/// Reprend `mcp_servers.json` (format Python : `{"servers": {nom: {command, args, env, …}}}`).
/// Les valeurs `${VAR}` sont résolues depuis le `.env` et rangées dans le coffre.
pub fn apply_mcp(json: &str, env: &BTreeMap<String, Zeroizing<String>>, s: &mut Settings, vault: &Vault, r: &mut Report) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(json)?;
    let Some(servers) = v["servers"].as_object() else { return Ok(()) };
    for (name, c) in servers {
        if s.mcp.iter().any(|m| &m.name == name) {
            continue;
        }
        let mut vars = Vec::new();
        if let Some(e) = c["env"].as_object() {
            for (var, val) in e {
                let raw = val.as_str().unwrap_or_default();
                let resolved = raw
                    .strip_prefix("${")
                    .and_then(|x| x.strip_suffix('}'))
                    .map_or(Some(raw), |ref_name| env.get(ref_name).map(|z| z.as_str()));
                if let Some(value) = resolved {
                    vault.set(&secrets::mcp_key(name, var), value)?;
                }
                vars.push(var.clone());
            }
        }
        s.mcp.push(McpServer {
            name: name.clone(),
            transport: McpTransport::Stdio {
                command: c["command"].as_str().unwrap_or_default().into(),
                args: c["args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                env: vars,
            },
            sensitive: c["sensitivity"].as_str() != Some("PUBLIC"),
            autonomous_tools: c["autonomous_tools"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            enabled: true,
            auth: Default::default(),
        });
        r.settings.push(format!("serveur MCP {name}"));
    }
    Ok(())
}

/// Reprise complète depuis le dossier `backend/` de la version Python.
pub fn from_python(backend: &Path, s: &mut Settings, vault: &Vault) -> Result<Report> {
    let env = parse_env(&Zeroizing::new(std::fs::read_to_string(backend.join(".env"))?));
    let mut r = apply_env(&env, s, vault)?;
    if let Ok(json) = std::fs::read_to_string(backend.join("mcp_servers.json")) {
        apply_mcp(&json, &env, s, vault, &mut r)?;
    }
    s.validate()?;
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV: &str = r#"
# commentaire
AKASTAN_HOME_CITY=Lyon
AKASTAN_SENSITIVE_CLOUD_POLICY=ask   # ask | anonymize
AKASTAN_LOCAL_MODEL=ollama_chat/qwen3:8b
AKASTAN_ELEVENLABS_API_KEY="sk-xyz"
AKASTAN_SIP_TO=sip:moi@sip.linphone.org
AKASTAN_VOICE_BRAIN=eden
EDEN-AI_API_KEY=eden-key
AKASTAN_EDENAI_MODEL=amazon/anthropic.claude-sonnet-5-5@eu
AKASTAN_GOCARDLESS_ACCOUNT_IDS=["a1","b2"]
AKASTAN_DISCORD_BOT_TOKEN=abc
AKASTAN_VOICE_WAKE_WORD=true
"#;

    #[test]
    fn migrates_env() {
        let env = parse_env(ENV);
        let mut s = Settings::default();
        let vault = Vault::in_memory();
        let r = apply_env(&env, &mut s, &vault).unwrap();
        s.validate().unwrap();
        assert_eq!(s.general.home_city, "Lyon");
        assert_eq!(s.providers.iter().find(|p| p.id == "local").unwrap().model, "qwen3:8b");
        assert_eq!(s.phone.linphone_to, "moi@sip.linphone.org");
        assert_eq!(s.bank.account_ids, vec!["a1", "b2"]);
        assert_eq!(s.brain.voice_provider, "eden");
        assert_eq!(vault.get(names::ELEVENLABS_API_KEY).unwrap().expose(), "sk-xyz");
        assert_eq!(vault.get(&secrets::provider_key("eden")).unwrap().expose(), "eden-key");
        assert_eq!(r.ignored, vec!["AKASTAN_DISCORD_BOT_TOKEN"]);
        assert!(!r.settings.iter().any(|k| k.contains("ELEVENLABS_API_KEY")));
        let dbg = format!("{r:?}");
        assert!(!dbg.contains("sk-xyz") && !dbg.contains("eden-key"));
    }

    #[test]
    fn migrates_mcp() {
        let env = parse_env("AKASTAN_MCP_NOTION_TOKEN=secret-t\n");
        let mut s = Settings::default();
        let vault = Vault::in_memory();
        let mut r = Report::default();
        let json = r#"{"servers":{"notion":{"command":"npx","args":["-y","x"],"env":{"TOKEN":"${AKASTAN_MCP_NOTION_TOKEN}"},"sensitivity":"SENSITIVE","autonomous_tools":["search"]}}}"#;
        apply_mcp(json, &env, &mut s, &vault, &mut r).unwrap();
        s.validate().unwrap();
        assert_eq!(s.mcp[0].autonomous_tools, vec!["search"]);
        assert_eq!(vault.get(&secrets::mcp_key("notion", "TOKEN")).unwrap().expose(), "secret-t");
    }
}
