//! Ce qu'Alfred trouve s'affiche de soi-même sur le HUD : résultats d'une recherche (avec « Ouvrir »), page lue
//! (titre, image, extrait), cours de bourse et leur courbe. Alfred n'a pas à recopier ces données dans
//! `hud_composer` : moins de texte à écrire pour le cerveau, donc moins de latence.
//!
//! Le contenu vient de l'extérieur : il est seulement affiché (borné par `akastan_core::ui`), jamais interprété.

use akastan_core::ui::UiMessage;
use serde_json::{Value, json};

fn domain(url: &str) -> String {
    url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or_default().trim_start_matches("www.").to_string()
}

fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

fn button(id: &str, label: &str, url: &str) -> [Value; 2] {
    [
        json!({"id": id, "component": "Button", "variant": "borderless", "child": format!("{id}_t"), "action": {"event": {"name": "ouvrir", "context": {"url": url}}}}),
        json!({"id": format!("{id}_t"), "component": "Text", "text": label, "variant": "emphasis"}),
    ]
}

fn search(params: &Value, data: &Value) -> Option<Value> {
    let results = data.as_array()?;
    if results.is_empty() {
        return None;
    }
    let mut comps = vec![json!({"id": "titre", "component": "Text", "text": clip(params["requete"].as_str().unwrap_or("Recherche"), 70), "variant": "label"})];
    let mut ids = vec![json!("titre")];
    for (i, r) in results.iter().take(4).enumerate() {
        let url = r["url"].as_str().unwrap_or_default();
        if !url.starts_with("https://") && !url.starts_with("http://") {
            continue;
        }
        let card = format!("r{i}");
        let mut inner = vec![json!(format!("{card}_h")), json!(format!("{card}_x"))];
        comps.push(json!({"id": format!("{card}_h"), "component": "Text", "text": clip(r["titre"].as_str().unwrap_or(url), 90), "variant": "h3"}));
        comps.push(json!({"id": format!("{card}_x"), "component": "Text", "text": clip(r["extrait"].as_str().unwrap_or_default(), 180), "variant": "caption"}));
        if let Some(img) = r["image"].as_str() {
            comps.push(json!({"id": format!("{card}_i"), "component": "Image", "url": img, "variant": "smallFeature"}));
            inner.insert(0, json!(format!("{card}_i")));
        }
        comps.push(json!({"id": format!("{card}_p"), "component": "Row", "justify": "spaceBetween", "children": [format!("{card}_d"), format!("{card}_o")]}));
        comps.push(json!({"id": format!("{card}_d"), "component": "Text", "text": domain(url), "variant": "muted"}));
        comps.extend(button(&format!("{card}_o"), "Ouvrir", url));
        inner.push(json!(format!("{card}_p")));
        comps.push(json!({"id": format!("{card}_c"), "component": "Column", "children": inner}));
        comps.push(json!({"id": card.clone(), "component": "Card", "child": format!("{card}_c")}));
        ids.push(json!(card));
    }
    comps.insert(0, json!({"id": "root", "component": "Column", "children": ids}));
    Some(json!({"version": "1.0", "createSurface": {"surfaceId": "recherche", "components": comps, "hud": {"zone": "droite", "largeur": 420}}}))
}

fn page(data: &Value) -> Option<Value> {
    let url = data["url"].as_str()?;
    let mut ids = vec![json!("t")];
    let mut comps = vec![json!({"id": "t", "component": "Text", "text": clip(data["titre"].as_str().filter(|t| !t.is_empty()).unwrap_or(url), 100), "variant": "h3"})];
    if let Some(img) = data["image"].as_str() {
        comps.push(json!({"id": "i", "component": "Image", "url": img, "variant": "mediumFeature"}));
        ids.insert(0, json!("i"));
    }
    comps.push(json!({"id": "x", "component": "Text", "text": clip(data["texte"].as_str().unwrap_or_default(), 320), "variant": "caption"}));
    comps.push(json!({"id": "p", "component": "Row", "justify": "spaceBetween", "children": ["d", "o"]}));
    comps.push(json!({"id": "d", "component": "Text", "text": domain(url), "variant": "muted"}));
    comps.extend(button("o", "Ouvrir la page", url));
    ids.extend([json!("x"), json!("p")]);
    comps.insert(0, json!({"id": "root", "component": "Column", "children": ids}));
    Some(json!({"version": "1.0", "createSurface": {"surfaceId": "page", "components": comps, "hud": {"zone": "droite", "largeur": 420}}}))
}

