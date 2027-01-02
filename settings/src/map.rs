//! A map of the world that can be moved and enlarged, with a pin. It is drawn from
//! `assets/map/map.bin`, and nothing is loaded from anywhere else.

use crate::places::{self, Place};
use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use std::{
    cell::{Cell, RefCell},
    f64::consts::{PI, TAU},
    sync::OnceLock,
};

/// The map is a square, as on the web, and ends before the poles.
const TOP: f64 = 85.05;
/// Of the whole world, in pixels: a city fills the map.
const LARGEST: f64 = 600_000.;
/// For a place that is chosen already: a large city and what is around it.
const CLOSE: f64 = 90_000.;
/// From here on with all details.
const DETAILED: f64 = 3000.;
/// How far the pointer moves in a click.
const CLICK: f64 = 4.;
const LABELS: usize = 40;

/// On the map, where all of the world is from 0 to 1 in both directions.
type Point = (f64, f64);

fn project(place: Place) -> Point {
    let north = place.latitude.clamp(-TOP, TOP).to_radians();
    let y = (PI / 4. + north / 2.).tan().ln() / TAU;
    ((place.longitude + 180.) / 360., 0.5 - y)
}

fn unproject((x, y): Point) -> Place {
    let north = 2. * ((0.5 - y) * TAU).exp().atan() - PI / 2.;
    Place::new(north.to_degrees(), x * 360. - 180.)
}

/// What can be seen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    middle: Point,
    /// Of the world, in pixels.
    size: f64,
    width: f64,
    height: f64,
}

impl View {
    /// Nothing above and below the world. To the sides it goes on.
    fn within(mut self) -> Self {
        let smallest = self.width.max(self.height).max(1.);
        self.size = self.size.clamp(smallest, LARGEST.max(smallest));
        let half = self.height / 2. / self.size;
        self.middle.0 = self.middle.0.rem_euclid(1.);
        self.middle.1 = self.middle.1.clamp(half, 1. - half);
        self
    }

    fn at(&self, pixel: Point) -> Point {
        (
            self.middle.0 + (pixel.0 - self.width / 2.) / self.size,
            self.middle.1 + (pixel.1 - self.height / 2.) / self.size,
        )
    }

    /// The one that is next to the middle, as the world is there again and again.
    fn pixel(&self, point: Point) -> Point {
        let x = point.0 - self.middle.0;
        (
            self.width / 2. + (x - x.round()) * self.size,
            self.height / 2. + (point.1 - self.middle.1) * self.size,
        )
    }

    /// What is at this pixel stays there.
    fn zoom(self, factor: f64, pixel: Point) -> Self {
        let fixed = self.at(pixel);
        let size = Self {
            size: self.size * factor,
            ..self
        }
        .within()
        .size;
        Self {
            middle: (
                fixed.0 - (pixel.0 - self.width / 2.) / size,
                fixed.1 - (pixel.1 - self.height / 2.) / size,
            ),
            size,
            ..self
        }
        .within()
    }

    fn moved(self, x: f64, y: f64) -> Self {
        let (a, b) = self.middle;
        Self {
            middle: (a - x / self.size, b - y / self.size),
            ..self
        }
        .within()
    }
}

/// Left, top, right and bottom.
#[derive(Clone, Copy, Debug)]
struct Area(f64, f64, f64, f64);

