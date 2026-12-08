//! Rendu natif des surfaces A2UI composées par Alfred (modèle : `akastan_core::ui`). Tout est dessiné par GPUI à
//! partir des données ; rien n'est exécuté. Les surfaces sans bouton vivent dans le HUD (qui laisse passer les
//! clics) ; une surface cliquable a sa propre petite fenêtre flottante (voir `lib.rs`).

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use akastan_core::hud::HudEvent;
use akastan_core::ui::{self, Importance, Kind, MAX_DEPTH, Scope, Shape, Surface, Zone};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Bounds, BorderStyle, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, Pixels, Render, Rgba, SharedString, StatefulInteractiveElement, Styled, Window, canvas,
    div, ease_in_out, point, prelude::*, px, quad, relative, rgba, size,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::{chart, hud_view, theme};

/// Couleurs nommées : jamais de couleur arbitraire venue du modèle (le HUD garde sa charte).
pub fn color(name: Option<&str>) -> Rgba {
    match name.unwrap_or("").trim().to_lowercase().as_str() {
        "accent" | "bleu" | "blue" => theme::accent(),
        "rouge" | "red" | "danger" => theme::danger(),
        "vert" | "green" | "ok" => theme::ok(),
        "orange" | "warning" => theme::warning(),
        "jaune" | "yellow" => rgba(0xffd84dff),
        "violet" | "purple" => theme::violet(),
        "cyan" | "teal" => theme::accent_light(),
        "gris" | "grey" | "gray" | "muted" => theme::muted(),
        "pale" | "faint" => theme::faint(),
        _ => theme::text(),
    }
}

fn alpha(mut c: Rgba, a: f32) -> Rgba {
    c.a *= a;
    c
}

/// Nombre maximal d'éléments dessinés pour une surface (un gabarit répété ne peut pas exploser l'affichage).
const MAX_NODES: usize = 400;

struct R<'a> {
    s: &'a Surface,
    events: Option<UnboundedSender<HudEvent>>,
    nodes: Cell<usize>,
    /// Largeur intérieure du cadre (cartes).
    width: f32,
    /// Hauteur en plus donnée à la première carte géographique quand la surface est plus haute que son contenu
    /// (Alfred ou Monsieur l'ont agrandie) : la carte grandit au lieu de laisser un vide.
    map_extra: Cell<f32>,
}

/// Hauteur gagnée par la carte géographique d'une surface agrandie.
fn map_extra(s: &Surface, height: Option<f32>) -> f32 {
    match height {
        Some(h) => (h - estimate_height(s)).max(0.0),
        None => 0.0,
    }
}

fn key(s: &Surface, id: &str, base: &str, what: &str) -> SharedString {
    SharedString::from(format!("{}:{id}:{base}:{what}", s.id))
}

