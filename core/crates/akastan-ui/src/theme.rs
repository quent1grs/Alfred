//! Charte du HUD : macOS pro sobre — graphite, filets fins, un seul accent bleu, rayon 5 px.

use gpui_kit::{Hsla, Rgba, rgba};

pub const RADIUS: f32 = 5.0;

/// Fond des panneaux. Un peu plus opaque que la version web : la fenêtre plein écran ne floute pas l'arrière-plan.
pub fn glass() -> Rgba {
    rgba(0x1c1c20c4)
}
pub fn border() -> Rgba {
    rgba(0xffffff38)
}
pub fn hairline() -> Rgba {
    rgba(0xffffff1a)
}
pub fn text() -> Rgba {
    rgba(0xf5f5f7ff)
}
pub fn muted() -> Rgba {
    rgba(0xffffff9e)
}
pub fn faint() -> Rgba {
    rgba(0xffffff73)
}
pub fn accent() -> Rgba {
    rgba(0x0a84ffff)
}
pub fn corner() -> Rgba {
    rgba(0xffffff66)
}
pub fn shadow() -> Hsla {
    Hsla { h: 0.0, s: 0.0, l: 0.0, a: 0.35 }
}

pub const FONT: &str = ".SystemUIFont";
