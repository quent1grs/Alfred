//! Luminosité réelle de l'écran derrière le HUD : quand Alfred apparaît, à chaque application activée et à chaque
//! changement de bureau (notifications de `NSWorkspace`, sans relevé périodique), une capture minuscule (48 × 16 pixels) de la zone haute et centrale de l'écran, sans les fenêtres
//! d'Akastan, donne la luminance moyenne. Sous 0,5 (terminal, app sombre), le HUD passe en sombre ; sinon en clair.
//! La capture reste en mémoire le temps du calcul et ne quitte jamais le Mac. Sans la permission « Enregistrement de
//! l'écran », rien n'est capturé et le HUD suit l'apparence du système.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Dernière luminance mesurée (bits d'un f32) ; `u32::MAX` : inconnue.
static LUMA: AtomicU32 = AtomicU32::new(u32::MAX);
/// Alfred est à l'écran : hors de là, aucune capture.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Réveille le fondu du thème (une nouvelle mesure, ou l'apparence du système qui change) ; rien ne tourne entre deux.
static CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Luminance moyenne mesurée derrière le HUD (0 noir à 1 blanc), si une mesure existe.
pub fn luma() -> Option<f32> {
    let v = LUMA.load(Ordering::Relaxed);
    (v != u32::MAX).then(|| f32::from_bits(v))
}

/// Attend le prochain changement susceptible de faire basculer le thème.
pub async fn changed() {
    CHANGED.notified().await;
}

/// Signale un changement (apparence du système, par exemple).
pub fn kick() {
    CHANGED.notify_one();
}

fn store(l: f32) {
    LUMA.store(l.to_bits(), Ordering::Relaxed);
    kick();
}

/// Alfred apparaît (`true` : mesure immédiate) ou s'en va.
pub fn set_active(active: bool) {
    if ACTIVE.swap(active, Ordering::Relaxed) != active && active {
        mac::probe();
    }
}

/// S'abonne une fois pour toutes aux notifications du système : application activée et changement de bureau
/// (Spaces). Chacune déclenche une mesure immédiate, si Alfred est à l'écran. À appeler sur le fil principal.
pub fn watch() {
    mac::watch();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    use block2::RcBlock;
    use objc2::AnyThread as _;
    use objc2::rc::Retained;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{CGImage, CGMainDisplayID, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
    use objc2_foundation::{NSArray, NSError};
    use objc2_screen_capture_kit::{SCContentFilter, SCRunningApplication, SCScreenshotManager, SCShareableContent, SCStreamConfiguration};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGBitmapContextCreate(data: *mut c_void, width: usize, height: usize, bpc: usize, bpr: usize, space: *mut c_void, info: u32) -> *mut c_void;
        fn CGContextDrawImage(c: *mut c_void, rect: Rect, image: *const c_void);
        fn CGContextRelease(c: *mut c_void);
    }

    pub fn watch() {
        use objc2_app_kit::{NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceDidActivateApplicationNotification};
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let on_app = RcBlock::new(|_| {
            if super::ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
                probe();
            }
        });
        // changement de bureau : mesure tout de suite, puis une seconde fois une fois l'animation de macOS posée
        let on_space = RcBlock::new(|_| {
            if super::ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
                probe();
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    probe();
                });
            }
        });
        unsafe {
            // les observateurs vivent aussi longtemps que l'application
            std::mem::forget(center.addObserverForName_object_queue_usingBlock(Some(NSWorkspaceDidActivateApplicationNotification), None, None, &on_app));
            std::mem::forget(center.addObserverForName_object_queue_usingBlock(Some(NSWorkspaceActiveSpaceDidChangeNotification), None, None, &on_space));
        }
    }

    /// Luminance moyenne (Rec. 709) d'une image, redessinée en RGBA 8 bits.
    fn mean_luma(img: &CGImage) -> Option<f32> {
        let (w, h) = (CGImage::width(Some(img)), CGImage::height(Some(img)));
        if w == 0 || h == 0 || w > 512 || h > 512 {
            return None;
        }
        let mut buf = vec![0u8; w * h * 4];
        // kCGImageAlphaPremultipliedLast, ordre R G B A
        const RGBA: u32 = 1;
        unsafe {
            let space = CGColorSpaceCreateDeviceRGB();
            let ctx = CGBitmapContextCreate(buf.as_mut_ptr().cast(), w, h, 8, w * 4, space, RGBA);
            CGColorSpaceRelease(space);
            if ctx.is_null() {
                return None;
            }
            CGContextDrawImage(ctx, Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, (img as *const CGImage).cast());
            CGContextRelease(ctx);
        }
        let sum: f32 = buf.as_chunks::<4>().0.iter().map(|p| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0).sum();
        Some(sum / (w * h) as f32)
    }

    pub fn probe() {
        if !CGPreflightScreenCaptureAccess() {
            // une seule demande : macOS ne la repose pas ; sans accord, le HUD suit l'apparence du système
            static ASKED: std::sync::Once = std::sync::Once::new();
            ASKED.call_once(|| {
                CGRequestScreenCaptureAccess();
            });
            return;
        }
        let handler = RcBlock::new(|content: *mut SCShareableContent, _err: *mut NSError| {
            let Some(content) = (unsafe { content.as_ref() }) else { return };
            unsafe {
                let main = CGMainDisplayID();
                let Some(display) = content.displays().iter().find(|d| d.displayID() == main) else { return };
                let me = std::process::id() as i32;
                let mine: Vec<Retained<SCRunningApplication>> = content.applications().iter().filter(|a| a.processID() == me).collect();
                let mine = NSArray::from_retained_slice(&mine);
                let filter = SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(SCContentFilter::alloc(), &display, &mine, &NSArray::new());
                let cfg = SCStreamConfiguration::new();
                // zone haute et centrale (là où flottent l'onde et les cartes du haut), réduite à 48 × 16
                let (dw, dh) = (display.width() as f64, display.height() as f64);
                cfg.setSourceRect(CGRect { origin: CGPoint { x: dw * 0.15, y: 0.0 }, size: CGSize { width: dw * 0.7, height: dh * 0.4 } });
                cfg.setWidth(48);
                cfg.setHeight(16);
                cfg.setShowsCursor(false);
                let done = RcBlock::new(|img: *mut CGImage, _err: *mut NSError| {
                    if let Some(l) = img.as_ref().and_then(mean_luma) {
                        super::store(l);
                    }
                });
                SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&filter, &cfg, Some(&done));
            }
        });
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    pub fn watch() {}
    pub fn probe() {}
}
