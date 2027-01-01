//! What the keys for volume and brightness do. niri calls `linux-island msg volume up` and so on.
//!
//! Only these show a HUD: brightness also changes by itself, with the light around the computer.

use crate::audio::{self, Event, Kind, What};
use crate::icons::Icon;
use crate::island::{Hud, HudKind, Sound};
use anyhow::{Context as _, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{Sender, channel},
    thread,
    time::{Duration, Instant},
};
use zbus::{Connection, block_on};

/// Of the whole way, as on a Mac.
pub const STEP: f64 = 1. / 16.;
/// The server says later what a key did. Until then the keys count on from their own value.
const ECHO: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    /// By this part of the whole way, and not further than this.
    Volume(f64, f64),
    Mute,
    Brightness(f64),
    Keyboard(f64),
}

pub struct Keys {
    audio: Option<audio::Handle>,
    sound: audio::State,
    pressed: Option<Instant>,
    /// When the sound went to another device.
    moved: Option<Instant>,
    screen: Option<Light>,
    keyboard: Option<Light>,
    lights: Sender<(PathBuf, u32)>,
}

impl Keys {
    pub fn new(audio: Option<audio::Handle>) -> Self {
        let (lights, asked) = channel::<(PathBuf, u32)>();
        thread::spawn(move || {
            while let Ok(mut last) = asked.recv() {
                // A held key must not queue up.
                last = asked.try_iter().last().unwrap_or(last);
                if let Err(e) = set(&last.0, last.1) {
                    eprintln!("{e:#}");
                }
            }
        });
        Self {
            audio,
            sound: audio::State::default(),
            pressed: None,
            moved: None,
            screen: Light::find("/sys/class/backlight", |_| true),
            keyboard: Light::find("/sys/class/leds", |n| n.contains("kbd_backlight")),
            lights,
        }
    }

    pub fn heard(&mut self, event: Event) {
        if event.what == What::Device {
            self.moved = Some(Instant::now());
        }
        let mut state = event.state;
        let recent = self.pressed.is_some_and(|t| t.elapsed() < ECHO);
        if recent && event.own && event.what == What::Volume {
            (state.volume, state.muted) = (self.sound.volume, self.sound.muted);
        }
        self.sound = state;
    }

    /// Returns what to show, if there is something to change.
    pub fn press(&mut self, key: Key) -> Option<Hud> {
        let hud = self.change(key)?;
        // The new device is shown then.
        let moved = self.moved.is_some_and(|t| t.elapsed() < ECHO);
        (hud.kind != HudKind::Volume || !moved).then_some(hud)
    }

    fn change(&mut self, key: Key) -> Option<Hud> {
        match key {
            Key::Volume(step, most) => {
                let old = self.sound.volume;
                // Who has made it louder than that does not lose it by a key.
                let new = (old + step).clamp(0., most.max(old.min(old + step)));
                self.sound.volume = new;
                self.tell(audio::Command::Volume(new))?;
                if step > 0. && self.sound.muted {
                    self.sound.muted = false;
                    self.tell(audio::Command::Muted(false))?;
                }
                let mut hud = self.sound_hud();
                hud.limit = limit(new / most, step);
                Some(hud)
            }
            Key::Mute => {
                self.sound.muted = !self.sound.muted;
                self.tell(audio::Command::Muted(self.sound.muted))?;
                Some(Hud {
                    switched: true,
                    ..self.sound_hud()
                })
            }
            Key::Brightness(step) => {
                let (path, raw, hud) = self.screen.as_ref()?.step(step, HudKind::Brightness, 1)?;
                self.lights.send((path, raw)).ok()?;
                Some(hud)
            }
            Key::Keyboard(step) => {
                let (path, raw, hud) = self.keyboard.as_ref()?.step(step, HudKind::Keyboard, 0)?;
                self.lights.send((path, raw)).ok()?;
                Some(hud)
            }
        }
    }

    /// Nothing without a device.
    fn tell(&mut self, command: audio::Command) -> Option<()> {
        self.sound.output.as_ref()?;
        self.audio.as_ref()?.send(command);
        self.pressed = Some(Instant::now());
        Some(())
    }

    /// For the row below the player.
    pub fn sound(&self) -> Sound {
        let output = self.sound.output.as_ref();
        Sound {
            volume: self.sound.volume,
            muted: self.sound.muted,
            known: output.is_some(),
            icon: output.and_then(|o| icon(o.kind)),
        }
    }

