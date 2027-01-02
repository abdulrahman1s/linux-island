//! A window to choose a place on the map, for the prayer times and for the weather.

use crate::{
    config::Stored,
    i18n,
    icon::Icon,
    map::Map,
    places::{self, City, Place},
    rows::{column, label, name_it, row_box, title_of},
    store::Store,
    tr,
};
use gtk::{gdk, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

const SIZE: (i32, i32) = (580, 560);
/// How many cities are found at most.
const FOUND: usize = 7;

/// The setting for the other feature, and what the button for it says.
fn other(name: &str) -> (&'static str, &'static str) {
    if name == "prayer_place" {
        ("weather_place", "place-of-weather")
    } else {
        ("prayer_place", "place-of-prayer")
    }
}

/// The name of the city, or that there is none.
pub fn describe(place: Place) -> String {
    places::nearest(place).map_or_else(|| tr!("place-nowhere"), City::full_name)
}

fn place_of(store: &Store, name: &str) -> Option<Place> {
    store.value(name).as_str()?.parse().ok()
}

pub fn open(parent: Option<&gtk::Window>, store: &Rc<Store>, name: &'static str) {
    let window = gtk::Window::builder()
        .modal(true)
        .title(tr!("place-title"))
        .resizable(false)
        .build();
    window.set_transient_for(parent);
    let none = row_box(0);
    none.set_visible(false);
    window.set_titlebar(Some(&none));
    window.add_css_class("place-window");
    if parent.is_some_and(|p| p.has_css_class("bare")) {
        window.add_css_class("bare");
    }

    let start = place_of(store, name);
    let map = Map::new(start);
    name_it(&map, &tr!("place-map"));
    let chosen = Rc::new(Cell::new(start));

    let search = gtk::Entry::builder()
        .placeholder_text(tr!("place-search"))
        .hexpand(true)
        .build();
    name_it(&search, &tr!("place-search"));
    let results = gtk::ListBox::new();
    results.add_css_class("found");
    results.set_valign(gtk::Align::Start);
    results.set_visible(false);
    name_it(&results, &tr!("place-results"));

    let city = label("", "place-name");
    city.set_wrap(false);
    city.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let degrees = label("", "secondary");
    degrees.set_direction(gtk::TextDirection::Ltr);
    // Below the name, which is on the right in Arabic.
    degrees.set_halign(if i18n::language().right_to_left {
        gtk::Align::End
    } else {
        gtk::Align::Start
    });
    let choose = gtk::Button::with_label(&tr!("place-choose"));
    choose.add_css_class("suggested");

    let show = Rc::new(glib::clone!(
        #[strong]
        chosen,
        #[weak]
        city,
        #[weak]
        degrees,
        #[weak]
        choose,
        move |place: Option<Place>| {
            chosen.set(place);
            city.set_text(&place.map_or_else(|| tr!("place-none"), describe));
            degrees.set_text(&place.map_or_else(|| tr!("place-hint"), |p| p.to_string()));
            choose.set_sensitive(place.is_some());
        }
    ));
    show(start);
    map.connect_chosen(glib::clone!(
        #[strong]
        show,
        #[weak]
        results,
        move |place| {
            results.set_visible(false);
            show(Some(place));
        }
    ));
    let go = Rc::new(glib::clone!(
        #[strong]
        show,
        #[weak]
        map,
        #[weak]
        results,
        move |place: Place| {
            map.show(place);
            show(Some(place));
            results.set_visible(false);
            map.grab_focus();
        }
    ));

    let found: Rc<RefCell<Vec<&'static City>>> = Rc::default();
    search.connect_changed(glib::clone!(
        #[weak]
        results,
        #[strong]
        found,
        move |search| {
            results.remove_all();
            let cities = places::search(&search.text(), FOUND);
            for city in &cities {
                let line = row_box(8);
                let text = label(&city.full_name(), "title");
                text.set_wrap(false);
                text.set_ellipsize(gtk::pango::EllipsizeMode::End);
                text.set_hexpand(true);
                line.append(&text);
                // There are many places called Springfield.
                let degrees = label(&city.place.to_string(), "secondary");
                degrees.set_direction(gtk::TextDirection::Ltr);
                line.append(&degrees);
                results.append(&line);
            }
            if cities.is_empty() && !search.text().trim().is_empty() {
                let line = label(&tr!("place-not-found"), "secondary");
                results.append(&line);
                if let Some(row) = line.parent().and_downcast::<gtk::ListBoxRow>() {
                    row.set_activatable(false);
                    row.set_selectable(false);
                }
            }
            results.select_row(
                results
                    .row_at_index(0)
                    .filter(|r| r.is_selectable())
                    .as_ref(),
            );
            results.set_visible(results.first_child().is_some());
            found.replace(cities);
        }
    ));
    let take = Rc::new(glib::clone!(
        #[strong]
        found,
        #[strong]
        go,
        move |index: i32| {
            let city = found.borrow().get(index.max(0) as usize).copied();
            if let Some(city) = city {
                go(city.place);
            }
        }
    ));
    results.connect_row_activated(glib::clone!(
        #[strong]
        take,
        move |_, row| take(row.index())
    ));
    search.connect_activate(glib::clone!(
        #[weak]
        results,
        #[strong]
        take,
        #[strong]
        go,
        move |search| {
            // Exact numbers are fine here too.
            if let Ok(place) = search.text().parse::<Place>() {
                go(place);
            } else if results.is_visible() {
                take(results.selected_row().map_or(0, |row| row.index()));
            }
        }
    ));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        results,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            let step = match key {
                gdk::Key::Down => 1,
                gdk::Key::Up => -1,
                _ => return glib::Propagation::Proceed,
            };
            let now = results.selected_row().map_or(-1, |row| row.index());
            if let Some(row) = results.row_at_index(now + step) {
                results.select_row(Some(&row));
            }
            glib::Propagation::Stop
        }
    ));
    search.add_controller(keys);

    let top = row_box(8);
    top.add_css_class("place-top");
    top.append(&search);
    let (source, text) = other(name);
    if let Some(place) = place_of(store, source).filter(|p| Some(*p) != start) {
        let button = gtk::Button::with_label(&tr!(text));
        button.connect_clicked(glib::clone!(
            #[strong]
            go,
            move |_| go(place)
        ));
        top.append(&button);
    }

    let zoom = column(0);
    zoom.add_css_class("zoom");
    zoom.set_halign(gtk::Align::End);
    zoom.set_valign(gtk::Align::End);
    for (icon, text, factor) in [
        ("plus", "place-nearer", 2.),
        ("minus", "place-further", 0.5),
    ] {
        let button = gtk::Button::builder()
            .child(&Icon::new(icon, 14))
            .tooltip_text(tr!(text))
            .build();
        name_it(&button, &tr!(text));
        button.connect_clicked(glib::clone!(
            #[weak]
            map,
            move |_| map.zoom(factor)
        ));
        zoom.append(&button);
    }
    let over = gtk::Overlay::new();
    over.set_child(Some(&map));
    over.add_overlay(&zoom);
    over.add_overlay(&results);

    let bottom = row_box(8);
    bottom.add_css_class("place-bottom");
    let about = column(1);
    about.set_hexpand(true);
    about.set_valign(gtk::Align::Center);
    about.append(&city);
    about.append(&degrees);
    bottom.append(&about);
    let cancel = gtk::Button::with_label(&tr!("place-cancel"));
    cancel.connect_clicked(glib::clone!(
        #[weak]
        window,
        move |_| window.close()
    ));
    choose.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[strong]
        store,
        move |_| {
            if let Some(place) = chosen.get() {
                store.set(name, place.to_string().store());
            }
            window.close();
        }
    ));
    for button in [&cancel, &choose] {
        button.set_valign(gtk::Align::Center);
    }
    bottom.append(&cancel);
    bottom.append(&choose);

    let heading = gtk::WindowHandle::new();
    let title = label(
        &format!("{}: {}", tr!("place-title"), feature(name)),
        "page-title",
    );
    title.set_hexpand(true);
    title.set_halign(gtk::Align::Center);
    heading.set_child(Some(&title));
    heading.add_css_class("place-heading");

    let all = column(0);
    all.set_size_request(SIZE.0, SIZE.1);
    all.append(&heading);
    all.append(&top);
    all.append(&over);
    all.append(&bottom);
    window.set_child(Some(&all));
    window.set_default_widget(Some(&choose));

    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        window,
        #[weak]
        results,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if results.is_visible() {
                results.set_visible(false);
            } else {
                window.close();
            }
            glib::Propagation::Stop
        }
    ));
    window.add_controller(keys);
    window.present();
    search.grab_focus();
}

fn feature(name: &str) -> String {
    if name == "prayer_place" {
        tr!("page-prayer")
    } else {
        tr!("section-weather")
    }
}

/// The name of the setting is the title of its row, too.
pub fn button(store: &Rc<Store>, name: &'static str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&Icon::new("map-pin", 16))
        .valign(gtk::Align::Center)
        .tooltip_text(tr!("place-open"))
        .build();
    button.add_css_class("square");
    name_it(
        &button,
        &format!("{}: {}", title_of(name), tr!("place-open")),
    );
    button.connect_clicked(glib::clone!(
        #[strong]
        store,
        move |button| {
            let window = button.root().and_downcast::<gtk::Window>();
            open(window.as_ref(), &store, name);
        }
    ));
    button
}
