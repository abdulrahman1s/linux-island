//! Symbols of Phosphor Icons and, where noted, Tabler Icons. Both have the MIT license: see assets/icons.

use skia_safe::{Canvas, Color, Paint, Path, utils::parse_path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Moon,
    Headphones,
    Speakers,
    Monitor,
    Laptop,
    Walk,
    /// Of Tabler.
    Earbuds,
}

impl Icon {
    /// The size of its square and its outline.
    const fn outline(self) -> (f32, &'static str) {
        match self {
            Self::Moon => (
                256.,
                "M235.54,150.21a104.84,104.84,0,0,1-37,52.91A104,104,0,0,1,32,120,103.09,103.09,0,0,1,52.88,57.48a104.84,104.84,0,0,1,52.91-37,8,8,0,0,1,10,10,88.08,88.08,0,0,0,109.8,109.8,8,8,0,0,1,10,10Z",
            ),
            Self::Headphones => (
                256.,
                "M232,128v56a24,24,0,0,1-24,24H192a24,24,0,0,1-24-24V144a24,24,0,0,1,24-24h23.65a87.71,87.71,0,0,0-87-80H128a88,88,0,0,0-87.64,80H64a24,24,0,0,1,24,24v40a24,24,0,0,1-24,24H48a24,24,0,0,1-24-24V128A104.11,104.11,0,0,1,201.89,54.66,103.41,103.41,0,0,1,232,128Z",
            ),
            Self::Speakers => (
                256.,
                "M152,160a24,24,0,1,1-24-24A24,24,0,0,1,152,160ZM208,40V216a16,16,0,0,1-16,16H64a16,16,0,0,1-16-16V40A16,16,0,0,1,64,24H192A16,16,0,0,1,208,40ZM116,68a12,12,0,1,0,12-12A12,12,0,0,0,116,68Zm52,92a40,40,0,1,0-40,40A40,40,0,0,0,168,160Z",
            ),
            Self::Monitor => (
                256.,
                "M232,64V176a24,24,0,0,1-24,24H48a24,24,0,0,1-24-24V64A24,24,0,0,1,48,40H208A24,24,0,0,1,232,64ZM160,216H96a8,8,0,0,0,0,16h64a8,8,0,0,0,0-16Z",
            ),
            Self::Laptop => (
                256.,
                "M232,168h-8V72a24,24,0,0,0-24-24H56A24,24,0,0,0,32,72v96H24a8,8,0,0,0-8,8v16a24,24,0,0,0,24,24H216a24,24,0,0,0,24-24V176A8,8,0,0,0,232,168ZM112,72h32a8,8,0,0,1,0,16H112a8,8,0,0,1,0-16ZM224,192a8,8,0,0,1-8,8H40a8,8,0,0,1-8-8v-8H224Z",
            ),
            Self::Walk => (
                256.,
                "M120,48a32,32,0,1,1,32,32A32,32,0,0,1,120,48Zm88,88c-28.64,0-41.81-13.3-55.75-27.37-3.53-3.57-7.18-7.26-11-10.58-37-32.14-96.22,22.73-98.72,25.08a8,8,0,0,0,10.95,11.66A163.88,163.88,0,0,1,84,113c13.78-7.38,25.39-10.23,34.7-8.58L64.66,228.81a8,8,0,0,0,4.15,10.52A7.84,7.84,0,0,0,72,240a8,8,0,0,0,7.34-4.81l33.59-77.27L144,180.12V232a8,8,0,0,0,16,0V176a8,8,0,0,0-3.35-6.51l-37.2-26.57L132.88,112c2.64,2.44,5.26,5.07,8,7.84C155.05,134.19,172.69,152,208,152a8,8,0,0,0,0-16Z",
            ),
            Self::Earbuds => (
                24.,
                "M6 3a4.999 4.999 0 0 1 4.999 4.75l.001 .25v10.5a2.5 2.5 0 0 1 -5 0v-5.5a5 5 0 0 1 -4.999 -4.75l-.001 -.25a5 5 0 0 1 5 -5zm7.001 4.75a4.999 4.999 0 0 1 4.999 -4.75a5 5 0 0 1 5 5l-.001 .25a5 5 0 0 1 -4.999 4.75v5.5a2.5 2.5 0 0 1 -5 0v-10.5l.001 -.25z",
            ),
        }
    }

    /// Around the middle, in a square of this size.
    pub fn draw(self, canvas: &Canvas, size: f64, color: Color) {
        let (square, outline) = self.outline();
        let path: Path = parse_path::from_svg(outline).unwrap_or_default();
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_color(color);
        let scale = size as f32 / square;
        canvas.save();
        canvas.scale((scale, scale));
        canvas.translate((-square / 2., -square / 2.));
        canvas.draw_path(&path, &paint);
        canvas.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_outline_can_be_read() {
        for i in [
            Icon::Moon,
            Icon::Headphones,
            Icon::Speakers,
            Icon::Monitor,
            Icon::Laptop,
            Icon::Walk,
            Icon::Earbuds,
        ] {
            let (square, outline) = i.outline();
            let bounds = *parse_path::from_svg(outline).expect("an outline").bounds();
            assert!(bounds.width() > square / 3., "{i:?}");
            assert!(bounds.right <= square && bounds.bottom <= square, "{i:?}");
        }
    }
}
