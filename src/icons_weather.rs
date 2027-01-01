//! Symbols of the calendar and of the weather. The outlines are of Phosphor Icons (MIT license, see
//! assets/icons), and those of the weather are put together from them and from simple shapes.

use crate::agenda::{Sand, Sign, Sky};
use crate::weather::Condition;
use skia_safe::{
    BlendMode, Canvas, Color, Paint, PaintCap, PaintJoin, PaintStyle, Path, canvas::SaveLayerRec,
    utils::parse_path,
};

pub const AMBER_BRIGHT: Color = Color::from_rgb(251, 195, 55);
pub const SKY: Color = Color::from_rgb(14, 165, 233);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Cloud,
    Sun,
    Moon,
    MoonStars,
    Bolt,
    Question,
    Pin,
    Camera,
    Star,
    Gift,
    Page,
    Gauge,
    SandLow,
    Sand,
    SandHigh,
}

/// The side of the square in which the outlines are.
const SQUARE: f32 = 256.;

impl Shape {
    const fn outline(self) -> &'static str {
        match self {
            Self::Cloud => {
                "M160.06,40A88.1,88.1,0,0,0,81.29,88.67h0A87.48,87.48,0,0,0,72,127.73,8.18,8.18,0,0,1,64.57,136,8,8,0,0,1,56,128a103.66,103.66,0,0,1,5.34-32.92,4,4,0,0,0-4.75-5.18A64.09,64.09,0,0,0,8,152c0,35.19,29.75,64,65,64H160a88.09,88.09,0,0,0,87.93-91.48C246.11,77.54,207.07,40,160.06,40Z"
            }
            Self::Sun => {
                "M120,40V16a8,8,0,0,1,16,0V40a8,8,0,0,1-16,0Zm8,24a64,64,0,1,0,64,64A64.07,64.07,0,0,0,128,64ZM58.34,69.66A8,8,0,0,0,69.66,58.34l-16-16A8,8,0,0,0,42.34,53.66Zm0,116.68-16,16a8,8,0,0,0,11.32,11.32l16-16a8,8,0,0,0-11.32-11.32ZM192,72a8,8,0,0,0,5.66-2.34l16-16a8,8,0,0,0-11.32-11.32l-16,16A8,8,0,0,0,192,72Zm5.66,114.34a8,8,0,0,0-11.32,11.32l16,16a8,8,0,0,0,11.32-11.32ZM48,128a8,8,0,0,0-8-8H16a8,8,0,0,0,0,16H40A8,8,0,0,0,48,128Zm80,80a8,8,0,0,0-8,8v24a8,8,0,0,0,16,0V216A8,8,0,0,0,128,208Zm112-88H216a8,8,0,0,0,0,16h24a8,8,0,0,0,0-16Z"
            }
            Self::Moon => {
                "M235.54,150.21a104.84,104.84,0,0,1-37,52.91A104,104,0,0,1,32,120,103.09,103.09,0,0,1,52.88,57.48a104.84,104.84,0,0,1,52.91-37,8,8,0,0,1,10,10,88.08,88.08,0,0,0,109.8,109.8,8,8,0,0,1,10,10Z"
            }
            Self::MoonStars => {
                "M240,96a8,8,0,0,1-8,8H216v16a8,8,0,0,1-16,0V104H184a8,8,0,0,1,0-16h16V72a8,8,0,0,1,16,0V88h16A8,8,0,0,1,240,96ZM144,56h8v8a8,8,0,0,0,16,0V56h8a8,8,0,0,0,0-16h-8V32a8,8,0,0,0-16,0v8h-8a8,8,0,0,0,0,16Zm65.14,94.33A88.07,88.07,0,0,1,105.67,46.86a8,8,0,0,0-10.6-9.06A96,96,0,1,0,218.2,160.93a8,8,0,0,0-9.06-10.6Z"
            }
            Self::Bolt => {
                "M213.85,125.46l-112,120a8,8,0,0,1-13.69-7l14.66-73.33L45.19,143.49a8,8,0,0,1-3-13l112-120a8,8,0,0,1,13.69,7L153.18,90.9l57.63,21.61a8,8,0,0,1,3,12.95Z"
            }
            Self::Question => {
                "M128,24A104,104,0,1,0,232,128,104.11,104.11,0,0,0,128,24Zm0,168a12,12,0,1,1,12-12A12,12,0,0,1,128,192Zm8-48.72V144a8,8,0,0,1-16,0v-8a8,8,0,0,1,8-8c13.23,0,24-9,24-20s-10.77-20-24-20-24,9-24,20v4a8,8,0,0,1-16,0v-4c0-19.85,17.94-36,40-36s40,16.15,40,36C168,125.38,154.24,139.93,136,143.28Z"
            }
            Self::Pin => {
                "M128,16a88.1,88.1,0,0,0-88,88c0,75.3,80,132.17,83.41,134.55a8,8,0,0,0,9.18,0C136,236.17,216,179.3,216,104A88.1,88.1,0,0,0,128,16Zm0,56a32,32,0,1,1-32,32A32,32,0,0,1,128,72Z"
            }
            Self::Camera => {
                "M192,72V184a16,16,0,0,1-16,16H32a16,16,0,0,1-16-16V72A16,16,0,0,1,32,56H176A16,16,0,0,1,192,72Zm58,.25a8.23,8.23,0,0,0-6.63,1.22L209.78,95.86A4,4,0,0,0,208,99.19v57.62a4,4,0,0,0,1.78,3.33l33.78,22.52a8,8,0,0,0,8.58.19,8.33,8.33,0,0,0,3.86-7.17V80A8,8,0,0,0,250,72.25Z"
            }
            Self::Star => {
                "M234.29,114.85l-45,38.83L203,211.75a16.4,16.4,0,0,1-24.5,17.82L128,198.49,77.47,229.57A16.4,16.4,0,0,1,53,211.75l13.76-58.07-45-38.83A16.46,16.46,0,0,1,31.08,86l59-4.76,22.76-55.08a16.36,16.36,0,0,1,30.27,0l22.75,55.08,59,4.76a16.46,16.46,0,0,1,9.37,28.86Z"
            }
            Self::Gift => {
                "M216,72H180.92c.39-.33.79-.65,1.17-1A29.53,29.53,0,0,0,192,49.57,32.62,32.62,0,0,0,158.44,16,29.53,29.53,0,0,0,137,25.91a54.94,54.94,0,0,0-9,14.48,54.94,54.94,0,0,0-9-14.48A29.53,29.53,0,0,0,97.56,16,32.62,32.62,0,0,0,64,49.57,29.53,29.53,0,0,0,73.91,71c.38.33.78.65,1.17,1H40A16,16,0,0,0,24,88v32a16,16,0,0,0,16,16v64a16,16,0,0,0,16,16h60a4,4,0,0,0,4-4V120H40V88h80v32h16V88h80v32H136v92a4,4,0,0,0,4,4h60a16,16,0,0,0,16-16V136a16,16,0,0,0,16-16V88A16,16,0,0,0,216,72ZM84.51,59a13.69,13.69,0,0,1-4.5-10A16.62,16.62,0,0,1,96.59,32h.49a13.69,13.69,0,0,1,10,4.5c8.39,9.48,11.35,25.2,12.39,34.92C109.71,70.39,94,67.43,84.51,59Zm87,0c-9.49,8.4-25.24,11.36-35,12.4C137.7,60.89,141,45.5,149,36.51a13.69,13.69,0,0,1,10-4.5h.49A16.62,16.62,0,0,1,176,49.08,13.69,13.69,0,0,1,171.49,59Z"
            }
            Self::Page => {
                "M208,32H184V24a8,8,0,0,0-16,0v8H88V24a8,8,0,0,0-16,0v8H48A16,16,0,0,0,32,48V208a16,16,0,0,0,16,16H208a16,16,0,0,0,16-16V48A16,16,0,0,0,208,32Zm0,48H48V48H72v8a8,8,0,0,0,16,0V48h80v8a8,8,0,0,0,16,0V48h24Z"
            }
            Self::Gauge => {
                "M240,152v24a16,16,0,0,1-16,16H115.93a4,4,0,0,1-3.24-6.35L174.27,101a8.21,8.21,0,0,0-1.37-11.3,8,8,0,0,0-11.37,1.61l-72,99.06A4,4,0,0,1,86.25,192H32a16,16,0,0,1-16-16V153.13c0-1.79,0-3.57.13-5.33a4,4,0,0,1,4-3.8H48a8,8,0,0,0,8-8.53A8.17,8.17,0,0,0,47.73,128H23.92a4,4,0,0,1-3.87-5c12-43.84,49.66-77.13,95.52-82.28a4,4,0,0,1,4.43,4V72a8,8,0,0,0,8.53,8A8.17,8.17,0,0,0,136,71.73V44.67a4,4,0,0,1,4.43-4A112.18,112.18,0,0,1,236.23,123a4,4,0,0,1-3.88,5H208.27a8.17,8.17,0,0,0-8.25,7.47,8,8,0,0,0,8,8.53h27.92a4,4,0,0,1,4,3.86C240,149.23,240,150.61,240,152Z"
            }
            Self::SandLow => {
                "M200,75.64V40a16,16,0,0,0-16-16H72A16,16,0,0,0,56,40V76a16.07,16.07,0,0,0,6.4,12.8L114.67,128,62.4,167.2A16.07,16.07,0,0,0,56,180v36a16,16,0,0,0,16,16H184a16,16,0,0,0,16-16V180.36a16.08,16.08,0,0,0-6.35-12.76L141.27,128l52.38-39.59A16.09,16.09,0,0,0,200,75.64ZM178.23,176H77.33L128,138ZM184,75.64,128,118,72,76V40H184Z"
            }
            Self::Sand => {
                "M200,75.64V40a16,16,0,0,0-16-16H72A16,16,0,0,0,56,40V76a16.07,16.07,0,0,0,6.4,12.8L114.67,128,62.4,167.2A16.07,16.07,0,0,0,56,180v36a16,16,0,0,0,16,16H184a16,16,0,0,0,16-16V180.36a16.09,16.09,0,0,0-6.35-12.77L141.27,128l52.38-39.59A16.09,16.09,0,0,0,200,75.64ZM184,180.36V216H72V180l48-36v24a8,8,0,0,0,16,0V144.08Zm0-104.72L178.23,80H77.33L72,76V40H184Z"
            }
            Self::SandHigh => {
                "M200,75.64V40a16,16,0,0,0-16-16H72A16,16,0,0,0,56,40V76a16.07,16.07,0,0,0,6.4,12.8L114.67,128,62.4,167.2A16.07,16.07,0,0,0,56,180v36a16,16,0,0,0,16,16H184a16,16,0,0,0,16-16V180.36a16.09,16.09,0,0,0-6.35-12.77L141.27,128l52.38-39.59A16.09,16.09,0,0,0,200,75.64ZM184,40V64H72V40Zm0,176H72V180l56-42,56,42.35Z"
            }
        }
    }

    fn path(self) -> Path {
        parse_path::from_svg(self.outline()).unwrap_or_default()
    }

    /// Around the middle, in a square of this size.
    pub fn draw(self, canvas: &Canvas, size: f64, color: Color) {
        self.paint(canvas, size as f32, &fill(color));
    }

    fn paint(self, canvas: &Canvas, size: f32, paint: &Paint) {
        let scale = size / SQUARE;
        canvas.save();
        canvas.scale((scale, scale));
        canvas.translate((-SQUARE / 2., -SQUARE / 2.));
        canvas.draw_path(&self.path(), paint);
        canvas.restore();
    }
}

