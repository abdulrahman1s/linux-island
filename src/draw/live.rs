//! A small place beside the island with a symbol for each thing that records the user. It is there
//! as long as that goes on.

use super::{AMBER, GREEN, ROSE, fill, layer, opaque, scaled, stroke};
use crate::i18n;
use crate::island::Island;
use skia_safe::{Canvas, Color, PaintCap, PathBuilder, RRect, Rect as SkRect};

const GAP: f64 = 5.;
const ROOM: f64 = 15.;

/// Its place comes out from behind the island, so it is drawn first.
pub fn draw(canvas: &Canvas, island: &Island) {
    let out = island.live_out.get();
    if out < 0.002 {
        return;
    }
    let o = &island.options;
    let (w, _, x) = island.size();
    let high = o.or(22., 19.5_f64.min(o.notch.1));
    let middle = o.notch.1 / 2.;
    let marks = island.live_marks.each_ref().map(|m| m.get().max(0.));
    let inside = marks.iter().sum::<f64>().max(1.);
    let wide = high + (inside - 1.) * ROOM;
    let side = if i18n::language().right_to_left {
        -1.
    } else {
        1.
    };
    let edge = w / 2. * island.scale().0 + side * x;
    let from = edge + GAP * out - wide * (1. - out);
    canvas.save();
    canvas.translate(((side * (from + wide / 2.)) as f32, middle as f32));
    let shape = SkRect::from_xywh(
        (-wide / 2.) as f32,
        (-high / 2.) as f32,
        wide as f32,
        high as f32,
    );
    let radius = high as f32 / 2.;
    canvas.draw_rrect(
        RRect::new_rect_xy(shape, radius, radius),
        &fill(Color::BLACK),
    );
    let mut at = -inside / 2. * ROOM;
    for (mark, draw) in marks.into_iter().zip([microphone, camera, recording]) {
        let s = mark.min(1.2);
        canvas.save();
        layer(
            canvas,
            (mark * out).clamp(0., 1.),
            4. * (1. - mark).clamp(0., 1.),
            || {
                canvas.translate(((side * (at + ROOM * mark / 2.)) as f32, 0.));
                scaled(canvas, (0., 0.), (s, s), || draw(canvas));
            },
        );
        canvas.restore();
        at += ROOM * mark;
    }
    canvas.restore();
}

fn microphone(canvas: &Canvas) {
    let color = opaque(AMBER);
    let body = SkRect::from_xywh(-1.9, -5.4, 3.8, 6.9);
    canvas.draw_rrect(RRect::new_rect_xy(body, 1.9, 1.9), &fill(color));
    let mut line = stroke(color, 1.2);
    line.set_stroke_cap(PaintCap::Round);
    canvas.draw_arc(
        SkRect::from_xywh(-3.8, -4.2, 7.6, 7.6),
        10.,
        160.,
        false,
        &line,
    );
    canvas.draw_line((0., 3.5), (0., 5.2), &line);
}

fn camera(canvas: &Canvas) {
    let color = opaque(GREEN);
    let body = SkRect::from_xywh(-5.4, -3.4, 7.2, 6.8);
    canvas.draw_rrect(RRect::new_rect_xy(body, 1.8, 1.8), &fill(color));
    let mut b = PathBuilder::new();
    b.move_to((2.6, -0.9))
        .line_to((5.2, -2.7))
        .line_to((5.2, 2.7))
        .line_to((2.6, 0.9))
        .close();
    canvas.draw_path(&b.detach(), &fill(color));
}

fn recording(canvas: &Canvas) {
    canvas.draw_circle((0., 0.), 4.7, &stroke(opaque(ROSE), 1.2));
    canvas.draw_circle((0., 0.), 2.7, &fill(opaque(ROSE)));
}
