//! Lets its child vanish towards the top, where the header is. A gradient in the colour of the
//! window would do the same, but not on a window that is see-through.

use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};

/// Height of the edge, and how much can be seen where.
const HEIGHT: f32 = 64.;
const STOPS: [(f32, f32); 3] = [(0.1, 0.), (0.35, 0.15), (0.85, 1.)];

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Fade;

    #[glib::object_subclass]
    impl ObjectSubclass for Fade {
        const NAME: &'static str = "IslandFade";
        type Type = super::Fade;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for Fade {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Fade {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let area = graphene::Rect::new(0., 0., width, height);
            let stops =
                STOPS.map(|(at, alpha)| gsk::ColorStop::new(at, gdk::RGBA::new(0., 0., 0., alpha)));
            snapshot.push_mask(gsk::MaskMode::Alpha);
            let end = graphene::Point::new(0., HEIGHT);
            snapshot.append_linear_gradient(&area, &graphene::Point::zero(), &end, &stops);
            snapshot.pop();
            self.parent_snapshot(snapshot);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Fade(ObjectSubclass<imp::Fade>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Fade {
    pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
        let fade: Self = glib::Object::new();
        child.set_parent(&fade);
        fade
    }
}
