//! Accueil grand public, en huit écrans après l'ouverture de la goutte : une question par écran, un bouton
//! principal, « Retour », et « Plus tard » quand l'étape ne bloque pas. Entrée vaut « Continuer ».
//!
//! 1 Bienvenue · 2 Compte · 3 Prénom · 4 Formule · 5 Micro · 6 Votre voix · 7 E-mails et agenda ·
//! 8 Téléphone · 9 C'est prêt. Le modèle n'est pas demandé : l'administrateur du noyau le choisit.
//!
//! La bienvenue est un fond nuit (voir [`welcome_backdrop`]) sous une carte de connexion en verre fumé : titre,
//! connexion rapide (Google, Discord : seulement celles réglées sur le noyau), puis « Créer un compte » en orange.
//!
//! Dès l'écran de bienvenue, deux chemins : « Créer un compte » ouvre ce parcours ; « Se connecter » mène
//! directement à l'écran Compte, puis, une fois connecté, à la sortie animée (entrée, connexion, sortie, sans les
//! questions de l'accueil).
//!
//! Le profil est écrit sur ce Mac après chaque écran : quitter en route reprend au même endroit. L'appairage et le
//! « cerveau » ne sont plus demandés : ils se font seuls (clés dans Réglages → Avancé). À la fin, si le noyau est
//! joint, le prénom, la formule et le numéro vérifié partent dans ses réglages et l'accueil est marqué terminé.

use std::time::{Duration, Instant};

use akastan_link::Remote;
use akastan_link::proto::{ProfileChoice, Request, Response};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, Entity, FocusHandle, Focusable as _, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, Rgba, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, div, point, prelude::FluentBuilder as _, px, size, BoxShadow, linear_color_stop, linear_gradient,
};
use tokio::sync::watch;

use crate::LinkState;
use crate::design::components::*;
use crate::design::icons::{Brand, brand_icon};
use crate::design::*;
use crate::ambience::{AMBIENCES, Ambience};
use crate::companion::{Card, companion_card};
use crate::step_wave::StepWave;
use gpui_kit::base::spring;
use crate::services::{Address, MailAccount, MailProvider, Pending, Profile, Services, SignIn, format_french, international};
use crate::voice_calib::{CalibrationDone, VoiceCalibration};

/// Écrans, dans l'ordre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Welcome,
    Account,
    Name,
    Address,
    Mic,
    Voice,
    Mail,
    Phone,
    Ready,
}

/// Le compte d'abord (connexion, ou inscription puis les questions). Le modèle n'est pas demandé : c'est
/// l'administrateur du noyau qui le choisit, et chaque nouveau compte reprend le sien.
const SCREENS: [Screen; 9] = [Screen::Welcome, Screen::Account, Screen::Name, Screen::Address, Screen::Mic, Screen::Voice, Screen::Mail, Screen::Phone, Screen::Ready];

impl Screen {
    /// Étape qu'on peut remettre à plus tard.
    fn skippable(self) -> bool {
        matches!(self, Screen::Address | Screen::Account | Screen::Mic | Screen::Voice | Screen::Mail | Screen::Phone)
    }

    /// Nom de l'étape dans la colonne de gauche.
    fn label(self) -> &'static str {
        match self {
            Screen::Welcome => "Bienvenue",
            Screen::Name => "Prénom",
            Screen::Address => "Formule",
            Screen::Account => "Compte",
            Screen::Mic => "Micro",
            Screen::Voice => "Votre voix",
            Screen::Mail => "E-mails et agenda",
            Screen::Phone => "Téléphone",
            Screen::Ready => "C'est prêt",
        }
    }
}

/// Liaison avec le noyau (absente dans l'aperçu `akastan --onboarding`).
pub struct Backend {
    pub remote: Remote,
    pub state: watch::Receiver<LinkState>,
    /// Rejoindre un serveur (domaine, invitation ou code) : traité par le client.
    pub pair: tokio::sync::mpsc::UnboundedSender<crate::PairRequest>,
}

/// Autorisation du micro, vue depuis l'app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MicState {
    Unknown,
    Asking,
    Granted,
    Denied,
}

