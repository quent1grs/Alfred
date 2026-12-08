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

/// Bouton : `akastan.lire` montre la page dans le HUD, `ouvrir` l'ouvre dans le navigateur.
fn act(id: &str, label: &str, name: &str, url: &str, primary: bool) -> [Value; 2] {
    [
        json!({"id": id, "component": "Button", "variant": if primary { "primary" } else { "borderless" }, "child": format!("{id}_t"), "action": {"event": {"name": name, "context": {"url": url}}}}),
        json!({"id": format!("{id}_t"), "component": "Text", "text": label, "variant": "emphasis"}),
    ]
}

fn button(id: &str, label: &str, url: &str) -> [Value; 2] {
    act(id, label, "akastan.lire", url, false)
}

/// Prix lisible : « 249,00 € », « dès 45 € ».
fn price(f: &Value) -> Option<String> {
    let p = f["prix"].as_f64()?;
    let cur = match f["devise"].as_str().unwrap_or("EUR") {
        "EUR" => "€".to_string(),
        "USD" => "$".to_string(),
        "GBP" => "£".to_string(),
        c => c.to_string(),
    };
    let decimals = if p.fract() == 0.0 { 0 } else { 2 };
    let base = format!("{} {cur}", akastan_core::ui::format_number(p, decimals));
    Some(match f["prix_max"].as_f64() {
        Some(m) if m > p => format!("dès {base}"),
        _ => base,
    })
}

/// Lignes de détail d'une fiche (note, date, lieu, durée…), sans le prix.
fn details(f: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let s = |k: &str| f[k].as_str().map(|x| clip(x, 120));
    if let Some(n) = f["note"].as_f64() {
        let max = f["note_max"].as_f64().unwrap_or(5.0);
        let avis = f["avis"].as_u64().map(|a| format!(" · {a} avis")).unwrap_or_default();
        out.push(format!("★ {}/{}{avis}", akastan_core::ui::format_number(n, 1), akastan_core::ui::format_number(max, 0)));
    }
    if let Some(d) = s("date") {
        out.push(d.replace('T', " à ").chars().take(19).collect());
    }
    for k in ["lieu", "adresse", "horaires", "telephone", "auteur", "salaire"] {
        if let Some(v) = s(k) {
            out.push(v);
        }
    }
    match (s("duree"), s("portions")) {
        (Some(d), Some(p)) => out.push(format!("{d} · {p}")),
        (Some(d), None) => out.push(d),
        (None, Some(p)) => out.push(p),
        _ => {}
    }
    if let Some(v) = s("vendeur").or_else(|| s("marque")) {
        out.push(format!("Chez {v}"));
    }
    out
}

