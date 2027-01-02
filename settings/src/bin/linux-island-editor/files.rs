//! Where the picture comes from and goes to.

use anyhow::{Context, Result};
use gtk::{gdk, prelude::*};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// PNG is the only format that is written. Another picture gets a PNG beside it.
pub fn target(path: &Path) -> PathBuf {
    let end = path.extension().unwrap_or_default();
    if end.eq_ignore_ascii_case("png") {
        path.into()
    } else {
        path.with_extension("png")
    }
}

/// A name beside it that nobody has.
pub fn another(path: &Path) -> PathBuf {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    (1..)
        .map(|n| path.with_file_name(format!("{name} ({n}).png")))
        .find(|new| !new.exists())
        .expect("some number is free")
}

/// The old file stays as it is until the new one is complete.
pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    // A link stays one.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let folder = path.parent().context("no folder")?;
    let name = path.file_name().context("no name")?.to_string_lossy();
    let new = folder.join(format!(".{name}.{}.new", std::process::id()));
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(bytes)?;
        let mode = fs::metadata(&path).map_or(0o644, |old| old.permissions().mode() & 0o777);
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::rename(&new, &path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written.with_context(|| path.display().to_string())
}

pub fn png(texture: &gdk::Texture) -> Vec<u8> {
    texture.save_to_png_bytes().to_vec()
}

/// `wl-copy` stays and gives it to others, also after this program has ended.
pub fn copy(bytes: &[u8]) -> Result<()> {
    let mut child = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .context("wl-copy")?;
    child.stdin.take().context("no way in")?.write_all(bytes)?;
    // It goes to the background once it has everything.
    let done = child.wait()?;
    anyhow::ensure!(done.success(), "wl-copy: {done}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_leaves_the_old_file() {
        let folder = std::env::temp_dir().join(format!("linux-island-save-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Bild ä.png");
        fs::write(&file, "old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        write(&file, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);

        let link = folder.join("link.png");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        write(&link, b"newer").unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read(&file).unwrap(), b"newer");

        assert!(write(&folder.join("missing/a.png"), b"x").is_err());
        // Something is in the way, as if the disk were full.
        let blocked = folder.join(format!(".Bild ä.png.{}.new", std::process::id()));
        fs::create_dir(&blocked).unwrap();
        assert!(write(&file, b"x").is_err());
        assert_eq!(fs::read(&file).unwrap(), b"newer");
        fs::remove_dir(&blocked).unwrap();
        assert_eq!(
            fs::read_dir(&folder).unwrap().count(),
            2,
            "nothing is left over"
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn names_of_new_files() {
        let free = Path::new("/nonexistent/Bild 1.png");
        assert_eq!(target(free), free);
        assert_eq!(target(Path::new("/a/b.JPG")), Path::new("/a/b.png"));
        assert_eq!(another(free), Path::new("/nonexistent/Bild 1 (1).png"));
    }
}