impl From<Sand> for Shape {
    fn from(sand: Sand) -> Self {
        match sand {
            Sand::Low => Self::SandLow,
            Sand::Middle => Self::Sand,
            Sand::High => Self::SandHigh,
        }
    }
}

fn fill(color: Color) -> Paint {
    let mut p = Paint::default();
    p.set_anti_alias(true).set_color(color);
    p
}

fn line(color: Color, width: f32) -> Paint {
    let mut p = fill(color);
    p.set_style(PaintStyle::Stroke)
        .set_stroke_width(width)
        .set_stroke_cap(PaintCap::Round)
        .set_stroke_join(PaintJoin::Round);
    p
}

/// A filled circle with the picture cut out of it.
pub fn sign(canvas: &Canvas, sign: Sign, size: f64, color: Color) {
    let shape = match sign {
        Sign::Star => Shape::Star,
        Sign::Gift => Shape::Gift,
        Sign::Page => Shape::Page,
    };
    canvas.save_layer(&SaveLayerRec::default());
    canvas.draw_circle((0., 0.), size as f32 / 2., &fill(color));
    let mut cut = fill(Color::BLACK);
    cut.set_blend_mode(BlendMode::DstOut);
    shape.paint(canvas, size as f32 * 0.62, &cut);
    canvas.restore();
}

