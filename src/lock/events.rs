//! What happens while the screen is locked, as HUDs at the notch. The island shows the same, but it
//! is behind the lock.
//!
//! The keys for volume and brightness reach only the island, so it tells the locker about them over
//! a socket, see [`tell`]. A volume that somebody else changes is heard from the sound server. The
//! brightness is not watched: it follows the light in the room all day.

use crate::config::Config;
use crate::island::{Hud, HudKind, Sound};
use crate::keys::Keys;
use crate::notices::{self, Notices};
use crate::{audio, devices, focus, power};
use anyhow::{Context, Result};
use std::{
    io::ErrorKind,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixDatagram,
    },
    path::PathBuf,
};

/// After the sound went to another device its volume is no news. As long, the server says again
/// what a key did.
const QUIET: f64 = 0.5;

pub enum News {
    Power(power::Event),
    Device(devices::Event),
    Focus(focus::Event),
    Sound(audio::Event),
    /// The island did what a key wants.
    Key(Hud),
}

#[derive(Debug, PartialEq)]
pub enum Show {
    New(Hud),
    /// Something more is known about what is shown already.
    More(Hud),
}

pub struct Events {
    config: Config,
    notices: Notices,
    keys: Keys,
    quiet_until: f64,
}

fn allowed(c: &Config, kind: HudKind) -> bool {
    match kind {
        HudKind::Volume => c.allow_volume_when_locked,
        HudKind::Brightness | HudKind::Keyboard => c.allow_brightness_when_locked,
        HudKind::Headphones | HudKind::LowHeadphones => c.allow_connectivity_when_locked,
        HudKind::Focus => c.allow_focus_when_locked,
        k if k.is_battery() => c.allow_battery_when_locked,
        _ => false,
    }
}

impl Events {
    pub fn new(config: &Config, audio: Option<audio::Handle>) -> Self {
        Self {
            config: config.clone(),
            notices: Notices::default(),
            keys: Keys::new(audio),
            quiet_until: f64::MIN,
        }
    }

    /// `slider`: the player shows the volume already.
    pub fn hear(&mut self, news: News, now: f64, slider: bool) -> Option<Show> {
        let c = &self.config;
        let (battery, device) = (
            c.low_battery_threshold / 100.,
            c.low_connect_battery_threshold / 100.,
        );
        let show = match news {
            News::Power(event) => self.notices.power(event, battery).map(Show::New),
            News::Focus(event) => self.notices.focus(event).map(Show::New),
            News::Device(event) => notices::device(&event, device)
                .map(Show::New)
                .or_else(|| notices::level(&event, device).map(Show::More)),
            News::Sound(event) => {
                let (what, own) = (event.what, event.own);
                self.keys.heard(event);
                match what {
                    audio::What::Device => {
                        self.quiet_until = now + QUIET;
                        None
                    }
                    audio::What::Volume if !own && now >= self.quiet_until => {
                        let sound = self.keys.sound();
                        Some(Show::New(Hud {
                            off: sound.muted,
                            icon: sound.icon,
                            ..Hud::new(HudKind::Volume, sound.volume)
                        }))
                    }
                    _ => None,
                }
            }
            News::Key(mut hud) => {
                if hud.kind == HudKind::Volume {
                    self.quiet_until = now + QUIET;
                    hud.icon = self.keys.sound().icon;
                }
                Some(Show::New(hud))
            }
        };
        show.filter(|(Show::New(hud) | Show::More(hud))| {
            allowed(&self.config, hud.kind)
                && self.notices.wanted(&self.config, *hud)
                && !(slider && hud.kind == HudKind::Volume)
        })
    }

    pub fn sound(&self) -> Sound {
        self.keys.sound()
    }

    pub fn set_volume(&mut self, volume: f64) {
        self.keys.set_volume(volume);
    }
}

// From the island

/// What the island says.
#[derive(Debug, PartialEq)]
pub enum Said {
    Key(Hud),
    /// The focus was switched just now.
    Focus,
}

/// For the island: a key has changed the volume or a light. Nothing if the screen is not locked.
pub fn tell(hud: Hud) {
    if let Some(line) = line(hud) {
        send(&line);
    }
}

/// For the island: somebody says that the focus was switched.
pub fn tell_focus() {
    send("focus");
}

