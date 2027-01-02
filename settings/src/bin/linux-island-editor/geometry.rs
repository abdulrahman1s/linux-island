//! Places in the picture, and how they get to the display. Everything is in pixels of the picture.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn plus(self, by: Self) -> Self {
        Self::new(self.x + by.x, self.y + by.y)
    }

    pub fn minus(self, by: Self) -> Self {
        Self::new(self.x - by.x, self.y - by.y)
    }

    pub fn times(self, by: f64) -> Self {
        Self::new(self.x * by, self.y * by)
    }

    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    /// From the line between two points.
    pub fn distance_to_line(self, a: Self, b: Self) -> f64 {
        let (line, own) = (b.minus(a), self.minus(a));
        let length = line.x * line.x + line.y * line.y;
        let along = if length == 0. {
            0.
        } else {
            ((own.x * line.x + own.y * line.y) / length).clamp(0., 1.)
        };
        own.minus(line.times(along)).length()
    }
}

/// Never with a negative size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Which edges are dragged: -1 is left or top, 1 is right or bottom.
pub type Handle = (i8, i8);

pub const HANDLES: [Handle; 8] = [
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
    (0, -1),
    (0, 1),
    (-1, 0),
    (1, 0),
];

impl Area {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn between(a: Point, b: Point) -> Self {
        Self::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        )
    }

    /// Around all of them.
    pub fn around(points: impl IntoIterator<Item = Point>) -> Self {
        let (mut low, mut high) = (
            Point::new(f64::MAX, f64::MAX),
            Point::new(f64::MIN, f64::MIN),
        );
        for p in points {
            low = Point::new(low.x.min(p.x), low.y.min(p.y));
            high = Point::new(high.x.max(p.x), high.y.max(p.y));
        }
        if low.x > high.x {
            return Self::default();
        }
        Self::between(low, high)
    }

    pub const fn right(self) -> f64 {
        self.x + self.w
    }

    pub const fn bottom(self) -> f64 {
        self.y + self.h
    }

    pub const fn middle(self) -> Point {
        Point::new(self.x + self.w / 2., self.y + self.h / 2.)
    }

    pub const fn corner(self) -> Point {
        Point::new(self.x, self.y)
    }

    pub fn grown(self, by: f64) -> Self {
        Self::new(
            self.x - by,
            self.y - by,
            (self.w + 2. * by).max(0.),
            (self.h + 2. * by).max(0.),
        )
    }

    pub fn moved(self, by: Point) -> Self {
        Self::new(self.x + by.x, self.y + by.y, self.w, self.h)
    }

    pub fn has(self, p: Point) -> bool {
        (self.x..=self.right()).contains(&p.x) && (self.y..=self.bottom()).contains(&p.y)
    }

    /// What both have. Empty if they do not touch.
    pub fn within(self, other: Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Self::new(
            x,
            y,
            (self.right().min(other.right()) - x).max(0.),
            (self.bottom().min(other.bottom()) - y).max(0.),
        )
    }

    pub const fn is_empty(self) -> bool {
        self.w <= 0. || self.h <= 0.
    }

    /// To whole pixels, which it then covers fully.
    pub fn whole(self) -> Self {
        // Calculating with a zoom leaves a little too much.
        const NOTHING: f64 = 1e-6;
        let low = |v: f64| (v + NOTHING).floor();
        let high = |v: f64| (v - NOTHING).ceil();
        let (x, y) = (low(self.x), low(self.y));
        Self::new(x, y, high(self.right()) - x, high(self.bottom()) - y)
    }

    /// To the nearest whole pixels, at least one.
    pub fn rounded(self) -> Self {
        let (x, y) = (self.x.round(), self.y.round());
        Self::new(
            x,
            y,
            (self.right().round() - x).max(1.),
            (self.bottom().round() - y).max(1.),
        )
    }

    pub const fn at(self, (x, y): Handle) -> Point {
        Point::new(
            self.x + self.w * (x as f64 + 1.) / 2.,
            self.y + self.h * (y as f64 + 1.) / 2.,
        )
    }

    /// After a handle was dragged. It may cross over to the other side.
    pub fn stretched(self, (hx, hy): Handle, by: Point) -> Self {
        let (mut a, mut b) = (self.corner(), Point::new(self.right(), self.bottom()));
        match hx {
            -1 => a.x += by.x,
            1 => b.x += by.x,
            _ => {}
        }
        match hy {
            -1 => a.y += by.y,
            1 => b.y += by.y,
            _ => {}
        }
        Self::between(a, b)
    }

    /// The same, but it stays within `all`, and keeps `aspect`, its width for a height of 1. The
    /// other side, or its middle, stays where it is.
    pub fn cut(self, handle: Handle, by: Point, aspect: Option<f64>, all: Self) -> Self {
        let free = self.stretched(handle, by).within(all);
        let Some(aspect) = aspect else {
            return Self {
                w: free.w.max(1.),
                h: free.h.max(1.),
                ..free
            };
        };
        let (hx, hy) = handle;
        let fixed = self.at((-hx, -hy));
        // How much there is from the fixed point, to one side or to both.
        let room = |h: i8, at: f64, low: f64, high: f64| match h {
            -1 => at - low,
            1 => high - at,
            _ => 2. * (at - low).min(high - at),
        };
        let widest = room(hx, fixed.x, all.x, all.right());
        let highest = room(hy, fixed.y, all.y, all.bottom());
        let wanted = match (hx, hy) {
            (0, _) => free.h * aspect,
            (_, 0) => free.w,
            _ => free.w.max(free.h * aspect),
        };
        let w = wanted.max(1.).min(widest).min(highest * aspect);
        let h = w / aspect;
        let start = |handle: i8, at: f64, size: f64| match handle {
            -1 => at - size,
            1 => at,
            _ => at - size / 2.,
        };
        Self::new(start(hx, fixed.x, w), start(hy, fixed.y, h), w, h)
    }

    /// The largest one with this aspect in its middle.
    pub fn with_aspect(self, aspect: f64) -> Self {
        let w = self.w.min(self.h * aspect);
        let h = w / aspect;
        let middle = self.middle();
        Self::new(middle.x - w / 2., middle.y - h / 2., w, h)
    }

    /// Moved so that it is within `all`, which is not smaller.
    pub fn inside(self, all: Self) -> Self {
        Self {
            x: self.x.min(all.right() - self.w).max(all.x),
            y: self.y.min(all.bottom() - self.h).max(all.y),
            ..self
        }
    }
}

