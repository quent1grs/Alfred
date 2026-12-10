//! Réglages natifs des fenêtres du HUD que GPUI n'expose pas : clics qui traversent, présence sur tous les
//! bureaux, au-dessus des apps en plein écran. Aucun sondage : c'est le système qui laisse passer les clics.

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Fenêtre d'affichage pure : transparente aux clics, visible sur tous les bureaux, hors de ⌘Tab.
pub fn make_overlay(window: &Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    apply(window, handle.as_raw(), true);
}

/// Force l'apparence de la fenêtre (`Some(true)` : sombre, `Some(false)` : claire, `None` : celle du système). Le
/// flou natif (`NSVisualEffectView`) la suit : sans cela, une fenêtre forcée en sombre garderait un flou clair.
#[cfg(target_os = "macos")]
pub fn set_appearance(window: &Window, dark: Option<bool>) {
    use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSView};
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    // SAFETY : fenêtre GPUI vivante, fil principal ; les noms d'apparence sont des constantes d'AppKit.
    let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
    let Some(win) = view.window() else { return };
    let appearance = dark.and_then(|d| NSAppearance::appearanceNamed(unsafe { if d { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } }));
    win.setAppearance(appearance.as_deref());
}

#[cfg(not(target_os = "macos"))]
pub fn set_appearance(_: &Window, _: Option<bool>) {}

/// Le HUD ne capte la souris que lorsqu'elle survole une carte (`rects`, en coordonnées de la fenêtre) ou pendant
/// un glissé (`hold`) ; partout ailleurs les clics vont aux apps dessous. Appelé ~20 fois par seconde, sans
/// permission : la position de la souris est publique pour toute app.
#[cfg(target_os = "macos")]
pub fn track(window: &Window, rects: &[gpui_kit::Bounds<gpui_kit::Pixels>], hold: bool) {
    use objc2_app_kit::{NSEvent, NSView};
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    // SAFETY : fenêtre GPUI vivante, fil principal.
    let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
    let Some(win) = view.window() else { return };
    let m = NSEvent::mouseLocation();
    let f = win.frame();
    let p = gpui_kit::point(gpui_kit::px((m.x - f.origin.x) as f32), gpui_kit::px((f.size.height - (m.y - f.origin.y)) as f32));
    let inside = hold || rects.iter().any(|b| b.contains(&p));
    if std::env::var_os("AKASTAN_DEBUG_HUD").is_some() {
        eprintln!("hud : souris {p:?} brute ({}, {}) cadre ({}, {}, {}, {}) cartes {:?} dedans {inside} ignore {}", m.x, m.y, f.origin.x, f.origin.y, f.size.width, f.size.height, rects.iter().map(|b| (f32::from(b.origin.x) as i32, f32::from(b.origin.y) as i32, f32::from(b.size.width) as i32, f32::from(b.size.height) as i32)).collect::<Vec<_>>(), win.ignoresMouseEvents());
    }
    if win.ignoresMouseEvents() == inside {
        win.setIgnoresMouseEvents(!inside);
    }
}

#[cfg(not(target_os = "macos"))]
pub fn track(_: &Window, _: &[gpui_kit::Bounds<gpui_kit::Pixels>], _: bool) {}

