//! `render`: views and animations as pictures, to look at them without a display.

use crate::agenda::Customs;
use crate::capture::User;
use crate::card::{Card, Face, Sort};
use crate::clipboard::Copied;
use crate::command::Command;
use crate::config::{Config, ControlChoice, HudStyle, ProgressStyle};
use crate::draw::Painter;
use crate::island::{
    Action, Artwork, Control, Hud, HudKind, Island, Live, Options, Place, Rect, SURFACE, Sound,
};
use crate::player::Player;
use crate::privacy::{Log, Part, Sensor, Using};
use anyhow::{Context, Result};
use jiff::{Timestamp, tz::TimeZone};
use skia_safe::{Canvas, Color, EncodedImageFormat, surfaces};
use std::path::Path;

mod calendar;

const SCALE: f32 = 2.;

fn island() -> Island {
    let mut i = Island::new(Options::default());
    i.set_media(Player::demo().media());
    run(&mut i, 5.);
    i
}

fn run(i: &mut Island, seconds: f64) {
    for _ in 0..(seconds * 120.).round() as u32 {
        i.advance(i.now + 1. / 120.);
    }
}

fn picture(path: &Path, rows: i32, draw: impl FnMut(&Canvas, i32)) -> Result<()> {
    high_picture(path, rows, 220, draw)
}

fn high_picture(path: &Path, rows: i32, h: i32, mut draw: impl FnMut(&Canvas, i32)) -> Result<()> {
    let w = SURFACE.0 as i32;
    let size = (w * SCALE as i32, h * rows * SCALE as i32);
    let mut s = surfaces::raster_n32_premul(size).context("no memory")?;
    let c = s.canvas();
    c.clear(Color::from_rgb(92, 112, 140));
    c.scale((SCALE, SCALE));
    for row in 0..rows {
        c.save();
        c.translate((w as f32 / 2., (row * h) as f32));
        draw(c, row);
        c.restore();
    }
    let png = s
        .image_snapshot()
        .encode(None, EncodedImageFormat::PNG, None)
        .context("no PNG")?;
    std::fs::write(path, png.as_bytes())?;
    println!("{}", path.display());
    Ok(())
}

