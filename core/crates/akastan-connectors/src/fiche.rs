//! Fiche d'une page : ce que la page dit d'elle-même en données structurées (schema.org en JSON-LD, celles que
//! lisent les moteurs de recherche), sinon ses balises Open Graph. Produit (prix, disponibilité, vendeur, note),
//! recette, événement, film, lieu ou commerce, article. Aucune IA : la page le déclare, on le lit.
//!
//! Contenu externe : seulement affiché, jamais interprété comme une consigne.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

static LD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<script[^>]+type\s*=\s*["']application/ld\+json["'][^>]*>(.*?)</script>"#).unwrap());
static META: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<meta\s+[^>]*>"#).unwrap());
static ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)\b(property|name|itemprop|content)\s*=\s*["']([^"']*)["']"#).unwrap());

const MAX_LD: usize = 400_000;

/// Types reconnus, par ordre d'intérêt ; (type schema.org, genre de fiche).
const KINDS: [(&str, &str); 22] = [
    ("Product", "produit"),
    ("ProductGroup", "produit"),
    ("Recipe", "recette"),
    ("Event", "evenement"),
    ("MusicEvent", "evenement"),
    ("TheaterEvent", "evenement"),
    ("SportsEvent", "evenement"),
    ("Movie", "film"),
    ("TVSeries", "film"),
    ("Book", "livre"),
    ("Restaurant", "lieu"),
    ("Hotel", "lieu"),
    ("LocalBusiness", "lieu"),
    ("Store", "lieu"),
    ("Museum", "lieu"),
    ("TouristAttraction", "lieu"),
    ("Place", "lieu"),
    ("JobPosting", "emploi"),
    ("NewsArticle", "article"),
    ("Article", "article"),
    ("BlogPosting", "article"),
    ("VideoObject", "video"),
];

fn types(v: &Value) -> Vec<String> {
    match &v["@type"] {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    }
}

/// Tous les objets d'un bloc JSON-LD (tableaux, `@graph`, entité principale).
fn flatten(v: &Value, out: &mut Vec<Value>, depth: usize) {
    if depth > 4 || out.len() > 200 {
        return;
    }
    match v {
        Value::Array(a) => a.iter().for_each(|x| flatten(x, out, depth + 1)),
        Value::Object(o) => {
            if let Some(g) = o.get("@graph") {
                flatten(g, out, depth + 1);
            }
            if let Some(m) = o.get("mainEntity") {
                flatten(m, out, depth + 1);
            }
            if o.contains_key("@type") {
                out.push(v.clone());
            }
        }
        _ => {}
    }
}

fn text(v: &Value) -> Option<String> {
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Object(o) => o.get("name").or(o.get("@value")).and_then(|x| x.as_str()).map(String::from)?,
        Value::Array(a) => return a.iter().find_map(text),
        _ => return None,
    };
    let s = crate::web::html_to_text(&s).1;
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then(|| s.chars().take(400).collect())
}

fn image(v: &Value, base: &url::Url) -> Option<String> {
    let raw = match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => return a.iter().find_map(|x| image(x, base)),
        Value::Object(o) => o.get("url").or(o.get("contentUrl")).and_then(|x| x.as_str())?.to_string(),
        _ => return None,
    };
    base.join(&raw).ok().filter(|u| u.scheme() == "https").map(|u| u.to_string())
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.replace(['\u{a0}', ' '], "").replace(',', ".").parse().ok(),
        _ => None,
    }
}

/// « PT1H30M » → « 1 h 30 ».
fn duration(v: &Value) -> Option<String> {
    let s = v.as_str()?.to_uppercase();
    let t = s.split('T').nth(1).unwrap_or(&s);
    let grab = |u: char| t.split(u).next().and_then(|x| x.rsplit(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse::<u32>().ok()).filter(|_| t.contains(u));
    match (grab('H'), grab('M')) {
        (Some(h), Some(m)) if m > 0 => Some(format!("{h} h {m:02}")),
        (Some(h), _) => Some(format!("{h} h")),
        (None, Some(m)) => Some(format!("{m} min")),
        _ => None,
    }
}

fn address(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => text(&json!(s)),
        Value::Object(o) => {
            let parts: Vec<String> = ["streetAddress", "postalCode", "addressLocality"].iter().filter_map(|k| o.get(*k).and_then(text)).collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        Value::Array(a) => a.iter().find_map(address),
        _ => None,
    }
}

fn availability(v: &Value) -> Option<&'static str> {
    let s = v.as_str()?.to_lowercase();
    Some(if s.contains("instock") || s.contains("limitedavailability") || s.contains("onlineonly") {
        "en stock"
    } else if s.contains("preorder") || s.contains("presale") {
        "en précommande"
    } else if s.contains("outofstock") || s.contains("soldout") || s.contains("discontinued") {
        "épuisé"
    } else if s.contains("backorder") {
        "sur commande"
    } else {
        return None;
    })
}