pub struct Welcome {
    services: Services,
    profile: Profile,
    backend: Option<Backend>,
    index: usize,
    /// Écran quitté, pour le glissé (il reste affiché le temps de sortir).
    prev: Option<usize>,
    /// Dernier changement d'écran, et son sens (+1 en avançant, -1 en reculant) : glissé de 12 px en 200 ms.
    switched: Instant,
    dir: f32,
    opened: Instant,
    /// L'animation d'ouverture est passée (ou sautée).
    intro_done: bool,
    /// Chemin « Se connecter » : compte existant, pas de questions ; la connexion mène droit à la sortie.
    login: bool,
    /// Scène déformée par les vagues de l'ouverture (calculée en arrière-plan, libérée ensuite).
    /// Fond du parcours : le monde d'Alfred révélé par l'ouverture (gardé ensuite, ~1,5 Mo).
    name: Entity<InputState>,
    phone: Entity<InputState>,
    /// Monde violet de l'ouverture (image calculée une fois, en arrière-plan) et ses lueurs qui dérivent.
    backdrop: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    _world_task: Option<Task<()>>,
    aurora: Entity<crate::design::aurora::Aurora>,
    /// Code reçu par SMS, et le numéro auquel il a été envoyé.
    code: Entity<InputState>,
    code_for: Option<String>,
    /// Adresse du serveur ou invitation ; « Serveur personnalisé » au lieu du serveur par défaut.
    server: Entity<InputState>,
    custom_server: bool,
    /// Serveur imposé par le service informatique (MDM), et s'il est verrouillé.
    managed: Option<akastan_link::server_choice::Managed>,
    /// Domaine reçu par un lien `akastan://server/…` : champ pré-rempli, la connexion attend un clic.
    from_link: Option<String>,
    /// Connexions proposées par le noyau (Google, Discord) : boutons de connexion rapide de la bienvenue.
    sso: Option<(bool, bool)>,
    /// Carte de la bienvenue : onglet « Créer un compte » (sinon « Se connecter »), formulaire e-mail déplié, mot
    /// de passe affiché ou non.
    create_mode: bool,
    email_open: bool,
    email: Entity<InputState>,
    password: Entity<InputState>,
    confirm: Entity<InputState>,
    show_password: bool,
    /// Serveur par défaut déjà tenté (pas de nouvel essai automatique après un échec).
    auto_joined: bool,
    mic: MicState,
    calib: Entity<VoiceCalibration>,
    busy: Option<&'static str>,
    message: Option<(String, bool)>,
    /// Transition finale : la fenêtre se replie vers le demi-cercle d'Alfred.
    closing: Option<Instant>,
    /// Sortie jouée pour essai (touche E) : on revient au dernier écran au lieu de fermer.
    exit_test: bool,
    /// Dernière étape validée (vers l'avant) et quand : coche du rail, reflet et impulsion de la carte.
    acked: (usize, Instant),
    /// Ce que la carte montre (prénom, formule, 3 badges) et depuis quand : chaque nouvel élément entre en 250 ms.
    shown: Option<[bool; 5]>,
    appeared: [Instant; 5],
    focus: FocusHandle,
    /// Marque d'Alfred de l'écran de bienvenue, qui respire.
    /// L'onde d'Alfred de l'écran d'accueil (la même que celle de la carte).
    mark: Entity<StepWave>,
    /// Progression : l'onde d'Alfred s'enrichit d'une étape à l'autre.
    wave: Entity<StepWave>,
    /// Fond atmosphérique des étapes (teinte au choix).
    ambience: Entity<Ambience>,
    /// Souris, pour le reflet de la Carte Compagnon (coordonnées de la fenêtre).
    pointer: Option<(f32, f32)>,
    dark_applied: bool,
    handle: gpui_kit::AnyWindowHandle,
    _mic_probe: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Welcome {
    fn new(services: Services, backend: Option<Backend>, reconnect: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let profile = Profile::load();
        let server = cx.new(|cx| InputState::new(window, cx).placeholder("akastan.exemple.fr, ou une invitation « akastan:… »"));
        let email = cx.new(|cx| InputState::new(window, cx).placeholder("E-mail"));
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("Mot de passe").masked(true));
        let confirm = cx.new(|cx| InputState::new(window, cx).placeholder("Confirmez le mot de passe").masked(true));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Votre prénom").default_value(profile.name.clone()));
        let code = cx.new(|cx| InputState::new(window, cx).placeholder("Code à 6 chiffres"));
        let phone = cx.new(|cx| InputState::new(window, cx).placeholder("06 12 34 56 78").default_value(profile.phone.as_deref().map(format_french).unwrap_or_default()));
        let calib = cx.new(|_| VoiceCalibration::new(services.clone()));
        let mut subs = Vec::new();
        // Entrée dans un champ vaut « Continuer »
        for input in [&name, &phone, &server, &email, &password, &confirm] {
            subs.push(cx.subscribe_in(input, window, |this: &mut Self, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.primary(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }));
        }
        // numéro mis en forme pendant la saisie
        subs.push(cx.subscribe_in(&phone, window, |_: &mut Self, s, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::Change) {
                let v = s.read(cx).value().to_string();
                let f = format_french(&v);
                if f != v && !v.trim().is_empty() {
                    s.update(cx, |i, cx| i.set_value(f, window, cx));
                }
            }
        }));
        subs.push(cx.subscribe(&calib, |this: &mut Self, _, ev: &CalibrationDone, cx| {
            this.profile.voice_enrolled = Some(ev.0.clone());
            this.profile.save();
            cx.notify();
        }));
        let ambience = profile.ambience;
        let managed = akastan_link::server_choice::managed();
        let no_default = managed.is_none() && transport_default().is_empty();
        // lien d'invitation `akastan://server/…` (au lancement ou plus tard) : champ du serveur pré-rempli
        {
            let mut links = crate::server_links().subscribe();
            let handle = window.window_handle();
            cx.spawn(async move |this, cx| {
                loop {
                    let d = links.borrow_and_update().clone();
                    if let Some(d) = d {
                        let _ = handle.update(cx, |_, window, cx| this.update(cx, |w, cx| w.link_opened(d, window, cx)));
                    }
                    if links.changed().await.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        // reprise là où l'on s'était arrêté ; reconnexion : la carte de connexion, sauf empreinte du serveur changée
        // (l'écran du compte l'explique)
        let account_at = SCREENS.iter().position(|s| *s == Screen::Account).unwrap_or(1);
        let identity_alert = backend.as_ref().is_some_and(|b| !b.state.borrow().identity_alert.is_empty());
        let resume = if reconnect && identity_alert { account_at } else if reconnect || profile.done { 0 } else { profile.step.min(SCREENS.len() - 1) };
        // la liaison change (serveur rejoint, compte accepté…) : l'écran suit
        if let Some(b) = &backend {
            let mut st = b.state.clone();
            cx.spawn(async move |this, cx| {
                // état présent d'abord (connexions proposées…), puis chaque changement
                loop {
                    let s = st.borrow_and_update().clone();
                    if this.update(cx, |w, cx| w.link_changed(&s, cx)).is_err() || st.changed().await.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let reduce = cx.reduce_motion();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            services,
            profile,
            backend,
            index: resume,
            prev: None,
            switched: Instant::now().checked_sub(Duration::from_secs(1)).unwrap_or_else(Instant::now),
            dir: 1.0,
            opened: Instant::now(),
            // la goutte ne se joue qu'au premier lancement, jamais en reprise
            intro_done: resume > 0 || reduce,
            name,
            phone,
            code,
            code_for: None,
            backdrop: None,
            _world_task: Some({
                let size = window.viewport_size();
                let (w, h) = (f32::from(size.width), f32::from(size.height));
                cx.spawn(async move |this, cx| {
                    let img = cx.background_spawn(async move { crate::drop_intro::backdrop(w, h) }).await;
                    let _ = this.update(cx, |w, cx| {
                        w.backdrop = img;
                        cx.notify();
                    });
                })
            }),
            aurora: cx.new(crate::design::aurora::Aurora::new),
            server,
            custom_server: no_default,
            managed,
            from_link: None,
            sso: None,
            create_mode: false,
            email_open: false,
            email,
            password,
            confirm,
            show_password: false,
            auto_joined: false,
            login: reconnect,
            mic: MicState::Unknown,
            calib,
            busy: None,
            message: None,
            closing: None,
            exit_test: false,
            acked: (0, Instant::now().checked_sub(Duration::from_secs(60)).unwrap_or_else(Instant::now)),
            shown: None,
            appeared: [Instant::now().checked_sub(Duration::from_secs(60)).unwrap_or_else(Instant::now); 5],
            focus,
            mark: cx.new(|cx| StepWave::new("hero-wave", cx)),
            wave: cx.new(|cx| StepWave::new("step-wave", cx)),
            ambience: cx.new(|cx| Ambience::new(ambience as usize, cx)),
            pointer: None,
            dark_applied: false,
            handle: window.window_handle(),
            _mic_probe: None,
            _subs: subs,
        }
    }

    /// Rejoue l'ouverture (provisoire, pour la régler).
    fn replay(&mut self, cx: &mut Context<Self>) {
        self.opened = Instant::now();
        self.intro_done = false;
        cx.notify();
    }

    /// État de la liaison (aperçu sans noyau : rien).
    fn link(&self) -> LinkState {
        self.backend.as_ref().map(|b| b.state.borrow().clone()).unwrap_or_default()
    }

    /// Compte créé, en attente de l'accord de l'administrateur.
    fn pending(&self) -> bool {
        self.profile.account.is_none() && self.link().account.is_some_and(|a| a.status == "en_attente")
    }

    /// La liaison a changé : compte accepté entre-temps, serveur rejoint…
    fn link_changed(&mut self, s: &LinkState, cx: &mut Context<Self>) {
        if s.connected && self.sso.is_none() {
            self.fetch_sso(cx);
        }
        // le noyau fait foi : un compte gardé dans le profil local (autre appareil, essai, compte en attente depuis)
        // ne vaut plus s'il n'est pas celui de la liaison, actif
        let active = s.account.as_ref().filter(|a| a.status == "actif").map(|a| a.email.clone());
        if s.connected && s.accounts_required && self.profile.account.is_some() && self.profile.account != active {
            self.profile.account = None;
            self.profile.save();
        }
        if self.profile.account.is_none()
            && let Some(a) = s.account.as_ref().filter(|a| a.status == "actif")
        {
            self.profile.account = Some(a.email.clone());
            self.profile.save();
            self.message = Some(("✓ Votre compte est accepté.".into(), false));
            // compte existant : directement au HUD
            if self.login && self.screen() == Screen::Account && s.onboarded {
                return self.discover(cx);
            }
        }
        cx.notify();
    }

    /// Rejoindre un serveur (domaine, invitation ou code du noyau). `trust_new` : accepter l'empreinte nouvelle.
    fn join_server(&mut self, target: String, trust_new: bool, cx: &mut Context<Self>) {
        let Some(b) = &self.backend else { return };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let req = crate::PairRequest { core: String::new(), code: target, profile: ProfileChoice::Existing { id: akastan_core::profiles::MAIN.into() }, trust_new, reply: tx };
        if b.pair.send(req).is_err() {
            return;
        }
        let fut: Pending<String> = Box::pin(async move { rx.await.unwrap_or_else(|_| Err("client arrêté".into())) });
        self.run("join", fut, cx, |w, r, _, _| match r {
            Ok(_) => w.message = None,
            Err(e) => w.message = Some((e, true)),
        });
    }

    /// Connexions réglées sur le noyau, pour n'afficher que celles qui marchent.
    fn fetch_sso(&mut self, cx: &mut Context<Self>) {
        let Some(b) = self.backend.as_ref().filter(|b| b.state.borrow().connected) else { return };
        let remote = b.remote.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Response::SsoProviders { google, discord }) = remote.call(Request::SsoProviders).await {
                let _ = this.update(cx, |w, cx| {
                    w.sso = Some((google, discord));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Le serveur par défaut, rejoint d'office en arrivant sur le compte (une fois).
    fn auto_join(&mut self, cx: &mut Context<Self>) {
        let d = self.default_server();
        if self.backend.is_some() && !d.is_empty() && !self.custom_server && !self.auto_joined && !self.link().paired && self.busy.is_none() {
            self.auto_joined = true;
            self.join_server(d, false, cx);
        }
    }

    /// Serveur proposé sans saisie : celui du service informatique (MDM), sinon celui de la compilation.
    fn default_server(&self) -> String {
        self.managed.as_ref().map(|m| m.server.clone()).unwrap_or_else(|| transport_default().to_string())
    }

    /// Le service informatique interdit de choisir un autre serveur.
    fn locked(&self) -> bool {
        self.managed.as_ref().is_some_and(|m| m.locked)
    }

    /// Lien `akastan://server/<domaine>` : champ pré-rempli, jamais de connexion sans clic. Ignoré si le serveur
    /// est verrouillé ou l'appareil déjà relié.
    fn link_opened(&mut self, domain: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() || self.link().paired {
            return;
        }
        self.custom_server = true;
        self.server.update(cx, |s, cx| s.set_value(domain.clone(), window, cx));
        self.from_link = Some(domain);
        cx.notify();
    }

    /// « Vérifier maintenant » : l'administrateur a-t-il accepté le compte ?
    fn check_account(&mut self, cx: &mut Context<Self>) {
        let Some(b) = &self.backend else { return };
        let remote = b.remote.clone();
        let fut: Pending<Response> = Box::pin(async move { remote.call(Request::Me).await });
        self.run("check", fut, cx, |w, r, _, cx| match r {
            Ok(Response::Me { account: Some(a) }) if a.status == "actif" => {
                w.profile.account = Some(a.email);
                w.message = Some(("✓ Votre compte est accepté.".into(), false));
                if w.login {
                    w.discover(cx);
                }
            }
            Ok(_) => w.message = Some(("Toujours en attente de l'administrateur. Je vérifie aussi de moi-même.".into(), false)),
            Err(e) => w.message = Some((e, true)),
        });
    }

    /// Le noyau a des comptes : il faut se connecter pour aller plus loin.
    fn accounts_required(&self) -> bool {
        self.backend.as_ref().is_some_and(|b| b.state.borrow().accounts_required)
    }

    fn screen(&self) -> Screen {
        SCREENS[self.index]
    }

    fn go(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let to = to.min(SCREENS.len() - 1);
        if to == self.index {
            return;
        }
        if self.screen() == Screen::Voice {
            self.calib.update(cx, |c, _| c.stop());
        }
        self.dir = if to > self.index { 1.0 } else { -1.0 };
        // étape validée : accusé de réception (rail, carte, onde)
        if to > self.index && self.index > 0 {
            self.acked = (self.index, Instant::now());
            self.wave.update(cx, |w, cx| w.ack(cx));
        }
        self.prev = Some(self.index);
        self.switched = Instant::now();
        self.index = to;
        self.message = None;
        self.profile.step = to;
        self.profile.save();
        // le champ de l'écran prend le focus, sinon la fenêtre (pour Entrée)
        if self.screen() == Screen::Account {
            self.auto_join(cx);
        }
        match self.screen() {
            Screen::Name => self.name.read(cx).focus_handle(cx).focus(window, cx),
            Screen::Phone => self.phone.read(cx).focus_handle(cx).focus(window, cx),
            _ => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.index + 1;
        self.go(n, window, cx);
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // chemin « Se connecter » : retour direct à la bienvenue
        if self.login {
            self.login = false;
            return self.go(0, window, cx);
        }
        if self.index > 0 {
            let n = self.index - 1;
            self.go(n, window, cx);
        }
    }

    /// « Se connecter » : droit à l'écran Compte.
    fn start_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.intro_done || self.busy.is_some() || self.closing.is_some() {
            return;
        }
        self.login = true;
        let to = SCREENS.iter().position(|s| *s == Screen::Account).unwrap_or(0);
        self.go(to, window, cx);
    }

    /// Opération de service ; la réponse revient dans la fenêtre.
    fn run<T: Send + 'static>(&mut self, key: &'static str, fut: Pending<T>, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static) {
        self.busy = Some(key);
        self.message = None;
        let handle = self.handle;
        cx.spawn(async move |this: gpui_kit::WeakEntity<Self>, cx: &mut gpui_kit::AsyncApp| {
            let r = fut.await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |w, cx| {
                    w.busy = None;
                    then(w, r, window, cx);
                    w.profile.save();
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Le bouton principal (et Entrée).
    fn primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.intro_done {
            self.intro_done = true;
            cx.notify();
            return;
        }
        if self.busy.is_some() || self.closing.is_some() {
            return;
        }
        match self.screen() {
            Screen::Welcome if self.email_open => self.submit_email(window, cx),
            Screen::Name => {
                let n = self.name.read(cx).value().trim().to_string();
                if n.is_empty() {
                    return;
                }
                self.profile.name = n;
                self.next(window, cx);
            }
            Screen::Address => {
                if self.profile.address.is_some() {
                    self.next(window, cx);
                }
            }
            Screen::Account => {
                if self.profile.account.is_some() {
                    return if self.login { self.discover(cx) } else { self.next(window, cx) };
                }
                let st = self.link();
                if self.backend.is_some() && !st.paired {
                    let typed = self.server.read(cx).value().trim().to_string();
                    let target = if self.custom_server || !typed.is_empty() { typed } else { self.default_server() };
                    if !target.is_empty() {
                        self.join_server(target, false, cx);
                    }
                    return;
                }
                if self.pending() {
                    return self.check_account(cx);
                }
                // sans compte : facultatif tant que le noyau n'en exige pas (premier Mac, avant tout réglage) ; sinon,
                // retour à la carte de connexion de la bienvenue
                if !self.accounts_required() {
                    self.next(window, cx);
                } else {
                    self.create_mode = !self.login;
                    self.go(0, window, cx);
                }
            }
            Screen::Mic => match self.mic {
                MicState::Granted | MicState::Asking => {
                    // pas d'attente forcée : la réponse de macOS s'applique en arrière-plan
                    self._mic_probe = None;
                    self.next(window, cx)
                }
                _ => self.ask_mic(cx),
            },
            Screen::Voice => {
                if self.profile.voice_enrolled.is_some() {
                    self.next(window, cx);
                } else if !self.calib.read(cx).listening() {
                    self.calib.update(cx, |c, cx| c.start(cx));
                }
            }
            Screen::Phone => {
                let v = self.phone.read(cx).value().to_string();
                let Some(n) = international(&v) else {
                    self.message = Some(("Il manque des chiffres : 10 chiffres, comme 06 12 34 56 78.".into(), true));
                    cx.notify();
                    return;
                };
                if self.profile.phone_verified && self.profile.phone.as_deref() == Some(n.as_str()) {
                    return self.next(window, cx);
                }
                // code déjà envoyé à ce numéro : on le vérifie ; sinon, on l'envoie
                if self.code_for.as_deref() == Some(n.as_str()) {
                    let typed: String = self.code.read(cx).value().chars().filter(char::is_ascii_digit).collect();
                    if typed.len() != 6 {
                        self.message = Some(("Le code a 6 chiffres.".into(), true));
                        cx.notify();
                        return;
                    }
                    let f = self.services.phone.verify_code(n.clone(), typed);
                    self.run("verify", f, cx, move |w, r, window, cx| match r {
                        Ok(()) => {
                            w.profile.phone = Some(n);
                            w.profile.phone_verified = true;
                            w.code_for = None;
                            w.code.update(cx, |s, cx| s.set_value("", window, cx));
                            w.message = Some(("✓ Numéro vérifié.".into(), false));
                        }
                        Err(e) => w.message = Some((e, true)),
                    });
                } else {
                    self.send_code(n, cx);
                }
            }
            Screen::Ready => self.discover(cx),
            _ => self.next(window, cx),
        }
    }

    /// Envoie (ou renvoie) le code de vérification par SMS ; le champ du code prend ensuite le focus.
    fn send_code(&mut self, n: String, cx: &mut Context<Self>) {
        let f = self.services.phone.send_code(n.clone());
        self.run("sms", f, cx, move |w, r, window, cx| match r {
            Ok(false) => {
                w.profile.phone = Some(n);
                w.profile.phone_verified = true;
                w.message = Some(("✓ Numéro enregistré.".into(), false));
            }
            Ok(true) => {
                w.code_for = Some(n);
                w.message = Some(("Code envoyé par SMS. Il est valable 10 minutes.".into(), false));
                w.code.read(cx).focus_handle(cx).focus(window, cx);
            }
            Err(e) => w.message = Some((e, true)),
        });
    }

    /// Appel d'essai facultatif, une fois le numéro vérifié.
    fn try_call(&mut self, cx: &mut Context<Self>) {
        let Some(n) = self.profile.phone.clone().filter(|_| self.profile.phone_verified) else { return };
        let f = self.services.phone.test_call(n);
        self.run("call", f, cx, |w, r, _, _| match r {
            Ok(()) => w.message = Some(("Appel lancé : votre téléphone va sonner dans quelques secondes.".into(), false)),
            Err(e) => w.message = Some((e, true)),
        });
    }

    /// Onglet de la carte, et formulaire e-mail déplié ou non (il prend alors le focus).
    fn show_card(&mut self, create: bool, email: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.create_mode = create;
        self.email_open = email;
        self.message = None;
        if email {
            self.email.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Mot de passe affiché en clair, ou masqué.
    fn toggle_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_password = !self.show_password;
        let masked = !self.show_password;
        for f in [&self.password, &self.confirm] {
            f.update(cx, |s, cx| s.set_masked(masked, window, cx));
        }
        cx.notify();
    }

    /// Les mots de passe saisis ne restent pas dans les champs une fois envoyés.
    fn clear_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for f in [&self.password, &self.confirm] {
            f.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
    }

    /// Connexion ou inscription par e-mail et mot de passe.
    fn submit_email(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.email_open {
            return;
        }
        let create = self.create_mode;
        let email = self.email.read(cx).value().trim().to_string();
        let password = self.password.read(cx).value().to_string();
        let problem = if !email.contains('@') {
            Some("Saisissez votre adresse e-mail.")
        } else if create && password.chars().count() < 10 {
            Some("Mot de passe : 10 caractères au moins.")
        } else if create && *self.confirm.read(cx).value() != *password {
            Some("Les deux mots de passe ne sont pas identiques.")
        } else if password.is_empty() {
            Some("Saisissez votre mot de passe.")
        } else {
            None
        };
        if let Some(m) = problem {
            self.message = Some((m.into(), true));
            cx.notify();
            return;
        }
        self.login = !create;
        let f = self.services.account.password(email, password, create);
        self.run("email", f, cx, Self::signed_in);
    }

    fn signed_in(&mut self, r: Result<crate::services::SignedIn, String>, window: &mut Window, cx: &mut Context<Self>) {
        match r {
            // compte créé, l'administrateur doit l'accepter : l'écran l'explique (la liaison se rouvre sur ce compte)
            Ok(s) if s.pending => {
                self.message = None;
                self.clear_password(window, cx);
                // connexion rapide depuis la bienvenue : l'attente de l'accord s'explique sur l'écran du compte
                if self.screen() == Screen::Welcome {
                    let to = SCREENS.iter().position(|s| *s == Screen::Account).unwrap_or(1);
                    self.go(to, window, cx);
                }
            }
            Ok(s) => {
                let addr = s.email;
                self.profile.account = Some(addr);
                self.clear_password(window, cx);
                // compte existant : pas de questions, la sortie animée tout de suite
                if self.login {
                    return self.discover(cx);
                }
                // inscription depuis la bienvenue : le compte est fait, droit aux questions
                if self.screen() == Screen::Welcome {
                    let to = SCREENS.iter().position(|s| *s == Screen::Name).unwrap_or(2);
                    return self.go(to, window, cx);
                }
                self.next(window, cx);
            }
            Err(e) => self.message = Some((e, true)),
        }
    }

    /// Demande le micro : macOS affiche sa fenêtre à la première ouverture. Tant qu'il n'a pas répondu (ou s'il a
    /// refusé), le micro ne livre que des zéros ; le premier vrai son vaut autorisation.
    fn ask_mic(&mut self, cx: &mut Context<Self>) {
        self.mic = MicState::Asking;
        self.message = None;
        let (mic, mut rx) = match akastan_voice::audio::Mic::open() {
            Ok(m) => m,
            Err(e) => {
                self.mic = MicState::Denied;
                self.message = Some((format!("Micro introuvable ({e})."), true));
                cx.notify();
                return;
            }
        };
        self._mic_probe = Some(cx.spawn(async move |this, cx| {
            let _mic = mic; // fermé à la fin de la vérification
            let start = Instant::now();
            let mut granted = false;
            while start.elapsed() < Duration::from_secs(8) {
                match rx.recv().await {
                    Some(b) if b.iter().any(|s| *s != 0.0) => {
                        granted = true;
                        break;
                    }
                    Some(_) => {}
                    None => break,
                }
            }
            let _ = this.update(cx, |w, cx| {
                w.mic = if granted { MicState::Granted } else { MicState::Denied };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// « Découvrir Alfred » : réglages envoyés au noyau, puis la fenêtre se replie vers le demi-cercle d'Alfred.
    fn discover(&mut self, cx: &mut Context<Self>) {
        self.profile.done = true;
        self.profile.step = 0;
        self.profile.save();
        self.closing = Some(Instant::now());
        if self.backend.is_some()
            && let Err(e) = crate::autostart::set(true)
        {
            eprintln!("akastan : ouverture automatique : {e}");
        }
        if let Some(b) = &self.backend
            && b.state.borrow().connected
        {
            let remote = b.remote.clone();
            let profile = self.profile.clone();
            cx.background_spawn(async move {
                if let Ok(Response::Settings { settings, .. }) = remote.call(Request::Settings).await {
                    let mut s = *settings;
                    let call = profile.call();
                    if !call.is_empty() {
                        s.general.user_name = call;
                    }
                    if profile.phone_verified
                        && let Some(n) = &profile.phone
                    {
                        s.phone.mobile_to = n.clone();
                    }
                    if s.validate().is_ok() {
                        let _ = remote.call(Request::PutSettings { settings: Box::new(s) }).await;
                    }
                }
                let _ = remote.call(Request::Onboarded).await;
            })
            .detach();
        }
        cx.notify();
    }

    // -------------------------------------------------------------- écrans

    fn screen_view(&mut self, i: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let col = || div().flex().flex_col().gap(px(S3)).w_full();
        let head = |t: &str, sub: &str| {
            div()
                .flex()
                .flex_col()
                .gap(px(S3))
                .mb(px(S6))
                .child(display(t.to_string(), 38.0, p).font_weight(FontWeight::MEDIUM).text_color(gpui_kit::rgb(0xf4f4f6)))
                .child(text(sub.to_string(), TypeStyle { size: 17.0, line: 26.0 }, alpha(gpui_kit::rgb(0xffffff), 0.55)))
        };
        // verre fumé très fin : champs, cartes et groupes flottent sur le fond
        let (glass, glass_line) = (alpha(gpui_kit::rgb(0xffffff), 0.05), alpha(gpui_kit::rgb(0xffffff), 0.12));
        let field = move |state: &Entity<InputState>, focused: bool, p: &Palette| field(state, focused, p).h(px(54.0)).px(px(18.0)).text_size(px(18.0)).bg(glass).border_color(if focused { p.accent } else { glass_line });
        let choice_card = move |id: String, label: &'static str, detail: Option<&str>, selected: bool, p: &Palette| {
            choice_card(id, label, detail, selected, p).when(!selected, |d| d.bg(glass).border_color(glass_line))
        };
        let group = move |rows: Vec<AnyElement>, p: &Palette| group(rows, p).bg(glass).border_color(glass_line);
        let secondary_button = move |id: &'static str, label: &'static str, p: &Palette| secondary_button(id, label, p).h(px(50.0)).bg(glass).border_color(glass_line);
        let busy = self.busy;
        match SCREENS[i] {
            Screen::Welcome => {
                // la carte entre en fondu (et monte de 10 px) juste après l'onde de la goutte
                let t = if self.intro_done { f32::MAX } else { self.opened.elapsed().as_secs_f32() };
                // la carte sort de l'eau à la fin de l'onde de la goutte
                let k = if t == f32::MAX { 1.0 } else { ((t - (crate::drop_intro::TOTAL - 0.9)) / 0.6).clamp(0.0, 1.0) };
                let k = 1.0 - (1.0 - k).powi(3);
                let white = gpui_kit::rgb(0xffffff);
                let ink = gpui_kit::rgb(0xededf0);
                let st = self.link();
                let (google, discord) = self.sso.unwrap_or((false, false));
                // appareil déjà relié : la carte reste en place pendant que la liaison se rouvre (après une connexion,
                // elle se rouvre sur le compte) ; « Rejoindre le serveur » seulement pour un appareil pas encore relié
                let ready = st.connected || st.paired || self.backend.is_none();
                let create = self.create_mode;
                // bouton de verre sombre, pleine largeur, icône à gauche
                let glass_button = |id: &'static str, label: &'static str, icon: Brand, running: bool| {
                    div()
                        .id(id)
                        .w_full()
                        .h(px(44.0))
                        .px(px(14.0))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .rounded(px(10.0))
                        .bg(alpha(white, 0.06))
                        .border(px(1.0))
                        .border_color(alpha(white, 0.10))
                        .text_color(ink)
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .role(gpui_kit::Role::Button)
                        .aria_label(label)
                        .cursor_pointer()
                        .hover(|s| s.bg(alpha(gpui_kit::rgb(0xffffff), 0.11)).border_color(alpha(gpui_kit::rgb(0xffffff), 0.18)))
                        .active(|s| s.top(px(1.0)))
                        .when(running, |d| d.opacity(0.55))
                        .child(brand_icon(icon, 18.0))
                        .child(div().flex_1().child(label))
                };
                // bouton principal : blanc cassé, net, sans halo
                let primary_button = |id: &'static str, label: &'static str, enabled: bool| {
                    div()
                        .id(id)
                        .w_full()
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.0))
                        .bg(gpui_kit::rgb(0xe9e9ec))
                        .text_color(gpui_kit::rgb(0x111114))
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .role(gpui_kit::Role::Button)
                        .aria_label(label)
                        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(gpui_kit::rgb(0xffffff))).active(|s| s.top(px(1.0))))
                        .when(!enabled, |d| d.opacity(0.5))
                        .child(label)
                };
                // onglets discrets : Se connecter / Créer un compte
                let tab = |id: &'static str, label: &'static str, on: bool, to_create: bool, cx: &mut Context<Self>| {
                    div()
                        .id(id)
                        .flex_1()
                        .h(px(32.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.0))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .role(gpui_kit::Role::Tab)
                        .aria_label(label)
                        .when(on, |d| d.bg(alpha(gpui_kit::rgb(0xffffff), 0.10)).text_color(gpui_kit::rgb(0xf4f4f6)))
                        .when(!on, |d| d.text_color(alpha(gpui_kit::rgb(0xffffff), 0.55)).cursor_pointer().hover(|s| s.text_color(gpui_kit::rgb(0xf4f4f6))))
                        .child(label)
                        .on_click(cx.listener(move |w, _: &ClickEvent, window, cx| {
                            let open = w.email_open;
                            w.show_card(to_create, open, window, cx);
                        }))
                };
                let tabs = div()
                    .w_full()
                    .p(px(3.0))
                    .flex()
                    .gap(px(3.0))
                    .rounded(px(10.0))
                    .bg(alpha(gpui_kit::rgb(0x000000), 0.25))
                    .child(tab("welcome-tab-in", "Se connecter", !create, false, cx))
                    .child(tab("welcome-tab-up", "Créer un compte", create, true, cx));
                let mut body = div().w_full().flex().flex_col().gap(px(10.0));
                if ready {
                    for (id, label, with, icon, on) in [("welcome-google", "Continuer avec Google", SignIn::Google, Brand::Google, google), ("welcome-discord", "Continuer avec Discord", SignIn::Discord, Brand::Discord, discord)] {
                        if !on {
                            continue;
                        }
                        body = body.child(glass_button(id, label, icon, busy == Some(id)).on_click(cx.listener(move |w, _: &ClickEvent, _, cx| {
                            if w.busy.is_some() {
                                return;
                            }
                            // connexion : compte existant, droit au HUD ; inscription : les questions ensuite
                            w.login = !w.create_mode;
                            let f = w.services.account.sign_in(with);
                            w.run(id, f, cx, Self::signed_in);
                        })));
                    }
                    if self.email_open {
                        let input = move |state: &Entity<InputState>, p: &Palette| {
                            field(state, false, p).w_full().h(px(42.0)).px(px(14.0)).text_size(px(14.0)).bg(alpha(gpui_kit::rgb(0x000000), 0.28)).border_color(alpha(gpui_kit::rgb(0xffffff), 0.12)).rounded(px(10.0))
                        };
                        let eye = div()
                            .id("welcome-eye")
                            .absolute()
                            .right(px(10.0))
                            .top(px(11.0))
                            .size(px(20.0))
                            .cursor_pointer()
                            .role(gpui_kit::Role::Button)
                            .aria_label(if self.show_password { "Masquer le mot de passe" } else { "Afficher le mot de passe" })
                            .child(brand_icon(if self.show_password { Brand::EyeOff } else { Brand::Eye }, 20.0))
                            .on_click(cx.listener(|w, _: &ClickEvent, window, cx| w.toggle_password(window, cx)));
                        let running = busy == Some("email");
                        let label = if running { "Un instant…" } else if create { "Créer le compte" } else { "Se connecter" };
                        body = body.child(div().h(px(1.0)).my(px(4.0)).bg(alpha(white, 0.08))).child(input(&self.email, p)).child(div().relative().child(input(&self.password, p)).child(eye));
                        if create {
                            body = body.child(input(&self.confirm, p)).child(text("10 caractères au moins. Sans courriel de vérification, l'administrateur valide le compte si besoin.", TypeStyle { size: 12.0, line: 17.0 }, alpha(white, 0.5)));
                        }
                        body = body
                            .child(primary_button("welcome-email-go", label, !running).when(!running, |b| b.on_click(cx.listener(|w, _: &ClickEvent, window, cx| w.primary(window, cx)))))
                            .child(div().flex().justify_center().child(later_link("welcome-email-close", "Autres options", p).on_click(cx.listener(|w, _: &ClickEvent, window, cx| {
                                let c = w.create_mode;
                                w.show_card(c, false, window, cx);
                            }))));
                    } else {
                        body = body.child(glass_button("welcome-email", "Continuer avec un e-mail", Brand::Mail, false).on_click(cx.listener(|w, _: &ClickEvent, window, cx| {
                            let c = w.create_mode;
                            w.show_card(c, true, window, cx);
                        })));
                    }
                } else {
                    // pas encore de serveur : on le rejoint d'abord (écran du compte)
                    body = body.child(primary_button("welcome-join", "Rejoindre le serveur", true).on_click(cx.listener(|w, _: &ClickEvent, window, cx| {
                        if w.create_mode {
                            w.login = false;
                            w.primary(window, cx);
                        } else {
                            w.start_login(window, cx);
                        }
                    })));
                }
                if let Some((m, err)) = &self.message {
                    body = body.child(text(m.clone(), CAPTION, if *err { p.warning } else { p.success }));
                }
                let mut card = div()
                    .relative()
                    .w_full()
                    .p(px(24.0))
                    .flex()
                    .flex_col()
                    .gap(px(18.0))
                    .rounded(px(20.0))
                    .bg(gpui_kit::rgba(0x0e1018a6))
                    .border(px(1.0))
                    .border_color(alpha(white, 0.08))
                    .shadow(vec![BoxShadow { color: gpui_kit::rgba(0x00000073).into(), offset: point(px(0.0), px(24.0)), blur_radius: px(60.0), spread_radius: px(0.0), inset: false }])
                    // fine bordure lumineuse en haut
                    .child(div().absolute().top_0().left(px(20.0)).right(px(20.0)).h(px(1.0)).bg(linear_gradient(90.0, linear_color_stop(alpha(white, 0.0), 0.0), linear_color_stop(alpha(white, 0.30), 0.5))))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(text("Bonjour, je suis Alfred.", TypeStyle { size: 22.0, line: 28.0 }, gpui_kit::rgb(0xf6f6f8)).font_weight(FontWeight::SEMIBOLD))
                            .child(text(if create { "Votre majordome, sur votre Mac. Créons votre compte." } else { "Heureux de vous revoir." }, TypeStyle { size: 14.0, line: 20.0 }, alpha(white, 0.6))),
                    )
                    .child(tabs)
                    .child(body);
                // serveur : discret, en pied de carte, absent si le service informatique l'a verrouillé
                if self.backend.is_some() && !st.paired && !self.locked() {
                    let d = self.default_server();
                    let label = if d.is_empty() { "Choisir le serveur".to_string() } else { format!("Serveur : {d} · changer") };
                    card = card.child(div().flex().justify_center().child(later_link("welcome-server", label, p).on_click(cx.listener(|w, _: &ClickEvent, window, cx| {
                        w.custom_server = true;
                        w.start_login(window, cx);
                    }))));
                }
                div().relative().top(px(10.0 * (1.0 - k))).opacity(k).child(card).into_any_element()
            }
            Screen::Name => {
                let current = self.ambience.read(cx).current();
                let swatches = div().mt(px(S6)).flex().items_center().gap(px(S3)).child(text("Ambiance", TypeStyle { size: 13.0, line: 18.0 }, alpha(gpui_kit::rgb(0xffffff), 0.45)).mr(px(S1))).children(AMBIENCES.iter().enumerate().map(|(i, (label, color))| {
                    let on = i == current;
                    div()
                        .id(("ob-ambience", i))
                        .size(px(26.0))
                        .p(px(3.0))
                        .rounded_full()
                        .border(px(1.5))
                        .border_color(if on { alpha(gpui_kit::rgb(0xffffff), 0.85) } else { gpui_kit::rgba(0x0000_0000) })
                        .cursor_pointer()
                        .aria_label(*label)
                        .child(div().size_full().rounded_full().bg(gpui_kit::rgb(*color)))
                        .on_click(cx.listener(move |w, _: &ClickEvent, _, cx| {
                            w.ambience.update(cx, |a, cx| a.set(i, cx));
                            w.profile.ambience = i as u8;
                            w.profile.save();
                            cx.notify();
                        }))
                })).child(text(AMBIENCES[current].0, TypeStyle { size: 13.0, line: 18.0 }, alpha(gpui_kit::rgb(0xffffff), 0.6)).ml(px(S1)));
                col().child(head("Comment vous appelez-vous ?", "Votre prénom suffit.")).child(field(&self.name, true, p)).child(swatches).into_any_element()
            }
            Screen::Address => {
                let name = if self.profile.name.is_empty() { "Marie".to_string() } else { self.profile.name.clone() };
                col()
                    .child(head("Comment dois-je m'adresser à vous ?", "Vous pourrez changer ce choix dans les Réglages."))
                    .child(div().flex().flex_col().gap(px(S2)).children(Address::ALL.into_iter().map(|a| {
                        let sample = format!("« Bonjour {} »", a.call(&name));
                        choice_card(format!("ob-form-{a:?}"), a.label(), Some(sample.as_str()), self.profile.address == Some(a), p).on_click(cx.listener(move |w, _: &ClickEvent, _, cx| {
                            w.profile.address = Some(a);
                            w.profile.save();
                            cx.notify();
                        }))
                    })))
                    .into_any_element()
            }
            Screen::Account => {
                let st = self.link();
                let live = self.backend.is_some();
                let mut c = if self.login {
                    col().child(head("Content de vous revoir", "Connectez-vous : votre Alfred, vos réglages et votre mémoire vous attendent sur le serveur."))
                } else {
                    col().child(head("Votre compte Akastan", "Chacun de la famille a le sien, et son propre Alfred. Votre voix, elle, ne quitte jamais cet ordinateur."))
                };
                if let Some(a) = &self.profile.account {
                    c = c.child(text(format!("✓ Connecté : {a}"), BODY, p.success));
                } else if live && !st.identity_alert.is_empty() {
                    // empreinte changée : bloqué, sauf confirmation explicite (serveur réinstallé)
                    let domain = st.identity_alert.clone();
                    c = c
                        .child(body(format!("⚠ L'identité du serveur {domain} a changé."), p).font_weight(FontWeight::MEDIUM))
                        .child(caption("Par sécurité, je ne m'y connecte plus. Si l'administrateur vient de réinstaller le serveur, acceptez la nouvelle empreinte ; sinon, n'allez pas plus loin et prévenez-le.", p))
                        .child(div().flex().child(secondary_button("ob-trust", "Accepter la nouvelle empreinte", p).on_click(cx.listener(move |w, _: &ClickEvent, _, cx| {
                            w.join_server(domain.clone(), true, cx);
                        }))));
                } else if live && !st.paired {
                    let d = self.default_server();
                    if !d.is_empty() && !self.custom_server {
                        let who = if self.managed.is_some() { "Serveur de votre entreprise" } else { "Serveur" };
                        c = c.child(body(format!("{who} : {d}"), p)).when(!self.locked(), |c| {
                            c.child(div().flex().child(later_link("ob-custom", "Serveur d'entreprise ou personnalisé", p).on_click(cx.listener(|w, _: &ClickEvent, window, cx| {
                                w.custom_server = true;
                                w.server.read(cx).focus_handle(cx).focus(window, cx);
                                cx.notify();
                            }))))
                        });
                    } else {
                        let typed = self.server.read(cx).value().trim().to_lowercase();
                        let hint = match &self.from_link {
                            Some(l) if *l == typed => "Reçu par un lien d'invitation : vérifiez l'adresse, puis « Rejoindre le serveur ».",
                            _ => "L'adresse donnée par votre administrateur, ou une invitation reçue.",
                        };
                        c = c.child(field(&self.server, true, p)).child(caption(hint, p));
                        if !d.is_empty() {
                            c = c.child(div().flex().child(later_link("ob-default", "Serveur par défaut", p).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                                w.custom_server = false;
                                cx.notify();
                            }))));
                        }
                    }
                } else if live && !st.connected {
                    c = c.child(caption(if st.problem.is_empty() { "Connexion au serveur…".to_string() } else { st.problem.clone() }, p));
                } else if self.pending() {
                    let who = st.account.as_ref().map(|a| a.email.clone()).unwrap_or_default();
                    c = c
                        .child(text("Compte créé, en attente de validation par l'administrateur.", BODY, p.text).font_weight(FontWeight::MEDIUM))
                        .child(caption(format!("{who} attend son accord. Je vérifie de moi-même et je continue dès qu'il accepte ; vous pouvez aussi fermer et revenir plus tard, je reprendrai ici."), p));
                } else {
                    // une seule carte de connexion (Google, Discord, e-mail) : celle de la bienvenue
                    c = c.child(caption("Serveur rejoint. Connectez-vous ou créez votre compte sur la carte de connexion.", p));
                }
                c.into_any_element()
            }
            Screen::Mic => {
                let c = col().child(head("Pour vous entendre, j'ai besoin du micro.", "Votre voix est comprise sur ce Mac ; le son n'est jamais envoyé."));
                match self.mic {
                    MicState::Granted => c.child(text("✓ Micro autorisé.", BODY, p.success)),
                    MicState::Asking => c.child(caption("Répondez à la fenêtre de macOS, puis dites quelques mots…", p)),
                    MicState::Denied => c
                        .child(body("Le micro semble bloqué.", p).font_weight(FontWeight::MEDIUM))
                        .child(caption("Ouvrez les Réglages du Mac, puis cochez « Akastan » dans Confidentialité et sécurité → Micro. Vous pouvez aussi continuer et le faire plus tard.", p))
                        .child(div().flex().child(secondary_button("ob-mic-prefs", "Ouvrir les Réglages du Mac", p).on_click(|_: &ClickEvent, _, _| {
                            let _ = std::process::Command::new("open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone").spawn();
                        }))),
                    MicState::Unknown => c.child(caption("macOS va vous demander l'autorisation : choisissez « Autoriser ».", p)),
                }
                .into_any_element()
            }
            Screen::Voice => col()
                .child(head("Apprenons votre voix", "Trois phrases à lire, environ 45 secondes. Ensuite, je ne répondrai qu'à vous."))
                .child(panel(RADIUS_PANEL, p).p(px(S6)).bg(glass).border_color(glass_line).child(self.calib.clone()))
                .into_any_element(),
            Screen::Mail => {
                let rows: Vec<AnyElement> = MailProvider::ALL
                    .into_iter()
                    .map(|prov| {
                        let linked: Vec<String> = self.profile.mails.iter().filter(|m| m.provider == prov).map(|m| m.address.clone()).collect();
                        let key: &'static str = match prov {
                            MailProvider::Google => "mail-google",
                            MailProvider::Microsoft => "mail-ms",
                            MailProvider::ICloud => "mail-icloud",
                            MailProvider::Other => "mail-other",
                        };
                        let running = busy == Some(key);
                        let icon = div().size(px(36.0)).flex_none().flex().items_center().justify_center().rounded(px(8.0)).bg(p.surface_hover).border(px(BORDER)).border_color(p.line).map(|d| match prov {
                            MailProvider::Google => d.child(brand_icon(Brand::Google, 20.0)),
                            MailProvider::Microsoft => d.child(brand_icon(Brand::Microsoft, 20.0)),
                            MailProvider::ICloud => d.child(brand_icon(Brand::ICloud, 20.0)),
                            MailProvider::Other => d.text_size(px(16.0)).text_color(p.text_secondary).child("@"),
                        });
                        div()
                            .min_h(px(64.0))
                            .px(px(S4))
                            .py(px(S2))
                            .flex()
                            .items_center()
                            .gap(px(S3))
                            .child(icon)
                            .child(div().flex_1().flex().flex_col().gap(px(2.0)).child(body(prov.label(), p).font_weight(FontWeight::MEDIUM)).child(if linked.is_empty() { caption("Pas encore connecté", p) } else { text(format!("✓ {}", linked.join(" · ")), CAPTION, p.success) }))
                            .child(secondary_button(key, if running { "Connexion…" } else if linked.is_empty() { "Connecter" } else { "Ajouter" }, p).h(px(34.0)).px(px(S4)).on_click(cx.listener(move |w, _: &ClickEvent, _, cx| {
                                let f = w.services.mail.connect(prov);
                                w.run(key, f, cx, move |w, r, _, _| match r {
                                    Ok(address) => {
                                        if !w.profile.mails.iter().any(|m| m.address == address) {
                                            w.profile.mails.push(MailAccount { provider: prov, address });
                                        }
                                    }
                                    Err(e) => w.message = Some((e, true)),
                                });
                            })))
                            .into_any_element()
                    })
                    .collect();
                col()
                    .child(head("Vos e-mails et votre agenda", "Je les lis pour vous prévenir de l'important. Je n'envoie rien sans votre accord."))
                    .child(group(rows, p))
                    .child(caption("La connexion s'ouvre dans votre navigateur.", p))
                    .into_any_element()
            }
            Screen::Phone => {
                let verified = self.profile.phone_verified && self.profile.phone == international(&self.phone.read(cx).value());
                col()
                    .child(head("Je peux vous appeler", "Quand vous n'êtes pas devant l'ordinateur, pour ce qui ne peut pas attendre."))
                    .child(
                        div()
                            .flex()
                            .gap(px(S2))
                            .child(div().h(px(FIELD)).px(px(S3)).flex().items_center().rounded(px(RADIUS_CONTROL)).bg(p.surface_fill()).border(px(BORDER)).border_color(glass_line).bg(glass).h(px(54.0)).px(px(18.0)).text_size(px(18.0)).text_color(p.text_secondary).child("+33"))
                            .child(field(&self.phone, true, p).flex_1()),
                    )
                    .when(!verified && self.code_for.is_some() && self.code_for == international(&self.phone.read(cx).value()), |c| {
                        c.child(field(&self.code, false, p)).child(div().flex().child(later_link("phone-resend", "Renvoyer le code", p).on_click(cx.listener(|w, _: &ClickEvent, _, cx| {
                            if let Some(n) = w.code_for.clone() {
                                w.send_code(n, cx);
                            }
                        }))))
                    })
                    .child(caption(if verified { "✓ Numéro enregistré." } else { "Le numéro de votre portable, pour les urgences. Un code par SMS le vérifie si le serveur en envoie." }, p))
                    .when(verified, |c| {
                        c.child(div().flex().child(later_link("phone-try", "M'appeler pour essayer", p).on_click(cx.listener(|w, _: &ClickEvent, _, cx| w.try_call(cx)))))
                    })
                    .into_any_element()
            }
            // dessiné à part : titre, Carte Compagnon recentrée et bouton
            Screen::Ready => div().into_any_element(),
        }
    }

    /// Libellé du bouton principal, et s'il est actif.
    fn primary_label(&self, cx: &App) -> (&'static str, bool) {
        if let Some(b) = self.busy {
            return (
                match b {
                    "call" => "Appel en cours…",
                    "sms" => "Envoi du code…",
                    "verify" => "Vérification…",
                    "join" => "Connexion au serveur…",
                    "email" => "Un instant…",
                    "check" => "Vérification…",
                    _ => "Un instant…",
                },
                false,
            );
        }
        match self.screen() {
            Screen::Welcome => ("Créer un compte", true),
            Screen::Name => ("Continuer", !self.name.read(cx).value().trim().is_empty()),
            Screen::Address => ("Continuer", self.profile.address.is_some()),
            Screen::Account if self.profile.account.is_some() => ("Continuer", true),
            Screen::Account if self.backend.is_some() && !self.link().identity_alert.is_empty() => ("Serveur bloqué", false),
            Screen::Account if self.backend.is_some() && !self.link().paired => ("Rejoindre le serveur", !self.default_server().is_empty() && !self.custom_server || !self.server.read(cx).value().trim().is_empty()),
            Screen::Account if self.backend.is_some() && !self.link().connected => ("Connexion au serveur…", false),
            Screen::Account if self.pending() => ("Vérifier maintenant", true),
            Screen::Account if self.accounts_required() => ("Se connecter", true),
            Screen::Account => ("Plus tard", true),
            Screen::Mic => match self.mic {
                MicState::Granted => ("Continuer", true),
                MicState::Asking => ("Continuer", true),
                MicState::Denied => ("Réessayer", true),
                MicState::Unknown => ("Autoriser le micro", true),
            },
            Screen::Voice if self.profile.voice_enrolled.is_some() => ("Continuer", true),
            Screen::Voice => ("Je suis prêt", !self.calib.read(cx).listening()),
            Screen::Mail => ("Continuer", true),
            Screen::Phone => {
                let n = international(&self.phone.read(cx).value());
                if n.is_some() && self.profile.phone_verified && self.profile.phone == n {
                    ("Continuer", true)
                } else if n.is_some() && self.code_for == n {
                    ("Vérifier le code", true)
                } else {
                    ("Valider le numéro", n.is_some())
                }
            }
            Screen::Ready => ("Découvrir Alfred", true),
        }
    }
}

/// Marque d'Alfred (logos, filigrane) : l'onde officielle, complète et au repos, en petit. `scale` 1 = 120 px de
/// large ; `phase` décale l'ondulation. `breath` est gardé pour les appels existants (sans effet).
pub(crate) fn alfred_mark(p: &Palette, scale: f32, breath: f32, phase: f32) -> impl IntoElement {
    let _ = breath;
    let accent = p.accent;
    let w = 120.0 * scale;
    div().w(px(w)).h(px((w * 0.5).max(12.0))).relative().child(
        gpui_kit::canvas(|_, _, _| {}, move |b, _, window, _| crate::step_wave::paint_wave(window, b, crate::step_wave::Look::rest(1.3 + phase, accent)))
            .absolute()
            .inset_0(),
    )
}

/// Serveur fixé à la compilation (`AKASTAN_DEFAULT_SERVER`), vide sinon.
fn transport_default() -> &'static str {
    akastan_link::transport::DEFAULT_SERVER
}

/// Largeur de la colonne des questions (étapes), à gauche de la Carte Compagnon.
const STEP_COLUMN: f32 = 500.0;

/// Liste des étapes 1 à 9 du rail de gauche : faites (✓), en cours (blanc), à venir (discrètes).
/// `acked` : étape tout juste validée et secondes écoulées ; sa coche entre avec un micro-zoom tendu (0,6 à 1,0 en
/// 220 ms, ressort) et une lueur de la teinte qui s'estompe en 350 ms.
fn step_list(current: usize, acked: (usize, f32), tint: Rgba) -> impl IntoElement {
    let white = gpui_kit::rgb(0xffffff);
    div().flex().flex_col().gap(px(2.0)).children(SCREENS.iter().enumerate().skip(1).map(move |(i, s)| {
        let (mark, mark_color, label_color, weight) = if i < current {
            ("✓", alpha(white, 0.55), alpha(white, 0.55), FontWeight::NORMAL)
        } else if i == current {
            ("●", gpui_kit::rgb(0xf4f4f6), gpui_kit::rgb(0xf4f4f6), FontWeight::MEDIUM)
        } else {
            ("·", alpha(white, 0.22), alpha(white, 0.32), FontWeight::NORMAL)
        };
        div()
            .h(px(32.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .rounded(px(8.0))
            .when(i == current, |d| d.bg(alpha(white, 0.06)))
            .child({
                let (fresh, since) = (i == acked.0 && i < current && acked.1 < 0.35, acked.1);
                let k = (since / 0.22).clamp(0.0, 1.0);
                let scale = if fresh && k < 1.0 { 0.6 + 0.4 * (1.0 - (-6.0 * k).exp() * ((10.0 * k).cos() + 0.6 * (10.0 * k).sin())) } else { 1.0 };
                let glow = if fresh { 1.0 - (since / 0.35).clamp(0.0, 1.0) } else { 0.0 };
                div()
                    .relative()
                    .w(px(14.0))
                    .flex()
                    .justify_center()
                    .when(glow > 0.0, |d| {
                        d.child(div().absolute().left(px(1.0)).top(px(1.0)).size(px(12.0)).rounded_full().shadow(vec![BoxShadow {
                            color: alpha(tint, 0.85 * glow).into(),
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(14.0),
                            spread_radius: px(2.0),
                            inset: false,
                        }]))
                    })
                    .text_size(px(if i == current { 8.0 } else { 12.0 * scale }))
                    .text_color(if glow > 0.0 { mix(mark_color, mix(tint, white, 0.5), glow) } else { mark_color })
                    .child(mark)
            })
            .child(div().text_size(px(13.5)).line_height(px(18.0)).font_weight(weight).text_color(label_color).child(s.label()))
    }))
}

/// Grand titre d'écran, serré.
fn display(t: impl Into<gpui_kit::SharedString>, size: f32, p: &Palette) -> gpui_kit::Div {
    text(t, TypeStyle { size, line: size * 1.15 }, p.text).font_weight(FontWeight::SEMIBOLD)
}

/// Noir profond du parcours.
const DEEP_BG: u32 = 0x08080c;
/// Durée de la sortie.
const EXIT: f32 = 2.4;

/// Avancement de la sortie à l'instant `x` (secondes ; négatif hors sortie). Trois temps :
/// 1. 0-550 ms : reflet diagonal sur la carte, halo qui monte ; tout le reste s'efface (380 ms, caméra 1,0 à 1,05).
/// 2. 550-1700 ms : la carte se condense dans l'onde (480 ms) ; à 750 ms, une grande onde douce part du centre
///    (950 ms, expo) ; le fond sombre devient transparent derrière elle, en douceur jusqu'à 2250 ms.
/// 3. 1250-2400 ms : l'onde monte au HUD (850 ms, amorti doux), pulsation à l'arrivée (2000-2400 ms), fermeture.
#[derive(Clone, Copy)]
struct Exit {
    /// Rail, textes et boutons : opacité (1 à 0) et caméra (1,0 à 1,05).
    chrome: f32,
    zoom: f32,
    /// Reflet diagonal sur la carte (0 à 1, négatif : aucun) et montée du halo (0, 1, 0).
    shimmer: f32,
    boost: f32,
    /// Condensation de la carte dans l'onde, 0 à 1.
    condense: f32,
    /// Onde portail, 0 à 1 (expo ease-out), et transparence du fond qui la suit, 0 à 1.
    portal: f32,
    reveal: f32,
    /// Ascension vers le HUD, 0 à 1, et sa vitesse (pour la traînée), 0 à ~1,5.
    rise: f32,
    rise_v: f32,
    /// Pulsation de prise de poste à l'arrivée (négatif : aucune ; 0 à 1).
    pulse: f32,
}

impl Exit {
    const NONE: Self = Self { chrome: 1.0, zoom: 1.0, shimmer: -1.0, boost: 0.0, condense: 0.0, portal: 0.0, reveal: 0.0, rise: 0.0, rise_v: 0.0, pulse: -1.0 };

    fn at(x: f32, reduce: bool) -> Self {
        if x < 0.0 || reduce {
            return Self::NONE;
        }
        let k = |a: f32, len: f32| ((x - a) / len).clamp(0.0, 1.0);
        let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
        let expo = |t: f32| if t >= 1.0 { 1.0 } else { (1.0 - 2f32.powf(-10.0 * t)) / (1.0 - 2f32.powf(-10.0)) };
        // ease-in-out tendu (quartique)
        let tense = |t: f32| if t < 0.5 { 8.0 * t.powi(4) } else { 1.0 - (-2.0 * t + 2.0).powi(4) / 2.0 };
        let c = k(0.0, 0.38);
        let sh = k(0.0, 0.55);
        // montée : départ doux, arrivée très amortie
        let r = k(1.25, 0.85);
        let rise_at = |t: f32| 1.0 - (1.0 - t.powf(1.6)).powi(3);
        let rise = rise_at(r);
        let rise_v = if r <= 0.0 || r >= 1.0 { 0.0 } else { (rise_at((r + 0.02).min(1.0)) - rise_at((r - 0.02).max(0.0))) / 0.04 / 2.2 };
        Self {
            chrome: 1.0 - smooth(c),
            zoom: 1.0 + 0.05 * (1.0 - (1.0 - c).powi(2)),
            shimmer: if x < 0.55 { sh } else { -1.0 },
            boost: (std::f32::consts::PI * sh).sin().max(0.0) * if x < 0.55 { 1.0 } else { 0.0 },
            condense: tense(k(0.55, 0.48)),
            portal: expo(k(0.75, 0.95)),
            reveal: smooth(k(0.8, 1.45)),
            rise,
            rise_v,
            pulse: if x >= 2.0 { k(2.0, 0.4) } else { -1.0 },
        }
    }
}

/// L'onde portail : un grand cercle très doux de la teinte d'ambiance (halo diffus en bandes d'opacité en cloche,
/// sans contour dur) et une fine crête lumineuse, du centre jusqu'aux coins.
fn exit_hole(ex: Exit, tint: Rgba, vw: f32, vh: f32) -> impl IntoElement {
    gpui_kit::canvas(|_, _, _| {}, move |b, _, window, _| {
        use gpui_kit::{BorderStyle, Corners, quad, size};
        if ex.portal <= 0.0 || ex.portal >= 1.0 {
            return;
        }
        let (c0, c1) = (f32::from(b.origin.x) + vw / 2.0, f32::from(b.origin.y) + vh / 2.0);
        let r = ex.portal * ((vw * vw + vh * vh).sqrt() / 2.0 + 120.0);
        let fade = (1.0 - ex.portal).powf(0.6);
        let crest = mix(gpui_kit::rgb(0xffffff), tint, 0.35);
        let mut ring = |r_in: f32, w: f32, color: Rgba, a: f32| {
            if r_in < 0.0 || a * fade <= 0.003 {
                return;
            }
            let r_out = r_in + w;
            let bounds = Bounds { origin: point(px(c0 - r_out), px(c1 - r_out)), size: size(px(2.0 * r_out), px(2.0 * r_out)) };
            window.paint_quad(quad(bounds, Corners::all(px(r_out)), gpui_kit::transparent_black(), px(w), alpha(color, a * fade), BorderStyle::Solid));
        };
        // halo diffus : bandes de 16 px, plus large à l'intérieur (sillage) qu'à l'extérieur
        for i in -9i32..=3 {
            let d = i as f32 * 16.0;
            let spread = if i < 0 { 70.0 } else { 26.0 };
            ring(r + d - 8.0, 16.0, tint, 0.075 * (-(d / spread).powi(2)).exp());
        }
        ring(r - 1.0, 2.0, crest, 0.55);
    })
    .absolute()
    .inset_0()
}

/// Au-dessus de tout pendant la sortie : l'onde d'Alfred, au cœur de la carte qui s'y condense, puis qui monte
/// jusqu'au demi-cercle du HUD, en haut au centre, avec une traînée légère ; pulsation à l'arrivée.
fn exit_layer(ex: Exit, from: (f32, f32, f32), vw: f32, tint: Rgba, wave: Entity<StepWave>, wh: f32) -> impl IntoElement {
    use crate::step_wave::{HUD_WAVE_W, HUD_WAVE_Y};
    let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
    // arrivée : exactement l'onde du HUD (même place, même taille), sous le demi-cercle qui s'allume
    let (cx_, cy_) = (lerp(from.0, vw / 2.0, ex.rise), lerp(from.1, HUD_WAVE_Y, ex.rise));
    let w = lerp(lerp(from.2, 220.0, ex.condense), HUD_WAVE_W, ex.rise);
    let wave_o = 1.0;
    // le cœur s'allume pendant la condensation et s'éteint en montant
    let core = ex.condense * (1.0 - ex.rise);
    let pulse = if ex.pulse >= 0.0 { (std::f32::consts::PI * ex.pulse).sin() } else { 0.0 };
    let pr = 30.0 + 34.0 * ex.pulse.max(0.0);
    let trail_h = 160.0 * ex.rise_v.min(1.5);
    div()
        .absolute()
        .inset_0()
        // cœur lumineux de la teinte, derrière l'onde
        .when(core > 0.01, |d| {
            d.child(div().absolute().left(px(cx_ - w * 0.3)).top(px(cy_ - 30.0)).w(px(w * 0.6)).h(px(60.0)).rounded_full().shadow(vec![BoxShadow {
                color: alpha(tint, 0.55 * core).into(),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(90.0),
                spread_radius: px(10.0),
                inset: false,
            }]))
        })
        // traînée : un dégradé très léger sous l'onde, proportionnel à sa vitesse
        .when(trail_h > 2.0 && wave_o > 0.0, |d| {
            d.child(div().absolute().left(px(cx_ - w * 0.2)).top(px(cy_)).w(px(w * 0.4)).h(px(trail_h)).rounded(px(w * 0.2)).bg(linear_gradient(
                180.0,
                linear_color_stop(alpha(mix(tint, gpui_kit::rgb(0xffffff), 0.3), 0.16 * wave_o), 0.0),
                linear_color_stop(alpha(tint, 0.0), 1.0),
            )))
        })
        .child(div().absolute().left(px(cx_ - w / 2.0)).top(px(cy_ - wh / 2.0)).w(px(w)).opacity(wave_o).child(wave))
        // pulsation de prise de poste : un halo de la teinte qui respire une fois
        .when(pulse > 0.01, |d| {
            d.child(div().absolute().left(px(vw / 2.0 - pr)).top(px(crate::step_wave::HUD_WAVE_Y - pr)).size(px(2.0 * pr)).rounded_full().shadow(vec![BoxShadow {
                color: alpha(tint, 0.45 * pulse).into(),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(70.0),
                spread_radius: px(0.0),
                inset: false,
            }]))
        })
}

impl Render for Welcome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.dark_applied {
            crate::native::set_appearance(window, Some(true));
            self.dark_applied = true;
        }
        let p = Palette::dark();
        let reduce = cx.reduce_motion();

        // ouverture : la goutte, puis l'écran de bienvenue se pose au passage du front
        let t = self.opened.elapsed().as_secs_f32();
        if !self.intro_done && t >= crate::drop_intro::TOTAL {
            self.intro_done = true;
        }
        if !self.intro_done {
            window.request_animation_frame();
        }
        let chrome_in = if self.intro_done { 1.0 } else { crate::drop_intro::chrome(t) };

        // sortie, 750 ms : traversée (0-260 ms), ouverture sur le bureau (150-650 ms), verrouillage dans le HUD
        // (250-750 ms), puis la fenêtre ferme, déjà transparente : ni flash ni coupure
        let x = self.closing.map(|c| c.elapsed().as_secs_f32()).unwrap_or(-1.0);
        let exit_len = if reduce { 0.2 } else { EXIT };
        if self.closing.is_some() {
            if x > exit_len {
                if self.exit_test {
                    // essai (touche E) : retour au dernier écran pour rejouer
                    self.closing = None;
                    cx.notify();
                } else {
                    // sortie du plein écran d'abord : rend le Dock et la barre de menu
                    window.toggle_simple_fullscreen();
                    window.remove_window();
                }
                return div().into_any_element();
            }
            window.request_animation_frame();
        }
        let exiting = self.closing.is_some();
        let ex = Exit::at(if exiting { x } else { -1.0 }, reduce);
        let vanish = 1.0 - ex.reveal;

        // changement d'écran, en deux temps et jamais superposés : l'écran quitté s'efface (110 ms, glisse de
        // 10 px), puis le suivant entre (180 ms, depuis 14 px)
        const OUT: f32 = 0.11;
        const IN: f32 = 0.18;
        let st = if reduce { OUT + IN } else { self.switched.elapsed().as_secs_f32() };
        let ease = |k: f32| 1.0 - (1.0 - k.clamp(0.0, 1.0)).powi(3);
        let k_out = (st / OUT).clamp(0.0, 1.0);
        let k_in = ((st - OUT) / IN).clamp(0.0, 1.0);
        // progression d'ensemble (déplacement de la carte au dernier écran)
        let e = ease(st / (OUT + IN));
        if st < OUT + IN {
            window.request_animation_frame();
        } else {
            self.prev = None;
        }
        let current = self.index;
        let prev = self.prev.filter(|p| *p != current);
        let (cur_x, cur_o) = if prev.is_some() { (self.dir * 14.0 * (1.0 - ease(k_in)), ease(k_in)) } else { (0.0, 1.0) };
        let (prev_x, prev_o) = (-self.dir * 10.0 * ease(k_out), 1.0 - k_out * k_out * (3.0 - 2.0 * k_out));

        // l'accueil plein écran et les étapes se relaient de la même façon : sortie, puis entrée
        let scene_o = match (current, prev) {
            (0, Some(_)) => cur_o,
            (0, None) => 1.0,
            (_, Some(0)) => prev_o,
            _ => 0.0,
        };
        let steps_o = match (current, prev) {
            (0, Some(_)) => prev_o,
            (0, None) => 0.0,
            (_, Some(0)) => cur_o,
            _ => 1.0,
        };

        let screen = self.screen();
        let (label, enabled) = self.primary_label(cx);
        // l'onde de la carte s'enrichit d'une étape à l'autre jusqu'à la fin
        let richness = if current == 0 { 0.0 } else { 0.12 + 0.88 * (current - 1) as f32 / (SCREENS.len() - 2) as f32 };
        let mic = (screen == Screen::Voice).then(|| self.calib.clone());
        let tint_now = self.ambience.read(cx).tint();
        self.wave.update(cx, |w, cx| w.set(richness, mic, tint_now, cx));
        self.mark.update(cx, |w, cx| w.set(1.0, None, tint_now, cx));
        // à la sortie, l'onde prend la hauteur de celle du HUD en montant
        let wave_h = crate::step_wave::WAVE_H + (crate::step_wave::HUD_WAVE_H - crate::step_wave::WAVE_H) * ex.rise;
        // et prend le rendu lumineux du HUD en arrivant
        let wave_hud = ((ex.rise - 0.6) / 0.4).clamp(0.0, 1.0);
        self.wave.update(cx, |w, _| {
            w.height = wave_h;
            w.hud = wave_hud;
        });

        let message = self.message.clone();
        let white = gpui_kit::rgb(0xffffff);

        // ---------------------------------------------------------- fond
        // accueil : l'eau (Metal, sous la fenêtre, transparente à cet endroit) ; étapes : l'ambiance (deux masses
        // lumineuses qui dérivent, teinte au choix). Les deux se relaient en fondu.
        let vw = f32::from(window.viewport_size().width);
        let vh = f32::from(window.viewport_size().height);
        let ambience = div().absolute().inset_0().opacity(vanish * (1.0 - scene_o)).child(self.ambience.clone());
        // l'entrée de la carte s'anime image par image, puis plus rien ne bouge (aucun rendu continu)
        if scene_o > 0.01 && !self.intro_done && !reduce {
            window.request_animation_frame();
        }

        // ---------------------------------------------------------- accueil plein écran (écran 0)
        // monde violet de l'ouverture, peint tel quel sous la carte
        let world = self.backdrop.clone().map(|img| {
            div().absolute().inset_0().child(
                gpui_kit::canvas(|_, _, _| {}, move |b, _, window, _| {
                    let _ = window.paint_image(b, b, gpui_kit::Corners::default(), img.clone(), 0, false);
                })
                .size_full(),
            )
        });
        let scene = (scene_o > 0.01).then(|| {
            // haut de l'écran : sous l'encoche et la barre des menus (≈ 38 px), « Rejouer » et « Quitter » côte à côte
            let titlebar = div()
                .id("welcome-titlebar")
                .flex_none()
                .mt(px(38.0))
                .h(px(56.0))
                .px(px(S8))
                .flex()
                .items_center()
                .justify_between()
                .child(div().flex().items_center().gap(px(S3)).child(alfred_mark(&p, 0.24, 1.0, 0.0)).child(text("Alfred", BODY, p.text).font_weight(FontWeight::SEMIBOLD)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        // provisoire, pour régler l'ouverture : rejouer la goutte (ou la touche R)
                        .child(later_link("welcome-replay", "Rejouer", &p).on_click(cx.listener(|w, _: &ClickEvent, _, cx| w.replay(cx))))
                        .child(later_link("welcome-quit-top", "Quitter", &p).on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.quit()))),
                )
                .opacity(chrome_in);
            let welcome_footer = div()
                .flex_none()
                .h(px(72.0))
                .flex()
                .items_center()
                .justify_center()
                .opacity(chrome_in)
                .child(text("Privé par défaut · Vos données restent sur votre Mac", TypeStyle { size: 12.0, line: 16.0 }, alpha(white, 0.35)));
            // la carte de connexion, au centre de l'eau ; elle entre en fondu juste après l'onde de la goutte
            let v = self.screen_view(0, &p, cx);
            let x = if current == 0 { cur_x } else { prev_x };
            let card_w = 380.0;
            let zone = div()
                .absolute()
                .left(px(vw / 2.0 - card_w / 2.0 + x))
                .w(px(card_w))
                .top_0()
                .bottom_0()
                .flex()
                .flex_col()
                .justify_center()
                .child(v);
            div().absolute().inset_0().flex().flex_col().opacity(scene_o).children(world).child(div().absolute().inset_0().child(self.aurora.clone())).when(!self.intro_done && !reduce, |d| d.child(div().absolute().inset_0().opacity(crate::drop_intro::opacity(t)).child(crate::drop_intro::drop_intro(t, &p, self.backdrop.clone())))).child(zone).child(titlebar).child(div().flex_1()).child(welcome_footer)
        });

        // ---------------------------------------------------------- étapes 1 à 9 : question à gauche, carte à droite
        // géométrie : rail (280) | colonne (520) · 72 · carte (320 × 440), le couple centré à droite du rail ; au
        // dernier écran, la carte se recentre, agrandie (352 × 484), titre au-dessus et bouton dessous
        // les trois colonnes dans une zone centrale de 1120 px : rail (200) · 50 · questions (500) · 50 · carte (320)
        let (col_w, gap, rail_w) = (STEP_COLUMN, 50.0, 200.0);
        let zone_left = ((vw - 1120.0) / 2.0).max(24.0);
        let pair_left = zone_left + rail_w + gap;
        let top = ((vh - 440.0) / 2.0).max(64.0);
        let ready_k = match (screen, prev) {
            (Screen::Ready, Some(_)) => e,
            (Screen::Ready, None) => 1.0,
            (_, Some(pi)) if SCREENS[pi] == Screen::Ready => 1.0 - e,
            _ => 0.0,
        };
        // titre et bouton du dernier écran : même relais en deux temps que le texte des étapes
        let ready_o = match (screen, prev) {
            (Screen::Ready, Some(_)) => cur_o,
            (Screen::Ready, None) => 1.0,
            (_, Some(pi)) if SCREENS[pi] == Screen::Ready => prev_o,
            _ => 0.0,
        };
        let block_top = ((vh - (46.0 + 32.0 + 484.0 + 36.0 + 46.0)) / 2.0).max(24.0);
        let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
        let (mut cw, mut ch) = (lerp(320.0, 352.0, ready_k), lerp(440.0, 484.0, ready_k));
        let mut cl = lerp(pair_left + col_w + gap, (vw - 352.0) / 2.0, ready_k);
        let mut ct = lerp(top, block_top + 46.0 + 32.0, ready_k);
        // départ de l'onde qui rejoindra le HUD : au cœur de la carte, avant la traversée
        let wave_from = (cl + cw / 2.0, ct + 44.0 + (ch - 202.0) / 2.0, cw - 56.0);
        // condensation : la carte se contracte vers le cœur de son onde
        if exiting {
            let sc = 1.0 - 0.9 * ex.condense;
            let (fx, fy) = (wave_from.0, wave_from.1);
            cl = fx + (cl - fx) * sc;
            ct = fy + (ct - fy) * sc;
            cw *= sc;
            ch *= sc;
        }
        let tint = self.ambience.read(cx).tint();
        if self.ambience.read(cx).fading() {
            window.request_animation_frame();
        }
        // ce que la carte montre, en direct
        let typed = self.name.read(cx).value().trim().to_string();
        let name_in = spring("card-name", if typed.is_empty() { 0.0 } else { 1.0 }, page_spring(), window, cx);
        let greeting = self.profile.address.map(|a| format!("« Bonjour {} »", a.call(if typed.is_empty() { &self.profile.name } else { &typed })));
        let greeting_in = spring("card-greeting", if greeting.is_some() { 1.0 } else { 0.0 }, page_spring(), window, cx);
        let wave_in = spring("card-wave", if current >= 1 { 1.0 } else { 0.0 }, page_spring(), window, cx);
        // accusé de réception : reflet diagonal (380 ms, ease-out) ; nouveaux éléments de la carte (250 ms)
        let ack_since = self.acked.1.elapsed().as_secs_f32();
        let ack_shimmer = if !reduce && ack_since < 0.38 { 1.0 - (1.0 - ack_since / 0.38).powi(3) } else { -1.0 };
        let now_shown = [!typed.is_empty(), greeting.is_some(), self.profile.account.is_some(), !self.profile.mails.is_empty(), self.profile.phone_verified];
        if let Some(before) = self.shown {
            for i in 0..5 {
                if now_shown[i] && !before[i] {
                    self.appeared[i] = Instant::now();
                }
            }
        }
        self.shown = Some(now_shown);
        let pops = self.appeared.map(|t| if reduce { 1.0 } else { (t.elapsed().as_secs_f32() / 0.25).clamp(0.0, 1.0) });
        if ack_since < 0.45 || pops.iter().any(|p| *p < 1.0) {
            window.request_animation_frame();
        }
        let card = (steps_o > 0.01).then(|| {
            let pointer = self.pointer.map(|(x, y)| (x - cl, y - ct)).filter(|(x, y)| *x >= 0.0 && *y >= 0.0 && *x <= cw && *y <= ch);
            let card_o = steps_o * (1.0 - ex.condense.powf(1.4));
            div()
                .absolute()
                .left(px(cl))
                .top(px(ct))
                // halo sombre et doux de la teinte, toujours derrière la carte (jamais d'écran noir plat)
                .child(div().absolute().left(px(-cw * 0.15)).top(px(ch * 0.1)).w(px(cw * 1.3)).h(px(ch * 0.8)).rounded_full().shadow(vec![BoxShadow {
                    color: alpha(tint, 0.16).into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(160.0),
                    spread_radius: px(30.0),
                    inset: false,
                }]))
                // halo de la teinte qui monte pendant le reflet
                .when(ex.boost > 0.01, |d| {
                    d.child(div().absolute().inset_0().rounded(px(24.0)).shadow(vec![BoxShadow {
                        color: alpha(tint, 0.35 * ex.boost).into(),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(120.0),
                        spread_radius: px(20.0),
                        inset: false,
                    }]))
                })
                .opacity(card_o)
                .child(
                companion_card(Card {
                    w: cw,
                    h: ch,
                    name: typed.clone(),
                    name_in,
                    greeting: greeting.clone(),
                    greeting_in,
                    wave: (!exiting).then(|| self.wave.clone()),
                    wave_in,
                    badges: [("Akastan", self.profile.account.is_some()), ("E-mails", !self.profile.mails.is_empty()), ("Téléphone", self.profile.phone_verified)],
                    tint,
                    pointer,
                    content: 1.0 - (ex.condense * 2.5).min(1.0),
                    shimmer: if exiting { ex.shimmer } else { ack_shimmer },
                    pops,
                })
                .on_hover(cx.listener(|w, over: &bool, _, cx| {
                    if !*over {
                        w.pointer = None;
                        cx.notify();
                    }
                })),
            )
        });
        let steps = (steps_o > 0.01).then(|| {
            // boutons rattachés au contenu : 36 px sous le dernier champ ou la dernière carte
            let actions = div()
                .mt(px(36.0))
                .flex()
                .items_center()
                .justify_end()
                .gap(px(S3))
                .when(screen.skippable() && !self.login && !(screen == Screen::Account && self.backend.is_some() && (self.accounts_required() || !self.link().paired)), |d| d.child(later_link("welcome-later", "Plus tard", &p).mr(px(S2)).on_click(cx.listener(|w, _: &ClickEvent, window, cx| w.next(window, cx)))))
                .when(current > 0 && screen != Screen::Ready, |d| {
                    d.child(
                        secondary_button("welcome-back", "Retour", &p)
                            .h(px(46.0))
                            .rounded(px(12.0))
                            .bg(alpha(white, 0.05))
                            .border_color(alpha(white, 0.12))
                            .on_click(cx.listener(|w, _: &ClickEvent, window, cx| w.back(window, cx))),
                    )
                })
                .child(light_button("welcome-primary", label, enabled).when(enabled, |b| b.on_click(cx.listener(|w, _: &ClickEvent, window, cx| w.primary(window, cx)))));
            let note = message.clone().map(|(m, err)| div().mt(px(S4)).child(text(m, CAPTION, if err { p.warning } else { p.success })));
            let mut layers = Vec::new();
            if let Some(pi) = prev.filter(|p| *p > 0 && SCREENS[*p] != Screen::Ready)
                && prev_o > 0.01
            {
                let v = self.screen_view(pi, &p, cx);
                layers.push(div().absolute().top_0().w_full().left(px(prev_x)).opacity(prev_o).child(v).into_any_element());
            }
            if current > 0 && screen != Screen::Ready {
                let v = self.screen_view(current, &p, cx);
                layers.push(div().absolute().top_0().w_full().left(px(cur_x)).opacity(cur_o).child(v).children(note).child(actions).into_any_element());
            }
            // rail, au bord gauche de la zone centrale : logo en haut, étapes au milieu, sans fond ni bordure
            let rail = div()
                .absolute()
                .left(px(zone_left))
                .top_0()
                .bottom_0()
                .w(px(rail_w))
                .py(px(S12))
                .flex()
                .flex_col()
                .child(div().flex().items_center().gap(px(10.0)).child(alfred_mark(&p, 0.22, 1.0, 0.0)).child(text("Alfred", BODY, gpui_kit::rgb(0xf4f4f6)).font_weight(FontWeight::SEMIBOLD)))
                .child(div().flex_1().flex().flex_col().justify_center().ml(px(-10.0)).child(step_list(current.max(1), (self.acked.0, self.acked.1.elapsed().as_secs_f32()), tint)));
            // dernier écran : titre centré au-dessus de la carte, bouton dessous
            let call = self.profile.call();
            let ready = (ready_o > 0.01).then(|| {
                let t = if call.is_empty() { "Tout est prêt.".to_string() } else { format!("Tout est prêt, {call}.") };
                div()
                    .absolute()
                    .inset_0()
                    .opacity(ready_o)
                    .child(div().absolute().left_0().right_0().top(px(block_top - 300.0 * (ex.zoom - 1.0))).flex().flex_col().items_center().gap(px(S2)).child(display(t, 38.0 * ex.zoom, &p).font_weight(FontWeight::MEDIUM).text_color(gpui_kit::rgb(0xf4f4f6))).child(text(
                        "Ce qui reste se fait quand vous voulez, dans les Réglages.",
                        TypeStyle { size: 15.0, line: 22.0 },
                        alpha(white, 0.55),
                    )))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(block_top + 46.0 + 32.0 + 484.0 + 36.0 + 300.0 * (ex.zoom - 1.0)))
                            .flex()
                            .justify_center()
                            .child(light_button("welcome-discover", "Découvrir Alfred", true).on_click(cx.listener(|w, _: &ClickEvent, window, cx| w.primary(window, cx)))),
                    )
            });
            div()
                .absolute()
                .inset_0()
                .opacity(steps_o * ex.chrome)
                .child(rail)
                .child(div().absolute().left(px(pair_left)).top(px(top)).bottom_0().w(px(col_w)).children(layers))
                .children(ready)
        });

        div()
            .id("welcome")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .font_family(FONT)
            // la fenêtre est transparente : à la sortie, ce fond passe d'opaque à alpha 0 et révèle le bureau
            .bg(alpha(gpui_kit::rgb(DEEP_BG), (1.0 - ex.reveal) * (1.0 - scene_o)))
            .text_color(p.text)
            .on_key_down(cx.listener(|w, ev: &KeyDownEvent, window, cx| match ev.keystroke.key.as_str() {
                "q" if ev.keystroke.modifiers.platform => cx.quit(),
                "enter" => w.primary(window, cx),
                // essais, hors des champs de saisie : R rejoue l'entrée, E la sortie (au dernier écran)
                "r" if w.focus.is_focused(window) && w.closing.is_none() => {
                    if w.index != 0 {
                        w.go(0, window, cx);
                    }
                    w.replay(cx);
                }
                "e" if w.focus.is_focused(window) && w.screen() == Screen::Ready && w.closing.is_none() => {
                    w.exit_test = true;
                    w.closing = Some(Instant::now());
                    cx.notify();
                }
                "escape" if !w.intro_done => {
                    w.intro_done = true;
                    cx.notify();
                }
                _ => {}
            }))
            .on_mouse_move(cx.listener(|w, ev: &gpui_kit::MouseMoveEvent, _, cx| {
                let (x, y) = (f32::from(ev.position.x), f32::from(ev.position.y));
                w.pointer = Some((x, y));
                // sur les étapes, la carte suit la souris ; sur la bienvenue, l'eau se redessine déjà à chaque image
                if w.index > 0 {
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|w, _, _, cx| {
                if !w.intro_done {
                    w.intro_done = true;
                    cx.notify();
                }
            }))
            .when(exiting, |d| d.child(exit_hole(ex, tint, vw, vh)))
            .child(ambience)
            .children(scene)
            .children(steps)
            .children(card)
            // toujours une sortie : l'accueil est en plein écran, sans barre de titre (⌘Q fait de même)
            // la bienvenue a son « Quitter » dans sa barre du haut
            .when(!exiting && current != 0, |d| {
                d.child(div().absolute().top(px(40.0)).right(px(S8)).child(later_link("welcome-quit", "Quitter", &p).on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.quit()))))
            })
            .when(exiting && !reduce, |d| {
                // aperçu sans noyau (pas de HUD pour prendre le relais) : l'onde et le demi-cercle s'effacent dans
                // les 150 dernières ms, la fenêtre ferme vide
                let end_o = if self.backend.is_none() { 1.0 - ((x - (EXIT - 0.15)) / 0.15).clamp(0.0, 1.0) } else { 1.0 };
                d.child(div().absolute().inset_0().opacity(end_o).child(exit_layer(ex, wave_from, vw, tint, self.wave.clone(), wave_h)))
            })
            .when(exiting && reduce, |d| d.opacity(1.0 - (x / 0.2).clamp(0.0, 1.0)))
            .into_any_element()
    }
}

/// Fenêtre d'accueil, en plein écran sans bord : ni coins arrondis, ni Dock, ni barre de menu. Plein écran
/// « simple » (pas d'espace macOS séparé, donc pas de glissement d'écran avant la goutte).
/// `reconnect` : droit à l'écran du compte (empreinte du serveur changée, déconnexion), sans les questions.
pub fn open(services: Services, backend: Option<Backend>, reconnect: bool, cx: &mut App) -> Option<gpui_kit::AnyWindowHandle> {
    // champs de saisie : thème sombre, curseur et sélection à l'accent (sinon texte sombre sur fond sombre)
    {
        use gpui_kit::component::theme::{Theme, ThemeMode};
        Theme::change(ThemeMode::Dark, None, cx);
        let p = Palette::dark();
        let theme = Theme::global_mut(cx);
        theme.colors.caret = p.accent.into();
        theme.colors.selection = alpha(p.accent, 0.35).into();
    }
    let display = cx.primary_display();
    let bounds = display.as_ref().map(|d| d.bounds()).unwrap_or_else(|| Bounds::centered(None, size(px(1280.0), px(800.0)), cx));
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: display.map(|d| d.id()),
        // pas de barre de titre (ni son fin séparateur gris en haut) : la scène va bord à bord
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        focus: true,
        ..Default::default()
    };
    gpui_kit::open_window(opts, cx, move |window, cx| {
        window.toggle_simple_fullscreen();
        cx.new(|cx| Welcome::new(services, backend, reconnect, window, cx))
    })
    .ok()
    .map(|(h, _)| {
        // le Root de gpui-kit peint le fond du thème (opaque) sous tout : transparent ici, pour laisser voir l'eau
        // (fenêtre Metal dessous) et le bureau à la sortie
        let _ = h.update(cx, |root, _, cx| {
            if let Ok(root) = root.downcast::<gpui_kit::base::Root>() {
                root.update(cx, |r, cx| {
                    r.style().background = Some(gpui_kit::transparent_black().into());
                    cx.notify();
                });
            }
        });
        h
    })
}

/// Aperçu seul (`akastan --onboarding`) : maquettes, sans noyau. `AKASTAN_CLIENT_DIR` isole le profil d'essai.
pub fn run_preview() {
    gpui_kit::application().run(|cx: &mut App| {
        gpui_kit::init(cx);
        if open(Services::mock(), None, false, cx).is_none() {
            eprintln!("akastan : accueil impossible à ouvrir");
            cx.quit();
        }
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
