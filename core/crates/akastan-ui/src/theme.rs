//! Charte du HUD : fine et épurée, comme l'onde d'Alfred. Plaques de verre sombre discret aux coins arrondis, arête
//! d'un pixel en ion pâle, filet de lumière en haut ; pas d'ornements. Une seule lumière : l'ion. Le texte est ivoire, jamais
//! cyan. Barlow Condensed pour tout le HUD (titres, chiffres, phrases, lecture), SF Mono pour les numéros de série. Violet et rose n'existent que dans l'onde. Rien ne bouge au repos.

use gpui_kit::{Background, Rgba, linear_color_stop, linear_gradient, rgba};

/// Rayon des plaques.
pub const RADIUS: f32 = 16.0;
/// Rayon des éléments dans une plaque (encarts, images, cartes géographiques).
pub const RADIUS_SM: f32 = 6.0;
/// Rayon des petits éléments (boutons, puces, badges).
pub const RADIUS_XS: f32 = 4.0;
/// Marge intérieure des plaques.
pub const PAD: f32 = 16.0;

/// Numéros de série, heures, SHA : jamais une phrase.
pub const MONO: &str = "SF Mono";
/// La police de tout le HUD (cartes, surfaces, confirmations) : Barlow Condensed (OFL), graisses 300 à 700
/// embarquées. Absente, GPUI retombe sur la police système.
pub const DISPLAY: &str = "Barlow Condensed";

/// Même couleur, opacité multipliée.
pub fn alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a: (c.a * a).clamp(0.0, 1.0), ..c }
}

// --- matière ---

/// Fond d'une plaque : verre obsidienne profond (rgba(12, 12, 18, 0,94)), à peine plus clair en haut : le texte des
/// fenêtres dessous ne transparaît jamais.
pub fn card_fill() -> Background {
    linear_gradient(180.0, linear_color_stop(pick(rgba(0xffffffef), rgba(0x0f0f17f0)), 0.0), linear_color_stop(pick(rgba(0xf7f7f9eb), rgba(0x0b0b11f0)), 1.0))
}
/// Bordure neutre d'une plaque (1 px), et filet lumineux du haut.
pub fn glass_edge() -> Rgba {
    pick(rgba(0xffffffb3), rgba(0xffffff1f))
}
pub fn glass_top() -> Rgba {
    pick(rgba(0xffffffff), rgba(0xffffff33))
}
/// Arête froide d'un pixel.
pub fn border() -> Rgba {
    pick(rgba(0x0000001f), rgba(0xa9c7e633))
}
/// Filets de séparation.
pub fn hairline() -> Rgba {
    pick(rgba(0x00000014), rgba(0xa9c7e61f))
}
/// Encart dans une plaque, bouton secondaire, cellule éteinte.
pub fn inset() -> Rgba {
    pick(rgba(0x0000000a), rgba(0xa9c7e614))
}
/// Creux sous une image en chargement.
pub fn well() -> Rgba {
    pick(rgba(0xe5e5eaff), rgba(0x05070bff))
}
/// Plateau clair sous une photo de produit.
pub fn paper() -> Rgba {
    rgba(0xf1f3f5ff)
}
/// Plaque opaque sur une image ou une carte géographique.
pub fn plaque() -> Rgba {
    pick(rgba(0xfffffff0), rgba(0x0a0d13f0))
}

// --- texte ---

/// Ivoire : la langue est chaude, la machine est froide.
pub fn text() -> Rgba {
    pick(rgba(0x1d1d1fff), rgba(0xf4f2ecff))
}
pub fn muted() -> Rgba {
    pick(rgba(0x3c3c43c0), rgba(0xb9c3cfd9))
}
pub fn faint() -> Rgba {
    pick(rgba(0x3c3c438c), rgba(0x8b98a8b8))
}
pub fn prose() -> Rgba {
    pick(rgba(0x2c2c2eff), rgba(0xe6e2d8ff))
}
/// Encre sur un aplat d'accent (case cochée, interrupteur).
pub fn on_accent() -> Rgba {
    rgba(0xffffffff)
}
/// Action principale et jour choisi : blanc pur, encre presque noire.
pub fn primary() -> Rgba {
    pick(rgba(0x1d1d1fff), rgba(0xffffffff))
}
pub fn on_primary() -> Rgba {
    pick(rgba(0xffffffff), rgba(0x09090bff))
}

