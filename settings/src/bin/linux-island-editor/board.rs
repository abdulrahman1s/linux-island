//! What the mouse and the keys do. It knows nothing of GTK, so that it can be tested.

use super::{
    document::{Color, Document, Kind, Object, State},
    geometry::{Area, HANDLES, Handle, Point, View},
    pixels::Pixels,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Crop,
    Resize,
    Draw(Kind),
    /// Takes a colour from the picture, and goes back to this kind.
    Pick(Kind),
}

pub const COLORS: [(Color, &str); 8] = [
    ([0xf4, 0x3f, 0x5e], "red"),
    ([0xf9, 0x73, 0x16], "orange"),
    ([0xfa, 0xcc, 0x15], "yellow"),
    ([0x22, 0xc5, 0x5e], "green"),
    ([0x3b, 0x82, 0xf6], "blue"),
    ([0xa8, 0x55, 0xf7], "purple"),
    ([0x11, 0x11, 0x11], "black"),
    ([0xff, 0xff, 0xff], "white"),
];

/// How the next one will look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub color: Color,
    /// Without the unit of the picture.
    pub size: f64,
    pub fill: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    Handle(Handle),
    /// The selected object, or the inside of the crop.
    Body,
    /// Something that can be selected.
    Other(u64),
    Nothing,
}

enum Drag {
    /// Moves the picture in the window.
    View(View),
    /// Nothing is there until the mouse has moved.
    Waiting(Kind),
    New(u64),
    Move(Object),
    Stretch(Object, Handle),
    Crop(Area, Handle),
    MoveCrop(Area),
    NewCrop(Area),
}

pub struct Board {
    pub document: Document,
    pub tool: Tool,
    pub selected: Option<u64>,
    /// Width for a height of 1.
    pub aspect: Option<f64>,
    pub view: View,
    /// All of it is shown, whatever size the window has.
    pub fits: bool,
    window: (f64, f64),
    /// Device pixels for a logical one.
    scale: f64,
    /// A line of 4 is thicker in a picture of a display with more pixels.
    pub unit: f64,
    /// Something is behind it.
    pub see_through: bool,
    styles: Vec<(Kind, Style)>,
    drag: Option<(Drag, Point)>,
    drags: u64,
}

/// In the window.
const NEAR: f64 = 6.;
const HANDLE: f64 = 11.;
const ROOM: f64 = 32.;
/// So far the mouse can move in a click.
const STILL: f64 = 3.;
/// Below the picture, for the options.
const BELOW: f64 = 62.;
const MARGIN: f64 = 20.;
const ZOOMS: (f64, f64) = (0.05, 32.);

impl Board {
    pub fn new(picture: Pixels) -> Self {
        let longest = picture.w.max(picture.h) as f64;
        let see_through = picture.data.as_chunks::<4>().0.iter().any(|p| p[3] < 255);
        let mut board = Self {
            document: Document::new(picture),
            tool: Tool::Select,
            selected: None,
            aspect: None,
            view: View {
                zoom: 1.,
                origin: Point::default(),
            },
            fits: true,
            window: (800., 600.),
            scale: 1.,
            unit: (longest / 2560.).clamp(1., 4.),
            see_through,
            styles: Vec::new(),
            drag: None,
            drags: 0,
        };
        board.fit();
        board
    }

    pub const fn state(&self) -> &State {
        self.document.state()
    }

    pub fn object(&self) -> Option<&Object> {
        self.state().object(self.selected?)
    }

    // ---- View ----

    /// What can be seen of the picture.
    pub fn shown(&self) -> Area {
        if self.tool == Tool::Crop {
            self.state().base.area()
        } else {
            self.state().crop
        }
    }

    pub fn resize_window(&mut self, window: (f64, f64), scale: f64) {
        if (window, scale) == (self.window, self.scale) {
            return;
        }
        // Until something was drawn, as lines must not change their thickness later.
        if !self.document.can_undo() {
            self.unit = self.unit.max(scale.min(4.));
        }
        (self.window, self.scale) = (window, scale);
        self.look();
    }

    /// After something changed that the view depends on.
    fn look(&mut self) {
        if self.fits {
            self.fit();
        } else {
            self.view = self.view.kept(self.shown(), self.window);
        }
    }