    /// Not by a key, so it shows nothing.
    pub fn set_volume(&mut self, volume: f64) {
        self.sound.volume = volume;
        self.tell(audio::Command::Volume(volume));
        if self.sound.muted {
            self.sound.muted = false;
            self.tell(audio::Command::Muted(false));
        }
    }

    fn sound_hud(&self) -> Hud {
        Hud {
            off: self.sound.muted,
            icon: self.sound.output.as_ref().and_then(|o| icon(o.kind)),
            ..Hud::new(HudKind::Volume, self.sound.volume)
        }
    }
}

/// The speakers of the computer have none: there the volume shows a loudspeaker with waves.
pub const fn icon(kind: Kind) -> Option<Icon> {
    Some(match kind {
        Kind::AirPods | Kind::AirPodsPro => Icon::Earbuds,
        Kind::AirPodsMax | Kind::Headphones | Kind::BluetoothHeadphones => Icon::Headphones,
        Kind::Bluetooth => Icon::Speakers,
        Kind::Hdmi | Kind::DisplayPort => Icon::Monitor,
        Kind::Speakers | Kind::Usb | Kind::Other => return None,
    })
}

fn limit(part: f64, step: f64) -> Option<bool> {
    if step > 0. && part >= 0.999 {
        Some(true)
    } else if step < 0. && part <= 0.001 {
        Some(false)
    } else {
        None
    }
}

/// The screen or the keys.
struct Light(PathBuf);

impl Light {
    fn find(folder: &str, name: impl Fn(&str) -> bool) -> Option<Self> {
        let mut found: Vec<_> = fs::read_dir(folder)
            .ok()?
            .flatten()
            .filter(|e| name(&e.file_name().to_string_lossy()))
            .map(|e| e.path())
            .collect();
        found.sort();
        found.into_iter().next().map(Self)
    }

    /// The raw value to set. The screen stays on, with at least `least`.
    fn step(&self, step: f64, kind: HudKind, least: u32) -> Option<(PathBuf, u32, Hud)> {
        let read = |file| -> Option<f64> {
            let text = fs::read_to_string(self.0.join(file)).ok()?;
            text.trim().parse().ok()
        };
        let most = read("max_brightness").filter(|m| *m > 0.)?;
        let part = (read("brightness")? / most + step).clamp(0., 1.);
        let raw = ((part * most).round() as u32).max(least);
        let mut hud = Hud::new(kind, part);
        hud.limit = limit(part, step);
        Some((self.0.clone(), raw, hud))
    }
}

/// logind lets the user of the seat do it.
fn set(device: &Path, raw: u32) -> Result<()> {
    let part = |p: Option<&std::ffi::OsStr>| p.and_then(|p| p.to_str()).map(str::to_owned);
    let name = part(device.file_name()).context("a device without a name")?;
    let class = part(device.parent().and_then(Path::file_name)).context("no class")?;
    block_on(async {
        let bus = Connection::system().await.context("no system bus")?;
        bus.call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1/session/auto",
            Some("org.freedesktop.login1.Session"),
            "SetBrightness",
            &(class, name, raw),
        )
        .await
        .context("logind does not set the brightness")?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_of_a_light() {
        let folder =
            std::env::temp_dir().join(format!("linux-island-light-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("max_brightness"), "600\n").unwrap();
        fs::write(folder.join("brightness"), "30\n").unwrap();
        let light = Light(folder.clone());
        let (_, raw, hud) = light.step(STEP, HudKind::Brightness, 1).unwrap();
        assert_eq!((raw, hud.limit), (68, None));
        let (_, raw, hud) = light.step(-STEP, HudKind::Brightness, 1).unwrap();
        assert_eq!((raw, hud.limit), (1, Some(false)));
        fs::write(folder.join("brightness"), "600\n").unwrap();
        let (_, raw, hud) = light.step(STEP, HudKind::Brightness, 1).unwrap();
        assert_eq!((raw, hud.limit, hud.value), (600, Some(true), 1.));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn nothing_without_a_device() {
        let mut keys = Keys::new(None);
        assert!(keys.press(Key::Volume(STEP, 1.)).is_none());
        assert!(keys.press(Key::Mute).is_none());
    }
}