#[cfg(target_os = "macos")]
fn apply(_: &Window, raw: RawWindowHandle, click_through: bool) {
    use objc2_app_kit::{NSStatusWindowLevel, NSView, NSWindowCollectionBehavior, NSWindowStyleMask};
    let RawWindowHandle::AppKit(h) = raw else { return };
    // SAFETY : la vue appartient à la fenêtre GPUI vivante ; appelé sur le fil principal (rendu GPUI).
    let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
    let Some(win) = view.window() else { return };
    win.setIgnoresMouseEvents(click_through);
    // sans barre de titre : GPUI crée ses fenêtres « titrées » (barre transparente), et sur macOS 26 cette barre
    // dessine un bandeau flouté de ~30 px qui masquait la barre de titre des fenêtres des autres apps sous le HUD
    // (même cadre qu'avant : sans barre de titre, macOS ne la cantonne plus sous la barre des menus)
    let mut frame = win.frame();
    // le HUD (plein écran) : sous la barre des menus, comme lorsqu'il avait une barre de titre
    if click_through && let Some(screen) = win.screen() {
        let (full, visible) = (screen.frame(), screen.visibleFrame());
        let top = visible.origin.y + visible.size.height;
        frame.origin.y = full.origin.y;
        frame.size.height = top - full.origin.y;
    }
    let keep = win.styleMask() & (NSWindowStyleMask::Resizable | NSWindowStyleMask::NonactivatingPanel);
    // style et cadre au tour suivant de la boucle principale, hors de l'emprunt de l'app GPUI : macOS signale le
    // redimensionnement sur-le-champ, et GPUI, encore en train d'ouvrir la fenêtre, le rejetait (« RefCell already
    // borrowed ») ; la fenêtre gardait alors un cadre périmé
    let target = win.clone();
    let block = block2::RcBlock::new(move || {
        target.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::FullSizeContentView | keep);
        target.setFrame_display(frame, true);
    });
    // SAFETY : la file principale exécute le bloc sur le fil principal, seul fil où l'on touche à la fenêtre
    unsafe { objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    win.setHasShadow(false);
    win.setLevel(NSStatusWindowLevel + 1);
    win.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
}

#[cfg(target_os = "windows")]
fn apply(_: &Window, raw: RawWindowHandle, click_through: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowLongPtrW,
        SetWindowPos, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    };
    let RawWindowHandle::Win32(h) = raw else { return };
    let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    // SAFETY : fenêtre GPUI vivante, fil de l'interface.
    unsafe {
        let mut style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        if click_through {
            style |= WS_EX_LAYERED | WS_EX_TRANSPARENT;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style as isize);
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Linux : région d'entrée vide → les clics traversent la fenêtre. X11 : extension SHAPE ; Wayland :
/// `wl_surface.set_input_region` avec une région vide, sur la connexion de GPUI (file d'événements à part).
#[cfg(all(unix, not(target_os = "macos")))]
fn apply(window: &Window, raw: RawWindowHandle, click_through: bool) {
    if !click_through {
        return;
    }
    match raw {
        RawWindowHandle::Xlib(h) => x11(h.window as u32),
        RawWindowHandle::Xcb(h) => x11(h.window.get()),
        RawWindowHandle::Wayland(h) => {
            use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
            let Ok(d) = HasDisplayHandle::display_handle(window) else { return };
            let RawDisplayHandle::Wayland(d) = d.as_raw() else { return };
            if let Err(e) = wayland::clear_input_region(d.display.as_ptr(), h.surface.as_ptr()) {
                eprintln!("akastan : clics traversants indisponibles sous Wayland ({e})");
            }
        }
        _ => {}
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn x11(window: u32) {
    use x11rb::connection::Connection;
    use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
    use x11rb::protocol::xproto::ClipOrdering;
    let Ok((conn, _)) = x11rb::connect(None) else { return };
    let _ = conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, window, 0, 0, &[]);
    let _ = conn.flush();
}

#[cfg(all(unix, not(target_os = "macos")))]
mod wayland {
    use std::ffi::c_void;

    use wayland_backend::client::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry::WlRegistry, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

    struct State;

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<WlCompositor, ()> for State {
        fn event(_: &mut Self, _: &WlCompositor, _: <WlCompositor as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<WlRegion, ()> for State {
        fn event(_: &mut Self, _: &WlRegion, _: <WlRegion as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    /// Région d'entrée vide sur la surface du HUD.
    pub fn clear_input_region(display: *mut c_void, surface: *mut c_void) -> Result<(), String> {
        // SAFETY : `display` et `surface` viennent de GPUI (fenêtre vivante, même processus) ; on ne les détruit pas.
        let conn = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.cast()) }.map_err(|e| e.to_string())?;
        let surface = WlSurface::from_id(&conn, id).map_err(|e| e.to_string())?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let compositor: WlCompositor = globals.bind(&queue.handle(), 1..=4, ()).map_err(|e| e.to_string())?;
        let region = compositor.create_region(&queue.handle(), ());
        surface.set_input_region(Some(&region));
        surface.commit();
        region.destroy();
        queue.roundtrip(&mut State).map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", unix)))]
fn apply(_: &Window, _raw: RawWindowHandle, _click_through: bool) {}
