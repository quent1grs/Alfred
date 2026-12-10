//! Icône de barre de menu (macOS), de zone de notification (Windows) ou AppIndicator (Linux),
//! et raccourci global ⌥ Espace (appui bref : parler à Alfred ; maintenu : parler en appuyant, voir
//! [`akastan_voice::ptt`]). Les événements arrivent par rappel : aucun sondage.

use akastan_core::hud::HudEvent;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// À garder en vie tant que l'application tourne.
pub struct Tray {
    _icon: TrayIcon,
    _hotkeys: Option<GlobalHotKeyManager>,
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

thread_local! {
    /// Ligne « Alfred apprend de vous » du menu (fil principal seulement).
    static LEARNING: std::cell::RefCell<Option<MenuItem>> = const { std::cell::RefCell::new(None) };
    /// Menu, entrée « Administration… » et sa présence (masquée pour un membre).
    static ADMIN: std::cell::RefCell<Option<(Menu, MenuItem, bool)>> = const { std::cell::RefCell::new(None) };
}

/// Barre de chargement de la période d'apprentissage, dans le menu : « Alfred apprend de vous ▰▰▰▱▱▱▱▱▱▱ 30 % ».
pub fn learning_text(progress: f32, watching: bool) -> String {
    let p = progress.clamp(0.0, 1.0);
    if p >= 1.0 {
        return "Alfred vous connaît ✓".into();
    }
    let full = (p * 10.0).round() as usize;
    let bar: String = "▰".repeat(full) + &"▱".repeat(10 - full);
    format!("{} {bar} {} %", if watching { "Alfred apprend de vous" } else { "Apprentissage en pause" }, (p * 100.0).round() as u32)
}

/// Met à jour la barre de chargement (appelé sur le fil principal).
pub fn set_learning(progress: f32, watching: bool) {
    LEARNING.with(|l| {
        if let Some(i) = l.borrow().as_ref() {
            i.set_text(learning_text(progress, watching));
        }
    });
}

/// « Administration… » au menu seulement pour l'administrateur (le noyau refuse de toute façon un membre).
pub fn set_admin(admin: bool) {
    ADMIN.with(|a| {
        if let Some((menu, item, shown)) = a.borrow_mut().as_mut()
            && *shown != admin
        {
            // place : après « Réglages… » (apprentissage, séparateur, parler, effacer, séparateur, réglages)
            let ok = if admin { menu.insert(item, 6).is_ok() } else { menu.remove(item).is_ok() };
            if ok {
                *shown = admin;
            }
        }
    });
}

/// Présence : déduite de l'activité des appareils par le noyau (plus de case « À la maison »).
pub fn install(events: UnboundedSender<HudEvent>) -> Result<Tray, String> {
    let talk = MenuItem::with_id("talk", "Parler à Alfred\t⌥Espace", true, None);
    let hush = MenuItem::with_id("hush", "Effacer le HUD", true, None);
    let settings = MenuItem::with_id("settings", "Réglages…", true, None);
    let admin = MenuItem::with_id("admin", "Administration…", true, None);
    let demo = MenuItem::with_id("demo", "Démo du HUD", true, None);
    let quit = MenuItem::with_id("quit", "Quitter Akastan", true, None);
    let learn = MenuItem::with_id("learn", "Alfred apprend de vous…", false, None);
    LEARNING.with(|l| *l.borrow_mut() = Some(learn.clone()));

    let menu = Menu::new();
    menu.append_items(&[&learn, &PredefinedMenuItem::separator(), &talk, &hush, &PredefinedMenuItem::separator(), &settings, &admin, &demo, &PredefinedMenuItem::separator(), &quit])
        .map_err(|e| e.to_string())?;
    ADMIN.with(|a| *a.borrow_mut() = Some((menu.clone(), admin.clone(), true)));

    let tx = events.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let ev = match e.id.as_ref() {
            "talk" => HudEvent::Summon,
            "hush" => HudEvent::Hush,
            "settings" => HudEvent::OpenSettings,
            "admin" => HudEvent::OpenAdmin,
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
    // appui : la conversation s'ouvre (comme avant) ; maintenu : parler en appuyant, envoyé au relâchement
    let tx = events;
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| match e.state {
        HotKeyState::Pressed => {
            akastan_voice::ptt::press();
            let _ = tx.send(HudEvent::Summon);
        }
        HotKeyState::Released => akastan_voice::ptt::release(),
    }));

    Ok(Tray { _icon: icon, _hotkeys: hotkeys })
}

#[cfg(test)]
mod tests {
    #[test]
    fn loading_bar() {
        assert_eq!(super::learning_text(0.3, true), "Alfred apprend de vous ▰▰▰▱▱▱▱▱▱▱ 30 %");
        assert_eq!(super::learning_text(1.0, true), "Alfred vous connaît ✓");
    }
}
