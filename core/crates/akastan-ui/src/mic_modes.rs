//! Panneau « Modes du micro » de macOS (Centre de contrôle), où se trouve « Isolation de la voix ». Une app ne
//! peut pas activer ce mode elle-même : elle peut seulement ouvrir ce panneau (phase 6.1). Proposé quand le mode
//! open space s'active.

/// Ouvre le panneau sur le fil principal (appelable de n'importe quel fil). Sans effet hors macOS.
pub fn show() {
    #[cfg(target_os = "macos")]
    mac::show();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}

    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    }

    /// AVCaptureSystemUserInterfaceMicrophoneModes (macOS 12+).
    const MICROPHONE_MODES: isize = 2;

    extern "C" fn on_main(_: *mut c_void) {
        let Some(cls) = objc2::runtime::AnyClass::get(c"AVCaptureDevice") else { return };
        let sel = objc2::sel!(showSystemUserInterface:);
        if !cls.responds_to(sel) {
            return; // macOS trop ancien
        }
        // SAFETY : méthode de classe documentée, un entier en argument, rien en retour ; fil principal.
        unsafe {
            let _: () = objc2::msg_send![cls, showSystemUserInterface: MICROPHONE_MODES];
        }
    }

    pub fn show() {
        // SAFETY : file principale du système, fonction statique sans contexte.
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, std::ptr::null_mut(), on_main) };
    }
}
