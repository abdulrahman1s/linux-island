//! What is on each page.

use crate::{
    apps, autostart,
    config::{AzanVoice, Notifications, Setting, ShowOn, Stored, WeatherProvider},
    preview::*,
    rows::{Page, Row, Section, column, label, row_box, tile},
    setup,
    store::Store,
    tr,
};
use gtk::{gio, glib, prelude::*};
use std::{path::PathBuf, rc::Rc};

/// Name, icon, colour of its tile, and what builds it.
pub struct Entry {
    pub name: &'static str,
    pub icon: &'static str,
    pub color: &'static str,
    pub build: fn(&Rc<Store>) -> gtk::Box,
}

pub const PAGES: &[(Option<&str>, &[Entry])] = &[
    (None, &[entry("general", "general", "stone", general)]),
    (
        Some("group-notifications"),
        &[
            entry("battery", "bolt", "coral", battery),
            entry("connectivity", "headphones", "emerald", connectivity),
            entry("focus", "moon", "indigo", focus),
            entry("display", "sun", "purple", display),
            entry("sound", "speaker", "fuchsia", sound),
            entry("apps", "bell", "rose", notifications),
            entry("compositor", "columns", "amber", compositor),
            entry("copies", "copy", "teal", copies),
            entry("privacy", "eye", "stone", privacy),
        ],
    ),
    (
        Some("group-activities"),
        &[
            entry("now-playing", "note", "rose", now_playing),
            entry("calendar", "day", "paper", calendar),
            entry("prayer", "mosque", "emerald", prayer),
            entry("airdrop", "airdrop", "indigo", airdrop),
            entry("lock-screen", "lock", "ink", lock_screen),
        ],
    ),
    (
        Some("group-apps"),
        &[entry("third-party", "apps", "indigo", third_party)],
    ),
    (Some("group-app"), &[entry("about", "info", "teal", about)]),
];

const fn entry(
    name: &'static str,
    icon: &'static str,
    color: &'static str,
    build: fn(&Rc<Store>) -> gtk::Box,
) -> Entry {
    Entry {
        name,
        icon,
        color,
        build,
    }
}

pub fn all() -> impl Iterator<Item = &'static Entry> {
    PAGES.iter().flat_map(|(_, pages)| pages.iter())
}

fn general(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |_| true);
    let card = page.first();
    login(&card);
    card.switch("hide_while_in_fullscreen");
    card.switch("hide_while_in_mission_control")
        .info("info-hide-while-in-mission-control");
    card.switch("hide_while_gaming")
        .info("info-hide-while-gaming");
    card.switch("force_simulated_notch");
    displays(&card);

    let card = page.section("section-idle-activity");
    card.main_switch("clock", "most_recent_activity");
    let cells: [(_, _, &dyn Fn() -> gtk::Widget); 4] = [
        ("none", "choice-none", &icon("none")),
        ("now_playing", "choice-now-playing", &player_tile),
        ("calendar", "choice-calendar", &calendar_tile),
        ("duo", "choice-duo", &both_tiles),
    ];
    card.picker("idle_activity", 80, &cells)
        .only_if(|c| !c.most_recent_activity);
    card.switch("force_enable_activity");

    let card = page.section("section-behaviour");
    card.switch("translucent_settings_window")
        .info("info-translucent-settings-window");
    card.switch("expand_notch_on_hover")
        .info("info-expand-notch-on-hover");
    card.number("hover_duration", "unit-seconds")
        .only_if(|c| c.expand_notch_on_hover);

    let card = page.section("section-gestures");
    card.switch("natural_movement")
        .info("info-natural-movement");
    card.switch("swipe_to_toggle");
    card.switch("swipe_to_cycle_activity")
        .info("info-swipe-to-cycle-activity");
    card.switch("swipe_to_dismiss")
        .info("info-swipe-to-dismiss");
    card.switch("swipe_to_skip")
        .only_if(|c| c.enable_now_playing);

    let card = page.section("section-tuning");
    card.number("notch_adjusted_width", "unit-pixels");
    card.number("notch_adjusted_height", "unit-pixels");
    card.number("bar_height", "unit-pixels")
        .info("info-bar-height");
    page.column
}