/// Fiche : produit et son prix, recette, événement, lieu… telle que la page la déclare.
fn fiche(f: &Value, url: &str, fallback_title: &str) -> Value {
    let mut comps = Vec::new();
    let mut ids = Vec::new();
    if let Some(img) = f["image"].as_str() {
        // un produit garde sa photo entière, sur un plateau clair ; le reste en bandeau
        let variant = if f["prix"].is_number() { "product" } else { "mediumFeature" };
        comps.push(json!({"id": "i", "component": "Image", "url": img, "variant": variant}));
        ids.push(json!("i"));
    }
    comps.push(json!({"id": "t", "component": "Text", "text": clip(f["nom"].as_str().unwrap_or(fallback_title), 100), "variant": "h3"}));
    ids.push(json!("t"));
    if let Some(p) = price(f) {
        let mut row = vec![json!("pp")];
        comps.push(json!({"id": "pp", "component": "Text", "text": p, "variant": "price"}));
        if let Some(d) = f["dispo"].as_str() {
            comps.push(json!({"id": "pd", "component": "Badge", "text": d, "tone": if d == "en stock" { "green" } else if d == "épuisé" { "red" } else { "orange" }}));
            row.push(json!("pd"));
        }
        comps.push(json!({"id": "pr", "component": "Row", "justify": "spaceBetween", "align": "center", "children": row}));
        ids.push(json!("pr"));
    }
    for (i, line) in details(f).into_iter().take(5).enumerate() {
        comps.push(json!({"id": format!("l{i}"), "component": "Text", "text": line, "variant": "caption"}));
        ids.push(json!(format!("l{i}")));
    }
    if let Some(list) = f["ingredients"].as_array() {
        let txt = list.iter().filter_map(|x| x.as_str()).take(10).collect::<Vec<_>>().join(" · ");
        comps.push(json!({"id": "ing", "component": "Text", "text": clip(&txt, 400), "variant": "caption"}));
        ids.push(json!("ing"));
    } else if let Some(d) = f["description"].as_str() {
        comps.push(json!({"id": "x", "component": "Text", "text": clip(d, 220), "variant": "caption"}));
        ids.push(json!("x"));
    }
    comps.push(json!({"id": "p", "component": "Row", "justify": "spaceBetween", "align": "center", "children": ["d", "bb"]}));
    comps.push(json!({"id": "d", "component": "Text", "text": domain(url), "variant": "muted"}));
    comps.push(json!({"id": "bb", "component": "Row", "children": ["o", "n"]}));
    comps.extend(act("o", "Lire ici", "akastan.lire", url, false));
    comps.extend(act("n", "Navigateur", "ouvrir", url, false));
    ids.push(json!("p"));
    comps.insert(0, json!({"id": "root", "component": "Column", "children": ids}));
    let id = format!("fiche-{}", domain(url).replace('.', "-"));
    json!({"version": "1.0", "createSurface": {"surfaceId": id, "components": comps, "hud": {"zone": "droite", "largeur": 400}}})
}

