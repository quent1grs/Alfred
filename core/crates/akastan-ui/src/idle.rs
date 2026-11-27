//! Secondes depuis la dernière action de Monsieur sur cet appareil (clavier, souris, pavé tactile).
//! Sert à la présence : le HUD suit l'appareil utilisé ; aucun appareil actif = Monsieur est absent.
//! `None` : le système ne permet pas de le savoir (Wayland).

#[cfg(target_os = "macos")]
pub fn idle_secs() -> Option<u32> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }
    // kCGEventSourceStateCombinedSessionState = 0, kCGAnyInputEventType = ~0
    // SAFETY : fonction de CoreGraphics sans effet de bord.
    let s = unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) };
    (s.is_finite() && s >= 0.0).then_some(s as u32)
}

#[cfg(target_os = "windows")]
pub fn idle_secs() -> Option<u32> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY : structure initialisée avec sa taille.
    let ok = unsafe { GetLastInputInfo(&mut info) } != 0;
    ok.then(|| unsafe { GetTickCount() }.wrapping_sub(info.dwTime) / 1000)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn idle_secs() -> Option<u32> {
    use x11rb::connection::Connection;
    use x11rb::protocol::screensaver::ConnectionExt as _;
    if std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var_os("DISPLAY").is_none() {
        return None;
    }
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    let info = conn.screensaver_query_info(root).ok()?.reply().ok()?;
    Some(info.ms_since_user_input / 1000)
}

#[cfg(not(any(unix, target_os = "windows")))]
pub fn idle_secs() -> Option<u32> {
    None
}
