//! What was dropped, as files or links that can be sent.

use super::Problem;
use crate::island::Artwork;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::{fd::OwnedFd, unix::ffi::OsStringExt, unix::fs::DirBuilderExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const LIST: &str = "text/uri-list";
/// Omdrop has all of it in memory, some of it more than once.
const MOST: u64 = 2 << 30;
/// A program that has nothing to say for so long has forgotten it.
const PATIENCE: Duration = Duration::from_secs(30);
const PICTURES: [(&str, &str); 6] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
    ("image/gif", "gif"),
    ("image/svg+xml", "svg"),
    ("image/bmp", "bmp"),
];
const TEXTS: [&str; 4] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
];

/// The types to ask for, the best first. Nothing if it cannot be sent.
pub fn wanted(types: &[String]) -> Vec<String> {
    let find = |name: &str| types.iter().find(|t| t.as_str() == name).cloned();
    // Browsers offer a picture with its address, and the picture is what one means.
    let content = types
        .iter()
        .find(|t| named(t).is_some())
        .cloned()
        .or_else(|| PICTURES.iter().find_map(|(name, _)| find(name)));
    let all: Vec<_> = find(LIST).into_iter().chain(content).collect();
    if all.is_empty() {
        TEXTS
            .iter()
            .find_map(|name| find(name))
            .into_iter()
            .collect()
    } else {
        all
    }
}

/// Of a file that Chromium offers as `application/octet-stream;name="a.png"`.
fn named(kind: &str) -> Option<String> {
    let name = kind.strip_prefix("application/octet-stream;name=")?;
    let name = name.trim_matches('"').rsplit('/').next()?;
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    (!name.is_empty() && !name.starts_with('.')).then_some(name)
}

/// A folder for what is no file yet. It goes when this is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(std::env::home_dir()?.join(".cache")))
            .ok_or(std::io::ErrorKind::NotFound)?
            .join("linux-island");
        fs::create_dir_all(&cache)?;
        for n in 0.. {
            let folder = cache.join(format!("airdrop-{}-{n}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&folder) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                done => return done.map(|()| Self(folder)),
            }
        }
        unreachable!("there is a free number")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("{}: {e}", self.0.display());
        }
    }
}

#[derive(Default)]
pub struct Items {
    pub files: Vec<PathBuf>,
    pub links: Vec<String>,
    scratch: Option<Scratch>,
}

impl Items {
    /// Reads what the other program writes into `pipes`.
    pub(super) fn read(
        pipes: Vec<(String, OwnedFd)>,
        cancelled: &AtomicBool,
    ) -> Result<Self, Problem> {
        let mut items = Self::default();
        for (kind, pipe) in pipes {
            if kind == LIST {
                let list = text(pipe, cancelled)?;
                (items.files, items.links) = addresses(&list);
                if !items.files.is_empty() {
                    items.links.clear();
                    return Ok(items);
                }
                continue;
            }
            if TEXTS.contains(&kind.as_str()) {
                let text = text(pipe, cancelled)?;
                let (_, links) = addresses(&text);
                if links.len() == 1 && text.trim() == links[0] {
                    items.links = links;
                } else if !text.trim().is_empty() {
                    let file = items.scratch("Text.txt")?;
                    fs::write(&file, text).map_err(unreadable)?;
                    items.files.push(file);
                }
                continue;
            }
            let name = named(&kind).unwrap_or_else(|| {
                let end = PICTURES.iter().find(|(k, _)| *k == kind);
                format!("Image.{}", end.map_or("bin", |(_, end)| end))
            });
            let path = items.scratch(&name)?;
            let mut file = File::create(&path).map_err(unreadable)?;
            match copy(pipe, &mut file, MOST, cancelled) {
                Ok(0) => {}
                Ok(_) => {
                    items.links.clear();
                    items.files.push(path);
                }
                // Its address is still there.
                Err(Problem::Unreadable) if !items.links.is_empty() => {}
                Err(problem) => return Err(problem),
            }
        }
        if items.files.is_empty() && items.links.is_empty() {
            return Err(Problem::Unreadable);
        }
        Ok(items)
    }

    fn scratch(&mut self, name: &str) -> Result<PathBuf, Problem> {
        if self.scratch.is_none() {
            self.scratch = Some(Scratch::new().map_err(unreadable)?);
        }
        let folder = self.scratch.as_ref().map(|s| s.0.join(name));
        folder.ok_or(Problem::Unreadable)
    }

