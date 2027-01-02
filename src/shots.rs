//! A screenshot that was just taken: its small picture, and what can be done with the file.

use crate::card::{Card, Face, Sign, Sort};
use crate::island::Artwork;
use anyhow::{Context, Result, bail};
use skia_safe::{
    Data, EncodedImageFormat, FilterMode, Image, MipmapMode, Paint, Rect, SamplingOptions, surfaces,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

/// The order of the buttons.
pub const BUTTONS: [Sign; 4] = [Sign::Edit, Sign::Copy, Sign::Folder, Sign::Trash];

/// Programs that can draw on a picture and save it, with what they are called with.
const EDITORS: [(&str, &[&str]); 8] = [
    ("linux-island-editor", &["{}"]),
    ("satty", &["--filename", "{}", "--output-filename", "{}"]),
    ("swappy", &["-f", "{}", "-o", "{}"]),
    ("gradia", &["{}"]),
    ("ksnip", &["-e", "{}"]),
    ("pinta", &["{}"]),
    ("krita", &["{}"]),
    ("gimp", &["{}"]),
];
/// Sharp at a scale of 3, and quick to draw.
const WIDE: f32 = 960.;

/// The card for this file. Takes some time, as the picture is large.
pub fn card(path: &Path) -> Result<Card> {
    static NUMBER: AtomicU64 = AtomicU64::new(1);
    let data = Data::new_copy(&fs::read(path)?);
    let image = Image::from_encoded(data).context("no picture")?;
    let (w, h) = (image.width() as f32, image.height() as f32);
    let small = (WIDE / w.max(h)).min(1.);
    let size = ((w * small).max(1.) as i32, (h * small).max(1.) as i32);
    let mut surface = surfaces::raster_n32_premul(size).context("no memory")?;
    surface.canvas().draw_image_rect_with_sampling_options(
        &image,
        None,
        Rect::from_wh(size.0 as f32, size.1 as f32),
        SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear),
        &Paint::default(),
    );
    let bytes = surface
        .image_snapshot()
        .encode(None, EncodedImageFormat::PNG, None)
        .context("no PNG")?;
    let id = NUMBER.fetch_add(1, Ordering::Relaxed);
    Ok(Card {
        sort: Sort::Screenshot,
        id,
        picture: Some(Artwork {
            id,
            bytes: Some(Arc::from(bytes.as_bytes())),
        }),
        mark: Default::default(),
        clock: None,
        aspect: f64::from(w / h),
        over: String::new(),
        title: String::new(),
        text: String::new(),
        lines: 0,
        progress: None,
        ends: Default::default(),
        buttons: BUTTONS.map(Face::Sign).into(),
        rows: Vec::new(),
    })
}

/// Starts a program and takes note of its end.
fn start(mut command: Command) -> std::io::Result<()> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).spawn()?;
    thread::spawn(move || child.wait());
    Ok(())
}

pub fn open(path: &Path) {
    let mut command = Command::new("xdg-open");
    command.arg(path);
    if let Err(e) = start(command) {
        eprintln!("xdg-open: {e}");
    }
}

/// All that can be tried. `editor` is the user's own, with words after it if it needs some.
fn editors(path: &Path, editor: &str) -> Vec<Command> {
    let mut words = editor.split_whitespace();
    let own = words.next().map(|program| {
        let mut command = Command::new(program);
        command.args(words).arg(path);
        command
    });
    let others = EDITORS.iter().map(|(program, arguments)| {
        // Ours can be beside the island, in a folder that is not in the PATH.
        let beside = std::env::current_exe().map(|own| own.with_file_name(program));
        let beside = beside.ok().filter(|file| file.exists());
        let mut command = Command::new(beside.unwrap_or_else(|| program.into()));
        for a in *arguments {
            if *a == "{}" {
                command.arg(path);
            } else {
                command.arg(a);
            }
        }
        command
    });
    own.into_iter().chain(others).collect()
}

/// Starts the first that is installed.
fn start_one(commands: Vec<Command>) -> bool {
    commands.into_iter().any(|command| {
        let program = command.get_program().to_owned();
        match start(command) {
            Ok(()) => true,
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => {
                eprintln!("{}: {e}", program.display());
                false
            }
        }
    })
}

/// In the user's own editor, in ours, or in another one.
pub fn edit(path: &Path, editor: &str) {
    if !start_one(editors(path, editor)) {
        open(path);
    }
}

pub fn copy(path: &Path) -> Result<()> {
    let mut command = Command::new("wl-copy");
    command
        .args(["--type", "image/png"])
        .stdin(File::open(path)?);
    let mut child = command.spawn().context("wl-copy")?;
    thread::spawn(move || child.wait());
    Ok(())
}