/// Couleur d'ambiance choisie à l'accueil (lue une fois au lancement) : indigo / pervenche par défaut.
pub fn ambience() -> Rgba {
    static TINT: std::sync::LazyLock<Rgba> = std::sync::LazyLock::new(|| {
        let i = crate::services::Profile::load().ambience as usize;
        gpui_kit::rgb(crate::ambience::AMBIENCES.get(i).unwrap_or(&crate::ambience::AMBIENCES[0]).1)
    });
    *TINT
}

/// Apparence du HUD : claire (cartes de verre blanc, encre sombre) ou sombre, d'après la luminosité réelle de l'écran
/// derrière lui ([`crate::backdrop`]) ou, à défaut, l'apparence du système. Lue par les cartes, surfaces, confirmations.
/// 0 : sombre, 1 : clair, entre les deux pendant le fondu de 120 ms (bits d'un f32).
static LIGHT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Apparence demandée par le système (repli quand la luminosité de l'écran est inconnue).
static SYSTEM_LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_system_light(light: bool) {
    if SYSTEM_LIGHT.swap(light, std::sync::atomic::Ordering::Relaxed) != light {
        crate::backdrop::kick();
    }
}
pub fn system_light() -> bool {
    SYSTEM_LIGHT.load(std::sync::atomic::Ordering::Relaxed)
}
/// Degré de clarté du thème (0 sombre à 1 clair).
pub fn light() -> f32 {
    f32::from_bits(LIGHT.load(std::sync::atomic::Ordering::Relaxed))
}
pub fn set_light_level(k: f32) {
    LIGHT.store(k.clamp(0.0, 1.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
}
/// Couleur du thème clair ou sombre, fondue selon [`light`].
fn pick(light_c: Rgba, dark_c: Rgba) -> Rgba {
    let k = light();
    Rgba { r: dark_c.r + (light_c.r - dark_c.r) * k, g: dark_c.g + (light_c.g - dark_c.g) * k, b: dark_c.b + (light_c.b - dark_c.b) * k, a: dark_c.a + (light_c.a - dark_c.a) * k }
}
/// Voile neutre d'opacité `a` : blanc en apparence sombre, noir en apparence claire (survols, lignes surélevées).
pub fn ink(a: f32) -> Rgba {
    pick(Rgba { r: 0.0, g: 0.0, b: 0.0, a }, Rgba { r: 1.0, g: 1.0, b: 1.0, a })
}
/// Contour externe des plaques (double filet macOS).
pub fn outer_edge() -> Rgba {
    pick(rgba(0x00000024), rgba(0x00000073))
}
/// Force des ombres (plus légères en apparence claire).
pub fn shadow_gain() -> f32 {
    1.0 - 0.45 * light()
}

/// Vers le noir (`k` de 0 à 1).
fn darken(c: Rgba, k: f32) -> Rgba {
    Rgba { r: c.r * (1.0 - k), g: c.g * (1.0 - k), b: c.b * (1.0 - k), a: c.a }
}

/// Vers le blanc (`k` de 0 à 1).
fn lighten(c: Rgba, k: f32) -> Rgba {
    Rgba { r: c.r + (1.0 - c.r) * k, g: c.g + (1.0 - c.g) * k, b: c.b + (1.0 - c.b) * k, a: c.a }
}

// --- lumière et états ---

/// Accent : la couleur d'ambiance d'Alfred (indigo / pervenche doux). Interrupteurs, cases, tracés, accents.
pub fn accent() -> Rgba {
    pick(darken(ambience(), 0.1), lighten(ambience(), 0.22))
}
/// Accent clair : valeurs mises en avant, liens, unités.
pub fn accent_light() -> Rgba {
    pick(darken(ambience(), 0.3), lighten(ambience(), 0.55))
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