/// Not in `config.toml`: the session looks for a file, and that is what the switch shows.
fn login(card: &Section) {
    let switch = gtk::Switch::new();
    switch.set_active(autostart::enabled());
    let by_service = autostart::by_service();
    switch.set_sensitive(!by_service);
    switch.connect_state_set(|switch, on| {
        if let Err(error) = autostart::set(on) {
            eprintln!("{error:#}");
            switch.set_active(!on);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    let row = card.other_switch("launch_at_login", &switch);
    if by_service {
        row.info("info-launch-at-login");
    }
}

/// The display of the window's own list, by connector.
fn displays(card: &Section) {
    let mut entries = vec![
        (tr!("display-main"), ShowOn::Main, String::new()),
        (tr!("display-built-in"), ShowOn::BuiltIn, String::new()),
        (tr!("display-all"), ShowOn::All, String::new()),
    ];
    let monitors = gtk::gdk::Display::default().map(|d| d.monitors());
    for monitor in monitors.iter().flat_map(|m| m.iter::<gtk::gdk::Monitor>()) {
        let Ok(monitor) = monitor else { continue };
        let Some(name) = monitor.connector() else {
            continue;
        };
        let text = match monitor.model() {
            Some(model) if !model.is_empty() => format!("{model} ({name})"),
            _ => name.to_string(),
        };
        entries.push((text, ShowOn::Specific, name.to_string()));
    }
    let texts: Vec<_> = entries.iter().map(|e| e.0.clone()).collect();
    let entries = Rc::new(entries);
    let known = entries.clone();
    card.menu(
        "show_on_display",
        &texts,
        // None of them while the chosen display is not connected.
        move |store| {
            let config = store.config();
            known.iter().position(|(_, kind, name)| {
                *kind == config.show_on_display
                    && (*kind != ShowOn::Specific || *name == config.display_name)
            })
        },
        move |store, place| {
            let (_, kind, name) = &entries[place];
            // The name first: with the old one it would be on the wrong display for a moment.
            if *kind == ShowOn::Specific {
                store.set("display_name", name.store());
            }
            store.set("show_on_display", kind.store());
        },
    )
    .info("info-show-on-display");
}

fn battery(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_battery);
    let card = page.first();
    card.main_switch("bolt", "enable_battery");
    card.number("battery_duration", "unit-seconds");
    card.switch("notify_on_unplug");
    card.switch("notify_on_low_power_mode");
    card.switch("save_in_low_power_mode")
        .info("info-save-in-low-power-mode");
    card.switch("warn_on_low_battery");
    card.number("low_battery_threshold", "unit-percent")
        .only_if(|c| c.warn_on_low_battery);
    card.switch("play_sound_on_low_battery")
        .sound("low-battery")
        .only_if(|c| c.warn_on_low_battery);
    card.switch("hide_battery_label");
    card.switch("hide_battery_percentage");
    page.column
}

fn connectivity(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_connectivity);
    let card = page.first();
    card.main_switch("headphones", "enable_connectivity");
    card.number("connectivity_duration", "unit-seconds");
    card.switch("warn_on_low_connect_battery");
    card.number("low_connect_battery_threshold", "unit-percent")
        .only_if(|c| c.warn_on_low_connect_battery);
    card.switch("play_sound_on_low_connect_battery")
        .sound("low-battery")
        .only_if(|c| c.warn_on_low_connect_battery);
    page.column
}

fn focus(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_focus);
    let card = page.first();
    card.main_switch("moon", "enable_focus");
    card.number("focus_duration", "unit-seconds");
    card.switch("replace_waveform_during_focus");
    card.switch("hide_label");
    let card = page.section("section-allowed-notifications");
    card.main_switch("bolt", "allow_battery_when_focused");
    card.main_switch("headphones", "allow_connectivity_when_focused");
    card.main_switch("sun", "allow_brightness_when_focused");
    card.main_switch("speaker", "allow_volume_when_focused");
    page.column
}

fn style_and_speed(card: &Section, style: &'static str, colored: (&str, &'static str)) {
    let cells: [(_, _, &dyn Fn() -> gtk::Widget); 3] = [
        ("white", "choice-white", &hud_bar("white")),
        ("accent", "choice-accent", &hud_bar("accent")),
        ("stylized", colored.0, &hud_bar(colored.1)),
    ];
    card.picker(style, 68, &cells);
}

