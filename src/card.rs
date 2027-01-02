//! Something with a picture, a text and buttons that the expanded island shows instead of the
//! player: a screenshot, what another app does, a notification, or who uses the microphone.

use crate::agenda::Customs;
use crate::island::{Artwork, Options, Rect};
use crate::privacy::Sensor;
use jiff::Timestamp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Screenshot,
    /// Of this one of `config::APPS`.
    App(&'static str),
    Note,
    /// With a button for each device near, one below the other.
    AirDrop,
    /// A list, without anything else.
    Privacy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Edit,
    Copy,
    Folder,
    Trash,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Face {
    Sign(Sign),
    Text(String),
}

/// How far AirDrop is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Something is held over the island.
    Drop,
    Search,
    Up,
    Down,
    /// It waits for others.
    Rest,
    Done,
    Failed,
}

/// Stands where there is no picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    Download,
    Record,
    Stream,
    AirDrop(Stage),
}

impl Mark {
    /// It moves all the time.
    pub const fn moves(self) -> bool {
        matches!(
            self,
            Self::AirDrop(Stage::Drop | Stage::Search | Stage::Up | Stage::Down)
        )
    }
}

/// Counts by itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    /// So many seconds had passed `at` this time of the island.
    pub seconds: f64,
    pub at: f64,
    pub runs: bool,
}

impl Clock {
    pub fn seconds(self, now: f64) -> f64 {
        self.seconds
            + if self.runs {
                (now - self.at).max(0.)
            } else {
                0.
            }
    }

    pub fn text(self, now: f64) -> String {
        length(self.seconds(now))
    }

    /// When the text is another one.
    pub fn next(self, now: f64) -> Option<f64> {
        let part = self.seconds(now).fract();
        self.runs.then_some(now + 1. - part + 1e-3)
    }
}

fn length(seconds: f64) -> String {
    let s = seconds as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A program that uses something, or has used it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub sensor: Sensor,
    pub name: String,
    pub text: String,
    pub since: Timestamp,
    pub until: Option<Timestamp>,
    /// A click shows its window.
    pub process: Option<u32>,
    pub customs: Customs,
}

impl Row {
    /// By the clock on the wall, so that the time in which the computer sleeps counts.
    pub fn seconds(&self, now: Timestamp) -> f64 {
        let end = self.until.unwrap_or(now);
        end.duration_since(self.since).as_secs_f64().max(0.)
    }

    pub fn length(&self, now: Timestamp) -> String {
        self.customs.digits(&length(self.seconds(now)))
    }

    /// In how many seconds the length is another one.
    pub fn changes_in(&self, now: Timestamp) -> Option<f64> {
        let part = self.seconds(now).fract();
        self.until.is_none().then_some(1. - part + 1e-3)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub sort: Sort,
    /// Another one has another number.
    pub id: u64,
    pub picture: Option<Artwork>,
    pub mark: Mark,
    pub clock: Option<Clock>,
    /// Width by height.
    pub aspect: f64,
    /// Small, above the title.
    pub over: String,
    pub title: String,
    pub text: String,
    /// How many of the text are shown.
    pub lines: usize,
    /// From 0 to 1, and what is written under both ends of the bar.
    pub progress: Option<f64>,
    pub ends: [String; 2],
    pub buttons: Vec<Face>,
    pub rows: Vec<Row>,
}

/// More buttons than this do not fit beside each other.
pub const BUTTONS: usize = 4;
pub const ROWS: usize = 5;
/// Of a card: its buttons or its rows.
pub const TARGETS: usize = if BUTTONS > ROWS { BUTTONS } else { ROWS };

pub const LINE: f64 = 17.;
const SIDE: f64 = 18.;
const SMALL_PICTURE: f64 = 44.;
const ROW: f64 = 30.;
const LIST_ROW: f64 = 37.;
const GAP: f64 = 8.;
/// Between buttons that are one below the other.
const CLOSE_GAP: f64 = 5.;

/// Where its parts are, for a text that goes from left to right.
#[derive(Clone, Debug)]
pub struct Places {
    pub picture: Rect,
    pub over: Rect,
    pub title: Rect,
    pub text: Rect,
    pub bar: Rect,
    pub buttons: Vec<Rect>,
    pub rows: Vec<Rect>,
    pub height: f64,
}

impl Card {
    pub fn empty(sort: Sort, id: u64) -> Self {
        Self {
            sort,
            id,
            picture: None,
            mark: Mark::default(),
            clock: None,
            aspect: 1.,
            over: String::new(),
            title: String::new(),
            text: String::new(),
            lines: 0,
            progress: None,
            ends: Default::default(),
            buttons: Vec::new(),
            rows: Vec::new(),
        }
    }

    /// Beside the notch it has a text, not a ring: how long something runs, or how much has come if
    /// nobody knows how much there is.
    pub fn has_side_text(&self) -> bool {
        self.clock.is_some() || self.progress.is_none() && !self.ends[0].is_empty()
    }