impl Area {
    fn of(points: &[Point]) -> Self {
        let start = Self(f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        points.iter().fold(start, |a, p| {
            Self(a.0.min(p.0), a.1.min(p.1), a.2.max(p.0), a.3.max(p.1))
        })
    }

    fn meets(&self, other: &Self) -> bool {
        self.0 <= other.2 && self.2 >= other.0 && self.1 <= other.3 && self.3 >= other.1
    }

    fn holds(&self, other: &Self) -> bool {
        self.0 <= other.0 && self.1 <= other.1 && self.2 >= other.2 && self.3 >= other.3
    }

    /// The part of a closed line that is in here. Its edge closes it where it was outside.
    fn cut(&self, line: &[Point]) -> Vec<Point> {
        let mut line = line.to_vec();
        for (edge, side, sign) in [
            (self.0, 0, 1.),
            (self.2, 0, -1.),
            (self.1, 1, 1.),
            (self.3, 1, -1.),
        ] {
            let inside = |p: &Point| sign * (if side == 0 { p.0 } else { p.1 } - edge);
            let Some(mut last) = line.last().copied() else {
                break;
            };
            let mut cut = Vec::with_capacity(line.len());
            for p in line {
                let (a, b) = (inside(&last), inside(&p));
                if (a < 0.) != (b < 0.) {
                    let t = a / (a - b);
                    cut.push((last.0 + t * (p.0 - last.0), last.1 + t * (p.1 - last.1)));
                }
                if b >= 0. {
                    cut.push(p);
                }
                last = p;
            }
            line = cut;
        }
        line
    }
}

struct Line {
    points: Vec<Point>,
    area: Area,
}

struct Earth {
    land: Vec<Line>,
    lakes: Vec<Line>,
    rivers: Vec<Line>,
    borders: Vec<Line>,
}

/// As a whole, and with more details for a part of it.
fn earth() -> &'static [Earth; 2] {
    static EARTH: OnceLock<[Earth; 2]> = OnceLock::new();
    EARTH.get_or_init(|| {
        let mut data = include_bytes!("../../assets/map/map.bin").as_slice();
        let mut layer = || layer(&mut data).expect("the map is whole");
        [(); 2].map(|()| Earth {
            land: layer(),
            lakes: layer(),
            rivers: layer(),
            borders: layer(),
        })
    })
}

fn layer(data: &mut &[u8]) -> Option<Vec<Line>> {
    let count = u32::from_le_bytes(*data.split_off(..4)?.as_array()?);
    let line = |_| {
        let count = u32::from_le_bytes(*data.split_off(..4)?.as_array()?) as usize;
        let (numbers, _) = data.split_off(..4 * count)?.as_chunks::<4>();
        let degrees = |low, high| f64::from(i16::from_le_bytes([low, high])) * 180. / 32767.;
        let point = |&[a, b, c, d]: &[u8; 4]| {
            project(Place {
                latitude: degrees(c, d),
                longitude: degrees(a, b),
            })
        };
        let points: Vec<_> = numbers.iter().map(point).collect();
        let area = Area::of(&points);
        Some(Line { points, area })
    };
    (0..count).map(line).collect()
}

/// Of the map, for a light or a dark window.
struct Colors {
    water: gdk::RGBA,
    land: gdk::RGBA,
    border: gdk::RGBA,
    text: gdk::RGBA,
    halo: gdk::RGBA,
}

fn colors(dark: bool) -> Colors {
    let [water, land, border, text, halo] = if dark {
        ["#17242b", "#3b4145", "#6d757a", "#e8eaeb", "#1e2427"]
    } else {
        ["#b9dbe6", "#f6f4ee", "#a8a49a", "#2b2b2b", "#ffffff"]
    };
    let color = |text: &str| gdk::RGBA::parse(text).expect("a colour");
    Colors {
        water: color(water),
        land: color(land),
        border: color(border),
        text: color(text),
        halo: color(halo),
    }
}