fn speed(card: &Section, name: &'static str) {
    let cells: [(_, _, &dyn Fn() -> gtk::Widget); 3] = [
        ("smooth", "choice-smooth", &icon("smooth")),
        ("fast", "choice-fast", &icon("fast")),
        ("instant", "choice-instant", &icon("bolt")),
    ];
    card.picker(name, 68, &cells);
}

fn display(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_brightness);
    let card = page.first();
    card.main_switch("sun", "enable_brightness");
    card.number("brightness_duration", "unit-seconds");
    style_and_speed(&card, "brightness_progress_style", ("choice-glow", "glow"));
    card.switch("show_brightness_percentage");
    card.switch("hide_brightness_label");
    speed(&card, "brightness_speed");
    page.column
}

fn sound(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_volume);
    let card = page.first();
    card.main_switch("speaker", "enable_volume");
    card.number("volume_duration", "unit-seconds");
    style_and_speed(&card, "volume_progress_style", ("choice-level", "level"));
    card.switch("show_volume_percentage");
    card.switch("hide_volume_label");
    speed(&card, "volume_speed");
    let cells: [(_, _, &dyn Fn() -> gtk::Widget); 2] = [
        ("symbol", "choice-symbol", &icon("speaker")),
        (
            "device",
            "choice-device",
            &icons(&["headphones", "earbuds", "monitor"]),
        ),
    ];
    card.picker("volume_output_device", 76, &cells);
    page.column
}

fn now_playing(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_now_playing);
    let card = page.first();
    card.main_switch("note", "enable_now_playing");
    card.number("idle_duration", "unit-seconds");
    let cells: [(_, _, &dyn Fn() -> gtk::Widget); 3] = [
        ("mono", "choice-mono", &progress_bar("plain")),
        ("color", "choice-color", &progress_bar("colored")),
        ("gradient", "choice-gradient", &progress_bar("gradient")),
    ];
    card.picker("progress_style", 68, &cells);
    card.switch("use_live_waveform")
        .info("info-use-live-waveform");
    card.switch("disable_waveform");
    card.switch("disable_album_art_flip");
    card.switch("hide_while_source_is_active");
    card.switch("hide_song_title_extras");
    let cells: [(_, _, &dyn Fn() -> gtk::Widget); 4] = [
        ("like", "choice-like", &icons(&["heart", "star"])),
        ("shuffle", "choice-shuffle", &icon("shuffle")),
        ("repeat", "choice-repeat", &icon("repeat")),
        ("copy_link", "choice-copy-link", &icon("link")),
    ];
    card.picker("control_choice", 68, &cells);

    let card = page.section("section-source");
    card.main_switch("general", "automatic_music_app");
    players(&card, store);

    let card = page.section("section-quick-peek");
    card.main_switch("peek", "enable_quick_peek");
    card.switch("when_song_changes")
        .only_if(|c| c.enable_quick_peek);
    card.number("peek_duration", "unit-seconds")
        .only_if(|c| c.enable_quick_peek && c.when_song_changes);
    page.column
}

/// The players that run now, and the one of the file.
fn players(card: &Section, store: &Rc<Store>) {
    const PREFIX: &str = "org.mpris.MediaPlayer2.";
    let mut names = vec!["system".to_owned(), "spotify".to_owned()];
    let mut more = |name: String| {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    };
    more(store.config().music_app);
    for name in bus_names().unwrap_or_default() {
        // `firefox.instance_1_9` is another one after each start.
        if let Some(name) = name.strip_prefix(PREFIX) {
            more(name.split('.').next().unwrap_or(name).to_owned());
        }
    }
    let texts: Vec<_> = names
        .iter()
        .map(|name| match name.as_str() {
            "system" => tr!("player-system"),
            name => name[..1].to_uppercase() + &name[1..],
        })
        .collect();
    let known = names.clone();
    card.menu(
        "music_app",
        &texts,
        move |store| known.iter().position(|n| *n == store.config().music_app),
        move |store, place| store.set("music_app", names[place].store()),
    )
    .only_if(|c| !c.automatic_music_app);
}

