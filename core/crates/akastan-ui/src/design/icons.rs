//! Icônes de marque en SVG couleur, embarquées (aucun chargement réseau). Rendues par `img`, qui rastérise le SVG à
//! la densité de l'écran.
//!
//! Google et Microsoft : marques officielles de connexion, telles que leurs chartes les autorisent sur un bouton de
//! connexion. iCloud : un nuage dessiné ici, pas le logo d'Apple.

use std::sync::{Arc, LazyLock};

use gpui_kit::{Image, ImageFormat, IntoElement, Styled, img, px};

/// Service externe connu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brand {
    Google,
    Microsoft,
    ICloud,
    Discord,
    /// Connexion par e-mail et mot de passe (enveloppe).
    Mail,
    /// Afficher le mot de passe (œil ouvert) ; [`Brand::EyeOff`] : le masquer.
    Eye,
    EyeOff,
}

const MAIL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><rect x="6" y="11" width="36" height="26" rx="5" fill="none" stroke="#e4e4e7" stroke-width="3.2"/><path d="M8 14l16 12 16-12" fill="none" stroke="#e4e4e7" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;

const EYE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path d="M4 24c5-9 12-14 20-14s15 5 20 14c-5 9-12 14-20 14S9 33 4 24z" fill="none" stroke="#d4d4d8" stroke-width="3" stroke-linejoin="round"/><circle cx="24" cy="24" r="6" fill="#d4d4d8"/></svg>"##;

const EYE_OFF: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path d="M4 24c5-9 12-14 20-14s15 5 20 14c-5 9-12 14-20 14S9 33 4 24z" fill="none" stroke="#d4d4d8" stroke-width="3" stroke-linejoin="round"/><circle cx="24" cy="24" r="6" fill="#d4d4d8"/><path d="M8 40L40 8" stroke="#d4d4d8" stroke-width="3.2" stroke-linecap="round"/></svg>"##;

const DISCORD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><rect width="48" height="48" rx="11" fill="#5865F2"/><path fill="#fff" d="M14 17c3-2 6-3 8-3l1 2h2l1-2c2 0 5 1 8 3 3 5 4 10 4 15-2 2-5 3-7 4l-2-3c1 0 3-1 4-2l-1-1c-6 3-12 3-18 0l-1 1c1 1 3 2 4 2l-2 3c-2-1-5-2-7-4 0-5 1-10 4-15z"/><circle cx="19" cy="27" r="2.6" fill="#5865F2"/><circle cx="29" cy="27" r="2.6" fill="#5865F2"/></svg>"##;

const GOOGLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><path fill="#FFC107" d="M43.611,20.083H42V20H24v8h11.303c-1.649,4.657-6.08,8-11.303,8c-6.627,0-12-5.373-12-12c0-6.627,5.373-12,12-12c3.059,0,5.842,1.154,7.961,3.039l5.657-5.657C34.046,6.053,29.268,4,24,4C12.955,4,4,12.955,4,24c0,11.045,8.955,20,20,20c11.045,0,20-8.955,20-20C44,22.659,43.862,21.35,43.611,20.083z"/><path fill="#FF3D00" d="M6.306,14.691l6.571,4.819C14.655,15.108,18.961,12,24,12c3.059,0,5.842,1.154,7.961,3.039l5.657-5.657C34.046,6.053,29.268,4,24,4C16.318,4,9.656,8.337,6.306,14.691z"/><path fill="#4CAF50" d="M24,44c5.166,0,9.86-1.977,13.409-5.192l-6.19-5.238C29.211,35.091,26.715,36,24,36c-5.202,0-9.619-3.317-11.283-7.946l-6.522,5.025C9.505,39.556,16.227,44,24,44z"/><path fill="#1976D2" d="M43.611,20.083H42V20H24v8h11.303c-0.792,2.237-2.231,4.166-4.087,5.571c0.001-0.001,0.002-0.001,0.003-0.002l6.19,5.238C36.971,39.205,44,34,44,24C44,22.659,43.862,21.35,43.611,20.083z"/></svg>"##;

const MICROSOFT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 23 23"><path fill="#F35325" d="M1 1h10v10H1z"/><path fill="#81BC06" d="M12 1h10v10H12z"/><path fill="#05A6F0" d="M1 12h10v10H1z"/><path fill="#FFBA08" d="M12 12h10v10H12z"/></svg>"##;

const CLOUD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#5AC8FA"/><stop offset="1" stop-color="#1E7CF2"/></linearGradient></defs><path fill="url(#g)" d="M14 38h22a9 9 0 0 0 1.2-17.9A12 12 0 0 0 14.4 17.5A10.3 10.3 0 0 0 14 38z"/></svg>"##;

fn image(svg: &'static str) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.as_bytes().to_vec()))
}

static IMAGES: LazyLock<[Arc<Image>; 7]> = LazyLock::new(|| [image(GOOGLE), image(MICROSOFT), image(CLOUD), image(DISCORD), image(MAIL), image(EYE), image(EYE_OFF)]);

/// Icône d'un service, carrée, de `size` points.
pub fn brand_icon(brand: Brand, size: f32) -> impl IntoElement {
    let i = match brand {
        Brand::Google => 0,
        Brand::Microsoft => 1,
        Brand::ICloud => 2,
        Brand::Discord => 3,
        Brand::Mail => 4,
        Brand::Eye => 5,
        Brand::EyeOff => 6,
    };
    img(IMAGES[i].clone()).size(px(size)).flex_none()
}