impl R<'_> {
    fn scope<'b>(&'b self, base: &'b str) -> Scope<'b> {
        Scope { data: &self.s.data, base }
    }

    fn kids(&self, v: &serde_json::Value, base: &str, depth: usize) -> Vec<AnyElement> {
        ui::children(v, self.scope(base)).into_iter().map(|(id, b)| self.node(&id, &b, depth + 1)).collect()
    }

    fn node(&self, id: &str, base: &str, depth: usize) -> AnyElement {
        self.nodes.set(self.nodes.get() + 1);
        if depth > MAX_DEPTH || self.nodes.get() > MAX_NODES {
            return div().into_any_element();
        }
        let Some(c) = self.s.component(id) else {
            return div().into_any_element(); // composant pas encore arrivé
        };
        let sc = self.scope(base);
        match &c.kind {
            Kind::Text { text, variant } => text_el(key(self.s, id, base, "txt"), ui::text(text, sc), variant.as_deref()),
            Kind::Icon { name } => hud_view::icon_chip(glyph(&ui::text(name, sc))),
            Kind::Row { children, justify, align } => {
                let mut d = div().flex().flex_row().gap(px(10.0)).min_w_0();
                d = justify_row(d, justify.as_deref());
                d = match align.as_deref() {
                    Some("start") => d.items_start(),
                    Some("end") => d.items_end(),
                    _ => d.items_center(),
                };
                d.children(self.kids(children, base, depth).into_iter().map(|k| div().min_w_0().child(k))).into_any_element()
            }
            Kind::Column { children, justify, align } => {
                let mut d = div().flex().flex_col().gap(px(8.0)).min_w_0();
                d = match align.as_deref() {
                    Some("center") => d.items_center(),
                    Some("end") => d.items_end(),
                    _ => d,
                };
                if justify.as_deref() == Some("center") {
                    d = d.justify_center();
                }
                d.children(self.kids(children, base, depth)).into_any_element()
            }
            Kind::List { children, direction } => {
                let horizontal = direction.as_deref() == Some("horizontal");
                let d = if horizontal { div().flex().flex_row().flex_wrap().gap(px(8.0)) } else { div().flex().flex_col().gap(px(6.0)) };
                d.min_w_0().children(self.kids(children, base, depth)).into_any_element()
            }
            Kind::Card { child } => div()
                .relative()
                .p(px(12.0))
                .rounded(px(theme::RADIUS_SM))
                .bg(theme::inset())
                .border(px(1.0))
                .border_color(theme::hairline())
                .min_w_0()
                .child(div().absolute().top_0().left_0().w(px(10.0)).h(px(1.0)).bg(theme::alpha(theme::accent(), 0.8)))
                .child(div().absolute().top_0().left_0().w(px(1.0)).h(px(10.0)).bg(theme::alpha(theme::accent(), 0.8)))
                .child(self.node(child, base, depth + 1))
                .into_any_element(),
            Kind::Divider { axis } => {
                if axis.as_deref() == Some("vertical") {
                    div().w(px(1.0)).h(px(18.0)).bg(theme::hairline()).into_any_element()
                } else {
                    hud_view::rule()
                }
            }
            Kind::Button { child, action, variant } => {
                let primary = variant.as_deref() == Some("primary");
                let borderless = variant.as_deref() == Some("borderless");
                let mut b = div()
                    .id(key(self.s, id, base, "btn"))
                    .h(px(30.0))
                    .px(px(if borderless { 10.0 } else { 14.0 }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(theme::RADIUS_XS))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    // action principale : aplat blanc, encre presque noire ; les autres, fins
                    .map(|d| {
                        if primary {
                            d.bg(theme::primary()).text_color(theme::on_primary()).hover(|s| s.bg(theme::alpha(theme::primary(), 0.88)))
                        } else if borderless {
                            d.text_color(theme::accent_light()).hover(|s| s.bg(theme::inset()))
                        } else {
                            d.border(px(1.0)).border_color(theme::alpha(theme::accent(), 0.22)).text_color(theme::muted()).hover(|s| s.border_color(theme::alpha(theme::accent(), 0.5)))
                        }
                    })
                    .child(self.node(child, base, depth + 1));
                if let (Some(tx), Some((name, context))) = (self.events.clone(), ui::action(action, sc)) {
                    let (surface, component) = (self.s.id.clone(), id.to_string());
                    b = b.on_click(move |_, _, _| {
                        let _ = tx.send(HudEvent::Action { surface: surface.clone(), component: component.clone(), name: name.clone(), context: context.clone() });
                    });
                }
                b.into_any_element()
            }
            Kind::CheckBox { label, value } => {
                let on = matches!(ui::resolve(value, sc), serde_json::Value::Bool(true));
                let path = value.get("@path").or(value.get("path")).and_then(|p| p.as_str()).map(|p| sc.full(p));
                let label = ui::text(label, sc);
                let mut d = div()
                    .id(key(self.s, id, base, "chk"))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .text_size(px(14.0))
                    .child(
                        div()
                            .size(px(15.0))
                            .flex_none()
                            .rounded(px(3.0))
                            .border(px(1.0))
                            .border_color(if on { theme::accent() } else { theme::border() })
                            .bg(if on { theme::accent() } else { rgba(0x00000000) })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(theme::on_accent())
                            .child(if on { "✓" } else { "" }),
                    )
                    .child(div().min_w_0().text_color(if on { theme::muted() } else { theme::text() }).child(label.clone()));
                if let (Some(tx), Some(path)) = (self.events.clone(), path) {
                    let (surface, component) = (self.s.id.clone(), id.to_string());
                    d = d.on_click(move |_, _, _| {
                        let context = serde_json::json!({"chemin": path, "valeur": !on, "libelle": label});
                        let _ = tx.send(HudEvent::Action { surface: surface.clone(), component: component.clone(), name: "basculer".into(), context });
                    });
                }
                d.into_any_element()
            }
            Kind::Image { url, description, variant } => {
                let (u, t) = (ui::text(url, sc), ui::text(description, sc));
                let v = variant.as_deref().unwrap_or("");
                // produit : photo entière (jamais coupée) sur un plateau clair, comme en boutique
                if v == "product" {
                    let well = div().w_full().h(px(200.0)).flex_none().rounded(px(theme::RADIUS_SM)).overflow_hidden().bg(theme::paper()).border(px(1.0)).border_color(rgba(0x00000033)).p(px(12.0));
                    return match crate::tiles::image(&u) {
                        Some(image) => well.child(gpui_kit::img(image).size_full().object_fit(gpui_kit::ObjectFit::Contain)).into_any_element(),
                        None => well.into_any_element(),
                    };
                }
                // vignette carrée à côté d'un résultat
                if v == "thumb" {
                    let well = div().flex_none().size(px(76.0)).rounded(px(theme::RADIUS_SM)).overflow_hidden().bg(theme::well()).border(px(1.0)).border_color(theme::hairline());
                    return match crate::tiles::image(&u) {
                        Some(image) => well.child(gpui_kit::img(image).size_full().object_fit(gpui_kit::ObjectFit::Cover)).into_any_element(),
                        None => well.into_any_element(),
                    };
                }
                let h = match variant.as_deref() {
                    Some("icon") => 24.0,
                    Some("avatar") => 40.0,
                    Some("smallFeature") => 90.0,
                    Some("largeFeature") => 260.0,
                    Some("header") => 200.0,
                    _ => 160.0,
                };
                match crate::tiles::image(&u) {
                    Some(image) => gpui_kit::img(image).w_full().h(px(h)).object_fit(gpui_kit::ObjectFit::Cover).rounded(px(if h <= 40.0 { h / 2.0 } else { theme::RADIUS_SM })).into_any_element(),
                    // en chargement (ou refusée) : la place est gardée, la description affichée
                    None => div()
                        .w_full()
                        .h(px(h))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(theme::well())
                        .border(px(1.0))
                        .border_color(theme::hairline())
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(10.0))
                        .text_size(px(12.0))
                        .text_color(theme::faint())
                        .child(t)
                        .into_any_element(),
                }
            }
            Kind::Metric { value, unit, caption } => {
                hud_view::metric(ui::text(value, sc), ui::text(unit, sc), ui::text(caption, sc), theme::text())
            }
            Kind::Chart { points, labels, threshold, height } => {
                let labels = ui::strings(labels, sc);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .w_full()
                    .child(chart::sparkline(ui::numbers(points, sc), *threshold, height.unwrap_or(56.0)))
                    .when(!labels.is_empty(), |d| {
                        d.child(hud_view::axis(&labels))
                    })
                    .into_any_element()
            }
            Kind::Progress { value, caption } => {
                let v = ui::resolve(value, sc).as_f64().filter(|f| f.is_finite()).unwrap_or(0.0).clamp(0.0, 1.0) as f32;
                hud_view::progress(v, ui::text(caption, sc))
            }
            Kind::Countdown { until, caption } => {
                let left = chrono::DateTime::parse_from_rfc3339(&ui::text(until, sc)).ok().map(|t| (t.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_seconds());
                let cap = ui::text(caption, sc);
                let txt = match left {
                    None => "—".to_string(),
                    Some(s) if s <= 0 => "maintenant".to_string(),
                    Some(s) if s >= 3600 => format!("{} h {:02}", s / 3600, (s % 3600) / 60),
                    Some(s) => format!("{}:{:02}", s / 60, s % 60),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(div().font_family(theme::DISPLAY).text_size(px(44.0)).line_height(px(44.0)).font_weight(FontWeight::MEDIUM).text_color(if left.is_some_and(|s| s <= 60) { theme::warning() } else { theme::text() }).child(txt))
                    .when(!cap.is_empty(), |d| d.child(div().text_size(px(12.5)).text_color(theme::muted()).child(cap)))
                    .into_any_element()
            }
            Kind::Badge { text, tone } => {
                let c = color(tone.as_deref().or(Some("accent")));
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(theme::RADIUS_XS))
                    .bg(alpha(c, 0.10))
                    .border(px(1.0))
                    .border_color(alpha(c, 0.38))
                    .font_family(theme::DISPLAY)
                    .text_size(px(12.5))
                    .line_height(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(div().flex_none().size(px(5.0)).bg(c))
                    .child(ui::text(text, sc).to_uppercase())
                    .into_any_element()
            }
            Kind::Canvas { height, shapes, animate } => canvas_el(Arc::new(shapes.clone()), height.unwrap_or(220.0), *animate, key(self.s, id, base, "canvas")),
            Kind::Map { center, zoom, markers, route, height } => {
                let path = ui::geo_path(route, sc);
                let marks: Vec<(f64, f64, Rgba, String)> = markers.iter().map(|m| (m.at[0], m.at[1], color(m.color.as_deref().or(Some("accent"))), m.label.clone())).collect();
                let extra = self.map_extra.replace(0.0);
                map_el(key(self.s, id, base, "map").to_string(), *center, *zoom, &path, &marks, self.width as f64, (height.unwrap_or(300.0) + extra) as f64)
            }
            Kind::Unsupported => div().into_any_element(),
        }
    }
}

/// Carte réelle : tuiles, tracé, repères et leurs noms, attribution.
/// Vue d'une carte réglée par Monsieur : niveaux de zoom ajoutés, décalage (pixels au zoom courant), glissé en
/// cours, défilement accumulé.
#[derive(Default, Clone, Copy)]
struct MapView {
    dz: i32,
    pan: (f64, f64),
    drag: Option<(f32, f32)>,
    wheel: f32,
}

static MAP_VIEWS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, MapView>>> = std::sync::LazyLock::new(Default::default);

fn map_view(key: &str) -> MapView {
    MAP_VIEWS.lock().unwrap().get(key).copied().unwrap_or_default()
}

fn map_update(key: &str, f: impl FnOnce(&mut MapView)) {
    let mut g = MAP_VIEWS.lock().unwrap();
    if g.len() > 200 {
        g.clear();
    }
    f(g.entry(key.to_string()).or_default());
}

/// Zoom d'un cran (+1 ou -1) autour du centre affiché.
fn map_zoom(key: &str, step: i32) {
    map_update(key, |v| {
        let dz = (v.dz + step).clamp(-10, 10);
        let k = 2f64.powi(dz - v.dz);
        v.pan = (v.pan.0 * k, v.pan.1 * k);
        v.dz = dz;
    });
}

/// Bouton rond de la carte (+ / −).
fn map_button(key: String, label: &'static str, step: i32) -> AnyElement {
    div()
        .size(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_XS))
        .bg(theme::plaque())
        .border(px(1.0))
        .border_color(theme::alpha(theme::accent(), 0.35))
        .text_size(px(16.0))
        .text_color(theme::text())
        .cursor_pointer()
        .child(label)
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            map_zoom(&key, step);
            cx.stop_propagation();
            window.refresh();
        })
        .into_any_element()
}