/// Vue lecture : la page dans le HUD (fiche s'il y en a une, puis son texte), sans navigateur.
pub fn reader(data: &Value) -> Option<UiMessage> {
    let url = data["url"].as_str()?;
    let title = data["titre"].as_str().filter(|t| !t.is_empty()).unwrap_or(url);
    let mut comps = vec![
        json!({"id": "h", "component": "Row", "justify": "spaceBetween", "align": "center", "children": ["d", "bb"]}),
        json!({"id": "d", "component": "Text", "text": domain(url), "variant": "label"}),
        json!({"id": "bb", "component": "Row", "children": ["n", "f"]}),
    ];
    comps.extend(act("n", "Navigateur", "ouvrir", url, false));
    comps.extend(act("f", "Fermer", "fermer", url, false));
    let mut ids = vec![json!("h")];
    let f = &data["fiche"];
    if let Some(img) = data["image"].as_str() {
        let variant = if f["prix"].is_number() { "product" } else { "largeFeature" };
        comps.push(json!({"id": "i", "component": "Image", "url": img, "variant": variant}));
        ids.push(json!("i"));
    }
    comps.push(json!({"id": "t", "component": "Text", "text": clip(f["nom"].as_str().unwrap_or(title), 140), "variant": "headline"}));
    ids.push(json!("t"));
    if let Some(p) = price(f) {
        comps.push(json!({"id": "pp", "component": "Metric", "value": p, "caption": f["dispo"].as_str().unwrap_or_default()}));
        ids.push(json!("pp"));
    }
    for (i, line) in details(f).into_iter().take(6).enumerate() {
        comps.push(json!({"id": format!("l{i}"), "component": "Text", "text": line, "variant": "caption"}));
        ids.push(json!(format!("l{i}")));
    }
    comps.push(json!({"id": "sep", "component": "Divider"}));
    ids.push(json!("sep"));
    // la page en blocs, mise en page comme un article : intertitres, paragraphes, images, listes, citations
    let hero = data["image"].as_str().unwrap_or_default();
    let mut n = 0;
    let mut images = 0;
    for b in data["blocs"].as_array().into_iter().flatten() {
        if n >= 90 {
            break;
        }
        let x = b["x"].as_str().unwrap_or_default();
        let id = format!("b{n}");
        match b["t"].as_str().unwrap_or_default() {
            // le titre de la page est déjà en tête
            "h" if x == title || (n == 0 && b["n"].as_u64() == Some(1)) => continue,
            "h" => comps.push(json!({"id": id, "component": "Text", "text": clip(x, 160), "variant": if b["n"].as_u64().unwrap_or(2) <= 2 { "subhead" } else { "h3" }})),
            "p" => comps.push(json!({"id": id, "component": "Text", "text": clip(x, 1200), "variant": "prose"})),
            "li" => {
                comps.push(json!({"id": id, "component": "Row", "align": "start", "children": [format!("{id}_d"), format!("{id}_x")]}));
                comps.push(json!({"id": format!("{id}_d"), "component": "Text", "text": "•", "variant": "emphasis"}));
                comps.push(json!({"id": format!("{id}_x"), "component": "Text", "text": clip(x, 600), "variant": "prose"}));
            }
            "q" => {
                comps.push(json!({"id": id, "component": "Card", "child": format!("{id}_x")}));
                comps.push(json!({"id": format!("{id}_x"), "component": "Text", "text": format!("« {} »", clip(x, 600)), "variant": "quote"}));
            }
            "cap" => comps.push(json!({"id": id, "component": "Text", "text": clip(x, 300), "variant": "caption"})),
            "img" => {
                let src = b["src"].as_str().unwrap_or_default();
                if src.is_empty() || src == hero || images >= 12 {
                    continue;
                }
                images += 1;
                comps.push(json!({"id": id, "component": "Image", "url": src, "description": b["alt"].as_str().unwrap_or_default(), "variant": "largeFeature"}));
            }
            _ => continue,
        }
        ids.push(json!(id));
        n += 1;
    }
    // page sans blocs reconnus : le texte, paragraphe par paragraphe (les lignes courtes sont du menu)
    if n == 0 {
        for para in data["texte"].as_str().unwrap_or_default().lines().map(str::trim).filter(|l| l.chars().count() > 50).take(40) {
            comps.push(json!({"id": format!("p{n}"), "component": "Text", "text": clip(para, 590), "variant": "prose"}));
            ids.push(json!(format!("p{n}")));
            n += 1;
        }
    }
    if n == 0 {
        comps.push(json!({"id": "vide", "component": "Text", "text": "Cette page ne se lit pas ici (contenu chargé par le site) : ouvrez-la dans le navigateur.", "variant": "caption"}));
        ids.push(json!("vide"));
    }
    comps.insert(0, json!({"id": "root", "component": "Column", "children": ids}));
    let msg = json!({"version": "1.0", "createSurface": {"surfaceId": "lecture", "components": comps, "hud": {"zone": "centre", "largeur": 760, "garder": true}}});
    UiMessage::from_a2ui(&msg).ok()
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
        let mut inner = vec![json!(format!("{card}_d")), json!(format!("{card}_h")), json!(format!("{card}_x"))];
        comps.push(json!({"id": format!("{card}_h"), "component": "Text", "text": clip(r["titre"].as_str().unwrap_or(url), 90), "variant": "h3"}));
        comps.push(json!({"id": format!("{card}_x"), "component": "Text", "text": clip(r["extrait"].as_str().unwrap_or_default(), 180), "variant": "caption"}));
        comps.push(json!({"id": format!("{card}_d"), "component": "Text", "text": domain(url), "variant": "label"}));
        comps.extend(button(&format!("{card}_o"), "Ouvrir", url));
        inner.push(json!(format!("{card}_o")));
        comps.push(json!({"id": format!("{card}_c"), "component": "Column", "children": inner}));
        // le texte à gauche, la vraie vignette de la page à droite
        let mut row = vec![json!(format!("{card}_c"))];
        if let Some(img) = r["image"].as_str() {
            comps.push(json!({"id": format!("{card}_i"), "component": "Image", "url": img, "variant": "thumb"}));
            row.push(json!(format!("{card}_i")));
        }
        comps.push(json!({"id": format!("{card}_r"), "component": "Row", "align": "start", "justify": "spaceBetween", "children": row}));
        comps.push(json!({"id": card.clone(), "component": "Card", "child": format!("{card}_r")}));
        ids.push(json!(card));
    }
    comps.insert(0, json!({"id": "root", "component": "Column", "children": ids}));
    Some(json!({"version": "1.0", "createSurface": {"surfaceId": "recherche", "components": comps, "hud": {"zone": "droite", "largeur": 420}}}))
}