/// Around the middle, in a square of this size.
pub fn weather(canvas: &Canvas, sky: Sky, size: f64) {
    use Condition::*;
    let white = Color::WHITE;
    let all = SaveLayerRec::default();
    canvas.save_layer(&all);
    canvas.save();
    // From here on the square is 24 wide.
    let scale = size as f32 / 24.;
    canvas.scale((scale, scale));
    match sky.condition {
        Clear | MostlyClear if sky.day => Shape::Sun.paint(canvas, 25., &fill(AMBER_BRIGHT)),
        Clear | MostlyClear => Shape::MoonStars.paint(canvas, 23., &fill(white)),
        PartlyCloudy => {
            canvas.save();
            canvas.translate((5.5, -4.5));
            if sky.day {
                Shape::Sun.paint(canvas, 16., &fill(AMBER_BRIGHT));
            } else {
                Shape::Moon.paint(canvas, 14., &fill(white));
            }
            canvas.restore();
            canvas.translate((-1.5, 2.5));
            let mut gap = line(Color::BLACK, 28.);
            gap.set_blend_mode(BlendMode::DstOut);
            Shape::Cloud.paint(canvas, 20., &gap);
            Shape::Cloud.paint(canvas, 20., &fill(white));
        }
        Cloudy => Shape::Cloud.paint(canvas, 24., &fill(white)),
        Unknown => Shape::Question.paint(canvas, 24., &fill(white)),
        Foggy => {
            cloud(canvas);
            for (y, from, to) in [(6.8f32, -7.5f32, 7.5f32), (10.2, -5., 5.)] {
                canvas.draw_line((from, y), (to, y), &line(white, 1.7));
            }
        }
        Drizzle | Rain | HeavyRain => {
            cloud(canvas);
            let (drops, long): (&[f32], f32) = match sky.condition {
                Drizzle => (&[-4.5, 0., 4.5], 1.6),
                Rain => (&[-4.5, 0., 4.5], 4.),
                _ => (&[-6., -2., 2., 6.], 5.5),
            };
            for x in drops {
                let from = (x + 0.9, 6.6);
                canvas.draw_line(from, (from.0 - long * 0.4, 6.6 + long), &line(SKY, 1.8));
            }
        }
        Snow => {
            cloud(canvas);
            for (x, y) in [(-5., 7.), (0.5, 9.6), (6., 7.)] {
                flake(canvas, x, y, 2.3);
            }
        }
        Sleet => {
            cloud(canvas);
            for x in [-5f32, 5.] {
                canvas.draw_line((x + 0.9, 6.6), (x - 0.7, 10.6), &line(SKY, 1.8));
            }
            flake(canvas, 0.2, 8.6, 2.5);
        }
        Thunderstorms => {
            cloud(canvas);
            canvas.save();
            canvas.translate((0., 7.2));
            let mut gap = line(Color::BLACK, 50.);
            gap.set_blend_mode(BlendMode::DstOut);
            Shape::Bolt.paint(canvas, 11., &gap);
            Shape::Bolt.paint(canvas, 11., &fill(SKY));
            canvas.restore();
            for x in [-6.5f32, 6.5] {
                canvas.draw_line((x + 0.9, 6.6), (x - 0.3, 9.6), &line(SKY, 1.8));
            }
        }
    }
    canvas.restore();
    canvas.restore();
}

