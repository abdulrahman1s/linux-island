//! Our own symbols, `icons/*.svg`. They are drawn in the colour of the text around them. GTK finds
//! symbolic icons by theme and by file; these are part of the program, so nothing can be missing.

use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};

macro_rules! icons {
    ($($name:literal),+ $(,)?) => {
        const ICONS: &[(&str, &str)] =
            &[$(($name, include_str!(concat!("../icons/", $name, ".svg")))),+];
    };
}

icons!(
    "airdrop",
    "apps",
    "bell",
    "bolt",
    "calendar",
    "camera",
    "chevron",
    "clock",
    "cloud-sun",
    "columns",
    "copy",
    "download",
    "drop",
    "earbuds",
    "edit-arrow",
    "edit-blur",
    "edit-close",
    "edit-cover",
    "edit-crop",
    "edit-ellipse",
    "edit-fill",
    "edit-ground",
    "edit-highlight",
    "edit-line",
    "edit-more",
    "edit-pen",
    "edit-pick",
    "edit-pixelate",
    "edit-rectangle",
    "edit-redo",
    "edit-resize",
    "edit-save",
    "edit-select",
    "edit-step",
    "edit-text",
    "edit-trash",
    "edit-undo",
    "edit-write",
    "eye",
    "fast",
    "game",
    "general",
    "globe",
    "hand",
    "headphones",
    "heart",
    "info",
    "info-circle",
    "keyboard",
    "link",
    "lock",
    "map-pin",
    "microphone",
    "minus",
    "monitor",
    "moon",
    "mosque",
    "none",
    "note",
    "peek",
    "play-circle",
    "plus",
    "record",
    "repeat",
    "screenshot",
    "shuffle",
    "smooth",
    "speaker",
    "star",
    "stop-circle",
    "sun",
    "sunrise",
    "walk",
    "wave",
);

struct Shape {
    path: gsk::Path,
    filled: bool,
}

/// Reads the little that our files use: paths that are filled or have a line.
fn read(name: &str) -> (f32, Vec<Shape>) {
    let svg = ICONS.iter().find(|(n, _)| *n == name);
    let (_, svg) = svg.unwrap_or_else(|| panic!("no icon {name}"));
    let value = |text: &str, attribute: &str| {
        let start = text.find(&format!(" {attribute}=\""))? + attribute.len() + 3;
        Some(text[start..].split('"').next()?.to_owned())
    };
    let width = value(svg, "stroke-width").and_then(|w| w.parse().ok());
    let shapes = svg.split("<path").skip(1).map(|element| Shape {
        path: value(element, "d")
            .and_then(|d| gsk::Path::parse(&d).ok())
            .unwrap_or_else(|| panic!("no path in {name}")),
        filled: value(element, "fill").is_some(),
    });
    (width.unwrap_or(2.), shapes.collect())
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Icon {
        pub size: Cell<i32>,
        pub line: Cell<f32>,
        pub(super) shapes: RefCell<Vec<Shape>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Icon {
        const NAME: &'static str = "IslandIcon";
        type Type = super::Icon;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("icon");
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for Icon {}

    impl WidgetImpl for Icon {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (self.size.get(), self.size.get(), -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let size = self.size.get() as f32;
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let corner = graphene::Point::new((width - size) / 2., (height - size) / 2.);
            snapshot.translate(&corner);
            snapshot.scale(size / 24., size / 24.);
            let color: gdk::RGBA = widget.color();
            let line = gsk::Stroke::builder(self.line.get())
                .line_cap(gsk::LineCap::Round)
                .line_join(gsk::LineJoin::Round)
                .build();
            for shape in self.shapes.borrow().iter() {
                if shape.filled {
                    snapshot.append_fill(&shape.path, gsk::FillRule::EvenOdd, &color);
                } else {
                    snapshot.append_stroke(&shape.path, &line, &color);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Icon(ObjectSubclass<imp::Icon>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Icon {
    pub fn new(name: &str, size: i32) -> Self {
        let icon: Self = glib::Object::builder()
            .property("halign", gtk::Align::Center)
            .property("valign", gtk::Align::Center)
            .build();
        let (line, shapes) = read(name);
        icon.imp().size.set(size);
        icon.imp().line.set(line);
        icon.imp().shapes.replace(shapes);
        icon
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_icon_can_be_read() {
        for (name, _) in super::ICONS {
            let (line, shapes) = super::read(name);
            assert!(line >= 1. && !shapes.is_empty(), "{name}");
            for shape in shapes {
                let bounds = shape.path.bounds().expect(name);
                let (x, y) = (bounds.x(), bounds.y());
                let (right, bottom) = (x + bounds.width(), y + bounds.height());
                assert!(
                    x >= 0. && y >= 0. && right <= 24. && bottom <= 24.,
                    "{name}"
                );
            }
        }
    }
}
