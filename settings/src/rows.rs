//! The parts of a page: cards with rows, each of which shows and changes one setting.

use crate::{
    config::{Config, Setting, Stored},
    icon::Icon,
    picker, places,
    store::Store,
    tr,
};
use gtk::{glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
};

pub type Condition = fn(&Config) -> bool;

/// The text of a setting is found by its name.
pub fn title_of(name: &str) -> String {
    tr!(&format!("set-{}", name.replace('_', "-")))
}

pub fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        // On one line if there is room.
        .natural_wrap_mode(gtk::NaturalWrapMode::None)
        .build();
    label.add_css_class(class);
    label
}

pub fn row_box(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

/// An icon on a coloured tile, as at the left of each page's name.
pub fn tile(icon: &str, color: &str) -> gtk::Box {
    let tile = row_box(0);
    tile.add_css_class("tile");
    tile.add_css_class(color);
    tile.set_valign(gtk::Align::Center);
    tile.set_halign(gtk::Align::Center);
    let child: gtk::Widget = if icon == "day" {
        // The day of today, as on the icon of a calendar.
        let today = glib::DateTime::now_local().map_or(1, |t| t.day_of_month());
        label(&today.to_string(), "day").upcast()
    } else {
        Icon::new(icon, 14).upcast()
    };
    child.set_hexpand(true);
    child.set_halign(gtk::Align::Center);
    tile.append(&child);
    // The symbol fills its tile, but the tile does not fill the row.
    tile.set_hexpand(false);
    tile
}

pub fn revealer(child: &impl IsA<gtk::Widget>) -> gtk::Revealer {
    gtk::Revealer::builder()
        .child(child)
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(200)
        .build()
}

pub struct Page {
    pub column: gtk::Box,
    store: Rc<Store>,
    /// The main switch of the page. Without it there is nothing to set.
    on: Condition,
}

impl Page {
    pub fn new(store: &Rc<Store>, on: Condition) -> Self {
        let column = column(0);
        column.add_css_class("page");
        Self {
            column,
            store: store.clone(),
            on,
        }
    }

    /// The card with the main switch, or the first one of a page without.
    pub fn first(&self) -> Section {
        self.card(None, |_| true)
    }

    pub fn section(&self, title: &str) -> Section {
        self.card(Some(title), self.on)
    }

    fn card(&self, title: Option<&str>, shown: Condition) -> Section {
        let all = column(0);
        all.add_css_class("section");
        let heading = row_box(6);
        if let Some(title) = title {
            heading.append(&label(&tr!(title), "section-title"));
            all.append(&heading);
        }
        let card = column(0);
        card.add_css_class("card");
        card.set_overflow(gtk::Overflow::Hidden);
        all.append(&card);
        let revealer = revealer(&all);
        self.column.append(&revealer);
        self.store
            .follow(move |store| revealer.set_reveal_child(shown(&store.config())));
        Section {
            card,
            heading,
            store: self.store.clone(),
            on: self.on,
        }
    }
}

pub struct Section {
    card: gtk::Box,
    heading: gtk::Box,
    store: Rc<Store>,
    on: Condition,
}

/// One row, to which a condition or a button can be added.
pub struct Row {
    /// Title, then whatever belongs to it.
    line: gtk::Box,
    condition: Rc<Cell<Condition>>,
    store: Rc<Store>,
    apply: Rc<dyn Fn(&Store)>,
}

impl Row {
    /// It is gone while this is false. As in the original, it is not merely grey.
    pub fn only_if(self, condition: Condition) -> Self {
        self.condition.set(condition);
        (self.apply)(&self.store);
        self
    }

    pub fn info(self, key: &str) -> Self {
        // There can be an icon before the title.
        let mut title = self.line.first_child();
        while let Some(other) = title.as_ref().filter(|w| !w.has_css_class("title")) {
            title = other.next_sibling();
        }
        let after = title.or_else(|| self.line.first_child());
        self.line.insert_child_after(&info(key), after.as_ref());
        self
    }

    /// A button to hear it, if the sound is installed.
    pub fn sound(self, name: &str) -> Self {
        let Some(file) = crate::sound_file(name) else {
            return self;
        };
        let button = round_button("play-circle", &tr!("play-sound"));
        button.connect_clicked(move |_| {
            // It is kept by GTK until it has ended.
            let media = gtk::MediaFile::for_filename(&file);
            let guard = std::cell::RefCell::new(Some(media.clone()));
            media.connect_ended_notify(move |_| drop(guard.take()));
            media.play();
        });
        self.line
            .insert_child_after(&button, self.line.first_child().as_ref());
        self
    }
}

impl Row {
    /// A button to hear a file that depends on the settings, as loud as it will be, and to stop it.
    pub fn listen(self, file: fn(&Config) -> Option<PathBuf>) -> Self {
        let button = round_button("play-circle", &tr!("play-sound"));
        let playing: Rc<RefCell<Option<gtk::MediaFile>>> = Rc::default();
        let show = glib::clone!(
            #[weak]
            button,
            move |on: bool| {
                let (icon, text) = if on {
                    ("stop-circle", tr!("stop-sound"))
                } else {
                    ("play-circle", tr!("play-sound"))
                };
                button.set_child(Some(&Icon::new(icon, 14)));
                button.set_tooltip_text(Some(&text));
            }
        );
        let stop = glib::clone!(
            #[strong]
            playing,
            #[strong]
            show,
            move || {
                if let Some(media) = playing.take() {
                    media.pause();
                    show(false);
                }
            }
        );
        button.connect_clicked(glib::clone!(
            #[strong(rename_to = store)]
            self.store,
            #[strong]
            playing,
            #[strong]
            stop,
            move |_| {
                if playing.borrow().is_some() {
                    return stop();
                }
                let config = store.config();
                let Some(file) = file(&config) else { return };
                let media = gtk::MediaFile::for_filename(&file);
                media.set_volume(loudness(&config));
                media.connect_ended_notify(glib::clone!(
                    #[strong]
                    stop,
                    move |media| {
                        if media.is_ended() {
                            stop();
                        }
                    }
                ));
                media.play();
                playing.replace(Some(media));
                show(true);
            }
        ));
        // Not any longer when nobody can stop it.
        button.connect_unmap(glib::clone!(
            #[strong]
            stop,
            move |_| stop()
        ));
        let last = Cell::new(None);
        self.store.follow(glib::clone!(
            #[weak]
            button,
            move |store| {
                let config = store.config();
                let now = file(&config);
                button.set_visible(now.is_some());
                let before = last.replace(now.clone());
                if before != now {
                    stop();
                }
                last.set(now);
                if let Some(media) = &*playing.borrow() {
                    media.set_volume(loudness(&config));
                }
            }
        ));
        self.line
            .insert_child_after(&button, self.line.first_child().as_ref());
        self
    }
}

/// The island uses the same curve.
fn loudness(c: &Config) -> f64 {
    (c.azan_volume / 100.).powi(3)
}

fn round_button(icon: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(&Icon::new(icon, 14))
        .valign(gtk::Align::Center)
        .tooltip_text(name)
        .build();
    button.add_css_class("round");
    button
}

pub fn info(key: &str) -> gtk::MenuButton {
    let text = label(&tr!(key), "info-text");
    text.set_max_width_chars(34);
    let button = gtk::MenuButton::builder()
        .child(&Icon::new("info-circle", 14))
        .popover(&gtk::Popover::builder().child(&text).build())
        .valign(gtk::Align::Center)
        .tooltip_text(tr!("more-information"))
        .build();
    button.add_css_class("round");
    button
}

/// What a screen reader says for a control whose text is beside it.
pub fn name_it(control: &impl IsA<gtk::Accessible>, title: &str) {
    control.update_property(&[gtk::accessible::Property::Label(title)]);
}

impl Section {
    pub fn info(self, key: &str) -> Self {
        self.heading.append(&info(key));
        self
    }

    /// Any content, in a row of its own.
    pub fn add(&self, content: &impl IsA<gtk::Widget>, line: gtk::Box, on: Condition) -> Row {
        let all = column(0);
        if self.card.first_child().is_some() {
            all.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        all.append(content);
        let revealer = revealer(&all);
        self.card.append(&revealer);
        let condition: Rc<Cell<Condition>> = Rc::new(Cell::new(|_| true));
        let apply: Rc<dyn Fn(&Store)> = Rc::new(glib::clone!(
            #[strong]
            condition,
            move |store: &Store| {
                let config = store.config();
                revealer.set_reveal_child(on(&config) && condition.get()(&config));
            }
        ));
        self.store.follow(glib::clone!(
            #[strong]
            apply,
            move |store| apply(store)
        ));
        Row {
            line,
            condition,
            store: self.store.clone(),
            apply,
        }
    }

    /// Title, space, control.
    fn simple(&self, title: &str, control: &impl IsA<gtk::Widget>, on: Condition) -> Row {
        let line = row_box(6);
        line.add_css_class("row");
        line.append(&label(title, "title"));
        let space = row_box(0);
        space.set_hexpand(true);
        line.append(&space);
        line.append(control);
        self.add(&line, line.clone(), on)
    }

    /// Something that is so, and cannot be changed here.
    pub fn fact(&self, title: &str, state: &str) -> Row {
        self.simple(title, &label(state, "secondary"), self.on)
    }

    pub fn paragraph(&self, text: &str) -> Row {
        let line = row_box(0);
        line.add_css_class("row");
        let text = label(text, "secondary");
        // To copy a command out of it.
        text.set_selectable(true);
        text.set_can_focus(false);
        text.set_margin_top(6);
        text.set_margin_bottom(6);
        line.append(&text);
        self.add(&line, line.clone(), self.on)
    }

    fn toggle(&self, name: &'static str) -> gtk::Switch {
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        name_it(&switch, &title_of(name));
        switch.connect_active_notify(glib::clone!(
            #[strong(rename_to = store)]
            self.store,
            move |switch| store.set(name, switch.is_active().store())
        ));
        self.store.follow(glib::clone!(
            #[weak]
            switch,
            move |store| switch.set_active(store.value(name).as_bool() == Some(true))
        ));
        switch
    }

    pub fn switch(&self, name: &'static str) -> Row {
        self.simple(&title_of(name), &self.toggle(name), self.on)
    }

    /// A switch that is no setting of `config.toml`.
    pub fn other_switch(&self, name: &str, switch: &gtk::Switch) -> Row {
        switch.set_valign(gtk::Align::Center);
        name_it(switch, &title_of(name));
        self.simple(&title_of(name), switch, self.on)
    }

    /// The switch for the whole page or card, with an icon on a tile that is grey while it is off.
    pub fn main_switch(&self, icon: &str, name: &'static str) -> Row {
        let line = row_box(9);
        line.add_css_class("row");
        let tile = tile(icon, "main");
        line.append(&tile);
        line.append(&label(&title_of(name), "title"));
        let space = row_box(0);
        space.set_hexpand(true);
        line.append(&space);
        line.append(&self.toggle(name));
        self.store.follow(move |store| {
            if store.value(name).as_bool() == Some(true) {
                tile.remove_css_class("off");
            } else {
                tile.add_css_class("off");
            }
        });
        self.add(&line, line.clone(), |_| true)
    }

    /// A text, which counts when it is finished.
    pub fn text(&self, name: &'static str, example: &str) -> Row {
        self.simple(&title_of(name), &self.entry(name, example, 24), self.on)
    }

    /// Degrees, what is there, and a button for the map.
    pub fn place(&self, name: &'static str) -> Row {
        let city = label("", "secondary");
        city.set_wrap(false);
        city.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let control = row_box(6);
        control.append(&city);
        control.append(&self.entry(name, "30.04, 31.24", 15));
        control.append(&picker::button(&self.store, name));
        self.store.follow(move |store| {
            let place = store.value(name).as_str().and_then(|p| p.parse().ok());
            // There is no space for the country.
            let short = place.and_then(places::nearest).map(places::City::name);
            let text = place.map(picker::describe).unwrap_or_default();
            city.set_text(short.unwrap_or(&text));
            city.set_tooltip_text(Some(&*text).filter(|t| !t.is_empty()));
            city.set_visible(place.is_some());
        });
        self.simple(&title_of(name), &control, self.on)
    }

    fn entry(&self, name: &'static str, example: &str, width: i32) -> gtk::Entry {
        let entry = gtk::Entry::builder()
            .valign(gtk::Align::Center)
            .placeholder_text(example)
            .width_chars(width)
            .build();
        // Numbers, programs and paths, in every language.
        entry.set_direction(gtk::TextDirection::Ltr);
        // The text inside has a direction of its own, which decides the order of numbers.
        if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
            text.set_direction(gtk::TextDirection::Ltr);
        }
        name_it(&entry, &title_of(name));
        let save = glib::clone!(
            #[strong(rename_to = store)]
            self.store,
            move |entry: &gtk::Entry| {
                let text = entry.text().trim().to_owned();
                if store.value(name).as_str() != Some(&text) {
                    store.set(name, text.store());
                }
            }
        );
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(glib::clone!(
            #[weak]
            entry,
            #[strong]
            save,
            move |_| save(&entry)
        ));
        entry.add_controller(focus);
        entry.connect_activate(save);
        self.store.follow(glib::clone!(
            #[weak]
            entry,
            move |store| {
                let value = store.value(name);
                let text = value.as_str().unwrap_or_default();
                if entry.text() != text {
                    entry.set_text(text);
                }
            }
        ));
        entry
    }

    /// A file with a sound: its name, and a button to choose another one.
    pub fn file(&self, name: &'static str) -> Row {
        let button = gtk::Button::builder().valign(gtk::Align::Center).build();
        self.store.follow(glib::clone!(
            #[weak]
            button,
            move |store| {
                let value = store.value(name);
                let path = Path::new(value.as_str().unwrap_or_default());
                let text = path.file_name().map_or_else(
                    || tr!("choose-file"),
                    |name| name.to_string_lossy().into_owned(),
                );
                let text = gtk::Label::builder()
                    .label(text)
                    .ellipsize(gtk::pango::EllipsizeMode::Middle)
                    .max_width_chars(24)
                    .build();
                button.set_child(Some(&text));
                button.set_tooltip_text(path.to_str().filter(|p| !p.is_empty()));
            }
        ));
        button.connect_clicked(glib::clone!(
            #[strong(rename_to = store)]
            self.store,
            move |button| {
                let filter = gtk::FileFilter::new();
                filter.add_mime_type("audio/*");
                filter.set_name(Some(&tr!("sound-files")));
                let dialog = gtk::FileDialog::builder()
                    .title(title_of(name))
                    .default_filter(&filter)
                    .build();
                let window = button.root().and_downcast::<gtk::Window>();
                let store = store.clone();
                dialog.open(
                    window.as_ref(),
                    gtk::gio::Cancellable::NONE,
                    move |chosen| {
                        // An error is only that nothing was chosen.
                        if let Some(path) = chosen.ok().and_then(|file| file.path())
                            && let Some(path) = path.to_str()
                        {
                            store.set(name, path.to_owned().store());
                        }
                    },
                );
            }
        ));
        self.simple(&title_of(name), &button, self.on)
    }

    /// A number with its unit, which can be typed, above a slider with steps.
    pub fn number(&self, name: &'static str, unit: &str) -> Row {
        let setting = Setting::named(name).expect("a setting");
        let (min, max, step) = setting.range.expect("a number");
        let title = title_of(name);

        let entry = gtk::Text::builder()
            .xalign(1.)
            .input_purpose(gtk::InputPurpose::Number)
            .build();
        entry.set_propagate_text_width(true);
        name_it(&entry, &title);
        let pill = row_box(3);
        pill.add_css_class("pill");
        pill.set_valign(gtk::Align::Center);
        pill.append(&entry);
        pill.append(&label(&tr!(unit), "unit"));

        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
        scale.set_draw_value(false);
        name_it(&scale, &title);
        let steps = ((max - min) / step).round() as i32;
        for mark in 0..=steps {
            let at = min + step * f64::from(mark);
            scale.add_mark(at, gtk::PositionType::Bottom, None);
        }

        let snap = move |number: f64| {
            let steps = ((number - min) / step).round();
            (min + steps * step).clamp(min, max)
        };
        scale.connect_change_value(glib::clone!(
            #[strong(rename_to = store)]
            self.store,
            move |_, _, number| {
                store.set(name, snap(number).store());
                // The slider itself follows the setting.
                glib::Propagation::Stop
            }
        ));
        let typed = glib::clone!(
            #[strong(rename_to = store)]
            self.store,
            move |entry: &gtk::Text| {
                let number = entry.text().trim().replace(['٫', ','], ".").parse::<f64>();
                if let Ok(number) = number.map(|n| n.clamp(min, max)) {
                    store.set(name, number.store());
                }
                entry.set_text(&store.value(name).to_string());
            }
        );
        entry.connect_activate(typed.clone());
        entry.connect_has_focus_notify(move |entry| {
            if !entry.has_focus() {
                typed(entry);
            }
        });
        self.store.follow(glib::clone!(
            #[weak]
            scale,
            #[weak]
            entry,
            move |store| {
                let value = store.value(name);
                scale.set_value(f64::load(&value).unwrap_or(min));
                entry.set_text(&value.to_string());
            }
        ));

        let line = row_box(6);
        line.append(&label(&title, "title"));
        let space = row_box(0);
        space.set_hexpand(true);
        line.append(&space);
        line.append(&pill);
        let all = column(0);
        all.add_css_class("row");
        all.add_css_class("number");
        all.append(&line);
        all.append(&scale);
        self.add(&all, line, self.on)
    }

    /// Cells with a picture and a name, one of which is chosen.
    pub fn picker(&self, name: &'static str, height: i32, cells: &[Choice]) -> Row {
        let all = row_box(4);
        all.add_css_class("picker");
        all.set_homogeneous(true);
        let mut first: Option<gtk::ToggleButton> = None;
        for (value, text, picture) in cells {
            let content = column(0);
            let picture = picture();
            picture.set_vexpand(true);
            picture.set_hexpand(true);
            content.append(&picture);
            let text = gtk::Label::new(Some(&tr!(*text)));
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            content.append(&text);
            let button = gtk::ToggleButton::builder()
                .child(&content)
                .height_request(height)
                .build();
            button.set_group(first.as_ref());
            first.get_or_insert_with(|| button.clone());
            let value = *value;
            button.connect_toggled(glib::clone!(
                #[strong(rename_to = store)]
                self.store,
                move |button| {
                    if button.is_active() {
                        store.set(name, value.into());
                    }
                }
            ));
            self.store.follow(glib::clone!(
                #[weak]
                button,
                move |store| {
                    if store.value(name).as_str() == Some(value) {
                        button.set_active(true);
                    }
                }
            ));
            all.append(&button);
        }
        // The pictures fill their cells, but the cells do not fill a large window.
        all.set_vexpand(false);
        self.add(&all, row_box(0), self.on)
    }

    /// A list that opens. `now` is the place of the current entry, `chosen` gets the new one.
    pub fn menu(
        &self,
        name: &str,
        entries: &[String],
        now: impl Fn(&Store) -> Option<usize> + 'static,
        chosen: impl Fn(&Store, usize) + 'static,
    ) -> Row {
        let texts: Vec<_> = entries.iter().map(String::as_str).collect();
        let menu = gtk::DropDown::from_strings(&texts);
        menu.set_valign(gtk::Align::Center);
        name_it(&menu, &title_of(name));
        // Before the setting is shown, as the list starts with its first entry.
        self.store.follow(glib::clone!(
            #[weak]
            menu,
            move |store| {
                let place = now(store).map_or(gtk::INVALID_LIST_POSITION, |n| n as u32);
                if menu.selected() != place {
                    menu.set_selected(place);
                }
            }
        ));
        menu.connect_selected_notify(glib::clone!(
            #[strong(rename_to = store)]
            self.store,
            move |menu| {
                if menu.selected() != gtk::INVALID_LIST_POSITION {
                    chosen(&store, menu.selected() as usize);
                }
            }
        ));
        self.simple(&title_of(name), &menu, self.on)
    }
}

/// Value, key of its name, and what draws its picture.
pub type Choice<'a> = (&'static str, &'a str, &'a dyn Fn() -> gtk::Widget);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::SETTINGS, i18n};

    fn find<T: IsA<gtk::Widget>>(from: &gtk::Widget, found: &mut Vec<T>) {
        if let Some(widget) = from.downcast_ref::<T>() {
            found.push(widget.clone());
        }
        let mut child = from.first_child();
        while let Some(widget) = child {
            find(&widget, found);
            child = widget.next_sibling();
        }
    }

    fn all<T: IsA<gtk::Widget>>(page: &Page) -> Vec<T> {
        let mut found = Vec::new();
        find(page.column.upcast_ref(), &mut found);
        found
    }

    #[test]
    #[ignore = "needs a display: cargo test -- --ignored"]
    fn controls_change_the_file_and_nothing_else() {
        gtk::init().unwrap();
        let folder = std::env::temp_dir().join(format!("linux-island-rows-{}", std::process::id()));
        let file = folder.join("config.toml");
        let store = Store::open(file.clone()).unwrap();
        for page in crate::pages::all() {
            (page.build)(&store);
        }
        assert!(!file.exists(), "a page changed a setting by being built");

        let page = Page::new(&store, |c| c.enable_battery);
        let card = page.first();
        card.main_switch("bolt", "enable_battery");
        card.number("battery_duration", "unit-seconds");
        let none: &dyn Fn() -> gtk::Widget = &|| row_box(0).upcast();
        let cells = [
            ("smooth", "choice-smooth", none),
            ("fast", "choice-fast", none),
        ];
        card.picker("volume_speed", 68, &cells);

        let scale = &all::<gtk::Scale>(&page)[0];
        scale.emit_by_name::<bool>("change-value", &[&gtk::ScrollType::Jump, &3.3]);
        assert_eq!(scale.value(), 3.5, "it goes in steps");
        let entry = &all::<gtk::Text>(&page)[0];
        assert_eq!(entry.text(), "3.5");
        entry.set_text("99");
        entry.emit_activate();
        assert_eq!(entry.text(), "6", "the largest");
        all::<gtk::ToggleButton>(&page)[0].set_active(true);
        all::<gtk::Switch>(&page)[0].set_active(false);
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            "battery_duration = 6\nvolume_speed = \"smooth\"\nenable_battery = false\n"
        );
        let shown: Vec<_> = all::<gtk::Revealer>(&page)
            .iter()
            .map(|r| r.reveals_child())
            .collect();
        assert_eq!(
            shown,
            [true, true, false, false],
            "card, main switch, the rest"
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn every_setting_has_a_name_or_no_row() {
        i18n::start(&i18n::LANGUAGES[0]);
        // Choices with pictures, and what the island or a later version needs.
        let without = [
            "brightness_progress_style",
            "brightness_speed",
            "calendar_display_modes",
            "control_choice",
            "display_name",
            "app_events_off",
            "apps_off",
            "apps_only_in_front",
            "excluded_browsers",
            "excluded_calendars",
            "qbittorrent_key_file",
            "lock_screen_widget_order",
            "now_playing_style",
            "progress_style",
            "show_remaining_time",
            "volume_output_device",
            "volume_progress_style",
            "volume_speed",
            "weather_style",
        ];
        for setting in SETTINGS {
            let key = format!("set-{}", setting.name.replace('_', "-"));
            let named = tr!(&key) != key;
            assert_ne!(named, without.contains(&setting.name), "{key}");
        }
    }
}
