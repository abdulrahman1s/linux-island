//! The window of the first start: what the island is, and three gestures.

use crate::{
    config,
    icon::Icon,
    rows::{column, row_box},
    tr,
};
use gtk::{glib, prelude::*};
use std::time::Duration;

/// The name stands alone for so long.
const TEXT_AFTER: Duration = Duration::from_millis(4750);

pub fn build(app: &gtk::Application) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(tr!("group-app"))
        .resizable(false)
        .build();
    window.add_css_class("introduction");
    let none = row_box(0);
    none.set_visible(false);
    window.set_titlebar(Some(&none));

    let all = column(0);
    all.add_css_class("intro");
    all.set_size_request(440, -1);

    let island = row_box(0);
    island.add_css_class("island");
    let cover = row_box(0);
    cover.add_css_class("cover");
    cover.append(&Icon::new("note", 16));
    cover.set_valign(gtk::Align::Center);
    island.append(&cover);
    let space = row_box(0);
    space.set_hexpand(true);
    island.append(&space);
    island.append(&Icon::new("wave", 26));
    // At the edge, as on a display.
    island.set_hexpand(false);
    island.set_halign(gtk::Align::Center);
    island.set_valign(gtk::Align::Start);
    let stage = row_box(0);
    stage.set_homogeneous(true);
    stage.add_css_class("stage");
    stage.append(&island);
    all.append(&stage);

    let text = |key: &str, class: &str| {
        let text = gtk::Label::builder()
            .label(tr!(key))
            .wrap(true)
            .justify(gtk::Justification::Center)
            .halign(gtk::Align::Center)
            .build();
        text.add_css_class(class);
        text
    };
    all.append(&text("group-app", "intro-name"));
    let description = text("intro-text", "intro-text");
    description.set_max_width_chars(46);
    all.append(&description);

    let cards = row_box(8);
    cards.add_css_class("gestures");
    cards.set_homogeneous(true);
    for (key, motion) in [
        ("intro-skip", "skip"),
        ("intro-open", "open"),
        ("intro-click", "click"),
    ] {
        let card = column(8);
        card.add_css_class("gesture");
        let hand = Icon::new("hand", 28);
        hand.add_css_class(motion);
        card.append(&hand);
        let text = text(key, "gesture-text");
        text.set_max_width_chars(16);
        card.append(&text);
        cards.append(&card);
    }
    all.append(&cards);

    let button = gtk::Button::with_label(&tr!("intro-start"));
    button.add_css_class("primary");
    button.connect_clicked(glib::clone!(
        #[weak]
        window,
        move |_| window.close()
    ));
    all.append(&button);
    window.set_child(Some(&gtk::WindowHandle::builder().child(&all).build()));
    window.set_default_widget(Some(&button));
    // Some compositors ask for the size before GTK has measured it.
    let (_, wide, _, _) = all.measure(gtk::Orientation::Horizontal, -1);
    let (_, high, _, _) = all.measure(gtk::Orientation::Vertical, wide);
    window.set_default_size(wide, high);

    // CSS moves the parts to their places when the classes come.
    window.connect_map(glib::clone!(
        #[weak]
        all,
        move |_| {
            glib::idle_add_local_once(glib::clone!(
                #[weak]
                all,
                move || all.add_css_class("name-entered")
            ));
            glib::timeout_add_local_once(TEXT_AFTER, move || all.add_css_class("text-entered"));
        }
    ));
    window
}

/// Everything in its place, for those who do not want to wait and for pictures.
pub fn finish(window: &gtk::ApplicationWindow) {
    if let Some(all) = window.child().and_then(|c| c.first_child()) {
        all.add_css_class("name-entered");
        all.add_css_class("text-entered");
    }
}

pub fn start(app: &gtk::Application) -> gtk::ApplicationWindow {
    let window = build(app);
    let click = gtk::GestureClick::new();
    click.connect_pressed(glib::clone!(
        #[weak]
        window,
        move |_, _, _, _| finish(&window)
    ));
    window.add_controller(click);
    if let Err(error) = remember() {
        eprintln!("{error:#}");
    }
    window
}

fn remember() -> std::io::Result<()> {
    let Some(file) = config::introduction_seen() else {
        return Ok(());
    };
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(file, "")
}