fn map_el(key: String, center: Option<[f64; 2]>, zoom: Option<u8>, path: &[[f64; 2]], marks: &[(f64, f64, Rgba, String)], w: f64, h: f64) -> AnyElement {
    use crate::tiles;
    let mut pts: Vec<[f64; 2]> = path.to_vec();
    pts.extend(marks.iter().map(|m| [m.0, m.1]));
    let (z, c) = match (center, zoom) {
        (Some(c), z) => {
            let z = z.unwrap_or(14);
            (z, tiles::project(c[0], c[1], z))
        }
        (None, Some(z)) if !pts.is_empty() => {
            let lat = pts.iter().map(|p| p[0]).sum::<f64>() / pts.len() as f64;
            let lon = pts.iter().map(|p| p[1]).sum::<f64>() / pts.len() as f64;
            (z, tiles::project(lat, lon, z))
        }
        _ => tiles::fit(&pts, w, h),
    };
    // réglages de Monsieur : zoom en plus ou en moins, carte déplacée
    let view = map_view(&key);
    let z2 = (z as i32 + view.dz).clamp(2, 19) as u8;
    let k = 2f64.powi(z2 as i32 - z as i32);
    let (z, c) = (z2, (c.0 * k - view.pan.0, c.1 * k - view.pan.1));
    let (left, top) = (c.0 - w / 2.0, c.1 - h / 2.0);
    let n = 2u32.pow(z as u32) as i64;
    let mut layer = div().absolute().inset_0();
    let (tx0, tx1) = ((left / tiles::SIZE).floor() as i64, ((left + w) / tiles::SIZE).floor() as i64);
    let (ty0, ty1) = ((top / tiles::SIZE).floor() as i64, ((top + h) / tiles::SIZE).floor() as i64);
    for ty in ty0.max(0)..=ty1.min(n - 1) {
        for tx in tx0..=tx1 {
            let x = tx.rem_euclid(n) as u32;
            if let Some(image) = tiles::get(z, x, ty as u32) {
                layer = layer.child(
                    gpui_kit::img(image)
                        .absolute()
                        .left(px((tx as f64 * tiles::SIZE - left) as f32))
                        .top(px((ty as f64 * tiles::SIZE - top) as f32))
                        .w(px(tiles::SIZE as f32))
                        .h(px(tiles::SIZE as f32)),
                );
            }
        }
    }
    let to_local = |lat: f64, lon: f64| {
        let (x, y) = tiles::project(lat, lon, z);
        ((x - left) as f32, (y - top) as f32)
    };
    let line: Vec<(f32, f32)> = path.iter().map(|p| to_local(p[0], p[1])).collect();
    let dots: Vec<(f32, f32, Rgba)> = marks.iter().map(|m| {
        let (x, y) = to_local(m.0, m.1);
        (x, y, m.2)
    }).collect();
    let overlay = canvas(move |_, _, _| (), move |b: Bounds<Pixels>, _, window, _| {
        let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
        let p = |q: (f32, f32)| point(px(ox + q.0), px(oy + q.1));
        if line.len() >= 2 {
            for (wd, col) in [(8.0, rgba(0x03060cc0)), (4.5, theme::accent()), (1.5, rgba(0xf2fdffff))] {
                let mut pb = PathBuilder::stroke(px(wd));
                pb.move_to(p(line[0]));
                line[1..].iter().for_each(|q| pb.line_to(p(*q)));
                if let Ok(path) = pb.build() {
                    window.paint_path(path, col);
                }
            }
        }
        for (x, y, col) in &dots {
            let ctr = p((*x, *y));
            for (r, fill) in [(9.5f32, rgba(0x03060cd9)), (7.5, rgba(0xffffffff)), (5.0, *col), (1.6, rgba(0xffffffff))] {
                let mut pb = PathBuilder::fill();
                pb.move_to(point(ctr.x - px(r), ctr.y));
                pb.arc_to(point(px(r), px(r)), px(0.0), false, true, point(ctr.x + px(r), ctr.y));
                pb.arc_to(point(px(r), px(r)), px(0.0), false, true, point(ctr.x - px(r), ctr.y));
                if let Ok(path) = pb.build() {
                    window.paint_path(path, fill);
                }
            }
        }
    })
    .absolute()
    .inset_0();
    let labels = marks.iter().filter(|m| !m.3.is_empty()).map(|m| {
        let (x, y) = to_local(m.0, m.1);
        div()
            .absolute()
            .left(px(x + 11.0))
            .top(px(y - 10.0))
            .px(px(6.0))
            .py(px(1.0))
            .rounded(px(theme::RADIUS_XS))
            .bg(theme::plaque())
            .border(px(1.0))
            .border_color(theme::alpha(theme::accent(), 0.45))
            .font_family(theme::DISPLAY)
            .text_size(px(13.0))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .child(m.3.clone())
    });
    let (k_down, k_move, k_up, k_wheel) = (key.clone(), key.clone(), key.clone(), key.clone());
    div()
        .relative()
        .w(px(w as f32))
        .h(px(h as f32))
        .overflow_hidden()
        .rounded(px(theme::RADIUS_SM))
        .bg(theme::well())
        .cursor_grab()
        // glisser pour déplacer la carte (la carte du HUD, elle, ne bouge pas)
        .on_mouse_down(gpui_kit::MouseButton::Left, move |ev, _, cx| {
            map_update(&k_down, |v| v.drag = Some((f32::from(ev.position.x), f32::from(ev.position.y))));
            cx.stop_propagation();
        })
        .on_mouse_move(move |ev, window, _| {
            let Some((x0, y0)) = map_view(&k_move).drag else { return };
            if ev.pressed_button != Some(gpui_kit::MouseButton::Left) {
                map_update(&k_move, |v| v.drag = None);
                return;
            }
            let (x, y) = (f32::from(ev.position.x), f32::from(ev.position.y));
            map_update(&k_move, |v| {
                v.pan = (v.pan.0 + (x - x0) as f64, v.pan.1 + (y - y0) as f64);
                v.drag = Some((x, y));
            });
            window.refresh();
        })
        .on_mouse_up(gpui_kit::MouseButton::Left, move |_, _, _| map_update(&k_up, |v| v.drag = None))
        // molette ou défilement vertical à deux doigts : zoom (l'horizontal reste au geste de congé)
        .on_scroll(move |ev, window, cx| {
            let d = ev.delta.pixel_delta(window.line_height());
            let (dx, dy) = (f32::from(d.x), f32::from(d.y));
            if dy.abs() <= dx.abs() {
                return;
            }
            cx.stop_propagation();
            let mut step = 0;
            map_update(&k_wheel, |v| {
                v.wheel += dy;
                if v.wheel.abs() >= 40.0 {
                    step = if v.wheel > 0.0 { 1 } else { -1 };
                    v.wheel = 0.0;
                }
            });
            if step != 0 {
                map_zoom(&k_wheel, step);
                window.refresh();
            }
        })
        .child(layer)
        .child(overlay)
        .children(labels.collect::<Vec<_>>())
        // monture : arête et deux équerres par-dessus les tuiles (jamais de grille ni de teinte sur la carte)
        .child(div().absolute().inset_0().rounded(px(theme::RADIUS_SM)).border(px(1.0)).border_color(theme::border()))
        .child(div().absolute().top(px(6.0)).left(px(6.0)).w(px(12.0)).h(px(1.0)).bg(theme::accent()))
        .child(div().absolute().top(px(6.0)).left(px(6.0)).w(px(1.0)).h(px(12.0)).bg(theme::accent()))
        .child(div().absolute().bottom(px(6.0)).left(px(6.0)).w(px(12.0)).h(px(1.0)).bg(theme::accent()))
        .child(div().absolute().bottom(px(6.0)).left(px(6.0)).w(px(1.0)).h(px(12.0)).bg(theme::accent()))
        .child(div().absolute().bottom(px(6.0)).right(px(6.0)).px(px(6.0)).py(px(1.0)).rounded(px(theme::RADIUS_XS)).bg(theme::plaque()).text_size(px(9.5)).text_color(theme::muted()).child(tiles::attribution()))
        // zoom
        .child(div().absolute().top(px(8.0)).right(px(8.0)).flex().flex_col().gap(px(4.0)).child(map_button(key.clone(), "+", 1)).child(map_button(key, "−", -1)))
        .into_any_element()
}

