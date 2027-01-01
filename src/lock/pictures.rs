//! For `render`: the lock screen without locking anything.

use super::auth::{Answer, Finger};
use super::background::Background;
use super::keyboard::Keyboard;
use super::power::Choice;
use super::prompt::{Key, Prompt};
use super::view::{Painter, Sky, Style, View, Widget};
use super::{Options, background};
use crate::icons::Icon;
use crate::island::{Hud, HudKind, Sound};
use crate::player::Player;
use anyhow::{Context, Result};
use skia_safe::{Color, EncodedImageFormat, surfaces};
use std::{path::Path, sync::mpsc, time::Duration};

const SIZE: (i32, i32) = (1344, 873);

pub fn draw(folder: &Path) -> Result<()> {
    let (say, hear) = mpsc::channel();
    background::load(None, move |b| drop(say.send(b)));
    let wallpaper = hear
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or(Background::Plain(Color::from_rgb(99, 98, 168)));
    for (name, style, what) in [
        ("lock-empty", Style::Glass, 0),
        ("lock-glass", Style::Glass, 1),
        ("lock-clear", Style::Clear, 2),
        ("lock-frosted", Style::Frosted, 3),
        ("lock-open", Style::Glass, 4),
        ("lock-volume", Style::Glass, 5),
        ("lock-hud", Style::Glass, 6),
        ("lock-hud-battery", Style::Glass, 7),
        ("lock-plain", Style::Glass, 8),
        ("lock-field", Style::Glass, 9),
        ("lock-power", Style::Glass, 10),
        ("lock-typed", Style::Glass, 11),
        ("lock-revealed", Style::Glass, 12),
        ("lock-revealed-long", Style::Glass, 13),
    ] {
        let mut options = Options {
            style,
            ..Options::default()
        };
        options.config.show_volume_control = what == 5;
        options.config.enable_lock_screen = what != 8;
        let mut view = View::new(&options);
        let (mut prompt, mut keyboard) = (Prompt::new(), Keyboard::new());
        if what > 10 {
            keyboard.pretend("us,ara", what == 12, what != 12);
        }
        let mut now = 0.;
        let run = |view: &mut View, now: &mut f64, seconds: f64| {
            for _ in 0..(seconds * 120.) as u32 {
                *now += 1. / 120.;
                view.advance(*now);
            }
        };
        run(&mut view, &mut now, 1.);
        if (1..8).contains(&what) {
            view.set_media(Player::demo().media(), now);
            view.set_widgets(vec![
                Widget::Battery { minutes: 65 },
                Widget::Device {
                    icon: Icon::Headphones,
                    percent: Some(80),
                },
                Widget::Focus {
                    icon: Icon::Moon,
                    name: "Work".into(),
                },
                Widget::Event {
                    start: "10:30".into(),
                    title: "Standup".into(),
                },
                match what {
                    1 => Widget::Umbrella { chance: Some(40) },
                    2 => Widget::Sun {
                        rises: true,
                        time: "6:52".into(),
                    },
                    _ => Widget::Weather {
                        sky: [Sky::PartlyCloudy, Sky::Rain][what % 2],
                        night: false,
                        degrees: 21,
                    },
                },
            ]);
        }
        view.set_sound(
            Sound {
                volume: 0.4,
                known: true,
                ..Sound::default()
            },
            now,
        );
        match what {
            6 => view.show_hud(Hud::new(HudKind::Volume, 0.4), now),
            7 => view.show_hud(Hud::new(HudKind::Charging, 0.72), now),
            _ => {}
        }
        prompt.finger(Finger::Ready, now);
        if what == 2 || what == 3 {
            prompt.key(Key::Type, b"secret", now);
        }
        if what == 3 {
            prompt.key(Key::Enter, b"", now);
            prompt.answer(1, Answer::No(None), now);
        }
        if what == 9 {
            // So that the line in it is there after the next 1.5 seconds.
            prompt.key(Key::Enter, b"", now + 0.2);
        }
        if what > 10 {
            let text = ["Example-7", "مثال", "a long example of a password"][what - 11];
            prompt.key(Key::Type, text.as_bytes(), now + 0.2);
        }
        if what > 11 {
            prompt.reveal(now + 0.2);
        }
        if what == 10 {
            view.power.press(Choice::ShutDown, now);
        }
        view.show(&prompt, &keyboard, now);
        run(&mut view, &mut now, 1.5);
        if what == 4 {
            view.open(now);
            run(&mut view, &mut now, 0.12);
        }
        let mut surface =
            surfaces::raster_n32_premul((SIZE.0 * 2, SIZE.1 * 2)).context("no memory")?;
        let mut painter = Painter::new("Inter");
        painter.set_background(wallpaper.clone());
        surface.canvas().scale((2., 2.));
        let size = (f64::from(SIZE.0), f64::from(SIZE.1));
        painter.draw(surface.canvas(), &view, size, 2.);
        let png = surface
            .image_snapshot()
            .encode(None, EncodedImageFormat::PNG, None)
            .context("no PNG")?;
        let path = folder.join(name).with_extension("png");
        std::fs::write(&path, png.as_bytes())?;
        println!("{}", path.display());
    }
    Ok(())
}