fn send(line: &str) {
    // Without a locker there is no socket, or nobody at its other end.
    let _ = path().and_then(|path| {
        let socket = UnixDatagram::unbound()?;
        // A locker that hangs must not stop the island.
        socket.set_nonblocking(true)?;
        Ok(socket.send_to(line.as_bytes(), path)?)
    });
}

const KINDS: [(&str, HudKind); 3] = [
    ("volume", HudKind::Volume),
    ("brightness", HudKind::Brightness),
    ("keyboard", HudKind::Keyboard),
];

fn line(hud: Hud) -> Option<String> {
    let (name, _) = KINDS.iter().find(|(_, kind)| *kind == hud.kind)?;
    let muted = if hud.off { " muted" } else { "" };
    let limit = match hud.limit {
        Some(true) => " end",
        Some(false) => " start",
        None => "",
    };
    let switched = if hud.switched { " switched" } else { "" };
    Some(format!("{name} {}{muted}{switched}{limit}", hud.value))
}

fn understand(line: &str) -> Option<Said> {
    let mut words = line.split_whitespace();
    let first = words.next()?;
    if first == "focus" {
        return Some(Said::Focus);
    }
    let (_, kind) = KINDS.iter().find(|(name, _)| *name == first)?;
    let value = words.next()?.parse::<f64>().ok()?;
    let mut hud = Hud::new(*kind, value.is_finite().then(|| value.clamp(0., 10.))?);
    for word in words {
        match word {
            "muted" => hud.off = true,
            "switched" => hud.switched = true,
            "start" => hud.limit = Some(false),
            "end" => hud.limit = Some(true),
            _ => return None,
        }
    }
    Some(Said::Key(hud))
}

fn path() -> Result<PathBuf> {
    let folder = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    // Of the display, as the socket of the island.
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
    let display = display.rsplit('/').next().unwrap_or_default().to_owned();
    Ok(PathBuf::from(folder).join(format!("linux-island.{display}.lock.sock")))
}

/// Hears the island. It can show something and nothing else: no password and no way to unlock.
pub struct Ear {
    socket: UnixDatagram,
    path: PathBuf,
}

impl Ear {
    /// Only for the one that holds the lock, as it takes the place of another.
    pub fn open() -> Result<Self> {
        Self::at(path()?)
    }

    fn at(path: PathBuf) -> Result<Self> {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let socket = UnixDatagram::bind(&path)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket, path })
    }

    /// What was said since the last time.
    pub fn heard(&self) -> Vec<Said> {
        let mut all = Vec::new();
        let mut bytes = [0; 64];
        while let Ok(n) = self.socket.recv(&mut bytes) {
            all.extend(str::from_utf8(&bytes[..n]).ok().and_then(understand));
            // Somebody who never stops must not keep the keys waiting.
            if all.len() > 32 {
                break;
            }
        }
        all
    }
}

impl AsFd for Ear {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::Icon;

    fn sound(what: audio::What, own: bool, volume: f64) -> News {
        News::Sound(audio::Event {
            what,
            own,
            state: audio::State {
                volume,
                output: Some(audio::Output {
                    id: "x".into(),
                    name: "x".into(),
                    kind: audio::Kind::Headphones,
                }),
                ..audio::State::default()
            },
        })
    }

    fn kind(show: Option<Show>) -> Option<HudKind> {
        show.map(|(Show::New(hud) | Show::More(hud))| hud.kind)
    }

    #[test]
    fn a_volume_that_others_change_is_shown() {
        use audio::What::{Device, Start, Volume};
        let mut e = Events::new(&Config::default(), None);
        assert_eq!(e.hear(sound(Start, false, 0.3), 0., false), None);
        let Some(Show::New(hud)) = e.hear(sound(Volume, false, 0.4), 1., false) else {
            panic!("nothing");
        };
        assert_eq!((hud.value, hud.icon), (0.4, Some(Icon::Headphones)));
        assert_eq!(e.hear(sound(Volume, true, 0.5), 2., false), None, "own");
        assert_eq!(e.hear(sound(Volume, false, 0.6), 3., true), None, "slider");
        assert_eq!(e.sound().volume, 0.6, "but it is known");
        e.hear(sound(Device, false, 0.1), 4., false);
        assert_eq!(e.hear(sound(Volume, false, 0.2), 4.4, false), None);
        assert!(e.hear(sound(Volume, false, 0.3), 4.6, false).is_some());
    }