    pub fn fit(&mut self) {
        self.fits = true;
        let room = (self.window.0, self.window.1 - BELOW);
        // No larger than it is: a pixel of it is one of the display.
        let most = 1. / self.scale;
        self.view = View::fitting(self.shown(), room, (MARGIN, MARGIN), most);
    }

    /// As it is shown to the user: a pixel of the picture on one of the display is 1.
    pub fn zoom(&self) -> f64 {
        self.view.zoom * self.scale
    }

    pub fn zoom_to(&mut self, zoom: f64, at: Option<Point>) {
        let at = at.unwrap_or(Point::new(self.window.0 / 2., (self.window.1 - BELOW) / 2.));
        let zoom = zoom.clamp(ZOOMS.0, ZOOMS.1) / self.scale;
        self.fits = false;
        self.view = self.view.zoomed(zoom, at).kept(self.shown(), self.window);
    }

    pub fn pan(&mut self, by: Point) {
        self.fits = false;
        self.view.origin = self.view.origin.plus(by);
        self.view = self.view.kept(self.shown(), self.window);
    }

    // ---- Tools ----

    pub fn choose(&mut self, tool: Tool) {
        self.document.settle();
        self.drag = None;
        let was = self.shown();
        self.tool = tool;
        match tool {
            Tool::Select | Tool::Pick(_) => {}
            // What was just drawn can be changed while its own tool is there.
            Tool::Draw(kind) if self.object().is_some_and(|o| o.kind == kind) => {}
            _ => self.selected = None,
        }
        if was != self.shown() {
            self.look();
        }
    }

    pub fn select(&mut self, id: Option<u64>) {
        self.document.settle();
        self.selected = id;
    }

    /// Of which the options are shown.
    pub fn kind(&self) -> Option<Kind> {
        match self.tool {
            Tool::Draw(kind) => Some(kind),
            Tool::Select => self.object().map(|o| o.kind),
            _ => None,
        }
    }

    pub fn style(&self, kind: Kind) -> Style {
        if let Some(o) = self.object().filter(|o| o.kind == kind) {
            return Style {
                color: o.color,
                size: o.size / self.unit,
                fill: o.fill,
            };
        }
        let known = self.styles.iter().find(|(k, _)| *k == kind);
        known.map_or_else(|| usual(kind), |(_, style)| *style)
    }

    /// For the selected object, and for those that come.
    pub fn restyle(&mut self, kind: Kind, what: &'static str, change: impl Fn(&mut Style)) {
        let mut style = self.style(kind);
        change(&mut style);
        self.styles.retain(|(k, _)| *k != kind);
        self.styles.push((kind, style));
        let Some(id) = self.object().filter(|o| o.kind == kind).map(|o| o.id) else {
            return;
        };
        let size = style.size * self.unit;
        self.document.change(Some((id, what)), |s| {
            for o in s.objects.iter_mut().filter(|o| o.id == id) {
                (o.color, o.size, o.fill) = (style.color, size, style.fill);
            }
        });
    }

    fn create(&mut self, kind: Kind) -> Object {
        // Not that of the selected one: it has given it to the next ones if it was changed.
        let style = self.style(kind);
        let id = self.document.new_id();
        Object::new(id, kind, style.color, style.size * self.unit, style.fill)
    }

    /// A change that the undo button takes back with one click.
    fn alter(&mut self, id: u64, what: &'static str, change: impl FnOnce(&mut Object)) {
        self.document.change(Some((id, what)), |s| {
            if let Some(o) = s.objects.iter_mut().find(|o| o.id == id) {
                change(o);
            }
        });
    }

    pub fn write(&mut self, id: u64, text: &str) {
        self.alter(id, "text", |o| text.clone_into(&mut o.text));
    }

    pub fn delete(&mut self) -> bool {
        let Some(id) = self.selected.take() else {
            return false;
        };
        self.document.change(None, |s| s.remove(id));
        true
    }

    pub fn undo(&mut self) -> bool {
        self.step(Document::undo)
    }

    pub fn redo(&mut self) -> bool {
        self.step(Document::redo)
    }

    fn step(&mut self, step: impl Fn(&mut Document) -> bool) -> bool {
        self.drag = None;
        let was = self.shown();
        let done = step(&mut self.document);
        if self.object().is_none() {
            self.selected = None;
        }
        if was != self.shown() {
            self.look();
        }
        done
    }

