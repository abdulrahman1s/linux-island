//! See `crate::card`.

use super::{
    BLUE, LABEL, Painter, ROSE, Style, WHITE, faint, fill, gray, layer, mix, opaque, rect, scaled,
    squircle, stroke, white,
};
use crate::card::{Card, Face, LINE, Mark, Places, Row, Sign, Sort, Stage};
use crate::i18n;
use crate::island::{Artwork, Island, Rect};
use skia_safe::{
    Canvas, Data, Image, PaintCap, PaintJoin, PathBuilder, Rect as SkRect, SamplingOptions,
    font_style::Weight, textlayout::TextAlign,
};

const TITLE: Style = Style {
    size: 13.5,
    weight: Weight::SEMI_BOLD,
    ..LABEL
};

fn clock_color(runs: bool) -> skia_safe::Color {
    if runs { opaque(ROSE) } else { gray(0.55) }
}

/// What stands for an app without a picture, in the middle of this point.
/// `now` moves it.
fn mark(canvas: &Canvas, mark: Mark, at: (f64, f64), size: f64, runs: bool, now: f64) {
    canvas.save();
    canvas.translate((at.0 as f32, at.1 as f32));
    canvas.scale((size as f32, size as f32));
    let color = clock_color(runs);
    match mark {
        Mark::Download => arrow(canvas),
        Mark::AirDrop(stage) => airdrop(canvas, stage, now),
        Mark::Record => {
            canvas.draw_circle((0., 0.), 7., &stroke(color, 1.6));
            canvas.draw_circle((0., 0.), 3.8, &fill(color));
        }
        Mark::Stream => {
            canvas.draw_circle((0., 0.), 2.2, &fill(color));
            for radius in [4.6, 7.6_f32] {
                let round = SkRect::from_xywh(-radius, -radius, 2. * radius, 2. * radius);
                let mut line = stroke(color, 1.5);
                line.set_stroke_cap(PaintCap::Round);
                canvas.draw_arc(round, -48., 96., false, &line);
                canvas.draw_arc(round, 132., 96., false, &line);
            }
        }
    }
    canvas.restore();
}

impl Painter {
    pub(super) fn card(&mut self, canvas: &Canvas, island: &Island) {
        let Some(card) = &island.card else { return };
        let p = card.places(&island.options, island.expanded_size().0);
        let rtl = i18n::language().right_to_left;
        let place = |r: Rect| if rtl { r.mirrored() } else { r };
        if let Some(picture) = &card.picture {
            let r = place(p.picture);
            let radius = if card.sort == Sort::Screenshot {
                10.
            } else {
                11.
            };
            self.card_picture(canvas, picture, r, radius);
        } else if matches!(card.sort, Sort::App(_) | Sort::AirDrop) {
            let r = place(p.picture);
            canvas.draw_path(&squircle(r, 11.), &fill(gray(0.13)));
            mark(canvas, card.mark, r.middle(), 1.5, true, island.now);
        }
        if card.sort == Sort::AirDrop && card.picture.is_some() {
            // The picture does not say how far it is, so the symbol is at its corner.
            let r = place(p.picture);
            let (x, y) = (if rtl { r.x + 3. } else { r.right() - 3. }, r.y + r.h - 3.);
            let at = (x as f32, y as f32);
            canvas.draw_circle(at, 11.5, &fill(skia_safe::Color::BLACK));
            canvas.draw_circle(at, 9.5, &fill(gray(0.16)));
            mark(canvas, card.mark, (x, y), 0.95, true, island.now);
        }
        if let Some(clock) = card.clock {
            let all = Rect::new(p.title.x, p.picture.y, p.title.w, p.picture.h);
            let style = Style {
                size: 20.,
                color: clock_color(clock.runs),
                align: if rtl {
                    TextAlign::Left
                } else {
                    TextAlign::Right
                },
                ..LABEL
            };
            self.text(canvas, &clock.text(island.now), place(all), style);
        }
        let small = Style {
            size: 11.,
            color: gray(0.55),
            ..LABEL
        };
        for (text, r, style) in [(&card.over, p.over, small), (&card.title, p.title, TITLE)] {
            if !text.is_empty() {
                self.short(canvas, text, place(r), style, 1);
            }
        }
        if !card.text.is_empty() {
            let style = Style {
                size: 12.5,
                weight: Weight::NORMAL,
                color: gray(0.72),
                ..LABEL
            };
            self.short(canvas, &card.text, place(p.text), style, card.lines);
        }
        for (i, row) in card.rows.iter().enumerate() {
            let light = island.card_hover[i].get() * 0.13;
            self.row(canvas, island, row, place(p.rows[i]), light);
        }
        if card.progress.is_some() {
            self.card_progress(canvas, island, card, &p, rtl);
        }
        for (i, face) in card.buttons.iter().enumerate() {
            let r = place(p.buttons[i]);
            let light = mix(0.13, 0.24, island.card_hover[i].get());
            let s = island.card_press[i].get();
            scaled(canvas, r.middle(), (s, s), || {
                canvas.draw_path(&squircle(r, r.h / 2.), &fill(gray(light)));
                let (x, y) = r.middle();
                match face {
                    Face::Text(text) => {
                        let style = Style {
                            align: TextAlign::Center,
                            ..LABEL
                        };
                        let inside = Rect::new(r.x + 10., r.y, r.w - 20., r.h);
                        self.short(canvas, text, inside, style, 1);
                    }
                    Face::Sign(s) => {
                        let done = if island.card_done == Some(i) {
                            island.card_check.get().clamp(0., 1.)
                        } else {
                            0.
                        };
                        canvas.save();
                        canvas.translate((x as f32, y as f32));
                        layer(canvas, 1. - done, 5. * done, || sign(canvas, *s));
                        super::small::check(canvas, done);
                        canvas.restore();
                    }
                }
            });
        }
    }

