//! Trajets et lieux : adresse → coordonnées (Nominatim, OpenStreetMap), itinéraire (OSRM : voiture, vélo, à
//! pied), transports en commun (Navitia : SNCF, TCL et la plupart des réseaux, clé gratuite) et lieux autour d'un
//! point (Overpass, OpenStreetMap). Serveurs publics par défaut, remplaçables dans Réglages > Services > Cartes.
//!
//! Ce qui sort : les adresses du trajet demandé, ou le point et la catégorie cherchés ; rien d'autre.

use std::time::Duration;

use serde_json::Value;
use tokio::sync::Mutex;

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Car,
    Bike,
    Foot,
    /// Transports en commun (Navitia).
    Transit,
}

impl Mode {
    pub fn parse(s: &str) -> Self {
        let s = s.to_lowercase();
        if ["transport", "commun", "métro", "metro", "tram", "bus", "train", "tcl", "sncf", "ter"].iter().any(|k| s.contains(k)) {
            Self::Transit
        } else if ["vélo", "velo", "bike", "bicycle", "cycl"].iter().any(|k| s.contains(k)) {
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
            Self::Foot | Self::Transit => "foot",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Car => "en voiture",
            Self::Bike => "à vélo",
            Self::Foot => "à pied",
            Self::Transit => "en transports en commun",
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
    /// Transports en commun : étapes du trajet, dans l'ordre.
    pub steps: Vec<Step>,
}

/// Une étape d'un trajet en transports en commun.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Step {
    /// « Métro A », « Tram T1 », « TER », « à pied ».
    pub line: String,
    /// Couleur de la ligne (« ff0000 »), vide à pied.
    pub color: String,
    pub direction: String,
    pub from: String,
    pub to: String,
    /// « 15 h 32 ».
    pub depart: String,
    pub minutes: i64,
}

/// Un lieu trouvé autour d'un point (Overpass).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Poi {
    pub nom: String,
    pub at: [f64; 2],
    pub distance_m: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub adresse: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub horaires: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub telephone: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub site: String,
}

pub struct Router {
    http: reqwest::Client,
    maps: std::sync::RwLock<akastan_core::settings::Maps>,
    navitia: std::sync::RwLock<Option<akastan_core::secrets::Secret>>,
    /// Nominatim demande au plus une requête par seconde.
    last_geocode: Mutex<Option<std::time::Instant>>,
}

/// Catégories de lieux comprises (mot dit par Monsieur → filtres OpenStreetMap).
pub const CATEGORIES: &[(&str, &[&str])] = &[
    ("restaurant", &["amenity=restaurant"]),
    ("cafe", &["amenity=cafe"]),
    ("bar", &["amenity=bar", "amenity=pub"]),
    ("boulangerie", &["shop=bakery"]),
    ("supermarche", &["shop=supermarket", "shop=convenience"]),
    ("pharmacie", &["amenity=pharmacy"]),
    ("medecin", &["amenity=doctors", "amenity=clinic"]),
    ("hopital", &["amenity=hospital"]),
    ("distributeur", &["amenity=atm"]),
    ("banque", &["amenity=bank"]),
    ("poste", &["amenity=post_office"]),
    ("station_service", &["amenity=fuel"]),
    ("recharge", &["amenity=charging_station"]),
    ("parking", &["amenity=parking"]),
    ("velo", &["amenity=bicycle_rental"]),
    ("gare", &["railway=station"]),
    ("metro", &["station=subway", "railway=tram_stop"]),
    ("hotel", &["tourism=hotel"]),
    ("cinema", &["amenity=cinema"]),
    ("musee", &["tourism=museum"]),
    ("parc", &["leisure=park"]),
    ("sport", &["leisure=fitness_centre", "leisure=sports_centre"]),
    ("coiffeur", &["shop=hairdresser"]),
    ("fleuriste", &["shop=florist"]),
    ("librairie", &["shop=books"]),
];

