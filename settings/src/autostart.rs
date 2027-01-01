//! Whether the session starts the island: by a file in `autostart`, or by a service of systemd.

use anyhow::Result;
use gtk::glib;
use std::{fs, path::PathBuf};

fn file() -> PathBuf {
    glib::user_config_dir().join("autostart/linux-island.desktop")
}

/// Such as the one of our NixOS module. Two would be one too many.
pub fn by_service() -> bool {
    let own = glib::user_config_dir().join("systemd/user");
    [
        own,
        "/etc/systemd/user".into(),
        "/usr/lib/systemd/user".into(),
    ]
    .iter()
    .any(|folder| {
        let wanted = "graphical-session.target.wants/linux-island.service";
        folder.join(wanted).is_symlink()
    })
}

pub fn enabled() -> bool {
    by_service() || file().exists()
}

pub fn set(on: bool) -> Result<()> {
    let file = file();
    if on {
        fs::create_dir_all(file.parent().expect("it is in a folder"))?;
        fs::write(
            file,
            "[Desktop Entry]\nType=Application\nName=Linux Island\nExec=linux-island\n",
        )?;
    } else if file.exists() {
        fs::remove_file(file)?;
    }
    Ok(())
}
