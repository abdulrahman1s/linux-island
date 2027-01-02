//! `linux-island msg ...`: one line for each command, over a socket of the user.

use crate::clipboard::Copied;
use crate::draw::INDIGO;
use crate::icons::Icon;
use crate::island::{Control, Hud, HudKind};
use crate::keys::{Key, STEP};
use crate::pods::Pods;
use crate::prayer::Prayer;
use crate::tr;
use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug)]
pub enum Command {
    Open,
    Close,
    Toggle,
    Peek,
    Hud(Hud),
    Player(Control),
    Key(Key),
    /// It was switched just now.
    Focus,
    /// Begins to receive, or ends it.
    AirDrop,
    /// As when the time of a prayer comes.
    Azan(Prayer),
    StopAzan,
}

impl std::str::FromStr for Command {
    type Err = anyhow::Error;

    fn from_str(line: &str) -> Result<Self> {
        let words: Vec<_> = line.split_whitespace().collect();
        Ok(match words[..] {
            ["open"] => Self::Open,
            ["close"] => Self::Close,
            ["toggle"] => Self::Toggle,
            ["focus"] => Self::Focus,
            ["peek"] => Self::Peek,
            ["airdrop"] => Self::AirDrop,
            ["azan"] => Self::Azan(Prayer::Dhuhr),
            ["azan", "fajr"] => Self::Azan(Prayer::Fajr),
            ["azan", "stop"] => Self::StopAzan,
            ["play-pause"] => Self::Player(Control::PlayPause),
            ["next"] => Self::Player(Control::Next),
            ["previous"] => Self::Player(Control::Previous),
            ["volume", way, ref rest @ ..] if matches!(way, "up" | "down") => {
                let (step, most) = match *rest {
                    [] => (STEP, 1.),
                    [step] => (percentage(step)?, 1.),
                    [step, most] => (percentage(step)?, percentage(most)?),
                    _ => bail!(tr!("cli-unknown", word = rest[2..].join(" "))),
                };
                Self::Key(Key::Volume(if way == "up" { step } else { -step }, most))
            }
            ["volume", "mute"] => Self::Key(Key::Mute),
            [
                light @ ("brightness" | "keyboard"),
                way @ ("up" | "down"),
                ref rest @ ..,
            ] => {
                let step = match *rest {
                    [] => STEP,
                    [step] => percentage(step)?,
                    _ => bail!(tr!("cli-unknown", word = rest[1..].join(" "))),
                };
                let step = if way == "up" { step } else { -step };
                Self::Key(if light == "brightness" {
                    Key::Brightness(step)
                } else {
                    Key::Keyboard(step)
                })
            }
            ["hud", kind, percent, ref rest @ ..] => Self::Hud(hud(kind, percent, rest)?),
            _ => bail!(
                "{}\n\n{}",
                tr!("cli-unknown", word = line),
                tr!("cli-commands")
            ),
        })
    }
}

fn percentage(text: &str) -> Result<f64> {
    let value: u16 = text
        .parse()
        .with_context(|| tr!("cli-no-percentage", value = text))?;
    Ok(f64::from(value) / 100.)
}

fn hud(kind: &str, percent: &str, rest: &[&str]) -> Result<Hud> {
    let kind = match kind {
        "volume" => HudKind::Volume,
        "brightness" => HudKind::Brightness,
        "keyboard" => HudKind::Keyboard,
        "charging" => HudKind::Charging,
        "unplugged" => HudKind::Unplugged,
        "low-battery" => HudKind::LowBattery,
        "low-power" => HudKind::LowPower,
        "headphones" => HudKind::Headphones,
        "low-headphones" => HudKind::LowHeadphones,
        "focus" => HudKind::Focus,
        "copied" => HudKind::Copied,
        "screenshot" => HudKind::Screenshot,
        _ => bail!(tr!("cli-no-hud", kind = kind)),
    };
    let mut hud = Hud::new(kind, percentage(percent)?);
    hud.off = match rest {
        [] => false,
        ["files"] if kind == HudKind::Copied => {
            hud.copied = Copied::Files;
            false
        }
        ["picture"] if kind == HudKind::Copied => {
            hud.copied = Copied::Picture;
            false
        }
        ["muted" | "off"] => true,
        _ => bail!(tr!("cli-unknown", word = rest.join(" "))),
    };
    hud.low = matches!(kind, HudKind::LowBattery | HudKind::LowHeadphones);
    match kind {
        HudKind::Headphones | HudKind::LowHeadphones => hud.pods = Some(Pods::Pro),
        HudKind::Focus => (hud.icon, hud.color) = (Some(Icon::Moon), INDIGO),
        _ => {}
    }
    Ok(hud)
}

fn path() -> Result<PathBuf> {
    let folder = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    // Of the display, so that one in a nested niri does not take over.
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
    let display = display.rsplit('/').next().unwrap_or_default().to_owned();
    Ok(PathBuf::from(folder).join(format!("linux-island.{display}.sock")))
}

pub fn send(line: &str) -> Result<()> {
    line.parse::<Command>()?;
    let mut s = UnixStream::connect(path()?).with_context(|| tr!("cli-not-running"))?;
    writeln!(s, "{line}")?;
    Ok(())
}

/// Calls `got` in a thread for each command, until it returns `false`.
pub fn serve(got: impl Fn(Command) -> bool + Send + 'static) -> Result<()> {
    let path = path()?;
    if UnixStream::connect(&path).is_ok() {
        bail!(tr!("cli-running"));
    }
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let listener = UnixListener::bind(&path)?;
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            // One that connects and says nothing must not stop the others.
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(1)));
            for line in BufReader::new(s).lines().map_while(Result::ok) {
                match line.parse() {
                    Ok(c) if !got(c) => return,
                    Ok(_) => {}
                    Err(e) => eprintln!("{e}"),
                }
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_commands() {
        let Ok(Command::Hud(h)) = "hud volume 40 muted".parse() else {
            panic!("not a HUD");
        };
        assert!(h.off && (h.value - 0.4).abs() < 1e-9);
        let Ok(Command::Key(Key::Volume(step, most))) = "volume down 5 140".parse() else {
            panic!("not a key");
        };
        assert_eq!((step, most), (-0.05, 1.4));
        assert!("keyboard up".parse::<Command>().is_ok());
        for bad in [
            "",
            "hud",
            "hud volume x",
            "hud volume 1 loud",
            "volume",
            "volume left",
            "brightness up x",
            "dance",
        ] {
            assert!(bad.parse::<Command>().is_err(), "{bad}");
        }
    }
}
