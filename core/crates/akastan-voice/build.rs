//! macOS : bibliothèques de compatibilité Swift pour le pont de ScreenCaptureKit (son du système). Le pont ne les
//! cherche que dans Xcode ; avec les seuls outils en ligne de commande, elles sont à côté de leur `swift`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let Ok(out) = std::process::Command::new("xcrun").args(["--find", "swift"]).output() else { return };
    if !out.status.success() {
        return;
    }
    let swift = std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if let Some(dir) = swift.parent().and_then(|bin| bin.parent()).map(|usr| usr.join("lib/swift/macosx"))
        && dir.join("libswiftCompatibility56.a").exists()
    {
        println!("cargo:rustc-link-search=native={}", dir.display());
    }
}
