//! Pictures of the calendar, with invented events.

use super::{picture, run};
use crate::agenda::{Customs, Housing, Item, Live, Options, Page, Sky};
use crate::calendar::{Kind, Meeting, Service};
use crate::config::{Config, IdleActivity};
use crate::draw::Painter;
use crate::i18n;
use crate::island::{Island, Options as Around};
use crate::player::Player;
use crate::weather::Condition;
use anyhow::Result;
use jiff::{SignedDuration, Timestamp, ToSpan, civil::DateTime, tz::TimeZone};
use std::path::Path;
use std::sync::Arc;

const BLUE: [u8; 3] = [64, 156, 255];
const GREEN: [u8; 3] = [99, 218, 56];
const ORANGE: [u8; 3] = [255, 159, 10];
const PURPLE: [u8; 3] = [191, 90, 242];

fn at(day: i8, hour: i8, minute: i8) -> Timestamp {
    let time = DateTime::constant(2027, 1, 15, hour, minute, 0, 0) + i64::from(day).days();
    time.to_zoned(TimeZone::UTC).expect("a time").timestamp()
}

/// The first title is English, the second one Arabic.
fn item(title: [&str; 2], color: [u8; 3], start: Timestamp, minutes: i64) -> Item {
    let title = title[usize::from(i18n::language().right_to_left)];
    Item {
        id: format!("{title}{start}"),
        calendar: format!("{color:?}"),
        color,
        kind: Kind::Regular,
        title: title.into(),
        start,
        end: start + SignedDuration::from_mins(minutes),
        all_day: false,
        place: String::new(),
        meeting: None,
    }
}

fn all_day(title: [&str; 2], color: [u8; 3], day: i8, kind: Kind) -> Item {
    Item {
        all_day: true,
        kind,
        ..item(title, color, at(day, 0, 0), 1440)
    }
}

fn with_place(mut item: Item, place: [&str; 2]) -> Item {
    item.place = place[usize::from(i18n::language().right_to_left)].into();
    item
}

fn with_meeting(mut item: Item) -> Item {
    item.meeting = Some(Meeting {
        service: Service::GoogleMeet,
        url: "https://meet.google.com/abc-defg-hij".into(),
    });
    item
}

fn today() -> Vec<Item> {
    vec![
        all_day(
            ["Lena's birthday", "عيد ميلاد لينا"],
            PURPLE,
            0,
            Kind::Birthday,
        ),
        with_meeting(item(
            ["Design review", "مراجعة التصميم"],
            BLUE,
            at(0, 10, 30),
            45,
        )),
        item(["Lunch with Omar", "غداء مع عمر"], GREEN, at(0, 13, 0), 60),
        item(
            ["Write the report", "كتابة التقرير"],
            BLUE,
            at(0, 15, 0),
            90,
        ),
    ]
}

fn later() -> Vec<Item> {
    vec![
        with_place(
            item(["Dentist", "طبيب الأسنان"], ORANGE, at(1, 9, 0), 30),
            ["12 Harbour Street", "١٢ شارع الميناء"],
        ),
        item(
            [
                "Planning for the next quarter of the year",
                "التخطيط للربع القادم من السنة",
            ],
            BLUE,
            at(3, 11, 0),
            60,
        ),
        all_day(["Spring holiday", "عطلة الربيع"], GREEN, 3, Kind::Holiday),
    ]
}

fn full() -> Vec<Item> {
    let mut items = today();
    for (i, color) in [GREEN, ORANGE, PURPLE, BLUE].into_iter().enumerate() {
        let hour = 17 + i as i8;
        items.push(item(
            ["Call back", "معاودة الاتصال"],
            color,
            at(0, hour, 0),
            30,
        ));
        items.push(all_day(
            ["Trade fair", "معرض تجاري"],
            color,
            0,
            Kind::Regular,
        ));
    }
    items.extend(later());
    items
}

fn island(items: Vec<Item>, housing: Housing, change: impl FnOnce(&mut Config)) -> Island {
    let mut config = Config {
        enable_calendar: true,
        idle_activity: IdleActivity::Calendar,
        show_weather_on_empty_day: true,
        ..Config::default()
    };
    change(&mut config);
    let mut i = Island::new(Around {
        real_notch: housing == Housing::Notch,
        pill: housing == Housing::Pill,
        config,
        ..Around::default()
    });
    // Not as on this computer, but as where the language is from.
    let arabic = i18n::language().right_to_left;
    i.agenda.set_options(Options {
        customs: Customs::of(if arabic { "ar_EG" } else { "en_US" }),
        zone: TimeZone::UTC,
        ..i.agenda.options().clone()
    });
    i.agenda.set_clock(0., at(0, 9, 41));
    i.agenda.set_events(items);
    i
}