    /// A change of the whole picture.
    pub fn transform(&mut self, change: impl FnOnce(&mut State)) {
        self.document.change(None, change);
        self.look();
    }

    pub fn crop_to(&mut self, aspect: Option<f64>) {
        self.aspect = aspect;
        if let Some(aspect) = aspect {
            let crop = self.state().crop.with_aspect(aspect);
            self.set_crop(crop, None);
        }
    }

    pub fn reset_crop(&mut self) {
        self.aspect = None;
        self.set_crop(self.state().base.area(), None);
    }

    fn set_crop(&mut self, crop: Area, tag: Option<u64>) {
        let all = self.state().base.area();
        let crop = crop.rounded().inside(all).within(all);
        if crop != self.state().crop {
            self.document
                .change(tag.map(|id| (id, "crop")), |s| s.crop = crop);
        }
    }

    // ---- Mouse ----

    /// The handles of what is selected, in the window.
    pub fn handles(&self) -> Vec<(Handle, Point)> {
        if self.tool == Tool::Crop {
            let crop = self.view.area(self.state().crop);
            return HANDLES.map(|h| (h, crop.at(h))).into();
        }
        let Some(o) = self.object() else {
            return Vec::new();
        };
        let frame = self.view.area(o.frame());
        match o.kind {
            Kind::Pen | Kind::Highlight => Vec::new(),
            Kind::Line | Kind::Arrow => [(-1, 0), (1, 0)]
                .into_iter()
                .zip(&o.points)
                .map(|(h, p)| (h, self.view.to_window(*p)))
                .collect(),
            // They only have one size.
            Kind::Text | Kind::Step => vec![((1, 1), frame.at((1, 1)))],
            _ => {
                let all = HANDLES.into_iter();
                // In the middle of a short side they would be on top of the others.
                all.filter(|(x, y)| (*x != 0 || frame.w > ROOM) && (*y != 0 || frame.h > ROOM))
                    .map(|h| (h, frame.at(h)))
                    .collect()
            }
        }
    }

    /// So near a handle has to be. Of something small there has to be a part that moves it.
    fn reach(&self, at: Point) -> f64 {
        let Some(o) = self.object().filter(|_| self.tool != Tool::Crop) else {
            return HANDLE;
        };
        let frame = self.view.area(o.frame());
        if o.kind.is_line() {
            HANDLE.min(frame.w.max(frame.h) / 4.)
        } else if frame.has(at) {
            HANDLE.min(frame.w.min(frame.h) / 4.)
        } else {
            HANDLE
        }
    }

    /// What a press there would take.
    pub fn spot(&self, at: Point) -> Spot {
        let handles = self.handles().into_iter();
        let distances = handles.map(|(h, p)| (h, p.minus(at).length()));
        let nearest = distances.min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((handle, _)) = nearest.filter(|(_, d)| *d <= self.reach(at)) {
            return Spot::Handle(handle);
        }
        let p = self.view.to_picture(at);
        if self.tool == Tool::Crop {
            let frame = self.view.area(self.state().crop);
            return if let Some(edge) = edge(frame, at) {
                Spot::Handle(edge)
            } else if frame.has(at) {
                Spot::Body
            } else {
                Spot::Nothing
            };
        }
        let found = self.state().find(p, NEAR / self.view.zoom);
        match (self.tool, found) {
            (Tool::Select, Some(id)) if Some(id) == self.selected => Spot::Body,
            (Tool::Select, Some(id)) => Spot::Other(id),
            // The one that was just drawn can be moved with its own tool. Lines of a pen are
            // often on top of each other.
            (Tool::Draw(kind), Some(id))
                if Some(id) == self.selected
                    && !matches!(kind, Kind::Pen | Kind::Highlight)
                    && self.object().is_some_and(|o| o.kind == kind) =>
            {
                Spot::Body
            }
            _ => Spot::Nothing,
        }
    }

