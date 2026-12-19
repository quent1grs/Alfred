//! Interface native d'Akastan sur l'appareil (GPUI) : HUD plein écran, demande de confirmation, réglages,
//! assistant de démarrage, barre de menu.
//!
//! Elle tourne sur le fil principal ; le client lui transmet les ordres du noyau ([`HudCommand`]) et relaie ses
//! événements ([`HudEvent`]). Les réglages passent par le noyau ([`Remote`]). Aucun serveur local, aucun webview.

pub mod autostart;
mod backdrop;
mod cards;
mod drop_intro;
mod chart;
mod confirm_view;
mod hud_view;
pub mod layout;
pub mod idle;
mod native;
mod onboarding;
pub mod settings;
mod surface_view;
pub mod tiles;
mod theme;
mod fx;
pub mod design;
pub mod gallery;
pub mod services;
mod live;
pub mod voice_calib;
pub mod mic_modes;
pub(crate) mod enroll;
mod ambience;
mod companion;
mod step_wave;
pub mod welcome;
mod tray;

use akastan_core::hud::{HudCommand, HudEvent, Presence, demo_cards, demo_surfaces};
use akastan_link::Remote;
use akastan_link::proto::ProfileChoice;
use gpui_kit::{
    ActivationPolicy, App, AppContext, AsyncApp, Bounds, Entity, QuitMode, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};

use confirm_view::ConfirmView;
use hud_view::HudView;
pub use settings::LocalChecks;

/// État de la liaison avec le noyau, tenu par le client.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinkState {
    /// Cet appareil appartient à un noyau.
    pub paired: bool,
    pub connected: bool,
    pub nickname: String,
    /// Assistant de démarrage terminé pour ce profil.
    pub onboarded: bool,
    /// Dernier refus ou erreur de liaison.
    pub problem: String,
    /// Compte Akastan connecté sur cet appareil.
    pub account: Option<akastan_link::proto::AccountInfo>,
    /// Le noyau a des comptes : sans compte connecté (et actif), rien d'autre ne marche.
    pub accounts_required: bool,
    /// Domaine du serveur dont le DNS annonce une autre empreinte que celle épinglée (vide : rien à signaler).
    /// La liaison est bloquée jusqu'à ce que Monsieur accepte la nouvelle empreinte.
    pub identity_alert: String,
}

/// Il faut passer par l'écran du compte : empreinte du serveur à accepter, ou comptes exigés sans compte actif ici.
fn needs_sign_in(s: &LinkState) -> bool {
    !s.identity_alert.is_empty() || (s.connected && s.accounts_required && !s.account.as_ref().is_some_and(|a| a.status == "actif"))
}

/// Demande d'appairage venue de l'assistant.
pub struct PairRequest {
    pub core: String,
    pub code: String,
    pub profile: ProfileChoice,
    /// Serveur dont l'empreinte a changé : accepter la nouvelle (réinstallation légitime), sur confirmation.
    pub trust_new: bool,
    pub reply: oneshot::Sender<Result<String, String>>,
}

pub struct UiConfig {
    /// Ordres du noyau (via le client).
    pub commands: UnboundedReceiver<HudCommand>,
    /// Événements à relayer au noyau.
    pub events: UnboundedSender<HudEvent>,
    pub remote: Remote,
    pub state: watch::Receiver<LinkState>,
    pub pair: UnboundedSender<PairRequest>,
    pub local: LocalChecks,
    /// Joue la démonstration au lancement.
    pub demo: bool,
    /// Ouvre les réglages au lancement.
    pub open_settings: bool,
}

