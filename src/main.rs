//! A Dynamic Island for Wayland compositors with the layer shell, made for niri.

mod agenda;
mod airdrop;
mod alarm;
mod apps;
mod audio;
mod azan;
mod browser;
mod calendar;
mod capture;
mod card;
mod clipboard;
mod command;
mod config;
mod desktop;
mod devices;
mod diary;
mod draw;
mod focus;
mod gesture;
mod gpu;
mod i18n;
mod icons;
mod icons_weather;
mod island;
mod keys;
mod lock;
mod mpris;
mod niri;
mod notes;
mod notices;
mod notify;
mod obs;
mod player;
mod pods;
mod power;
mod prayer;
mod privacy;
mod raise;
mod render;
mod screen;
mod shots;
mod sound;
mod spectrum;
mod spring;
mod squeeze;
mod steam;
mod torrents;
mod waveform;
mod weather;

use anyhow::{Context, Result, bail};
use player::Player;

fn main() -> Result<()> {
    // Each thread would get a part of the heap of its own, which takes 2 MB where the kernel gives
    // memory in large pages, and the services need only a little.
    // SAFETY: there is no other thread yet.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) };
    let mut given = desktop::Given::default();
    let (mut font, mut player) = (String::from("Inter"), Player::none());
    let args: Vec<_> = std::env::args().skip(1).collect();
    // First of all, as the other options can have something to say.
    if let Some(at) = args.iter().position(|a| a == "--language")
        && let Some(code) = args.get(at + 1)
    {
        i18n::start(i18n::find(code).with_context(|| {
            let codes: Vec<_> = i18n::LANGUAGES.iter().map(|l| l.code).collect();
            tr!(
                "cli-no-language",
                value = code.as_str(),
                languages = codes.join(", ")
            )
        })?);
    }
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        let mut value = || {
            args.next()
                .with_context(|| tr!("cli-needs-value", option = a.as_str()))
        };
        match a.as_str() {
            "--version" => {
                println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                println!("{}\n\n{}", tr!("cli-help"), tr!("cli-commands"));
                return Ok(());
            }
            "lock" => std::process::exit(lock::main(&args.collect::<Vec<_>>())?.into()),
            "msg" => return command::send(&args.collect::<Vec<_>>().join(" ")),
            "render" => return render::all(value()?.as_ref(), &font),
            "--demo" => player = Player::demo(),
            "--font" => font = value()?,
            "--language" => drop(value()?),
            "--hover" => given.hover = true,
            "--simulated" => given.simulated = true,
            "--reverse" => given.reverse = true,
            "--notch" => {
                let v = value()?;
                let notch = v
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                    .filter(|&(w, h)| (40.0..=400.).contains(&w) && (16.0..=80.).contains(&h))
                    .with_context(|| tr!("cli-no-size", value = v.as_str()))?;
                given.notch = Some(notch);
            }
            _ => bail!("{}\n\n{}", tr!("cli-unknown", word = a), tr!("cli-help")),
        }
    }
    desktop::run(given, &font, player)
}
