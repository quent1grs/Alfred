//! Galerie du design system (`akastan --gallery`) : toutes les briques des futures fenêtres, en vrai, pour valider le
//! rendu avant de construire l'accueil et les réglages. Aucune liaison avec le noyau, rien n'est enregistré.

use std::time::{Duration, Instant};

use gpui_kit::base::{spring, transition};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    App, AppContext, Bounds, ClickEvent, Context, Entity, Focusable as _, FontWeight, Rgba, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Task, TitlebarOptions,
    Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, div, point, prelude::FluentBuilder as _, px,
    MouseButton, WindowControlArea, linear_color_stop, linear_gradient, size,
};

use crate::design::components::*;
use crate::design::aurora::Aurora;
use crate::design::icons::Brand;
use crate::design::*;

const FORMS: [(&str, Option<&str>); 3] = [
    ("Monsieur", Some("« Bonjour Monsieur »")),
    ("Madame", Some("« Bonjour Madame »")),
    ("Par mon prénom", Some("« Bonjour Marie »")),
];
const STEPS: usize = 10;
/// Hauteur de la barre de titre (feux tricolores compris).
const TITLEBAR: f32 = 52.0;

pub struct Gallery {
    appearance: Appearance,
    /// Apparence déjà appliquée à la fenêtre native.
    applied: Option<Appearance>,
    name: Entity<InputState>,
    phone: Entity<InputState>,
    form: Option<usize>,
    step: usize,
    switches: [bool; 2],
    toast: Option<usize>,
    toast_gen: usize,
    _toast_timer: Option<Task<()>>,
    listening: bool,
    started: Instant,
    page: bool,
    _appearance: Subscription,
    aurora: Entity<Aurora>,
}