fn justify_row(d: gpui_kit::Div, j: Option<&str>) -> gpui_kit::Div {
    match j {
        Some("center") => d.justify_center(),
        Some("end") => d.justify_end(),
        Some("spaceBetween") | Some("space_between") => d.justify_between(),
        Some("spaceAround") | Some("spaceEvenly") => d.justify_around(),
        _ => d,
    }
}

/// Styles de texte : Barlow Condensed partout, comme le reste du HUD ; SF Mono pour le technique seulement.
fn text_el(_id: SharedString, t: String, variant: Option<&str>) -> AnyElement {
    let v = variant.unwrap_or("body");
    // l'heure de l'alarme qui sonne : très grande, fine, et qui respire lentement
    if v == "clock" {
        return div()
            .font_family(theme::DISPLAY)
            .text_size(px(72.0))
            .line_height(px(76.0))
            .font_weight(FontWeight::LIGHT)
            .text_color(theme::text())
            .child(t)
            .with_animation(SharedString::from(format!("clock-{_id}")), Animation::new(std::time::Duration::from_millis(1600)).repeat(), |d, t| d.opacity(0.775 + 0.225 * (t * std::f32::consts::TAU).cos()))
            .into_any_element();
    }
    let t = if v == "label" { t.to_uppercase() } else { t };
    let d = div().min_w_0();
    let d = match v {
        "h1" => d.font_family(theme::DISPLAY).text_size(px(28.0)).line_height(px(31.0)).font_weight(FontWeight::SEMIBOLD),
        "h2" => d.font_family(theme::DISPLAY).text_size(px(22.0)).line_height(px(25.0)).font_weight(FontWeight::SEMIBOLD),
        "h3" | "title" => d.font_family(theme::DISPLAY).text_size(px(18.0)).line_height(px(22.0)).font_weight(FontWeight::SEMIBOLD),
        "headline" => d.font_family(theme::DISPLAY).text_size(px(28.0)).line_height(px(34.0)).font_weight(FontWeight::BOLD),
        "subhead" => d.text_size(px(17.0)).line_height(px(23.0)).font_weight(FontWeight::SEMIBOLD).mt(px(6.0)),
        "prose" => d.font_family(theme::DISPLAY).text_size(px(16.0)).line_height(px(25.0)).text_color(theme::prose()),
        "quote" => d.font_family(theme::DISPLAY).text_size(px(17.0)).line_height(px(26.0)).italic().text_color(theme::text()).pl(px(12.0)).border_l(px(2.0)).border_color(theme::accent()),
        "price" => d.font_family(theme::DISPLAY).text_size(px(30.0)).line_height(px(32.0)).font_weight(FontWeight::SEMIBOLD),
        "caption" => d.text_size(px(12.5)).line_height(px(17.0)).text_color(theme::muted()),
        "label" => d.font_family(theme::DISPLAY).text_size(px(12.5)).line_height(px(15.0)).font_weight(FontWeight::SEMIBOLD).text_color(theme::muted()),
        "emphasis" => d.text_size(px(14.0)).line_height(px(20.0)).font_weight(FontWeight::MEDIUM).text_color(theme::accent_light()),
        "muted" => d.text_size(px(13.0)).line_height(px(18.0)).text_color(theme::faint()),
        "mono" => d.font_family(theme::MONO).text_size(px(12.0)).line_height(px(18.0)).text_color(theme::muted()),
        _ => d.text_size(px(14.0)).line_height(px(20.0)),
    };
    d.child(t).into_any_element()
}

