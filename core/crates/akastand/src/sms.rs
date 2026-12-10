//! Vérification du numéro de portable par un code à usage unique envoyé en SMS (API SMS d'OVH).
//!
//! Le code : 6 chiffres, valable 10 minutes, 5 essais. Freins contre l'envoi en masse (chaque SMS est payé) : un
//! envoi par minute au plus, 3 par heure et par appareil, 3 par heure et par numéro ; seuls les portables français
//! (+336, +337) sont acceptés, ce qui écarte les numéros surtaxés étrangers. Tout est en mémoire : un redémarrage du
//! noyau oublie les codes en cours.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha1::{Digest, Sha1};

const CODE_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_TRIES: u32 = 5;
const RESEND_AFTER: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);
const PER_HOUR: usize = 3;

/// Compte SMS OVH et clés d'API (réglages et trousseau du profil principal).
pub struct OvhSms {
    /// Compte SMS, comme `sms-ab12345-1`.
    pub service: String,
    pub app_key: String,
    pub app_secret: String,
    pub consumer_key: String,
}

const API: &str = "https://eu.api.ovh.com/1.0";

impl OvhSms {
    /// Envoie un SMS (expéditeur : numéro court OVH, sans mention STOP, le message n'étant pas commercial).
    pub async fn send(&self, to: &str, text: &str) -> Result<(), String> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
        // horloge d'OVH : la signature n'est acceptée qu'à l'heure du serveur
        let ts: u64 = http
            .get(format!("{API}/auth/time"))
            .send()
            .await
            .map_err(|_| "Le service SMS est injoignable. Réessayez dans un instant.".to_string())?
            .text()
            .await
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .ok_or("Le service SMS est injoignable. Réessayez dans un instant.")?;
        let url = format!("{API}/sms/{}/jobs", self.service);
        let body = serde_json::json!({
            "charset": "UTF-8",
            "message": text,
            "receivers": [to],
            "senderForResponse": true,
            "noStopClause": true,
            "priority": "high",
            "validityPeriod": 10,
        })
        .to_string();
        let sig = signature(&self.app_secret, &self.consumer_key, "POST", &url, &body, ts);
        let r = http
            .post(&url)
            .header("Content-Type", "application/json")
            .header("X-Ovh-Application", &self.app_key)
            .header("X-Ovh-Consumer", &self.consumer_key)
            .header("X-Ovh-Timestamp", ts.to_string())
            .header("X-Ovh-Signature", sig)
            .body(body)
            .send()
            .await
            .map_err(|_| "Le service SMS est injoignable. Réessayez dans un instant.".to_string())?;
        let status = r.status();
        let v: serde_json::Value = r.json().await.unwrap_or_default();
        if !status.is_success() {
            tracing::warn!(statut = %status, reponse = %v, "SMS refusé par OVH");
            return Err("Le SMS n'a pas pu partir (compte SMS du noyau). L'administrateur peut vérifier Réglages → Téléphone.".into());
        }
        if v["validReceivers"].as_array().is_none_or(|a| a.is_empty()) {
            return Err("Ce numéro n'est pas accepté pour l'envoi de SMS.".into());
        }
        Ok(())
    }
}

/// Signature OVH : `$1$` + SHA-1 de « secret+clé client+méthode+URL+corps+horodatage ».
fn signature(app_secret: &str, consumer_key: &str, method: &str, url: &str, body: &str, ts: u64) -> String {
    let raw = format!("{app_secret}+{consumer_key}+{method}+{url}+{body}+{ts}");
    format!("$1${}", hex::encode(Sha1::digest(raw.as_bytes())))
}

/// Portable français au format international (+336 ou +337, 8 chiffres ensuite).
pub fn french_mobile(n: &str) -> bool {
    let d = n.as_bytes();
    d.len() == 12 && n.starts_with("+33") && matches!(d[3], b'6' | b'7') && d[3..].iter().all(u8::is_ascii_digit)
}

struct Pending {
    number: String,
    code: String,
    at: Instant,
    tries: u32,
}

#[derive(Default)]
struct Book {
    /// Code en cours, par appareil.
    pending: HashMap<String, Pending>,
    /// Envois récents, par appareil et par numéro (clés `dev:` et `num:`).
    sent: HashMap<String, Vec<Instant>>,
}

/// Codes en cours et freins d'envoi.
#[derive(Default)]
pub struct PhoneCodes {
    book: Mutex<Book>,
}

impl PhoneCodes {
    /// Nouveau code pour `number`, demandé par `device`, si les freins le permettent. Le code n'est gardé qu'en
    /// mémoire ; l'appelant l'envoie, puis le noyau l'oublie à l'usage ou à l'échéance.
    pub fn issue(&self, device: &str, number: &str, now: Instant) -> Result<String, String> {
        if !french_mobile(number) {
            return Err("Seuls les portables français (06 ou 07) peuvent recevoir le code pour l'instant.".into());
        }
        let mut b = self.book.lock().unwrap_or_else(|e| e.into_inner());
        b.sent.retain(|_, v| {
            v.retain(|t| now.duration_since(*t) < HOUR);
            !v.is_empty()
        });
        b.pending.retain(|_, p| now.duration_since(p.at) < CODE_TTL);
        let (dk, nk) = (format!("dev:{device}"), format!("num:{number}"));
        let last = b.sent.get(&dk).and_then(|v| v.last().copied());
        if let Some(t) = last.filter(|t| now.duration_since(*t) < RESEND_AFTER) {
            let s = (RESEND_AFTER - now.duration_since(t)).as_secs().max(1);
            return Err(format!("Un code vient de partir. Vous pourrez en demander un autre dans {s} s."));
        }
        if [&dk, &nk].iter().any(|k| b.sent.get(*k).is_some_and(|v| v.len() >= PER_HOUR)) {
            return Err("Trop de codes demandés. Réessayez dans une heure.".into());
        }
        let code = random_code();
        for k in [dk, nk] {
            b.sent.entry(k).or_default().push(now);
        }
        b.pending.insert(device.to_string(), Pending { number: number.to_string(), code: code.clone(), at: now, tries: 0 });
        Ok(code)
    }

