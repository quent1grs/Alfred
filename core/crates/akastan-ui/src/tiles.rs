//! Tuiles de carte pour le composant `Map` du HUD : fond OpenStreetMap au style sombre de CARTO (accordé au HUD),
//! téléchargées en arrière-plan, gardées en mémoire et sur disque (30 jours). Ce qui sort : les numéros de
//! tuiles de la zone affichée, rien d'autre. Attribution affichée sur chaque carte.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::{Image, ImageFormat};

pub const SIZE: f64 = 256.0;
pub const ATTRIBUTION: &str = "© OpenStreetMap · © CARTO";

enum Tile {
    Loading,
    Ready(Arc<Image>),
    Failed(Instant),
}

type TileCache = Mutex<HashMap<(u8, u32, u32), Tile>>;

static CACHE: LazyLock<TileCache> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Une tuile est arrivée : le HUD doit se redessiner (vu par l'horloge d'une seconde).
pub static DIRTY: AtomicBool = AtomicBool::new(false);

static RUNTIME: LazyLock<Option<tokio::runtime::Runtime>> =
    LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("akastan-tuiles").enable_all().build().ok());

static HTTP: LazyLock<Option<reqwest::Client>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent(concat!("Akastan/", env!("CARGO_PKG_VERSION"), " (assistant personnel)"))
        .timeout(Duration::from_secs(15))
        .build()
        .ok()
});

fn disk_path(z: u8, x: u32, y: u32) -> Option<std::path::PathBuf> {
    let d = directories::ProjectDirs::from("fr", "Akastan", "Akastan")?;
    Some(d.cache_dir().join("tiles").join(z.to_string()).join(x.to_string()).join(format!("{y}.png")))
}

async fn fetch(z: u8, x: u32, y: u32) -> Option<Vec<u8>> {
    let path = disk_path(z, x, y);
    if let Some(p) = &path
        && let Ok(meta) = std::fs::metadata(p)
        && meta.modified().ok().and_then(|m| SystemTime::now().duration_since(m).ok()).is_some_and(|age| age < Duration::from_secs(30 * 86_400))
        && let Ok(b) = std::fs::read(p)
    {
        return Some(b);
    }
    let sub = ["a", "b", "c", "d"][((x + y) % 4) as usize];
    let url = format!("https://{sub}.basemaps.cartocdn.com/dark_all/{z}/{x}/{y}@2x.png");
    let r = HTTP.as_ref()?.get(url).send().await.ok()?.error_for_status().ok()?;
    let bytes = r.bytes().await.ok()?.to_vec();
    if !bytes.starts_with(b"\x89PNG") {
        return None;
    }
    if let Some(p) = path {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, &bytes);
    }
    Some(bytes)
}

/// La tuile si elle est prête ; sinon son téléchargement est lancé (une fois) et `None` est renvoyé.
pub fn get(z: u8, x: u32, y: u32) -> Option<Arc<Image>> {
    let mut cache = CACHE.lock().unwrap();
    match cache.get(&(z, x, y)) {
        Some(Tile::Ready(img)) => return Some(img.clone()),
        Some(Tile::Loading) => return None,
        Some(Tile::Failed(t)) if t.elapsed() < Duration::from_secs(60) => return None,
        _ => {}
    }
    if cache.len() > 600 {
        cache.clear(); // une heure de cartes au plus en mémoire ; le disque garde le reste
    }
    let rt = RUNTIME.as_ref()?;
    cache.insert((z, x, y), Tile::Loading);
    rt.spawn(async move {
        let t = match fetch(z, x, y).await {
            Some(b) => Tile::Ready(Arc::new(Image::from_bytes(ImageFormat::Png, b))),
            None => Tile::Failed(Instant::now()),
        };
        CACHE.lock().unwrap().insert((z, x, y), t);
        DIRTY.store(true, Ordering::Relaxed);
    });
    None
}

/// Projection de Mercator : position en points à l'échelle `z` (monde de 256 × 2^z points).
pub fn project(lat: f64, lon: f64, z: u8) -> (f64, f64) {
    let n = SIZE * 2f64.powi(z as i32);
    let lat = lat.clamp(-85.05, 85.05).to_radians();
    ((lon + 180.0) / 360.0 * n, (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0 * n)
}

/// Zoom et centre (en points du monde) qui cadrent `points` dans `w × h` avec une marge.
pub fn fit(points: &[[f64; 2]], w: f64, h: f64) -> (u8, (f64, f64)) {
    if points.is_empty() {
        return (12, project(45.76, 4.84, 12)); // Lyon par défaut
    }
    let (mut lo_lat, mut hi_lat, mut lo_lon, mut hi_lon) = (90.0f64, -90.0f64, 180.0f64, -180.0f64);
    for p in points {
        lo_lat = lo_lat.min(p[0]);
        hi_lat = hi_lat.max(p[0]);
        lo_lon = lo_lon.min(p[1]);
        hi_lon = hi_lon.max(p[1]);
    }
    let mut z = 16u8;
    while z > 2 {
        let (x0, y0) = project(hi_lat, lo_lon, z);
        let (x1, y1) = project(lo_lat, hi_lon, z);
        if (x1 - x0) <= w - 80.0 && (y1 - y0) <= h - 80.0 {
            break;
        }
        z -= 1;
    }
    let (x0, y0) = project(hi_lat, lo_lon, z);
    let (x1, y1) = project(lo_lat, hi_lon, z);
    (z, ((x0 + x1) / 2.0, (y0 + y1) / 2.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mercator_and_fit() {
        let (x, y) = project(0.0, 0.0, 0);
        assert!((x - 128.0).abs() < 1e-9 && (y - 128.0).abs() < 1e-9);
        let pts = [[45.757, 4.832], [45.760, 4.859]]; // Bellecour → Part-Dieu
        let (z, (cx, cy)) = fit(&pts, 600.0, 340.0);
        assert!((14..=16).contains(&z), "zoom {z}");
        let (ax, _) = project(45.757, 4.832, z);
        assert!(cx > ax);
        assert!(cy > 0.0);
    }
}