/// Distance en mètres entre deux points (formule de haversine).
pub fn distance_m(a: [f64; 2], b: [f64; 2]) -> f64 {
    let (la1, la2) = (a[0].to_radians(), b[0].to_radians());
    let (dla, dlo) = ((b[0] - a[0]).to_radians(), (b[1] - a[1]).to_radians());
    let h = (dla / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlo / 2.0).sin().powi(2);
    6_371_000.0 * 2.0 * h.sqrt().asin()
}

/// « 20261128T153200 » → « 15 h 32 ».
fn navitia_time(t: &str) -> String {
    match t.split_once('T') {
        Some((_, hm)) if hm.len() >= 4 && hm.is_char_boundary(4) => format!("{} h {}", hm[..2].parse::<u32>().unwrap_or(0), &hm[2..4]),
        _ => String::new(),
    }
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
        Self { http, maps: Default::default(), navitia: Default::default(), last_geocode: Mutex::new(None) }
    }

    /// Serveurs et clé des réglages (relus à chaque enregistrement).
    pub fn configure(&self, maps: akastan_core::settings::Maps, navitia: Option<akastan_core::secrets::Secret>) {
        *self.maps.write().unwrap() = maps;
        *self.navitia.write().unwrap() = navitia;
    }

    pub fn has_transit(&self) -> bool {
        self.navitia.read().unwrap().is_some()
    }

    fn cfg(&self) -> akastan_core::settings::Maps {
        self.maps.read().unwrap().clone()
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
        let cfg = self.cfg();
        let mut query = vec![("q", q.as_str()), ("format", "jsonv2"), ("limit", "1"), ("accept-language", "fr")];
        if !cfg.contact.trim().is_empty() {
            query.push(("email", cfg.contact.trim()));
        }
        let r = self.http.get(format!("{}/search", cfg.nominatim_url.trim_end_matches('/'))).query(&query).send().await?;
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
        if mode == Mode::Transit {
            return self.transit(a, b).await;
        }
        let url = format!(
            "{}/route/v1/driving/{},{};{},{}",
            self.cfg().osrm_url.trim_end_matches('/').replace("{profil}", mode.profile()),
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
        Ok(Route { from: a, to: b, mode, seconds: best["duration"].as_f64().unwrap_or(0.0), meters: best["distance"].as_f64().unwrap_or(0.0), path: thin(&path, 300), steps: Vec::new() })
    }

    /// Trajet en transports en commun, départ maintenant (Navitia).
    async fn transit(&self, a: Place, b: Place) -> Result<Route> {
        let key = self.navitia.read().unwrap().clone().ok_or(Error::Missing("clé Navitia pour les transports en commun (Réglages > Services > Cartes)"))?;
        let r = self
            .http
            .get("https://api.navitia.io/v1/journeys")
            .header("Authorization", key.expose())
            .query(&[("from", format!("{};{}", a.at[1], a.at[0])), ("to", format!("{};{}", b.at[1], b.at[0])), ("count", "1".into()), ("depth", "1".into())])
            .send()
            .await?;
        if !r.status().is_success() {
            return Err(Error::Remote(format!("transports en commun : HTTP {}", r.status())));
        }
        let v: Value = r.json().await?;
        let j = &v["journeys"][0];
        if j.is_null() {
            return Err(Error::Remote(v["error"]["message"].as_str().map(|m| format!("transports en commun : {m}")).unwrap_or_else(|| "aucun trajet en transports en commun".into())));
        }
        let (mut path, mut steps, mut meters) = (Vec::new(), Vec::new(), 0.0);
        for sec in j["sections"].as_array().into_iter().flatten() {
            let coords: Vec<[f64; 2]> = sec["geojson"]["coordinates"].as_array().into_iter().flatten().filter_map(|p| Some([p[1].as_f64()?, p[0].as_f64()?])).collect();
            for w in coords.windows(2) {
                meters += distance_m(w[0], w[1]);
            }
            path.extend(coords);
            let minutes = (sec["duration"].as_f64().unwrap_or(0.0) / 60.0).round() as i64;
            let name = |k: &str| sec[k]["name"].as_str().unwrap_or_default().to_string();
            match sec["type"].as_str().unwrap_or_default() {
                "public_transport" => {
                    let d = &sec["display_informations"];
                    let line = format!("{} {}", d["commercial_mode"].as_str().unwrap_or_default(), d["code"].as_str().unwrap_or_default()).trim().to_string();
                    steps.push(Step { line, color: d["color"].as_str().unwrap_or_default().to_string(), direction: d["direction"].as_str().unwrap_or_default().to_string(), from: name("from"), to: name("to"), depart: navitia_time(sec["departure_date_time"].as_str().unwrap_or_default()), minutes });
                }
                "street_network" | "transfer" if minutes >= 1 => {
                    steps.push(Step { line: "à pied".into(), color: String::new(), direction: String::new(), from: name("from"), to: name("to"), depart: navitia_time(sec["departure_date_time"].as_str().unwrap_or_default()), minutes });
                }
                _ => {}
            }
        }
        Ok(Route { from: a, to: b, mode: Mode::Transit, seconds: j["duration"].as_f64().unwrap_or(0.0), meters, path: thin(&path, 300), steps })
    }

    /// Lieux d'une catégorie autour d'un point, du plus proche au plus loin (12 au plus).
    pub async fn around(&self, at: [f64; 2], category: &str, radius_m: u32) -> Result<Vec<Poi>> {
        let cat = category.trim().to_lowercase().replace(['é', 'è'], "e").replace(' ', "_");
        let Some((_, filters)) = CATEGORIES.iter().find(|(k, _)| *k == cat || cat.starts_with(k)) else {
            return Err(Error::Remote(format!("catégorie inconnue : {category} (connues : {})", CATEGORIES.iter().map(|c| c.0).collect::<Vec<_>>().join(", "))));
        };
        let radius = radius_m.clamp(100, 5000);
        let mut q = String::from("[out:json][timeout:15];(");
        for f in filters.iter() {
            let (k, v) = f.split_once('=').unwrap_or((f, ""));
            for kind in ["node", "way"] {
                q.push_str(&format!("{kind}[\"{k}\"=\"{v}\"](around:{radius},{},{});", at[0], at[1]));
            }
        }
        q.push_str(");out center tags 60;");
        let r = self.http.post(self.cfg().overpass_url).header("Content-Type", "application/x-www-form-urlencoded").body(format!("data={}", url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>())).timeout(Duration::from_secs(20)).send().await?;
        if !r.status().is_success() {
            return Err(Error::Remote(format!("lieux autour : HTTP {}", r.status())));
        }
        let v: Value = r.json().await?;
        let mut out: Vec<Poi> = v["elements"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let lat = e["lat"].as_f64().or(e["center"]["lat"].as_f64())?;
                let lon = e["lon"].as_f64().or(e["center"]["lon"].as_f64())?;
                let t = &e["tags"];
                let s = |k: &str| t[k].as_str().unwrap_or_default().to_string();
                let nom = s("name");
                if nom.is_empty() {
                    return None;
                }
                let adresse = format!("{} {}", s("addr:housenumber"), s("addr:street")).trim().to_string();
                let site = [s("website"), s("contact:website")].into_iter().find(|w| w.starts_with("https://")).unwrap_or_default();
                Some(Poi { nom, at: [lat, lon], distance_m: distance_m(at, [lat, lon]).round() as u32, adresse, horaires: s("opening_hours"), telephone: [s("phone"), s("contact:phone")].into_iter().find(|p| !p.is_empty()).unwrap_or_default(), site })
            })
            .collect();
        out.sort_by_key(|p| p.distance_m);
        out.dedup_by(|a, b| a.nom == b.nom && a.distance_m.abs_diff(b.distance_m) < 60);
        out.truncate(12);
        Ok(out)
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
        assert_eq!(navitia_time("20261128T093200"), "9 h 32");
        assert_eq!(Mode::parse("en métro"), Mode::Transit);
        assert!((distance_m([45.7578, 4.8320], [45.7606, 4.8590]) - 2110.0).abs() < 60.0);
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
