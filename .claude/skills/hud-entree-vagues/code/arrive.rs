fn arrive_impl(id: &str, el: AnyElement, fill: bool) -> AnyElement {
    let key = id.to_string();
    let pill = id == PILL_ID;
    let card = div().relative().when(fill, |d| d.size_full()).child(el).with_animation(
        SharedString::from(format!("arrive-{}-{id}", crate::fx::generation())),
        Animation::new(Duration::from_millis(crate::fx::span_ms(id))),
        move |d, t| {
            // dernière image : posée quoi qu'il arrive (jamais de plaque restée invisible)
            let p = if t >= 1.0 { 1.0 } else { crate::fx::progress(&key) };
            let (dx, dy) = if p >= 1.0 { (0.0, 0.0) } else { crate::fx::offset(&key) };
            let light = crate::fx::rim(p);
            let d = d.left(px(dx)).top(px(dy)).opacity(crate::fx::fade(p));
            if light <= 0.01 {
                return d;
            }
            if pill {
                return d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_tl(px(19.0))
                        .rounded_bl(px(19.0))
                        .rounded_tr(px(theme::RADIUS))
                        .rounded_br(px(theme::RADIUS))
                        .border(px(1.0))
                        .border_color(theme::alpha(theme::accent_light(), 0.85 * light)),
                );
            }
            // l'arête prend la lumière sur tout le contour, chanfrein compris ; le contact se trace vers la coupe
            d.child(
                canvas(|_, _, _| (), move |b: Bounds<Pixels>, _, window, _| {
                    if let Some(path) = cut_path(b, 0.75, Some(1.5)) {
                        window.paint_path(path, theme::alpha(theme::accent_light(), 0.85 * light));
                    }
                })
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(theme::PAD))
                    .w(relative(0.62 * crate::fx::draw(p)))
                    .h(px(2.0))
                    .bg(linear_gradient(90.0, linear_color_stop(theme::alpha(theme::accent_light(), light), 0.0), linear_color_stop(theme::alpha(theme::accent_light(), 0.0), 1.0))),
            )
        },
    );