/// Icônes : noms du catalogue A2UI (ou proches) vers des glyphes système.
fn glyph(name: &str) -> &'static str {
    match name.to_lowercase().as_str() {
        "alarm" | "alarme" | "clock" | "horloge" | "schedule" => "⏰",
        "calendar" | "calendar_today" | "event" | "agenda" => "◷",
        "mail" | "email" => "✉︎",
        "check" | "done" | "check_circle" => "✓",
        "close" | "cancel" => "✕",
        "warning" | "error" | "alerte" => "⚠︎",
        "info" => "ⓘ",
        "star" | "favorite" => "★",
        "arrow_forward" | "arrow_right" => "→",
        "arrow_back" | "arrow_left" => "←",
        "arrow_upward" | "trending_up" => "↗",
        "arrow_downward" | "trending_down" => "↘",
        "euro" | "money" | "payments" => "€",
        "weather" | "sunny" | "meteo" => "☀︎",
        "cloud" => "☁︎",
        "rain" | "umbrella" => "☂︎",
        "phone" | "call" => "☎︎",
        "home" | "maison" => "⌂",
        "music" | "music_note" => "♪",
        "location" | "place" | "map" => "⌖",
        "person" | "account_circle" => "◉",
        "search" => "⌕",
        "settings" => "⚙︎",
        "notifications" | "bell" => "◔",
        _ => "◦",
    }
}

fn canvas_el(shapes: Arc<Vec<Shape>>, height: f32, animate: bool, id: SharedString) -> AnyElement {
    let layer = move |progress: f32, shapes: Arc<Vec<Shape>>| {
        let s2 = shapes.clone();
        let paint = canvas(move |_, _, _| (), move |b: Bounds<Pixels>, _, window, _| draw(&s2, b, progress, window)).size_full();
        let n = shapes.len().max(1) as f32;
        let labels = shapes.iter().enumerate().filter_map(|(i, s)| match s {
            Shape::Text { at, text, size, color: c, align } if progress * n > i as f32 => {
                let sz = size.unwrap_or(13.0);
                let el = div().text_size(px(sz)).text_color(color(c.as_deref())).whitespace_nowrap().child(text.clone());
                let el = match align.as_deref() {
                    Some("center") => div().w(px(400.0)).ml(px(-200.0)).flex().justify_center().child(el),
                    Some("end") => div().w(px(400.0)).ml(px(-400.0)).flex().justify_end().child(el),
                    _ => div().child(el),
                };
                Some(div().absolute().left(relative(at[0] / 100.0)).top(relative(at[1] / 100.0)).mt(px(-sz * 0.65)).child(el))
            }
            _ => None,
        });
        div().relative().size_full().child(paint).children(labels.collect::<Vec<_>>())
    };
    let base = div().relative().w_full().h(px(height));
    if !animate {
        return base.child(layer(1.0, shapes)).into_any_element();
    }
    let ms = (shapes.len() as u64 * 140).clamp(400, 2600);
    base.with_animation(id, Animation::new(Duration::from_millis(ms)).with_easing(ease_in_out), move |el, t| el.child(layer(t, shapes.clone())))
        .into_any_element()
}

