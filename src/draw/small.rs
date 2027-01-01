//! Confirmations of what the user has just done: a copy, a screenshot, another workspace.

use super::{
    EMERALD, LABEL, Painter, Style, WHITE, fill, gray, layer, mix, opaque, rect, scaled, stroke,
};
use crate::clipboard::Copied;
use crate::i18n;
use crate::island::{HudKind, Island, Place, Rect};
use skia_safe::{
    Canvas, Color, PaintCap, PaintJoin, Path, PathBuilder, PathMeasure, RRect, Rect as SkRect,
    font_style::Weight, textlayout::TextAlign,
};

/// More workspaces than this do not fit. Then the dots move along.
const DOTS: f64 = 6.;
const DOT: f64 = 4.5;
const DOT_STEP: f64 = 8.5;
/// What the current one is wider.
const LONG: f64 = 7.5;

impl Painter {
    /// What it is about, from `x` on.
    pub(super) fn small_start(&mut self, canvas: &Canvas, island: &Island, x: f64, middle: f64) {
        let o = &island.options;
        let rtl = i18n::language().right_to_left;
        let hud = island.hud;
        if hud.kind == HudKind::Workspace {
            let r = Rect::new(x + o.or(11., 9.5), middle - 9., 58., 18.);
            self.changing_word(
                canvas,
                island,
                if rtl { r.mirrored() } else { r },
                start(rtl),
            );
            return;
        }
        let center = x + o.or(17.5, 15.5);
        let at = if rtl { -center } else { center };
        canvas.save();
        canvas.translate((at as f32, middle as f32));
        let s = o.or(1., 0.88) as f32;
        canvas.scale((s, s));
        match hud.kind {
            HudKind::Copied => sheets(canvas, island.parts[0].get(), hud.copied),
            HudKind::Screenshot => match &island.offer {
                Some(card) => {
                    let p = island.parts[0].get();
                    let s = mix(0.5, 1., p);
                    layer(canvas, p.clamp(0., 1.), 0., || {
                        self.thumbnail(canvas, card, 2., 0., s);
                    });
                }
                None => frame(canvas, island.parts[0].get()),
            },
            _ => super::keyboard(canvas, island),
        }
        canvas.restore();
    }

    /// The answer on the other side of the notch. It ends at `end`.
    pub(super) fn small_end(&self, canvas: &Canvas, island: &Island, end: f64, middle: f64) {
        let o = &island.options;
        let rtl = i18n::language().right_to_left;
        let hud = island.hud;
        match hud.kind {
            HudKind::Workspace => {
                canvas.save();
                canvas.translate((0., middle as f32));
                canvas.scale((if rtl { -1. } else { 1. }, 1.));
                dots(
                    canvas,
                    hud.place,
                    island.hud_value.get(),
                    end - o.or(11., 9.5),
                );
                canvas.restore();
            }
            HudKind::Layout => {
                let r = Rect::new(end - o.or(10., 8.5) - 60., middle - 9., 60., 18.);
                let align = if rtl {
                    TextAlign::Left
                } else {
                    TextAlign::Right
                };
                self.changing_word(canvas, island, if rtl { r.mirrored() } else { r }, align);
            }
            _ => {
                let center = end - o.or(17.5, 15.5);
                canvas.save();
                let at = if rtl { -center } else { center };
                canvas.translate((at as f32, middle as f32));
                let s = o.or(1., 0.88) as f32;
                canvas.scale((s, s));
                check(canvas, island.parts[1].get());
                canvas.restore();
            }
        }
    }

    /// The one before leaves in the direction of the change.
    fn changing_word(&self, canvas: &Canvas, island: &Island, r: Rect, align: TextAlign) {
        let style = Style {
            weight: Weight::SEMI_BOLD,
            align,
            ..LABEL
        };
        let p = island.parts[0].get();
        let (before, up) = island.word_before;
        let before = before.to_string();
        let way = if up { -1. } else { 1. };
        let word = island.hud.word.to_string();
        if before.is_empty() || before == word {
            self.text(canvas, &word, r, style);
            return;
        }
        for (text, shown, y) in [
            (&before, 1. - p, way * 12. * p),
            (&word, p, -way * 12. * (1. - p)),
        ] {
            let shown = shown.clamp(0., 1.);
            layer(canvas, shown, 4. * (1. - shown), || {
                self.text(canvas, text, Rect { y: r.y + y, ..r }, style);
            });
        }
    }
}

fn start(rtl: bool) -> TextAlign {
    if rtl {
        TextAlign::Right
    } else {
        TextAlign::Left
    }
}

pub(super) fn round(r: SkRect, radius: f32) -> RRect {
    RRect::new_rect_xy(r, radius, radius)
}

