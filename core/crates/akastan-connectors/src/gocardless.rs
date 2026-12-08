//! Banque par GoCardless Bank Account Data (DSP2, lecture seule). Quotas stricts (≈ 4 lectures par jour et par
//! compte) : relevé toutes les 6 h, dernier état gardé en base. Jetons d'accès rangés dans le trousseau.

use std::sync::Arc;
use std::time::Duration;

use akastan_core::actions::ActionSpec;
use akastan_core::domain::{Event, Level, Sensitivity};
use akastan_core::finance::{self, Projection, Transaction};
use akastan_core::secrets::{Secret, Vault, names};
use async_trait::async_trait;
use chrono::{Duration as CDuration, NaiveDate, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{Connector, Error, Result};

const BASE: &str = "https://bankaccountdata.gocardless.com/api/v2";
const BOOKED: [&str; 3] = ["interimBooked", "closingBooked", "expected"];
const AVAILABLE: [&str; 3] = ["interimAvailable", "closingAvailable", "forwardAvailable"];

pub struct Bank {
    http: reqwest::Client,
    vault: Vault,
    id: Secret,
    key: Secret,
    /// Enable Banking à la place de GoCardless (comptes lus dans la session du trousseau).
    eb: Option<crate::enablebanking::EnableBanking>,
    accounts: Vec<String>,
    tz: Tz,
    horizon: i64,
    threshold: f64,
    pub projections: Mutex<Vec<Projection>>,
}

/// Solde « comptabilisé » en priorité (on retranche ensuite nous-mêmes les opérations en attente).
pub fn pick_balance(balances: &[Value]) -> Option<(f64, bool)> {
    let amount = |b: &Value| b["balanceAmount"]["amount"].as_str().and_then(|s| s.parse::<f64>().ok());
    for t in BOOKED {
        if let Some(a) = balances.iter().find(|b| b["balanceType"] == t).and_then(amount) {
            return Some((a, false));
        }
    }
    for t in AVAILABLE {
        if let Some(a) = balances.iter().find(|b| b["balanceType"] == t).and_then(amount) {
            return Some((a, true));
        }
    }
    balances.first().and_then(amount).map(|a| (a, true))
}

pub fn parse_transactions(payload: &Value) -> Vec<Transaction> {
    let mut out = Vec::new();
    for (pending, key) in [(false, "booked"), (true, "pending")] {
        for t in payload[key].as_array().into_iter().flatten() {
            let d = t["bookingDate"].as_str().or(t["valueDate"].as_str());
            let label = t["creditorName"].as_str().or(t["debtorName"].as_str()).or(t["remittanceInformationUnstructured"].as_str()).map(String::from).unwrap_or_else(|| {
                t["remittanceInformationUnstructuredArray"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ")).unwrap_or_else(|| "?".into())
            });
            let amount = t["transactionAmount"]["amount"].as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let id = t["transactionId"].as_str().or(t["internalTransactionId"].as_str()).map(String::from).unwrap_or_else(|| format!("{}:{amount}:{label}", d.unwrap_or("")));
            out.push(Transaction {
                id,
                booked: d.and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()).unwrap_or_else(|| Utc::now().date_naive()),
                amount,
                label: label.chars().take(120).collect(),
                pending,
            });
        }
    }
    out
}

impl Bank {
    #[allow(clippy::too_many_arguments)]
    pub fn new(http: reqwest::Client, vault: Vault, id: Secret, key: Secret, accounts: Vec<String>, tz: Tz, horizon: i64, threshold: f64) -> Arc<Self> {
        Arc::new(Self { http, vault, id, key, eb: None, accounts, tz, horizon, threshold, projections: Mutex::new(Vec::new()) })
    }

    /// Banque par Enable Banking : `app_id` et clé privée de l'application.
    pub fn enable(http: reqwest::Client, vault: Vault, app_id: &str, key: Secret, tz: Tz, horizon: i64, threshold: f64) -> Arc<Self> {
        let eb = crate::enablebanking::EnableBanking::new(http.clone(), app_id, key);
        Arc::new(Self { http, vault, id: Secret::new(""), key: Secret::new(""), eb: Some(eb), accounts: Vec::new(), tz, horizon, threshold, projections: Mutex::new(Vec::new()) })
    }

    /// Comptes à relever : ceux de la session Enable Banking, ou ceux des réglages (GoCardless).
    fn account_list(&self) -> Vec<String> {
        if self.eb.is_some() {
            let stored = self.vault.get(names::ENABLEBANKING_SESSION);
            return stored
                .map(|s| crate::enablebanking::sessions(s.expose()))
                .unwrap_or_default()
                .iter()
                .flat_map(|v| v["accounts"].as_array().cloned().unwrap_or_default())
                .filter_map(|x| x.as_str().map(String::from))
                .collect();
        }
        self.accounts.clone()
    }

    /// Solde et opérations d'un compte, au format commun.
    async fn read(&self, acc: &str, from: chrono::NaiveDate) -> Result<(Option<(f64, bool)>, Vec<Transaction>)> {
        if let Some(eb) = &self.eb {
            let bal = eb.balances(acc).await?;
            let txs = eb.transactions(acc, from).await?;
            return Ok((crate::enablebanking::pick_balance(bal["balances"].as_array().map(Vec::as_slice).unwrap_or(&[])), crate::enablebanking::parse_transactions(&txs)));
        }
        let bal = self.get(&format!("/accounts/{acc}/balances/")).await?;
        let txs = self.get(&format!("/accounts/{acc}/transactions/?date_from={from}")).await?;
        Ok((pick_balance(bal["balances"].as_array().map(Vec::as_slice).unwrap_or(&[])), parse_transactions(&txs["transactions"])))
    }

    async fn token(&self) -> Result<String> {
        let now = Utc::now().timestamp();
        let mut tok: Value = self.vault.get(names::GOCARDLESS_TOKENS).and_then(|s| serde_json::from_str(s.expose()).ok()).unwrap_or(json!({}));
        if tok["access_exp"].as_i64().unwrap_or(0) > now + 60
            && let Some(a) = tok["access"].as_str() {
                return Ok(a.to_string());
            }
        let r = if tok["refresh_exp"].as_i64().unwrap_or(0) > now + 60 {
            self.http.post(format!("{BASE}/token/refresh/")).json(&json!({"refresh": tok["refresh"]})).send().await?
        } else {
            self.http.post(format!("{BASE}/token/new/")).json(&json!({"secret_id": self.id.expose(), "secret_key": self.key.expose()})).send().await?
        };
        if r.status().as_u16() == 401 {
            return Err(Error::Denied("identifiants GoCardless refusés".into()));
        }
        let d: Value = r.error_for_status()?.json().await?;
        tok["access"] = d["access"].clone();
        tok["access_exp"] = json!(now + d["access_expires"].as_i64().unwrap_or(0));
        if d.get("refresh").is_some() {
            tok["refresh"] = d["refresh"].clone();
            tok["refresh_exp"] = json!(now + d["refresh_expires"].as_i64().unwrap_or(0));
        }
        self.vault.set(names::GOCARDLESS_TOKENS, &tok.to_string()).map_err(|e| Error::Remote(e.to_string()))?;
        Ok(tok["access"].as_str().unwrap_or_default().to_string())
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let r = self.http.get(format!("{BASE}{path}")).bearer_auth(self.token().await?).send().await?;
        match r.status().as_u16() {
            429 => Err(Error::Remote("limite DSP2 atteinte".into())),
            401 | 403 => Err(Error::Denied("consentement bancaire expiré".into())),
            _ => Ok(r.error_for_status()?.json().await?),
        }
    }
}

#[async_trait]
impl Connector for Bank {
    fn name(&self) -> &'static str {
        "bank"
    }
    fn poll_every(&self) -> Option<Duration> {
        Some(Duration::from_secs(6 * 3600))
    }

    async fn poll(&self) -> Result<Vec<Event>> {
        let today = Utc::now().with_timezone(&self.tz).date_naive();
        let mut events = Vec::new();
        let mut projections = Vec::new();
        for acc in &self.account_list() {
            if !acc.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                continue;
            }
            let res = self.read(acc, today - CDuration::days(120)).await;
            let (balance, transactions) = match res {
                Ok(v) => v,
                Err(Error::Denied(m)) => {
                    let mut e = Event::new("bank", "consent_expired", acc.clone(), "Accès bancaire expiré : reconnectez votre banque").force(Level::Briefing, "rule:consentement DSP2");
                    e.revision = today.to_string();
                    e.body = m;
                    e.topic = Some(format!("bank:consent:{acc}"));
                    e.public_title = Some("Accès bancaire à renouveler".into());
                    events.push(e);
                    continue;
                }
                Err(e) => {
                    tracing::warn!(erreur = %e, "banque");
                    continue;
                }
            };
            let Some((balance, includes_pending)) = balance else { continue };
            projections.push(finance::project(acc, balance, &transactions, today, self.horizon, self.threshold, includes_pending));
            let cutoff = today - CDuration::days(3); // le premier relevé ramène 120 jours d'historique
            for t in transactions.iter().filter(|t| !t.pending && t.booked >= cutoff) {
                let mut e = Event::new("bank", "transaction", t.id.clone(), format!("{:+.2} € — {}", t.amount, t.label));
                e.sensitivity = Sensitivity::Sensitive;
                e.public_title = Some("Nouvelle opération bancaire".into());
                events.push(e.hint("amount", t.amount));
            }
        }
        // le nombre seulement : jamais un solde ni une opération dans le journal
        tracing::info!(comptes = projections.len(), source = if self.eb.is_some() { "Enable Banking" } else { "GoCardless" }, "banque relevée");
        *self.projections.lock().await = projections;
        Ok(events)
    }

    async fn snapshot(&self) -> Value {
        json!({"comptes": self.projections.lock().await.iter().map(|p| json!({
            "solde": p.balance, "projete": (p.projected() * 100.0).round() / 100.0, "seuil": p.threshold,
            "a_venir": p.upcoming.iter().map(|u| json!({"date": u.date, "montant": u.amount, "libelle": u.label})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>()})
    }

    fn actions(self: Arc<Self>) -> Vec<ActionSpec> {
        let me = self.clone();
        vec![ActionSpec::new("bank.summary", "Soldes, solde projeté et prélèvements à venir.", json!({"type": "object", "properties": {}}), move |_| {
            let me = me.clone();
            async move { Ok(me.snapshot().await) }
        })
        .read_only()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balance_and_transactions() {
        let b = json!([{"balanceType": "interimAvailable", "balanceAmount": {"amount": "90.00"}}, {"balanceType": "closingBooked", "balanceAmount": {"amount": "100.50"}}]);
        assert_eq!(pick_balance(b.as_array().unwrap()), Some((100.5, false)));
        let t = json!({"booked": [{"bookingDate": "2026-11-20", "transactionAmount": {"amount": "-42.10"}, "creditorName": "EDF"}], "pending": [{"transactionAmount": {"amount": "-5"}, "remittanceInformationUnstructuredArray": ["CB", "BOULANGERIE"]}]});
        let tx = parse_transactions(&t);
        assert_eq!(tx[0].label, "EDF");
        assert_eq!(tx[0].amount, -42.1);
        assert!(tx[1].pending && tx[1].label == "CB BOULANGERIE");
    }
}
