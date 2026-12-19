//! Connexion par Google ou Discord (OAuth 2, code d'autorisation avec PKCE).
//!
//! Le navigateur s'ouvre sur l'appareil et revient sur `http://127.0.0.1:53682/callback` de cet appareil ; le
//! client transmet le code au noyau, qui seul détient le secret du client OAuth, échange le code et lit
//! l'identité directement chez le fournisseur (TLS) : aucun jeton ne passe par l'appareil.
//!
//! But « mail » (Google seulement) : mêmes étapes avec les droits Gmail et Agenda ; les jetons vont dans le
//! coffre du profil (`google_oauth`), pour le connecteur Gmail (IMAP XOAUTH2) et l'agenda.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::accounts::{Client, Identity};

/// Une connexion vaut 5 minutes, entre l'ouverture du navigateur et le retour (l'appareil n'attend pas plus).
const FLOW_TTL: Duration = Duration::from_secs(300);

/// Droits demandés pour se connecter.
const GOOGLE_SIGN_IN: &str = "openid email profile";
/// Droits Gmail (lire, ranger, brouillons, envoi) et Agenda (lecture), demandés à l'écran « E-mails et agenda ».
pub const GOOGLE_MAIL: &str = "openid email profile https://mail.google.com/ https://www.googleapis.com/auth/calendar.readonly";
const DISCORD_SIGN_IN: &str = "identify email";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    SignIn,
    /// Droits Gmail et agenda pour le compte de cet appareil.
    Mail,
}

#[derive(Debug, Clone)]
pub struct Flow {
    pub provider: String,
    pub purpose: Purpose,
    /// Appareil qui a lancé la connexion (le retour ne vaut que pour lui).
    pub device: String,
    verifier: String,
    redirect: String,
    created: Instant,
}

/// Jetons Google d'un profil (coffre, en JSON).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GoogleTokens {
    pub email: String,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// Échéance (secondes Unix).
    pub expires_at: i64,
    pub scope: String,
}

fn random(n: usize) -> String {
    let mut b = vec![0u8; n];
    let _ = getrandom::fill(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()))
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(20)).build().expect("client HTTP")
}

#[derive(Default)]
pub struct Flows {
    flows: Mutex<HashMap<String, Flow>>,
}

impl Flows {
    /// Adresse d'autorisation à ouvrir dans le navigateur de l'appareil ; rend (adresse, état).
    pub fn start(&self, provider: &str, client: &Client, purpose: Purpose, device: &str, port: u16, login_hint: &str) -> Result<(String, String), String> {
        let (base, scope) = match (provider, &purpose) {
            ("google", Purpose::SignIn) => ("https://accounts.google.com/o/oauth2/v2/auth", GOOGLE_SIGN_IN),
            ("google", Purpose::Mail) => ("https://accounts.google.com/o/oauth2/v2/auth", GOOGLE_MAIL),
            ("discord", Purpose::SignIn) => ("https://discord.com/oauth2/authorize", DISCORD_SIGN_IN),
            ("discord", Purpose::Mail) => return Err("Gmail se relie avec un compte Google".into()),
            _ => return Err("fournisseur inconnu".into()),
        };
        let (state, verifier) = (random(24), random(48));
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let mut u = reqwest::Url::parse(base).map_err(|e| e.to_string())?;
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("response_type", "code")
                .append_pair("client_id", &client.client_id)
                .append_pair("redirect_uri", &redirect)
                .append_pair("scope", scope)
                .append_pair("state", &state)
                .append_pair("code_challenge", &challenge(&verifier))
                .append_pair("code_challenge_method", "S256");
            if provider == "google" {
                // choisir le compte à chaque fois (« comme sur GitHub ») ; jeton de renouvellement pour Gmail
                match purpose {
                    Purpose::SignIn => {
                        q.append_pair("prompt", "select_account");
                    }
                    Purpose::Mail => {
                        q.append_pair("prompt", "consent select_account").append_pair("access_type", "offline").append_pair("include_granted_scopes", "true");
                    }
                }
                if !login_hint.is_empty() {
                    q.append_pair("login_hint", login_hint);
                }
            } else {
                q.append_pair("prompt", "consent");
            }
        }
        let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        flows.retain(|_, f| f.created.elapsed() < FLOW_TTL);
        flows.insert(state.clone(), Flow { provider: provider.into(), purpose, device: device.into(), verifier, redirect, created: Instant::now() });
        Ok((u.to_string(), state))
    }

    /// Reprend une connexion en cours (une seule fois) ; refusée si elle vient d'un autre appareil ou a expiré.
    pub fn take(&self, state: &str, device: &str) -> Result<Flow, String> {
        let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        let f = flows.remove(state).ok_or("connexion inconnue ou expirée : recommencez")?;
        if f.device != device || f.created.elapsed() > FLOW_TTL {
            return Err("connexion inconnue ou expirée : recommencez".into());
        }
        Ok(f)
    }
}

