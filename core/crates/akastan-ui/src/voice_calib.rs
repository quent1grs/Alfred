//! Calibrage de la voix : quatre phrases lues à voix haute, en gros caractères. L'onde d'Alfred suit le vrai niveau
//! du micro ; un anneau se remplit pendant la lecture puis devient ✓. Trop de bruit : « on recommence cette phrase ? ».
//!
//! Le son ne quitte jamais ce Mac : le micro est ouvert seulement pendant le calibrage ; chaque phrase est passée à
//! [`VoiceEnrollment`], qui en calcule l'empreinte puis oublie le son. Sans autorisation du micro, macOS livre du silence : au bout de 3 s de zéros parfaits, l'écran propose
//! d'ouvrir la bonne page des Réglages du Mac.

use std::f32::consts::{PI, TAU};
use std::time::Instant;

use gpui_kit::base::spring;
use gpui_kit::{
    ClickEvent, Context, EventEmitter, FontWeight, IntoElement, StatefulInteractiveElement, ParentElement, PathBuilder, Render, Styled, Task,
    Window, canvas, div, point, prelude::FluentBuilder as _, px,
};

use crate::design::components::*;
use crate::design::*;
use crate::services::{PhraseCheck, Services, today};

/// Phrases à lire : courtes, naturelles, avec les sons du mot « Alfred » (≈ 15 s en tout).
pub const PHRASES: [&str; 4] = [
    "« Alfred, quel temps fera-t-il demain ? »",
    "« Rappelle-moi d'appeler le médecin à dix heures. »",
    "« Alfred, lis-moi mes nouveaux e-mails, s'il te plaît. »",
    "« Décale mon rendez-vous de jeudi à quinze heures. »",
];
const N: usize = PHRASES.len();
/// Son gardé avant le premier bloc parlé (début de mot doux), en secondes.
const PRE_ROLL: f32 = 0.3;

/// Seuil minimal d'un bloc « parlé » (niveau de 0 à 1 d'`akastan_voice::audio::level`).
const VOICE_MIN: f32 = 0.08;
/// Silence qui clôt une phrase, en secondes.
const END_SILENCE: f32 = 0.9;
/// Parole visée par phrase : l'anneau est plein à cette durée.
const TARGET_VOICED: f32 = 2.0;

/// Fin du calibrage : date d'enregistrement de l'empreinte.
pub struct CalibrationDone(pub String);

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// Micro pas encore ouvert.
    Idle,
    /// Mesure du bruit de fond (≈ 0,6 s).
    Measuring,
    Listening,
    /// Phrase envoyée au jugement.
    Checking,
    /// Micro muet : autorisation refusée (ou micro absent).
    Denied,
    Finishing,
    Done,
}

pub struct VoiceCalibration {
    services: Services,
    phase: Phase,
    index: usize,
    /// Phrases réussies.
    done: [bool; N],
    message: Option<(String, bool)>,
    /// Niveau lissé, bruit de fond, parole et silence cumulés pour la phrase en cours.
    level: f32,
    noise: f32,
    noise_samples: Vec<f32>,
    voiced: f32,
    silence: f32,
    zeros: f32,
    /// Son de la phrase en cours (oublié dès qu'elle est jugée).
    pcm: Vec<f32>,
    started: Instant,
    _mic: Option<akastan_voice::audio::Mic>,
    _reader: Option<Task<()>>,
}

impl EventEmitter<CalibrationDone> for VoiceCalibration {}

impl VoiceCalibration {
    pub fn new(services: Services) -> Self {
        Self {
            services,
            phase: Phase::Idle,
            index: 0,
            done: [false; N],
            message: None,
            level: 0.0,
            noise: 0.0,
            noise_samples: Vec::new(),
            voiced: 0.0,
            silence: 0.0,
            zeros: 0.0,
            pcm: Vec::new(),
            started: Instant::now(),
            _mic: None,
            _reader: None,
        }
    }

    /// Écoute en cours (le micro est ouvert).
    /// Niveau du micro lissé, de 0 à 1 (0 hors écoute).
    pub fn level(&self) -> f32 {
        if self.listening() { self.level } else { 0.0 }
    }

    pub fn listening(&self) -> bool {
        self._mic.is_some()
    }

    /// Ferme le micro (écran quitté).
    pub fn stop(&mut self) {
        self._reader = None;
        self._mic = None;
        if !matches!(self.phase, Phase::Done | Phase::Finishing) {
            self.phase = Phase::Idle;
        }
    }

