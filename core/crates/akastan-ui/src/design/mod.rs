//! Design system « Alfred » des fenêtres (accueil, réglages, fenêtre principale) : verre fumé macOS, net comme les
//! nodes de n8n.
//!
//! La fenêtre est d'encre opaque, animée par un fond liquide très lent (`aurora`) ; les cartes sont du verre plus
//! clair que le fond, bord d'un pixel,
//! lumière sur l'arête du haut, coins de 12 px. Un seul accent violet — le fil commun avec l'onde d'Alfred —, SF Pro
//! un cran au-dessus du standard macOS, aucune lueur ni ombre portée. Le HUD garde sa propre charte (`theme.rs`).
//!
//! Mouvement : seules l'opacité et la position bougent, rien ne bouge au repos, « Réduire les animations » de macOS
//! est respecté (les primitives de `gpui_kit::base` s'en chargent), et une animation n'est jamais le seul signal.

pub mod aurora;
pub mod button;
pub mod components;
pub mod icons;

use std::time::Duration;

use gpui_kit::base::{Spring, Transition};
use gpui_kit::{Background, Rgba, Window, WindowAppearance, linear_color_stop, linear_gradient};

// ------------------------------------------------------------------ typographie

/// Police du système (SF Pro sur Mac).
pub const FONT: &str = ".SystemUIFont";

/// Une taille de texte et son interlignage, en points.
#[derive(Clone, Copy, Debug)]
pub struct TypeStyle {
    pub size: f32,
    pub line: f32,
}

/// Titre d'écran : 28 pt semi-gras.
pub const TITLE: TypeStyle = TypeStyle { size: 28.0, line: 34.0 };
/// Titre de section : 20 pt semi-gras.
pub const HEADING: TypeStyle = TypeStyle { size: 20.0, line: 26.0 };
/// Sous-titre, question posée : 17 pt.
pub const SUBTITLE: TypeStyle = TypeStyle { size: 17.0, line: 24.0 };
/// Texte courant : 15 pt.
pub const BODY: TypeStyle = TypeStyle { size: 15.0, line: 22.0 };
/// Légende : 13 pt, jamais moins.
pub const CAPTION: TypeStyle = TypeStyle { size: 13.0, line: 18.0 };

// ------------------------------------------------------------------ espacements et formes

/// Grille de 4 : 4, 8, 12, 16, 24, 32, 48.
pub const S1: f32 = 4.0;
pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;
pub const S4: f32 = 16.0;
pub const S6: f32 = 24.0;
pub const S8: f32 = 32.0;
pub const S12: f32 = 48.0;

/// Coins des contrôles (champs, petits boutons).
pub const RADIUS_CONTROL: f32 = 6.0;
/// Coins des cartes.
pub const RADIUS_CARD: f32 = 12.0;
/// Coins des panneaux.
pub const RADIUS_PANEL: f32 = 14.0;
/// Séparateurs internes : 0,5 px (un pixel physique sur écran Retina).
pub const HAIRLINE: f32 = 0.5;
/// Bord des cartes et des contrôles : 1 px net, l'arête du verre taillé.
pub const BORDER: f32 = 1.0;
/// Hauteur minimale d'une cible cliquable.
pub const TARGET: f32 = 44.0;
/// Hauteur d'un champ de saisie.
pub const FIELD: f32 = 48.0;

// ------------------------------------------------------------------ mouvement

/// Survol, pression : 150 ms, ralenti en fin de course.
pub const FAST: Duration = Duration::from_millis(150);
/// Apparition d'un élément, message « Enregistré » : 220 ms.
pub const STANDARD: Duration = Duration::from_millis(220);
/// Passage d'une étape à l'autre : ressort d'environ 320 ms, sans rebond.
pub const PAGE: Duration = Duration::from_millis(320);

/// Transition rapide (survol, pression).
pub fn fast() -> Transition {
    Transition::new(FAST)
}
/// Transition standard (apparitions).
pub fn standard() -> Transition {
    Transition::new(STANDARD)
}
/// Ressort des pages et des indicateurs qui peuvent être relancés en vol (garde la vitesse au lieu de repartir).
pub fn page_spring() -> Spring {
    Spring::new(PAGE).with_damping(0.9)
}

// ------------------------------------------------------------------ couleurs

/// Apparence choisie : celle du système, ou forcée.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