/// Échange le code contre des jetons (le secret du client ne quitte jamais le noyau).
async fn exchange(flow: &Flow, client: &Client, code: &str) -> Result<Value, String> {
    let url = match flow.provider.as_str() {
        "google" => "https://oauth2.googleapis.com/token",
        _ => "https://discord.com/api/oauth2/token",
    };
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", flow.redirect.as_str()),
        ("client_id", client.client_id.as_str()),
        ("code_verifier", flow.verifier.as_str()),
    ];
    if !client.client_secret.is_empty() {
        form.push(("client_secret", client.client_secret.as_str()));
    }
    let r = http().post(url).form(&form).send().await.map_err(|e| format!("{} injoignable : {e}", flow.provider))?;
    let status = r.status();
    let v: Value = r.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let why = v["error_description"].as_str().or(v["error"].as_str()).unwrap_or("refus");
        return Err(format!("connexion refusée par {} : {why}", flow.provider));
    }
    Ok(v)
}

/// Identité lue chez le fournisseur avec le jeton d'accès.
async fn identity(provider: &str, access: &str) -> Result<Identity, String> {
    let url = match provider {
        "google" => "https://openidconnect.googleapis.com/v1/userinfo",
        _ => "https://discord.com/api/users/@me",
    };
    let v: Value = http().get(url).bearer_auth(access).send().await.map_err(|e| e.to_string())?.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let who = match provider {
        "google" => Identity { provider: "google".into(), subject: s("sub"), email: s("email"), email_verified: v["email_verified"].as_bool().unwrap_or(false), name: s("name") },
        _ => Identity {
            provider: "discord".into(),
            subject: s("id"),
            email: s("email"),
            email_verified: v["verified"].as_bool().unwrap_or(false),
            name: if s("global_name").is_empty() { s("username") } else { s("global_name") },
        },
    };
    if who.subject.is_empty() {
        return Err("identité illisible chez le fournisseur".into());
    }
    Ok(who)
}

/// Fin de connexion : identité vérifiée, et les jetons Google quand le but est Gmail.
pub async fn finish(flow: &Flow, client: &Client, code: &str) -> Result<(Identity, Option<GoogleTokens>), String> {
    let t = exchange(flow, client, code).await?;
    let access = t["access_token"].as_str().ok_or("jeton absent")?;
    let who = identity(&flow.provider, access).await?;
    let tokens = (flow.purpose == Purpose::Mail).then(|| GoogleTokens {
        email: who.email.clone(),
        access_token: access.to_string(),
        refresh_token: t["refresh_token"].as_str().unwrap_or_default().to_string(),
        expires_at: chrono::Utc::now().timestamp() + t["expires_in"].as_i64().unwrap_or(3600) - 60,
        scope: t["scope"].as_str().unwrap_or_default().to_string(),
    });
    if let Some(tk) = &tokens
        && !tk.scope.contains("mail.google.com")
    {
        return Err("l'accès à Gmail n'a pas été accordé : cochez Gmail dans la fenêtre de Google".into());
    }
    Ok((who, tokens))
}

