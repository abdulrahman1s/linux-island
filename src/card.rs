//! Something with a picture, a text and buttons that the expanded island shows instead of the
//! player: a screenshot, what another app does, or a notification.

use crate::island::{Artwork, Options, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Screenshot,
    /// Of this one of `config::APPS`.
    App(&'static str),
    Note,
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

/// Stands where there is no picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    Download,
    Record,
    Stream,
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
        let s = self.seconds(now) as u64;
        let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
        if h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m}:{s:02}")
        }
    }

    /// When the text is another one.
    pub fn next(self, now: f64) -> Option<f64> {
        let part = self.seconds(now).fract();
        self.runs.then_some(now + 1. - part + 1e-3)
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
}

/// More buttons than this do not fit.
pub const BUTTONS: usize = 4;

pub const LINE: f64 = 17.;
const SIDE: f64 = 18.;
const SMALL_PICTURE: f64 = 44.;
const ROW: f64 = 30.;
const GAP: f64 = 8.;

/// Where its parts are, for a text that goes from left to right.
#[derive(Clone, Debug)]
pub struct Places {
    pub picture: Rect,
    pub over: Rect,
    pub title: Rect,
    pub text: Rect,
    pub bar: Rect,
    pub buttons: Vec<Rect>,
    pub height: f64,
}

impl Card {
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
            height: 0.,
        };
        if self.sort == Sort::Screenshot {
            // As large as it can be.
            let (most_w, most_h) = (wide, 132.);
            let pw = most_w.min(most_h * self.aspect);
            let ph = (pw / self.aspect.max(0.1)).min(most_h);
            p.picture = Rect::new(-pw / 2., y, pw, ph);
            y += ph + 10.;
        } else {
            let mut x = left;
            let pictured = self.picture.is_some() || matches!(self.sort, Sort::App(_));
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
        if !self.buttons.is_empty() {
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