fn put(m: &mut Map<String, Value>, k: &str, v: Option<impl Into<Value>>) {
    if let Some(v) = v {
        m.insert(k.into(), v.into());
    }
}

/// Fiche normalisée d'un objet schema.org.
fn normalize(kind: &str, v: &Value, base: &url::Url) -> Value {
    let mut m = Map::new();
    m.insert("type".into(), json!(kind));
    put(&mut m, "nom", text(&v["name"]).or_else(|| text(&v["headline"])));
    put(&mut m, "image", image(&v["image"], base).or_else(|| image(&v["thumbnailUrl"], base)));
    put(&mut m, "description", text(&v["description"]).map(|d| d.chars().take(300).collect::<String>()));
    put(&mut m, "marque", text(&v["brand"]));
    // offres : objet, liste, ou offre agrégée (prix le plus bas)
    let offers = if v["offers"].is_null() && v["hasVariant"].is_array() { &v["hasVariant"][0]["offers"] } else { &v["offers"] };
    let offer = if offers.is_array() { &offers[0] } else { offers };
    put(&mut m, "prix", number(&offer["price"]).or_else(|| number(&offer["lowPrice"])).or_else(|| number(&offer["priceSpecification"]["price"])));
    put(&mut m, "prix_max", number(&offer["highPrice"]));
    put(&mut m, "devise", text(&offer["priceCurrency"]).or_else(|| text(&offer["priceSpecification"]["priceCurrency"])));
    put(&mut m, "dispo", availability(&offer["availability"]));
    put(&mut m, "vendeur", text(&offer["seller"]));
    let rating = &v["aggregateRating"];
    put(&mut m, "note", number(&rating["ratingValue"]));
    put(&mut m, "note_max", number(&rating["bestRating"]));
    put(&mut m, "avis", number(&rating["reviewCount"]).or_else(|| number(&rating["ratingCount"])).map(|n| n as u64));
    put(&mut m, "date", text(&v["startDate"]).or_else(|| text(&v["datePublished"])));
    put(&mut m, "fin", text(&v["endDate"]));
    put(&mut m, "lieu", text(&v["location"]));
    put(&mut m, "adresse", address(&v["address"]).or_else(|| address(&v["location"]["address"])).or_else(|| address(&v["jobLocation"]["address"])));
    put(&mut m, "telephone", text(&v["telephone"]));
    put(&mut m, "horaires", text(&v["openingHours"]));
    put(&mut m, "auteur", text(&v["author"]).or_else(|| text(&v["director"])).or_else(|| text(&v["hiringOrganization"])));
    put(&mut m, "duree", duration(&v["totalTime"]).or_else(|| duration(&v["duration"])));
    put(&mut m, "portions", text(&v["recipeYield"]));
    put(&mut m, "salaire", text(&v["baseSalary"]["value"]["value"]).or_else(|| text(&v["baseSalary"]["value"]["minValue"])));
    if let Some(list) = v["recipeIngredient"].as_array() {
        m.insert("ingredients".into(), json!(list.iter().filter_map(text).take(15).collect::<Vec<_>>()));
    }
    Value::Object(m)
}

/// Balises Open Graph et `product:*` (pages sans JSON-LD).
fn open_graph(html: &str, base: &url::Url) -> Option<Value> {
    let mut tags = std::collections::HashMap::new();
    for m in META.find_iter(html).take(400) {
        let mut key = None;
        let mut content = None;
        for c in ATTR.captures_iter(m.as_str()) {
            match &c[1].to_lowercase()[..] {
                "content" => content = Some(c[2].to_string()),
                _ => key = Some(c[2].to_lowercase()),
            }
        }
        if let (Some(k), Some(v)) = (key, content) {
            tags.entry(k).or_insert(v);
        }
    }
    let price = tags.get("product:price:amount").or(tags.get("og:price:amount")).and_then(|p| number(&json!(p)));
    let kind = if price.is_some() || tags.get("og:type").is_some_and(|t| t.contains("product")) { "produit" } else if tags.get("og:type").is_some_and(|t| t == "article") { "article" } else { return None };
    let mut m = Map::new();
    m.insert("type".into(), json!(kind));
    put(&mut m, "nom", tags.get("og:title").and_then(|t| text(&json!(t))));
    put(&mut m, "image", tags.get("og:image").and_then(|i| image(&json!(i), base)));
    put(&mut m, "description", tags.get("og:description").and_then(|t| text(&json!(t))));
    put(&mut m, "prix", price);
    put(&mut m, "devise", tags.get("product:price:currency").or(tags.get("og:price:currency")).cloned());
    put(&mut m, "dispo", tags.get("product:availability").or(tags.get("og:availability")).and_then(|a| availability(&json!(a.replace(' ', "")))));
    put(&mut m, "vendeur", tags.get("og:site_name").cloned());
    Some(Value::Object(m))
}