/// Palette d'une apparence : verre fumé sur encre. La fenêtre est opaque, très sombre, animée par le fond liquide ;
/// les cartes sont du verre plus clair que le fond, à bord net d'un pixel, comme les nodes de n8n.
/// Contrastes du texte vérifiés AA (≥ 4,5:1) sur `window` et `surface`, composés sur un fond noir (sombre) ou
/// blanc (clair).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    /// Fond de fenêtre, opaque : encre en sombre (le fond liquide d'`aurora` se peint par-dessus).
    pub window: Rgba,
    /// Carte, champ : verre translucide.
    pub surface: Rgba,
    /// Survol d'une carte ou d'un bouton secondaire.
    pub surface_hover: Rgba,
    /// Creux : piste d'un interrupteur, point d'étape éteint.
    pub sunken: Rgba,
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_faint: Rgba,
    /// Bord net d'un pixel des cartes.
    pub line: Rgba,
    /// Bord appuyé : survol, champ.
    pub line_strong: Rgba,
    pub accent: Rgba,
    /// Verre teinté de violet (carte choisie).
    pub accent_soft: Rgba,
    /// Texte du bouton principal : blanc net.
    pub on_accent: Rgba,
    /// Lumière du bord supérieur (ombre intérieure d'un pixel), qui porte le haut du bord vers ~22 %.
    pub highlight: Rgba,
    /// Bouton principal : verre teinté violet en dégradé (haut, bas), survol, pression, bord lumineux.
    pub button_top: Rgba,
    pub button_bottom: Rgba,
    pub button_top_hover: Rgba,
    pub button_bottom_hover: Rgba,
    pub button_pressed_top: Rgba,
    pub button_pressed_bottom: Rgba,
    pub button_border: Rgba,
    pub button_border_hover: Rgba,
    /// Biseau lumineux de la tranche du haut du bouton principal.
    pub button_bevel: Rgba,
    /// Bouton secondaire : verre fumé, bord, tranche du haut, texte.
    pub secondary_fill: Rgba,
    pub secondary_hover: Rgba,
    pub secondary_border: Rgba,
    pub secondary_bevel: Rgba,
    pub secondary_text: Rgba,
    /// Fond révélé au survol du bouton tertiaire.
    pub tertiary_hover: Rgba,
    /// Halo atmosphérique d'Alfred (très diffus).
    pub halo: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub danger: Rgba,
}

impl Palette {
    pub const fn light() -> Self {
        Self {
            dark: false,
            window: rgba_const(0xf4f4f7ff),
            surface: rgba_const(0xffffffb3),
            surface_hover: rgba_const(0xffffffe6),
            sunken: rgba_const(0x0000000f),
            text: rgba_const(0x1c1c1eff),
            text_secondary: rgba_const(0x5e5e66ff),
            text_faint: rgba_const(0x8e8e96ff),
            line: rgba_const(0x0000001a),
            line_strong: rgba_const(0x0000002e),
            accent: rgba_const(0x6d4affff),
            accent_soft: rgba_const(0x7c5cff1a),
            on_accent: rgba_const(0xffffffff),
            highlight: rgba_const(0xffffffcc),
            button_top: rgba_const(0x6e56cfff),
            button_bottom: rgba_const(0x523bb5ff),
            button_top_hover: rgba_const(0x7860d8ff),
            button_bottom_hover: rgba_const(0x5a43beff),
            button_pressed_top: rgba_const(0x5f48c0ff),
            button_pressed_bottom: rgba_const(0x4632a0ff),
            button_border: rgba_const(0xffffff38),
            button_border_hover: rgba_const(0xffffff4d),
            button_bevel: rgba_const(0xffffff59),
            secondary_fill: rgba_const(0xffffffb3),
            secondary_hover: rgba_const(0xffffffff),
            secondary_border: rgba_const(0x0000001f),
            secondary_bevel: rgba_const(0xffffffff),
            secondary_text: rgba_const(0x1c1c1eff),
            tertiary_hover: rgba_const(0x0000000a),
            halo: rgba_const(0x7c5cff14),
            success: rgba_const(0x1f8a5bff),
            warning: rgba_const(0xb57a12ff),
            danger: rgba_const(0xd13b33ff),
        }
    }

