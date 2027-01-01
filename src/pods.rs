//! Headphones that turn in space while they are shown. Our own shapes: no models or videos.

use crate::island::Rect;
use skia_safe::{Canvas, Data, Paint, Rect as SkRect, RuntimeEffect};
use std::f64::consts::TAU;

/// Seconds for one turn.
const TURN: f64 = 6.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pods {
    Earbuds,
    /// With tips of silicone.
    Pro,
    OverEars,
}

/// Compiled once, when they are first shown.
#[derive(Default)]
pub struct Model(Option<RuntimeEffect>);

impl Model {
    /// `seconds` is how long it has been turning.
    pub fn draw(&mut self, canvas: &Canvas, pods: Pods, at: Rect, seconds: f64) {
        let effect = self.0.get_or_insert_with(|| {
            RuntimeEffect::make_for_shader(include_str!("pods.sksl"), None)
                .expect("a correct shader; a test compiles it")
        });
        // The front comes just after they have appeared.
        let (sin, cos) = ((seconds / TURN).fract() * TAU - 0.45).sin_cos();
        let scale = f64::from(canvas.local_to_device_as_3x3().scale_x().abs()).max(0.1);
        let pixel = 96. / (at.w * scale);
        let kind = match pods {
            Pods::Earbuds => 0.,
            Pods::Pro => 1.,
            Pods::OverEars => 2.,
        };
        let uniforms: Vec<u8> = [at.x, at.y, at.w, pixel, cos, sin, kind]
            .into_iter()
            .flat_map(|v| (v as f32).to_ne_bytes())
            .collect();
        let mut paint = Paint::default();
        paint.set_shader(effect.make_shader(Data::new_copy(&uniforms), &[], None));
        let r = SkRect::from_xywh(at.x as f32, at.y as f32, at.w as f32, at.h as f32);
        canvas.draw_rect(r, &paint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skia_safe::surfaces;

    fn picture(pods: Pods, seconds: f64) -> Vec<u8> {
        let mut s = surfaces::raster_n32_premul((32, 32)).unwrap();
        Model::default().draw(s.canvas(), pods, Rect::new(0., 0., 32., 32.), seconds);
        s.peek_pixels().unwrap().bytes().unwrap().to_vec()
    }

    const ALL: [Pods; 3] = [Pods::Earbuds, Pods::Pro, Pods::OverEars];

    #[test]
    fn they_can_be_seen_and_turn() {
        for pods in ALL {
            let (a, b) = (picture(pods, 0.), picture(pods, 1.));
            let seen = a.chunks(4).filter(|p| p[3] > 200).count();
            // They fill a little more than half of the width and of the height.
            assert!((80..250).contains(&seen), "{pods:?}: {seen}");
            assert_ne!(a, b);
            assert_eq!(a, picture(pods, TURN), "{pods:?} jump after a turn");
        }
    }

    #[test]
    fn they_stay_away_from_the_edge() {
        for pods in ALL {
            for step in 0..12 {
                let picture = picture(pods, f64::from(step) * TURN / 12.);
                for (i, p) in picture.chunks(4).enumerate() {
                    let (x, y) = (i % 32, i / 32);
                    let near = x.min(y).min(31 - x).min(31 - y) < 4;
                    assert!(!near || p[3] == 0, "{pods:?} at {x}, {y}, step {step}");
                }
            }
        }
    }
}