    /// Of the list of those who use the microphone and so on.
    fn row(&self, canvas: &Canvas, island: &Island, row: &Row, r: Rect, light: f64) {
        const INSIDE: f64 = 6.;
        const SYMBOL: f64 = 27.;
        const LENGTH: f64 = 64.;
        let rtl = i18n::language().right_to_left;
        // From the side where a line begins.
        let place = |x: f64, y: f64, w: f64, h: f64| {
            let x = if rtl { r.right() - x - w } else { r.x + x };
            Rect::new(x, r.y + y, w, h)
        };
        if light > 0.001 {
            canvas.draw_path(&squircle(r, 11.), &fill(gray(light)));
        }
        let over = row.until.is_some();
        let round = place(INSIDE, (r.h - SYMBOL) / 2., SYMBOL, SYMBOL);
        let (x, y) = round.middle();
        canvas.draw_circle((x as f32, y as f32), SYMBOL as f32 / 2., &fill(gray(0.13)));
        canvas.save();
        canvas.translate((x as f32, y as f32));
        canvas.scale((1.25, 1.25));
        layer(canvas, if over { 0.4 } else { 1. }, 0., || {
            super::live::symbol(canvas, row.sensor);
        });
        canvas.restore();

        let from = INSIDE + SYMBOL + 10.;
        let wide = r.w - from - INSIDE;
        let name = Style {
            color: if over { gray(0.55) } else { WHITE },
            align: super::start(),
            ..TITLE
        };
        self.short(
            canvas,
            &row.name,
            place(from, 3., wide - LENGTH, 17.),
            name,
            1,
        );
        let small = Style {
            size: 11.,
            weight: Weight::NORMAL,
            color: gray(if over { 0.42 } else { 0.6 }),
            align: super::start(),
            ..LABEL
        };
        self.short(canvas, &row.text, place(from, 19., wide, 14.), small, 1);
        let length = Style {
            size: 13.,
            color: gray(if over { 0.42 } else { 0.85 }),
            align: if rtl {
                TextAlign::Left
            } else {
                TextAlign::Right
            },
            ..LABEL
        };
        let text = row.length(island.agenda.time());
        // The line below needs all the room.
        let at = place(r.w - INSIDE - LENGTH, 3., LENGTH, 17.);
        self.text(canvas, &text, at, length);
    }

