//! The editor of screenshots, which the island opens. One window for one picture.

mod board;
mod canvas;
mod document;
mod draw;
mod files;
mod geometry;
// Both programs of this package need parts of these.
#[allow(dead_code)]
#[path = "../../../../src/i18n.rs"]
mod i18n;
#[path = "../../icon.rs"]
mod icon;
#[allow(dead_code)]
#[path = "../../look.rs"]
mod look;
mod options;
mod pixels;
mod window;

use anyhow::{Context, Result, bail};
use gtk::{gdk, gio, glib, prelude::*};
use std::path::PathBuf;

const ID: &str = "io.github.abdulrahman1s.LinuxIslandEditor";
/// Cairo, which draws the file, can do no more on a side.
const LONGEST: i32 = 32_000;
/// Four bytes for each, several times.
const MOST: i64 = 200_000_000;

#[derive(Default)]
struct Options {
    file: Option<PathBuf>,
    dark: Option<bool>,
}

fn options() -> Result<Option<Options>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    // First of all, as the other options can have something to say.
    if let Some(at) = args.iter().position(|a| a == "--language")
        && let Some(code) = args.get(at + 1).and_then(|code| code.to_str())
        && let Some(language) = i18n::find(code)
    {
        i18n::start(language);
    }
    let mut options = Options::default();
    let mut args = args.into_iter();
    let mut only_files = false;
    while let Some(word) = args.next() {
        let name = word.to_string_lossy();
        let good = match &*name {
            _ if only_files || !name.starts_with('-') => {
                // As file managers and other programs give it.
                let file = if name.starts_with("file://") {
                    gio::File::for_uri(&name).path()
                } else {
                    Some(PathBuf::from(&word))
                };
                let first = options.file.is_none();
                options.file = options.file.take().or(file);
                first
            }
            "--" => {
                only_files = true;
                true
            }
            "--version" => {
                println!("linux-island-editor {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--help" | "-h" => {
                println!("{}", tr!("editor-help"));
                return Ok(None);
            }
            "--language" => args
                .next()
                .and_then(|code| i18n::find(code.to_str()?))
                .is_some(),
            "--theme" => {
                options.dark = match args.next().as_deref().and_then(|t| t.to_str()) {
                    Some("light") => Some(false),
                    Some("dark") => Some(true),
                    _ => None,
                };
                options.dark.is_some()
            }
            _ => false,
        };
        if !good {
            bail!(tr!("settings-bad-option", word = name));
        }
    }
    Ok(Some(options))
}

fn main() -> Result<glib::ExitCode> {
    let Some(options) = options()? else {
        return Ok(glib::ExitCode::SUCCESS);
    };
    // The name of the window on Wayland, by which its icon and rules are found.
    glib::set_prgname(Some(ID));
    let app = gtk::Application::new(Some(ID), gio::ApplicationFlags::NON_UNIQUE);
    let dark = options.dark;
    app.connect_startup(move |_| look::start(dark, &[include_str!("style.css")]));
    app.connect_activate(move |app| {
        let (app, file) = (app.clone(), options.file.clone());
        // It would end without a window.
        let hold = app.hold();
        glib::spawn_future_local(async move {
            let _hold = hold;
            let Some(file) = (match file {
                Some(file) => Some(file),
                None => choose().await,
            }) else {
                return;
            };
            match open(&file) {
                Ok(picture) => window::build(&app, file, picture),
                Err(error) => {
                    let text = format!("{error:#}");
                    eprintln!("{text}");
                    let alert = gtk::AlertDialog::builder()
                        .message(tr!("editor-cannot-open"))
                        .detail(text)
                        .build();
                    let _ = alert.choose_future(None::<&gtk::Window>).await;
                }
            }
        });
    });
    // Our own options are read already.
    Ok(app.run_with_args::<&str>(&[]))
}

async fn choose() -> Option<PathBuf> {
    let pictures = gtk::FileFilter::new();
    pictures.add_mime_type("image/*");
    let dialog = gtk::FileDialog::builder()
        .title(tr!("editor-open"))
        .default_filter(&pictures)
        .build();
    match dialog.open_future(None::<&gtk::Window>).await {
        Ok(file) => file.path(),
        Err(error) => {
            if !error.matches(gtk::DialogError::Dismissed) {
                eprintln!("{error}");
            }
            None
        }
    }
}

fn open(file: &std::path::Path) -> Result<pixels::Pixels> {
    let texture = gdk::Texture::from_filename(file).with_context(|| file.display().to_string())?;
    if !fits(texture.width(), texture.height()) {
        bail!(tr!("editor-too-large"));
    }
    Ok(pixels::Pixels::of(&texture))
}

/// It can be drawn and saved with this size.
fn fits(w: i32, h: i32) -> bool {
    (1..=LONGEST).contains(&w) && (1..=LONGEST).contains(&h) && i64::from(w) * i64::from(h) <= MOST
}