/// How the picture lies in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Logical pixels for one of the picture.
    pub zoom: f64,
    /// Where the corner of the picture is.
    pub origin: Point,
}

impl View {
    /// All of `shown` in the middle of a window, and not larger than `most`.
    pub fn fitting(shown: Area, window: (f64, f64), margin: (f64, f64), most: f64) -> Self {
        let room = (
            (window.0 - 2. * margin.0).max(1.),
            (window.1 - 2. * margin.1).max(1.),
        );
        let zoom = (room.0 / shown.w).min(room.1 / shown.h).min(most);
        let middle = Point::new(window.0 / 2., window.1 / 2.);
        Self {
            zoom,
            origin: middle.minus(shown.middle().times(zoom)),
        }
    }

    pub fn to_picture(self, p: Point) -> Point {
        p.minus(self.origin).times(1. / self.zoom)
    }

    pub fn to_window(self, p: Point) -> Point {
        p.times(self.zoom).plus(self.origin)
    }

    pub fn area(self, a: Area) -> Area {
        let corner = self.to_window(a.corner());
        Area::new(corner.x, corner.y, a.w * self.zoom, a.h * self.zoom)
    }

    /// What is at `at` in the window stays there.
    pub fn zoomed(self, zoom: f64, at: Point) -> Self {
        let p = self.to_picture(at);
        Self {
            zoom,
            origin: at.minus(p.times(zoom)),
        }
    }

    /// Some of `shown` stays in the window, so that it can be found again.
    pub fn kept(self, shown: Area, window: (f64, f64)) -> Self {
        const LEFT: f64 = 60.;
        let a = self.area(shown);
        let keep = |start: f64, size: f64, room: f64| {
            let left = LEFT.min(size);
            start.clamp(left - size, (room - left).max(left - size))
        };
        let by = Point::new(
            keep(a.x, a.w, window.0) - a.x,
            keep(a.y, a.h, window.1) - a.y,
        );
        Self {
            origin: self.origin.plus(by),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Area = Area::new(0., 0., 1000., 500.);

    #[test]
    fn places_survive_zoom_and_move() {
        let mut view = View::fitting(ALL, (800., 600.), (20., 20.), 1.);
        assert!((view.zoom - 0.76).abs() < 1e-9);
        for (zoom, at) in [(1.5, Point::new(100., 90.)), (0.3, Point::new(700., 10.))] {
            let before = view.to_picture(at);
            view = view.zoomed(zoom, at);
            assert!(view.to_picture(at).minus(before).length() < 1e-9);
            let p = Point::new(123.4, 56.7);
            assert!(view.to_picture(view.to_window(p)).minus(p).length() < 1e-9);
        }
        let far = View {
            origin: Point::new(-1e6, 1e6),
            ..view
        };
        let a = far.kept(ALL, (800., 600.)).area(ALL);
        assert!(a.right() >= 60. - 1e-6 && a.y <= 540. + 1e-6);
    }

    #[test]
    fn cuts_at_each_handle() {
        let a = Area::new(100., 100., 200., 100.);
        let by = Point::new(10., 20.);
        assert_eq!(
            a.cut((1, 1), by, None, ALL),
            Area::new(100., 100., 210., 120.)
        );
        assert_eq!(
            a.cut((-1, -1), by, None, ALL),
            Area::new(110., 120., 190., 80.)
        );
        assert_eq!(
            a.cut((0, 1), by, None, ALL),
            Area::new(100., 100., 200., 120.)
        );
        // Across the other side, and out of the picture.
        let far = Point::new(-5000., 0.);
        assert_eq!(
            a.cut((1, 0), far, None, ALL),
            Area::new(0., 100., 100., 100.)
        );
    }

    #[test]
    fn keeps_the_aspect_within_the_picture() {
        let a = Area::new(100., 100., 200., 100.);
        for handle in HANDLES {
            for by in [(900., 900.), (-900., 30.), (7., -900.), (3., 4.)] {
                let cut = a.cut(handle, Point::new(by.0, by.1), Some(16. / 9.), ALL);
                assert!(
                    (cut.w / cut.h - 16. / 9.).abs() < 1e-6,
                    "{handle:?} {cut:?}"
                );
                assert!(cut.within(ALL).w > cut.w - 1e-6, "{handle:?} {cut:?}");
                assert!(cut.within(ALL).h > cut.h - 1e-6, "{handle:?} {cut:?}");
            }
        }
        assert_eq!(ALL.with_aspect(1.), Area::new(250., 0., 500., 500.));
    }

    #[test]
    fn whole_pixels_cover_all_of_it() {
        assert_eq!(
            Area::new(1.2, 2.8, 3.1, 0.4).whole(),
            Area::new(1., 2., 4., 2.)
        );
        assert_eq!(Area::new(1.2, 2.8, 0.1, 0.1).rounded().w, 1.);
    }
}
