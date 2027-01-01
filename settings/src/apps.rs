//! The other programs that the island knows: a row for each, which opens to its events.

use crate::{
    config::{APPS, App, BROWSERS, PROGRESS, RECORDING, Stored},
    icon::Icon,
    rows::{column, info, label, name_it, revealer, row_box, tile},
    store::Store,
    tr,
};
use gtk::{glib, prelude::*};
use std::{cell::RefCell, rc::Rc};

fn has(store: &Store, set: &str, id: &str) -> bool {
    let value = store.value(set);
    let mut ids = value.as_array().into_iter().flatten();
    ids.any(|v| v.as_str() == Some(id))
}

/// Something with a property `active` that is true while `id` is in this set, or while it is not.
fn bind(store: &Rc<Store>, control: &impl IsA<gtk::Widget>, set: &'static str, id: &str, is: bool) {
    let control = control.clone().upcast::<gtk::Widget>();
    let name = id.to_owned();
    store.follow(glib::clone!(
        #[weak]
        control,
        #[strong]
        name,
        move |store| control.set_property("active", has(store, set, &name) == is)
    ));
    let store = store.clone();
    control.connect_notify_local(Some("active"), move |control, _| {
        let wanted = control.property::<bool>("active") == is;
        if wanted == has(&store, set, &name) {
            return;
        }
        let value = store.value(set);
        let ids = value.as_array().into_iter().flatten();
        let mut ids: Vec<_> = ids.filter_map(|v| v.as_str().map(str::to_owned)).collect();
        ids.retain(|v| *v != name);
        if wanted {
            ids.push(name.clone());
        }
        ids.sort_unstable();
        store.set(set, ids.store());
    });
}

fn switch(store: &Rc<Store>, set: &'static str, id: &str, is: bool, title: &str) -> gtk::Switch {
    let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
    name_it(&switch, title);
    bind(store, &switch, set, id, is);
    switch
}

fn event_title(event: &str) -> String {
    tr!(format!("app-event-{event}").as_str())
}

/// Below the name: what it shows now.
fn summary(store: &Store, app: &App) -> String {
    let config = store.config();
    let events = app.events.iter().filter(|e| config.app_event(app.id, e));
    let shown: Vec<_> = events.map(|e| event_title(e)).collect();
    if shown.is_empty() {
        tr!("app-nothing")
    } else {
        shown.join(" · ")
    }
}

fn line(title: &str, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let line = row_box(6);
    line.add_css_class("row");
    let title = label(title, "title");
    title.set_hexpand(true);
    title.set_xalign(0.);
    line.append(&title);
    line.append(control);
    line
}

/// The events of an app, and when they are shown.
fn details(store: &Rc<Store>, app: &App) -> gtk::Box {
    let all = column(0);
    all.add_css_class("app-details");
    for event in app.events {
        let title = event_title(event);
        let id = format!("{}/{event}", app.id);
        let line = line(&title, &switch(store, "app_events_off", &id, false, &title));
        // What the user has to do in the app itself.
        if let ("qbittorrent", PROGRESS) | ("obs", RECORDING) = (app.id, *event) {
            let help = info(&format!("info-app-{}", app.id));
            line.insert_child_after(&help, line.first_child().as_ref());
        }
        all.append(&line);
    }
    let title = tr!("app-only-in-front");
    let control = switch(store, "apps_only_in_front", app.id, true, &title);
    all.append(&line(&title, &control));
    if app.id == "browsers" {
        let chips = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(20)
            .row_spacing(6)
            .column_spacing(6)
            .build();
        chips.add_css_class("chips");
        for (id, name) in BROWSERS {
            let chip = gtk::ToggleButton::with_label(name);
            chip.add_css_class("chip");
            bind(store, &chip, "excluded_browsers", id, false);
            chips.append(&chip);
        }
        all.append(&chips);
    }
    all
}

pub fn list(store: &Rc<Store>) -> gtk::Box {
    let card = column(0);
    card.add_css_class("card");
    card.set_overflow(gtk::Overflow::Hidden);
    let openers: Rc<RefCell<Vec<gtk::ToggleButton>>> = Rc::default();
    for app in APPS {
        if card.first_child().is_some() {
            card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        // What is no name of a program is translated.
        let name = match app.name {
            "" => tr!(format!("app-{}", app.id).as_str()),
            name => name.to_owned(),
        };
        let texts = column(1);
        texts.set_hexpand(true);
        texts.set_valign(gtk::Align::Center);
        texts.append(&label(&name, "title"));
        let small = label("", "app-summary");
        small.set_ellipsize(gtk::pango::EllipsizeMode::End);
        small.set_xalign(0.);
        store.follow(glib::clone!(
            #[weak]
            small,
            move |store| small.set_text(&summary(store, app))
        ));
        texts.append(&small);
        let arrow = Icon::new("chevron", 12);
        arrow.add_css_class("chevron");
        let face = row_box(10);
        face.append(&tile(app.icon, app.color));
        face.append(&texts);
        face.append(&arrow);
        let opener = gtk::ToggleButton::builder()
            .child(&face)
            .hexpand(true)
            .build();
        opener.add_css_class("opener");
        // Only one is open.
        openers.borrow_mut().push(opener.clone());
        opener.connect_active_notify(glib::clone!(
            #[weak]
            openers,
            move |this| {
                if this.is_active() {
                    for other in openers.borrow().iter().filter(|o| *o != this) {
                        other.set_active(false);
                    }
                }
            }
        ));

        let head = row_box(10);
        head.add_css_class("app-row");
        head.append(&opener);
        head.append(&switch(store, "apps_off", app.id, false, &name));
        let more = revealer(&details(store, app));
        opener
            .bind_property("active", &more, "reveal-child")
            .sync_create()
            .build();
        store.follow(glib::clone!(
            #[weak]
            more,
            move |store| more.set_sensitive(!has(store, "apps_off", app.id))
        ));
        card.append(&head);
        card.append(&more);
    }
    // They live as long as the list.
    card.connect_destroy(move |_| openers.borrow_mut().clear());
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n;

    #[test]
    fn all_has_a_name() {
        i18n::start(&i18n::LANGUAGES[0]);
        for app in APPS {
            assert!(!app.name.is_empty() || tr!("app-browsers") != "app-browsers");
            for event in app.events {
                assert!(!event_title(event).starts_with("app-event"), "{event}");
            }
        }
    }
}
