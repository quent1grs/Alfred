//! Décor de l'écran de bienvenue : `assets/welcome-bg.webp` (ou `.png`) embarqué s'il existe, sinon le ciel
//! nocturne dessiné (voir `src/water.rs`). Déposer ou retirer le fichier suffit : la compilation suit.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(welcome_bg)");
    println!("cargo::rerun-if-changed=assets");
    let dir = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default()).join("assets");
    for (name, format) in [("welcome-bg.webp", "webp"), ("welcome-bg.png", "png")] {
        let path = dir.join(name);
        println!("cargo::rerun-if-changed={}", path.display());
        if path.is_file() {
            println!("cargo::rustc-cfg=welcome_bg");
            println!("cargo::rustc-env=WELCOME_BG={}", path.display());
            println!("cargo::rustc-env=WELCOME_BG_FORMAT={format}");
            return;
        }
    }
}
