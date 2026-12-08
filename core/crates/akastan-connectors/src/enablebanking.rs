//! Banque par Enable Banking (DSP2, lecture seule), en « production restreinte » : usage personnel, seuls les
//! comptes que Monsieur a reliés à l'application sont lisibles. Chaque appel est signé d'un jeton JWT RS256
//! (clé privée de l'application, dans le trousseau, jamais écrite ailleurs). Autorisation de la banque : une fois
//! tous les 180 jours environ ; la banque renvoie vers `REDIRECT` avec un code, que Monsieur recopie.

use akastan_core::finance::Transaction;
use akastan_core::secrets::Secret;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{NaiveDate, Utc};
use serde_json::{Value, json};

use crate::{Error, Result};

pub const BASE: &str = "https://api.enablebanking.com";
/// Adresse de retour déclarée à Enable Banking : aucune page n'y répond, le code est lu dans l'adresse.
pub const REDIRECT: &str = "https://localhost/akastan";

pub struct EnableBanking {
    http: reqwest::Client,
    app_id: String,
    key: Secret,
}

/// La clé privée (PEM, PKCS#8) est-elle utilisable pour signer ?
pub fn check_key(pem: &str) -> Result<()> {
    keypair(pem).map(|_| ())
}

/// La clé sur une seule ligne (le trousseau refuse les secrets sur plusieurs lignes) : le corps base64 du PEM.
pub fn compact_key(pem_text: &str) -> Result<String> {
    let der = pem::parse(pem_text).map_err(|_| Error::Denied("clé privée illisible (PEM attendu)".into()))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(der.contents()))
}

fn keypair(text: &str) -> Result<ring::rsa::KeyPair> {
    let der = if text.contains("-----BEGIN") {
        pem::parse(text).map_err(|_| Error::Denied("clé privée illisible (PEM attendu)".into()))?.contents().to_vec()
    } else {
        base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(|_| Error::Denied("clé privée illisible".into()))?
    };
    ring::rsa::KeyPair::from_pkcs8(&der).map_err(|_| Error::Denied("clé privée refusée (RSA PKCS#8 attendue)".into()))
}

impl EnableBanking {
    pub fn new(http: reqwest::Client, app_id: &str, key: Secret) -> Self {
        Self { http, app_id: app_id.trim().to_string(), key }
    }

    /// Jeton d'une heure : en-tête `kid` = identifiant de l'application, signé RS256.
    fn jwt(&self) -> Result<String> {
        let now = Utc::now().timestamp();
        let head = json!({"typ": "JWT", "alg": "RS256", "kid": self.app_id});
        let body = json!({"iss": "enablebanking.com", "aud": "api.enablebanking.com", "iat": now, "exp": now + 3600});
        let msg = format!("{}.{}", URL_SAFE_NO_PAD.encode(head.to_string()), URL_SAFE_NO_PAD.encode(body.to_string()));
        let kp = keypair(self.key.expose())?;
        let mut sig = vec![0u8; kp.public().modulus_len()];
        kp.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), msg.as_bytes(), &mut sig).map_err(|_| Error::Denied("signature impossible".into()))?;
        Ok(format!("{msg}.{}", URL_SAFE_NO_PAD.encode(sig)))
    }

    async fn call(&self, req: reqwest::RequestBuilder) -> Result<Value> {
        let r = req.bearer_auth(self.jwt()?).send().await?;
        match r.status().as_u16() {
            429 => Err(Error::Remote("limite DSP2 atteinte".into())),
            401 | 403 => Err(Error::Denied("accès bancaire refusé ou expiré".into())),
            s if s >= 400 => {
                let t: String = r.text().await.unwrap_or_default().chars().take(300).collect();
                Err(Error::Remote(format!("Enable Banking {s} : {t}")))
            }
            _ => Ok(r.json().await?),
        }
    }

    /// Banques d'un pays : (nom exact, durée maximale d'accès en secondes).
    pub async fn banks(&self, country: &str) -> Result<Vec<(String, i64)>> {
        let v = self.call(self.http.get(format!("{BASE}/aspsps")).query(&[("country", country), ("service", "AIS")])).await?;
        Ok(v["aspsps"].as_array().into_iter().flatten().filter_map(|a| Some((a["name"].as_str()?.to_string(), a["maximum_consent_validity"].as_i64().unwrap_or(90 * 86_400)))).collect())
    }

    /// Lien d'autorisation de la banque (accès le plus long qu'elle permet, 180 jours au plus).
    pub async fn start(&self, bank: &str, country: &str, max_secs: i64, state: &str) -> Result<String> {
        let until = Utc::now() + chrono::Duration::seconds(max_secs.clamp(86_400, 180 * 86_400) - 600);
        let body = json!({
            "access": {"valid_until": until.to_rfc3339()},
            "aspsp": {"name": bank, "country": country},
            "state": state,
            "redirect_url": REDIRECT,
            "psu_type": "personal",
        });
        let v = self.call(self.http.post(format!("{BASE}/auth")).json(&body)).await?;
        v["url"].as_str().map(String::from).ok_or_else(|| Error::Remote("lien d'autorisation absent".into()))
    }

    /// Le code rendu par la banque devient une session : identifiant, comptes, fin de l'accès.
    pub async fn session(&self, code: &str) -> Result<Value> {
        let v = self.call(self.http.post(format!("{BASE}/sessions")).json(&json!({"code": code}))).await?;
        let accounts: Vec<String> = v["accounts"].as_array().into_iter().flatten().filter_map(|a| a["uid"].as_str().map(String::from)).collect();
        if accounts.is_empty() {
            return Err(Error::Remote("aucun compte : reliez-le d'abord à l'application dans le tableau de bord Enable Banking".into()));
        }
        Ok(json!({"session_id": v["session_id"], "banque": v["aspsp"]["name"], "accounts": accounts, "valid_until": v["access"]["valid_until"]}))
    }

    pub async fn balances(&self, account: &str) -> Result<Value> {
        self.call(self.http.get(format!("{BASE}/accounts/{account}/balances"))).await
    }

    /// Opérations depuis `from` (pages suivies, 10 au plus).
    pub async fn transactions(&self, account: &str, from: NaiveDate) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let mut key: Option<String> = None;
        for _ in 0..10 {
            let mut q = vec![("date_from", from.to_string())];
            if let Some(k) = &key {
                q.push(("continuation_key", k.clone()));
            }
            let v = self.call(self.http.get(format!("{BASE}/accounts/{account}/transactions")).query(&q)).await?;
            out.extend(v["transactions"].as_array().cloned().unwrap_or_default());
            key = v["continuation_key"].as_str().filter(|k| !k.is_empty()).map(String::from);
            if key.is_none() {
                break;
            }
        }
        Ok(out)
    }
}