fn draw(shapes: &[Shape], b: Bounds<Pixels>, progress: f32, window: &mut Window) {
    let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    let at = |p: [f32; 2]| point(px(x0 + w * p[0] / 100.0), px(y0 + h * p[1] / 100.0));
    let lerp = |a: [f32; 2], c: [f32; 2], t: f32| [a[0] + (c[0] - a[0]) * t, a[1] + (c[1] - a[1]) * t];
    let n = shapes.len() as f32;
    for (i, s) in shapes.iter().enumerate() {
        let local = (progress * n - i as f32).clamp(0.0, 1.0);
        if local <= 0.0 {
            break;
        }
        match s {
            Shape::Line { from, to, color: c, width, dashed } => {
                let mut pb = PathBuilder::stroke(px(width.unwrap_or(2.0)));
                if *dashed {
                    pb = pb.dash_array(&[px(6.0), px(5.0)]);
                }
                pb.move_to(at(*from));
                pb.line_to(at(lerp(*from, *to, local)));
                if let Ok(p) = pb.build() {
                    window.paint_path(p, color(c.as_deref().or(Some("accent"))));
                }
            }
            Shape::Arrow { from, to, color: c, width } => {
                let col = color(c.as_deref().or(Some("accent")));
                let wd = width.unwrap_or(2.0);
                let end = lerp(*from, *to, local);
                let mut pb = PathBuilder::stroke(px(wd));
                pb.move_to(at(*from));
                pb.line_to(at(end));
                if let Ok(p) = pb.build() {
                    window.paint_path(p, col);
                }
                if local >= 1.0 {
                    let (a, e) = (at(*from), at(*to));
                    let (dx, dy) = (f32::from(e.x - a.x), f32::from(e.y - a.y));
                    let len = (dx * dx + dy * dy).sqrt().max(0.001);
                    let (ux, uy) = (dx / len, dy / len);
                    let head = 7.0 + wd * 2.0;
                    let (bx, by) = (f32::from(e.x) - ux * head, f32::from(e.y) - uy * head);
                    let mut tri = PathBuilder::fill();
                    tri.move_to(e);
                    tri.line_to(point(px(bx - uy * head * 0.55), px(by + ux * head * 0.55)));
                    tri.line_to(point(px(bx + uy * head * 0.55), px(by - ux * head * 0.55)));
                    tri.close();
                    if let Ok(p) = tri.build() {
                        window.paint_path(p, col);
                    }
                }
            }
            Shape::Rect { at: o, size: sz, color: c, fill, width, radius } => {
                let origin = at(*o);
                let bounds = Bounds { origin, size: size(px(w * sz[0] / 100.0), px(h * sz[1] / 100.0)) };
                let r = px(radius.unwrap_or(4.0));
                let bg = fill.as_deref().map(|f| alpha(color(Some(f)), 0.35 * local)).unwrap_or(rgba(0x00000000));
                let border = if c.is_some() || fill.is_none() { alpha(color(c.as_deref().or(Some("accent"))), local) } else { rgba(0x00000000) };
                let bw = if c.is_some() || fill.is_none() { width.unwrap_or(1.5) } else { 0.0 };
                window.paint_quad(quad(bounds, r, bg, px(bw), border, BorderStyle::Solid));
            }
            Shape::Circle { center, radius, color: c, fill, width } => {
                let ctr = at(*center);
                let r = w * radius / 100.0;
                let circle = |pb: &mut PathBuilder| {
                    pb.move_to(point(ctr.x - px(r), ctr.y));
                    pb.arc_to(point(px(r), px(r)), px(0.0), false, true, point(ctr.x + px(r), ctr.y));
                    pb.arc_to(point(px(r), px(r)), px(0.0), false, true, point(ctr.x - px(r), ctr.y));
                };
                if let Some(f) = fill {
                    let mut pb = PathBuilder::fill();
                    circle(&mut pb);
                    if let Ok(p) = pb.build() {
                        window.paint_path(p, alpha(color(Some(f)), 0.35 * local));
                    }
                }
                if c.is_some() || fill.is_none() {
                    let mut pb = PathBuilder::stroke(px(width.unwrap_or(2.0)));
                    circle(&mut pb);
                    if let Ok(p) = pb.build() {
                        window.paint_path(p, alpha(color(c.as_deref().or(Some("accent"))), local));
                    }
                }
            }
            Shape::Path { points, closed, color: c, fill, width } => {
                if points.len() < 2 {
                    continue;
                }
                let upto = ((points.len() - 1) as f32 * local).ceil() as usize + 1;
                let pts = &points[..upto.min(points.len())];
                if let (Some(f), true, true) = (fill, *closed, local >= 1.0) {
                    let mut pb = PathBuilder::fill();
                    pb.move_to(at(pts[0]));
                    pts[1..].iter().for_each(|p| pb.line_to(at(*p)));
                    pb.close();
                    if let Ok(p) = pb.build() {
                        window.paint_path(p, alpha(color(Some(f)), 0.35));
                    }
                }
                let mut pb = PathBuilder::stroke(px(width.unwrap_or(2.0)));
                pb.move_to(at(pts[0]));
                pts[1..].iter().for_each(|p| pb.line_to(at(*p)));
                if *closed && local >= 1.0 {
                    pb.close();
                }
                if let Ok(p) = pb.build() {
                    window.paint_path(p, color(c.as_deref().or(Some("accent"))));
                }
            }
            Shape::Text { .. } => {} // posé en éléments de texte au-dessus de la toile
        }
    }
}

