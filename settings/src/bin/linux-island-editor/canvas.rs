//! Where the picture is shown. What it draws and does comes from the window.

use super::{
    board::{Board, Spot, Tool},
    document::Kind,
    draw::{Painter, rect},
    geometry::{Area, Handle, Point},
};
use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use std::cell::RefCell;

type Draw = Box<dyn Fn(&gtk::Snapshot)>;
type Resized = Box<dyn Fn()>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Canvas {
        pub draw: RefCell<Option<Draw>>,
        pub resized: RefCell<Option<Resized>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "IslandCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("canvas");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Canvas {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Canvas {
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            if let Some(resized) = &*self.resized.borrow() {
                resized();
            }
            // The window in which a text is written.
            let mut child = self.obj().first_child();
            while let Some(widget) = child {
                if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                    popover.present();
                }
                child = widget.next_sibling();
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(draw) = &*self.draw.borrow() {
                draw(snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    pub fn new() -> Self {
        glib::Object::builder()
            .property("focusable", true)
            .property("hexpand", true)
            .property("vexpand", true)
            .property("overflow", gtk::Overflow::Hidden)
            .build()
    }

    pub fn connect_draw(&self, draw: impl Fn(&gtk::Snapshot) + 'static) {
        self.imp().draw.replace(Some(Box::new(draw)));
    }

    pub fn connect_resized(&self, resized: impl Fn() + 'static) {
        self.imp().resized.replace(Some(Box::new(resized)));
    }

    /// Device pixels for a logical one.
    pub fn scale(&self) -> f64 {
        self.native()
            .and_then(|n| n.surface())
            .map_or(1., |s| s.scale())
    }
}

const ACCENT: gdk::RGBA = gdk::RGBA::new(0.078, 0.722, 0.651, 1.);

pub fn draw(snapshot: &gtk::Snapshot, board: &Board, painter: &mut Painter, scale: f64) {
    let mut view = board.view;
    // On whole pixels of the display, or the picture would be blurred.
    let sharp = |p: f64| (p * scale).round() / scale;
    view.origin = Point::new(sharp(view.origin.x), sharp(view.origin.y));
    painter.sharp = board.zoom() >= 2.;
    let Some(picture) = painter.picture(board.state()) else {
        return;
    };
    let shown = view.area(board.shown());
    let edge = gsk::RoundedRect::from_rect(rect(shown), 0.);
    let shadow = gdk::RGBA::new(0., 0., 0., 0.3);
    snapshot.append_outset_shadow(&edge, &shadow, 0., 2., 0., 14.);

    snapshot.push_clip(&rect(shown));
    if board.see_through {
        squares(snapshot, shown);
    }
    snapshot.save();
    snapshot.translate(&graphene::Point::new(
        view.origin.x as f32,
        view.origin.y as f32,
    ));
    snapshot.scale(view.zoom as f32, view.zoom as f32);
    snapshot.append_node(&picture);
    snapshot.restore();
    snapshot.pop();

    if board.tool == Tool::Crop {
        let crop = view.area(board.state().crop);
        cut_away(snapshot, shown, crop);
        brackets(snapshot, crop);
        return;
    }
    if let Some(o) = board.object() {
        // Lines and steps show by themselves where they are.
        if !(o.kind.is_line() || o.kind == Kind::Step) {
            outline(snapshot, view.area(o.frame()).grown(2.));
        }
        for (_, at) in board.handles() {
            knob(snapshot, at);
        }
    }
}

/// What is behind a picture that can be seen through.
fn squares(snapshot: &gtk::Snapshot, shown: Area) {
    const SIDE: f32 = 8.;
    let (light, dark) = (
        gdk::RGBA::new(1., 1., 1., 1.),
        gdk::RGBA::new(0.85, 0.85, 0.85, 1.),
    );
    snapshot.append_color(&light, &rect(shown));
    let tile = graphene::Rect::new(shown.x as f32, shown.y as f32, 2. * SIDE, 2. * SIDE);
    snapshot.push_repeat(&rect(shown), Some(&tile));
    for (x, y) in [(0., 0.), (SIDE, SIDE)] {
        let square = graphene::Rect::new(tile.x() + x, tile.y() + y, SIDE, SIDE);
        snapshot.append_color(&dark, &square);
    }
    snapshot.pop();
}

fn cut_away(snapshot: &gtk::Snapshot, all: Area, crop: Area) {
    let shade = gdk::RGBA::new(0., 0., 0., 0.6);
    for part in [
        Area::new(all.x, all.y, all.w, crop.y - all.y),
        Area::new(all.x, crop.bottom(), all.w, all.bottom() - crop.bottom()),
        Area::new(all.x, crop.y, crop.x - all.x, crop.h),
        Area::new(crop.right(), crop.y, all.right() - crop.right(), crop.h),
    ] {
        if !part.is_empty() {
            snapshot.append_color(&shade, &rect(part));
        }
    }
    // Thirds
    let line = gdk::RGBA::new(1., 1., 1., 0.35);
    for third in [1., 2.] {
        let (x, y) = (crop.x + crop.w * third / 3., crop.y + crop.h * third / 3.);
        snapshot.append_color(&line, &rect(Area::new(x, crop.y, 1., crop.h)));
        snapshot.append_color(&line, &rect(Area::new(crop.x, y, crop.w, 1.)));
    }
}

/// Corners and middles of the sides, as in other programs that crop.
fn brackets(snapshot: &gtk::Snapshot, crop: Area) {
    let white = gdk::RGBA::WHITE;
    let thin = gsk::RoundedRect::from_rect(rect(crop), 0.);
    snapshot.append_border(&thin, &[1.; 4], &[white; 4]);
    let long = 18f64.min(crop.w / 3.).min(crop.h / 3.);
    let path = gsk::PathBuilder::new();
    let line = |from: Point, x: f64, y: f64| {
        path.move_to(from.x as f32, from.y as f32);
        path.rel_line_to(x as f32, y as f32);
    };
    for (hx, hy) in super::geometry::HANDLES {
        let at = crop.at((hx, hy));
        let (x, y) = (f64::from(hx), f64::from(hy));
        if hx != 0 && hy != 0 {
            line(at, -x * long, 0.);
            line(at, 0., -y * long);
        } else if hx == 0 {
            line(at.minus(Point::new(long / 2., 0.)), long, 0.);
        } else {
            line(at.minus(Point::new(0., long / 2.)), 0., long);
        }
    }
    let path = path.to_path();
    let stroke = |width: f32| {
        gsk::Stroke::builder(width)
            .line_cap(gsk::LineCap::Round)
            .build()
    };
    snapshot.append_stroke(&path, &stroke(6.), &gdk::RGBA::new(0., 0., 0., 0.35));
    snapshot.append_stroke(&path, &stroke(4.), &white);
}

fn outline(snapshot: &gtk::Snapshot, frame: Area) {
    let around = |by: f64| gsk::RoundedRect::from_rect(rect(frame.grown(by)), 3.);
    // White beside it, for a picture with the same colour.
    let white = gdk::RGBA::new(1., 1., 1., 0.7);
    snapshot.append_border(&around(1.), &[3.; 4], &[white; 4]);
    snapshot.append_border(&around(0.), &[1.5; 4], &[ACCENT; 4]);
}

fn knob(snapshot: &gtk::Snapshot, at: Point) {
    let circle = |radius: f64| {
        let square = Area::new(at.x, at.y, 0., 0.).grown(radius);
        gsk::RoundedRect::from_rect(rect(square), radius as f32)
    };
    let shadow = gdk::RGBA::new(0., 0., 0., 0.4);
    snapshot.append_outset_shadow(&circle(5.), &shadow, 0., 1., 0., 3.);
    for (radius, color) in [(5.5, ACCENT), (4., gdk::RGBA::WHITE)] {
        let circle = circle(radius);
        snapshot.push_rounded_clip(&circle);
        snapshot.append_color(&color, circle.bounds());
        snapshot.pop();
    }
}

pub fn cursor(board: &Board, at: Point, pan: bool) -> &'static str {
    if pan {
        return if board.is_dragging() {
            "grabbing"
        } else {
            "grab"
        };
    }
    let resize = |(x, y): Handle| match (x * y, x) {
        (1, _) => "nwse-resize",
        (-1, _) => "nesw-resize",
        (_, 0) => "ns-resize",
        _ => "ew-resize",
    };
    match (board.spot(at), board.tool) {
        (Spot::Handle(_), _) if board.object().is_some_and(|o| o.kind.is_line()) => "move",
        (Spot::Handle(handle), _) => resize(handle),
        (Spot::Body, Tool::Crop) if board.state().crop == board.state().base.area() => "crosshair",
        (Spot::Body, _) => "move",
        (Spot::Other(_), _) => "pointer",
        (_, Tool::Draw(Kind::Text)) => "text",
        (_, Tool::Select | Tool::Resize) => "default",
        _ => "crosshair",
    }
}
