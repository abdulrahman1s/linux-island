//! The wallpaper. It is read before the screen is locked, in a thread, and small mistakes of its
//! file or of the shell that names it only make the background plain.

use skia_safe::{Color, Data, Image};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const MOST: u64 = 200 << 20;
/// A shell that hangs must not hold up the lock.
const PATIENCE: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub enum Background {
    Picture(Image),
    Plain(Color),
}

pub fn load(path: Option<PathBuf>, done: impl FnOnce(Background) + Send + 'static) {
    let started = thread::Builder::new()
        .name("wallpaper".into())
        .spawn(move || {
            let found = path
                .map(|p| p.to_string_lossy().into_owned())
                .or_else(ask_noctalia);
            if let Some(b) = found.and_then(|p| open(&p)) {
                done(b);
            }
        });
    if let Err(e) = started {
        eprintln!("no wallpaper: {e}");
    }
}

/// noctalia knows it also if another program draws it.
fn ask_noctalia() -> Option<String> {
    let mut child = Command::new("noctalia")
        .args(["msg", "wallpaper-get"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        if out.by_ref().take(8192).read_to_string(&mut text).is_ok() {
            let _ = sender.send(text);
        }
    });
    let text = receiver.recv_timeout(PATIENCE).ok();
    let _ = child.kill();
    let _ = child.wait();
    Some(text?.trim().to_owned()).filter(|t| !t.is_empty())
}

fn open(path: &str) -> Option<Background> {
    if let Some(c) = path.strip_prefix("color:#") {
        let c = u32::from_str_radix(c.get(..6)?, 16).ok()?;
        return Some(Background::Plain(Color::new(0xFF00_0000 | c)));
    }
    let path = match path.strip_prefix("~/") {
        Some(rest) => Path::new(&std::env::var_os("HOME")?).join(rest),
        None => path.into(),
    };
    let file = std::fs::File::open(&path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MOST).read_to_end(&mut bytes).ok()?;
    let image = Image::from_encoded(Data::new_copy(&bytes))?;
    // Decoded here and not with the first frame.
    let image = image.make_raster_image(None, skia_safe::image::CachingHint::Disallow)?;
    Some(Background::Picture(image))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_mistakes() {
        let Some(Background::Plain(c)) = open("color:#102030") else {
            panic!("no colour");
        };
        assert_eq!((c.r(), c.g(), c.b()), (0x10, 0x20, 0x30));
        for bad in [
            "color:#12",
            "color:#€€",
            "/nowhere.png",
            "/",
            "/proc/self/maps",
            "",
        ] {
            assert!(open(bad).is_none(), "{bad}");
        }
    }
}