    /// Ouvre le micro et commence par mesurer le bruit de fond.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let (mic, mut rx) = match akastan_voice::audio::Mic::open() {
            Ok(m) => m,
            Err(e) => {
                self.phase = Phase::Denied;
                self.message = Some((format!("Je n'arrive pas à ouvrir le micro ({e})."), true));
                cx.notify();
                return;
            }
        };
        self._mic = Some(mic);
        if !self.done.iter().any(|d| *d) {
            self.services.voice.reset();
        }
        self.phase = Phase::Measuring;
        self.noise_samples.clear();
        self.reset_phrase();
        self.message = None;
        self._reader = Some(cx.spawn(async move |this, cx| {
            while let Some(block) = rx.recv().await {
                if this.update(cx, |c, cx| c.feed(&block, cx)).is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn reset_phrase(&mut self) {
        self.voiced = 0.0;
        self.silence = 0.0;
        self.pcm.clear();
    }

    /// Un bloc de micro (≈ 20 ms).
    fn feed(&mut self, block: &[f32], cx: &mut Context<Self>) {
        let rate = akastan_voice::audio::RATE as f32;
        let secs = block.len() as f32 / rate;
        let silent = block.iter().all(|s| *s == 0.0);
        let level = akastan_voice::audio::level(block);
        // lissage : monte vite, retombe doucement, comme un vumètre
        self.level = if level > self.level { level } else { self.level * 0.86 + level * 0.14 };
        self.zeros = if silent { self.zeros + secs } else { 0.0 };
        if self.zeros > 3.0 && !matches!(self.phase, Phase::Denied) {
            self.stop();
            self.phase = Phase::Denied;
            self.message = None;
            cx.notify();
            return;
        }
        match self.phase {
            Phase::Measuring => {
                self.noise_samples.push(level);
                if self.noise_samples.len() as f32 * secs >= 0.6 {
                    let mut v = self.noise_samples.clone();
                    v.sort_by(f32::total_cmp);
                    self.noise = v[v.len() / 2];
                    self.phase = Phase::Listening;
                }
            }
            Phase::Listening => {
                let threshold = VOICE_MIN.max(self.noise * 2.2);
                self.pcm.extend_from_slice(block);
                if self.voiced == 0.0 {
                    // avant la parole : seulement un court tampon
                    let keep = (PRE_ROLL * rate) as usize;
                    if self.pcm.len() > keep {
                        self.pcm.drain(..self.pcm.len() - keep);
                    }
                }
                if level > threshold {
                    self.voiced += secs;
                    self.silence = 0.0;
                } else if self.voiced > 0.0 {
                    self.silence += secs;
                }
                if self.voiced > 0.3 && self.silence >= END_SILENCE {
                    self.judge(cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Phrase finie : jugement par le service d'empreinte.
    fn judge(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Checking;
        // le silence de fin ne dit rien de la voix
        let tail = ((self.silence - 0.2).max(0.0) * akastan_voice::audio::RATE as f32) as usize;
        let mut pcm = std::mem::take(&mut self.pcm);
        pcm.truncate(pcm.len().saturating_sub(tail));
        let fut = self.services.voice.check_phrase(pcm, self.voiced, self.noise);
        cx.spawn(async move |this, cx| {
            let r = fut.await;
            let _ = this.update(cx, |c, cx| {
                c.phase = Phase::Listening;
                match r {
                    Ok(PhraseCheck::Good) => {
                        c.done[c.index] = true;
                        c.message = Some(("✓ Parfait.".into(), false));
                        if c.done.iter().all(|d| *d) {
                            c.finish(cx);
                        } else {
                            c.index = (0..N).find(|i| !c.done[*i]).unwrap_or(0);
                        }
                    }
                    Ok(PhraseCheck::Noisy) => c.message = Some(("Il y a un peu de bruit, on recommence cette phrase ?".into(), true)),
                    Ok(PhraseCheck::TooShort) => c.message = Some(("Je n'ai presque rien entendu. Lisez la phrase un peu plus fort.".into(), true)),
                    Err(e) => c.message = Some((e, true)),
                }
                c.reset_phrase();
                cx.notify();
            });
        })
        .detach();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.stop();
        self.phase = Phase::Finishing;
        let fut = self.services.voice.finish();
        cx.spawn(async move |this, cx| {
            let r = fut.await;
            let _ = this.update(cx, |c, cx| {
                match r {
                    Ok(()) => {
                        c.phase = Phase::Done;
                        c.message = Some(("✓ Votre voix est enregistrée, sur ce Mac seulement.".into(), false));
                        cx.emit(CalibrationDone(today()));
                    }
                    Err(e) => {
                        c.phase = Phase::Idle;
                        c.message = Some((e, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Recommence tout (Réglages → « Recommencer »).
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.stop();
        self.done = [false; N];
        self.index = 0;
        self.phase = Phase::Idle;
        self.message = None;
        self.start(cx);
    }

    pub fn is_done(&self) -> bool {
        self.phase == Phase::Done
    }
}

/// Anneau de progression : piste, arc d'accent de 0 à `progress`, ✓ quand il est plein.
fn ring(progress: f32, done: bool, p: &Palette) -> impl IntoElement {
    let (track, accent, ok) = (p.sunken, p.accent, p.success);
    let progress = progress.clamp(0.0, 1.0);
    div()
        .relative()
        .size(px(56.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let c = point(bounds.origin.x + bounds.size.width / 2.0, bounds.origin.y + bounds.size.height / 2.0);
                    let r = f32::from(bounds.size.width) / 2.0 - 3.0;
                    let arc = |from: f32, to: f32, width: f32| {
                        let mut b = PathBuilder::stroke(px(width));
                        let steps = ((to - from) * 64.0).ceil().max(1.0) as usize;
                        for s in 0..=steps {
                            let a = -PI / 2.0 + TAU * (from + (to - from) * s as f32 / steps as f32);
                            let pt = point(c.x + px(r * a.cos()), c.y + px(r * a.sin()));
                            if s == 0 { b.move_to(pt) } else { b.line_to(pt) }
                        }
                        b.build().ok()
                    };
                    if let Some(path) = arc(0.0, 1.0, 3.0) {
                        window.paint_path(path, track);
                    }
                    if progress > 0.001
                        && let Some(path) = arc(0.0, progress, 3.0)
                    {
                        window.paint_path(path, if done { ok } else { accent });
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .when(done, |d| d.child(div().text_size(px(22.0)).font_weight(FontWeight::SEMIBOLD).text_color(ok).child("✓")))
}

impl Render for VoiceCalibration {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::dark();
        let t = self.started.elapsed().as_secs_f32();
        if self.listening() {
            window.request_animation_frame();
        }
        let listening = matches!(self.phase, Phase::Listening | Phase::Checking);
        let progress = if self.done[self.index] { 1.0 } else { (self.voiced / TARGET_VOICED).min(0.95) };
        let shown = spring(format!("calib-ring-{}", self.index), progress, page_spring(), window, cx);
        let count = self.done.iter().filter(|d| **d).count();

        let body = match self.phase {
            Phase::Denied => div()
                .flex()
                .flex_col()
                .gap(px(S3))
                .child(body("Alfred n'entend rien : le micro semble bloqué.", &p).font_weight(FontWeight::MEDIUM))
                .child(caption("Ouvrez les Réglages du Mac, puis cochez « Akastan » dans Confidentialité et sécurité → Micro. Revenez ensuite ici.", &p))
                .child(
                    div()
                        .flex()
                        .gap(px(S3))
                        .child(secondary_button("calib-open-prefs", "Ouvrir les Réglages du Mac", &p).on_click(|_: &ClickEvent, _, _| {
                            let _ = std::process::Command::new("open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone").spawn();
                        }))
                        .child(secondary_button("calib-retry", "Réessayer", &p).on_click(cx.listener(|c, _: &ClickEvent, _, cx| c.start(cx)))),
                )
                .into_any_element(),
            Phase::Done | Phase::Finishing => div()
                .flex()
                .items_center()
                .gap(px(S4))
                .child(ring(1.0, self.phase == Phase::Done, &p))
                .child(body(if self.phase == Phase::Done { "Votre voix est enregistrée." } else { "J'enregistre votre empreinte…" }, &p).font_weight(FontWeight::MEDIUM))
                .into_any_element(),
            _ => div()
                .flex()
                .flex_col()
                .gap(px(S4))
                .child(caption(format!("Phrase {} sur {N} · lisez-la naturellement, à votre place habituelle (50 à 70 cm du Mac)", self.index + 1), &p))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S4))
                        .child(ring(shown, self.done[self.index], &p))
                        .child(text(PHRASES[self.index], HEADING, p.text).font_weight(FontWeight::MEDIUM).flex_1()),
                )
                .child(voice_meter(if listening { self.level } else { 0.0 }, t * 3.0, &p))
                .when(self.phase == Phase::Idle, |d| {
                    d.child(div().flex().child(light_button("calib-start", "Je suis prêt", true).on_click(cx.listener(|c, _: &ClickEvent, _, cx| c.start(cx)))))
                })
                .when(self.phase == Phase::Measuring, |d| d.child(caption("Un instant de silence, j'écoute le bruit de la pièce…", &p)))
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(body)
            .when(self.phase != Phase::Done, |d| d.child(div().flex().items_center().gap(px(S2)).child(step_dots(N, self.index as f32, &p)).child(caption(format!("{count} sur {N} réussies"), &p))))
            .when_some(self.message.clone(), |d, (m, err)| d.child(text(m, CAPTION, if err { p.warning } else { p.success })))
    }
}
