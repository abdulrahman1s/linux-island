//! Whether what AirDrop needs is on this computer.

use std::{path::Path, process::Command};

pub const WEBSITE: &str = "https://github.com/netmojo-systems/omdrop-awdl";

/// As the island looks for it.
pub fn has_omdrop() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path)
        .map(|folder| folder.join("send-to-peer"))
        .find(|file| file.is_file())
        .and_then(|file| file.canonicalize().ok())
        .is_some_and(|file| file.with_file_name("omdrop-discoverable").is_file())
}

/// The driver of the Wi-Fi card has made it.
pub fn has_interface() -> bool {
    Path::new("/sys/class/net/awdl0").exists()
}

pub fn has_receiver() -> bool {
    let output = Command::new("systemctl")
        .args(["--user", "cat", "airdrop-receiver.service"])
        .output();
    output.is_ok_and(|o| o.status.success())
}
