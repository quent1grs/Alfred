//! Litières PetKit (Pura Max, Pura Max 2, Pura X, Purobot…) : état et commandes, par le service en ligne de
//! PetKit (pas d'API publique : protocole de l'application, tel que documenté par la bibliothèque libre
//! `pypetkitapi`, utilisée par Home Assistant).
//!
//! Compte : e-mail et mot de passe dans le trousseau. Conseil de l'auteur de la bibliothèque, repris ici : un
//! compte PetKit dédié à Alfred, à qui Monsieur partage la litière depuis l'application (partage familial) ; une
//! connexion avec le compte principal peut déconnecter l'application du téléphone.
//!
//! Le mot de passe part haché en MD5 (c'est ce qu'attend PetKit), en HTTPS, vers le serveur de la région.

use std::sync::Arc;
use std::time::{Duration, Instant};

use akastan_core::secrets::{Vault, names};
use md5::Digest;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

pub type Result<T> = std::result::Result<T, String>;

const PASSPORT: &str = "https://passport.petkt.com/v1/regionservers";
/// Serveur européen, si la liste des régions ne répond pas.
const EUROPE: &str = "https://api.eu-pet.com/latest/";
const REGION: &str = "FR";
const TIMEZONE: &str = "Europe/Paris";
const API_VERSION: &str = "13.2.1";
const LITTER_TYPES: [&str; 5] = ["t3", "t4", "t5", "t6", "t7"];

#[derive(Debug, Clone, Serialize)]
pub struct Litter {
    pub id: i64,
    pub nom: String,
    /// Type PetKit (« t4 » pour une Pura Max…).
    pub modele: String,
}

struct Session {
    base: String,
    id: String,
    until: Instant,
}

pub struct Petkit {
    http: reqwest::Client,
    vault: Vault,
    session: Mutex<Option<Session>>,
}

/// Décalage horaire en heures, au format attendu (« 1.0 » l'hiver à Paris, « 2.0 » l'été).
fn tz_offset() -> String {
    use chrono::{Offset, TimeZone};
    let tz: chrono_tz::Tz = TIMEZONE.parse().unwrap_or(chrono_tz::Europe::Paris);
    let secs = tz.offset_from_utc_datetime(&chrono::Utc::now().naive_utc()).fix().local_minus_utc();
    format!("{:?}", secs as f64 / 3600.0)
}

fn md5_hex(s: &str) -> String {
    hex::encode(md5::Md5::digest(s.as_bytes()))
}

impl Petkit {
    pub fn new(http: reqwest::Client, vault: Vault) -> Arc<Self> {
        Arc::new(Self { http, vault, session: Mutex::new(None) })
    }

    /// Compte renseigné dans le trousseau.
    pub fn configured(&self) -> bool {
        self.vault.has(names::PETKIT_EMAIL) && self.vault.has(names::PETKIT_PASSWORD)
    }

    fn headers(&self, req: reqwest::RequestBuilder, session: Option<&str>) -> reqwest::RequestBuilder {
        let mut r = req
            .header("Accept", "*/*")
            .header("Accept-Language", "en-US;q=1, it-US;q=0.9")
            .header("User-Agent", "okhttp/3.14.9")
            .header("X-Img-Version", "1")
            .header("X-Locale", "en-US")
            .header("X-Client", "android(16.1;23127PN0CG)")
            .header("X-Hour", "24")
            .header("X-TimezoneId", TIMEZONE)
            .header("X-Timezone", tz_offset())
            .header("X-Api-Version", API_VERSION);
        if let Some(s) = session {
            r = r.header("F-Session", s).header("X-Session", s);
        }
        r
    }

    /// Réponse PetKit : `{"result": …}` ou `{"error": {"code", "msg"}}`.
    async fn unwrap(resp: reqwest::Response) -> Result<Value> {
        let status = resp.status();
        let v: Value = resp.json().await.map_err(|_| format!("réponse illisible de PetKit ({status})"))?;
        if let Some(e) = v.get("error") {
            return Err(match e["code"].as_i64() {
                Some(5) => "session PetKit expirée".into(),
                Some(122) => "PetKit refuse l'e-mail ou le mot de passe".into(),
                Some(125) => "cet e-mail n'a pas de compte PetKit".into(),
                Some(703) => "appareil PetKit introuvable".into(),
                _ => format!("PetKit : {}", e["msg"].as_str().unwrap_or("erreur")),
            });
        }
        Ok(v.get("result").cloned().unwrap_or(v))
    }

