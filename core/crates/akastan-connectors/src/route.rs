//! Trajets : adresse → coordonnées (Nominatim, OpenStreetMap) et itinéraire (OSRM, serveurs publics
//! d'OpenStreetMap Allemagne : voiture, vélo, à pied). Sans clé.
//!
//! Ce qui sort : les deux adresses du trajet demandé, rien d'autre. Les transports en commun (horaires SNCF, TCL)
//! demandent une API à clé : pas ici.

use std::time::Duration;

use serde_json::Value;
use tokio::sync::Mutex;

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Car,
    Bike,
    Foot,
}

impl Mode {
    pub fn parse(s: &str) -> Self {
        let s = s.to_lowercase();
        if ["vélo", "velo", "bike", "bicycle", "cycl"].iter().any(|k| s.contains(k)) {
            Self::Bike
        } else if ["pied", "marche", "foot", "walk"].iter().any(|k| s.contains(k)) {
            Self::Foot
        } else {
            Self::Car
        }
    }
    fn profile(self) -> &'static str {
        match self {
            Self::Car => "car",
            Self::Bike => "bike",
            Self::Foot => "foot",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Car => "en voiture",
            Self::Bike => "à vélo",
            Self::Foot => "à pied",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    /// (latitude, longitude)
    pub at: [f64; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub from: Place,
    pub to: Place,
    pub mode: Mode,
    pub seconds: f64,
    pub meters: f64,
    /// Tracé simplifié : (latitude, longitude), 300 points au plus.
    pub path: Vec<[f64; 2]>,
}

pub struct Router {
    http: reqwest::Client,
    /// Nominatim demande au plus une requête par seconde.
    last_geocode: Mutex<Option<std::time::Instant>>,
}

/// Courte description du lieu (« Gare Part-Dieu, Lyon ») à partir du nom complet de Nominatim.
fn short_name(display: &str) -> String {
    display.split(", ").take(3).collect::<Vec<_>>().join(", ")
}

/// Garde au plus `max` points, en conservant le premier et le dernier.
pub fn thin(path: &[[f64; 2]], max: usize) -> Vec<[f64; 2]> {
    if path.len() <= max || max < 2 {
        return path.to_vec();
    }
    let step = (path.len() - 1) as f64 / (max - 1) as f64;
    (0..max).map(|i| path[((i as f64 * step).round() as usize).min(path.len() - 1)]).collect()
}

impl Router {
    pub fn new(http: reqwest::Client) -> Self {
        Self { http, last_geocode: Mutex::new(None) }
    }

    pub async fn geocode(&self, q: &str) -> Result<Place> {
        let q: String = q.trim().chars().take(200).collect();
        if q.is_empty() {
            return Err(Error::Remote("adresse vide".into()));
        }
        {
            let mut last = self.last_geocode.lock().await;
            if let Some(t) = *last {
                let wait = Duration::from_millis(1100).saturating_sub(t.elapsed());
                tokio::time::sleep(wait).await;
            }
            *last = Some(std::time::Instant::now());
        }
        let r = self
            .http
            .get("https://nominatim.openstreetmap.org/search")
            .query(&[("q", q.as_str()), ("format", "jsonv2"), ("limit", "1"), ("accept-language", "fr")])
            .send()
            .await?;
        if !r.status().is_success() {
            return Err(Error::Remote(format!("recherche d'adresse : HTTP {}", r.status())));
        }
        let v: Value = r.json().await?;
        let hit = &v[0];
        let lat = hit["lat"].as_str().and_then(|s| s.parse::<f64>().ok());
        let lon = hit["lon"].as_str().and_then(|s| s.parse::<f64>().ok());
        match (lat, lon) {
            (Some(lat), Some(lon)) => Ok(Place { name: short_name(hit["display_name"].as_str().unwrap_or(&q)), at: [lat, lon] }),
            _ => Err(Error::Remote(format!("adresse introuvable : {q}"))),
        }
    }

    pub async fn route(&self, from: &str, to: &str, mode: Mode) -> Result<Route> {
        let a = self.geocode(from).await?;
        let b = self.geocode(to).await?;
        let url = format!(
            "https://routing.openstreetmap.de/routed-{}/route/v1/driving/{},{};{},{}",
            mode.profile(),
            a.at[1],
            a.at[0],
            b.at[1],
            b.at[0]
        );
        let r = self.http.get(url).query(&[("overview", "full"), ("geometries", "geojson")]).send().await?;
        if !r.status().is_success() {
            return Err(Error::Remote(format!("itinéraire : HTTP {}", r.status())));
        }
        let v: Value = r.json().await?;
        let best = &v["routes"][0];
        if best.is_null() {
            return Err(Error::Remote("aucun itinéraire trouvé".into()));
        }
        let path: Vec<[f64; 2]> = best["geometry"]["coordinates"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some([p[1].as_f64()?, p[0].as_f64()?]))
            .collect();
        Ok(Route { from: a, to: b, mode, seconds: best["duration"].as_f64().unwrap_or(0.0), meters: best["distance"].as_f64().unwrap_or(0.0), path: thin(&path, 300) })
    }
}

/// « 1 h 05 », « 23 min ».
pub fn duration_fr(seconds: f64) -> String {
    let m = (seconds / 60.0).round() as i64;
    if m >= 60 { format!("{} h {:02}", m / 60, m % 60) } else { format!("{} min", m.max(1)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinning_and_labels() {
        let p: Vec<[f64; 2]> = (0..1000).map(|i| [i as f64, 0.0]).collect();
        let t = thin(&p, 300);
        assert_eq!(t.len(), 300);
        assert_eq!((t[0], *t.last().unwrap()), (p[0], p[999]));
        assert_eq!(duration_fr(65.0 * 60.0), "1 h 05");
        assert_eq!(duration_fr(20.0), "1 min");
        assert_eq!(Mode::parse("à vélo"), Mode::Bike);
        assert_eq!(Mode::parse("à pied"), Mode::Foot);
        assert_eq!(Mode::parse("voiture"), Mode::Car);
        assert_eq!(short_name("Gare Part-Dieu, Boulevard Vivier-Merle, Lyon, Métropole, France"), "Gare Part-Dieu, Boulevard Vivier-Merle, Lyon");
    }

    #[tokio::test]
    #[ignore]
    async fn live_route() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let r = Router::new(crate::http_client()).route("Place Bellecour, Lyon", "Gare Part-Dieu, Lyon", Mode::Bike).await.unwrap();
        eprintln!("{} → {} : {} {} km, {} points", r.from.name, r.to.name, duration_fr(r.seconds), r.meters / 1000.0, r.path.len());
        assert!(r.path.len() > 5);
    }
}