fn quotes(data: &Value) -> Option<Value> {
    let list = data.as_array()?.iter().filter(|q| q["cours"].is_number()).take(6).collect::<Vec<_>>();
    if list.is_empty() {
        return None;
    }
    let mut comps = vec![json!({"id": "t", "component": "Text", "text": "Bourse", "variant": "label"})];
    let mut ids = vec![json!("t")];
    for (i, q) in list.iter().enumerate() {
        let ch = q["variation_pct"].as_f64().unwrap_or(0.0);
        let row = format!("q{i}");
        comps.push(json!({"id": row.clone(), "component": "Row", "justify": "spaceBetween", "children": [format!("{row}_n"), format!("{row}_v"), format!("{row}_b")]}));
        comps.push(json!({"id": format!("{row}_n"), "component": "Text", "text": clip(q["nom"].as_str().unwrap_or_default(), 28)}));
        comps.push(json!({"id": format!("{row}_v"), "component": "Text", "text": format!("{} {}", akastan_core::ui::format_number(q["cours"].as_f64().unwrap_or(0.0), 2), q["devise"].as_str().unwrap_or_default()), "variant": "mono"}));
        comps.push(json!({"id": format!("{row}_b"), "component": "Badge", "text": format!("{:+.1} %", ch).replace('.', ","), "tone": if ch >= 0.0 { "green" } else { "red" }}));
        ids.push(json!(row));
    }
    comps.insert(0, json!({"id": "root", "component": "Column", "children": ids}));
    Some(json!({"version": "1.0", "createSurface": {"surfaceId": "bourse", "components": comps, "hud": {"zone": "droite", "largeur": 380}}}))
}

fn history(data: &Value) -> Option<Value> {
    let pts = data["points"].as_array()?;
    if pts.len() < 2 {
        return None;
    }
    let (first, last) = (pts.first()?.as_f64()?, pts.last()?.as_f64()?);
    let ch = if first != 0.0 { (last - first) / first * 100.0 } else { 0.0 };
    Some(json!({"version": "1.0", "createSurface": {"surfaceId": format!("courbe-{}", data["symbole"].as_str().unwrap_or("x").to_lowercase().replace(['^', '='], "")), "hud": {"zone": "droite", "largeur": 380},
        "dataModel": {"pts": pts, "lib": data["libelles"]},
        "components": [
            {"id": "root", "component": "Column", "children": ["h", "m", "c"]},
            {"id": "h", "component": "Row", "justify": "spaceBetween", "children": ["s", "b"]},
            {"id": "s", "component": "Text", "text": data["symbole"], "variant": "label"},
            {"id": "b", "component": "Badge", "text": format!("{:+.1} %", ch).replace('.', ","), "tone": if ch >= 0.0 { "green" } else { "red" }},
            {"id": "m", "component": "Metric", "value": akastan_core::ui::format_number(last, 2), "caption": "dernier cours"},
            {"id": "c", "component": "Chart", "points": {"@path": "/pts"}, "labels": {"@path": "/lib"}, "height": 70}
        ]}}))
}

/// La surface à montrer pour le résultat de l'action `action` (paramètres `params`, sortie de l'outil `out`).
pub fn surface_for(action: &str, params: &Value, out: &Value) -> Option<UiMessage> {
    if out["status"].as_str() != Some("executed") {
        return None;
    }
    let data = &out["data"];
    let msg = match action {
        "web.chercher" => search(params, data)?,
        "web.lire" => page(data)?,
        "bourse.cours" => quotes(data)?,
        "bourse.historique" => history(data)?,
        _ => return None,
    };
    UiMessage::from_a2ui(&msg).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use akastan_core::ui::Kind;

    fn kinds(m: &UiMessage) -> Vec<Kind> {
        let UiMessage::Create { surface } = m else { panic!() };
        assert!(surface.component("root").is_some());
        surface.components.iter().map(|c| c.kind.clone()).collect()
    }

    #[test]
    fn results_become_surfaces() {
        let out = json!({"status": "executed", "data": [
            {"titre": "Horaires TCL", "url": "https://www.tcl.fr/horaires", "extrait": "Les horaires du métro…", "image": "https://imgs.search.brave.com/a"},
            {"titre": "Piège", "url": "javascript:alert(1)", "extrait": "x"}
        ]});
        let m = surface_for("web.chercher", &json!({"requete": "horaires métro Lyon"}), &out).unwrap();
        let k = kinds(&m);
        assert!(k.iter().all(|k| *k != Kind::Unsupported));
        assert_eq!(k.iter().filter(|k| matches!(k, Kind::Card { .. })).count(), 1, "l'adresse non web est écartée");
        assert!(k.iter().any(|k| matches!(k, Kind::Image { .. })));
        let page = surface_for("web.lire", &json!({}), &json!({"status": "executed", "data": {"url": "https://fr.wikipedia.org/wiki/Lyon", "titre": "Lyon", "texte": "Lyon est…", "image": null}})).unwrap();
        assert!(kinds(&page).iter().any(|k| matches!(k, Kind::Button { .. })));
        let q = surface_for("bourse.cours", &json!({}), &json!({"status": "executed", "data": [{"symbole": "^FCHI", "nom": "CAC 40", "cours": 7432.1, "devise": "EUR", "variation_pct": -0.4}]})).unwrap();
        assert!(kinds(&q).iter().any(|k| matches!(k, Kind::Badge { .. })));
        let h = surface_for("bourse.historique", &json!({}), &json!({"status": "executed", "data": {"symbole": "AIR.PA", "libelles": ["a", "b"], "points": [100.0, 110.0]}})).unwrap();
        assert!(kinds(&h).iter().any(|k| matches!(k, Kind::Chart { .. })));
        assert!(surface_for("web.chercher", &json!({}), &json!({"status": "pending"})).is_none());
        assert!(surface_for("tasks.add", &json!({}), &out).is_none());
    }
}
