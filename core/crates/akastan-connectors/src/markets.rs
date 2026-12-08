//! Marchés : cours de la liste de Monsieur (actions, indices, devises, cryptos), variation du jour, historique pour
//! les courbes du HUD, alerte au Vigile quand une valeur bouge fort. Toutes les 30 minutes.
//!
//! Source : l'API de graphiques de Yahoo Finance, publique et sans clé, **non officielle** (elle peut changer) ;
//! seuls les symboles demandés partent (« AIR.PA », « ^FCHI », « EURUSD=X », « BTC-EUR »).

use std::sync::Arc;
use std::time::Duration;

use akastan_core::actions::ActionSpec;
use akastan_core::domain::{Event, Level, Sensitivity};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{Connector, Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct Quote {
    pub symbol: String,
    pub name: String,
    pub price: f64,
    pub previous: f64,
    pub currency: String,
}

impl Quote {
    pub fn change_pct(&self) -> f64 {
        if self.previous == 0.0 { 0.0 } else { (self.price - self.previous) / self.previous * 100.0 }
    }
}

pub struct Markets {
    http: reqwest::Client,
    watch: Vec<String>,
    /// Variation du jour (en %, valeur absolue) qui déclenche une alerte.
    alert_pct: f64,
    last: Mutex<Vec<Quote>>,
}

fn valid_symbol(s: &str) -> bool {
    !s.is_empty() && s.len() <= 24 && s.chars().all(|c| c.is_ascii_alphanumeric() || "^.=-".contains(c))
}

impl Markets {
    pub fn new(http: reqwest::Client, watch: Vec<String>, alert_pct: f64) -> Arc<Self> {
        let watch = watch.into_iter().map(|s| s.trim().to_uppercase()).filter(|s| valid_symbol(s)).collect();
        Arc::new(Self { http, watch, alert_pct, last: Mutex::new(Vec::new()) })
    }

    async fn chart(&self, symbol: &str, range: &str, interval: &str) -> Result<Value> {
        if !valid_symbol(symbol) {
            return Err(Error::Remote(format!("symbole invalide : {symbol}")));
        }
        let url = format!("https://query1.finance.yahoo.com/v8/finance/chart/{symbol}");
        let r = self.http.get(url).query(&[("range", range), ("interval", interval)]).header("User-Agent", "Mozilla/5.0").send().await?;
        if !r.status().is_success() {
            return Err(Error::Remote(format!("cours de {symbol} : HTTP {}", r.status())));
        }
        let v: Value = r.json().await?;
        let res = v["chart"]["result"][0].clone();
        if res.is_null() {
            return Err(Error::Remote(format!("symbole inconnu : {symbol}")));
        }
        Ok(res)
    }

    pub async fn quote(&self, symbol: &str) -> Result<Quote> {
        let r = self.chart(symbol, "5d", "1d").await?;
        let m = &r["meta"];
        let price = m["regularMarketPrice"].as_f64().ok_or_else(|| Error::Remote("cours absent".into()))?;
        let previous = m["chartPreviousClose"].as_f64().or_else(|| m["previousClose"].as_f64()).unwrap_or(price);
        Ok(Quote {
            symbol: symbol.to_uppercase(),
            name: m["shortName"].as_str().or(m["longName"].as_str()).unwrap_or(symbol).to_string(),
            price,
            previous,
            currency: m["currency"].as_str().unwrap_or("").to_string(),
        })
    }

    /// Historique de clôture : (dates, valeurs) pour une courbe.
    pub async fn history(&self, symbol: &str, range: &str) -> Result<Value> {
        let (range, interval) = match range {
            "5d" => ("5d", "1h"),
            "1mo" => ("1mo", "1d"),
            "6mo" => ("6mo", "1d"),
            "1y" => ("1y", "1wk"),
            "5y" => ("5y", "1mo"),
            _ => ("1mo", "1d"),
        };
        let r = self.chart(symbol, range, interval).await?;
        let times: Vec<i64> = r["timestamp"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
        let closes: Vec<Option<f64>> = r["indicators"]["quote"][0]["close"].as_array().into_iter().flatten().map(Value::as_f64).collect();
        let points: Vec<(String, f64)> = times
            .iter()
            .zip(closes)
            .filter_map(|(t, c)| Some((chrono::DateTime::from_timestamp(*t, 0)?.format("%d/%m").to_string(), c?)))
            .collect();
        // au plus 60 points (la courbe du HUD est petite)
        let step = points.len().div_ceil(60).max(1);
        let pts: Vec<&(String, f64)> = points.iter().step_by(step).collect();
        Ok(json!({"symbole": symbol, "libelles": pts.iter().map(|p| p.0.clone()).collect::<Vec<_>>(), "points": pts.iter().map(|p| (p.1 * 100.0).round() / 100.0).collect::<Vec<_>>()}))
    }

    fn quote_json(q: &Quote) -> Value {
        json!({"symbole": q.symbol, "nom": q.name, "cours": (q.price * 100.0).round() / 100.0, "devise": q.currency, "variation_pct": (q.change_pct() * 100.0).round() / 100.0})
    }
}

#[async_trait]
impl Connector for Markets {
    fn name(&self) -> &'static str {
        "markets"
    }
    fn poll_every(&self) -> Option<Duration> {
        (!self.watch.is_empty()).then_some(Duration::from_secs(30 * 60))
    }

    async fn poll(&self) -> Result<Vec<Event>> {
        let mut quotes = Vec::new();
        let mut events = Vec::new();
        for s in &self.watch {
            match self.quote(s).await {
                Ok(q) => {
                    let ch = q.change_pct();
                    if ch.abs() >= self.alert_pct {
                        let day = chrono::Utc::now().format("%Y-%m-%d");
                        let mut ev = Event::new("markets", "move", format!("{}:{day}", q.symbol), format!("{} {:+.1} % aujourd'hui ({:.2} {})", q.name, ch, q.price, q.currency))
                            .force(if ch.abs() >= self.alert_pct * 2.0 { Level::Briefing } else { Level::Passive }, "rule:mouvement de bourse");
                        ev.public_title = Some("Mouvement de bourse".into());
                        ev.sensitivity = Sensitivity::Sensitive;
                        events.push(ev);
                    }
                    quotes.push(q);
                }
                Err(e) => tracing::debug!(symbole = %s, erreur = %e, "cours"),
            }
            tokio::time::sleep(Duration::from_millis(300)).await; // discret avec l'API
        }
        if quotes.is_empty() && !self.watch.is_empty() {
            return Err(Error::Remote("aucun cours reçu".into()));
        }
        *self.last.lock().await = quotes;
        Ok(events)
    }

    async fn snapshot(&self) -> Value {
        json!({"cours": self.last.lock().await.iter().map(Self::quote_json).collect::<Vec<_>>()})
    }

    fn actions(self: Arc<Self>) -> Vec<ActionSpec> {
        let (a, b) = (self.clone(), self.clone());
        vec![
            ActionSpec::new(
                "bourse.cours",
                "Cours actuels et variation du jour. Symboles Yahoo Finance : AIR.PA (Airbus, Paris), ^FCHI (CAC 40), AAPL, EURUSD=X, BTC-EUR… Sans symbole : la liste de Monsieur.",
                json!({"type": "object", "properties": {"symboles": {"type": "array", "items": {"type": "string"}}}}),
                move |p: Value| {
                    let m = a.clone();
                    async move {
                        let list: Vec<String> = p["symboles"].as_array().map(|l| l.iter().filter_map(|x| x.as_str().map(String::from)).collect()).filter(|l: &Vec<String>| !l.is_empty()).unwrap_or_else(|| m.watch.clone());
                        let mut out = Vec::new();
                        for s in list.iter().take(12) {
                            out.push(match m.quote(s).await {
                                Ok(q) => Self::quote_json(&q),
                                Err(e) => json!({"symbole": s, "erreur": e.to_string()}),
                            });
                        }
                        Ok(json!(out))
                    }
                },
            )
            .read_only(),
            ActionSpec::new(
                "bourse.historique",
                "Historique d'un cours pour une courbe dans le HUD (periode : 5d, 1mo, 6mo, 1y, 5y).",
                json!({"type": "object", "required": ["symbole"], "properties": {"symbole": {"type": "string"}, "periode": {"type": "string"}}}),
                move |p: Value| {
                    let m = b.clone();
                    async move { Ok(m.history(p["symbole"].as_str().unwrap_or_default(), p["periode"].as_str().unwrap_or("1mo")).await?) }
                },
            )
            .read_only(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_and_change() {
        assert!(valid_symbol("AIR.PA") && valid_symbol("^FCHI") && valid_symbol("EURUSD=X") && valid_symbol("BTC-EUR"));
        assert!(!valid_symbol("../etc") && !valid_symbol("a b") && !valid_symbol(""));
        let q = Quote { symbol: "X".into(), name: "X".into(), price: 95.0, previous: 100.0, currency: "EUR".into() };
        assert!((q.change_pct() + 5.0).abs() < 1e-9);
    }

    #[tokio::test]
    #[ignore]
    async fn live_quotes() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let m = Markets::new(crate::http_client(), vec!["^FCHI".into(), "AIR.PA".into()], 5.0);
        let q = m.quote("^FCHI").await.unwrap();
        eprintln!("{q:?} {:+.2} %", q.change_pct());
        let h = m.history("AIR.PA", "1mo").await.unwrap();
        assert!(h["points"].as_array().unwrap().len() > 5);
    }
}