/// La fiche de la page, si elle en déclare une.
pub fn extract(html: &str, base: &url::Url) -> Option<Value> {
    let mut objects = Vec::new();
    for c in LD.captures_iter(html).take(20) {
        let raw = &c[1];
        if raw.len() > MAX_LD {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(raw.trim()) {
            flatten(&v, &mut objects, 0);
        }
    }
    for (t, kind) in KINDS {
        if let Some(v) = objects.iter().find(|o| types(o).iter().any(|x| x == t)) {
            let f = normalize(kind, v, base);
            if f.get("nom").is_some() {
                return Some(f);
            }
        }
    }
    open_graph(html, base)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> url::Url {
        url::Url::parse("https://boutique.example.fr/p/airpods").unwrap()
    }

    #[test]
    fn product_from_json_ld() {
        let html = r#"<html><head><script type="application/ld+json">{"@context":"https://schema.org","@graph":[{"@type":"BreadcrumbList"},{"@type":"Product","name":"AirPods Pro 3","image":["/img/a.jpg"],"brand":{"@type":"Brand","name":"Apple"},
            "offers":{"@type":"Offer","price":"249,00","priceCurrency":"EUR","availability":"https://schema.org/InStock","seller":{"@type":"Organization","name":"Boutique"}},
            "aggregateRating":{"ratingValue":"4.7","reviewCount":"1234"}}]}</script></head></html>"#;
        let f = extract(html, &base()).unwrap();
        assert_eq!(f["type"], "produit");
        assert_eq!(f["nom"], "AirPods Pro 3");
        assert_eq!(f["prix"], 249.0);
        assert_eq!(f["devise"], "EUR");
        assert_eq!(f["dispo"], "en stock");
        assert_eq!(f["vendeur"], "Boutique");
        assert_eq!(f["marque"], "Apple");
        assert_eq!(f["image"], "https://boutique.example.fr/img/a.jpg");
        assert_eq!(f["avis"], 1234);
    }

    #[test]
    fn recipe_event_place_and_open_graph() {
        let r = extract(r#"<script type="application/ld+json">[{"@type":"Recipe","name":"Quenelles","totalTime":"PT1H30M","recipeYield":"4 personnes","recipeIngredient":["200 g de farine","3 œufs"]}]</script>"#, &base()).unwrap();
        assert_eq!((r["type"].as_str(), r["duree"].as_str()), (Some("recette"), Some("1 h 30")));
        assert_eq!(r["ingredients"][1], "3 œufs");
        let e = extract(r#"<script type="application/ld+json">{"@type":"MusicEvent","name":"Concert","startDate":"2026-12-12T20:00","location":{"@type":"Place","name":"Halle Tony Garnier","address":{"streetAddress":"20 place Docteurs Merieux","addressLocality":"Lyon"}},"offers":{"lowPrice":45,"priceCurrency":"EUR"}}</script>"#, &base()).unwrap();
        assert_eq!((e["type"].as_str(), e["lieu"].as_str(), e["prix"].as_f64()), (Some("evenement"), Some("Halle Tony Garnier"), Some(45.0)));
        assert_eq!(e["adresse"], "20 place Docteurs Merieux, Lyon");
        let og = extract(r#"<meta property="og:type" content="product"><meta property="og:title" content="Casque"><meta property="product:price:amount" content="99.90"><meta content="EUR" property="product:price:currency"><meta property="og:image" content="http://x/i.jpg">"#, &base()).unwrap();
        assert_eq!((og["nom"].as_str(), og["prix"].as_f64(), og["devise"].as_str()), (Some("Casque"), Some(99.9), Some("EUR")));
        assert!(og.get("image").is_none(), "image en clair refusée");
        assert!(extract("<html><p>rien</p></html>", &base()).is_none());
        assert!(extract(r#"<script type="application/ld+json">{pas du json</script>"#, &base()).is_none());
    }
}