    #[test]
    fn a_key_counts_more_than_its_echo() {
        let mut e = Events::new(&Config::default(), None);
        let key = News::Key(Hud::new(HudKind::Volume, 0.7));
        assert!(e.hear(key, 1., false).is_some());
        let echo = sound(audio::What::Volume, false, 0.65);
        assert_eq!(e.hear(echo, 1.1, false), None);
    }

    #[test]
    fn each_kind_has_its_setting() {
        let battery = |e: &mut Events| {
            let level = Some(0.5);
            let state = power::State {
                level,
                ..power::State::default()
            };
            e.hear(News::Power(power::Event::State(state)), 0., false);
            kind(e.hear(News::Power(power::Event::ChargerConnected), 0., false))
        };
        let pods = |e: &mut Events| {
            let device = devices::Device {
                address: String::new(),
                name: "x".into(),
                kind: devices::Kind::AirPodsPro2,
                battery: None,
            };
            kind(e.hear(News::Device(devices::Event::Output(device)), 0., false))
        };
        let focus =
            |e: &mut Events| kind(e.hear(News::Focus(focus::Event::Changed(false)), 0., false));
        let key = |e: &mut Events, k| kind(e.hear(News::Key(Hud::new(k, 0.5)), 0., false));

        let mut all = Events::new(&Config::default(), None);
        assert_eq!(battery(&mut all), Some(HudKind::Charging));
        assert_eq!(pods(&mut all), Some(HudKind::Headphones));
        assert_eq!(focus(&mut all), Some(HudKind::Focus));
        for k in [HudKind::Volume, HudKind::Brightness, HudKind::Keyboard] {
            assert_eq!(key(&mut all, k), Some(k));
        }
        let off = |change: fn(&mut Config)| {
            let mut c = Config::default();
            change(&mut c);
            Events::new(&c, None)
        };
        assert_eq!(
            battery(&mut off(|c| c.allow_battery_when_locked = false)),
            None
        );
        assert_eq!(
            pods(&mut off(|c| c.allow_connectivity_when_locked = false)),
            None
        );
        assert_eq!(focus(&mut off(|c| c.allow_focus_when_locked = false)), None);
        let mut dark = off(|c| c.allow_brightness_when_locked = false);
        assert_eq!(key(&mut dark, HudKind::Brightness), None);
        assert_eq!(key(&mut dark, HudKind::Volume), Some(HudKind::Volume));
        let mut quiet = off(|c| c.allow_volume_when_locked = false);
        assert_eq!(key(&mut quiet, HudKind::Volume), None);
        // What is off everywhere is off here too.
        assert_eq!(
            key(&mut off(|c| c.enable_volume = false), HudKind::Volume),
            None
        );
    }

    #[test]
    fn a_line_says_all_of_a_key() {
        for (limit, off) in [(None, false), (Some(true), false), (Some(false), true)] {
            let hud = Hud {
                limit,
                off,
                ..Hud::new(HudKind::Volume, 0.4375)
            };
            assert_eq!(understand(&line(hud).unwrap()), Some(Said::Key(hud)));
        }
        assert_eq!(line(Hud::new(HudKind::Charging, 1.)), None);
        assert_eq!(understand("focus"), Some(Said::Focus));
        for bad in [
            "",
            "unlock",
            "volume",
            "volume NaN",
            "volume 1 x",
            "charging 1",
        ] {
            assert_eq!(understand(bad), None, "{bad}");
        }
    }

    #[test]
    fn hears_over_the_socket_and_takes_the_place_of_a_dead_one() {
        let name = format!("linux-island-ear-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        drop(UnixDatagram::bind(&path).unwrap());
        assert!(path.exists(), "as after a crash");
        let ear = Ear::at(path.clone()).unwrap();
        let mouth = UnixDatagram::unbound().unwrap();
        mouth.send_to(b"brightness 0.5", &path).unwrap();
        mouth.send_to(b"nonsense", &path).unwrap();
        mouth.send_to(b"focus", &path).unwrap();
        let light = Hud::new(HudKind::Brightness, 0.5);
        assert_eq!(ear.heard(), [Said::Key(light), Said::Focus]);
        assert_eq!(ear.heard(), []);
        drop(ear);
        assert!(!path.exists());
    }
}