    /// AirDrop sends files only, so folders become archives. Nothing that is too large is packed.
    pub(super) fn pack(&mut self, cancelled: &AtomicBool) -> Result<(), Problem> {
        let mut left = MOST;
        for file in &self.files {
            measure(file, &mut left, 0)?;
        }
        for i in 0..self.files.len() {
            if !self.files[i].is_dir() {
                continue;
            }
            let folder = self.files[i].clone();
            let name = folder.file_name().ok_or(Problem::Unreadable)?.to_owned();
            let mut archive = name.clone();
            archive.push(".zip");
            let archive = self.scratch("")?.join(archive);
            let mut inside = std::ffi::OsString::from("./");
            inside.push(&name);
            let mut child = Command::new("bsdtar")
                .args(["--format", "zip", "-cf"])
                .arg(&archive)
                .arg("-C")
                .arg(folder.parent().ok_or(Problem::Unreadable)?)
                .arg(inside)
                .stdin(Stdio::null())
                .spawn()
                .map_err(|e| {
                    eprintln!("bsdtar: {e}");
                    Problem::Unreadable
                })?;
            let done = loop {
                if cancelled.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Problem::Cancelled);
                }
                match child.try_wait().map_err(unreadable)? {
                    Some(status) => break status.success(),
                    None => std::thread::sleep(Duration::from_millis(50)),
                }
            };
            if !done {
                return Err(Problem::Unreadable);
            }
            self.files[i] = archive;
        }
        Ok(())
    }

    pub(super) fn title(&self) -> String {
        if let [link] = &self.links[..] {
            let place = link.split("://").nth(1).unwrap_or(link);
            return place.trim_end_matches('/').to_owned();
        }
        let links = self.links.iter().map(String::as_str);
        let files = self.files.iter().map(|f| super::file_name(f));
        super::title(files.chain(links).collect::<Vec<_>>().into_iter())
    }

    /// Of a single picture. Takes some time.
    pub(super) fn picture(&self) -> Option<Artwork> {
        let [file] = &self.files[..] else {
            return None;
        };
        let end = file.extension()?.to_str()?.to_ascii_lowercase();
        let known = ["png", "jpg", "jpeg", "webp", "gif", "bmp"].contains(&end.as_str());
        let small = fs::metadata(file).ok()?.len() < 64 << 20;
        let card = (known && small).then(|| crate::shots::card(file).ok());
        card.flatten()?.picture
    }
}

fn unreadable(e: std::io::Error) -> Problem {
    eprintln!("AirDrop: {e}");
    Problem::Unreadable
}

/// Takes its size from `left`.
fn measure(path: &Path, left: &mut u64, depth: u32) -> Result<(), Problem> {
    // Links within a folder are packed as links, and can lead in circles.
    let about = if depth == 0 {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    };
    let about = about.map_err(unreadable)?;
    if about.is_dir() {
        for entry in fs::read_dir(path).map_err(unreadable)? {
            measure(&entry.map_err(unreadable)?.path(), left, depth + 1)?;
        }
    } else if about.is_file() {
        *left = left.checked_sub(about.len()).ok_or(Problem::TooLarge)?;
    } else if depth == 0 {
        // A pipe would never end.
        return Err(Problem::Unreadable);
    }
    Ok(())
}

fn copy(
    pipe: OwnedFd,
    to: &mut impl Write,
    most: u64,
    cancelled: &AtomicBool,
) -> Result<u64, Problem> {
    let mut pipe = File::from(pipe);
    let mut part = vec![0; 1 << 16];
    let (mut size, mut heard) = (0, Instant::now());
    let wait = Timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(Problem::Cancelled);
        }
        let mut fds = [PollFd::new(&pipe, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) if heard.elapsed() > PATIENCE => return Err(Problem::Unreadable),
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(e) => return Err(unreadable(e.into())),
        }
        heard = Instant::now();
        let n = pipe.read(&mut part).map_err(unreadable)?;
        if n == 0 {
            return Ok(size);
        }
        size += n as u64;
        if size > most {
            return Err(Problem::TooLarge);
        }
        to.write_all(&part[..n]).map_err(unreadable)?;
    }
}

fn text(pipe: OwnedFd, cancelled: &AtomicBool) -> Result<String, Problem> {
    let mut bytes = Vec::new();
    copy(pipe, &mut bytes, 16 << 20, cancelled)?;
    Ok(String::from_utf8_lossy(&bytes).replace('\0', ""))
}