struct Ui {
    /// Fenêtre du HUD (gardée pour la changer d'écran plus tard).
    _hud: WindowHandle<HudView>,
    hud_view: Entity<HudView>,
    /// Demande de confirmation, dessinée dans le HUD en haut à gauche (plus de fenêtre à part).
    confirm: Option<Entity<ConfirmView>>,
    /// Confirmations en attente derrière celle affichée : une seule visible, pour qu'un « oui » ne vise qu'elle.
    confirm_queue: std::collections::VecDeque<akastan_core::hud::Confirm>,
    /// Surfaces cliquables d'Alfred : une fenêtre flottante chacune (le HUD laisse passer les clics).
    settings: Option<(gpui_kit::AnyWindowHandle, Entity<settings::SettingsWindow>)>,
    wizard: Option<gpui_kit::AnyWindowHandle>,
    events: UnboundedSender<HudEvent>,
    /// Le HUD avait des cartes au dernier passage (souris suivie).
    tracking: bool,
    remote: Remote,
    state: watch::Receiver<LinkState>,
    pair: UnboundedSender<PairRequest>,
    local: LocalChecks,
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

/// Aperçu d'un fichier sur cet appareil, en lecture seule : Quick Look sur Mac. Seulement un fichier existant du
/// dossier personnel (le noyau l'a déjà vérifié ; on revérifie ici, côté appareil).
fn preview(path: &str) {
    let ok = directories::BaseDirs::new().is_some_and(|d| std::path::Path::new(path).canonicalize().is_ok_and(|p| p.starts_with(d.home_dir()) && p.exists()));
    if !ok {
        eprintln!("akastan : aperçu refusé ({path})");
        return;
    }
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("/usr/bin/qlmanage").arg("-p").arg(path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
    #[cfg(not(target_os = "macos"))]
    let r: std::io::Result<std::process::Child> = Err(std::io::Error::other("aperçu : sur Mac seulement pour l'instant"));
    if let Err(e) = r {
        eprintln!("akastan : aperçu impossible ({e})");
    }
}

/// Thème visé : clair (1) si l'écran derrière le HUD est clair, sombre (0) sinon ; l'apparence du système à défaut.
fn backdrop_target() -> f32 {
    let light = match backdrop::luma() {
        Some(l) => l >= 0.5,
        None => theme::system_light(),
    };
    if light { 1.0 } else { 0.0 }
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
            HudCommand::Preview { path } => return preview(path),
            HudCommand::Connect { provider, purpose } => {
                let (events, p) = (self.events.clone(), provider.clone());
                live::connect_for_voice(self.remote.clone(), provider.clone(), purpose.clone(), move |ok, error| {
                    let _ = events.send(HudEvent::ConnectEnded { provider: p, ok, error });
                });
                return;
            }
            HudCommand::Learning { progress, watching } => return tray::set_learning(*progress, *watching),
            HudCommand::System(c) => {
                // revérifié et exécuté hors du fil de l'interface (Raccourcis met un instant à répondre)
                let c = c.clone();
                std::thread::spawn(move || {
                    // le genre de geste seulement (jamais le destinataire ni le texte)
                    let kind = match &c {
                        akastan_core::system::SystemCommand::Message { sms: true, .. } => "SMS",
                        akastan_core::system::SystemCommand::Message { .. } => "iMessage",
                        _ => "geste",
                    };
                    match akastan_core::system::execute(&c) {
                        Ok(_) => eprintln!("akastan : {kind} parti"),
                        Err(e) => eprintln!("akastan : {kind} refusé ({e})"),
                    }
                });
                return;
            }
            HudCommand::ConfirmDone(id) => {
                self.confirm_queue.retain(|c| &c.action_id != id);
                if self.confirm.as_ref().is_some_and(|w| &w.read(cx).confirm.action_id == id) {
                    self.close_confirm(cx);
                }
            }
            HudCommand::Clear => {
                self.confirm_queue.clear();
                self.close_confirm(cx);
            }
            HudCommand::SettingsChanged => {
                if let Some((_, view)) = &self.settings {
                    view.update(cx, |v, cx| {
                        v.reload();
                        cx.notify();
                    });
                }
                return;
            }
            _ => {}
        }
        // Alfred déplace une carte : sa position l'emporte sur celle où Monsieur l'avait posée
        if let HudCommand::Ui(akastan_core::ui::UiMessage::Place { surface_id, .. }) = &cmd {
            let id = surface_id.clone();
            self.hud_view.update(cx, |v, _| {
                v.moved.remove(&id);
            });
        }
        self.hud_view.update(cx, |v, cx| {
            let was_idle = v.state.presence == Presence::Idle;
            // ordres qui peuvent retirer des cartes : celles qui partent sortent en glissant
            let removes = matches!(cmd, HudCommand::Remove(_) | HudCommand::Show(_) | HudCommand::Clear | HudCommand::ClearTransient | HudCommand::Ui(akastan_core::ui::UiMessage::Create { .. } | akastan_core::ui::UiMessage::Delete { .. }));
            let before = removes.then(|| (v.state.cards.clone(), v.state.surfaces.clone()));
            if v.state.apply(cmd) {
                // Alfred apparaît : la lumière ouvre l'écran (voir `fx::world_open`)
                // couleur de l'écran derrière le HUD : mesurée dès qu'Alfred apparaît, plus rien quand il s'en va
                backdrop::set_active(v.state.presence != Presence::Idle);
                if was_idle && v.state.presence != Presence::Idle {
                    v.appeared += 1;
                    fx::mark_arrival();
                }
                cx.notify();
            }
            if let Some((cards, surfaces)) = before {
                v.leave(cards, surfaces, cx);
            }
        });
    }