/// A second sheet comes out of the first.
fn sheets(canvas: &Canvas, p: f64, what: Copied) {
    let sheet = SkRect::from_xywh(-4.75, -6., 9.5, 12.);
    let out = (2.25 * p) as f32;
    canvas.save();
    canvas.translate((-out, -out));
    canvas.draw_rrect(round(sheet, 2.5), &stroke(gray(0.6), 1.4));
    canvas.restore();
    canvas.save();
    canvas.translate((out, out));
    // It covers the one behind it, with a gap.
    canvas.draw_rrect(
        round(sheet.with_outset((1.9, 1.9)), 4.2),
        &fill(Color::BLACK),
    );
    canvas.draw_rrect(round(sheet.with_outset((0.7, 0.7)), 3.), &fill(WHITE));
    let mut ink = stroke(Color::BLACK, 1.3);
    ink.set_stroke_cap(PaintCap::Round)
        .set_stroke_join(PaintJoin::Round);
    match what {
        Copied::Text => {
            for (y, to) in [(-3., 2.4), (0., 2.4), (3., 0.4)] {
                canvas.draw_line((-2.4, y), (to, y), &ink);
            }
        }
        // A folder.
        Copied::Files => {
            let mut b = PathBuilder::new();
            b.move_to((-3., -1.9))
                .line_to((-0.9, -1.9))
                .line_to((0.1, -0.9))
                .line_to((3., -0.9))
                .line_to((3., 2.5))
                .line_to((-3., 2.5))
                .close();
            ink.set_stroke_width(1.2);
            canvas.draw_path(&b.detach(), &ink);
        }
        // Mountains and the sun.
        Copied::Picture => {
            canvas.draw_circle((1.6, -2.8), 1.1, &fill(Color::BLACK));
            let mut b = PathBuilder::new();
            b.move_to((-3.1, 2.9))
                .line_to((-0.9, -0.3))
                .line_to((0.7, 1.9))
                .line_to((1.5, 1.))
                .line_to((3.1, 2.9));
            canvas.draw_path(&b.detach(), &ink);
        }
    }
    canvas.restore();
}

/// Draws itself.
pub(super) fn check(canvas: &Canvas, p: f64) {
    if p <= 0.01 {
        return;
    }
    let mut b = PathBuilder::new();
    b.move_to((-5., 0.4))
        .line_to((-1.6, 3.8))
        .line_to((5., -3.6));
    let whole: Path = b.detach();
    let mut measure = PathMeasure::new(&whole, false, None);
    let long = measure.length() * p.clamp(0., 1.) as f32;
    let mut paint = stroke(opaque(EMERALD), 2.2);
    paint
        .set_stroke_cap(PaintCap::Round)
        .set_stroke_join(PaintJoin::Round);
    let s = mix(0.8, 1., p);
    let mut part = PathBuilder::new();
    if measure.get_segment(0., long, &mut part, true) {
        let part = part.detach();
        scaled(canvas, (0., 0.), (s, s), || {
            canvas.draw_path(&part, &paint);
        });
    }
}

/// The corners of a picture close in, and it flashes.
fn frame(canvas: &Canvas, p: f64) {
    let (w, h) = (mix(9.5, 7.25, p) as f32, mix(8., 5.75, p) as f32);
    let (long, bend) = (2.5, 2.);
    let mut paint = stroke(WHITE, 1.5);
    paint.set_stroke_cap(PaintCap::Round);
    for (x, y) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
        let mut b = PathBuilder::new();
        b.move_to((x * w, y * (h - bend - long / 2.)))
            .line_to((x * w, y * (h - bend)))
            .quad_to((x * w, y * h), (x * (w - bend), y * h))
            .line_to((x * (w - bend - long / 2.), y * h));
        canvas.draw_path(&b.detach(), &paint);
    }
    let flash = (1. - (2. * p - 1.).abs()).clamp(0., 1.);
    let inner = SkRect::from_xywh(-4.25, -2.75, 8.5, 5.5);
    canvas.draw_rrect(round(inner, 1.5), &fill(gray(mix(0.55, 1., flash))));
}

/// One for each workspace. The long one goes to where the user is.
fn dots(canvas: &Canvas, place: Place, at: f64, end: f64) {
    let count = f64::from(place.count.max(1));
    let shown = count.min(DOTS);
    let wide = (shown - 1.) * DOT_STEP + DOT + LONG;
    // The first that is seen.
    let first = (at - (DOTS - 1.) / 2.).clamp(0., count - shown);
    let from = end - wide;
    for i in 0..place.count {
        let n = f64::from(i);
        let near = (1. - (n - at).abs()).clamp(0., 1.);
        let past = (n - at).clamp(0., 1.);
        let x = from + (n - first) * DOT_STEP + past * LONG;
        // Those at the ends fade while they move along.
        let inside = (n - first + 1.).min(first + shown - n).clamp(0., 1.);
        let used = place.used >> i.min(31) & 1 == 1;
        let light = mix(if used { 0.5 } else { 0.25 }, 1., near) * inside;
        let r = Rect::new(x, -DOT / 2., DOT + near * LONG, DOT);
        canvas.draw_rrect(round(rect(r), DOT as f32 / 2.), &fill(super::white(light)));
    }
}