    fn card_progress(&self, canvas: &Canvas, island: &Island, card: &Card, p: &Places, rtl: bool) {
        let part = island.card_progress.get().clamp(0., 1.);
        canvas.save();
        if rtl {
            canvas.scale((-1., 1.));
        }
        let color = if card.sort == Sort::AirDrop {
            opaque(BLUE)
        } else {
            white(0.55)
        };
        super::level(canvas, p.bar, part, white(0.15), &fill(color), true);
        canvas.restore();
        let style = Style {
            size: 11.,
            color: gray(0.55),
            ..LABEL
        };
        let below = Rect::new(p.bar.x, p.bar.y + 10., p.bar.w, 14.);
        let aligns = if rtl {
            [TextAlign::Right, TextAlign::Left]
        } else {
            [TextAlign::Left, TextAlign::Right]
        };
        for (text, align) in card.ends.iter().zip(aligns) {
            self.text(canvas, text, below, Style { align, ..style });
        }
    }

    /// With an ellipsis if it does not fit in so many lines. It stands at the top of its place.
    fn short(&self, canvas: &Canvas, text: &str, r: Rect, style: Style, lines: usize) {
        let p = self.lines(text, style, lines);
        let mut p = p.borrow_mut();
        p.layout(r.w as f32);
        let high = f64::from(p.height());
        let y = if lines == 1 {
            r.y + (r.h - high) / 2.
        } else {
            r.y
        };
        super::paint(canvas, &p, r.x, y);
    }

    /// How many lines a text needs, up to `most`.
    pub fn count_lines(&self, text: &str, most: usize, wide: f64) -> usize {
        if text.is_empty() {
            return 0;
        }
        let style = Style {
            size: 12.5,
            weight: Weight::NORMAL,
            ..LABEL
        };
        let p = self.lines(text, style, most);
        let mut p = p.borrow_mut();
        p.layout(wide as f32);
        ((f64::from(p.height()) / LINE).round() as usize).clamp(1, most)
    }

    fn card_picture(&mut self, canvas: &Canvas, picture: &Artwork, r: Rect, radius: f64) {
        if self
            .card_image
            .as_ref()
            .is_none_or(|(id, _)| *id != picture.id)
        {
            let bytes = picture.bytes.as_ref();
            let image = bytes.and_then(|b| Image::from_encoded(Data::new_copy(b)));
            self.card_image = image.map(|i| (picture.id, i));
        }
        let Some((_, image)) = &self.card_image else {
            return;
        };
        // It fills its place, and what is too much is cut off.
        let (iw, ih) = (f64::from(image.width()), f64::from(image.height()));
        let s = (r.w / iw).max(r.h / ih);
        let from = Rect::new((iw - r.w / s) / 2., (ih - r.h / s) / 2., r.w / s, r.h / s);
        canvas.save();
        canvas.clip_path(&squircle(r, radius), None, true);
        let sampling =
            SamplingOptions::new(skia_safe::FilterMode::Linear, skia_safe::MipmapMode::Linear);
        canvas.draw_image_rect_with_sampling_options(
            image,
            Some((&rect(from), skia_safe::canvas::SrcRectConstraint::Fast)),
            rect(r),
            sampling,
            &fill(WHITE),
        );
        canvas.restore();
        canvas.draw_path(&squircle(r, radius), &stroke(white(0.12), 0.75));
    }

    /// A download beside the notch: its picture on one side and a ring on the other.
    pub(super) fn download_row(&mut self, canvas: &Canvas, island: &Island, width: f64) {
        let p = island.download_row.get().clamp(0., 1.);
        let Some(card) = island.download.as_ref().filter(|_| p > 0.002) else {
            return;
        };
        let o = &island.options;
        let middle = o.notch.1 / 2.;
        let side = if i18n::language().right_to_left {
            -1.
        } else {
            1.
        };
        let edge = side * width / 2.;
        let size = o.or(20., 16.);
        let thin = mix(0.1, 1., p);
        layer(canvas, p, 10. * (1. - p), || {
            scaled(canvas, (-edge, middle), (thin, 1.), || {
                let x = -edge + side * o.or(17.5, 15.5);
                let r = Rect::new(x - size / 2., middle - size / 2., size, size);
                match &card.picture {
                    Some(picture) if card.sort != Sort::AirDrop => {
                        self.card_picture(canvas, picture, r, o.or(5., 4.));
                    }
                    _ => {
                        let runs = card.clock.is_none_or(|c| c.runs);
                        mark(canvas, card.mark, (x, middle), 1., runs, island.now);
                    }
                }
            });
            scaled(canvas, (edge, middle), (thin, 1.), || {
                if card.has_side_text() {
                    let (text, color) = match card.clock {
                        Some(clock) => (clock.text(island.now), clock_color(clock.runs)),
                        None => (card.ends[0].clone(), WHITE),
                    };
                    let w = 60.;
                    let end = edge - side * o.or(10., 9.);
                    let r = Rect::new(if side > 0. { end - w } else { end }, 0., w, 2. * middle);
                    let style = Style {
                        size: 12.,
                        color,
                        align: if side > 0. {
                            TextAlign::Right
                        } else {
                            TextAlign::Left
                        },
                        ..LABEL
                    };
                    self.text(canvas, &text, r, style);
                    return;
                }
                let x = edge - side * o.or(17.5, 15.5);
                let (thick, radius) = (o.or(2.5, 2.), o.or(5.75, 5.));
                let center = (x as f32, middle as f32);
                if let Mark::AirDrop(stage) = card.mark
                    && card.progress.is_none()
                {
                    return waits(canvas, stage, center, radius as f32, island.now);
                }
                canvas.draw_circle(center, radius as f32, &stroke(white(0.22), thick as f32));
                let round = SkRect::from_xywh(
                    (x - radius) as f32,
                    (middle - radius) as f32,
                    (2. * radius) as f32,
                    (2. * radius) as f32,
                );
                let mut line = stroke(WHITE, thick as f32);
                line.set_stroke_cap(PaintCap::Round);
                let part = island.card_progress.get().clamp(0., 1.) as f32;
                canvas.draw_arc(round, -90., 360. * part, false, &line);
            });
        });
    }

