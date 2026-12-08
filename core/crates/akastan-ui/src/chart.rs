//! Courbe minimale du HUD : un trait fin, la dernière valeur en accent, un seuil éventuel en pointillé.

use gpui_kit::{Bounds, IntoElement, PathBuilder, Pixels, Styled, canvas, point, px};

use crate::theme;

pub fn sparkline(points: Vec<f64>, threshold: Option<f64>, height: f32) -> impl IntoElement {
    canvas(
        move |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            if points.len() < 2 {
                return;
            }
            let (mut lo, mut hi) = points.iter().fold((f64::MAX, f64::MIN), |(a, b), &p| (a.min(p), b.max(p)));
            if let Some(t) = threshold {
                lo = lo.min(t);
                hi = hi.max(t);
            }
            if (hi - lo).abs() < f64::EPSILON {
                hi = lo + 1.0;
            }
            let pad = 3.0_f32;
            let w = f32::from(bounds.size.width) - 2.0 * pad;
            let h = f32::from(bounds.size.height) - 2.0 * pad;
            let x0 = f32::from(bounds.origin.x) + pad;
            let y0 = f32::from(bounds.origin.y) + pad;
            let at = |i: usize, v: f64| {
                let x = x0 + w * i as f32 / (points.len() - 1) as f32;
                let y = y0 + h * (1.0 - ((v - lo) / (hi - lo)) as f32);
                point(px(x), px(y))
            };

            if let Some(t) = threshold {
                // seuil : petits traits espacés
                let y = at(0, t).y;
                let mut x = x0;
                while x < x0 + w {
                    let mut b = PathBuilder::stroke(px(1.0));
                    b.move_to(point(px(x), y));
                    b.line_to(point(px((x + 4.0).min(x0 + w)), y));
                    if let Ok(p) = b.build() {
                        window.paint_path(p, theme::faint());
                    }
                    x += 8.0;
                }
            }

            // relief : un voile indigo sous la courbe, de 18 % à 0 vers le bas
            let floor = px(y0 + h + pad);
            let mut area = PathBuilder::fill();
            area.move_to(point(at(0, points[0]).x, floor));
            for (i, &v) in points.iter().enumerate() {
                area.line_to(at(i, v));
            }
            area.line_to(point(at(points.len() - 1, points[points.len() - 1]).x, floor));
            area.close();
            if let Ok(p) = area.build() {
                let tint = theme::accent();
                window.paint_path(p, gpui_kit::linear_gradient(180.0, gpui_kit::linear_color_stop(theme::alpha(tint, 0.18), 0.0), gpui_kit::linear_color_stop(theme::alpha(tint, 0.0), 1.0)));
            }

            let mut b = PathBuilder::stroke(px(1.5));
            b.move_to(at(0, points[0]));
            for (i, &v) in points.iter().enumerate().skip(1) {
                b.line_to(at(i, v));
            }
            if let Ok(p) = b.build() {
                window.paint_path(p, theme::text());
            }

            // dernière valeur
            let last = at(points.len() - 1, *points.last().unwrap());
            let r = 2.5;
            let mut dot = PathBuilder::fill();
            dot.move_to(point(last.x - px(r), last.y));
            dot.arc_to(point(px(r), px(r)), px(0.0), false, true, point(last.x + px(r), last.y));
            dot.arc_to(point(px(r), px(r)), px(0.0), false, true, point(last.x - px(r), last.y));
            if let Ok(p) = dot.build() {
                window.paint_path(p, theme::accent());
            }
        },
    )
    .w_full()
    .h(px(height))
}