    pub const fn dark() -> Self {
        Self {
            dark: true,
            window: rgba_const(0x08080cff),
            surface: rgba_const(0xffffff0a),
            surface_hover: rgba_const(0xffffff12),
            sunken: rgba_const(0xffffff12),
            text: rgba_const(0xf4f4f6ff),
            text_secondary: rgba_const(0xa1a1aaff),
            text_faint: rgba_const(0x6b6b75ff),
            line: rgba_const(0xffffff1a),
            line_strong: rgba_const(0xffffff2e),
            accent: rgba_const(0x8b6effff),
            accent_soft: rgba_const(0x8b6eff1f),
            on_accent: rgba_const(0xffffffff),
            highlight: rgba_const(0xffffff2e),
            button_top: rgba_const(0x6e56cfff),
            button_bottom: rgba_const(0x523bb5ff),
            button_top_hover: rgba_const(0x7860d8ff),
            button_bottom_hover: rgba_const(0x5a43beff),
            button_pressed_top: rgba_const(0x5f48c0ff),
            button_pressed_bottom: rgba_const(0x4632a0ff),
            button_border: rgba_const(0xffffff38),
            button_border_hover: rgba_const(0xffffff4d),
            button_bevel: rgba_const(0xffffff59),
            secondary_fill: rgba_const(0xffffff0f),
            secondary_hover: rgba_const(0xffffff1c),
            secondary_border: rgba_const(0xffffff1f),
            secondary_bevel: rgba_const(0xffffff14),
            secondary_text: rgba_const(0xe4e4e7ff),
            tertiary_hover: rgba_const(0xffffff0d),
            halo: rgba_const(0x7c5cff24),
            success: rgba_const(0x4cc38aff),
            warning: rgba_const(0xe0a83aff),
            danger: rgba_const(0xf0665cff),
        }
    }

    /// Verre d'une surface (carte, groupe, panneau) : translucide, sans dégradé.
    pub fn surface_fill(&self) -> Background {
        self.surface.into()
    }

    /// Dégradé du bouton principal enfoncé : assombri franchement.
    pub fn button_fill_pressed(&self) -> Background {
        linear_gradient(180.0, linear_color_stop(self.button_pressed_top, 0.0), linear_color_stop(self.button_pressed_bottom, 1.0))
    }

    /// Dégradé du bouton principal (`hover` : un cran plus lumineux).
    pub fn button_fill(&self, hover: bool) -> Background {
        let (top, bottom) = if hover { (self.button_top_hover, self.button_bottom_hover) } else { (self.button_top, self.button_bottom) };
        linear_gradient(180.0, linear_color_stop(top, 0.0), linear_color_stop(bottom, 1.0))
    }

    /// Palette de la fenêtre : celle du système, sauf apparence forcée.
    pub fn for_window(window: &Window, choice: Appearance) -> Self {
        let dark = match choice {
            Appearance::Light => false,
            Appearance::Dark => true,
            Appearance::System => matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark),
        };
        if dark { Self::dark() } else { Self::light() }
    }
}

/// `rgba` utilisable dans une constante.
pub(crate) const fn rgba_const(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 24) & 0xff) as f32 / 255.0,
        g: ((hex >> 16) & 0xff) as f32 / 255.0,
        b: ((hex >> 8) & 0xff) as f32 / 255.0,
        a: (hex & 0xff) as f32 / 255.0,
    }
}

/// Même couleur, opacité multipliée.
pub fn alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a: (c.a * a).clamp(0.0, 1.0), ..c }
}

/// Mélange linéaire de deux couleurs (`t` = 0 : `a`, 1 : `b`).
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: a.a + (b.a - a.a) * t }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Luminance relative WCAG.
    fn lum(c: Rgba) -> f32 {
        let f = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
    }
    /// Contraste de `fg` sur `bg` (fond supposé opaque : on compose sur blanc ou noir selon l'apparence).
    fn contrast(fg: Rgba, bg: Rgba, dark: bool) -> f32 {
        let base = if dark { Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 } } else { Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 } };
        let bg = Rgba { a: 1.0, ..mix(base, Rgba { a: 1.0, ..bg }, bg.a) };
        let (a, b) = (lum(fg) + 0.05, lum(bg) + 0.05);
        if a > b { a / b } else { b / a }
    }

    #[test]
    fn rgba_const_matches_gpui() {
        assert_eq!(gpui_kit::rgba(0x6e56cfff), rgba_const(0x6e56cfff));
    }

    #[test]
    fn text_contrast_is_aa() {
        for p in [Palette::light(), Palette::dark()] {
            for bg in [p.window, p.surface] {
                assert!(contrast(p.text, bg, p.dark) >= 4.5, "texte, sombre={}", p.dark);
                assert!(contrast(p.text_secondary, bg, p.dark) >= 4.5, "secondaire, sombre={}", p.dark);
                assert!(contrast(p.secondary_text, bg, p.dark) >= 4.5, "bouton secondaire, sombre={}", p.dark);
            }
            for bg in [p.button_top, p.button_bottom, p.button_top_hover, p.button_bottom_hover, p.button_pressed_top] {
                assert!(contrast(p.on_accent, bg, p.dark) >= 4.5, "bouton principal, sombre={}", p.dark);
            }
        }
    }
}