    /// `pan` is for the middle button, or while the space bar is held.
    pub fn press(&mut self, at: Point, pan: bool) {
        self.drags += 1;
        self.document.settle();
        let p = self.view.to_picture(at);
        let spot = self.spot(at);
        let object = self.object().cloned();
        let crop = self.state().crop;
        let drag = match (self.tool, spot) {
            _ if pan => Drag::View(self.view),
            (Tool::Crop, Spot::Handle(h)) => Drag::Crop(crop, h),
            (Tool::Crop, Spot::Body) if crop != self.state().base.area() => Drag::MoveCrop(crop),
            (Tool::Crop, _) => {
                let p = Point::new(p.x.round(), p.y.round());
                Drag::NewCrop(Area::new(p.x, p.y, 0., 0.))
            }
            (_, Spot::Handle(h)) => match object {
                Some(o) => Drag::Stretch(o, h),
                None => return,
            },
            (_, Spot::Body) => match object {
                Some(o) => Drag::Move(o),
                None => return,
            },
            (_, Spot::Other(id)) => {
                self.selected = Some(id);
                match self.object().cloned() {
                    Some(o) => Drag::Move(o),
                    None => return,
                }
            }
            (Tool::Draw(Kind::Text), _) => {
                self.selected = None;
                return;
            }
            (Tool::Draw(kind), _) => {
                let mut o = self.create(kind);
                let id = o.id;
                self.selected = None;
                match kind {
                    Kind::Pen | Kind::Highlight | Kind::Step => {
                        o.points = vec![p];
                        o.number = self.state().next_step();
                        self.document
                            .change(Some((self.drags, "new")), |s| s.objects.push(o));
                        if kind == Kind::Step {
                            self.selected = Some(id);
                        }
                        Drag::New(id)
                    }
                    _ => Drag::Waiting(kind),
                }
            }
            (Tool::Select | Tool::Resize, Spot::Nothing) => {
                self.selected = None;
                Drag::View(self.view)
            }
            (Tool::Pick(_), _) => return,
        };
        self.drag = Some((drag, at));
    }

    /// `even` makes squares, circles and straight lines.
    pub fn drag(&mut self, at: Point, even: bool) {
        let Some((drag, from)) = self.drag.take() else {
            return;
        };
        let by = at.minus(from);
        let (start, p) = (self.view.to_picture(from), self.view.to_picture(at));
        let moved = p.minus(start);
        let tag = self.drags;
        let all = self.state().base.area();
        let drag = match drag {
            Drag::View(view) => {
                if by.length() > 0. {
                    self.view = view;
                    self.pan(by);
                }
                Drag::View(view)
            }
            Drag::Waiting(kind) if by.length() < STILL => Drag::Waiting(kind),
            Drag::Waiting(kind) => {
                let mut o = self.create(kind);
                let id = o.id;
                o.points = vec![start, end(kind, start, p, even)];
                self.document
                    .change(Some((tag, "new")), |s| s.objects.push(o));
                self.selected = Some(id);
                Drag::New(id)
            }
            Drag::New(id) => {
                let least = 1.5 / self.view.zoom;
                self.document.change(Some((tag, "new")), |s| {
                    let Some(o) = s.objects.iter_mut().find(|o| o.id == id) else {
                        return;
                    };
                    match o.kind {
                        Kind::Step => o.points = vec![p],
                        Kind::Pen | Kind::Highlight if even => {
                            o.points.truncate(1);
                            o.points.push(p);
                        }
                        Kind::Pen | Kind::Highlight => {
                            let last = o.points.last().copied().unwrap_or_default();
                            if p.minus(last).length() >= least {
                                o.points.push(p);
                            }
                        }
                        kind => o.points[1] = end(kind, o.points[0], p, even),
                    }
                });
                Drag::New(id)
            }
            // A click only selects.
            Drag::Move(old) if by.length() < STILL => Drag::Move(old),
            Drag::Move(old) => {
                let new = old.moved(moved);
                self.alter_drag(tag, new);
                Drag::Move(old)
            }
            Drag::Stretch(old, handle) => {
                if by.length() > 0. {
                    let mut new = old.stretched(handle, moved);
                    if even && old.kind.is_line() {
                        let other = usize::from(handle.0 < 0);
                        let moving = 1 - other;
                        new.points[moving] =
                            end(old.kind, new.points[other], new.points[moving], true);
                    }
                    self.alter_drag(tag, new);
                }
                Drag::Stretch(old, handle)
            }
            Drag::Crop(old, handle) => {
                let aspect = self.aspect.or_else(|| even.then(|| old.w / old.h));
                self.set_crop(old.cut(handle, moved, aspect, all), Some(tag));
                Drag::Crop(old, handle)
            }
            Drag::MoveCrop(old) => {
                self.set_crop(old.moved(moved), Some(tag));
                Drag::MoveCrop(old)
            }
            Drag::NewCrop(start) => {
                let inside = Area::new(start.x, start.y, 0., 0.).inside(all);
                if by.length() >= STILL {
                    let side = |by: f64| if by < 0. { -1 } else { 1 };
                    let aspect = self.aspect.or_else(|| even.then_some(1.));
                    let new = inside.cut((side(by.x), side(by.y)), moved, aspect, all);
                    self.set_crop(new, Some(tag));
                }
                Drag::NewCrop(start)
            }
        };
        self.drag = Some((drag, from));
    }