/// Jeton d'accès Google valable (renouvelé au besoin) ; rend aussi les jetons mis à jour à ranger.
pub async fn google_access(client: &Client, tokens: &GoogleTokens) -> Result<(String, Option<GoogleTokens>), String> {
    if tokens.expires_at > chrono::Utc::now().timestamp() {
        return Ok((tokens.access_token.clone(), None));
    }
    if tokens.refresh_token.is_empty() {
        return Err("accès Gmail expiré : reliez Gmail de nouveau".into());
    }
    let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", tokens.refresh_token.as_str()), ("client_id", client.client_id.as_str())];
    if !client.client_secret.is_empty() {
        form.push(("client_secret", client.client_secret.as_str()));
    }
    let r = http().post("https://oauth2.googleapis.com/token").form(&form).send().await.map_err(|e| format!("Google injoignable : {e}"))?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or_default();
    if !status.is_success() {
        let error = v["error"].as_str().unwrap_or_default();
        // « invalid_grant » : accès retiré par Monsieur chez Google, ou application restée en mode « Test » ; une
        // panne de Google (5xx, réponse illisible) reste passagère
        if matches!(error, "invalid_grant" | "unauthorized_client" | "invalid_client") {
            return Err(format!("accès Gmail refusé ({error}) : {}", akastan_connectors::google::RELINK));
        }
        return Err(format!("Google indisponible (HTTP {status})"));
    }
    let access = v["access_token"].as_str().ok_or("jeton absent")?.to_string();
    let next = GoogleTokens { access_token: access.clone(), expires_at: chrono::Utc::now().timestamp() + v["expires_in"].as_i64().unwrap_or(3600) - 60, ..tokens.clone() };
    Ok((access, Some(next)))
}

/// Jeton Google d'un profil, lu dans son coffre et renouvelé au besoin (pour Gmail et l'agenda).
pub struct VaultToken {
    pub vault: akastan_core::secrets::Vault,
    /// Entrée du coffre de ce compte ([`akastan_core::secrets::google_key`]).
    pub key: String,
    /// Dossier du noyau : identifiants OAuth de l'administrateur (`sso.json`).
    pub core_dir: std::path::PathBuf,
    pub lock: tokio::sync::Mutex<()>,
}

impl akastan_connectors::google::AccessToken for VaultToken {
    fn token(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + '_>> {
        Box::pin(async move {
            let _g = self.lock.lock().await; // un seul renouvellement à la fois
            let raw = self.vault.get(&self.key).ok_or("compte Google non relié")?;
            let tk: GoogleTokens = serde_json::from_str(raw.expose()).map_err(|e| e.to_string())?;
            let c = crate::accounts::Accounts::new(&self.core_dir).sso();
            let client = c.client("google").ok_or("connexion Google non réglée sur le noyau")?;
            let (access, next) = google_access(client, &tk).await?;
            if let Some(n) = next {
                let _ = self.vault.set(&self.key, &serde_json::to_string(&n).map_err(|e| e.to_string())?);
            }
            Ok(access)
        })
    }
}