fn bus_names() -> Result<Vec<String>, glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let answer = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
        None,
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    )?;
    Ok(answer.child_value(0).get().unwrap_or_default())
}

fn calendar(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_calendar);
    let card = page.first();
    card.main_switch("calendar", "enable_calendar");
    card.number("time_before_event", "unit-minutes");
    card.switch("play_sound_on_calendar_event").sound("event");
    card.switch("play_hourly_chime").sound("chime");
    card.switch("use_calendar_color");
    card.switch("disable_activity_during_events");
    card.switch("show_weather_on_empty_day");
    card.switch("use_event_indicators");
    card.switch("always_show_month_view");

    let card = page
        .section("section-time-to-leave")
        .info("info-time-to-leave");
    card.main_switch("walk", "notify_when_time_to_leave");
    card.number("time_to_leave_buffer", "unit-minutes")
        .only_if(|c| c.notify_when_time_to_leave);
    card.number("time_to_leave_duration", "unit-seconds")
        .only_if(|c| c.notify_when_time_to_leave);
    card.switch("play_sound_on_time_to_leave")
        .sound("time-to-leave")
        .only_if(|c| c.notify_when_time_to_leave);

    let card = page.section("section-weather").info("info-weather");
    card.text("weather_place", "30.04, 31.24");
    words(&card, "weather_provider", "choice").info("info-weather-provider");
    card.text("google_weather_key_file", "/run/secrets/google-weather")
        .info("info-google-weather-key-file")
        .only_if(|c| c.weather_provider == WeatherProvider::Google);

    let card = page.section("section-quick-peek");
    card.main_switch("peek", "enable_calendar_quick_peek");
    card.switch("before_event_starts")
        .only_if(|c| c.enable_calendar_quick_peek);
    card.switch("when_event_is_starting")
        .only_if(|c| c.enable_calendar_quick_peek);
    card.number("calendar_peek_duration", "unit-seconds")
        .only_if(|c| {
            c.enable_calendar_quick_peek && (c.before_event_starts || c.when_event_is_starting)
        });
    card.switch("use_colored_calendar_indicator")
        .only_if(|c| c.enable_calendar_quick_peek);
    page.column
}

/// A list of all that a setting can be.
fn words(card: &Section, name: &'static str, prefix: &str) -> Row {
    let choices = Setting::named(name).map_or(&[][..], |s| s.choices);
    let text = |choice: &&str| tr!(format!("{prefix}-{}", choice.replace('_', "-")).as_str());
    let texts: Vec<_> = choices.iter().map(text).collect();
    card.menu(
        name,
        &texts,
        move |store| {
            let now = store.value(name);
            choices.iter().position(|c| now.as_str() == Some(c))
        },
        move |store, place| store.set(name, choices[place].into()),
    )
}

fn notifications(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |_| true);
    let card = page.first();
    words(&card, "notifications", "choice-notifications").info("info-notifications");
    card.number("notification_duration", "unit-seconds")
        .only_if(|c| c.notifications != Notifications::Off);
    card.switch("allow_notifications_when_focused")
        .only_if(|c| c.notifications != Notifications::Off);
    card.switch("allow_notifications_when_gaming")
        .info("info-allow-notifications-when-gaming");
    page.column
}

fn compositor(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |_| true);
    let card = page.first();
    card.main_switch("columns", "enable_workspace");
    card.main_switch("keyboard", "enable_keyboard_layout");
    card.number("compositor_duration", "unit-seconds")
        .only_if(|c| c.enable_workspace || c.enable_keyboard_layout);

    let card = page.section("section-screenshots").info("info-screenshots");
    card.main_switch("screenshot", "enable_screenshot");
    card.number("screenshot_duration", "unit-seconds")
        .only_if(|c| c.enable_screenshot);
    card.text("screenshot_editor", "satty --filename")
        .info("info-screenshot-editor")
        .only_if(|c| c.enable_screenshot);
    page.column
}

fn copies(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_copy);
    let card = page.first();
    card.main_switch("copy", "enable_copy");
    card.number("copy_duration", "unit-seconds");
    page.column
}