    fn alter_drag(&mut self, tag: u64, new: Object) {
        self.document.change(Some((tag, "drag")), |s| {
            if let Some(o) = s.objects.iter_mut().find(|o| o.id == new.id) {
                *o = new;
            }
        });
    }

    pub fn release(&mut self) {
        if let Some((Drag::New(id), _)) = self.drag.take() {
            let least = 2. / self.view.zoom.min(1.);
            if self
                .state()
                .object(id)
                .is_some_and(|o| o.is_nothing(least.min(3.)))
            {
                self.document.forget();
                self.selected = None;
            }
        }
        self.document.settle();
    }

    pub const fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    // ---- Keys ----

    /// For those who have no mouse: one of a usual size in the middle of what can be seen.
    pub fn place(&mut self, kind: Kind) -> u64 {
        let window = Area::new(0., 0., self.window.0, self.window.1 - BELOW);
        let corner = self.view.to_picture(Point::default());
        let seen = Area::new(
            corner.x,
            corner.y,
            window.w / self.view.zoom,
            window.h / self.view.zoom,
        );
        let middle = seen.within(self.shown()).middle();
        self.place_at(kind, middle)
    }

    pub fn place_at(&mut self, kind: Kind, middle: Point) -> u64 {
        let mut o = self.create(kind);
        let shown = self.shown();
        let half = Point::new((shown.w / 8.).max(4.), (shown.h / 8.).max(4.));
        o.points = match kind {
            Kind::Text | Kind::Step => vec![middle],
            Kind::Pen | Kind::Highlight => {
                let across = Point::new(half.x, 0.);
                vec![middle.minus(across), middle.plus(across)]
            }
            _ => vec![middle.minus(half), middle.plus(half)],
        };
        o.number = self.state().next_step();
        let id = o.id;
        self.document
            .change((kind == Kind::Text).then_some((id, "text")), |s| {
                s.objects.push(o);
            });
        self.selected = Some(id);
        id
    }

    /// Arrow keys: moves, or changes the size.
    pub fn nudge(&mut self, by: Point, size: bool) -> bool {
        if self.tool == Tool::Crop {
            let crop = self.state().crop;
            let new = if size {
                crop.cut((1, 1), by, self.aspect, self.state().base.area())
            } else {
                crop.moved(by)
            };
            self.set_crop(new, Some(0));
            return true;
        }
        let Some(o) = self.object().cloned() else {
            return false;
        };
        let new = if size {
            let handle = if o.kind.is_line() { (1, 0) } else { (1, 1) };
            match o.kind {
                Kind::Pen | Kind::Highlight => return true,
                _ => o.stretched(handle, by),
            }
        } else {
            o.moved(by)
        };
        self.alter(o.id, "nudge", |o| *o = new);
        true
    }

    /// The next or the last one, in the order in which they were drawn.
    pub fn cycle(&mut self, forward: bool) {
        let ids: Vec<_> = self.state().objects.iter().map(|o| o.id).collect();
        if ids.is_empty() {
            return;
        }
        let now = ids.iter().position(|id| Some(*id) == self.selected);
        let next = match (now, forward) {
            (None, true) => 0,
            (None, false) => ids.len() - 1,
            (Some(at), true) => (at + 1) % ids.len(),
            (Some(at), false) => (at + ids.len() - 1) % ids.len(),
        };
        if self.tool != Tool::Select {
            self.choose(Tool::Select);
        }
        self.select(Some(ids[next]));
    }
}