fn tone(s: &Surface) -> hud_view::Tone {
    match s.place.importance {
        Importance::Info => hud_view::Tone::Neutral,
        Importance::Important => hud_view::Tone::Important,
        Importance::Urgent => hud_view::Tone::Urgent,
    }
}

/// Une surface dans son cadre (verre, liseré selon l'importance).
pub fn panel(s: &Surface, events: Option<UnboundedSender<HudEvent>>) -> AnyElement {
    let r = R { s, events, nodes: Cell::new(0), width: s.place.width_or_default() - 2.0 * theme::PAD, map_extra: Cell::new(map_extra(s, s.place.height)) };
    let root = if s.component("root").is_some() { "root" } else { s.components.first().map(|c| c.id.as_str()).unwrap_or("root") };
    let content = r.node(root, "", 0);
    // hauteur choisie par Alfred : le contenu défile au-delà
    let content = match s.place.height {
        Some(h) => div().id(SharedString::from(format!("defile-{}", s.id))).h(px(h - 30.0)).overflow_y_scroll().child(content).into_any_element(),
        None => content,
    };
    let frame = hud_view::frame(tone(s))
        .w(px(s.place.width_or_default()))
        .max_w_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .px(px(theme::PAD))
        .py(px(14.0))
        .child(content);
    hud_view::arrive(&s.id, frame)
}

/// Hauteur estimée d'une surface (pour la fenêtre d'une surface cliquable ; le contenu en trop est coupé).
pub fn estimate_height(s: &Surface) -> f32 {
    let width = s.place.width_or_default() - 2.0 * theme::PAD;
    fn est(s: &Surface, id: &str, base: &str, depth: usize, width: f32, n: &mut usize) -> f32 {
        *n += 1;
        if depth > MAX_DEPTH || *n > MAX_NODES {
            return 0.0;
        }
        let Some(c) = s.component(id) else { return 0.0 };
        let sc = Scope { data: &s.data, base };
        let kids = |v: &serde_json::Value, n: &mut usize| -> Vec<f32> { ui::children(v, sc).into_iter().map(|(i, b)| est(s, &i, &b, depth + 1, width, n)).collect() };
        let lines = |t: &str, char_w: f32| ((t.chars().count() as f32 * char_w) / width.max(80.0)).ceil().max(1.0);
        match &c.kind {
            Kind::Text { text, variant } => {
                let t = ui::text(text, sc);
                match variant.as_deref() {
                    Some("h1") => lines(&t, 14.0) * 34.0,
                    Some("h2") => lines(&t, 10.5) * 26.0,
                    Some("h3") | Some("title") => lines(&t, 8.5) * 21.0,
                    Some("caption") | Some("label") => lines(&t, 6.3) * 16.0,
                    _ => lines(&t, 7.3) * 19.0,
                }
            }
            Kind::Row { children, .. } => kids(children, n).into_iter().fold(0.0, f32::max),
            Kind::Column { children, .. } => {
                let k = kids(children, n);
                k.iter().sum::<f32>() + 8.0 * k.len().saturating_sub(1) as f32
            }
            Kind::List { children, direction } => {
                let k = kids(children, n);
                if direction.as_deref() == Some("horizontal") { k.into_iter().fold(0.0, f32::max) } else { k.iter().sum::<f32>() + 6.0 * k.len().saturating_sub(1) as f32 }
            }
            Kind::Card { child } => est(s, child, base, depth + 1, width, n) + 28.0,
            Kind::Divider { .. } => 5.0,
            Kind::Button { .. } => 32.0,
            Kind::CheckBox { .. } | Kind::Badge { .. } => 20.0,
            Kind::Icon { .. } => 24.0,
            Kind::Image { variant, .. } => match variant.as_deref() {
                Some("icon") => 24.0,
                Some("avatar") => 40.0,
                Some("smallFeature") => 90.0,
                Some("largeFeature") => 260.0,
                Some("header") => 200.0,
                _ => 160.0,
            },
            Kind::Metric { caption, .. } => 48.0 + if ui::text(caption, sc).is_empty() { 0.0 } else { 18.0 },
            Kind::Chart { height, labels, .. } => height.unwrap_or(56.0) + if labels.is_null() { 0.0 } else { 16.0 },
            Kind::Progress { .. } => 26.0,
            Kind::Countdown { .. } => 60.0,
            Kind::Canvas { height, .. } => height.unwrap_or(220.0),
            Kind::Map { height, .. } => height.unwrap_or(300.0),
            Kind::Unsupported => 0.0,
        }
    }
    let root = if s.component("root").is_some() { "root" } else { s.components.first().map(|c| c.id.as_str()).unwrap_or("root") };
    let mut n = 0;
    (est(s, root, "", 0, width, &mut n) + 2.0 * 14.0 + 2.0).clamp(56.0, 860.0)
}

/// Marge autour d'une carte cliquable dans sa fenêtre (son arête reste nette).
pub const WINDOW_MARGIN: f32 = 2.0;

/// Position d'une surface cliquable (sa propre fenêtre), dans l'écran `screen`.
pub fn window_bounds(s: &Surface, screen: Bounds<Pixels>) -> Bounds<Pixels> {
    let (sw, sh) = (f32::from(screen.size.width), f32::from(screen.size.height));
    let w = (s.place.width_or_default() + 2.0 * WINDOW_MARGIN).min(sw - 40.0);
    let h = (s.place.height.unwrap_or_else(|| estimate_height(s)) + 2.0 * WINDOW_MARGIN).min(sh - 80.0);
    let (x, y) = match s.place.zone {
        Zone::Center | Zone::Full => ((sw - w) / 2.0, (sh - h) / 2.0),
        Zone::Top => ((sw - w) / 2.0, 80.0),
        Zone::Bottom => ((sw - w) / 2.0, sh - h - 60.0),
        Zone::TopLeft => (44.0, 36.0),
        Zone::TopRight => (sw - w - 44.0, 36.0),
        Zone::BottomLeft | Zone::Left => (44.0, sh - h - 60.0),
        Zone::BottomRight | Zone::Right => (sw - w - 44.0, sh - h - 60.0),
        Zone::At => ((s.place.x * sw).min(sw - w), (s.place.y * sh).min(sh - h)),
    };
    Bounds { origin: screen.origin + point(px(x.max(0.0)), px(y.max(0.0))), size: size(px(w), px(h)) }
}

