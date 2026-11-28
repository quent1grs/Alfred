//! Capture de l'écran pour l'entrée d'Alfred : ses vagues déforment ce qu'il y a derrière elles (réfraction). Une
//! seule image, prise quand Alfred apparaît, sans les fenêtres d'Akastan ; elle reste en mémoire, ne quitte jamais
//! le Mac et est effacée dès la fin de l'animation. Sans la permission « Enregistrement de l'écran », rien n'est
//! capturé et les vagues passent sans déformer.

use std::sync::{Arc, Mutex};

use gpui_kit::RenderImage;

static SHOT: Mutex<Option<Arc<RenderImage>>> = Mutex::new(None);

/// La dernière capture, si elle est prête.
pub fn latest() -> Option<Arc<RenderImage>> {
    SHOT.lock().unwrap().clone()
}

/// Oublie la capture (fin de l'animation).
pub fn clear() {
    if SHOT.lock().unwrap().is_some() {
        *SHOT.lock().unwrap() = None;
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::sync::Arc;

    use block2::RcBlock;
    use objc2::AnyThread as _;
    use objc2::rc::Retained;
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

    /// BGRA prémultiplié (ce que GPUI attend), dessiné par CoreGraphics dans notre tampon.
    fn to_render(img: &CGImage) -> Option<gpui_kit::RenderImage> {
        let (w, h) = (CGImage::width(Some(img)), CGImage::height(Some(img)));
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return None;
        }
        let mut buf = vec![0u8; w * h * 4];
        // kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little
        const BGRA: u32 = 2 | (2 << 12);
        unsafe {
            let space = CGColorSpaceCreateDeviceRGB();
            let ctx = CGBitmapContextCreate(buf.as_mut_ptr().cast(), w, h, 8, w * 4, space, BGRA);
            CGColorSpaceRelease(space);
            if ctx.is_null() {
                return None;
            }
            CGContextDrawImage(ctx, Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, (img as *const CGImage).cast());
            CGContextRelease(ctx);
        }
        let raw = image::RgbaImage::from_raw(w as u32, h as u32, buf)?;
        Some(gpui_kit::RenderImage::new([image::Frame::new(raw)]))
    }

    pub fn start() {
        super::clear();
        if !CGPreflightScreenCaptureAccess() {
            // une seule demande : macOS ne la repose pas ; sans accord, l'entrée se fait sans déformation
            CGRequestScreenCaptureAccess();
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
                cfg.setWidth(display.width() as usize * 2);
                cfg.setHeight(display.height() as usize * 2);
                cfg.setShowsCursor(false);
                let done = RcBlock::new(|img: *mut CGImage, _err: *mut NSError| {
                    if let Some(img) = img.as_ref() {
                        if let Some(r) = to_render(img) {
                            *super::SHOT.lock().unwrap() = Some(Arc::new(r));
                        }
                    }
                });
                SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&filter, &cfg, Some(&done));
            }
        });
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    }
}

/// Prend la capture (en arrière-plan) ; elle est prête quelques dizaines de millisecondes plus tard.
pub fn start() {
    #[cfg(target_os = "macos")]
    mac::start();
}
