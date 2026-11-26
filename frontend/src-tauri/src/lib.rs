use std::time::{Duration, Instant, SystemTime};

use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// Ramène la fenêtre au premier plan (appelé par l'UI quand le backend envoie "wake").
/// Le passage temporaire en always-on-top contourne la protection anti-vol-de-focus de macOS/Windows.
#[tauri::command]
fn bring_to_front(app: AppHandle) -> Result<(), String> {
    focus_main(&app).map_err(|e| e.to_string())
}

fn focus_main(app: &AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("main") {
        w.unminimize()?;
        w.show()?;
        w.set_always_on_top(true)?;
        w.set_focus()?;
        let w2 = w.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            let _ = w2.set_always_on_top(false);
        });
    }
    Ok(())
}

/// HUD : fenêtre transparente plein écran, au-dessus de tout, sur tous les bureaux, traversée par les clics.
fn create_hud(app: &AppHandle) -> tauri::Result<()> {
    let monitor = app.primary_monitor()?;
    let (size, scale) = match &monitor {
        Some(m) => (*m.size(), m.scale_factor()),
        None => (tauri::PhysicalSize::new(1440, 900), 1.0),
    };
    // jeton d'API transmis dans le fragment (#) : jamais envoyé au serveur web, lu puis effacé par la page
    let url = match std::env::var("AKASTAN_HUD_TOKEN") {
        Ok(t) if !t.is_empty() => format!("hud/#t={t}"),
        _ => "hud/".to_string(),
    };
    let hud = WebviewWindowBuilder::new(app, "hud", WebviewUrl::App(url.into()))
        .title("Alfred")
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .position(0.0, 0.0)
        .inner_size(size.width as f64 / scale, size.height as f64 / scale)
        .build()?;
    hud.set_ignore_cursor_events(true)?;
    Ok(())
}

/// Icône de la barre de menu : seule porte d'entrée vers les réglages (pas d'icône dans le Dock).
fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let home = CheckMenuItem::with_id(app, "home", "À la maison", true, false, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Réglages d'Alfred…", true, None::<&str>)?;
    let hud = MenuItem::with_id(app, "hud_clear", "Effacer le HUD", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quitter Akastan", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let sep0 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&home, &sep0, &settings, &hud, &sep, &quit])?;
    app.manage(PresenceItem(home.clone()));
    let mut tray = TrayIconBuilder::with_id("akastan").menu(&menu).tooltip("Alfred");
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone()).icon_as_template(true);
    }
    tray.on_menu_event(|app, event| match event.id.as_ref() {
        "settings" => { let _ = focus_main(app); }
        "home" => {
            // la case a déjà basculé : on transmet son nouvel état à Akastan (via le HUD connecté)
            let checked = app.state::<PresenceItem>().0.is_checked().unwrap_or(false);
            let _ = app.emit_to("hud", "presence-toggle", checked);
        }
        "hud_clear" => { let _ = app.emit_to("hud", "hud-clear", ()); }
        "quit" => app.exit(0),
        _ => {}
    })
    .build(app)?;
    Ok(())
}

/// Case « À la maison » de la barre de menu, mise à jour quand la présence change ailleurs.
struct PresenceItem(CheckMenuItem<tauri::Wry>);

#[tauri::command]
fn set_presence_check(app: AppHandle, home: bool) {
    let _ = app.state::<PresenceItem>().0.set_checked(home);
}

/// Zones cliquables du HUD (panneaux, pastille, confirmation), en pixels CSS, envoyées par la page.
#[derive(serde::Deserialize, Clone, Copy)]
struct Region { x: f64, y: f64, w: f64, h: f64 }

static HUD_REGIONS: std::sync::Mutex<Vec<Region>> = std::sync::Mutex::new(Vec::new());

#[tauri::command]
fn set_hud_regions(regions: Vec<Region>) {
    if let Ok(mut r) = HUD_REGIONS.lock() {
        *r = regions;
    }
}

/// Les clics traversent le HUD, sauf quand la souris survole un de ses éléments.
fn watch_hud_cursor(app: AppHandle) {
    std::thread::spawn(move || {
        let mut interactive = false;
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let Some(hud) = app.get_webview_window("hud") else { continue };
            let (Ok(cursor), Ok(origin), Ok(scale)) = (app.cursor_position(), hud.outer_position(), hud.scale_factor())
            else { continue };
            let (cx, cy) = ((cursor.x - origin.x as f64) / scale, (cursor.y - origin.y as f64) / scale);
            let over = HUD_REGIONS.lock().map(|r| r.iter().any(|g| cx >= g.x && cx <= g.x + g.w && cy >= g.y && cy <= g.y + g.h))
                .unwrap_or(false);
            if over != interactive {
                interactive = over;
                let _ = hud.set_ignore_cursor_events(!over);
            }
        }
    });
}

/// Détection de sortie de veille : si l'horloge murale avance bien plus que l'horloge monotone,
/// la machine dormait -> on émet "system-resumed" (le front déclenche alors le briefing du jour).
fn watch_resume(app: AppHandle) {
    std::thread::spawn(move || {
        let tick = Duration::from_secs(20);
        let mut wall = SystemTime::now();
        let mut mono = Instant::now();
        loop {
            std::thread::sleep(tick);
            let wall_elapsed = SystemTime::now().duration_since(wall).unwrap_or_default();
            let mono_elapsed = mono.elapsed();
            if wall_elapsed > mono_elapsed + Duration::from_secs(60) {
                let _ = app.emit("system-resumed", ());
            }
            wall = SystemTime::now();
            mono = Instant::now();
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Une seule instance : relancer l'app ramène simplement la fenêtre existante.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            let _ = focus_main(app);
        }))
        // ⌥ Espace, partout sur le Mac : parler à Alfred (ou l'arrêter)
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_shortcuts(["alt+space"])
                .expect("raccourci ⌥ Espace")
                .with_handler(|app, _shortcut, event| {
                    if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        let _ = app.emit_to("hud", "hud-listen", ());
                    }
                })
                .build(),
        )
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(|app| {
            // Uniquement en build release : en dev, on n'inscrit pas le binaire de debug au login.
            #[cfg(all(desktop, not(debug_assertions)))]
            {
                use tauri_plugin_autostart::ManagerExt;
                let _ = app.autolaunch().enable(); // lancement à l'ouverture de session
            }
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory); // pas d'icône dans le Dock
            create_tray(app.handle())?;
            watch_resume(app.handle().clone());
            if let Err(e) = create_hud(app.handle()) {
                eprintln!("HUD indisponible : {e}");
            }
            watch_hud_cursor(app.handle().clone());
            Ok(())
        })
        // fermer la fenêtre des réglages la cache : Akastan reste dans la barre de menu
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![bring_to_front, set_hud_regions, set_presence_check])
        .run(tauri::generate_context!())
        .expect("erreur au lancement d'Akastan");
}