    /// Code saisi : bon, pour ce numéro, à temps et dans la limite des essais. Le code ne sert qu'une fois.
    pub fn verify(&self, device: &str, number: &str, code: &str, now: Instant) -> Result<(), String> {
        let mut b = self.book.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = b.pending.get_mut(device) else { return Err("Aucun code en cours : demandez-en un.".into()) };
        if p.number != number || now.duration_since(p.at) >= CODE_TTL {
            b.pending.remove(device);
            return Err("Ce code a expiré : demandez-en un autre.".into());
        }
        let typed: String = code.chars().filter(char::is_ascii_digit).collect();
        if same(typed.as_bytes(), p.code.as_bytes()) {
            b.pending.remove(device);
            return Ok(());
        }
        p.tries += 1;
        if p.tries >= MAX_TRIES {
            b.pending.remove(device);
            return Err("Code incorrect, trop d'essais : demandez-en un autre.".into());
        }
        Err(format!("Code incorrect. Encore {} essai(s).", MAX_TRIES - p.tries))
    }
}

/// Comparaison en temps constant (longueurs égales attendues).
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 6 chiffres tirés du générateur du système (rejet des valeurs biaisées).
fn random_code() -> String {
    loop {
        let mut b = [0u8; 4];
        if getrandom::fill(&mut b).is_err() {
            continue;
        }
        let n = u32::from_le_bytes(b);
        // 4 294 000 000 est un multiple de 1 000 000 : aucun biais au-dessous
        if n < 4_294_000_000 {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_french_mobiles() {
        assert!(french_mobile("+33612345678"));
        assert!(french_mobile("+33712345678"));
        assert!(!french_mobile("+33112345678"));
        assert!(!french_mobile("+3361234567"));
        assert!(!french_mobile("+441234567890"));
        assert!(!french_mobile("+3361234567a"));
    }

    #[test]
    fn code_is_single_use_and_limited() {
        let c = PhoneCodes::default();
        let t0 = Instant::now();
        let code = c.issue("d1", "+33612345678", t0).unwrap();
        assert_eq!(code.len(), 6);
        // autre numéro que celui du code
        assert!(c.verify("d1", "+33700000000", &code, t0).is_err());
        let code = c.issue("d1", "+33612345678", t0 + Duration::from_secs(61)).unwrap();
        assert!(c.verify("d1", "+33612345678", &code, t0 + Duration::from_secs(62)).is_ok());
        // usage unique
        assert!(c.verify("d1", "+33612345678", &code, t0 + Duration::from_secs(63)).is_err());
    }

    #[test]
    fn tries_and_expiry() {
        let c = PhoneCodes::default();
        let t0 = Instant::now();
        let code = c.issue("d1", "+33612345678", t0).unwrap();
        let wrong = if code == "111111" { "222222" } else { "111111" };
        for _ in 0..MAX_TRIES - 1 {
            assert!(c.verify("d1", "+33612345678", wrong, t0).is_err());
        }
        assert!(c.verify("d1", "+33612345678", wrong, t0).unwrap_err().contains("trop d'essais"));
        assert!(c.verify("d1", "+33612345678", &code, t0).is_err());
        let code = c.issue("d2", "+33712345678", t0).unwrap();
        assert!(c.verify("d2", "+33712345678", &code, t0 + CODE_TTL).unwrap_err().contains("expiré"));
    }

    #[test]
    fn sending_is_braked() {
        let c = PhoneCodes::default();
        let t0 = Instant::now();
        c.issue("d1", "+33612345678", t0).unwrap();
        assert!(c.issue("d1", "+33612345678", t0 + Duration::from_secs(10)).unwrap_err().contains("dans"));
        c.issue("d1", "+33612345678", t0 + Duration::from_secs(61)).unwrap();
        c.issue("d1", "+33612345678", t0 + Duration::from_secs(122)).unwrap();
        assert!(c.issue("d1", "+33612345678", t0 + Duration::from_secs(183)).unwrap_err().contains("heure"));
        // le même numéro, depuis un autre appareil : toujours freiné
        assert!(c.issue("d2", "+33612345678", t0 + Duration::from_secs(183)).unwrap_err().contains("heure"));
        // une heure plus tard
        assert!(c.issue("d1", "+33612345678", t0 + HOUR + Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn signature_matches_ovh_format() {
        let s = signature("secret", "ck", "POST", "https://eu.api.ovh.com/1.0/sms/x/jobs", "{}", 1);
        let raw = "secret+ck+POST+https://eu.api.ovh.com/1.0/sms/x/jobs+{}+1";
        assert_eq!(s, format!("$1${}", hex::encode(Sha1::digest(raw.as_bytes()))));
        assert_eq!(s.len(), 3 + 40);
    }
}