/// In the file manager, with the file selected if it can do that.
pub fn show(path: PathBuf) {
    thread::spawn(move || {
        let uri = format!("file://{}", encoded(&path));
        let asked = zbus::block_on(async {
            zbus::Connection::session()
                .await?
                .call_method(
                    Some("org.freedesktop.FileManager1"),
                    "/org/freedesktop/FileManager1",
                    Some("org.freedesktop.FileManager1"),
                    "ShowItems",
                    &(vec![uri], ""),
                )
                .await
        });
        if asked.is_err()
            && let Some(folder) = path.parent()
        {
            open(folder);
        }
    });
}

/// For the clipboard, as `text/uri-list`.
pub fn addresses(paths: &[PathBuf]) -> String {
    let line = |p: &PathBuf| format!("file://{}\r\n", encoded(p));
    paths.iter().map(line).collect()
}

fn encoded(path: &Path) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(b) {
            text.push(char::from(*b));
        } else {
            let _ = write!(text, "%{b:02X}");
        }
    }
    text
}

/// Into the trash of the user, where file managers find it. See the trash specification of
/// freedesktop.org.
pub fn discard(path: &Path) -> Result<()> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".local/share")))
        .context("no home")?;
    if discard_into(&data.join("Trash"), path).is_ok() {
        return Ok(());
    }
    // It may be on another disk, which has a trash of its own.
    let done = Command::new("gio").arg("trash").arg(path).status()?;
    if !done.success() {
        bail!("it could not be moved to the trash");
    }
    Ok(())
}

fn discard_into(trash: &Path, path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    let name = path.file_name().context("no name")?.to_string_lossy();
    for folder in ["files", "info"] {
        fs::create_dir_all(trash.join(folder))?;
    }
    for n in 1..1000 {
        let name = if n == 1 {
            name.to_string()
        } else {
            format!("{n} {name}")
        };
        let info = trash.join("info").join(format!("{name}.trashinfo"));
        // The name belongs to whoever makes this file.
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&info) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let now = jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S");
        write!(
            file,
            "[Trash Info]\nPath={}\nDeletionDate={now}\n",
            encoded(&path)
        )?;
        let moved = fs::rename(&path, trash.join("files").join(name));
        if moved.is_err() {
            fs::remove_file(&info)?;
        }
        return Ok(moved?);
    }
    bail!("the trash has too many of that name");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_addresses_for_the_clipboard() {
        let files = ["/a/Bild 1ä.png".into(), "/a/b%.txt".into()];
        assert_eq!(
            addresses(&files),
            "file:///a/Bild%201%C3%A4.png\r\nfile:///a/b%25.txt\r\n"
        );
    }

    #[test]
    fn chooses_an_editor() {
        let path = Path::new("/a/Bild 1.png");
        let words = |command: &Command| {
            let arguments = command.get_args();
            let all = std::iter::once(command.get_program()).chain(arguments);
            all.map(|w| w.to_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        for nothing in ["", "  "] {
            let all = editors(path, nothing);
            assert_eq!(words(&all[0]), ["linux-island-editor", "/a/Bild 1.png"]);
            assert_eq!(all[1].get_program(), "satty");
        }
        let all = editors(path, "gimp --new-instance");
        assert_eq!(words(&all[0]), ["gimp", "--new-instance", "/a/Bild 1.png"]);
        assert_eq!(all[1].get_program(), "linux-island-editor");

        // One that is missing does not stop the next.
        let missing = || Command::new("/nonexistent/linux-island-editor");
        assert!(start_one(vec![missing(), Command::new("true")]));
        assert!(!start_one(vec![missing()]));
    }

    #[test]
    fn goes_to_the_trash_and_keeps_others() {
        let folder =
            std::env::temp_dir().join(format!("linux-island-trash-{}", std::process::id()));
        let trash = folder.join("Trash");
        fs::create_dir_all(&folder).unwrap();
        for text in ["a", "b"] {
            let file = folder.join("Bild 1ä.png");
            fs::write(&file, text).unwrap();
            discard_into(&trash, &file).unwrap();
            assert!(!file.exists());
        }
        let read = |name: &str| fs::read_to_string(trash.join(name)).unwrap();
        assert_eq!(read("files/Bild 1ä.png"), "a");
        assert_eq!(read("files/2 Bild 1ä.png"), "b");
        assert!(
            read("info/2 Bild 1ä.png.trashinfo").contains("/Bild%201%C3%A4.png\nDeletionDate=20")
        );
        assert!(discard_into(&trash, &folder.join("missing")).is_err());
        assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 2);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn makes_a_small_picture() {
        let file =
            std::env::temp_dir().join(format!("linux-island-shot-{}.png", std::process::id()));
        fs::write(&file, crate::draw::sample_picture(3).unwrap()).unwrap();
        let card = card(&file).unwrap();
        assert_eq!(card.aspect, 1.);
        assert!(card.picture.unwrap().bytes.is_some());
        fs::write(&file, "x").unwrap();
        assert!(super::card(&file).is_err());
        fs::remove_file(file).unwrap();
    }
}