type Listener = Box<dyn Fn(Place)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Map {
        /// The middle and the size. The rest of the view is that of the widget.
        pub(super) middle: Cell<Option<(Point, f64)>>,
        pub(super) pin: Cell<Option<Place>>,
        pub(super) before: Cell<Option<View>>,
        pub(super) pointer: Cell<Option<Point>>,
        pub(super) chosen: RefCell<Option<Listener>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Map {
        const NAME: &'static str = "IslandMap";
        type Type = super::Map;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("map");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Map {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().follow_input();
        }
    }

    impl WidgetImpl for Map {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (200, 200, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct Map(ObjectSubclass<imp::Map>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Map {
    pub fn new(pin: Option<Place>) -> Self {
        let map: Self = glib::Object::builder()
            .property("focusable", true)
            .property("overflow", gtk::Overflow::Hidden)
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        if let Some(place) = pin {
            map.show(place);
        }
        map
    }

    /// `chosen` gets each place that is clicked.
    pub fn connect_chosen(&self, chosen: impl Fn(Place) + 'static) {
        self.imp().chosen.replace(Some(Box::new(chosen)));
    }

    /// Puts the pin there, and goes there.
    pub fn show(&self, place: Place) {
        self.imp().pin.set(Some(place));
        let size = self.imp().middle.get().map_or(CLOSE, |(_, s)| s.max(CLOSE));
        self.imp().middle.set(Some((project(place), size)));
        self.queue_draw();
    }

    fn view(&self) -> View {
        let (width, height) = (f64::from(self.width()), f64::from(self.height()));
        // At first where most people live.
        let start = project(Place::new(25., 20.));
        let (middle, size) = self.imp().middle.get().unwrap_or((start, 0.));
        View {
            middle,
            size,
            width,
            height,
        }
        .within()
    }

    fn look(&self, view: View) {
        self.imp().middle.set(Some((view.middle, view.size)));
        self.queue_draw();
    }

    pub fn zoom(&self, factor: f64) {
        let view = self.view();
        self.look(view.zoom(factor, (view.width / 2., view.height / 2.)));
    }

    fn choose(&self, pixel: Point) {
        let place = unproject(self.view().at(pixel));
        self.imp().pin.set(Some(place));
        self.queue_draw();
        if let Some(chosen) = &*self.imp().chosen.borrow() {
            chosen(place);
        }
    }

    fn follow_input(&self) {
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = map)]
            self,
            move |_, _, _| {
                map.grab_focus();
                map.imp().before.set(Some(map.view()));
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = map)]
            self,
            move |_, x, y| {
                if let Some(before) = map.imp().before.get()
                    && x.hypot(y) > CLICK
                {
                    map.look(before.moved(x, y));
                }
            }
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak(rename_to = map)]
            self,
            move |drag, x, y| {
                let before = map.imp().before.take();
                if let (Some(_), Some(start)) = (before, drag.start_point())
                    && x.hypot(y) <= CLICK
                {
                    map.choose(start);
                }
            }
        ));
        self.add_controller(drag.clone());

        let pinch = gtk::GestureZoom::new();
        pinch.connect_begin(glib::clone!(
            #[weak(rename_to = map)]
            self,
            #[weak]
            drag,
            move |_, _| {
                // Two fingers are neither a click nor a move.
                map.imp().before.set(None);
                drag.set_state(gtk::EventSequenceState::Denied);
                map.imp().before.set(Some(map.view()));
            }
        ));
        pinch.connect_scale_changed(glib::clone!(
            #[weak(rename_to = map)]
            self,
            move |pinch, scale| {
                if let (Some(before), Some(at)) =
                    (map.imp().before.get(), pinch.bounding_box_center())
                {
                    map.look(before.zoom(scale, at));
                }
            }
        ));
        pinch.connect_end(glib::clone!(
            #[weak(rename_to = map)]
            self,
            move |_, _| map.imp().before.set(None)
        ));
        self.add_controller(pinch);

        let pointer = gtk::EventControllerMotion::new();
        pointer.connect_motion(glib::clone!(
            #[weak(rename_to = map)]
            self,
            move |_, x, y| map.imp().pointer.set(Some((x, y)))
        ));
        self.add_controller(pointer);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(glib::clone!(
            #[weak(rename_to = map)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |scroll, _, y| {
                let step = match scroll.unit() {
                    gdk::ScrollUnit::Surface => 0.01,
                    _ => 0.25,
                };
                let view = map.view();
                let middle = (view.width / 2., view.height / 2.);
                let at = map.imp().pointer.get().unwrap_or(middle);
                map.look(view.zoom((-y * step).exp(), at));
                glib::Propagation::Stop
            }
        ));
        self.add_controller(scroll);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = map)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| {
                use gdk::Key;
                if state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK) {
                    return glib::Propagation::Proceed;
                }
                let view = map.view();
                match key {
                    Key::Left => map.look(view.moved(60., 0.)),
                    Key::Right => map.look(view.moved(-60., 0.)),
                    Key::Up => map.look(view.moved(0., 60.)),
                    Key::Down => map.look(view.moved(0., -60.)),
                    Key::plus | Key::equal | Key::KP_Add => map.zoom(1.5),
                    Key::minus | Key::KP_Subtract => map.zoom(1. / 1.5),
                    Key::space | Key::Return | Key::KP_Enter => {
                        map.choose((view.width / 2., view.height / 2.));
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        self.add_controller(keys);
        let redraw = |map: &Self| map.queue_draw();
        self.connect_has_focus_notify(redraw);
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let view = self.view();
        let text = self.color();
        let colors = colors(text.red() + text.green() + text.blue() > 1.5);
        let (width, height) = (view.width as f32, view.height as f32);
        let all = graphene::Rect::new(0., 0., width, height);
        snapshot.append_color(&colors.water, &all);

        let earth = &earth()[usize::from(view.size > DETAILED)];
        let round = |width| {
            gsk::Stroke::builder(width)
                .line_join(gsk::LineJoin::Round)
                .build()
        };
        let fill = |lines, color| {
            if let Some(path) = path(&view, lines, true) {
                snapshot.append_fill(&path, gsk::FillRule::EvenOdd, color);
            }
        };
        let stroke = |lines, width, color| {
            if let Some(path) = path(&view, lines, false) {
                snapshot.append_stroke(&path, &round(width), color);
            }
        };
        fill(&earth.land, &colors.land);
        fill(&earth.lakes, &colors.water);
        let river = if view.size > 20_000. { 2. } else { 0.8 };
        stroke(&earth.rivers, river, &colors.water);
        stroke(&earth.borders, 1., &colors.border);
        self.draw_cities(snapshot, &view, &colors);

        if self.has_focus() && self.has_visible_focus() {
            // Where Space puts the pin.
            let (x, y) = (width / 2., height / 2.);
            let cross = gsk::PathBuilder::new();
            for (a, b) in [((-9., 0.), (9., 0.)), ((0., -9.), (0., 9.))] {
                cross.move_to(x + a.0, y + a.1);
                cross.line_to(x + b.0, y + b.1);
            }
            let cross = cross.to_path();
            snapshot.append_stroke(&cross, &round(3.5), &colors.halo);
            snapshot.append_stroke(&cross, &round(1.5), &colors.text);
        }
        if let Some(place) = self.imp().pin.get() {
            let (x, y) = view.pixel(project(place));
            draw_pin(snapshot, x as f32, y as f32);
        }
    }

    /// The largest ones, as many as there is room for.
    fn draw_cities(&self, snapshot: &gtk::Snapshot, view: &View, colors: &Colors) {
        let pin = self.imp().pin.get().map(|p| view.pixel(project(p)));
        let mut taken: Vec<Area> = pin
            .map(|(x, y)| Area(x - 12., y - 32., x + 12., y + 4.))
            .into_iter()
            .collect();
        let (mut labels, mut tried) = (0, 0);
        for city in places::cities() {
            if labels == LABELS || tried == 4 * LABELS {
                break;
            }
            let (x, y) = view.pixel(project(city.place));
            if !(4. ..view.width - 4.).contains(&x) || !(4. ..view.height - 4.).contains(&y) {
                continue;
            }
            let dot = Area(x - 3., y - 3., x + 3., y + 3.);
            tried += 1;
            if taken.iter().any(|a| a.meets(&dot)) {
                continue;
            }
            let text = self.create_pango_layout(Some(city.name()));
            let (w, h) = text.pixel_size();
            let (w, h) = (f64::from(w), f64::from(h));
            // Beside its dot, on the side where there is room.
            let beside = [x + 6., x - 6. - w].into_iter().find(|left| {
                let area = Area(left - 6., y - h / 2. - 3., left + w + 6., y + h / 2. + 3.);
                *left > 2. && left + w < view.width - 2. && !taken.iter().any(|a| a.meets(&area))
            });
            let Some(left) = beside else { continue };
            labels += 1;
            taken.push(Area(
                left.min(x) - 6.,
                y - h / 2. - 3.,
                (left + w).max(x) + 6.,
                y + h / 2. + 3.,
            ));
            let circle = gsk::PathBuilder::new();
            circle.add_circle(&graphene::Point::new(x as f32, y as f32), 2.5);
            let circle = circle.to_path();
            snapshot.append_fill(&circle, gsk::FillRule::Winding, &colors.text);
            snapshot.append_stroke(&circle, &gsk::Stroke::new(1.), &colors.halo);
            let top = (y - h / 2.) as f32;
            // Light behind the letters, so that no line goes through them.
            for (a, b) in [(-1., 0.), (1., 0.), (0., -1.), (0., 1.)] {
                snapshot.save();
                snapshot.translate(&graphene::Point::new(left as f32 + a, top + b));
                snapshot.append_layout(&text, &colors.halo);
                snapshot.restore();
            }
            snapshot.save();
            snapshot.translate(&graphene::Point::new(left as f32, top));
            snapshot.append_layout(&text, &colors.text);
            snapshot.restore();
        }
    }
}

