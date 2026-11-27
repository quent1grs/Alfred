//! Interface native d'Akastan (GPUI) : HUD plein écran, demande de confirmation, réglages, barre de menu.
//!
//! Elle tourne sur le fil principal ; le moteur lui parle par canal ([`HudCommand`]) et elle lui répond de
//! même ([`HudEvent`]). Aucun serveur, aucun webview.

mod chart;
mod confirm_view;
mod hud_view;
mod native;
pub mod settings_view;
mod theme;
mod tray;

use akastan_core::hud::{HudCommand, HudEvent, Presence, demo_cards};
use akastan_core::secrets::Vault;
use gpui_kit::{
    ActivationPolicy, App, AppContext, AsyncApp, Bounds, Entity, QuitMode, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, point, px, size,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use confirm_view::ConfirmView;
use hud_view::HudView;

pub struct UiConfig {
    /// Ordres du moteur.
    pub commands: UnboundedReceiver<HudCommand>,
    /// Événements renvoyés au moteur.
    pub events: UnboundedSender<HudEvent>,
    pub settings_path: std::path::PathBuf,
    pub vault: Vault,
    pub home: bool,
    /// Joue la démonstration au lancement.
    pub demo: bool,
    /// Ouvre les réglages au lancement.
    pub open_settings: bool,
    /// Mémoire d'Alfred, remplie par le moteur quand la base est ouverte.
    pub notes: settings_view::NotesSlot,
}

struct Ui {
    /// Fenêtre du HUD (gardée pour la changer d'écran plus tard).
    _hud: WindowHandle<HudView>,
    hud_view: Entity<HudView>,
    confirm: Option<WindowHandle<ConfirmView>>,
    settings: Option<(gpui_kit::AnyWindowHandle, Entity<settings_view::SettingsWindow>)>,
    events: UnboundedSender<HudEvent>,
    settings_path: std::path::PathBuf,
    vault: Vault,
    notes: settings_view::NotesSlot,
}

fn overlay_options(bounds: Bounds<gpui_kit::Pixels>, display: Option<gpui_kit::DisplayId>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: display,
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    }
}

impl Ui {
    fn apply(&mut self, cmd: HudCommand, cx: &mut App) {
        match &cmd {
            HudCommand::OpenSettings => return self.open_settings(cx),
            HudCommand::OpenSettingsAt { page, focus } => {
                self.open_settings(cx);
                if let Some((_, view)) = &self.settings {
                    view.update(cx, |v, cx| {
                        v.goto(page, focus);
                        cx.notify();
                    });
                }
                return;
            }
            HudCommand::Confirm(c) => self.open_confirm(c.clone(), cx),
            HudCommand::ConfirmDone(id) => {
                if self.confirm.as_ref().is_some_and(|w| w.read(cx).is_ok_and(|v| &v.confirm.action_id == id)) {
                    self.close_confirm(cx);
                }
            }
            HudCommand::Clear => self.close_confirm(cx),
            _ => {}
        }
        self.hud_view.update(cx, |v, cx| {
            if v.state.apply(cmd) {
                cx.notify();
            }
        });
    }

    fn open_confirm(&mut self, c: akastan_core::hud::Confirm, cx: &mut App) {
        self.close_confirm(cx);
        let Some(display) = cx.primary_display() else { return };
        let b = display.bounds();
        let origin = b.origin + point((b.size.width - px(confirm_view::WIDTH)) / 2.0, px(260.0));
        let bounds = Bounds { origin, size: size(px(confirm_view::WIDTH), px(confirm_view::HEIGHT)) };
        let mut opts = overlay_options(bounds, Some(display.id()));
        opts.focus = true;
        let events = self.events.clone();
        if let Ok(w) = cx.open_window(opts, |window, cx| {
            native::make_floating(window);
            cx.new(|_| ConfirmView::new(c, events))
        }) {
            self.confirm = Some(w);
        }
    }