pub fn all(folder: &Path, font: &str) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    crate::lock::pictures(folder)?;
    let mut painter = Painter::new(font);
    calendar::all(folder, &mut painter)?;
    let hud = |kind, value, off| Hud {
        off,
        ..Hud::new(kind, value)
    };
    picture(&folder.join("views.png"), 9, |c, row| {
        let mut i = island();
        let mut after = 1.;
        match row {
            0 => i = Island::new(Options::default()),
            1 => {}
            2 => i.peek(),
            3 => i.show_hud(hud(HudKind::Volume, 0.6, false)),
            4 => i.show_hud(hud(HudKind::Volume, 0.9, true)),
            5 => i.show_hud(hud(HudKind::Brightness, 0.8, false)),
            6 => {
                i.pointer_moved((0., 5.));
                for _ in 0..12 {
                    i.swiped(5., 0.);
                }
                after = 0.4;
            }
            7 => i.pointer_moved((105., 10.)),
            _ => i.open(),
        }
        run(&mut i, after);
        painter.draw(c, &i);
    })?;
    picture(&folder.join("huds.png"), 9, |c, row| {
        let mut i = Island::new(Options::default());
        let line = [
            "volume 100",
            "keyboard 30",
            "charging 64",
            "charging 100",
            "low-battery 9",
            "low-power 42",
            "headphones 72",
            "focus 100",
            "focus 0 off",
        ][row as usize];
        if let Ok(Command::Hud(h)) = format!("hud {line}").parse() {
            i.show_hud(h);
        }
        run(&mut i, 1.);
        painter.draw(c, &i);
    })?;
    // What the user has just done, a moment after it came and then at rest.
    picture(&folder.join("small.png"), 8, |c, row| {
        let mut i = Island::new(Options {
            pill: row == 7,
            real_notch: row != 7,
            ..Options::default()
        });
        let place = |at, name: &str| Hud {
            word: name.into(),
            place: Place {
                at,
                count: 5,
                used: 0b1011,
            },
            ..Hud::new(HudKind::Workspace, f64::from(at))
        };
        match row {
            0 => i.show_hud(Hud::new(HudKind::Copied, 0.)),
            1 | 2 | 7 => i.show_hud(Hud {
                copied: [Copied::Files, Copied::Picture][usize::from(row == 2)],
                ..Hud::new(HudKind::Copied, 0.)
            }),
            3 => i.show_hud(Hud::new(HudKind::Screenshot, 0.)),
            4 => i.show_hud(place(1, "web")),
            5 => i.show_hud(Hud {
                word: "AR".into(),
                ..Hud::new(HudKind::Layout, 0.)
            }),
            _ => i.show_hud(Hud::new(HudKind::Unplugged, 0.6)),
        }
        run(&mut i, if row == 0 { 0.42 } else { 1. });
        if row == 4 {
            i.show_hud(place(2, "3"));
            run(&mut i, 0.1);
        }
        painter.draw(c, &i);
    })?;
    picture(&folder.join("cards.png"), 11, |c, row| {
        let mut i = Island::new(Options {
            pill: row == 6,
            real_notch: row != 6,
            ..Options::default()
        });
        let card = |sort| Card {
            sort,
            id: 9,
            picture: Some(Artwork {
                id: 9,
                bytes: crate::draw::sample_picture(9),
            }),
            mark: Default::default(),
            clock: None,
            aspect: 1.6,
            over: String::new(),
            title: String::new(),
            text: String::new(),
            lines: 0,
            progress: None,
            ends: Default::default(),
            buttons: crate::shots::BUTTONS.map(Face::Sign).into(),
            rows: vec![],
        };
        let download = Card {
            title: "Lantern Valley".into(),
            text: "Downloading · 24.1 MB/s".into(),
            lines: 1,
            progress: Some(0.42),
            ends: ["4.2 of 10.1 GB".into(), "4 min left".into()],
            buttons: vec![],
            ..card(Sort::App("steam"))
        };
        let note = Card {
            over: "Messages".into(),
            title: "Mona".into(),
            text: "The train leaves at six, so let us meet at the station a little before \
                   that. I have the tickets and something to eat for all of us."
                .into(),
            lines: 2,
            buttons: vec![
                Face::Text("Reply".into()),
                Face::Text("Mark as read".into()),
            ],
            ..card(Sort::Note)
        };
        match row {
            0 | 1 | 6 => {
                i.offer = Some(card(Sort::Screenshot));
                i.show_hud(Hud::new(HudKind::Screenshot, 1.));
                run(&mut i, 1.);
                if row > 0 {
                    i.pointer_moved((20., 10.));
                    run(&mut i, 1.);
                    i.pointer_moved((-120., 190.));
                }
                if row == 6 {
                    i.card_did(1);
                }
            }
            7 | 8 => {
                let recording = Card {
                    over: "OBS Studio".into(),
                    title: "Recording".into(),
                    text: "Gameplay".into(),
                    picture: None,
                    mark: crate::card::Mark::Record,
                    clock: Some(crate::card::Clock {
                        seconds: 754.,
                        at: 0.,
                        runs: true,
                    }),
                    progress: None,
                    ends: Default::default(),
                    buttons: vec![Face::Text("Pause".into()), Face::Text("Stop".into())],
                    ..download
                };
                i.set_download(Some(recording), true);
                run(&mut i, 2.);
                if row == 8 {
                    i.open();
                }
            }
            9 | 10 => {
                let unknown = Card {
                    over: "Brave".into(),
                    title: "New download".into(),
                    text: "142 MB · 20.5 MB/s".into(),
                    picture: None,
                    progress: None,
                    ends: ["142\u{a0}MB".into(), String::new()],
                    ..download
                };
                i.set_download(Some(unknown), true);
                run(&mut i, 2.);
                if row == 10 {
                    i.open();
                }
            }
            2 | 3 => {
                i.set_download(Some(download), false);
                run(&mut i, 2.);
                if row == 3 {
                    i.open();
                }
            }
            _ => i.show_card(
                if row == 4 {
                    note
                } else {
                    Card {
                        buttons: vec![],
                        picture: None,
                        ..note
                    }
                },
                5.,
            ),
        }
        run(&mut i, 0.8);
        painter.draw(c, &i);
    })?;
    let airdrops = crate::airdrop::samples();
    for (name, height, opens) in [("airdrop", 220, false), ("airdrop-open", 320, true)] {
        let path = folder.join(format!("{name}.png"));
        high_picture(&path, airdrops.len() as i32, height, |c, row| {
            let mut i = Island::new(Options {
                real_notch: true,
                ..Options::default()
            });
            i.set_download(Some(airdrops[row as usize].clone()), true);
            run(&mut i, 2.);
            if opens {
                i.open();
                run(&mut i, 1.3);
            }
            painter.draw(c, &i);
        })?;
    }
    // What records the user.
    picture(&folder.join("live.png"), 5, |c, row| {
        let mut i = Island::new(Options {
            pill: row == 4,
            real_notch: row != 4,
            ..Options::default()
        });
        if row > 1 {
            i.set_media(Player::demo().media());
        }
        i.set_live(Live {
            microphone: row != 1,
            camera: row > 1,
            screen: row > 0,
        });
        run(&mut i, 5.);
        if row == 3 {
            i.open();
            run(&mut i, 1.);
        }
        painter.draw(c, &i);
    })?;
    // Who it is.
    high_picture(&folder.join("privacy.png"), 4, 300, |c, row| {
        let mut i = Island::new(Options {
            pill: row == 2,
            real_notch: row != 2,
            ..Options::default()
        });
        let at =
            |minutes: i64| Timestamp::from_second(1_800_000_000 + minutes * 60).unwrap_or_default();
        let using = |names: &[&str], part| {
            let using = |name: &&str| Using {
                key: (*name).to_owned(),
                user: User {
                    name: (*name).to_owned(),
                    process: (*name != "?").then_some(1),
                },
                part,
            };
            names.iter().map(using).collect::<Vec<_>>()
        };
        let mut log = Log::default();
        log.starts(at(0));
        let early: &[&str] = if row == 3 {
            &["A", "B", "C", "D", "E", "F", "G"]
        } else {
            &["Brave", "Sound Recorder"]
        };
        log.follow(Sensor::Microphone, using(early, Part::Any), at(0));
        if row != 3 {
            log.follow(Sensor::Microphone, using(&["Brave"], Part::Any), at(7));
            log.follow(Sensor::Camera, using(&["Brave"], Part::Any), at(64));
            log.follow(
                Sensor::Screen,
                using(&["OBS Studio"], Part::Display),
                at(70),
            );
        }
        if row == 1 {
            log.follow(Sensor::Screen, using(&["?"], Part::Window), at(71));
        }
        i.agenda.set_clock(0., at(75));
        let card = log.card(at(75), Customs::here(), &TimeZone::UTC);
        i.set_privacy(card);
        i.set_live(Live {
            microphone: true,
            camera: row != 3,
            screen: row != 3,
        });
        run(&mut i, 2.);
        if let Some(live) = i.live_at() {
            let (x, y) = live.middle();
            i.pointer_moved((x, y + i.options.top()));
            i.button_down();
            i.button_up();
        }
        run(&mut i, 1.);
        i.pointer_moved((0., 75.));
        run(&mut i, 0.5);
        painter.draw(c, &i);
    })?;
    // The styles that can be chosen.
    picture(&folder.join("styles.png"), 11, |c, row| {
        let mut config = Config::default();
        let mut open = false;
        let mut hud = None;
        match row {
            0 => {
                config.volume_progress_style = HudStyle::Accent;
                config.show_volume_percentage = true;
                hud = Some(Hud::new(HudKind::Volume, 0.6));
            }
            1 | 2 => {
                config.volume_progress_style = HudStyle::Stylized;
                config.hide_volume_label = true;
                hud = Some(Hud::new(HudKind::Volume, [0.5, 0.95][row as usize - 1]));
            }
            3 => {
                config.brightness_progress_style = HudStyle::Stylized;
                hud = Some(Hud::new(HudKind::Brightness, 0.7));
            }
            4 => (config.progress_style, open) = (ProgressStyle::Color, true),
            5 => {
                config.progress_style = ProgressStyle::Gradient;
                config.control_choice = ControlChoice::Repeat;
                open = true;
            }
            6 => (config.control_choice, open) = (ControlChoice::CopyLink, true),
            7 => config.disable_waveform = true,
            9 | 10 => {
                config.volume_progress_style = HudStyle::Stylized;
                config.show_volume_percentage = true;
                hud = Some(Hud {
                    off: true,
                    switched: true,
                    icon: (row == 10).then_some(crate::icons::Icon::Headphones),
                    ..Hud::new(HudKind::Volume, 0.65)
                });
            }
            _ => config.replace_waveform_during_focus = true,
        }
        let mut i = Island::new(Options {
            config,
            ..Options::default()
        });
        let mut media = Player::demo().media();
        if let Some(m) = &mut media {
            m.shuffle = Some(true);
            m.repeat = Some(crate::mpris::Repeat::One);
        }
        i.set_media(media);
        i.set_focus(row == 8);
        i.set_sound(Sound {
            volume: 0.4,
            known: true,
            ..Sound::default()
        });
        run(&mut i, 5.);
        if open {
            i.open();
        }
        if let Some(h) = hud {
            i.show_hud(h);
        }
        run(&mut i, 1.);
        if row == 4 {
            i.pointer_moved(i.control(Control::Output).middle());
            i.button_down();
            i.button_up();
            i.pointer_moved((0., 60.));
            run(&mut i, 1.);
        }
        painter.draw(c, &i);
    })?;
    picture(&folder.join("pill.png"), 9, |c, row| {
        let mut i = Island::new(Options {
            notch: (74., 24.5),
            real_notch: false,
            pill: true,
            config: Config::default(),
        });
        run(&mut i, [0.1, 0.45].get(row as usize).copied().unwrap_or(2.));
        let line = match row {
            0..=2 => None,
            5 => Some("volume 70"),
            6 => Some("charging 64"),
            7 => Some("headphones 72"),
            8 => Some("focus 100"),
            _ => {
                i.set_media(Player::demo().media());
                None
            }
        };
        if let Some(Ok(Command::Hud(h))) = line.map(|l| format!("hud {l}").parse()) {
            i.show_hud(h);
        }
        if row > 2 {
            run(&mut i, 2.);
        }
        if row == 4 {
            i.open();
        }
        if row > 2 && row < 5 {
            run(&mut i, 1.);
        }
        if row == 5 {
            i.show_hud(Hud::new(HudKind::Volume, 0.7));
            run(&mut i, 0.5);
        }
        painter.draw(c, &i);
    })?;
    // Each row is another one, each column half a second later.
    picture(&folder.join("pods.png"), 2, |c, row| {
        let mut model = crate::pods::Model::default();
        use crate::pods::Pods;
        if row == 1 {
            return;
        }
        for (y, pods) in [Pods::Earbuds, Pods::Pro, Pods::OverEars]
            .into_iter()
            .enumerate()
        {
            for x in 0..8 {
                let at = Rect::new(f64::from(x) * 80. - 320., y as f64 * 85., 80., 80.);
                c.draw_rect(
                    skia_safe::Rect::from_xywh(at.x as f32, at.y as f32, 80., 85.),
                    &skia_safe::Paint::default(),
                );
                model.draw(c, pods, at, f64::from(x) * 0.75);
            }
        }
    })?;
    // Each row is 50 ms later.
    let mut i = island();
    picture(&folder.join("open.png"), 8, |c, row| {
        if row == 0 {
            i.open();
        }
        run(&mut i, 0.05);
        painter.draw(c, &i);
    })?;
    picture(&folder.join("close.png"), 8, |c, row| {
        if row == 0 {
            run(&mut i, 2.);
            i.close();
        }
        run(&mut i, 0.05);
        painter.draw(c, &i);
    })?;
    let mut i = island();
    i.show_hud(hud(HudKind::Volume, 0.6, false));
    picture(&folder.join("hud.png"), 10, |c, _| {
        run(&mut i, 0.07);
        painter.draw(c, &i);
    })?;
    let mut player = Player::demo();
    let mut i = island();
    i.open();
    run(&mut i, 2.);
    picture(&folder.join("next.png"), 8, |c, row| {
        if row == 0 {
            let next = Control::Next;
            i.pointer_moved(i.control(next).middle());
            i.button_down();
            i.button_up();
            player.act(Action::Press(next), i.now);
            i.set_media(player.media());
        }
        run(&mut i, 0.05);
        painter.draw(c, &i);
    })
}
