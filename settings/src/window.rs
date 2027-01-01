//! The window: pages at the side, the chosen one beside them.

use crate::{
    fade::Fade,
    pages::{self, PAGES},
    rows::{column, label, row_box, tile},
    store::Store,
    tr,
};
use gtk::{glib, prelude::*};
use std::{collections::HashMap, rc::Rc};

pub const SIZE: (i32, i32) = (620, 621);
const SIDEBAR: i32 = 224;

/// What can be dragged, with the buttons of the window at one side.
fn header(side: gtk::PackType, content: &impl IsA<gtk::Widget>) -> gtk::WindowHandle {
    let all = row_box(0);
    all.add_css_class("header");
    let controls = gtk::WindowControls::new(side);
    controls.set_valign(gtk::Align::Center);
    content.set_hexpand(true);
    if side == gtk::PackType::Start {
        all.append(&controls);
        all.append(content);
    } else {
        all.append(content);
        all.append(&controls);
    }
    gtk::WindowHandle::builder()
        .child(&all)
        .valign(gtk::Align::Start)
        .build()
}

pub fn build(
    app: &gtk::Application,
    store: &Rc<Store>,
    page: &str,
    size: (i32, i32),
) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(tr!("settings-title"))
        // Tiling compositors let a window of a fixed size float.
        .resizable(false)
        .build();
    // The headers are in the content.
    let none = row_box(0);
    none.set_visible(false);
    window.set_titlebar(Some(&none));

    let stack = gtk::Stack::new();
    stack.set_hhomogeneous(false);
    let name = gtk::Stack::new();
    name.set_halign(gtk::Align::Start);
    for entry in pages::all() {
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::External)
            .build();
        // The problems belong to all pages, as they can be about any.
        let all = column(0);
        all.append(&notices(store));
        let content = (entry.build)(store);
        if entry.name != "about" {
            store.follow(glib::clone!(
                #[weak]
                content,
                move |store| content.set_sensitive(store.locked().is_none())
            ));
        }
        all.append(&content);
        scroll.set_child(Some(&all));
        stack.add_named(&scroll, Some(entry.name));

        let title = row_box(8);
        title.append(&tile(entry.icon, entry.color));
        title.append(&label(&title_of(entry.name), "page-title"));
        name.add_named(&title, Some(entry.name));
    }

    let content = gtk::Overlay::new();
    content.add_css_class("content");
    content.set_hexpand(true);
    // Rows vanish below the header.
    content.set_child(Some(&Fade::new(&stack)));
    content.add_overlay(&header(gtk::PackType::End, &name));

    let show = glib::clone!(
        #[weak]
        stack,
        #[weak]
        name,
        move |page: &str| {
            name.set_visible_child_name(page);
            stack.set_visible_child_name(page);
            // Each page starts from its top.
            if let Some(scroll) = stack.visible_child().and_downcast::<gtk::ScrolledWindow>() {
                scroll.vadjustment().set_value(0.);
            }
        }
    );

    let all = row_box(0);
    all.set_size_request(size.0, size.1);
    all.append(&sidebar(page, show));
    all.append(&content);
    window.set_child(Some(&all));

    // niri cuts the corners of a window and draws its border, which a second set would not match.
    if std::env::var_os("NIRI_SOCKET").is_some() {
        window.add_css_class("bare");
    }
    if !can_blur() {
        window.add_css_class("no-blur");
    }
    store.follow(glib::clone!(
        #[weak]
        window,
        move |store| {
            if store.config().translucent_settings_window {
                window.add_css_class("translucent");
            } else {
                window.remove_css_class("translucent");
            }
        }
    ));

    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        window,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, state| {
            let control = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);
            if control && matches!(key, gtk::gdk::Key::w | gtk::gdk::Key::q) {
                window.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    window.add_controller(keys);
    window
}

/// Otherwise the texts would be on top of whatever is behind the window.
fn can_blur() -> bool {
    gtk::gdk::Display::default()
        .and_downcast::<gdk4_wayland::WaylandDisplay>()
        .is_some_and(|display| display.query_registry("ext_background_effect_manager_v1"))
}

fn title_of(page: &str) -> String {
    tr!(&format!("page-{page}"))
}

fn sidebar(page: &str, show: impl Fn(&str) + 'static) -> gtk::Box {
    let list = gtk::ListBox::new();
    list.add_css_class("pages");
    let mut groups = HashMap::new();
    for (group, entries) in PAGES {
        for (i, entry) in entries.iter().enumerate() {
            let line = row_box(8);
            line.append(&tile(entry.icon, entry.color));
            let text = label(&title_of(entry.name), "page-name");
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_wrap(false);
            line.append(&text);
            let row = gtk::ListBoxRow::builder()
                .child(&line)
                .name(entry.name)
                .build();
            if let (0, Some(group)) = (i, group) {
                groups.insert(entry.name, label(&tr!(*group), "group"));
            }
            list.append(&row);
        }
    }
    list.set_header_func(move |row, _| {
        let title = groups.get(row.widget_name().as_str());
        if title.is_some_and(|t| t.parent().is_none()) {
            row.set_header(title);
        }
    });
    list.connect_row_selected(move |_, row| {
        if let Some(row) = row {
            show(&row.widget_name());
        }
    });
    let place = pages::all().position(|e| e.name == page).unwrap_or(0);
    list.select_row(list.row_at_index(place as i32).as_ref());

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::External)
        .child(&list)
        .vexpand(true)
        .build();
    let all = column(0);
    all.add_css_class("sidebar");
    all.set_size_request(SIDEBAR, -1);
    all.append(&header(gtk::PackType::Start, &row_box(0)));
    all.append(&scroll);
    all
}

/// Why nothing can be changed, and what is wrong in the file.
fn notices(store: &Rc<Store>) -> gtk::Box {
    let all = column(6);
    all.add_css_class("notices");
    store.follow(glib::clone!(
        #[weak]
        all,
        move |store| {
            while let Some(old) = all.first_child() {
                all.remove(&old);
            }
            use crate::config::Locked;
            let locked = store.locked().map(|reason| match reason {
                Locked::Nix => tr!("config-locked-nix"),
                Locked::Permission => {
                    let path = store.path().display().to_string();
                    tr!("config-locked-permission", path = path)
                }
            });
            for (text, icon) in locked
                .map(|t| (t, "lock"))
                .into_iter()
                .chain(store.problems().into_iter().map(|t| (t, "info")))
            {
                let notice = row_box(9);
                notice.add_css_class("notice");
                notice.append(&tile(icon, if icon == "lock" { "stone" } else { "amber" }));
                let text = label(&text, "title");
                text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                text.set_hexpand(true);
                notice.append(&text);
                all.append(&notice);
            }
            all.set_visible(all.first_child().is_some());
        }
    ));
    all
}
