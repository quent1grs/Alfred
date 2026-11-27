//! Icône de barre de menu (macOS), de zone de notification (Windows) ou AppIndicator (Linux),
//! et raccourci global ⌥ Espace. Les événements arrivent par rappel : aucun sondage.

use akastan_core::hud::HudEvent;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// À garder en vie tant que l'application tourne.
pub struct Tray {
    _icon: TrayIcon,
    _hotkeys: Option<GlobalHotKeyManager>,
    _home: CheckMenuItem,
}

/// Icône 36×36 dessinée à la volée : un anneau fin et un point (modèle monochrome sur macOS).
fn icon() -> Icon {
    const N: usize = 36;
    let mut px = vec![0u8; N * N * 4];
    let c = (N as f32 - 1.0) / 2.0;
    for y in 0..N {
        for x in 0..N {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let ring = (1.6 - (d - 14.0).abs()).clamp(0.0, 1.0);
            let dot = (4.6 - d).clamp(0.0, 1.0);
            let a = ring.max(dot);
            let i = (y * N + x) * 4;
            px[i + 3] = (a * 255.0) as u8;
        }
    }
    Icon::from_rgba(px, N as u32, N as u32).expect("icône")
}

pub fn install(events: UnboundedSender<HudEvent>, home: bool) -> Result<Tray, String> {
    let talk = MenuItem::with_id("talk", "Parler à Alfred\t⌥Espace", true, None);
    let hush = MenuItem::with_id("hush", "Effacer le HUD", true, None);
    let home_item = CheckMenuItem::with_id("home", "À la maison", true, home, None);
    let settings = MenuItem::with_id("settings", "Réglages…", true, None);
    let demo = MenuItem::with_id("demo", "Démo du HUD", true, None);
    let quit = MenuItem::with_id("quit", "Quitter Akastan", true, None);
    let menu = Menu::new();
    menu.append_items(&[&talk, &hush, &PredefinedMenuItem::separator(), &home_item, &PredefinedMenuItem::separator(), &settings, &demo, &PredefinedMenuItem::separator(), &quit])
        .map_err(|e| e.to_string())?;

    let tx = events.clone();
    // l'élément de menu n'est pas partageable entre fils : on suit l'état coché nous-mêmes
    let home_state = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(home));
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let ev = match e.id.as_ref() {
            "talk" => HudEvent::Summon,
            "hush" => HudEvent::Hush,
            "home" => HudEvent::SetHome(!home_state.fetch_xor(true, std::sync::atomic::Ordering::Relaxed)),
            "settings" => HudEvent::OpenSettings,
            "demo" => HudEvent::Demo,
            "quit" => HudEvent::Quit,
            _ => return,
        };
        let _ = tx.send(ev);
    }));

    let icon = TrayIconBuilder::new()
        .with_icon(icon())
        .with_icon_as_template(true)
        .with_tooltip("Akastan — Alfred")
        .with_menu(Box::new(menu))
        .build()
        .map_err(|e| e.to_string())?;

    // ⌥ Espace : facultatif (un autre logiciel peut déjà l'utiliser)
    let hotkeys = GlobalHotKeyManager::new().ok().and_then(|m| {
        m.register(HotKey::new(Some(Modifiers::ALT), Code::Space)).ok()?;
        Some(m)
    });
    let tx = events;
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        if e.state == HotKeyState::Pressed {
            let _ = tx.send(HudEvent::Summon);
        }
    }));

    Ok(Tray { _icon: icon, _hotkeys: hotkeys, _home: home_item })
}