fn airdrop(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_airdrop);
    let card = page.first();
    card.main_switch("airdrop", "enable_airdrop")
        .info("info-airdrop");
    card.switch("airdrop_hint").info("info-airdrop-hint");
    card.switch("airdrop_nearby").info("info-airdrop-nearby");
    card.switch("airdrop_always").info("info-airdrop-always");
    card.switch("copy_airdrop").info("info-copy-airdrop");

    let card = page.section("section-airdrop-needs");
    for (key, there) in [
        ("airdrop-needs-omdrop", setup::has_omdrop()),
        ("airdrop-needs-interface", setup::has_interface()),
        ("airdrop-needs-receiver", setup::has_receiver()),
    ] {
        let state = if there {
            "state-found"
        } else {
            "state-missing"
        };
        card.fact(&tr!(key), &tr!(state));
    }

    let card = page.section("section-airdrop-setup");
    for key in [
        "airdrop-setup-card",
        "airdrop-setup-omdrop",
        "airdrop-setup-nixos",
        "airdrop-setup-firewall",
        "airdrop-setup-phone",
        "airdrop-setup-receive",
    ] {
        card.paragraph(&tr!(key));
    }
    let links = column(6);
    links.add_css_class("links");
    let button = gtk::Button::with_label(&tr!("airdrop-website"));
    button.connect_clicked(|button| open(button, setup::WEBSITE));
    links.append(&button);
    page.column.append(&links);
    page.column
}

/// With the program of the user for it.
fn open(button: &gtk::Button, uri: &str) {
    let window = button.root().and_downcast::<gtk::Window>();
    gtk::UriLauncher::new(uri).launch(window.as_ref(), gio::Cancellable::NONE, |result| {
        if let Err(error) = result {
            eprintln!("{error}");
        }
    });
}

fn privacy(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |_| true);
    let card = page.first();
    card.main_switch("microphone", "show_microphone_use");
    card.main_switch("camera", "show_camera_use");
    card.main_switch("monitor", "show_screen_recording");
    page.column
}

fn third_party(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |_| true);
    page.column.append(&apps::list(store));
    page.column
}

/// The file of a call to prayer, if it can be heard here.
fn azan(voice: AzanVoice, own: &str) -> Option<PathBuf> {
    match voice {
        AzanVoice::None => None,
        AzanVoice::File => Some(own.trim().into()).filter(|file: &PathBuf| file.is_file()),
        _ => crate::sound_file(voice.file_name().trim_end_matches(".ogg")),
    }
}

fn prayer(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_prayer_times);
    let card = page.first();
    card.main_switch("mosque", "enable_prayer_times");
    card.number("time_before_prayer", "unit-minutes");
    card.switch("play_sound_on_prayer")
        .sound("event")
        .only_if(|c| !c.enable_azan);

    let card = page.section("section-azan").info("info-azan");
    card.main_switch("speaker", "enable_azan");
    words(&card, "azan_voice", "azan")
        .listen(|c| azan(c.azan_voice, &c.azan_file))
        .only_if(|c| c.enable_azan);
    card.file("azan_file")
        .only_if(|c| c.enable_azan && c.azan_voice == AzanVoice::File);
    words(&card, "fajr_azan_voice", "azan")
        .info("info-fajr-azan-voice")
        .listen(|c| azan(c.fajr_azan_voice, &c.fajr_azan_file))
        .only_if(|c| c.enable_azan);
    card.file("fajr_azan_file")
        .only_if(|c| c.enable_azan && c.fajr_azan_voice == AzanVoice::File);
    card.number("azan_volume", "unit-percent")
        .info("info-azan-volume")
        .only_if(|c| c.enable_azan);
    card.switch("pause_media_on_azan")
        .info("info-pause-media-on-azan")
        .only_if(|c| c.enable_azan);
    card.switch("resume_media_after_azan")
        .only_if(|c| c.enable_azan && c.pause_media_on_azan);
    card.switch("allow_azan_when_focused")
        .only_if(|c| c.enable_azan);
    for prayer in [
        "azan_at_fajr",
        "azan_at_dhuhr",
        "azan_at_asr",
        "azan_at_maghrib",
        "azan_at_isha",
    ] {
        card.switch(prayer).only_if(|c| c.enable_azan);
    }

    let card = page.section("section-prayer-times");
    card.text("prayer_place", "30.04, 31.24")
        .info("info-prayer-place");
    words(&card, "prayer_method", "method").info("info-prayer-method");
    words(&card, "prayer_asr", "choice-asr").info("info-prayer-asr");
    page.column
}

