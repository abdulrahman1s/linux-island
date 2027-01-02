//! The picture with what was drawn on it. All of it can be changed and undone until it is saved.

use super::{
    geometry::{Area, Handle, Point},
    pixels::Pixels,
};
use std::rc::Rc;

pub type Color = [u8; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Pen,
    Highlight,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Text,
    Step,
    Blur,
    Pixelate,
    Cover,
}

impl Kind {
    /// Two points, which are its corners or its ends.
    const fn has_two_points(self) -> bool {
        !matches!(self, Self::Pen | Self::Highlight | Self::Text | Self::Step)
    }

    pub const fn is_area(self) -> bool {
        self.has_two_points() && !self.is_line()
    }

    pub const fn is_line(self) -> bool {
        matches!(self, Self::Line | Self::Arrow)
    }

    /// It hides what is below it, objects too.
    pub const fn hides(self) -> bool {
        matches!(self, Self::Blur | Self::Pixelate)
    }

    /// Smallest and largest `size`, for a picture of a display with a scale of 1.
    pub const fn sizes(self) -> (f64, f64) {
        match self {
            Self::Text => (10., 120.),
            Self::Step => (10., 60.),
            // Smaller blocks could be read.
            Self::Blur | Self::Pixelate => (12., 60.),
            Self::Highlight => (6., 60.),
            _ => (1., 24.),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub id: u64,
    pub kind: Kind,
    /// The way of a pen, two corners, two ends, or one place.
    pub points: Vec<Point>,
    pub color: Color,
    /// Of a line, the letters, a step, or the blocks.
    pub size: f64,
    /// Filled, or text on a coloured ground.
    pub fill: bool,
    pub text: String,
    /// Of a step.
    pub number: u32,
    /// Width and height of a text, as it was drawn last.
    pub extent: (f64, f64),
    /// What makes the blocks wrong.
    pub seed: u64,
}

impl Object {
    pub fn new(id: u64, kind: Kind, color: Color, size: f64, fill: bool) -> Self {
        use std::hash::{BuildHasher, RandomState};
        Self {
            id,
            kind,
            points: Vec::new(),
            color,
            size,
            fill,
            text: String::new(),
            number: 0,
            extent: (0., 0.),
            seed: RandomState::new().hash_one(id),
        }
    }

    /// What its points span, without the width of its line.
    pub fn frame(&self) -> Area {
        let at = self.points.first().copied().unwrap_or_default();
        match self.kind {
            Kind::Text => Area::new(at.x, at.y, self.extent.0, self.extent.1),
            Kind::Step => {
                let corner = at.minus(Point::new(self.size, self.size));
                Area::new(corner.x, corner.y, 2. * self.size, 2. * self.size)
            }
            kind if kind.hides() => self.around_points().whole(),
            _ => self.around_points(),
        }
    }

    fn around_points(&self) -> Area {
        Area::around(self.points.iter().copied())
    }

    /// Where it draws.
    pub fn bounds(&self) -> Area {
        let more = match self.kind {
            Kind::Arrow => head(self.size) + 1.,
            Kind::Text => self.size,
            Kind::Blur | Kind::Pixelate | Kind::Cover => 0.,
            _ => self.size + 1.,
        };
        self.frame().grown(more)
    }

    /// Too small to be meant.
    pub fn is_nothing(&self, least: f64) -> bool {
        let frame = self.frame();
        match self.kind {
            Kind::Text => self.text.trim().is_empty(),
            Kind::Step => false,
            Kind::Pen | Kind::Highlight => self.points.is_empty(),
            kind if kind.is_area() => frame.w < least || frame.h < least,
            _ => frame.w.max(frame.h) < least,
        }
    }

    /// `near` is how far beside it still counts.
    fn is_at(&self, p: Point, near: f64) -> bool {
        let line = self.size / 2. + near;
        match self.kind {
            Kind::Pen | Kind::Highlight | Kind::Line | Kind::Arrow => match self.points[..] {
                [only] => p.minus(only).length() <= line,
                _ => self
                    .points
                    .windows(2)
                    .any(|w| p.distance_to_line(w[0], w[1]) <= line),
            },
            Kind::Rectangle if !self.fill => {
                let a = self.frame();
                a.grown(line).has(p) && !a.grown(-line).has(p) || a.grown(-line).is_empty()
            }
            Kind::Ellipse => {
                let a = self.frame();
                let from_middle = p.minus(a.middle());
                let part = |more: f64| {
                    let (w, h) = (a.w / 2. + more, a.h / 2. + more);
                    w > 0. && h > 0. && (from_middle.x / w).hypot(from_middle.y / h) <= 1.
                };
                part(line) && (self.fill || !part(-line))
            }
            _ => self.frame().grown(near).has(p),
        }
    }

    pub fn moved(&self, by: Point) -> Self {
        self.mapped(1., |p| p.plus(by))
    }

    pub fn stretched(&self, handle: Handle, by: Point) -> Self {
        let mut new = self.clone();
        if self.kind.is_line() {
            // Its ends are (-1, _) and (1, _).
            let end = usize::from(handle.0 > 0);
            new.points[end] = new.points[end].plus(by);
        } else if let Kind::Text | Kind::Step = self.kind {
            let frame = self.frame();
            // A step keeps its middle, so both sides move.
            let by = by.times(if self.kind == Kind::Step { 2. } else { 1. });
            let larger = frame.stretched(handle, by).h / frame.h.max(1.);
            let most = self.kind.sizes().1 * 4.;
            new.size = (self.size * larger).clamp(6., most);
        } else {
            let a = self.around_points().stretched(handle, by);
            new.points = vec![a.corner(), Point::new(a.right(), a.bottom())];
        }
        new
    }

    fn mapped(&self, scale: f64, place: impl Fn(Point) -> Point) -> Self {
        Self {
            points: self.points.iter().map(|p| place(*p)).collect(),
            size: self.size * scale,
            extent: (self.extent.0 * scale, self.extent.1 * scale),
            ..self.clone()
        }
    }
}

/// Length of the head of an arrow with this line.
pub fn head(size: f64) -> f64 {
    size * 3.2 + 4.
}

#[derive(Clone, Debug)]
pub struct State {
    pub base: Rc<Pixels>,
    /// What is left of it. The rest is kept until it is saved.
    pub crop: Area,
    pub objects: Vec<Object>,
    /// Another one after each change, and the old one after it is undone.
    mark: u64,
}

impl State {
    /// Another one for each that looks different.
    pub const fn mark(&self) -> u64 {
        self.mark
    }

    pub fn object(&self, id: u64) -> Option<&Object> {
        self.objects.iter().find(|o| o.id == id)
    }

    /// The uppermost at this place. An empty frame is found in its middle too, if nothing else is.
    pub fn find(&self, p: Point, near: f64) -> Option<u64> {
        let upwards = || self.objects.iter().rev();
        upwards()
            .find(|o| o.is_at(p, near))
            .or_else(|| upwards().find(|o| o.kind.is_area() && o.frame().has(p)))
            .map(|o| o.id)
    }

    pub fn remove(&mut self, id: u64) {
        let Some(at) = self.objects.iter().position(|o| o.id == id) else {
            return;
        };
        let gone = self.objects.remove(at);
        if gone.kind == Kind::Step {
            for o in &mut self.objects {
                if o.kind == Kind::Step && o.number > gone.number {
                    o.number -= 1;
                }
            }
        }
    }

    pub fn next_step(&self) -> u32 {
        let steps = self.objects.iter().filter(|o| o.kind == Kind::Step);
        steps.map(|o| o.number).max().unwrap_or(0) + 1
    }

    /// The part that is left becomes the picture.
    fn replace(&mut self, base: Pixels, scale: f64, place: impl Fn(Point) -> Point) {
        let corner = self.crop.corner();
        for o in &mut self.objects {
            // Corners can have changed their places, which a frame does not mind.
            *o = o.mapped(scale, |p| place(p.minus(corner)));
        }
        self.crop = base.area();
        self.base = Rc::new(base);
    }

    pub fn resize(&mut self, w: usize, h: usize) {
        let old = self.base.part(self.crop);
        let (x, y) = (w as f64 / self.crop.w, h as f64 / self.crop.h);
        self.replace(old.resized(w, h), (x * y).sqrt(), |p| {
            Point::new(p.x * x, p.y * y)
        });
    }

    pub fn turn(&mut self, clockwise: bool) {
        let old = self.base.part(self.crop);
        let (w, h) = (old.w as f64, old.h as f64);
        self.replace(old.turned(clockwise), 1., |p| {
            if clockwise {
                Point::new(h - p.y, p.x)
            } else {
                Point::new(p.y, w - p.x)
            }
        });
        self.upright(|o| {
            // Texts stay upright, in the same middle.
            let (tw, th) = o.extent;
            let middle = if clockwise {
                Point::new(-th / 2., tw / 2.)
            } else {
                Point::new(th / 2., -tw / 2.)
            };
            middle.minus(Point::new(tw / 2., th / 2.))
        });
    }

    pub fn mirror(&mut self, sideways: bool) {
        let old = self.base.part(self.crop);
        let (w, h) = (old.w as f64, old.h as f64);
        self.replace(old.mirrored(sideways), 1., |p| {
            if sideways {
                Point::new(w - p.x, p.y)
            } else {
                Point::new(p.x, h - p.y)
            }
        });
        self.upright(|o| {
            if sideways {
                Point::new(-o.extent.0, 0.)
            } else {
                Point::new(0., -o.extent.1)
            }
        });
    }

    fn upright(&mut self, by: impl Fn(&Object) -> Point) {
        for o in self.objects.iter_mut().filter(|o| o.kind == Kind::Text) {
            *o = o.moved(by(o));
        }
    }
}

/// Changes with the same tag right after each other are one step, such as those of a slider.
pub type Tag = (u64, &'static str);

pub struct Document {
    state: State,
    undo: Vec<State>,
    redo: Vec<State>,
    last: Option<Tag>,
    marks: u64,
    kept: u64,
    ids: u64,
}

const STEPS: usize = 200;

impl Document {
    pub fn new(base: Pixels) -> Self {
        Self {
            state: State {
                crop: base.area(),
                base: Rc::new(base),
                objects: Vec::new(),
                mark: 0,
            },
            undo: Vec::new(),
            redo: Vec::new(),
            last: None,
            marks: 0,
            kept: 0,
            ids: 0,
        }
    }

    pub const fn state(&self) -> &State {
        &self.state
    }

    pub const fn new_id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }

    pub fn change(&mut self, tag: Option<Tag>, change: impl FnOnce(&mut State)) {
        if tag.is_none() || tag != self.last {
            self.undo.push(self.state.clone());
            if self.undo.len() > STEPS {
                self.undo.remove(0);
            }
        }
        self.last = tag;
        self.redo.clear();
        self.marks += 1;
        self.state.mark = self.marks;
        change(&mut self.state);
    }

    /// What is only measured is no change.
    pub fn measured(&mut self, id: u64, extent: (f64, f64)) {
        if let Some(o) = self.state.objects.iter_mut().find(|o| o.id == id) {
            o.extent = extent;
        }
    }

    pub fn undo(&mut self) -> bool {
        self.last = None;
        let Some(old) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.state, old));
        true
    }