    /// `w` is the width of the expanded island.
    pub fn places(&self, o: &Options, w: f64) -> Places {
        let none = Rect::new(0., 0., 0., 0.);
        let (left, wide) = (-w / 2. + SIDE, w - 2. * SIDE);
        // The notch covers what is above. A pill has nothing there.
        let mut y = o.or(o.notch.1 + 6., 18.);
        let mut p = Places {
            picture: none,
            over: none,
            title: none,
            text: none,
            bar: none,
            buttons: Vec::new(),
            rows: Vec::new(),
            height: 0.,
        };
        if self.sort == Sort::Privacy {
            p.title = Rect::new(left, y, wide, 18.);
            y += 18. + 5.;
            p.rows = (0..self.rows.len())
                .map(|i| Rect::new(left - 6., y + i as f64 * LIST_ROW, wide + 12., LIST_ROW))
                .collect();
            p.height = y + self.rows.len() as f64 * LIST_ROW + 9.;
            return p;
        }
        if self.sort == Sort::Screenshot {
            // As large as it can be.
            let (most_w, most_h) = (wide, 132.);
            let pw = most_w.min(most_h * self.aspect);
            let ph = (pw / self.aspect.max(0.1)).min(most_h);
            p.picture = Rect::new(-pw / 2., y, pw, ph);
            y += ph + 10.;
        } else {
            let mut x = left;
            let pictured =
                self.picture.is_some() || matches!(self.sort, Sort::App(_) | Sort::AirDrop);
            if pictured {
                p.picture = Rect::new(left, y, SMALL_PICTURE, SMALL_PICTURE);
                x += SMALL_PICTURE + 12.;
            }
            let room = left + wide - x;
            let mut line = |high: f64| {
                let r = Rect::new(x, y, room, high);
                y += high;
                r
            };
            if !self.over.is_empty() {
                p.over = line(14.);
            }
            p.title = line(18.);
            p.text = line(LINE * self.lines as f64);
            if pictured {
                y = y.max(p.picture.y + SMALL_PICTURE);
            }
            y += 10.;
        }
        if self.progress.is_some() {
            p.bar = Rect::new(left, y, wide, 6.);
            y += 6. + 4. + 14. + 8.;
        }
        if self.sort == Sort::AirDrop && !self.buttons.is_empty() {
            let step = ROW + CLOSE_GAP;
            p.buttons = (0..self.buttons.len())
                .map(|i| Rect::new(left, y + i as f64 * step, wide, ROW))
                .collect();
            y += self.buttons.len() as f64 * step;
        } else if !self.buttons.is_empty() {
            let n = self.buttons.len() as f64;
            let each = (wide - GAP * (n - 1.)) / n;
            p.buttons = (0..self.buttons.len())
                .map(|i| Rect::new(left + i as f64 * (each + GAP), y, each, ROW))
                .collect();
            y += ROW + 4.;
        }
        p.height = y + 12.;
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::island::SURFACE;

    #[test]
    fn its_parts_do_not_overlap_and_fit() {
        let card = Card {
            sort: Sort::Note,
            id: 1,
            picture: Some(Artwork::default()),
            mark: Mark::Download,
            clock: None,
            aspect: 1.,
            over: "x".into(),
            title: "x".into(),
            text: "x".into(),
            lines: 4,
            progress: Some(0.5),
            ends: Default::default(),
            buttons: vec![Face::Sign(Sign::Edit); BUTTONS],
            rows: Vec::new(),
        };
        for sort in [Sort::Note, Sort::App("steam"), Sort::Screenshot] {
            let card = Card {
                sort,
                ..card.clone()
            };
            let p = card.places(&Options::default(), 345.);
            assert!(
                p.height < f64::from(SURFACE.1) - 40.,
                "{sort:?}: {}",
                p.height
            );
            let bottom = |r: Rect| r.y + r.h;
            assert!(bottom(p.picture) <= p.bar.y && bottom(p.text) <= p.bar.y);
            assert!(bottom(p.bar) < p.buttons[0].y);
            assert!(bottom(p.buttons[3]) < p.height);
            assert!(p.buttons[3].right() <= 345. / 2. - SIDE + 0.01);
        }
    }

    #[test]
    fn all_devices_fit() {
        let card = Card {
            over: "AirDrop".into(),
            title: "a.png".into(),
            lines: 1,
            buttons: vec![Face::Text("Mona".into()); TARGETS],
            ..Card::empty(Sort::AirDrop, 1)
        };
        let p = card.places(&Options::default(), 400.);
        assert!(p.height < f64::from(crate::island::SURFACE.1));
        assert!(p.buttons[0].y >= p.picture.y + p.picture.h);
        assert!(p.buttons.windows(2).all(|b| b[0].y + b[0].h < b[1].y));
    }

    #[test]
    fn a_full_list_fits() {
        let row = Row {
            sensor: Sensor::Camera,
            name: "x".into(),
            text: "x".into(),
            since: Timestamp::UNIX_EPOCH,
            until: None,
            process: None,
            customs: Customs::of("ar_EG"),
        };
        let card = Card {
            rows: vec![row.clone(); ROWS],
            ..Card::empty(Sort::Privacy, 0)
        };
        for notch in [(165., 33.), (185., 40.)] {
            let o = Options {
                notch,
                ..Options::default()
            };
            let p = card.places(&o, 345.);
            assert!(p.height < f64::from(SURFACE.1) - 32., "{}", p.height);
            assert!(p.title.y + p.title.h <= p.rows[0].y);
            assert!(p.rows[4].y + LIST_ROW < p.height);
        }
        let now = Timestamp::from_millisecond(61_250).unwrap();
        assert_eq!(row.length(now), "١:٠١");
        assert!((row.changes_in(now).unwrap() - 0.751).abs() < 1e-6);
    }

    #[test]
    fn a_clock_counts() {
        let mut clock = Clock {
            seconds: 58.5,
            at: 10.,
            runs: true,
        };
        assert_eq!(clock.text(10.), "0:58");
        assert_eq!(clock.text(11.6), "1:00");
        let next = clock.next(10.).unwrap();
        assert!((next - 10.5).abs() < 0.01);
        assert!(clock.next(next).unwrap() > next + 0.9);
        assert_eq!(clock.text(10. + 3600.), "1:00:58");
        clock.runs = false;
        assert_eq!((clock.text(99.).as_str(), clock.next(99.)), ("0:58", None));
    }
}