fn lock_screen(store: &Rc<Store>) -> gtk::Box {
    let page = Page::new(store, |c| c.enable_lock_screen);
    let card = page.first();
    card.main_switch("lock", "enable_lock_screen");
    card.number("keep_awake", "unit-minutes");
    card.switch("play_sound_on_lock").sound("lock");
    card.switch("play_sound_on_unlock").sound("unlock");

    let card = page.section("section-widgets").info("info-widgets");
    card.main_switch("bolt", "allow_battery_widget_when_locked");
    card.main_switch("headphones", "allow_connectivity_widget_when_locked");
    card.main_switch("moon", "allow_focus_widget_when_locked");
    card.main_switch("calendar", "allow_calendar_widget_when_locked");
    card.main_switch("cloud-sun", "allow_weather_widget_when_locked");
    let cells: [(_, _, &dyn Fn() -> gtk::Widget); 3] = [
        ("conditions", "choice-conditions", &icon("cloud-sun")),
        ("sun", "choice-sun", &icon("sunrise")),
        ("precipitation", "choice-precipitation", &icon("drop")),
    ];
    card.picker("weather_style", 68, &cells)
        .only_if(|c| c.allow_weather_widget_when_locked);

    let card = page.section("page-now-playing");
    card.main_switch("note", "allow_now_playing_widget_when_locked");
    let cells: [(_, _, &dyn Fn() -> gtk::Widget); 3] = [
        ("glass", "choice-glass", &lock_card("glass")),
        ("clear", "choice-clear", &lock_card("clear")),
        ("frosted", "choice-frosted", &lock_card("frosted")),
    ];
    card.picker("now_playing_style", 76, &cells)
        .only_if(|c| c.allow_now_playing_widget_when_locked);
    card.number("hide_idle_duration", "unit-minutes")
        .only_if(|c| c.allow_now_playing_widget_when_locked);
    card.switch("show_volume_control")
        .only_if(|c| c.allow_now_playing_widget_when_locked);
    card.number("now_playing_widget_offset", "unit-pixels")
        .only_if(|c| c.allow_now_playing_widget_when_locked);

    let card = page.section("section-allowed-notifications");
    card.main_switch("bolt", "allow_battery_when_locked");
    card.main_switch("headphones", "allow_connectivity_when_locked");
    card.main_switch("moon", "allow_focus_when_locked");
    card.main_switch("sun", "allow_brightness_when_locked");
    card.main_switch("speaker", "allow_volume_when_locked");
    page.column
}

fn about(store: &Rc<Store>) -> gtk::Box {
    const WEBSITE: &str = env!("CARGO_PKG_REPOSITORY");
    let page = Page::new(store, |_| true);
    let card = page.first();
    let all = column(8);
    all.add_css_class("about");
    let head = row_box(12);
    head.append(&tile("wave", "app"));
    let names = column(1);
    names.set_valign(gtk::Align::Center);
    names.append(&label(&tr!("group-app"), "about-name"));
    let version = env!("CARGO_PKG_VERSION");
    names.append(&label(
        &tr!("about-version", version = version),
        "secondary",
    ));
    head.append(&names);
    all.append(&head);
    all.append(&label(&tr!("about-text"), "secondary"));
    card.add(&all, row_box(0), |_| true);

    let links = column(6);
    links.add_css_class("links");
    let open = |uri: String| move |button: &gtk::Button| open(button, &uri);
    let button = |key: &str| {
        let button = gtk::Button::with_label(&tr!(key));
        links.append(&button);
        button
    };
    button("about-introduction").connect_clicked(|button| {
        let window = button.root().and_downcast::<gtk::Window>();
        if let Some(app) = window.and_then(|w| w.application()) {
            crate::intro::start(&app);
        }
    });
    let file = gio::File::for_path(store.path());
    button("about-file").connect_clicked(open(file.uri().into()));
    button("about-website").connect_clicked(open(WEBSITE.into()));
    button("about-issue").connect_clicked(open(format!("{WEBSITE}/issues/new")));
    page.column.append(&links);
    page.column
}