fn page(data: &Value) -> Option<Value> {
    let url = data["url"].as_str()?;
    if data["fiche"].is_object() {
        let mut f = data["fiche"].clone();
        if f["image"].is_null() {
            f["image"] = data["image"].clone();
        }
        return Some(fiche(&f, url, data["titre"].as_str().unwrap_or(url)));
    }
    let mut ids = vec![json!("t")];
    let mut comps = vec![json!({"id": "t", "component": "Text", "text": clip(data["titre"].as_str().filter(|t| !t.is_empty()).unwrap_or(url), 100), "variant": "h3"})];
    if let Some(img) = data["image"].as_str() {
        comps.push(json!({"id": "i", "component": "Image", "url": img, "variant": "mediumFeature"}));
        ids.insert(0, json!("i"));
    }
    comps.push(json!({"id": "x", "component": "Text", "text": clip(data["texte"].as_str().unwrap_or_default(), 320), "variant": "caption"}));
    comps.push(json!({"id": "p", "component": "Row", "justify": "spaceBetween", "children": ["d", "o"]}));
    comps.push(json!({"id": "d", "component": "Text", "text": domain(url), "variant": "muted"}));
    comps.extend(button("o", "Lire ici", url));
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
        // la liste des résultats ne s'affiche plus : Alfred montre seulement la réponse (afficher_reponse)
        "web.chercher" if params["montrer_resultats"].as_bool() == Some(true) => search(params, data)?,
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
    fn tasks_become_a_card() {
        let out = json!({"status": "executed", "data": [{"titre": "Appeler le garage", "echeance": "2026-12-10T09:00:00+01:00"}, {"titre": "Payer la cantine", "echeance": null}]});
        let c = tasks_card(&out).unwrap();
        let akastan_core::hud::Body::Rows { rows } = &c.body[0] else { panic!() };
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].text, "Payer la cantine");
        assert!(tasks_card(&json!({"status": "executed", "data": []})).is_none());
    }

    #[test]
    fn results_become_surfaces() {
        let out = json!({"status": "executed", "data": [
            {"titre": "Horaires TCL", "url": "https://www.tcl.fr/horaires", "extrait": "Les horaires du métro…", "image": "https://imgs.search.brave.com/a"},
            {"titre": "Piège", "url": "javascript:alert(1)", "extrait": "x"}
        ]});
        // par défaut, plus de liste de résultats : Alfred montre la réponse seule
        assert!(surface_for("web.chercher", &json!({"requete": "horaires métro Lyon"}), &out).is_none());
        let m = surface_for("web.chercher", &json!({"requete": "horaires métro Lyon", "montrer_resultats": true}), &out).unwrap();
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
        // page avec fiche produit : prix et disponibilité ; vue lecture : texte en paragraphes
        let data = json!({"url": "https://www.apple.com/fr/airpods-pro/", "titre": "AirPods Pro", "texte": "Menu\nLes AirPods Pro offrent une réduction active du bruit jusqu'à deux fois plus efficace.\nAcheter", "image": null,
            "fiche": {"type": "produit", "nom": "AirPods Pro 3", "prix": 249.0, "devise": "EUR", "dispo": "en stock", "note": 4.7, "avis": 1200, "image": "https://www.apple.com/a.jpg"}});
        let f = surface_for("web.lire", &json!({}), &json!({"status": "executed", "data": data})).unwrap();
        let UiMessage::Create { surface } = &f else { panic!() };
        assert!(surface.components.iter().any(|c| matches!(&c.kind, Kind::Text { variant: Some(v), .. } if v == "price")), "prix");
        assert!(surface.components.iter().any(|c| matches!(&c.kind, Kind::Image { variant: Some(v), .. } if v == "product")), "photo du produit entière");
        assert!(surface.components.iter().any(|c| matches!(&c.kind, Kind::Badge { .. })), "disponibilité");
        let r = reader(&data).unwrap();
        let UiMessage::Create { surface } = &r else { panic!() };
        assert_eq!(surface.id, "lecture");
        assert!(surface.place.keep);
        assert_eq!(surface.components.iter().filter(|c| matches!(&c.kind, Kind::Text { variant: Some(v), .. } if v == "prose")).count(), 1, "seul le vrai paragraphe");
        assert!(surface_for("tasks.add", &json!({}), &out).is_none());
    }
}

