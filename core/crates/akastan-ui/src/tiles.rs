//! Tuiles de carte pour le composant `Map` du HUD : la carte standard d'OpenStreetMap (sans clé ; CARTO en
//! exige une désormais), téléchargées en arrière-plan, gardées en mémoire et sur disque (30 jours), comme le
//! demande le règlement des serveurs d'OpenStreetMap (usage modéré, identifié, avec cache). Ce qui sort : les
//! numéros de tuiles de la zone affichée, rien d'autre. Attribution affichée sur chaque carte.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::{Image, ImageFormat};

pub const SIZE: f64 = 256.0;
const ATTRIBUTION_OSM: &str = "© les contributeurs d'OpenStreetMap";
const ATTRIBUTION_MAPTILER: &str = "© MapTiler © les contributeurs d'OpenStreetMap";

/// Clé MapTiler (reçue du noyau) : avec elle, fond sombre « dataviz-dark » ; sans elle, OpenStreetMap standard.
static MAPTILER: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

/// Fixe (ou retire) la clé MapTiler ; les tuiles déjà en mémoire sont oubliées si le fond change.
pub fn set_maptiler_key(key: Option<String>) {
    let key = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric()));
    let mut g = MAPTILER.lock().unwrap();
    if *g != key {
        *g = key;
        CACHE.lock().unwrap().clear();
        DIRTY.store(true, Ordering::Relaxed);
    }
}

fn maptiler() -> Option<String> {
    MAPTILER.lock().unwrap().clone()
}

/// Mention des sources de la carte affichée.
pub fn attribution() -> &'static str {
    if maptiler().is_some() { ATTRIBUTION_MAPTILER } else { ATTRIBUTION_OSM }
}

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
    Some(d.cache_dir().join(if maptiler().is_some() { "tiles-maptiler-dark" } else { "tiles-osm" }).join(z.to_string()).join(x.to_string()).join(format!("{y}.png")))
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
    let url = match maptiler() {
        Some(k) => format!("https://api.maptiler.com/maps/dataviz-dark/256/{z}/{x}/{y}.png?key={k}"),
        None => format!("https://tile.openstreetmap.org/{z}/{x}/{y}.png"),
    };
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

// — images trouvées par Alfred (composant Image) —

static IMAGES: LazyLock<Mutex<HashMap<String, Tile>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const MAX_IMAGE: usize = 4 * 1024 * 1024;

fn is_public(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_multicast() || v.is_documentation() || (o[0] == 100 && (64..128).contains(&o[1])) || o[0] == 0)
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            !(v.is_loopback() || v.is_unspecified() || v.is_multicast() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || v.to_ipv4_mapped().is_some_and(|m| !is_public(IpAddr::V4(m))))
        }
    }
}

fn format_of(b: &[u8]) -> Option<ImageFormat> {
    if b.starts_with(b"\x89PNG") {
        Some(ImageFormat::Png)
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(ImageFormat::Jpeg)
    } else if b.starts_with(b"GIF8") {
        Some(ImageFormat::Gif)
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else {
        None
    }
}

/// Image publique en HTTPS : adresse vérifiée (jamais le réseau local), 3 redirections au plus, 4 Mo au plus.
async fn fetch_image(url: &str) -> Option<(ImageFormat, Vec<u8>)> {
    let mut url = reqwest::Url::parse(url).ok()?;
    for _ in 0..4 {
        if url.scheme() != "https" {
            return None;
        }
        let host = url.host_str()?.to_string();
        let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), url.port_or_known_default().unwrap_or(443))).await.ok()?.collect();
        if addrs.is_empty() || addrs.iter().any(|a| !is_public(a.ip())) {
            return None;
        }
        let client = reqwest::Client::builder()
            .resolve(&host, addrs[0])
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .user_agent(concat!("Mozilla/5.0 (compatible; Akastan/", env!("CARGO_PKG_VERSION"), ")"))
            .build()
            .ok()?;
        let r = client.get(url.clone()).header("Accept", "image/*").send().await.ok()?;
        if r.status().is_redirection() {
            url = url.join(r.headers().get("location")?.to_str().ok()?).ok()?;
            continue;
        }
        if !r.status().is_success() || r.content_length().is_some_and(|n| n as usize > MAX_IMAGE) {
            return None;
        }
        let mut r = r;
        let mut body = Vec::new();
        while let Some(chunk) = r.chunk().await.ok()? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_IMAGE {
                return None;
            }
        }
        return format_of(&body).map(|f| (f, body));
    }
    None
}

/// L'image si elle est prête ; sinon son téléchargement est lancé (une fois).
pub fn image(url: &str) -> Option<Arc<Image>> {
    if !url.starts_with("https://") || url.len() > 2000 {
        return None;
    }
    let mut cache = IMAGES.lock().unwrap();
    match cache.get(url) {
        Some(Tile::Ready(img)) => return Some(img.clone()),
        Some(Tile::Loading) => return None,
        Some(Tile::Failed(t)) if t.elapsed() < Duration::from_secs(300) => return None,
        _ => {}
    }
    if cache.len() > 120 {
        cache.clear();
    }
    let rt = RUNTIME.as_ref()?;
    cache.insert(url.to_string(), Tile::Loading);
    let u = url.to_string();
    rt.spawn(async move {
        let t = match fetch_image(&u).await {
            Some((f, b)) => Tile::Ready(Arc::new(Image::from_bytes(f, b))),
            None => Tile::Failed(Instant::now()),
        };
        IMAGES.lock().unwrap().insert(u, t);
        DIRTY.store(true, Ordering::Relaxed);
    });
    None
}

/// Ouvre une page web dans le navigateur de Monsieur (clic sur « Ouvrir »).
pub fn open_url(url: &str) {
    let ok = (url.starts_with("https://") || url.starts_with("http://")) && url.len() < 2000 && !url.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'' || c.is_control());
    if !ok {
        return;
    }
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        eprintln!("akastan : navigateur indisponible ({e})");
    }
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
    fn image_formats_and_guards() {
        assert_eq!(format_of(b"\x89PNG\r\n"), Some(ImageFormat::Png));
        assert_eq!(format_of(&[0xff, 0xd8, 0xff, 0xe0]), Some(ImageFormat::Jpeg));
        assert_eq!(format_of(b"<html>"), None);
        assert!(!is_public("192.168.1.1".parse().unwrap()) && !is_public("127.0.0.1".parse().unwrap()) && is_public("1.1.1.1".parse().unwrap()));
        assert!(image("http://x/a.png").is_none() && image("file:///etc/passwd").is_none());
    }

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
