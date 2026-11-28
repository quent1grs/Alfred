//! Charte du HUD : fine et épurée, comme l'onde d'Alfred. Plaques de verre sombre discret aux coins arrondis, arête
//! d'un pixel en ion pâle, filet de lumière en haut ; pas d'ornements. Une seule lumière : l'ion. Le texte est ivoire, jamais
//! cyan. Rajdhani pour l'instrument (titres, codes, chiffres), SF Pro pour les phrases, New York pour la lecture,
//! SF Mono pour les numéros de série. Violet et rose n'existent que dans l'onde. Rien ne bouge au repos.

use gpui_kit::{Background, Rgba, linear_color_stop, linear_gradient, rgba};

/// Rayon des plaques.
pub const RADIUS: f32 = 10.0;
/// Rayon des éléments dans une plaque (encarts, images, cartes géographiques).
pub const RADIUS_SM: f32 = 6.0;
/// Rayon des petits éléments (boutons, puces, badges).
pub const RADIUS_XS: f32 = 4.0;
/// Marge intérieure des plaques.
pub const PAD: f32 = 16.0;

pub const FONT: &str = ".SystemUIFont";
/// Numéros de série, heures, SHA : jamais une phrase.
pub const MONO: &str = "SF Mono";
/// Vue lecture.
pub const SERIF: &str = "New York";
/// L'instrument : Rajdhani (OFL), graisses 500, 600 et 700 embarquées. Absente, GPUI retombe sur la police système.
pub const DISPLAY: &str = "Rajdhani";

/// Même couleur, opacité multipliée.
pub fn alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a: (c.a * a).clamp(0.0, 1.0), ..c }
}

// --- matière ---

/// Fond d'une plaque : verre noir neutre, transparent, encore assez dense pour que le texte se lise sur une page
/// blanche.
pub fn card_fill() -> Background {
    linear_gradient(180.0, linear_color_stop(rgba(0x151515c4), 0.0), linear_color_stop(rgba(0x0a0a0acc), 1.0))
}
/// Arête froide d'un pixel.
pub fn border() -> Rgba {
    rgba(0xa9c7e633)
}
/// Filets de séparation.
pub fn hairline() -> Rgba {
    rgba(0xa9c7e61f)
}
/// Encart dans une plaque, bouton secondaire, cellule éteinte.
pub fn inset() -> Rgba {
    rgba(0xa9c7e614)
}
/// Creux sous une image en chargement.
pub fn well() -> Rgba {
    rgba(0x05070bff)
}
/// Plateau clair sous une photo de produit.
pub fn paper() -> Rgba {
    rgba(0xf1f3f5ff)
}
/// Plaque opaque sur une image ou une carte géographique.
pub fn plaque() -> Rgba {
    rgba(0x0a0d13f0)
}

// --- texte ---

/// Ivoire : la langue est chaude, la machine est froide.
pub fn text() -> Rgba {
    rgba(0xf4f2ecff)
}
pub fn muted() -> Rgba {
    rgba(0xb9c3cfd9)
}
pub fn faint() -> Rgba {
    rgba(0x8b98a8b8)
}
pub fn prose() -> Rgba {
    rgba(0xe6e2d8ff)
}
/// Encre sur un aplat ion (bouton principal, case cochée).
pub fn on_accent() -> Rgba {
    rgba(0x04121aff)
}

// --- lumière et états ---

/// Ion : la lumière d'Alfred. Filets, rails, cellules, tracés ; jamais derrière une phrase.
pub fn accent() -> Rgba {
    rgba(0x29e0ffff)
}
/// Ion clair : valeurs mises en avant, liens, unités.
pub fn accent_light() -> Rgba {
    rgba(0xa6f4ffff)
}
/// Violet : sillage de l'onde et réflexion d'Alfred seulement.
pub fn violet() -> Rgba {
    rgba(0x9d7bffff)
}
pub fn warning() -> Rgba {
    rgba(0xffb224ff)
}
pub fn danger() -> Rgba {
    rgba(0xff3d5eff)
}
pub fn ok() -> Rgba {
    rgba(0x3ee6a4ff)
}