/// The files and the links of a `text/uri-list`.
fn addresses(list: &str) -> (Vec<PathBuf>, Vec<String>) {
    let (mut files, mut links) = (Vec::new(), Vec::new());
    for line in list.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("file://") {
            // There can be the name of this computer.
            files.extend(rest.find('/').map(|at| decoded(&rest[at..])));
        } else if (line.starts_with("https://") || line.starts_with("http://"))
            && !line.contains(char::is_whitespace)
        {
            links.push(line.to_owned());
        }
    }
    (files, links)
}

fn decoded(text: &str) -> PathBuf {
    let bytes = text.as_bytes();
    let (mut path, mut i) = (Vec::with_capacity(bytes.len()), 0);
    while i < bytes.len() {
        let code = bytes.get(i + 1..i + 3).filter(|_| bytes[i] == b'%');
        let code = code.and_then(|c| std::str::from_utf8(c).ok());
        match code.and_then(|c| u8::from_str_radix(c, 16).ok()) {
            Some(byte) => {
                path.push(byte);
                i += 3;
            }
            None => {
                path.push(bytes[i]);
                i += 1;
            }
        }
    }
    std::ffi::OsString::from_vec(path).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(all: &[&str]) -> Vec<String> {
        wanted(&all.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>())
    }

    fn read(all: &[(&str, &[u8])]) -> Result<Items, Problem> {
        let pipes = all.iter().map(|(kind, bytes)| {
            let (reads, mut writes) = std::io::pipe().unwrap();
            writes.write_all(bytes).unwrap();
            ((*kind).to_owned(), OwnedFd::from(reads))
        });
        Items::read(pipes.collect(), &AtomicBool::new(false))
    }

    #[test]
    fn asks_for_the_best_type() {
        assert_eq!(types(&["text/plain", LIST]), [LIST]);
        assert_eq!(
            types(&["text/html", "image/png", LIST]),
            [LIST, "image/png"]
        );
        assert_eq!(types(&["text/html", "text/plain"]), ["text/plain"]);
        assert!(types(&["application/x-tab"]).is_empty());
        let chromium = "application/octet-stream;name=\"a b.png\"";
        assert_eq!(types(&[chromium]), [chromium]);
        assert_eq!(named(chromium).as_deref(), Some("a b.png"));
        assert_eq!(
            named("application/octet-stream;name=\"../x\"").as_deref(),
            Some("x")
        );
        assert_eq!(named("application/octet-stream;name=\"..\""), None);
    }

    #[test]
    fn reads_files_links_and_text() {
        let list = b"# x\r\nfile:///tmp/a%20%C3%A4.png\r\nfile://host/tmp/b\r\n";
        let items = read(&[(LIST, list)]).unwrap();
        assert_eq!(
            items.files,
            [Path::new("/tmp/a ä.png"), Path::new("/tmp/b")]
        );
        let address: (&str, &[u8]) = (LIST, b"https://example.org/a\r\n");
        let items = read(&[address]).unwrap();
        assert_eq!(items.links, ["https://example.org/a"]);
        assert_eq!(items.title(), "example.org/a");
        // The picture is worth more than where it is from, if there is one.
        let items = read(&[address, ("image/png", b"png")]).unwrap();
        assert!(items.links.is_empty());
        let file = items.files[0].clone();
        assert_eq!(fs::read(&file).unwrap(), b"png");
        drop(items);
        assert!(!file.exists());
        assert_eq!(read(&[address, ("image/png", b"")]).unwrap().links.len(), 1);
        let items = read(&[("text/plain", b"Hello https://example.org")]).unwrap();
        assert_eq!(items.title(), "Text.txt");
        assert!(read(&[("text/plain", b" ")]).is_err());
    }

    #[test]
    fn packs_folders() {
        if Command::new("bsdtar").arg("--version").output().is_err() {
            return;
        }
        let scratch = Scratch::new().unwrap();
        let folder = scratch.0.join("-my folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a"), "a").unwrap();
        let mut items = Items {
            files: vec![folder],
            ..Items::default()
        };
        items.pack(&AtomicBool::new(false)).unwrap();
        assert_eq!(items.title(), "-my folder.zip");
        assert!(fs::read(&items.files[0]).unwrap().starts_with(b"PK"));
        let mut left = 0;
        assert_eq!(
            measure(&items.files[0], &mut left, 0),
            Err(Problem::TooLarge)
        );
        items.files = vec![scratch.0.join("missing")];
        assert_eq!(
            items.pack(&AtomicBool::new(false)),
            Err(Problem::Unreadable)
        );
    }
}