    fn close_confirm(&mut self, cx: &mut App) {
        if let Some(w) = self.confirm.take() {
            let _ = w.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn open_settings(&mut self, cx: &mut App) {
        if let Some((w, _)) = &self.settings
            && w.update(cx, |_, window, _| window.activate_window()).is_ok() {
                cx.activate(true);
                return;
            }
        let path = self.settings_path.clone();
        let vault = self.vault.clone();
        let events = self.events.clone();
        self.settings = settings_view::open(path, vault, events, self.notes.clone(), cx);
        cx.activate(true);
    }

    fn demo(&mut self, cx: &mut App) {
        self.apply(HudCommand::Clear, cx);
        self.apply(HudCommand::Presence(Presence::Speaking), cx);
        for c in demo_cards() {
            self.apply(HudCommand::Show(c), cx);
        }
        self.apply(
            HudCommand::Confirm(akastan_core::hud::Confirm {
                action_id: "demo".into(),
                text: "Archiver les 12 lettres d'information reçues cette semaine ?".into(),
            }),
            cx,
        );
    }
}

/// Lance l'interface ; ne rend la main qu'à la fermeture d'Akastan.
pub fn run(cfg: UiConfig) {
    let UiConfig { commands, events, settings_path, vault, home, demo, open_settings, notes } = cfg;
    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        gpui_kit::component::theme::Theme::change(gpui_kit::component::theme::ThemeMode::Dark, None, cx);
        cx.set_activation_policy(ActivationPolicy::Accessory); // barre de menu seulement, pas d'icône dans le Dock
        cx.set_quit_mode(QuitMode::Explicit);

        let Some(display) = cx.primary_display() else {
            eprintln!("akastan : aucun écran");
            cx.quit();
            return;
        };
        let hud_view = cx.new(|_| HudView::new());
        let view = hud_view.clone();
        let hud = cx
            .open_window(overlay_options(display.bounds(), Some(display.id())), move |window, _| {
                native::make_overlay(window);
                view
            })
            .expect("fenêtre du HUD");

        // la barre de menu et le raccourci passent par l'interface : elle garde pour elle ce qui la concerne
        let (ui_tx, mut ui_rx) = unbounded_channel::<HudEvent>();
        let tray = match tray::install(ui_tx.clone(), home) {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("akastan : barre de menu indisponible ({e})");
                None
            }
        };

        let ui = cx.new(|_| Ui { _hud: hud, hud_view, confirm: None, settings: None, events: ui_tx, settings_path, vault, notes });
        if demo {
            ui.update(cx, |ui, cx| ui.demo(cx));
        }
        if open_settings {
            ui.update(cx, |ui, cx| ui.open_settings(cx));
        }

        // ordres du moteur
        let ui_cmd = ui.clone();
        let mut commands = commands;
        cx.spawn(async move |cx: &mut AsyncApp| {
            while let Some(cmd) = commands.recv().await {
                cx.update(|cx| ui_cmd.update(cx, |ui, cx| ui.apply(cmd, cx)));
            }
        })
        .detach();

        // barre de menu, raccourci, clics du HUD
        let ui_ev = ui.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let _tray = tray; // vit autant que la boucle
            while let Some(ev) = ui_rx.recv().await {
                let forward = cx
                    .update(|cx| {
                        ui_ev.update(cx, |ui, cx| match &ev {
                            HudEvent::OpenSettings => {
                                ui.open_settings(cx);
                                false
                            }
                            HudEvent::Demo => {
                                ui.demo(cx);
                                false
                            }
                            HudEvent::Hush => {
                                ui.apply(HudCommand::Clear, cx);
                                true
                            }
                            HudEvent::Decide { action_id, .. } => {
                                ui.apply(HudCommand::ConfirmDone(action_id.clone()), cx);
                                true
                            }
                            HudEvent::Quit => {
                                cx.quit();
                                true
                            }
                            _ => true,
                        })
                    });
                if forward {
                    let _ = events.send(ev);
                }
            }
        })
        .detach();
    });
}