/// Fenêtre d'une surface cliquable.
pub struct SurfaceWindow {
    pub surface: Surface,
    events: UnboundedSender<HudEvent>,
    /// Glissé en cours : (départ souris, décalage) ; départ `None` au trackpad.
    drag: Option<(Option<f32>, f32)>,
    /// Bouton appuyé ici (déplacement de la fenêtre au-delà de quelques pixels).
    press: Option<gpui_kit::Point<Pixels>>,
    quiet_until: std::time::Instant,
    last_swipe: std::time::Instant,
}

impl SurfaceWindow {
    pub fn new(surface: Surface, events: UnboundedSender<HudEvent>) -> Self {
        Self { surface, events, drag: None, press: None, quiet_until: std::time::Instant::now(), last_swipe: std::time::Instant::now() }
    }
}

impl Render for SurfaceWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut s = self.surface.clone();
        // la surface prend la taille de sa fenêtre (agrandie par Alfred ou à la main) : sa carte suit
        let vp = window.viewport_size();
        s.place.width = Some(f32::from(vp.width) - 2.0 * WINDOW_MARGIN);
        s.place.height = Some(f32::from(vp.height) - 2.0 * WINDOW_MARGIN);
        let dx = self.drag.map_or(0.0, |d| d.1);
        div()
            .id("surface")
            .size_full()
            .relative()
            .left(px(dx))
            .opacity((1.0 - dx.abs() / (hud_view::SWIPE * 2.2)).clamp(0.15, 1.0))
            .font_family(theme::DISPLAY)
            .text_color(theme::text())
            .p(px(WINDOW_MARGIN))
            .child(panel_fill(&s, Some(self.events.clone())))
            // mêmes gestes que les cartes du HUD : glisser à deux doigts vers l'extérieur pour congédier, tirer à la
            // souris pour déplacer, clic droit pour épingler
            .on_scroll(cx.listener(|this, ev: &gpui_kit::ScrollEvent, window, cx| {
                let d = ev.delta.pixel_delta(window.line_height());
                let (x, y) = (f32::from(d.x), f32::from(d.y));
                let now = std::time::Instant::now();
                if now < this.quiet_until || (this.drag.is_none() && x.abs() <= y.abs()) {
                    return; // élan après un congé, ou défilement vertical
                }
                let screen = window.display(cx).map(|d| d.bounds()).unwrap_or_else(|| window.bounds());
                let card = Bounds { origin: window.bounds().origin - screen.origin, size: window.bounds().size };
                let out = hud_view::outward(card, f32::from(screen.size.width));
                let g = this.drag.get_or_insert((None, 0.0));
                // vers l'extérieur seulement ; vers l'intérieur, rien
                g.1 = ((g.1 * out + x * out).max(0.0)) * out;
                this.last_swipe = now;
                if g.1 * out > hud_view::SWIPE {
                    this.drag = None;
                    this.quiet_until = now + std::time::Duration::from_millis(700);
                    let _ = this.events.send(HudEvent::Gesture { surface: this.surface.id.clone(), gesture: "dismiss".into() });
                } else {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_millis(260)).await;
                        let _ = this.update(cx, |v, cx| {
                            if v.last_swipe.elapsed() >= std::time::Duration::from_millis(240) && v.drag.is_some() {
                                v.drag = None;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                cx.notify();
            }))
            // la fenêtre ne part qu'après quelques pixels bouton appuyé : un simple clic reste aux boutons de la carte
            .on_mouse_down(gpui_kit::MouseButton::Left, cx.listener(|this, ev: &gpui_kit::MouseDownEvent, _, _| this.press = Some(ev.position)))
            .on_mouse_up(gpui_kit::MouseButton::Left, cx.listener(|this, _: &gpui_kit::MouseUpEvent, _, _| this.press = None))
            .on_mouse_move(cx.listener(|this, ev: &gpui_kit::MouseMoveEvent, window, _| {
                if let Some(p) = this.press {
                    if ev.pressed_button != Some(gpui_kit::MouseButton::Left) {
                        this.press = None;
                    } else if (f32::from(ev.position.x - p.x)).abs() + (f32::from(ev.position.y - p.y)).abs() > 4.0 {
                        this.press = None;
                        window.start_window_move();
                    }
                }
            }))
            .on_mouse_down(gpui_kit::MouseButton::Right, cx.listener(|this, _: &gpui_kit::MouseDownEvent, _, _| {
                let _ = this.events.send(HudEvent::Gesture { surface: this.surface.id.clone(), gesture: "pin".into() });
            }))
    }
}

/// Le cadre remplit la fenêtre (surface cliquable).
fn panel_fill(s: &Surface, events: Option<UnboundedSender<HudEvent>>) -> AnyElement {
    let r = R { s, events, nodes: Cell::new(0), width: s.place.width_or_default() - 2.0 * theme::PAD, map_extra: Cell::new(map_extra(s, s.place.height)) };
    let root = if s.component("root").is_some() { "root" } else { s.components.first().map(|c| c.id.as_str()).unwrap_or("root") };
    let plate = hud_view::frame(tone(s))
        .size_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .px(px(theme::PAD))
        .py(px(14.0))
        // contenu plus haut que la fenêtre (vue lecture) : il défile
        .child(div().id("contenu").flex_1().min_h_0().overflow_y_scroll().child(r.node(root, "", 0)));
    // la plaque entière se pose avec la vague, châssis compris
    hud_view::arrive_fill(&s.id, plate)
}