// — cartes d'information construites des vraies données (agenda du mois, trésorerie) —

const MONTHS_SHORT: [&str; 12] = ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];

fn short_date(d: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    format!("{} {}", d.day(), MONTHS_SHORT[d.month0() as usize])
}

/// Calendrier du mois depuis le résultat de `calendar.list` (rendez-vous datés).
pub fn calendar_card(items: &Value, today: chrono::NaiveDate) -> akastan_core::hud::Card {
    use akastan_core::hud::{Body, CalItem, Card, CardKind};
    let events: Vec<CalItem> = items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let start = chrono::DateTime::parse_from_rfc3339(e["debut"].as_str()?).ok()?;
            let all_day = e["journee"].as_bool().unwrap_or(false);
            Some(CalItem {
                date: start.format("%Y-%m-%d").to_string(),
                time: if all_day { String::new() } else { start.format("%H:%M").to_string() },
                title: e["titre"].as_str().unwrap_or("Rendez-vous").to_string(),
                place: e["lieu"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect();
    let today_s = today.format("%Y-%m-%d").to_string();
    let n = events.iter().filter(|e| e.date == today_s).count();
    Card::new("agenda", CardKind::Agenda, "Agenda")
        .meta(match n {
            0 => "rien aujourd'hui".to_string(),
            1 => "1 rendez-vous aujourd'hui".to_string(),
            n => format!("{n} rendez-vous aujourd'hui"),
        })
        .with(Body::Calendar { today: today_s, events })
}

/// Carte « Tâches » pour `tasks.list` (rien si la liste est vide) : l'échéance en libellé, le titre.
pub fn tasks_card(out: &Value) -> Option<akastan_core::hud::Card> {
    use akastan_core::hud::{Card, CardKind, Row};
    if out["status"].as_str() != Some("executed") {
        return None;
    }
    let items = out["data"].as_array().filter(|a| !a.is_empty())?;
    let rows = items
        .iter()
        .map(|t| {
            let due = t["echeance"].as_str().and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok()).map(|d| short_date(d.with_timezone(&chrono::Local).date_naive())).unwrap_or_default();
            Row::new(due, t["titre"].as_str().unwrap_or_default())
        })
        .collect();
    let meta = if items.len() == 1 { "1 en cours".to_string() } else { format!("{} en cours", items.len()) };
    Some(Card::new("taches", CardKind::Task, "Tâches").meta(meta).rows(rows))
}

/// Trésorerie depuis le résultat de `bank.summary` (premier compte) : solde, projection, mouvements à venir.
pub fn bank_card(out: &Value) -> Option<akastan_core::hud::Card> {
    use akastan_core::hud::{Body, Card, CardKind, Movement};
    if out["status"].as_str() != Some("executed") {
        return None;
    }
    let acc = out["data"]["comptes"].as_array()?.first()?;
    let items: Vec<Movement> = acc["a_venir"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|u| {
            let date = chrono::NaiveDate::parse_from_str(u["date"].as_str()?, "%Y-%m-%d").ok()?;
            Some((date, Movement { date: short_date(date), label: u["libelle"].as_str().unwrap_or("Mouvement").to_string(), amount: u["montant"].as_f64()? }))
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|(_, m)| m)
        .collect();
    let last = acc["a_venir"].as_array().and_then(|a| a.iter().filter_map(|u| chrono::NaiveDate::parse_from_str(u["date"].as_str()?, "%Y-%m-%d").ok()).max());
    Some(
        Card::new("tresorerie", CardKind::Finance, "Trésorerie").meta(format!("{} mouvement{} à venir", items.len(), if items.len() > 1 { "s" } else { "" })).with(Body::Movements {
            balance: acc["solde"].as_f64().unwrap_or(0.0),
            projected: acc["projete"].as_f64().unwrap_or(0.0),
            until: last.map(short_date).unwrap_or_default(),
            threshold: acc["seuil"].as_f64(),
            items,
        }),
    )
}