fn draw_pin(snapshot: &gtk::Snapshot, x: f32, y: f32) {
    let shape = gsk::Path::parse(
        "M0 0C-2.5 -6 -10 -11 -10 -19A10 10 0 1 1 10 -19C10 -11 2.5 -6 0 0z\
         M-3.6 -19A3.6 3.6 0 1 0 3.6 -19A3.6 3.6 0 1 0 -3.6 -19z",
    )
    .expect("a path");
    let red = gdk::RGBA::new(0.957, 0.247, 0.369, 1.);
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x, y));
    snapshot.append_stroke(&shape, &gsk::Stroke::new(2.), &gdk::RGBA::WHITE);
    snapshot.append_fill(&shape, gsk::FillRule::EvenOdd, &red);
    let middle = gsk::PathBuilder::new();
    middle.add_circle(&graphene::Point::new(0., -19.), 3.6);
    snapshot.append_fill(&middle.to_path(), gsk::FillRule::Winding, &gdk::RGBA::WHITE);
    snapshot.restore();
}

/// The lines in the view, in pixels and without what is too small to be seen.
fn path(view: &View, lines: &[Line], closed: bool) -> Option<gsk::Path> {
    let edge = 8. / view.size;
    let (x, y) = view.middle;
    let half = (view.width / 2. / view.size, view.height / 2. / view.size);
    let builder = gsk::PathBuilder::new();
    let mut some = false;
    // The world again at each side.
    for turn in [-1., 0., 1.] {
        let middle = x - turn;
        let seen = Area(
            middle - half.0 - edge,
            y - half.1 - edge,
            middle + half.0 + edge,
            y + half.1 + edge,
        );
        let pixel = |p: &Point| {
            (
                (view.width / 2. + (p.0 - middle) * view.size) as f32,
                (view.height / 2. + (p.1 - y) * view.size) as f32,
            )
        };
        for line in lines.iter().filter(|l| l.area.meets(&seen)) {
            if closed {
                let cut;
                let points = if seen.holds(&line.area) {
                    &line.points
                } else {
                    cut = seen.cut(&line.points);
                    &cut
                };
                if points.len() > 2 {
                    draw_line(&builder, points.iter().map(pixel));
                    builder.close();
                    some = true;
                }
                continue;
            }
            // Only the steps of an open line that can be seen.
            let near = |p: &[Point]| Area::of(p).meets(&seen);
            let steps = line.points.len() - 1;
            let mut start = 0;
            while start < steps {
                if !near(&line.points[start..start + 2]) {
                    start += 1;
                    continue;
                }
                let more = (start + 1..steps).find(|&i| !near(&line.points[i..i + 2]));
                let end = more.unwrap_or(steps);
                draw_line(&builder, line.points[start..=end].iter().map(pixel));
                some = true;
                start = end;
            }
        }
    }
    some.then(|| builder.to_path())
}