/// With room below it.
fn cloud(canvas: &Canvas) {
    canvas.save();
    canvas.translate((0., -3.6));
    Shape::Cloud.paint(canvas, 21., &fill(Color::WHITE));
    canvas.restore();
}

fn flake(canvas: &Canvas, x: f32, y: f32, long: f32) {
    canvas.save();
    canvas.translate((x, y));
    for _ in 0..3 {
        canvas.draw_line((0., -long), (0., long), &line(SKY, 1.3));
        canvas.rotate(60., None);
    }
    canvas.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_outline_can_be_read() {
        for s in [
            Shape::Cloud,
            Shape::Sun,
            Shape::Moon,
            Shape::MoonStars,
            Shape::Bolt,
            Shape::Question,
            Shape::Pin,
            Shape::Camera,
            Shape::Star,
            Shape::Gift,
            Shape::Page,
            Shape::Gauge,
            Shape::SandLow,
            Shape::Sand,
            Shape::SandHigh,
        ] {
            let path = parse_path::from_svg(s.outline()).expect("an outline");
            let bounds = path.compute_tight_bounds();
            // Curves are not exact.
            let side = SQUARE + 0.1;
            assert!(bounds.width() > SQUARE / 3., "{s:?}");
            assert!(
                bounds.right <= side && bounds.bottom <= side,
                "{s:?} {bounds:?}"
            );
        }
    }
}
