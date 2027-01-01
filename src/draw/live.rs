//! A small place beside the island with a symbol for each thing that records the user. It is there
//! as long as that goes on.

use super::{AMBER, GREEN, ROSE, fill, layer, opaque, scaled, stroke};
use crate::i18n;
use crate::island::{Island, LIVE_ROOM};
use crate::privacy::Sensor;
use skia_safe::{Canvas, Color, PaintCap, PathBuilder, RRect, Rect as SkRect};

/// Its place comes out from behind the island, so it is drawn first.
pub fn draw(canvas: &Canvas, island: &Island) {
    let Some(place) = island.live_at() else {
        return;
    };
    let out = island.live_out.get();
    let (wide, high) = (place.w, place.h);
    let (x, y) = place.middle();
    let marks = island.live_marks.each_ref().map(|m| m.get().max(0.));
    let inside = marks.iter().sum::<f64>().max(1.);
    let side = if i18n::language().right_to_left {
        -1.
    } else {
        1.
    };
    canvas.save();
    canvas.translate((x as f32, y as f32));
    let touch = island.live_touch.get() as f32;
    canvas.scale((touch, touch));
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
    let mut at = -inside / 2. * LIVE_ROOM;
    for (mark, draw) in marks.into_iter().zip([microphone, camera, recording]) {
        let s = mark.min(1.2);
        canvas.save();
        layer(
            canvas,
            (mark * out).clamp(0., 1.),
            4. * (1. - mark).clamp(0., 1.),
            || {
                canvas.translate(((side * (at + LIVE_ROOM * mark / 2.)) as f32, 0.));
                scaled(canvas, (0., 0.), (s, s), || draw(canvas));
            },
        );
        canvas.restore();
        at += LIVE_ROOM * mark;
    }
    canvas.restore();
}

/// The symbol of one, around the middle.
pub fn symbol(canvas: &Canvas, sensor: Sensor) {
    match sensor {
        Sensor::Microphone => microphone(canvas),
        Sensor::Camera => camera(canvas),
        Sensor::Screen => recording(canvas),
    }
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