fn draw_line(builder: &gsk::PathBuilder, points: impl Iterator<Item = (f32, f32)>) {
    let mut points = points.peekable();
    let Some((x, y)) = points.next() else { return };
    builder.move_to(x, y);
    let mut last = (x, y);
    while let Some((x, y)) = points.next() {
        let far = (x - last.0).abs() + (y - last.1).abs() > 0.8;
        if far || points.peek().is_none() {
            builder.line_to(x, y);
            last = (x, y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIZA: Place = Place {
        latitude: 30.0131,
        longitude: 31.2089,
    };

    fn view(place: Place, size: f64) -> View {
        View {
            middle: project(place),
            size,
            width: 600.,
            height: 400.,
        }
        .within()
    }

    fn close(a: Point, b: Point) {
        let far = (a.0 - b.0).hypot(a.1 - b.1);
        assert!(far < 1e-6, "{a:?}, not {b:?}");
    }

    #[test]
    fn there_and_back() {
        for (latitude, longitude) in [
            (0., 0.),
            (30.0131, 31.2089),
            (-54.8019, -68.303),
            (78.2232, 15.6267),
            (-41.2866, 179.9),
            (85., -180.),
        ] {
            let place = Place::new(latitude, longitude);
            assert_eq!(unproject(project(place)), place);
            for size in [600., 40_000., LARGEST] {
                let view = view(GIZA, size);
                let back = unproject(view.at(view.pixel(project(place))));
                assert_eq!(back, place, "at {size}");
            }
        }
        close(project(Place::new(0., 0.)), (0.5, 0.5));
        // As on the web: one tile is 256 pixels.
        let (x, y) = project(Place::new(51.5074, -0.1278));
        assert!(
            (x - 0.499_645).abs() < 1e-5 && (y - 0.332_5).abs() < 1e-3,
            "{x} {y}"
        );
    }

    #[test]
    fn goes_on_over_the_date_line() {
        let view = view(Place::new(0., 179.), 6000.);
        let (fiji, _) = view.pixel(project(Place::new(0., -179.)));
        assert!((fiji - 300. - 2. * 6000. / 360.).abs() < 1e-6, "{fiji}");
        let east = unproject(view.at((fiji, 200.)));
        assert_eq!(east, Place::new(0., -179.));
        // Once around.
        let around = view.moved(-6000., 0.);
        close(around.middle, view.middle);
    }

    #[test]
    fn zooms_around_the_pointer_and_stays_on_the_map() {
        let start = view(GIZA, 20_000.);
        let pointer = (120., 310.);
        let near = start.zoom(3., pointer);
        close(near.at(pointer), start.at(pointer));
        close(near.zoom(1. / 3., pointer).middle, start.middle);
        // All of it, and no further.
        let far = start.zoom(1e-9, pointer);
        assert_eq!(far.size, 600.);
        let up = far.moved(0., 1e9);
        assert!(up.at((0., 0.)).1.abs() < 1e-9);
        assert_eq!(start.zoom(1e9, pointer).size, LARGEST);
    }

    #[test]
    fn cuts_what_is_outside() {
        let area = Area(0., 0., 1., 1.);
        let size = |line: &[Point]| {
            let next = line.iter().cycle().skip(1);
            let sum: f64 = line
                .iter()
                .zip(next)
                .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
                .sum();
            (sum / 2.).abs()
        };
        let square = |from: f64, to: f64| [(from, from), (to, from), (to, to), (from, to)];
        assert_eq!(size(&area.cut(&square(0.2, 0.7))), size(&square(0.2, 0.7)));
        assert!((size(&area.cut(&square(0.5, 3.))) - 0.25).abs() < 1e-9);
        assert!((size(&area.cut(&square(-5., 5.))) - 1.).abs() < 1e-9);
        assert!(area.cut(&square(2., 3.)).is_empty());
    }

    /// How often a line to the north crosses the coast.
    fn is_land(earth: &Earth, place: Place) -> bool {
        let (x, y) = project(place);
        let crossed = |line: &Line| {
            line.points
                .windows(2)
                .filter(|p| (p[0].0 > x) != (p[1].0 > x))
                .filter(|p| {
                    let t = (x - p[0].0) / (p[1].0 - p[0].0);
                    p[0].1 + t * (p[1].1 - p[0].1) < y
                })
                .count()
        };
        earth.land.iter().map(crossed).sum::<usize>() % 2 == 1
    }

    #[test]
    fn the_map_is_whole() {
        for earth in earth() {
            for (latitude, longitude, land) in [
                (30.0131, 31.2089, true),
                (21.4225, 39.8262, true),
                (-25., 134., true),
                (40., -100., true),
                (35., 18., false),
                (0., -30., false),
                (22., 38., false),
            ] {
                let place = Place::new(latitude, longitude);
                assert_eq!(is_land(earth, place), land, "{place}");
            }
            assert!(!earth.lakes.is_empty() && !earth.rivers.is_empty());
            assert!(earth.borders.len() > 100);
        }
    }
}