impl Gallery {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Votre prénom"));
        let phone = cx.new(|cx| InputState::new(window, cx).placeholder("06 12 34 56 78"));
        let sub = cx.observe_window_appearance(window, |_, _, cx| cx.notify());
        Self {
            appearance: Appearance::System,
            applied: None,
            name,
            phone,
            form: Some(2),
            step: 2,
            switches: [true, false],
            toast: None,
            toast_gen: 0,
            _toast_timer: None,
            listening: true,
            started: Instant::now(),
            page: false,
            _appearance: sub,
            aurora: cx.new(Aurora::new),
        }
    }

    fn show_toast(&mut self, cx: &mut Context<Self>) {
        self.toast_gen += 1;
        let generation = self.toast_gen;
        self.toast = Some(generation);
        self._toast_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(2200)).await;
            let _ = this.update(cx, |g, cx| {
                if g.toast == Some(generation) {
                    g.toast = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

/// Titre de section et sa légende.
fn section(name: &str, note: &str, p: &Palette) -> gpui_kit::Div {
    div().flex().flex_col().gap(px(S1)).pt(px(S8)).child(heading(name.to_string(), p)).child(caption(note.to_string(), p))
}

fn swatch(name: &str, hex: &str, color: Rgba, p: &Palette) -> gpui_kit::Div {
    div()
        .w(px(132.0))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(div().h(px(56.0)).rounded(px(RADIUS_CARD)).bg(color).border(px(BORDER)).border_color(p.line))
        .child(div().flex().flex_col().child(body(name.to_string(), p).text_size(px(CAPTION.size))).child(caption(hex.to_string(), p)))
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window, self.appearance);
        // le flou natif suit l'apparence de la fenêtre : on la force avec le mode choisi
        if self.applied != Some(self.appearance) {
            crate::native::set_appearance(window, match self.appearance {
                Appearance::System => None,
                Appearance::Light => Some(false),
                Appearance::Dark => Some(true),
            });
            self.applied = Some(self.appearance);
        }
        let name_focused = self.name.read(cx).focus_handle(cx).is_focused(window);
        let phone_focused = self.phone.read(cx).focus_handle(cx).is_focused(window);

        // valeurs animées : point d'étape (ressort), interrupteurs (ressort)
        let step_now = spring("gallery-step", self.step as f32, page_spring(), window, cx);
        let sw0 = spring("gallery-sw0", if self.switches[0] { 1.0 } else { 0.0 }, page_spring(), window, cx);
        let sw1 = spring("gallery-sw1", if self.switches[1] { 1.0 } else { 0.0 }, page_spring(), window, cx);
        let toast_on = transition("gallery-toast", if self.toast.is_some() { 1.0f32 } else { 0.0 }, standard(), window, cx);

        // l'onde ne demande des images que pendant l'écoute
        let t = self.started.elapsed().as_secs_f32();
        let level = if self.listening { (0.55 + 0.35 * (t * 2.1).sin() * (t * 0.7).cos()).clamp(0.0, 1.0) } else { 0.0 };
        if self.listening {
            window.request_animation_frame();
        }

        let mode = |id: &'static str, label: &'static str, a: Appearance, cur: Appearance, p: &Palette| {
            let on = a == cur;
            div()
                .id(id)
                .h(px(30.0))
                .px(px(S3))
                .flex()
                .items_center()
                .rounded(px(RADIUS_CONTROL))
                .text_size(px(CAPTION.size))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if on { p.text } else { p.text_secondary })
                .when(on, |d| d.bg(p.surface_hover).border(px(BORDER)).border_color(p.line_strong))
                .cursor_pointer()
                .child(label)
        };

        let header = div()
            .flex()
            .items_end()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(title("Design system « Alfred »", &p))
                    .child(subtitle("Les briques des futures fenêtres d'accueil et de réglages.", &p)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(2.0))
                    .p(px(2.0))
                    .rounded(px(RADIUS_CONTROL + 2.0))
                    .bg(p.sunken)
                    .child(mode("ap-sys", "Système", Appearance::System, self.appearance, &p).on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                        g.appearance = Appearance::System;
                        cx.notify();
                    })))
                    .child(mode("ap-light", "Clair", Appearance::Light, self.appearance, &p).on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                        g.appearance = Appearance::Light;
                        cx.notify();
                    })))
                    .child(mode("ap-dark", "Sombre", Appearance::Dark, self.appearance, &p).on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                        g.appearance = Appearance::Dark;
                        cx.notify();
                    }))),
            );

        let palette = div().flex().flex_wrap().gap(px(S4)).children([
            swatch("Encre (fond)", if p.dark { "#08080C" } else { "#F4F4F7" }, p.window, &p),
            swatch("Verre des cartes", if p.dark { "blanc · 4 %" } else { "blanc · 70 %" }, p.surface, &p),
            swatch("Texte", if p.dark { "#F4F4F6" } else { "#1C1C1E" }, p.text, &p),
            swatch("Texte secondaire", if p.dark { "#A1A1AA" } else { "#5E5E66" }, p.text_secondary, &p),
            swatch("Accent", if p.dark { "#8B6EFF" } else { "#6D4AFF" }, p.accent, &p),
            swatch("Succès", if p.dark { "#4CC38A" } else { "#1F8A5B" }, p.success, &p),
            swatch("Attention", if p.dark { "#E0A83A" } else { "#B57A12" }, p.warning, &p),
            swatch("Erreur", if p.dark { "#F0665C" } else { "#D13B33" }, p.danger, &p),
        ]);

        let typography = div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(title("Bonjour, je suis Alfred.", &p))
            .child(heading("Titre de section · 20 pt", &p))
            .child(subtitle("Comment vous appelez-vous ? · 17 pt", &p))
            .child(body("Je vais vous aider au quotidien : vos e-mails, votre agenda, vos appels. · 15 pt", &p))
            .child(caption("Vous pourrez changer ce choix plus tard dans les Réglages. · 13 pt", &p));

        let buttons = div()
            .flex()
            .items_center()
            .gap(px(S4))
            .child(primary_button("b-primary", "Continuer", true, &p).on_click(cx.listener(|g, _: &ClickEvent, _, cx| g.show_toast(cx))))
            .child(primary_button("b-disabled", "Continuer", false, &p))
            .child(secondary_button("b-secondary", "Retour", &p))
            .child(later_link("b-later", "Plus tard", &p));

        let fields = div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .max_w(px(420.0))
            .child(subtitle("Comment vous appelez-vous ?", &p).text_color(p.text))
            .child(field(&self.name, name_focused, &p))
            .child(caption("Numéro de téléphone", &p).pt(px(S2)))
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        div()
                            .h(px(FIELD))
                            .px(px(S3))
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .rounded(px(RADIUS_CONTROL))
                            .bg(p.surface_fill())
                            .border(px(BORDER))
                            .border_color(p.line_strong)
                            .text_size(px(SUBTITLE.size))
                            .text_color(p.text)
                            .child("🇫🇷 +33"),
                    )
                    .child(field(&self.phone, phone_focused, &p).flex_1()),
            );

        let choices = div().flex().flex_col().gap(px(S2)).max_w(px(420.0)).child(subtitle("Comment dois-je m'adresser à vous ?", &p).text_color(p.text).pb(px(S1))).children(
            FORMS.iter().enumerate().map(|(i, (label, detail))| {
                choice_card(("form", i), *label, *detail, self.form == Some(i), &p).on_click(cx.listener(move |g, _: &ClickEvent, _, cx| {
                    g.form = Some(i);
                    cx.notify();
                }))
            }),
        );

        let progress = div()
            .flex()
            .items_center()
            .gap(px(S4))
            .child(secondary_button("step-prev", "Précédente", &p).on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                g.step = g.step.saturating_sub(1);
                cx.notify();
            })))
            .child(step_dots(STEPS, step_now, &p))
            .child(secondary_button("step-next", "Suivante", &p).on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                g.step = (g.step + 1).min(STEPS - 1);
                cx.notify();
            })))
            .child(caption(format!("Étape {} sur {}", self.step + 1, STEPS), &p));

        let accounts = group(
            [
                account_row("acc-google", "Google", Brand::Google, Some("marie.dupont@gmail.com"), &p).into_any_element(),
                account_row("acc-ms", "Microsoft (Outlook)", Brand::Microsoft, None, &p).into_any_element(),
                account_row("acc-icloud", "iCloud", Brand::ICloud, None, &p).into_any_element(),
            ],
            &p,
        )
        .max_w(px(520.0));

        let settings = group(
            [
                setting_row(
                    "Alfred peut m'appeler",
                    Some("Quand vous n'êtes pas devant l'ordinateur"),
                    toggle("sw0", sw0, &p)
                        .on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                            g.switches[0] = !g.switches[0];
                            g.show_toast(cx);
                        }))
                        .into_any_element(),
                    &p,
                ),
                setting_row(
                    "Lire les e-mails à voix haute",
                    None,
                    toggle("sw1", sw1, &p)
                        .on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                            g.switches[1] = !g.switches[1];
                            g.show_toast(cx);
                        }))
                        .into_any_element(),
                    &p,
                ),
                setting_row("Votre voix", Some("Enregistrée le 6 décembre"), secondary_button("redo-voice", "Recommencer", &p).into_any_element(), &p),
            ],
            &p,
        )
        .max_w(px(520.0));

        let voice = panel(RADIUS_PANEL, &p)
            .flex()
            .flex_col()
            .gap(px(S3))
            .max_w(px(520.0))
            .p(px(S6))
            .overflow_hidden()
            // présence d'Alfred : un halo violet diffus derrière l'onde, qui respire avec la voix
            .child(div().absolute().left_0().right_0().top(px(96.0)).h(px(72.0)).child(halo(alpha(p.halo, 0.6 + 0.8 * level), 110.0)))
            .child(caption("Lisez cette phrase à voix haute :", &p))
            .child(subtitle("« Alfred, quel temps fera-t-il demain à Lyon ? »", &p).text_color(p.text).font_weight(FontWeight::MEDIUM))
            .child(voice_meter(level, t * 3.0, &p))
            .child(div().flex().justify_center().child(
                secondary_button("listen", if self.listening { "Arrêter la simulation" } else { "Simuler la voix" }, &p).on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                    g.listening = !g.listening;
                    cx.notify();
                })),
            ));

        // transition de page : l'écran sortant glisse et s'efface, l'entrant arrive par la droite (ressort)
        let page_x = spring("gallery-page", if self.page { 1.0 } else { 0.0 }, page_spring(), window, cx);
        let card = |label: &str, detail: &str, p: &Palette| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(S2))
                .p(px(S6))
                .child(title(label.to_string(), p))
                .child(subtitle(detail.to_string(), p))
        };
        let motion = div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                panel(RADIUS_PANEL, &p)
                    .w(px(520.0))
                    .h(px(160.0))
                    .overflow_hidden()
                    .child(card("Comment vous appelez-vous ?", "Écran 2 · Prénom", &p).left(px(-40.0 * page_x)).opacity(1.0 - page_x))
                    .child(card("Comment dois-je m'adresser à vous ?", "Écran 3 · Formule", &p).left(px(40.0 * (1.0 - page_x))).opacity(page_x)),
            )
            .child(div().flex().gap(px(S3)).child(primary_button("page-go", if self.page { "Revenir" } else { "Écran suivant" }, true, &p).on_click(cx.listener(|g, _: &ClickEvent, _, cx| {
                g.page = !g.page;
                cx.notify();
            }))));

        // barre de titre dédiée : les feux tricolores ont leur bande, le contenu défile en dessous sans les toucher
        let bar_bg = alpha(Rgba { a: 1.0, ..p.window }, 0.72);
        let titlebar = div()
            .id("titlebar")
            .flex_none()
            .h(px(TITLEBAR))
            .flex()
            .items_center()
            .justify_center()
            .bg(bar_bg)
            .border_b(px(HAIRLINE))
            .border_color(p.line)
            .text_size(px(CAPTION.size))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.text_secondary)
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child("Galerie");

        div()
            .id("gallery")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(FONT)
            .bg(p.window)
            .text_color(p.text)
            // présence atmosphérique d'Alfred : halo violet très diffus en haut de la fenêtre
            // fond liquide d'Alfred (en sombre seulement : ses masses d'encre saliraient un fond clair)
            .when(p.dark, |d| d.child(self.aurora.clone()))
            .child(titlebar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                div()
                    .id("gallery-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .px(px(S12))
                    .pt(px(S12))
                    .pb(px(S12 * 2.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(S4))
                            .max_w(px(880.0))
                            .child(header)
                            .child(section("Couleurs", "Encre profonde et fond liquide, verre fumé, un seul accent violet.", &p))
                            .child(palette)
                            .child(section("Typographie", "SF Pro, un cran au-dessus du standard macOS. Jamais moins de 13 pt.", &p))
                            .child(typography)
                            .child(section("Boutons", "Un seul bouton principal par écran. « Plus tard » sur les étapes qui ne bloquent pas. Cliquez « Continuer » pour voir le message.", &p))
                            .child(buttons)
                            .child(section("Champs de saisie", "48 px de haut, anneau violet quand on écrit dedans.", &p))
                            .child(fields)
                            .child(section("Cartes de choix", "Une question, de gros boutons. Cliquez pour choisir.", &p))
                            .child(choices)
                            .child(section("Progression", "Le point actif glisse avec un ressort de 320 ms.", &p))
                            .child(progress)
                            .child(section("Comptes connectés", "E-mails et agenda.", &p))
                            .child(accounts)
                            .child(section("Réglages", "Libellé à gauche, contrôle à droite. Chaque changement est confirmé.", &p))
                            .child(settings)
                            .child(section("Votre voix", "L'onde suit le niveau du micro (simulé ici).", &p))
                            .child(voice)
                            .child(section("Passage d'un écran à l'autre", "Glissé et fondu, ressort sans rebond.", &p))
                            .child(motion),
                    ),
                    )
                    // fondu sous la barre : le contenu s'efface en remontant au lieu d'être tranché net
                    .child(div().absolute().top_0().left_0().right_0().h(px(S8)).bg(linear_gradient(
                        180.0,
                        linear_color_stop(bar_bg, 0.0),
                        linear_color_stop(alpha(bar_bg, 0.0), 1.0),
                    ))),
            )
            // le message reste affiché le temps de son fondu de sortie
            .when(toast_on > 0.001, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(S8 - 10.0 * (1.0 - toast_on)))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(toast("Enregistré", &p).opacity(toast_on)),
                )
            })
    }
}

/// Ouvre la galerie dans sa propre application (rien d'autre ne démarre).
pub fn run() {
    gpui_kit::application().run(|cx: &mut App| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1040.0), px(820.0)), cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Galerie — design system Alfred".into()), appears_transparent: true, traffic_light_position: Some(point(px(18.0), px(19.0))) }),
            window_background: WindowBackgroundAppearance::Opaque,
            window_min_size: Some(size(px(760.0), px(560.0))),
            focus: true,
            ..Default::default()
        };
        if gpui_kit::open_window(opts, cx, |window, cx| cx.new(|cx| Gallery::new(window, cx))).is_err() {
            eprintln!("akastan : galerie impossible à ouvrir");
            cx.quit();
        }
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