    /// The screenshot itself, where the symbol of a HUD is.
    pub(super) fn thumbnail(&mut self, canvas: &Canvas, card: &Card, x: f64, y: f64, s: f64) {
        let Some(picture) = &card.picture else { return };
        let (w, h) = (26. * s, (26. / card.aspect).clamp(14., 20.) * s);
        self.card_picture(
            canvas,
            picture,
            Rect::new(x - w / 2., y - h / 2., w, h),
            4. * s,
        );
    }
}

/// From 0 to 1, again and again, `often` in a second.
fn phase(now: f64, often: f64) -> f64 {
    (now * often).fract()
}

/// The symbol of AirDrop: waves from the middle. They spread while it looks for others, and an
/// arrow goes up or down while something does.
fn airdrop(canvas: &Canvas, stage: Stage, now: f64) {
    let ring = |radius: f64, alpha: f64, from: f32, angle: f32| {
        let r = radius as f32;
        let mut line = stroke(faint(BLUE, alpha), 1.5);
        line.set_stroke_cap(PaintCap::Round);
        let round = SkRect::from_xywh(-r, -r, 2. * r, 2. * r);
        canvas.draw_arc(round, from, angle, false, &line);
    };
    match stage {
        Stage::Drop => {
            canvas.draw_circle((0., 0.), 1.9, &fill(opaque(BLUE)));
            for (radius, after) in [(4.7, 0.), (7.7, 0.18)] {
                let wave = ((phase(now, 0.8) - after) * std::f64::consts::TAU).sin();
                ring(radius, 0.75 + 0.25 * wave, 135., 270.);
            }
        }
        Stage::Search => {
            canvas.draw_circle((0., 0.), 1.9, &fill(opaque(BLUE)));
            for i in 0..3 {
                let p = phase(now + f64::from(i) / 1.8, 0.6);
                ring(mix(2.2, 8.4, p), (1. - p) * (p * 6.).min(1.), 0., 360.);
            }
        }
        Stage::Up | Stage::Down => {
            canvas.draw_circle((0., 0.), 7.8, &stroke(faint(BLUE, 0.45), 1.3));
            canvas.save();
            let inside = Rect::new(-7., -7., 14., 14.);
            canvas.clip_path(&squircle(inside, 7.), None, true);
            if stage == Stage::Up {
                canvas.scale((1., -1.));
            }
            for i in 0..2 {
                let p = phase(now + f64::from(i) / 1.8, 0.9);
                let mut line = stroke(faint(BLUE, (p * std::f64::consts::PI).sin()), 1.7);
                line.set_stroke_cap(PaintCap::Round)
                    .set_stroke_join(PaintJoin::Round);
                let y = mix(-6.5, 6.5, p) as f32;
                let mut b = PathBuilder::new();
                b.move_to((-2.8, y - 0.6))
                    .line_to((0., y + 2.2))
                    .line_to((2.8, y - 0.6));
                canvas.draw_path(&b.detach(), &line);
                canvas.draw_line((0., y - 3.4), (0., y + 2.), &line);
            }
            canvas.restore();
        }
        Stage::Rest | Stage::Done | Stage::Failed => {
            canvas.draw_circle((0., 0.), 1.9, &fill(opaque(BLUE)));
            // Open at the bottom.
            for radius in [4.7, 7.7] {
                ring(radius, 1., 135., 270.);
            }
        }
    }
}