fn live(i: &mut Island, running: bool, music: bool) {
    let item = today().swap_remove(1);
    let live = Live {
        item: Arc::new(item),
        running,
        left: if running { 1130. } else { 290. },
        progress: if running { 0.58 } else { 0.67 },
    };
    if music {
        i.set_media(Player::demo().media());
    }
    i.agenda.set_live(Some(live), music);
}

pub fn all(folder: &Path, painter: &mut Painter) -> Result<()> {
    let sky = |condition, day| Some(Sky { condition, day });
    picture(&folder.join("calendar.png"), 10, |c, row| {
        let mut all = today();
        all.extend(later());
        let (items, housing) = match row {
            0 | 7 => (all, Housing::Notch),
            1..=3 => (all, Housing::Simulated),
            4 => (later(), Housing::Simulated),
            5 => (vec![], Housing::Notch),
            6 => (full(), Housing::Simulated),
            8 => (vec![], Housing::Simulated),
            _ => (all, Housing::Pill),
        };
        let duo = matches!(row, 7 | 8);
        let mut i = island(items, housing, |c| {
            c.always_show_month_view = matches!(row, 2 | 3);
            c.use_event_indicators = matches!(row, 2 | 3);
            if duo {
                c.idle_activity = IdleActivity::Duo;
                c.force_enable_activity = true;
            }
        });
        if duo {
            i.set_media(Player::demo().media());
        }
        i.agenda.set_sky(sky(Condition::PartlyCloudy, true));
        run(&mut i, 1.);
        i.open();
        run(&mut i, 2.);
        if row == 3 {
            i.agenda.select(jiff::civil::date(2027, 1, 18));
            run(&mut i, 2.);
        }
        painter.draw(c, &i);
    })?;
    picture(&folder.join("activity.png"), 7, |c, row| {
        let mut i = island(vec![], Housing::Notch, |c| c.use_calendar_color = row == 2);
        live(&mut i, matches!(row, 1 | 4 | 6), (2..5).contains(&row));
        run(&mut i, 2.);
        if row >= 4 {
            i.peek();
        }
        run(&mut i, 1.5);
        painter.draw(c, &i);
    })?;
    // A prayer comes, has begun, with its name, and with music.
    picture(&folder.join("prayer.png"), 4, |c, row| {
        let mut i = island(vec![], Housing::Notch, |_| {});
        let music = row == 3;
        if music {
            i.set_media(Player::demo().media());
        }
        let mut item = today().swap_remove(1);
        item.kind = crate::calendar::Kind::Prayer;
        item.color = [52, 211, 153];
        item.title = crate::i18n::with("prayer-maghrib", None);
        let live = Live {
            item: Arc::new(item),
            running: false,
            left: if row == 1 { 0. } else { 290. },
            progress: 0.67,
        };
        i.agenda.set_live(Some(live), music);
        run(&mut i, 2.);
        if row == 2 {
            i.peek();
        }
        run(&mut i, 1.5);
        painter.draw(c, &i);
    })?;
    // Each row is another one, each column another weather.
    picture(&folder.join("weather.png"), 1, |c, _| {
        use Condition::*;
        let all = [
            Clear,
            PartlyCloudy,
            Cloudy,
            Foggy,
            Drizzle,
            Rain,
            HeavyRain,
            Sleet,
            Snow,
            Thunderstorms,
            Unknown,
        ];
        c.clear(skia_safe::Color::BLACK);
        for (y, day) in [(40., true), (110., false)] {
            for (x, condition) in all.into_iter().enumerate() {
                c.save();
                c.translate((x as f32 * 60. - 300., y));
                crate::icons_weather::weather(c, Sky { condition, day }, 48.);
                c.restore();
            }
        }
    })?;
    // Another day is selected, and each row is 60 ms later. The same for another page.
    for (name, turns) in [("select.png", false), ("turn.png", true)] {
        let mut all = today();
        all.extend(later());
        let mut i = island(all, Housing::Simulated, |c| {
            c.always_show_month_view = true;
        });
        i.set_media(Player::demo().media());
        i.open();
        i.agenda.open(Page::Calendar);
        run(&mut i, 2.);
        picture(&folder.join(name), 8, |c, row| {
            if row == 1 && turns {
                i.agenda.turn(Page::Duo);
            } else if row == 1 {
                i.agenda.select(jiff::civil::date(2027, 1, 18));
            }
            run(&mut i, 0.06);
            painter.draw(c, &i);
        })?;
    }
    Ok(())
}
