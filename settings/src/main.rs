//! The settings app of linux-island. It writes `config.toml`, which the island follows. It is a
//! program of its own so that the island does not load GTK.

mod apps;
mod autostart;
// The island needs parts that this program does not, and the other way around.
#[allow(dead_code)]
#[path = "../../src/config.rs"]
mod config;
mod fade;
#[allow(dead_code)]
#[path = "../../src/i18n.rs"]
mod i18n;
mod icon;
mod intro;
mod pages;
mod preview;
mod rows;
mod setup;
mod store;
mod window;

use anyhow::{Context, Result, bail};
use gtk::{gio, glib, prelude::*};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const ID: &str = "io.github.abdulrahman1s.LinuxIslandSettings";

#[derive(Clone)]
struct Options {
    page: String,
    introduction: bool,
    dark: Option<bool>,
    screenshot: Option<PathBuf>,
    size: (i32, i32),
}

fn options() -> Result<Option<Options>> {
    let mut options = Options {
        page: "general".into(),
        introduction: false,
        dark: None,
        screenshot: None,
        size: window::SIZE,
    };
    let args: Vec<_> = std::env::args().skip(1).collect();
    // First of all, as the other options can have something to say.
    if let Some(at) = args.iter().position(|a| a == "--language")
        && let Some(language) = args.get(at + 1).and_then(|code| i18n::find(code))
    {
        i18n::start(language);
    }
    let mut args = args.into_iter();
    while let Some(word) = args.next() {
        let mut value = || args.next();
        let good = match word.as_str() {
            "--version" => {
                println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--help" | "-h" => {
                let pages: Vec<_> = pages::all().map(|p| p.name).collect();
                println!("{}", tr!("settings-help", pages = pages.join(", ")));
                return Ok(None);
            }
            "--introduction" => {
                options.introduction = true;
                Some(())
            }
            "--language" => value().and_then(|code| i18n::find(&code)).map(drop),
            "--page" => value()
                .filter(|name| pages::all().any(|p| p.name == *name))
                .map(|name| options.page = name),
            "--theme" => value()
                .and_then(|name| ["light", "dark"].iter().position(|n| *n == name))
                .map(|place| options.dark = Some(place == 1)),
            "--screenshot" => value().map(|file| options.screenshot = Some(file.into())),
            "--size" => value()
                .and_then(|size| {
                    let (width, height) = size.split_once('x')?;
                    Some((width.parse().ok()?, height.parse().ok()?))
                })
                .filter(|(w, h)| (400..=4000).contains(w) && (300..=8000).contains(h))
                .map(|size| options.size = size),
            _ => None,
        };
        if good.is_none() {
            bail!(tr!("settings-bad-option", word = word));
        }
    }
    Ok(Some(options))
}

fn main() -> Result<glib::ExitCode> {
    let Some(options) = options()? else {
        return Ok(glib::ExitCode::SUCCESS);
    };
    // A second start shows the window that is there. Not for a picture, which has its own options.
    let flags = match options.screenshot {
        Some(_) => gio::ApplicationFlags::NON_UNIQUE,
        None => gio::ApplicationFlags::empty(),
    };
    // The name of the window on Wayland, by which its icon and rules are found.
    glib::set_prgname(Some(ID));
    let app = gtk::Application::new(Some(ID), flags);
    let store = store::Store::open(config::path()?)?;
    app.connect_startup(glib::clone!(
        #[strong]
        options,
        move |_| start(&options)
    ));
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            return window.present();
        }
        let window = if options.introduction && options.screenshot.is_some() {
            let window = intro::build(app);
            intro::finish(&window);
            window
        } else if options.introduction {
            intro::start(app)
        } else {
            window::build(app, &store, &options.page, options.size)
        };
        if let Err(error) = add_font(&window) {
            eprintln!("{error:#}");
        }
        window.present();
        if let Some(file) = options.screenshot.clone() {
            glib::spawn_future_local(async move {
                // Until everything is in its place.
                glib::timeout_future(Duration::from_millis(900)).await;
                if let Err(error) = screenshot(&window, &file) {
                    eprintln!("{error:#}");
                }
                window.close();
            });
        }
    });
    // Our own options are read already.
    Ok(app.run_with_args::<&str>(&[]))
}

fn start(options: &Options) {
    if i18n::language().right_to_left {
        gtk::Widget::set_default_direction(gtk::TextDirection::Rtl);
    } else {
        gtk::Widget::set_default_direction(gtk::TextDirection::Ltr);
    }
    let display = gtk::gdk::Display::default().expect("GTK has started");
    let css = gtk::CssProvider::new();
    css.connect_parsing_error(|_, section, error| eprintln!("{section}: {error}"));
    css.load_from_string(include_str!("style.css"));
    let settings = gtk::Settings::default().expect("there is a display");
    if let Some(dark) = options.dark {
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
fn add_font(window: &gtk::ApplicationWindow) -> Result<()> {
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

/// A sound of the island. Packages put them into `share/linux-island/sounds`.
fn sound_file(name: &str) -> Option<PathBuf> {
    let beside = std::env::current_exe().ok()?;
    let own = beside.parent()?.parent()?.join("share");
    let folders = std::iter::once(own).chain(glib::system_data_dirs());
    folders
        .map(|folder| folder.join("linux-island/sounds"))
        .flat_map(|folder| ["ogg", "oga", "wav"].map(|end| folder.join(format!("{name}.{end}"))))
        .find(|file| file.exists())
}

/// Draws the window again into a file, twice as large as it is.
fn screenshot(window: &gtk::ApplicationWindow, file: &Path) -> Result<()> {
    let content = window.child().context("an empty window")?;
    let (width, height) = (f64::from(window.width()), f64::from(window.height()));
    let snapshot = gtk::Snapshot::new();
    snapshot.scale(2., 2.);
    gtk::WidgetPaintable::new(Some(window)).snapshot(&snapshot, width, height);
    drop(content);
    let node = snapshot.to_node().context("nothing was drawn")?;
    let area = gtk::graphene::Rect::new(0., 0., 2. * width as f32, 2. * height as f32);
    let renderer = window.renderer().context("the window is not shown")?;
    renderer
        .render_texture(node, Some(&area))
        .save_to_png(file)?;
    Ok(())
}