/// Where a ring would say how much is done.
fn waits(canvas: &Canvas, stage: Stage, (x, y): (f32, f32), radius: f32, now: f64) {
    canvas.save();
    canvas.translate((x, y));
    match stage {
        Stage::Done => super::small::check(canvas, 1.),
        Stage::Failed => {
            let mut line = stroke(opaque(ROSE), 2.2);
            line.set_stroke_cap(PaintCap::Round);
            canvas.draw_line((0., -5.), (0., 1.), &line);
            canvas.draw_circle((0., 5.), 1.3, &fill(opaque(ROSE)));
        }
        Stage::Rest | Stage::Drop => {}
        Stage::Search | Stage::Up | Stage::Down => {
            canvas.draw_circle((0., 0.), radius, &stroke(white(0.16), 2.));
            let mut line = stroke(white(0.85), 2.);
            line.set_stroke_cap(PaintCap::Round);
            let round = SkRect::from_xywh(-radius, -radius, 2. * radius, 2. * radius);
            let from = phase(now, 1.1) * 360.;
            canvas.draw_arc(round, from as f32, 80., false, &line);
        }
    }
    canvas.restore();
}

/// Down into a tray.
fn arrow(canvas: &Canvas) {
    arrow_at(canvas, WHITE, 0.);
}

/// So much lower.
fn arrow_at(canvas: &Canvas, color: skia_safe::Color, low: f32) {
    let mut line = stroke(color, 1.7);
    line.set_stroke_cap(PaintCap::Round)
        .set_stroke_join(PaintJoin::Round);
    canvas.draw_line((0., low - 6.), (0., low + 2.), &line);
    let mut b = PathBuilder::new();
    b.move_to((-3.5, low - 1.3))
        .line_to((0., low + 2.2))
        .line_to((3.5, low - 1.3));
    canvas.draw_path(&b.detach(), &line);
    canvas.draw_line((-5.5, 6.), (5.5, 6.), &line);
}

fn sign(canvas: &Canvas, s: Sign) {
    let mut line = stroke(WHITE, 1.5);
    line.set_stroke_cap(PaintCap::Round)
        .set_stroke_join(PaintJoin::Round);
    let mut b = PathBuilder::new();
    match s {
        // A pencil.
        Sign::Edit => {
            b.move_to((-5.5, 5.5))
                .line_to((-4.8, 2.2))
                .line_to((2.6, -5.2))
                .line_to((5.2, -2.6))
                .line_to((-2.2, 4.8))
                .close()
                .move_to((0.8, -3.4))
                .line_to((3.4, -0.8));
        }
        Sign::Copy => {
            let sheet = |x, y| SkRect::from_xywh(x, y, 8., 8.);
            canvas.draw_rrect(super::small::round(sheet(-2., -2.), 2.), &line);
            b.move_to((-5., 2.))
                .quad_to((-6., 2.), (-6., 1.))
                .line_to((-6., -4.))
                .quad_to((-6., -6.), (-4., -6.))
                .line_to((1., -6.))
                .quad_to((2., -6.), (2., -5.));
        }
        Sign::Folder => {
            b.move_to((-6., 4.5))
                .line_to((-6., -4.5))
                .line_to((-1.8, -4.5))
                .line_to((0., -2.7))
                .line_to((6., -2.7))
                .line_to((6., 4.5))
                .close();
        }
        Sign::Trash => {
            b.move_to((-5.5, -3.8))
                .line_to((5.5, -3.8))
                .move_to((-1.8, -3.8))
                .line_to((-1.8, -5.8))
                .line_to((1.8, -5.8))
                .line_to((1.8, -3.8))
                .move_to((-4.2, -3.8))
                .line_to((-3.5, 5.8))
                .line_to((3.5, 5.8))
                .line_to((4.2, -3.8));
        }
    }
    canvas.draw_path(&b.detach(), &line);
}