#[cfg(test)]
mod tests {
    /// Essai réel, jamais en CI : recherches accentuées sur la vraie boîte du profil principal, par la voie
    /// d'Alfred (littéral UTF-8, plafond de 9 s). Seuls le nombre de mails et la durée sont affichés.
    /// `cargo test -p akastand live_gmail -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_gmail_accented_search() {
        use akastan_connectors::gmail::{Auth, Gmail, Lane};
        let _ = rustls::crypto::ring::default_provider().install_default();
        let _ = tracing_subscriber::fmt().with_target(false).try_init();
        let layout = akastan_core::profiles::Layout::system().unwrap();
        let vault = akastan_core::secrets::Vault::for_profile(&layout, akastan_core::profiles::MAIN).unwrap();
        let settings = akastan_core::settings::Settings::load(&layout.settings_path(akastan_core::profiles::MAIN)).unwrap();
        // comme le moteur : le compte Google relié dont les mails sont suivis, sinon le mot de passe d'application
        let g = match settings.mail.google_accounts.iter().find(|a| a.mail && vault.get(&akastan_core::secrets::google_key(&a.email)).is_some()) {
            Some(a) => {
                let token = std::sync::Arc::new(VaultToken { vault: vault.clone(), key: akastan_core::secrets::google_key(&a.email), core_dir: layout.core_dir(), lock: Default::default() });
                Gmail::with_auth(&a.email, Auth::Google(token), vec![])
            }
            None => Gmail::new(&settings.mail.gmail_address, vault.get(akastan_core::secrets::names::GMAIL_APP_PASSWORD).expect("aucune boîte Gmail reliée"), vec![]),
        };
        for q in ["Hélène", "café", "réunion newer_than:30d", "from:me facture", "Hélène"] {
            let t = std::time::Instant::now();
            let r = g.search_on(Lane::Interactive, q, 10, true).await;
            println!("{q:?} → {} en {} ms", r.as_ref().map(|m| format!("{} mails", m.len())).unwrap_or_else(|e| e.to_string()), t.elapsed().as_millis());
            assert!(r.is_ok(), "{q} : {r:?}");
        }
    }

    use super::*;

    #[test]
    fn flows_are_single_use_and_bound_to_their_device() {
        let flows = Flows::default();
        let c = Client { client_id: "cid".into(), client_secret: "s".into() };
        let (url, state) = flows.start("google", &c, Purpose::Mail, "mac", 53682, "a@x.fr").unwrap();
        let u = reqwest::Url::parse(&url).unwrap();
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:53682/callback");
        assert!(q["scope"].contains("mail.google.com") && q["access_type"] == "offline" && q["code_challenge_method"] == "S256");
        assert!(!q.contains_key("client_secret"));
        assert!(flows.take(&state, "autre").is_err());
        let (_, state) = flows.start("discord", &c, Purpose::SignIn, "mac", 53682, "").unwrap();
        assert!(flows.take(&state, "mac").is_ok());
        assert!(flows.take(&state, "mac").is_err()); // une seule fois
        assert!(flows.start("discord", &c, Purpose::Mail, "mac", 1, "").is_err());
    }

    /// Retour du navigateur : un `state` inconnu ou trafiqué est refusé (et ne consomme pas la vraie connexion) ;
    /// un retour après le délai est refusé et la connexion oubliée ; le `state` et le vérificateur PKCE sont
    /// aléatoires à chaque fois et le défi est bien SHA-256 du vérificateur.
    #[test]
    fn wrong_or_late_state_is_refused() {
        let flows = Flows::default();
        let c = Client { client_id: "cid".into(), client_secret: String::new() };
        let (url, state) = flows.start("google", &c, Purpose::Mail, "mac", 53682, "").unwrap();
        let (_, other) = flows.start("google", &c, Purpose::Mail, "mac", 53682, "").unwrap();
        assert_ne!(state, other);
        assert!(state.len() >= 32, "state assez long : {}", state.len());
        let q: HashMap<String, String> = reqwest::Url::parse(&url).unwrap().query_pairs().into_owned().collect();
        assert_eq!(q["state"], state);
        let f = { flows.flows.lock().unwrap().get(&state).cloned().unwrap() };
        assert_eq!(q["code_challenge"], challenge(&f.verifier), "S256");
        assert_ne!(q["code_challenge"], f.verifier);
        let forged = format!("{}x", &state[..state.len() - 1]);
        assert!(flows.take(&forged, "mac").is_err());
        assert!(flows.take("", "mac").is_err());
        flows.flows.lock().unwrap().get_mut(&state).unwrap().created = Instant::now() - FLOW_TTL - Duration::from_secs(1);
        assert!(flows.take(&state, "mac").is_err(), "retour trop tard");
        assert!(flows.take(&state, "mac").is_err(), "oubliée");
        assert!(flows.take(&other, "mac").is_ok(), "la vraie connexion n'a pas été consommée par les essais");
    }
}