    pub fn redo(&mut self) -> bool {
        self.last = None;
        let Some(new) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.state, new));
        true
    }

    /// As if the last step had never been.
    pub fn forget(&mut self) {
        self.last = None;
        if let Some(old) = self.undo.pop() {
            self.state = old;
        }
    }

    pub const fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub const fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Another change after this is another step.
    pub const fn settle(&mut self) {
        self.last = None;
    }

    /// It was saved or copied as it is now.
    pub const fn keep(&mut self) {
        self.kept = self.state.mark;
    }

    pub const fn is_kept(&self) -> bool {
        self.kept == self.state.mark
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pixels::tests::sample;

    pub fn object(id: u64, kind: Kind, points: &[(f64, f64)]) -> Object {
        let mut o = Object::new(id, kind, [255, 0, 0], 4., false);
        o.points = points.iter().map(|(x, y)| Point::new(*x, *y)).collect();
        o
    }

    fn with(objects: Vec<Object>) -> Document {
        let mut d = Document::new(sample(200, 100));
        d.change(None, |s| s.objects = objects);
        d
    }

    #[test]
    fn undoes_and_redoes() {
        let mut d = Document::new(sample(20, 10));
        assert!(d.is_kept() && !d.can_undo() && !d.undo());
        for id in 1..=3 {
            d.change(None, |s| {
                s.objects.push(object(id, Kind::Step, &[(1., 1.)]))
            });
        }
        d.keep();
        assert!(d.undo() && d.undo());
        assert_eq!(d.state().objects.len(), 1);
        assert!(!d.is_kept());
        assert!(d.redo() && d.redo() && !d.redo());
        assert!(d.is_kept(), "it is the same as what was saved");
        // A new change after one that was undone.
        d.undo();
        d.change(None, |s| s.objects.clear());
        assert!(!d.can_redo() && !d.is_kept());
    }

    #[test]
    fn a_slider_is_one_step() {
        let mut d = with(vec![object(1, Kind::Line, &[(0., 0.), (9., 9.)])]);
        for size in 5..20 {
            d.change(Some((1, "size")), |s| s.objects[0].size = f64::from(size));
        }
        d.change(Some((1, "color")), |s| s.objects[0].color = [0; 3]);
        d.undo();
        assert_eq!(d.state().objects[0].size, 19.);
        d.undo();
        assert_eq!(d.state().objects[0].size, 4.);
        // After it was undone it is another one.
        d.change(Some((1, "size")), |s| s.objects[0].size = 7.);
        d.settle();
        d.change(Some((1, "size")), |s| s.objects[0].size = 8.);
        d.undo();
        assert_eq!(d.state().objects[0].size, 7.);
    }

    #[test]
    fn finds_what_is_at_a_place() {
        let d = with(vec![
            object(1, Kind::Cover, &[(10., 10.), (60., 60.)]),
            object(2, Kind::Rectangle, &[(40., 40.), (100., 90.)]),
            object(3, Kind::Line, &[(120., 10.), (180., 70.)]),
            object(4, Kind::Ellipse, &[(120., 60.), (160., 96.)]),
        ]);
        let find = |x, y| d.state().find(Point::new(x, y), 3.);
        assert_eq!(find(20., 20.), Some(1));
        assert_eq!(find(41., 60.), Some(2), "its edge");
        assert_eq!(find(50., 50.), Some(1), "through the frame");
        assert_eq!(find(80., 70.), Some(2), "nothing else is in it");
        assert_eq!(find(151., 41.), Some(3));
        assert_eq!(find(170., 20.), None);
        assert_eq!(find(140., 61.), Some(4));
        assert_eq!(find(122., 94.), Some(4), "its corner belongs to its frame");
        assert_eq!(find(5., 95.), None);
    }

    #[test]
    fn steps_are_counted_again() {
        let mut steps: Vec<_> = (1..=4)
            .map(|id| object(id, Kind::Step, &[(9., 9.)]))
            .collect();
        for (i, o) in steps.iter_mut().enumerate() {
            o.number = i as u32 + 1;
        }
        let mut d = with(steps);
        d.change(None, |s| s.remove(2));
        let numbers: Vec<_> = d.state().objects.iter().map(|o| o.number).collect();
        assert_eq!(numbers, [1, 2, 3]);
        assert_eq!(d.state().next_step(), 4);
    }

    #[test]
    fn objects_stay_where_they_are_in_the_picture() {
        let mut d = with(vec![object(1, Kind::Cover, &[(50., 30.), (70., 40.)])]);
        d.change(None, |s| s.crop = Area::new(40., 20., 100., 50.));
        let frame = |d: &Document| d.state().objects[0].frame();
        assert_eq!(frame(&d), Area::new(50., 30., 20., 10.), "nothing is lost");
        d.change(None, |s| s.resize(200, 100));
        assert_eq!(d.state().crop, Area::new(0., 0., 200., 100.));
        assert_eq!(frame(&d), Area::new(20., 20., 40., 20.));
        d.change(None, |s| s.turn(true));
        assert_eq!((d.state().base.w, d.state().base.h), (100, 200));
        assert_eq!(frame(&d), Area::new(60., 20., 20., 40.));
        d.change(None, |s| s.turn(false));
        assert_eq!(frame(&d), Area::new(20., 20., 40., 20.));
        d.change(None, |s| s.mirror(true));
        assert_eq!(frame(&d), Area::new(140., 20., 40., 20.));
        for _ in 0..5 {
            d.undo();
        }
        assert_eq!(d.state().crop, d.state().base.area());
        assert_eq!(frame(&d), Area::new(50., 30., 20., 10.));
    }

    #[test]
    fn texts_stay_upright() {
        let mut text = object(1, Kind::Text, &[(50., 30.)]);
        text.extent = (40., 10.);
        let mut d = with(vec![text]);
        let middle = d.state().objects[0].frame().middle();
        d.change(None, |s| s.turn(true));
        let turned = d.state().objects[0].frame();
        assert_eq!((turned.w, turned.h), (40., 10.));
        assert_eq!(turned.middle(), Point::new(100. - middle.y, middle.x));
        d.change(None, |s| s.turn(false));
        assert_eq!(d.state().objects[0].frame().middle(), middle);
        d.change(None, |s| s.mirror(true));
        let mirrored = d.state().objects[0].frame().middle();
        assert_eq!(mirrored, Point::new(200. - middle.x, middle.y));
    }

    #[test]
    fn handles_change_ends_and_corners() {
        let by = Point::new(5., -5.);
        let line = object(1, Kind::Arrow, &[(50., 50.), (10., 10.)]);
        assert_eq!(line.stretched((1, 0), by).points[1], Point::new(15., 5.));
        let area = object(1, Kind::Blur, &[(50., 50.), (10., 10.)]);
        let new = area.stretched((1, -1), by).frame();
        assert_eq!(new, Area::new(10., 5., 45., 45.));
        assert!(object(1, Kind::Blur, &[(5., 5.), (6., 60.)]).is_nothing(3.));
        assert!(!object(1, Kind::Line, &[(5., 5.), (6., 60.)]).is_nothing(3.));
    }
}
