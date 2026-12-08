//! Où sont les cartes du HUD, en points d'écran (phase 2.5) : relevé tenu à jour par le fil de l'interface (cadres
//! notés au rendu, fenêtres des surfaces chaque seconde) et lu à la demande du noyau. Aucune capture d'écran :
//! quelques nombres par carte.

use std::sync::{LazyLock, Mutex};

use serde_json::{Value, json};

#[derive(Default)]
struct Layout {
    /// Cadre de la fenêtre du HUD (x, y, largeur, hauteur) : l'écran où il s'affiche.
    screen: [f32; 4],
    /// Cartes du HUD, dans la fenêtre du HUD.
    cards: Vec<(String, [f32; 4])>,
    /// Surfaces dans leur propre fenêtre, en coordonnées d'écran.
    windows: Vec<(String, [f32; 4])>,
}

static LAYOUT: LazyLock<Mutex<Layout>> = LazyLock::new(Default::default);

pub(crate) fn rect(b: gpui_kit::Bounds<gpui_kit::Pixels>) -> [f32; 4] {
    [f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)]
}

pub(crate) fn set_cards(cards: Vec<(String, [f32; 4])>) {
    LAYOUT.lock().unwrap().cards = cards;
}

pub(crate) fn set_frame(screen: [f32; 4], windows: Vec<(String, [f32; 4])>) {
    let mut l = LAYOUT.lock().unwrap();
    l.screen = screen;
    l.windows = windows;
}

/// Le relevé, en points relatifs à l'écran du HUD (origine en haut à gauche).
pub fn report() -> Value {
    let l = LAYOUT.lock().unwrap();
    let [sx, sy, sw, sh] = l.screen;
    let r = |id: &str, [x, y, w, h]: [f32; 4], dx: f32, dy: f32| json!({"id": id, "x": (x + dx).round(), "y": (y + dy).round(), "largeur": w.round(), "hauteur": h.round()});
    let mut items: Vec<Value> = l.cards.iter().map(|(id, b)| r(id, *b, 0.0, 0.0)).collect();
    items.extend(l.windows.iter().map(|(id, b)| r(id, *b, -sx, -sy)));
    json!({"ecran": {"largeur": sw.round(), "hauteur": sh.round()}, "elements": items})
}
