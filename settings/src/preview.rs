//! The small pictures above the names of choices. They are made of widgets and CSS, which also
//! animates them; only what changes by itself has a timer, and only while it can be seen.

use crate::{
    icon::Icon,
    rows::{column, row_box, tile},
};
use gtk::{glib, prelude::*};
use std::{cell::RefCell, rc::Rc, time::Duration};

/// How long each state of a picture stays.
const PACE: Duration = Duration::from_millis(1600);

pub fn icon(name: &'static str) -> impl Fn() -> gtk::Widget {
    move || Icon::new(name, 18).upcast()
}

/// Calls `step` with 1, 2, 3… while the widget is on the screen of an active window.
fn while_seen(widget: &impl IsA<gtk::Widget>, step: impl Fn(usize) + 'static) {
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let step = Rc::new(step);
    let count = Rc::new(std::cell::Cell::new(0));
    let check = glib::clone!(
        #[weak(rename_to = widget)]
        widget.upcast_ref::<gtk::Widget>(),
        move || {
            let active = widget
                .root()
                .and_downcast::<gtk::Window>()
                .is_some_and(|w| w.is_active());
            let wanted = active && widget.is_mapped() && animations(&widget);
            if wanted && timer.borrow().is_none() {
                let (step, count) = (step.clone(), count.clone());
                timer.replace(Some(glib::timeout_add_local(PACE, move || {
                    count.set(count.get() + 1);
                    step(count.get());
                    glib::ControlFlow::Continue
                })));
            } else if !wanted && let Some(timer) = timer.take() {
                timer.remove();
            }
        }
    );
    let check = Rc::new(check);
    widget.connect_map(glib::clone!(
        #[strong]
        check,
        move |widget| {
            check();
            // The window is known from here on.
            if let Some(window) = widget.root().and_downcast::<gtk::Window>() {
                let check = check.clone();
                let once = widget.has_css_class("watched");
                widget.add_css_class("watched");
                if !once {
                    window.connect_is_active_notify(move |_| check());
                }
            }
        }
    ));
    widget.connect_unmap(move |_| check());
}

fn animations(widget: &gtk::Widget) -> bool {
    widget.settings().is_gtk_enable_animations()
}

/// A bar as in the island. Its level walks through `levels`, in percent.
fn bar(height: i32, class: &str, levels: &'static [i32]) -> gtk::Widget {
    const WIDTH: i32 = 72;
    let track = row_box(0);
    track.set_size_request(WIDTH, height);
    track.set_halign(gtk::Align::Center);
    track.set_valign(gtk::Align::Center);
    track.add_css_class("bar");
    track.add_css_class(class);
    let fill = row_box(0);
    track.append(&fill);
    let show = move |step: usize| {
        let level = levels[step % levels.len()];
        let name = match level {
            90.. => "high",
            75.. => "middle",
            _ => "low",
        };
        fill.set_css_classes(&["fill", name, &format!("level-{level}")]);
    };
    show(0);
    if levels.len() > 1 {
        while_seen(&track, show);
    }
    track.upcast()
}

pub fn hud_bar(class: &'static str) -> impl Fn() -> gtk::Widget {
    move || bar(5, class, &[65, 80, 95, 40])
}

pub fn progress_bar(class: &'static str) -> impl Fn() -> gtk::Widget {
    move || bar(6, class, &[65])
}

/// Pictures in the same place that take turns.
fn turns(pictures: Vec<gtk::Widget>) -> gtk::Widget {
    let all = gtk::Overlay::new();
    let last = pictures.len();
    for picture in &pictures {
        picture.add_css_class("turn");
        picture.set_halign(gtk::Align::Center);
        picture.set_valign(gtk::Align::Center);
        all.add_overlay(picture);
    }
    let show = move |step: usize| {
        for (i, picture) in pictures.iter().enumerate() {
            if i == step % last {
                picture.remove_css_class("away");
            } else {
                picture.add_css_class("away");
            }
        }
    };
    show(0);
    while_seen(&all, show);
    all.upcast()
}

pub fn icons(names: &'static [&'static str]) -> impl Fn() -> gtk::Widget {
    move || turns(names.iter().map(|n| Icon::new(n, 18).upcast()).collect())
}

fn tiles(names: &[(&str, &str)]) -> gtk::Widget {
    let all = row_box(0);
    all.add_css_class("tiles");
    all.set_halign(gtk::Align::Center);
    for (icon, color) in names {
        all.append(&tile(icon, color));
    }
    all.upcast()
}

pub fn player_tile() -> gtk::Widget {
    tiles(&[("note", "rose")])
}

pub fn calendar_tile() -> gtk::Widget {
    tiles(&[("day", "paper")])
}

pub fn both_tiles() -> gtk::Widget {
    tiles(&[("note", "rose"), ("day", "paper")])
}

/// The player of the lock screen in front of a picture.
pub fn lock_card(class: &'static str) -> impl Fn() -> gtk::Widget {
    move || {
        let card = row_box(4);
        card.add_css_class("lock-card");
        card.add_css_class(class);
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        let cover = row_box(0);
        cover.add_css_class("cover");
        card.append(&cover);
        let lines = column(3);
        lines.set_valign(gtk::Align::Center);
        for name in ["long", "short"] {
            let line = row_box(0);
            line.add_css_class(name);
            line.set_halign(gtk::Align::Start);
            lines.append(&line);
        }
        card.append(&lines);
        let wallpaper = row_box(0);
        wallpaper.add_css_class("wallpaper");
        wallpaper.set_overflow(gtk::Overflow::Hidden);
        card.set_hexpand(true);
        wallpaper.append(&card);
        wallpaper.upcast()
    }
}
