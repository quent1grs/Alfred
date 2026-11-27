//! Météo Open-Meteo (gratuit, sans clé). Seul le nom de la ville est envoyé. Nouvel essai et dernière prévision
//! en cache si le service répond mal (audit B2) ; « demain » est calculé dans le fuseau de Monsieur.

use std::sync::Arc;

use chrono::{Duration, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{Error, Result, retry};

fn wmo(code: i64) -> &'static str {
    match code {
        0 => "ciel dégagé",
        1 => "plutôt ensoleillé",
        2 => "partiellement nuageux",
        3 => "couvert",
        45 | 48 => "brouillard",
        51 | 53 | 55 => "bruine",
        56 | 57 => "bruine verglaçante",
        61 => "pluie faible",
        63 => "pluie",
        65 => "forte pluie",
        66 | 67 => "pluie verglaçante",
        71 => "neige faible",
        73 => "neige",
        75 => "forte neige",
        77 => "grésil",
        80 | 81 => "averses",
        82 => "fortes averses",
        85 | 86 => "averses de neige",
        95 => "orages",
        96 | 99 => "orages avec grêle",
        _ => "variable",
    }
}

pub struct Weather {
    http: reqwest::Client,
    city: String,
    tz: Tz,
    geo: Mutex<Option<(f64, f64, String)>>,
    cache: Mutex<Option<(chrono::DateTime<Utc>, Value)>>,
}

impl Weather {
    pub fn new(http: reqwest::Client, city: &str, tz: Tz) -> Arc<Self> {
        Arc::new(Self { http, city: city.trim().into(), tz, geo: Mutex::new(None), cache: Mutex::new(None) })
    }

    async fn geocode(&self) -> Result<(f64, f64, String)> {
        if let Some(g) = self.geo.lock().await.clone() {
            return Ok(g);
        }
        if self.city.is_empty() {
            return Err(Error::Missing("ville (Réglages > Général)"));
        }
        let v: Value = retry(|| async {
            Ok(self
                .http
                .get("https://geocoding-api.open-meteo.com/v1/search")
                .query(&[("name", self.city.as_str()), ("count", "1"), ("language", "fr")])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?)
        })
        .await?;
        let hit = &v["results"][0];
        let g = (
            hit["latitude"].as_f64().ok_or_else(|| Error::Remote(format!("ville inconnue : {}", self.city)))?,
            hit["longitude"].as_f64().unwrap_or_default(),
            hit["name"].as_str().unwrap_or(&self.city).to_string(),
        );
        *self.geo.lock().await = Some(g.clone());
        Ok(g)
    }

    async fn raw(&self) -> Result<Value> {
        if let Some((at, v)) = self.cache.lock().await.clone()
            && Utc::now() - at < Duration::minutes(30) {
                return Ok(v);
            }
        let (lat, lon, _) = self.geocode().await?;
        let fetched: Result<Value> = retry(|| async {
            Ok(self
                .http
                .get("https://api.open-meteo.com/v1/forecast")
                .query(&[
                    ("latitude", lat.to_string()),
                    ("longitude", lon.to_string()),
                    ("timezone", self.tz.name().to_string()),
                    ("forecast_days", "7".into()),
                    ("daily", "weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum,precipitation_probability_max,wind_speed_10m_max".into()),
                    ("hourly", "temperature_2m,precipitation_probability,weather_code".into()),
                ])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?)
        })
        .await;
        match fetched {
            Ok(v) => {
                *self.cache.lock().await = Some((Utc::now(), v.clone()));
                Ok(v)
            }
            // service indisponible : dernière prévision connue, même ancienne
            Err(e) => self.cache.lock().await.clone().map(|(_, v)| v).ok_or(e),
        }
    }

    /// Prévision d'un jour (0 = aujourd'hui … 6), résumée pour être dite et montrée.
    pub async fn forecast(&self, day: i64) -> Result<Value> {
        let day = day.clamp(0, 6) as usize;
        let d = self.raw().await?;
        let name = self.geocode().await?.2;
        let daily = &d["daily"];
        let target = daily["time"][day].as_str().unwrap_or_default().to_string();
        let hours: Vec<usize> = d["hourly"]["time"]
            .as_array()
            .map(|a| a.iter().enumerate().filter(|(_, t)| t.as_str().is_some_and(|t| t.starts_with(&target))).map(|(i, _)| i).collect())
            .unwrap_or_default();
        let hourly_temp: Vec<f64> = hours.iter().filter_map(|&i| d["hourly"]["temperature_2m"][i].as_f64()).collect();
        let periods: Vec<Value> = [("matin", 7..12), ("après-midi", 12..18), ("soirée", 18..23)]
            .into_iter()
            .filter_map(|(label, range)| {
                let idx: Vec<usize> = hours.iter().copied().filter(|&i| range.contains(&(i % 24))).collect();
                if idx.is_empty() {
                    return None;
                }
                let rain = idx.iter().filter_map(|&i| d["hourly"]["precipitation_probability"][i].as_i64()).max().unwrap_or(0);
                let code = idx.iter().filter_map(|&i| d["hourly"]["weather_code"][i].as_i64()).max().unwrap_or(-1);
                Some(json!({"periode": label, "pluie_max_pct": rain, "temps": wmo(code)}))
            })
            .collect();
        Ok(json!({
            "ville": name,
            "date": target,
            "temps": wmo(daily["weather_code"][day].as_i64().unwrap_or(-1)),
            "min_c": daily["temperature_2m_min"][day].as_f64().map(|x| x.round() + 0.0),
            "max_c": daily["temperature_2m_max"][day].as_f64().map(|x| x.round() + 0.0),
            "pluie_mm": daily["precipitation_sum"][day].as_f64().map(|x| (x * 10.0).round() / 10.0),
            "pluie_proba_max_pct": daily["precipitation_probability_max"][day],
            "vent_max_kmh": daily["wind_speed_10m_max"][day].as_f64().map(f64::round),
            "periodes": periods,
            "temperatures_horaires": hourly_temp.iter().step_by(2).skip(3).take(9).map(|t| t.round()).collect::<Vec<_>>(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codes() {
        assert_eq!(wmo(0), "ciel dégagé");
        assert_eq!(wmo(1234), "variable");
    }
}
