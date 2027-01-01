//! What is at the top of a display: a notch, or nothing.

use std::{fs, path::Path};

/// Wide as the notch of a MacBook Pro is, for each pixel that it is high.
const WIDE: f64 = 371. / 74.;

/// The height of the notch in pixels, if this computer has one and the display reaches beside it.
pub fn notch() -> Option<u32> {
    notch_in(Path::new("/proc/device-tree"))
}

/// Linux on Apple's computers knows it from the firmware.
fn notch_in(tree: &Path) -> Option<u32> {
    let number = |path: &Path| -> Option<u32> {
        let bytes: [u8; 4] = fs::read(path).ok()?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    };
    let folders = |path: &Path| -> Vec<_> {
        let found = fs::read_dir(path).into_iter().flatten().flatten();
        found.map(|e| e.path()).filter(|p| p.is_dir()).collect()
    };
    let within = |folder: &Path| {
        let all = folders(folder);
        all.iter()
            .find_map(|f| number(&f.join("apple,notch-height")))
    };
    let soc = folders(tree).into_iter().filter(|f| {
        f.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("soc"))
    });
    let high = within(tree).or_else(|| soc.into_iter().find_map(|f| within(&f)))?;
    // Otherwise the display ends below it.
    let shown = fs::read_dir(tree.join("chosen"))
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(",show-notch"))
        .any(|e| fs::read(e.path()).is_ok_and(|v| v.first() != Some(&b'0')));
    (shown && (1..200).contains(&high)).then_some(high)
}

/// In logical pixels, and never smaller than it is.
pub fn logical(high: u32, scale: f64) -> (f64, f64) {
    let high = f64::from(high);
    let whole = |v: f64| (v / scale - 0.05).ceil();
    (whole(high * WIDE), whole(high))
}

/// Of a laptop.
pub fn is_built_in(name: &str) -> bool {
    ["eDP", "LVDS", "DSI"].iter().any(|n| name.starts_with(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_device_tree() {
        let tree = std::env::temp_dir().join(format!("linux-island-tree-{}", std::process::id()));
        fs::create_dir_all(tree.join("soc@2/dcp@4")).unwrap();
        fs::create_dir_all(tree.join("chosen")).unwrap();
        assert_eq!(notch_in(&tree), None);
        let high = 74u32.to_be_bytes();
        fs::write(tree.join("soc@2/dcp@4/apple,notch-height"), high).unwrap();
        assert_eq!(notch_in(&tree), None, "the display ends below it");
        fs::write(tree.join("chosen/asahi,show-notch"), b"0\0").unwrap();
        assert_eq!(notch_in(&tree), None, "switched off");
        fs::write(tree.join("chosen/asahi,show-notch"), b"1\0").unwrap();
        assert_eq!(notch_in(&tree), Some(74));
        fs::remove_dir_all(tree).unwrap();
    }

    #[test]
    fn of_a_macbook() {
        assert_eq!(logical(74, 2.25), (165., 33.));
        assert_eq!(logical(74, 2.), (186., 37.));
    }
}