    /// Redessine tout ce qui lit le thème (HUD, confirmation, surfaces) pendant un fondu clair / sombre.
    fn repaint_theme(&mut self, cx: &mut App) {
        self.hud_view.update(cx, |_, cx| cx.notify());
        if let Some(c) = &self.confirm {
            c.update(cx, |_, cx| cx.notify());
        }
    }

    /// Le HUD capte la souris au-dessus de ses cartes, et seulement là.
    fn track_mouse(&mut self, cx: &mut App) {
        let v = self.hud_view.read(cx);
        let (hits, hold) = (v.hits.clone(), v.drag.is_some());
        if hits.borrow().is_empty() && !self.tracking {
            return;
        }
        self.tracking = !hits.borrow().is_empty();
        let rects: Vec<Bounds<gpui_kit::Pixels>> = hits.borrow().iter().map(|(_, b)| *b).collect();
        layout::set_cards(hits.borrow().iter().map(|(id, b)| (id.clone(), layout::rect(*b))).collect());
        let _ = self._hud.update(cx, |_, window, _| native::track(window, &rects, hold));
    }

    /// Chaque seconde : durées d'affichage et comptes à rebours.
    fn tick(&mut self, cx: &mut App) {
        // relevé de la disposition (écran du HUD), lu par le noyau à la demande ; tout vit dans le HUD
        let screen = self._hud.update(cx, |_, window, _| layout::rect(window.bounds())).unwrap_or_default();
        layout::set_frame(screen, Vec::new());
        if tiles::DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.hud_view.update(cx, |_, cx| cx.notify());
        }
        self.hud_view.update(cx, |v, cx| {
            let now = std::time::Instant::now();
            let due = v.state.expires.iter().any(|(_, t)| *t <= now);
            let before = due.then(|| (v.state.cards.clone(), v.state.surfaces.clone()));
            let c = v.state.tick(now);
            if c {
                cx.notify();
            }
            if let Some((cards, surfaces)) = before {
                v.leave(cards, surfaces, cx);
            }
        });
    }

    fn open_confirm(&mut self, c: akastan_core::hud::Confirm, cx: &mut App) {
        if let Some(w) = &self.confirm {
            if w.read(cx).confirm.action_id == c.action_id {
                // la même action, mise à jour (« plutôt à 15 h ») : la carte est remplacée
                self.close_window_only(cx);
            } else {
                // une autre est déjà à l'écran : celle-ci attend son tour
                self.confirm_queue.retain(|q| q.action_id != c.action_id);
                self.confirm_queue.push_back(c);
                return;
            }
        }
        let height = confirm_view::height(&c);
        let id = c.action_id.clone();
        let events = self.events.clone();
        let view = cx.new(|_| ConfirmView::new(c, events));
        self.confirm = Some(view.clone());
        // en haut à gauche du HUD ; la pile de gauche descend dessous (jamais l'une sur l'autre)
        self.hud_view.update(cx, |h, cx| {
            h.confirm = Some((view, height));
            h.confirm_h = height - 2.0 * confirm_view::MARGIN + 16.0;
            cx.notify();
        });
        // la carte est à l'écran dès l'image suivante : la voix pourra la valider après le délai de sécurité
        let _ = self.events.send(HudEvent::ConfirmShown(id));
    }

    /// Retire la fenêtre de confirmation (et prévient le moteur), sans passer à la suivante.
    fn close_window_only(&mut self, cx: &mut App) {
        if let Some(w) = self.confirm.take() {
            let id = w.read(cx).confirm.action_id.clone();
            // retirée tout de suite (validée, refusée, expirée) : jamais d'animation qui la laisserait lisible
            self.hud_view.update(cx, |h, cx| {
                h.confirm = None;
                cx.notify();
            });
            let _ = self.events.send(HudEvent::ConfirmHidden(id));
        }
    }

    fn close_confirm(&mut self, cx: &mut App) {
        self.close_window_only(cx);
        // la suivante prend sa place
        if let Some(next) = self.confirm_queue.pop_front() {
            return self.open_confirm(next, cx);
        }
        self.hud_view.update(cx, |h, cx| {
            if h.confirm_h != 0.0 {
                h.confirm_h = 0.0;
                cx.notify();
            }
        });
    }

    fn open_settings(&mut self, cx: &mut App) {
        let st = self.state.borrow().clone();
        // accueil fini sur cet appareil : les réglages s'ouvrent (le noyau apprend l'accueil en passant)
        if !st.paired || (st.connected && !st.onboarded && !services::Profile::load().done) || needs_sign_in(&st) {
            return self.open_wizard(cx);
        }
        if st.connected && !st.onboarded {
            let remote = self.remote.clone();
            cx.background_spawn(async move {
                let _ = remote.call(akastan_link::proto::Request::Onboarded).await;
            })
            .detach();
        }
        if let Some((w, _)) = &self.settings
            && w.update(cx, |_, window, _| window.activate_window()).is_ok() {
                cx.activate(true);
                return;
            }
        self.settings = settings::open(self.remote.clone(), self.events.clone(), self.local.clone(), cx);
        cx.activate(true);
    }

    fn open_wizard(&mut self, cx: &mut App) {
        if let Some(w) = &self.wizard
            && w.update(cx, |_, window, _| window.activate_window()).is_ok() {
                cx.activate(true);
                return;
            }
        // accueil grand public d'abord ; l'ancien assistant ne sert plus qu'à l'appairage manuel (noyau distant)
        // empreinte du serveur changée, ou serveur passé aux comptes sans personne de connecté ici : l'accueil, droit
        // au compte (connexion), sans les questions
        let reconnect = needs_sign_in(&self.state.borrow());
        self.wizard = if !services::Profile::load().done || reconnect {
            welcome::open(live::Live::services(self.remote.clone(), std::sync::Arc::new(enroll::LocalEnrollment::new(self.remote.clone()))), Some(welcome::Backend { remote: self.remote.clone(), state: self.state.clone(), pair: self.pair.clone() }), reconnect, cx)
        } else if !self.state.borrow().paired {
            onboarding::open(self.remote.clone(), self.state.clone(), self.pair.clone(), self.local.clone(), cx)
        } else {
            // accueil fini hors ligne : le noyau l'apprend à la connexion suivante
            let remote = self.remote.clone();
            cx.background_spawn(async move {
                let _ = remote.call(akastan_link::proto::Request::Onboarded).await;
            })
            .detach();
            None
        };
        cx.activate(true);
    }

    fn demo(&mut self, cx: &mut App) {
        self.apply(HudCommand::Clear, cx);
        self.apply(HudCommand::Presence(Presence::Speaking), cx);
        for c in demo_cards() {
            self.apply(HudCommand::Show(c), cx);
        }
        for m in demo_surfaces() {
            self.apply(HudCommand::Ui(m), cx);
        }
        self.apply(
            HudCommand::Confirm(akastan_core::hud::Confirm {
                action_id: "demo".into(),
                text: "Archiver les 12 lettres d'information reçues cette semaine ?".into(),
                lasting: false,
                detail: String::new(),
            }),
            cx,
        );
        // voix simulée pendant une minute : le HUD vit comme quand Alfred parle
        let hv = self.hud_view.clone();
        cx.spawn(async move |cx| {
            for i in 0..750u32 {
                cx.background_executor().timer(std::time::Duration::from_millis(80)).await;
                let t = i as f32 * 0.08;
                // phrases de 3 s séparées de courts silences
                let level = if (t % 3.6) > 3.0 { 0.0 } else { (0.45 + 0.3 * (t * 7.0).sin() * (t * 2.3).cos()).clamp(0.0, 1.0) };
                hv.update(cx, |v, cx| {
                    if v.state.apply(HudCommand::Level(level)) {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

/// Liens `akastan://server/<domaine>` ouverts par macOS : le dernier domaine reçu (l'accueil le reprend).
pub fn server_links() -> &'static watch::Sender<Option<String>> {
    static LINKS: std::sync::OnceLock<watch::Sender<Option<String>>> = std::sync::OnceLock::new();
    LINKS.get_or_init(|| watch::channel(None).0)
}

/// Lance l'interface ; ne rend la main qu'à la fermeture d'Akastan.
pub fn run(cfg: UiConfig) {
    let UiConfig { commands, events, remote, state, pair, local, demo, open_settings } = cfg;
    let app = gpui_kit::application();
    // lien d'invitation : seulement `alfred://server/<domaine>` (ou l'ancien `akastan://`) ; le reste est ignoré
    app.on_open_urls(|urls| {
        for u in urls {
            match akastan_link::server_choice::server_link(&u) {
                Some(d) => {
                    server_links().send_replace(Some(d));
                }
                None => eprintln!("alfred : lien non reconnu, ignoré"),
            }
        }
    });
    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        // Barlow Condensed (SIL OFL 1.1, assets/fonts/OFL.txt) : la police de tout le HUD ; sans elle, la police
        // du système prend le relais
        if let Err(e) = cx.text_system().add_fonts(vec![
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/BarlowCondensed-Light.ttf").as_slice()),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/BarlowCondensed-Regular.ttf").as_slice()),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/BarlowCondensed-Medium.ttf").as_slice()),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/BarlowCondensed-SemiBold.ttf").as_slice()),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/BarlowCondensed-Bold.ttf").as_slice()),
        ]) {
            eprintln!("akastan : police Barlow Condensed non chargée : {e}");
        }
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
        let tray = match tray::install(ui_tx.clone()) {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("akastan : barre de menu indisponible ({e})");
                None
            }
        };

        hud_view.update(cx, |v, _| v.events = Some(ui_tx.clone()));
        let ui = cx.new(|_| Ui { _hud: hud, hud_view, confirm: None, confirm_queue: Default::default(), settings: None, wizard: None, events: ui_tx, tracking: false, remote, state: state.clone(), pair, local });
        if demo {
            ui.update(cx, |ui, cx| ui.demo(cx));
        }
        if open_settings {
            ui.update(cx, |ui, cx| ui.open_settings(cx));
        }

        // souris : le HUD ne la capte qu'au-dessus d'une carte (20 fois par seconde, seulement s'il y en a)
        let ui_hit = ui.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
                cx.update(|cx| ui_hit.update(cx, |ui, cx| ui.track_mouse(cx)));
            }
        })
        .detach();

        // thème du HUD d'après la luminosité réelle de l'écran derrière lui : endormi jusqu'à une nouvelle mesure
        // (arrivée d'Alfred, application activée, changement de bureau), puis un fondu ease-out de 120 ms, et c'est tout
        backdrop::watch();
        let ui_theme = ui.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            const FADE: f32 = 0.120;
            loop {
                backdrop::changed().await;
                let (mut from, mut target, mut start) = (theme::light(), backdrop_target(), std::time::Instant::now());
                while (theme::light() - target).abs() > 0.001 {
                    let k = (start.elapsed().as_secs_f32() / FADE).min(1.0);
                    let eased = 1.0 - (1.0 - k).powi(3);
                    theme::set_light_level(from + (target - from) * eased);
                    cx.update(|cx| ui_theme.update(cx, |ui, cx| ui.repaint_theme(cx)));
                    if k >= 1.0 {
                        break;
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(8)).await;
                    // nouvelle mesure en plein fondu : on repart de là où on en est
                    let t = backdrop_target();
                    if t != target {
                        (from, target, start) = (theme::light(), t, std::time::Instant::now());
                    }
                }
            }
        })
        .detach();

        // assistant de démarrage : appareil pas encore appairé, ou profil pas encore réglé
        let ui_tick = ui.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                cx.update(|cx| ui_tick.update(cx, |ui, cx| ui.tick(cx)));
            }
        })
        .detach();

        let ui_state = ui.clone();
        let mut st = state;
        cx.spawn(async move |cx: &mut AsyncApp| {
            loop {
                let s = st.borrow_and_update().clone();
                // « Administration… » au menu : l'administrateur seulement (ou un noyau sans comptes)
                let admin = !s.accounts_required || s.account.as_ref().is_some_and(|a| a.role == "admin" && a.status == "actif");
                cx.update(|_| tray::set_admin(admin));
                // nouvel appareil sur un noyau déjà accueilli : son propre accueil (connexion) tant qu'il n'est pas fini
                if !demo && (!s.paired || (s.connected && (!s.onboarded || !services::Profile::load().done)) || needs_sign_in(&s)) {
                    cx.update(|cx| ui_state.update(cx, |ui, cx| ui.open_wizard(cx)));
                }
                if st.changed().await.is_err() {
                    break;
                }
            }
        })
        .detach();

        // ordres du noyau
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
                let forward = cx.update(|cx| {
                    ui_ev.update(cx, |ui, cx| match &ev {
                        HudEvent::OpenSettings => {
                            ui.open_settings(cx);
                            false
                        }
                        HudEvent::OpenAdmin => {
                            ui.apply(HudCommand::OpenSettingsAt { page: "administration".into(), focus: String::new() }, cx);
                            false
                        }
                        HudEvent::Demo => {
                            ui.demo(cx);
                            false
                        }
                        HudEvent::Gesture { surface, gesture } if gesture == "dismiss" || gesture == "pin" => {
                            // geste sur une carte à fenêtre propre : appliqué ici, puis noté par le noyau
                            ui.hud_view.update(cx, |v, cx| {
                                if gesture == "dismiss" { v.state.dismiss(surface) } else { v.state.pin(surface) };
                                cx.notify();
                            });
                            true
                        }
                        HudEvent::Hush => {
                            ui.apply(HudCommand::Clear, cx);
                            true
                        }
                        HudEvent::Action { surface, name, .. } if name == "fermer" => {
                            ui.apply(HudCommand::Ui(akastan_core::ui::UiMessage::Delete { surface_id: surface.clone() }), cx);
                            false
                        }
                        HudEvent::Action { name, context, .. } if name == "ouvrir" => {
                            if let Some(url) = context["url"].as_str() {
                                tiles::open_url(url);
                            }
                            true
                        }
                        HudEvent::Action { surface, name, context, .. } if name == "basculer" => {
                            // case à cocher : le modèle local change tout de suite, Alfred est prévenu
                            if let Some(path) = context["chemin"].as_str() {
                                let msg = akastan_core::ui::UiMessage::Data { surface_id: surface.clone(), path: path.to_string(), value: context["valeur"].clone() };
                                ui.apply(HudCommand::Ui(msg), cx);
                            }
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