/// Les accès enregistrés (un par banque) ; l'ancien format (un seul objet) est accepté.
pub fn sessions(stored: &str) -> Vec<Value> {
    match serde_json::from_str::<Value>(stored) {
        Ok(Value::Array(a)) => a,
        Ok(v @ Value::Object(_)) => vec![v],
        _ => Vec::new(),
    }
}

/// Ajoute (ou remplace, pour la même banque) un accès.
pub fn add_session(stored: Option<&str>, new: Value) -> Value {
    let mut all = stored.map(sessions).unwrap_or_default();
    all.retain(|s| s["banque"] != new["banque"]);
    all.push(new);
    Value::Array(all)
}

/// Le code (et l'état) dans l'adresse où la banque a renvoyé Monsieur.
pub fn code_from_url(url: &str) -> Option<(String, String)> {
    let u = url::Url::parse(url.trim()).ok()?;
    let get = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.to_string());
    Some((get("code")?, get("state").unwrap_or_default()))
}

/// Solde comptabilisé en priorité (les opérations en attente sont retranchées ensuite), sinon disponible.
pub fn pick_balance(balances: &[Value]) -> Option<(f64, bool)> {
    let amount = |b: &Value| b["balance_amount"]["amount"].as_str().and_then(|s| s.parse::<f64>().ok()).or(b["balance_amount"]["amount"].as_f64());
    for t in ["CLBD", "ITBD", "XPCD", "OPBD"] {
        if let Some(a) = balances.iter().find(|b| b["balance_type"] == t).and_then(amount) {
            return Some((a, false));
        }
    }
    for t in ["ITAV", "CLAV", "FWAV", "OPAV"] {
        if let Some(a) = balances.iter().find(|b| b["balance_type"] == t).and_then(amount) {
            return Some((a, true));
        }
    }
    balances.first().and_then(amount).map(|a| (a, true))
}

/// Opérations au format commun : montant signé (DBIT négatif), libellé lisible, en attente ou non.
pub fn parse_transactions(list: &[Value]) -> Vec<Transaction> {
    list.iter()
        .map(|t| {
            let raw = t["transaction_amount"]["amount"].as_str().and_then(|s| s.parse::<f64>().ok()).or(t["transaction_amount"]["amount"].as_f64()).unwrap_or(0.0).abs();
            let amount = if t["credit_debit_indicator"] == "DBIT" { -raw } else { raw };
            let d = t["booking_date"].as_str().or(t["value_date"].as_str()).or(t["transaction_date"].as_str());
            let label = t["creditor"]["name"]
                .as_str()
                .or(t["debtor"]["name"].as_str())
                .map(String::from)
                .or_else(|| t["remittance_information"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty()))
                .unwrap_or_else(|| "?".into());
            let id = t["entry_reference"].as_str().or(t["transaction_id"].as_str()).map(String::from).unwrap_or_else(|| format!("{}:{amount}:{label}", d.unwrap_or("")));
            Transaction {
                id,
                booked: d.and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()).unwrap_or_else(|| Utc::now().date_naive()),
                amount,
                label: label.chars().take(120).collect(),
                pending: t["status"] == "PDNG",
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balances_transactions_and_return_address() {
        let b = json!([{"balance_type": "ITAV", "balance_amount": {"amount": "90.00"}}, {"balance_type": "CLBD", "balance_amount": {"amount": "100.50"}}]);
        assert_eq!(pick_balance(b.as_array().unwrap()), Some((100.5, false)));
        let t = json!([
            {"transaction_amount": {"amount": "42.10", "currency": "EUR"}, "credit_debit_indicator": "DBIT", "creditor": {"name": "EDF"}, "booking_date": "2026-11-20", "status": "BOOK", "entry_reference": "a1"},
            {"transaction_amount": {"amount": "5"}, "credit_debit_indicator": "CRDT", "remittance_information": ["VIR", "MAMAN"], "value_date": "2026-11-21", "status": "PDNG"}
        ]);
        let tx = parse_transactions(t.as_array().unwrap());
        assert_eq!((tx[0].amount, tx[0].label.as_str(), tx[0].pending), (-42.1, "EDF", false));
        assert_eq!((tx[1].amount, tx[1].label.as_str(), tx[1].pending), (5.0, "VIR MAMAN", true));
        assert_eq!(code_from_url("https://localhost/akastan?state=xyz&code=abc-123"), Some(("abc-123".into(), "xyz".into())));
        assert_eq!(code_from_url("https://localhost/akastan?error=access_denied"), None);
    }
}
