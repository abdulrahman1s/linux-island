//! How the programs of this package look: direction, colours and font.

use crate::i18n;
use anyhow::{Context, Result};
use gtk::{glib, prelude::*};

/// `more` is the style of one program, after that of all.
pub fn start(dark: Option<bool>, more: &[&str]) {
    if i18n::language().right_to_left {
        gtk::Widget::set_default_direction(gtk::TextDirection::Rtl);
    } else {
        gtk::Widget::set_default_direction(gtk::TextDirection::Ltr);
    }
    let display = gtk::gdk::Display::default().expect("GTK has started");
    let css = gtk::CssProvider::new();
    css.connect_parsing_error(|_, section, error| eprintln!("{section}: {error}"));
    css.load_from_string(&[&[include_str!("style.css")], more].concat().join("\n"));
    let settings = gtk::Settings::default().expect("there is a display");
    if let Some(dark) = dark {
        settings.set_gtk_interface_color_scheme(if dark {
            gtk::InterfaceColorScheme::Dark
        } else {
            gtk::InterfaceColorScheme::Light
        });
    }
    // The style asks for dark, GTK's own theme too; a provider has to be told.
    let follow = glib::clone!(
        #[strong]
        css,
        move |settings: &gtk::Settings| {
            css.set_prefers_color_scheme(settings.gtk_interface_color_scheme());
        }
    );
    follow(&settings);
    settings.connect_gtk_interface_color_scheme_notify(follow);
    gtk::style_context_add_provider_for_display(
        &display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// The font of the island, which is part of the program: it does not have to be installed.
pub fn add_font(window: &gtk::ApplicationWindow) -> Result<()> {
    use std::{io::Write, os::fd::AsRawFd};
    const FONT: &[u8] = include_bytes!("../../assets/fonts/InterVariable.ttf");
    let memory = rustix::fs::memfd_create("font", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = std::fs::File::from(memory);
    file.write_all(FONT)?;
    let fonts = window.pango_context().font_map();
    fonts
        .context("no fonts")?
        .add_font_file(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    // The path has to stay good as long as the program runs.
    std::mem::forget(file);
    Ok(())
}
