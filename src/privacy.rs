//! Who uses the microphone, the camera and the screen, and since when. It is only kept in memory.

use crate::agenda::Customs;
use crate::capture::User;
use crate::card::{Card, ROWS, Row, Sort};
use crate::tr;
use jiff::{SignedDuration, Timestamp, tz::TimeZone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensor {
    Microphone,
    Camera,
    Screen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Part {
    /// Of the screen, if it is not known which. All of the other two.
    #[default]
    Any,
    Display,
    Window,
}

/// What goes on now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Using {
    /// The same as long as it goes on.
    pub key: String,
    pub user: User,
    pub part: Part,
}

impl Using {
    pub fn of(user: &User) -> Self {
        Self {
            key: user.name.clone(),
            user: user.clone(),
            part: Part::Any,
        }
    }
}

#[derive(Clone, Debug)]
struct Use {
    sensor: Sensor,
    what: Using,
    since: Timestamp,
    /// It may have begun before that.
    early: bool,
    until: Option<Timestamp>,
}

/// What is already there when we begin to look comes in this time.
const FIRST_LOOK: SignedDuration = SignedDuration::from_secs(3);
/// So many that have ended are kept, and shown.
const KEPT: usize = 20;
const RECENT: usize = 3;
const OLD: SignedDuration = SignedDuration::from_hours(12);

#[derive(Debug, Default)]
pub struct Log {
    /// From now on a beginning is one.
    sure: Option<Timestamp>,
    uses: Vec<Use>,
}

impl Log {
    /// Something begins to look for them.
    pub fn starts(&mut self, at: Timestamp) {
        self.sure = Some(at + FIRST_LOOK);
    }

    /// Nobody looks any more, so it is not known when they end.
    pub fn forget(&mut self, sensor: Sensor) {
        self.uses
            .retain(|u| u.sensor != sensor || u.until.is_some());
    }

    /// These are all that use it now.
    pub fn follow(&mut self, sensor: Sensor, now: Vec<Using>, at: Timestamp) {
        for u in self.uses.iter_mut().filter(|u| u.sensor == sensor) {
            if u.until.is_none() && !now.iter().any(|n| n.key == u.what.key) {
                u.until = Some(at.max(u.since));
            }
        }
        for new in now {
            let same =
                |u: &&mut Use| u.sensor == sensor && u.until.is_none() && u.what.key == new.key;
            match self.uses.iter_mut().find(same) {
                // Its name can come a moment later.
                Some(u) => u.what = new,
                None => self.uses.push(Use {
                    sensor,
                    what: new,
                    since: at,
                    early: self.sure.is_some_and(|sure| at < sure),
                    until: None,
                }),
            }
        }
        let ended = self.uses.iter().filter(|u| u.until.is_some()).count();
        let mut extra = ended.saturating_sub(KEPT);
        self.uses.retain(|u| {
            let goes = extra > 0 && u.until.is_some();
            extra -= usize::from(goes);
            !goes
        });
    }

    /// The latest first. Those that have ended are below, one for each program.
    pub fn card(&self, at: Timestamp, customs: Customs, zone: &TimeZone) -> Option<Card> {
        let (mut now, mut past): (Vec<_>, Vec<_>) =
            self.uses.iter().rev().partition(|u| u.until.is_none());
        now.sort_by_key(|u| std::cmp::Reverse(u.since));
        past.sort_by_key(|u| std::cmp::Reverse(u.until));
        past.retain(|u| u.until.is_some_and(|until| at.duration_since(until) < OLD));
        let mut seen = Vec::new();
        past.retain(|u| {
            let who = (u.sensor as u8, &u.what.user.name);
            let new = !seen.contains(&who);
            seen.push(who);
            new
        });
        let all = now.len();
        let title = match all {
            0 => tr!("privacy-recent"),
            1..=ROWS => tr!("privacy-now"),
            _ => tr!("privacy-now-more", shown = ROWS, count = all),
        };
        let rows: Vec<_> = now
            .into_iter()
            .chain(past.into_iter().take(RECENT))
            .take(ROWS)
            .map(|u| u.row(customs, zone))
            .collect();
        (!rows.is_empty()).then(|| Card {
            title,
            rows,
            ..Card::empty(Sort::Privacy, 0)
        })
    }
}

impl Use {
    fn row(&self, customs: Customs, zone: &TimeZone) -> Row {
        let what = match (self.sensor, self.what.part) {
            (Sensor::Microphone, _) => tr!("privacy-microphone"),
            (Sensor::Camera, _) => tr!("privacy-camera"),
            (Sensor::Screen, Part::Any) => tr!("privacy-screen"),
            (Sensor::Screen, Part::Display) => tr!("privacy-display"),
            (Sensor::Screen, Part::Window) => tr!("privacy-window"),
        };
        let since = customs.time(self.since, zone);
        let text = match self.until {
            Some(until) => {
                let until = customs.time(until, zone);
                if until == since {
                    tr!("privacy-past-short", what = what, time = since)
                } else {
                    tr!("privacy-past", what = what, from = since, until = until)
                }
            }
            None if self.early => tr!("privacy-since-early", what = what, time = since),
            None => tr!("privacy-since", what = what, time = since),
        };
        let name = &self.what.user.name;
        let unknown = matches!(name.as_str(), "" | "?");
        Row {
            sensor: self.sensor,
            name: if unknown {
                tr!("privacy-unknown")
            } else {
                name.clone()
            },
            text,
            since: self.since,
            until: self.until,
            process: self.what.user.process.filter(|_| self.until.is_none()),
            customs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + seconds).unwrap()
    }

    fn using(names: &[&str]) -> Vec<Using> {
        let user = |name: &&str| {
            Using::of(&User {
                name: (*name).to_owned(),
                process: Some(7),
            })
        };
        names.iter().map(user).collect()
    }

    fn rows(log: &Log, now: i64) -> Vec<Row> {
        let card = log.card(at(now), Customs::of("de_DE"), &TimeZone::UTC);
        card.map(|c| c.rows).unwrap_or_default()
    }

    #[test]
    fn remembers_who_and_when() {
        let mut log = Log::default();
        assert!(rows(&log, 0).is_empty());
        log.starts(at(0));
        log.follow(Sensor::Microphone, using(&["Talk"]), at(1));
        log.follow(Sensor::Microphone, using(&["Talk", "Recorder"]), at(60));
        log.follow(Sensor::Camera, using(&["Talk"]), at(90));
        let all = rows(&log, 100);
        let names: Vec<_> = all.iter().map(|r| (r.sensor, r.name.as_str())).collect();
        assert_eq!(
            names,
            [
                (Sensor::Camera, "Talk"),
                (Sensor::Microphone, "Recorder"),
                (Sensor::Microphone, "Talk")
            ]
        );
        assert_eq!(all[2].text, "Microphone · since 08:00 or earlier");
        assert_eq!(all[1].text, "Microphone · since 08:01");
        assert_eq!(all[2].seconds(at(100)), 99.);

        // One ends, and is below the others.
        log.follow(Sensor::Microphone, using(&["Recorder"]), at(150));
        let all = rows(&log, 3600);
        assert_eq!((all.len(), all[2].name.as_str()), (3, "Talk"));
        assert_eq!(all[2].text, "Microphone · 08:00 – 08:02");
        assert_eq!((all[2].seconds(at(3600)), all[2].process), (149., None));
        // Again: it is there once among those that have ended.
        log.follow(Sensor::Microphone, using(&["Talk"]), at(200));
        log.follow(Sensor::Microphone, using(&[]), at(210));
        let all = rows(&log, 3600);
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].text, "Microphone · 08:03");
        // Nobody asks what was in the morning.
        assert_eq!(rows(&log, 24 * 3600).len(), 1);

        // Turned off in the settings: nobody knows how long it went on.
        log.forget(Sensor::Camera);
        assert!(rows(&log, 3600).iter().all(|r| r.sensor != Sensor::Camera));
    }

    #[test]
    fn a_name_can_come_later() {
        let mut log = Log::default();
        let cast = |name: &str, part| Using {
            key: "4".into(),
            user: User {
                name: name.into(),
                process: None,
            },
            part,
        };
        log.follow(Sensor::Screen, vec![cast("?", Part::Any)], at(0));
        assert_eq!(rows(&log, 1)[0].name, "Unknown app");
        log.follow(Sensor::Screen, vec![cast("OBS", Part::Window)], at(5));
        let all = rows(&log, 9);
        assert_eq!((all.len(), all[0].name.as_str()), (1, "OBS"));
        assert_eq!(all[0].text, "One window · since 08:00");
    }

    #[test]
    fn says_how_many_there_are() {
        let mut log = Log::default();
        let names: Vec<_> = (0..30).map(|n| n.to_string()).collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        log.follow(Sensor::Microphone, using(&names[..7]), at(0));
        let card = log.card(at(1), Customs::of("de_DE"), &TimeZone::UTC);
        let card = card.unwrap();
        assert_eq!(card.rows.len(), ROWS);
        assert_eq!(card.title, "In use now · 5 of 7");
        log.follow(Sensor::Microphone, using(&names), at(2));
        log.follow(Sensor::Microphone, using(&[]), at(3));
        assert_eq!(log.uses.len(), KEPT);
        assert_eq!(rows(&log, 4).len(), RECENT);
    }
}