/// A side of the frame, all along it.
fn edge(frame: Area, at: Point) -> Option<Handle> {
    if !frame.grown(NEAR).has(at) {
        return None;
    }
    let near = |a: f64, b: f64| (a - b).abs() <= NEAR;
    if near(at.x, frame.x) {
        Some((-1, 0))
    } else if near(at.x, frame.right()) {
        Some((1, 0))
    } else if near(at.y, frame.y) {
        Some((0, -1))
    } else if near(at.y, frame.bottom()) {
        Some((0, 1))
    } else {
        None
    }
}

/// Where a shape from `start` ends with the mouse at `p`.
fn end(kind: Kind, start: Point, p: Point, even: bool) -> Point {
    let way = p.minus(start);
    if !even {
        return p;
    }
    if kind.is_line() {
        let eighth = std::f64::consts::FRAC_PI_4;
        let angle = (way.y.atan2(way.x) / eighth).round() * eighth;
        let along = Point::new(angle.cos(), angle.sin());
        return start.plus(along.times(way.x * along.x + way.y * along.y));
    }
    let side = way.x.abs().max(way.y.abs());
    start.plus(Point::new(side.copysign(way.x), side.copysign(way.y)))
}

fn usual(kind: Kind) -> Style {
    let (color, size) = match kind {
        Kind::Highlight => (COLORS[2].0, 22.),
        Kind::Cover => (COLORS[6].0, 1.),
        Kind::Text => (COLORS[0].0, 24.),
        Kind::Step => (COLORS[0].0, 16.),
        Kind::Blur | Kind::Pixelate => (COLORS[6].0, 20.),
        Kind::Pen => (COLORS[0].0, 4.),
        _ => (COLORS[0].0, 5.),
    };
    Style {
        color,
        size,
        fill: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pixels::tests::sample;

    /// Its corner is at 100, 69 and a pixel has 1.
    fn board() -> Board {
        let mut b = Board::new(sample(400, 200));
        b.resize_window((600., 400.), 1.);
        b
    }

    fn at(b: &Board, x: f64, y: f64) -> Point {
        b.view.to_window(Point::new(x, y))
    }

    fn pull(b: &mut Board, from: (f64, f64), to: (f64, f64), even: bool) {
        let (a, z) = (at(b, from.0, from.1), at(b, to.0, to.1));
        b.press(a, false);
        b.drag(a.plus(z.minus(a).times(0.5)), even);
        b.drag(z, even);
        b.release();
    }

    fn close(a: Area, b: Area) -> bool {
        [a.x - b.x, a.y - b.y, a.w - b.w, a.h - b.h]
            .iter()
            .all(|d| d.abs() < 1e-6)
    }

    #[test]
    fn draws_where_the_mouse_is_at_every_zoom() {
        for (zoom, scale) in [(1., 1.), (0.35, 1.), (3.7, 1.), (1.5, 1.5), (0.5, 2.)] {
            let mut b = board();
            b.resize_window((600., 400.), scale);
            b.zoom_to(zoom, Some(Point::new(320., 130.)));
            b.pan(Point::new(-13., 7.));
            b.choose(Tool::Draw(Kind::Blur));
            pull(&mut b, (30., 40.), (130., 90.), false);
            let frame = Area::new(30., 40., 100., 50.);
            let o = b.object().expect("it is selected");
            assert!(close(Area::around(o.points.clone()), frame), "{zoom}");
            // Each handle is where it is shown.
            for (handle, place) in b.handles() {
                assert_eq!(b.spot(place), Spot::Handle(handle));
            }
            // By its corner, then as a whole. The window has logical pixels.
            pull(&mut b, (130., 90.), (150., 120.), false);
            let o = b.object().unwrap();
            let points = Area::around(o.points.clone());
            assert!(close(points, Area::new(30., 40., 120., 80.)), "{points:?}");
            b.choose(Tool::Select);
            pull(&mut b, (90., 80.), (100., 60.), false);
            let points = Area::around(b.object().unwrap().points.clone());
            assert!(close(points, Area::new(40., 20., 120., 80.)), "{points:?}");
            assert!(b.undo() && b.undo() && b.undo() && !b.undo());
        }
    }

    #[test]
    fn a_click_draws_no_shape() {
        let mut b = board();
        b.choose(Tool::Draw(Kind::Rectangle));
        pull(&mut b, (30., 40.), (31., 41.), false);
        pull(&mut b, (30., 40.), (90., 40.5), false);
        assert!(b.state().objects.is_empty() && !b.document.can_undo());
        b.choose(Tool::Draw(Kind::Pen));
        pull(&mut b, (30., 40.), (30., 40.), false);
        assert_eq!(b.state().objects.len(), 1, "but a point of a pen");
    }

    #[test]
    fn even_shapes() {
        let mut b = board();
        b.choose(Tool::Draw(Kind::Ellipse));
        pull(&mut b, (30., 40.), (80., 60.), true);
        assert!(close(
            b.object().unwrap().frame(),
            Area::new(30., 40., 50., 50.)
        ));
        b.choose(Tool::Draw(Kind::Line));
        pull(&mut b, (200., 100.), (260., 108.), true);
        assert!((b.object().unwrap().points[1].y - 100.).abs() < 1e-6);
    }

    #[test]
    fn crops_and_shows_what_is_left() {
        let mut b = board();
        b.choose(Tool::Crop);
        // From the corner; no further than the picture.
        pull(&mut b, (0., 0.), (50., 20.), false);
        pull(&mut b, (400., 100.), (900., 100.), false);
        assert_eq!(b.state().crop, Area::new(50., 20., 350., 180.));
        pull(&mut b, (200., 100.), (100., -900.), false);
        assert_eq!(b.state().crop, Area::new(0., 0., 350., 180.));
        b.crop_to(Some(1.));
        assert_eq!(b.state().crop, Area::new(85., 0., 180., 180.));
        pull(&mut b, (265., 180.), (225., 100.), false);
        let crop = b.state().crop;
        assert_eq!((crop.x, crop.y, crop.w), (85., 0., crop.h), "a square");
        // A new one beside it.
        b.reset_crop();
        pull(&mut b, (100., 50.), (300., 150.), false);
        assert_eq!(b.state().crop, Area::new(100., 50., 200., 100.));
        b.choose(Tool::Select);
        assert_eq!(b.shown(), b.state().crop);
        let corner = at(&b, 100., 50.);
        assert_eq!(corner, Point::new(200., 119.), "it is in the middle");
        // What is drawn now has the same coordinates.
        b.choose(Tool::Draw(Kind::Cover));
        pull(&mut b, (120., 60.), (140., 80.), false);
        assert_eq!(b.object().unwrap().frame(), Area::new(120., 60., 20., 20.));
        b.nudge(Point::new(5., 0.), false);
        b.nudge(Point::new(0., 5.), true);
        assert_eq!(b.object().unwrap().frame(), Area::new(125., 60., 20., 25.));
    }

    #[test]
    fn options_are_for_the_selected_and_the_next() {
        let mut b = board();
        b.choose(Tool::Draw(Kind::Arrow));
        pull(&mut b, (30., 40.), (90., 90.), false);
        b.restyle(Kind::Arrow, "color", |s| s.color = [1, 2, 3]);
        for size in 6..12 {
            b.restyle(Kind::Arrow, "size", |s| s.size = f64::from(size));
        }
        pull(&mut b, (230., 40.), (290., 90.), false);
        let objects = &b.state().objects;
        assert!(
            objects
                .iter()
                .all(|o| o.color == [1, 2, 3] && o.size == 11.)
        );
        assert_eq!(b.style(Kind::Line), usual(Kind::Line), "others stay");
        b.undo();
        b.undo();
        assert_eq!(b.object(), None, "what is gone is not selected");
        assert_eq!(b.state().objects[0].size, usual(Kind::Arrow).size);
        b.cycle(true);
        assert!(b.delete() && !b.delete());
        b.undo();
        assert_eq!(b.state().objects.len(), 1);
    }

    #[test]
    fn steps_are_numbered_and_keys_place_things() {
        let mut b = board();
        b.choose(Tool::Draw(Kind::Step));
        for x in [30., 130., 230.] {
            pull(&mut b, (x, 40.), (x, 40.), false);
        }
        let numbers: Vec<_> = b.state().objects.iter().map(|o| o.number).collect();
        assert_eq!(numbers, [1, 2, 3]);
        b.choose(Tool::Draw(Kind::Rectangle));
        b.place(Kind::Rectangle);
        let middle = b.object().unwrap().frame().middle();
        assert_eq!(middle, Point::new(200., 100.));
        b.cycle(true);
        assert_eq!(b.object().unwrap().number, 1);
        b.cycle(false);
        assert_eq!(b.object().unwrap().kind, Kind::Rectangle);
    }
}