    async fn region_base(&self) -> String {
        let r = self.headers(self.http.get(PASSPORT), None).timeout(Duration::from_secs(15)).send().await;
        let Ok(r) = r else { return EUROPE.into() };
        let Ok(v) = Self::unwrap(r).await else { return EUROPE.into() };
        let list = v["list"].as_array().cloned().or_else(|| v.as_array().cloned()).unwrap_or_default();
        list.iter()
            .find(|x| x["id"].as_str().is_some_and(|i| i.eq_ignore_ascii_case(REGION)) || x["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(REGION) || n.eq_ignore_ascii_case("France")))
            .and_then(|x| x["gateway"].as_str())
            .filter(|g| g.starts_with("https://"))
            .map(String::from)
            .unwrap_or_else(|| EUROPE.into())
    }

    async fn login(&self) -> Result<Session> {
        let (Some(user), Some(pass)) = (self.vault.get(names::PETKIT_EMAIL), self.vault.get(names::PETKIT_PASSWORD)) else {
            return Err("compte PetKit non renseigné (Réglages › Services › PetKit)".into());
        };
        let base = self.region_base().await;
        // le champ « client » est une représentation à la Python, comme l'envoie l'application
        let client = format!(
            "{{'locale': 'en-US', 'name': '23127PN0CG', 'osVersion': '16.1', 'phoneBrand': 'Xiaomi', 'platform': 'android', 'source': 'app.petkit-android', 'version': '{API_VERSION}', 'timezoneId': '{TIMEZONE}', 'timezone': '{}'}}",
            tz_offset()
        );
        let form = [
            ("oldVersion", API_VERSION.to_string()),
            ("client", client),
            ("encrypt", "1".into()),
            ("region", REGION.into()),
            ("username", user.expose().trim().to_string()),
            ("password", md5_hex(pass.expose())),
        ];
        let r = self.headers(self.http.post(format!("{base}user/login")), None).form(&form).timeout(Duration::from_secs(20)).send().await.map_err(|e| format!("PetKit injoignable : {}", e.without_url()))?;
        let v = Self::unwrap(r).await?;
        let s = &v["session"];
        let id = s["id"].as_str().ok_or("PetKit n'a pas ouvert de session")?.to_string();
        let ttl = s["expiresIn"].as_u64().unwrap_or(3600).saturating_sub(120).max(60);
        Ok(Session { base, id, until: Instant::now() + Duration::from_secs(ttl) })
    }

    /// Appel authentifié (session ouverte ou renouvelée au besoin ; une seule nouvelle tentative si elle a expiré).
    async fn call(&self, path: &str, query: &[(&str, String)], form: &[(&str, String)]) -> Result<Value> {
        for attempt in 0..2 {
            let mut g = self.session.lock().await;
            if g.as_ref().is_none_or(|s| s.until <= Instant::now()) || attempt == 1 {
                *g = Some(self.login().await?);
            }
            let (base, id) = { let s = g.as_ref().unwrap(); (s.base.clone(), s.id.clone()) };
            drop(g);
            let r = self
                .headers(self.http.post(format!("{base}{path}")), Some(&id))
                .query(query)
                .form(form)
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| format!("PetKit injoignable : {}", e.without_url()))?;
            match Self::unwrap(r).await {
                Err(e) if e.contains("expirée") && attempt == 0 => continue,
                other => return other,
            }
        }
        Err("session PetKit impossible à renouveler".into())
    }

    /// Litières du compte (y compris celles partagées).
    pub async fn litters(&self) -> Result<Vec<Litter>> {
        let v = self.call("group/family/list", &[], &[]).await?;
        let mut out = Vec::new();
        for family in v.as_array().into_iter().flatten() {
            for d in family["deviceList"].as_array().into_iter().flatten() {
                let ty = d["deviceType"].as_str().unwrap_or_default().to_lowercase();
                if LITTER_TYPES.contains(&ty.as_str()) {
                    out.push(Litter { id: d["deviceId"].as_i64().unwrap_or_default(), nom: d["deviceName"].as_str().unwrap_or("Litière").to_string(), modele: ty });
                }
            }
        }
        Ok(out)
    }

    async fn detail(&self, l: &Litter) -> Result<Value> {
        self.call(&format!("{}/device_detail", l.modele), &[("id", l.id.to_string())], &[]).await
    }

    /// État lisible : en marche ou au repos, niveau de litière, bac plein, passages du chat, désodorisant, erreur.
    pub async fn status(&self, l: &Litter) -> Result<Value> {
        let d = self.detail(l).await?;
        let st = &d["state"];
        let work = &st["workState"];
        let busy = work.is_object();
        Ok(json!({
            "litiere": l.nom,
            "en_marche": st["power"].as_i64().map(|p| p == 1),
            "occupee": busy,
            "travail_en_cours": busy.then(|| work_label(work["workMode"].as_i64().unwrap_or(-1))),
            "niveau_litiere_pct": st["sandPercent"].as_i64(),
            "litiere_insuffisante": st["sandLack"].as_bool(),
            "bac_a_dechets_plein": st["boxFull"].as_bool(),
            "passages_aujourdhui": d["inTimes"].as_i64(),
            "dernier_passage": d["lastOutTime"].as_i64().filter(|t| *t > 0).and_then(|t| chrono::DateTime::from_timestamp(t / if t > 10_000_000_000 { 1000 } else { 1 }, 0)).map(|t| t.with_timezone(&chrono_tz::Europe::Paris).format("%d/%m à %H:%M").to_string()),
            "desodorisant_jours_restants": st["deodorantLeftDays"].as_i64().or(st["sprayLeftDays"].as_i64()),
            "erreur": st["errorMsg"].as_str().filter(|m| !m.is_empty()),
            "hors_ligne": st["offlineTime"].as_i64().is_some_and(|t| t > 0),
        }))
    }

    /// Commande : nettoyer, vider, desodoriser, niveler, maintenance, fin_maintenance, pause, reprendre, arreter,
    /// allumer, eteindre.
    pub async fn command(&self, l: &Litter, action: &str) -> Result<Value> {
        let kv = match action {
            "nettoyer" => json!({"start_action": 0}),
            "vider" => json!({"start_action": 1}),
            "desodoriser" => json!({"start_action": 2}),
            "niveler" => json!({"start_action": 4}),
            "maintenance" => json!({"start_action": 9}),
            "fin_maintenance" => json!({"end_action": 9}),
            "allumer" => json!({"power_action": 1}),
            "eteindre" => json!({"power_action": 0}),
            "pause" | "reprendre" | "arreter" => {
                let d = self.detail(l).await?;
                let mode = d["state"]["workState"]["workMode"].as_i64().ok_or("la litière ne fait rien en ce moment")?;
                match action {
                    "pause" => json!({"stop_action": mode}),
                    "reprendre" => json!({"continue_action": mode}),
                    _ => json!({"end_action": mode}),
                }
            }
            other => return Err(format!("commande inconnue : {other}")),
        };
        let key = kv.as_object().and_then(|o| o.keys().next()).cloned().unwrap_or_default();
        let ty = key.split('_').next().unwrap_or_default().to_string();
        self.call(&format!("{}/controlDevice", l.modele), &[], &[("id", l.id.to_string()), ("kv", kv.to_string()), ("type", ty)]).await?;
        tokio::time::sleep(Duration::from_millis(800)).await;
        self.status(l).await
    }
}

fn work_label(mode: i64) -> &'static str {
    match mode {
        0 => "nettoyage",
        1 => "vidage de la litière",
        2 => "désodorisation",
        3 => "réinitialisation",
        4 => "nivellement",
        5 => "calibrage",
        9 => "mode maintenance",
        _ => "en cours",
    }
}

/// Commandes reconnues par [`Petkit::command`].
pub const COMMANDS: [&str; 11] = ["nettoyer", "vider", "desodoriser", "niveler", "pause", "reprendre", "arreter", "maintenance", "fin_maintenance", "allumer", "eteindre"];

#[cfg(test)]
mod tests {
    use super::*;

    /// Avec le compte du trousseau : liste les litières et lit leur état (aucune commande).
    #[tokio::test]
    #[ignore]
    async fn live_status() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let vault = Vault::system().unwrap();
        let http = reqwest::Client::builder().use_rustls_tls().build().unwrap();
        let kit = Petkit::new(http, vault);
        let list = kit.litters().await.unwrap();
        eprintln!("litières : {list:?}");
        for l in &list {
            eprintln!("{} : {}", l.nom, kit.status(l).await.unwrap());
        }
    }

    #[test]
    fn password_hash_and_offset_format() {
        assert_eq!(md5_hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
        let o = tz_offset();
        assert!(o == "1.0" || o == "2.0", "{o}");
    }
}
