//! The calendar of the expanded island and beside the notch: what it shows, where, and how it
//! moves there. No I/O and no clock: events, the time and the pointer go in, places and actions
//! come out. Places are for writing from left to right; [`Agenda::place`] turns them around.

use crate::calendar::{self, Kind, Meeting, Service};
use crate::island::{Control, Rect};
use crate::spring::{Animated, Spring};
use crate::tr;
use crate::weather::Condition;
use jiff::{
    SignedDuration, Timestamp, ToSpan,
    civil::{Date, Weekday},
    tz::TimeZone,
};
use std::sync::Arc;

mod motion {
    use super::Spring;
    pub const LIST: Spring = Spring::smooth(0.4);
    pub const EMPTY: Spring = Spring::smooth(0.3);
    pub const HEADER: Spring = Spring::smooth(0.5);
    pub const CELL: Spring = Spring::smooth(0.2);
    pub const PRESS: Spring = Spring::smooth(0.25);
    pub const WEATHER: Spring = Spring::smooth(0.3);
    pub const PAGE: Spring = Spring::smooth(0.3);
    pub const PAGE_AFTER: f64 = 0.06;
    pub const PAGE_LEAVES: Spring = Spring::smooth(0.225);
    /// The calendar behind the clock, beside the notch, as music begins or ends.
    pub const SHEET: Spring = Spring::new(0.5, 0.375);
    pub const BADGE: Spring = Spring::new(0.45, 0.375);
    pub const TEXT: Spring = Spring::smooth(0.5);
    pub const RING: Spring = Spring::smooth(0.3);
    pub const SAND: f64 = 0.2;
}

/// An event is not joined, and not shown as running, in its last moment.
const ALMOST_OVER: SignedDuration = SignedDuration::from_millis(350);
const DAYS_AHEAD: i32 = 7;

// Heights. Lines are as high as those of Apple's font, rounded to half pixels.
const LINE: f64 = 12.;
const ALL_DAY: f64 = 16.5;
const HIDDEN: f64 = 13.;
const EVENT: f64 = 2. * LINE - 1. + 3.;
const DETAIL: f64 = LINE - 1.;
const ROW_GAP: f64 = 4.;
const SECTION_GAP: f64 = 7.;
const COLUMN_GAP: f64 = 16.;
/// Weekday and number, one over the other by 3.
pub const NUMBER: f64 = 41.;
const HEADER: f64 = LINE - 3. + NUMBER;

// ---- What goes in ----------------------------------------------------------------------------

/// What is needed of an event.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub calendar: String,
    pub color: [u8; 3],
    pub kind: Kind,
    pub title: String,
    pub start: Timestamp,
    pub end: Timestamp,
    pub all_day: bool,
    pub place: String,
    pub meeting: Option<Meeting>,
}

impl From<&calendar::Event> for Item {
    fn from(e: &calendar::Event) -> Self {
        let [_, r, g, b] = e.calendar.color.unwrap_or(0x000E_A5E9).to_be_bytes();
        Self {
            id: e.id.clone(),
            calendar: e.calendar.id.clone(),
            color: [r, g, b],
            kind: e.kind,
            title: e.title.clone(),
            start: e.start,
            end: e.end,
            all_day: e.all_day,
            place: e.location.clone(),
            meeting: e.meeting.clone(),
        }
    }
}

/// The event beside the notch, as [`calendar::activity`] says it.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub item: Arc<Item>,
    pub running: bool,
    /// Seconds until it starts or ends.
    pub left: f64,
    pub progress: f64,
}

impl From<calendar::Activity<'_>> for Live {
    fn from(a: calendar::Activity) -> Self {
        Self {
            item: Arc::new(a.event.into()),
            running: a.running,
            left: a.left,
            progress: a.progress,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sky {
    pub condition: Condition,
    pub day: bool,
}

/// What the island is drawn around.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Housing {
    Notch,
    Simulated,
    /// On a display without either.
    Pill,
}

/// How dates and times are written. It follows `LC_TIME`, not the language of the texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Customs {
    pub first: Weekday,
    /// First and last day of the weekend.
    pub weekend: (Weekday, Weekday),
    pub half_days: bool,
    pub arabic_digits: bool,
}

impl Customs {
    /// Of a locale such as `ar_EG.UTF-8`. Regions are those of the Unicode CLDR (2026).
    pub fn of(locale: &str) -> Self {
        use Weekday::{Friday, Monday, Saturday, Sunday, Thursday};
        let name = locale.split(['.', '@']).next().unwrap_or_default();
        let (language, region) = name.split_once(['_', '-']).unwrap_or((name, ""));
        let within = |list: &str| !region.is_empty() && list.split(' ').any(|r| r == region);
        let first = if within("AF BH DJ DZ EG IQ IR JO KW LY OM QA SD SY") {
            Saturday
        } else if within(
            "AG AS BD BR BS BT BW BZ CA CO DM DO ET GT GU HK HN ID IL IN IS JM JP KE KH KR LA MH \
             MM MO MT MX MZ NI NP PA PE PH PK PR PT PY SA SG SV TH TT TW UM US VE VI WS YE ZA ZW",
        ) {
            Sunday
        } else if region == "MV" {
            Friday
        } else {
            Monday
        };
        let weekend = match region {
            "AF" => (Thursday, Friday),
            "IR" => (Friday, Friday),
            "IN" | "UG" => (Sunday, Sunday),
            _ if within("BH DZ EG IL IQ JO KW LY OM QA SA SD SY YE") => (Friday, Saturday),
            _ => (Saturday, Sunday),
        };
        let half_days = within(
            "AS BT DJ ER GH IN LS PG PW SO TO VU WS CY GR AL TD BO CO CR CU DO EC GT HN KP KR MX \
             NI NA PA PE PR SV VE AG AU BB BM BS CA DM FJ FM GD GM GU GY JM KI KN KY LC LR MH MP \
             MW NZ SB SG SL SS SZ TC TT UM US VC VG VI BD PK AE BH DZ EG EH HK IQ JO KW LB LY MO \
             MR OM PH PS QA SA SD SY TN YE BN MY KH TW ET",
        );
        let arabic_digits = language == "ar"
            && within("EG SA SD SY IQ JO KW LB OM PS QA YE BH KM DJ TD SO MR ER SS IL");
        Self {
            first,
            weekend,
            half_days,
            arabic_digits,
        }
    }

    /// Of the user.
    pub fn here() -> Self {
        let value = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
        let locale = ["LC_ALL", "LC_TIME", "LANG"].into_iter().find_map(value);
        Self::of(&locale.unwrap_or_default())
    }

    fn is_weekend(self, day: Weekday) -> bool {
        let (from, to) = self.weekend;
        from.until(day) <= from.until(to)
    }

    pub fn digits(self, text: &str) -> String {
        let digit = |c: char| match c.to_digit(10) {
            Some(d) if self.arabic_digits => char::from_u32(0x660 + d).unwrap_or(c),
            _ => c,
        };
        text.chars().map(digit).collect()
    }

    fn number(self, n: impl ToString) -> String {
        self.digits(&n.to_string())
    }

    pub fn time(self, at: Timestamp, zone: &TimeZone) -> String {
        let at = at.to_zoned(zone.clone());
        let (hour, minute) = (at.hour(), at.minute());
        if !self.half_days {
            return self.digits(&format!("{hour:02}:{minute:02}"));
        }
        let time = self.digits(&format!("{}:{minute:02}", (hour + 11) % 12 + 1));
        if hour < 12 {
            tr!("calendar-before-noon", time = time)
        } else {
            tr!("calendar-after-noon", time = time)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Of the expanded island.
    pub size: (f64, f64),
    pub housing: Housing,
    /// The view begins at the right.
    pub right_to_left: bool,
    pub customs: Customs,
    pub zone: TimeZone,
    /// A click joins a meeting this long before its start.
    pub before: SignedDuration,
    /// `always_show_month_view`.
    pub always_month: bool,
    /// `use_event_indicators`: bars below the days of the month.
    pub indicators: bool,
    /// `show_weather_on_empty_day`.
    pub weather: bool,
    /// `use_calendar_color`, beside the notch.
    pub calendar_color: bool,
    /// `use_colored_calendar_indicator`, below the notch.
    pub colored_bar: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            size: (345., 175.),
            housing: Housing::Notch,
            right_to_left: false,
            customs: Customs::of(""),
            zone: TimeZone::UTC,
            before: SignedDuration::from_mins(15),
            always_month: false,
            indicators: false,
            weather: false,
            calendar_color: false,
            colored_bar: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Player,
    Calendar,
    Duo,
}

/// Which pages there are, and which one opens.
#[derive(Clone, Copy, Debug)]
pub struct Choice {
    /// `enable_now_playing`.
    pub player: bool,
    /// `enable_calendar`, and there is a calendar.
    pub calendar: bool,
    /// Music plays, and was not dismissed.
    pub playing: bool,
    /// An event is beside the notch, or would be.
    pub event: bool,
    /// `idle_activity`; `None` opens nothing.
    pub idle: Option<Page>,
    /// `force_enable_activity`.
    pub force: bool,
    /// `most_recent_activity`.
    pub most_recent: bool,
}

impl Choice {
    fn has(self, page: Page) -> bool {
        match page {
            Page::Player => self.player,
            Page::Calendar => self.calendar,
            Page::Duo => self.player && self.calendar,
        }
    }

    pub fn opens(self) -> Option<Page> {
        let forced = self.force && !self.most_recent && self.idle == Some(Page::Duo);
        let page = match (self.playing && self.player, self.event && self.calendar) {
            _ if forced && self.has(Page::Duo) => Some(Page::Duo),
            (true, true) => Some(Page::Duo),
            (true, false) => Some(Page::Player),
            (false, true) => Some(Page::Calendar),
            (false, false) => self.idle,
        };
        page.filter(|p| self.has(*p))
    }

    /// For a swipe downwards. `None` if there is no other one.
    pub fn after(self, page: Page) -> Option<Page> {
        let duo = self.idle == Some(Page::Duo) || self.opens() == Some(Page::Duo);
        let pages: Vec<_> = [Page::Player, Page::Calendar, Page::Duo]
            .into_iter()
            .filter(|p| self.has(*p) && (*p != Page::Duo || duo))
            .collect();
        let at = pages.iter().position(|p| *p == page);
        let next = pages.get(at.map_or(0, |i| (i + 1) % pages.len()))?;
        (*next != page).then_some(*next)
    }
}

/// What a click asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Show this event, by its id, in the calendar app.
    Event(String),
    Join(Meeting),
    /// Show this day in the calendar app.
    Day(Date),
    Weather,
}

// ---- What fits ---------------------------------------------------------------------------------

/// How many all-day events and how many others are shown.
type Rows = (usize, usize);

fn cost(all_day: usize, events: usize) -> f64 {
    all_day as f64 + 1.5 * events as f64
}

/// For one day of its own. `next` is an event that has to be among them, if that is possible.
fn fit(all_day: usize, events: usize, next: Option<usize>, budget: f64) -> (Rows, f64) {
    let search = |next: Option<usize>| {
        let mut best: Option<((usize, i64, f64), Rows)> = None;
        for a in 0..=all_day {
            for r in 0..=events {
                let hides = (a < all_day, r < events);
                let used = cost(a, r) + cost(usize::from(hides.0) + usize::from(hides.1), 0);
                if used > budget || next.is_some_and(|n| r <= n) {
                    continue;
                }
                // Rather one row for all of them than a few, if there is such a row anyway.
                let few = hides.1 && (all_day - a > 1 || r == 0);
                let a_counts = if few { -(a as i64) } else { a as i64 };
                let better = best.is_none_or(|((r2, a2, used2), _)| {
                    (r, a_counts) > (r2, a2) || (r, a_counts) == (r2, a2) && used < used2
                });
                if better {
                    best = Some(((r, a_counts, used), (a, r)));
                }
            }
        }
        best.map(|((_, _, used), rows)| (rows, used))
    };
    next.and_then(|n| search(Some(n)))
        .or_else(|| search(None))
        .unwrap_or_default()
}

const LEFT: f64 = 4.;
const RIGHT: f64 = 6.;

/// For today, which goes on in the right column: all-day events, those of the left and those of
/// the right, and what each column uses.
fn spread(all_day: usize, events: usize) -> ((usize, usize, usize), (f64, f64)) {
    // The title of the right column takes 1.
    let most = RIGHT - 1.;
    let mut best = None;
    for a in 0..=all_day {
        for e in 0..=events {
            let left = |x| cost(a + usize::from(a < all_day), x);
            let right = |x: usize| cost(usize::from(e < events), e - x);
            // The left one is filled first.
            let Some(x) = (0..=e).rev().find(|&x| left(x) <= LEFT && right(x) <= most) else {
                continue;
            };
            let (l, r) = (left(x), right(x));
            let rank = (all_day == 0 || a > 0, e, a);
            let better = best.is_none_or(|(rank2, _, (l2, r2))| {
                rank > rank2 || rank == rank2 && (l + r < l2 + r2 || l + r == l2 + r2 && l > l2)
            });
            if better {
                best = Some((rank, (a, x, e - x), (l, r)));
            }
        }
    }
    best.map_or(((0, 0, 0), (0., 0.)), |(_, rows, used)| (rows, used))
}

// ---- What is shown -----------------------------------------------------------------------------

/// The picture of an all-day event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Star,
    Gift,
    Page,
}

impl Sign {
    const fn of(kind: Kind) -> Self {
        match kind {
            Kind::Holiday => Self::Star,
            Kind::Birthday => Self::Gift,
            Kind::Regular | Kind::Prayer => Self::Page,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Title(String),
    AllDay {
        item: Arc<Item>,
        sign: Sign,
    },
    /// Those that do not fit: the first one of each calendar, and how many.
    MoreAllDay {
        first: Arc<Item>,
        signs: Vec<(Sign, [u8; 3])>,
        text: String,
    },
    Event {
        item: Arc<Item>,
        /// Whether it is a place, and its name or that of the meeting.
        detail: Option<(bool, String)>,
        time: String,
        /// It is in the corner of the panel, which is rounder.
        corner: bool,
    },
    More {
        first: Arc<Item>,
        colors: Vec<[u8; 3]>,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Title,
    AllDay(String),
    MoreAllDay,
    Event(String),
    More,
}

impl Row {
    fn key(&self) -> Key {
        match self {
            Self::Title(_) => Key::Title,
            Self::AllDay { item, .. } => Key::AllDay(item.id.clone()),
            Self::MoreAllDay { .. } => Key::MoreAllDay,
            Self::Event { item, .. } => Key::Event(item.id.clone()),
            Self::More { .. } => Key::More,
        }
    }

    fn height(&self) -> f64 {
        match self {
            Self::Title(_) => LINE,
            Self::AllDay { .. } | Self::MoreAllDay { .. } => ALL_DAY,
            Self::Event { detail, .. } => EVENT + if detail.is_some() { DETAIL } else { 0. },
            Self::More { .. } => HIDDEN,
        }
    }

    /// How it comes and goes.
    const fn enters(&self) -> Enter {
        match self {
            Self::AllDay { .. } | Self::MoreAllDay { .. } => POP,
            _ => SLIDE,
        }
    }

    const fn item(&self) -> Option<&Arc<Item>> {
        match self {
            Self::Title(_) => None,
            Self::AllDay { item, .. } | Self::Event { item, .. } => Some(item),
            Self::MoreAllDay { first, .. } | Self::More { first, .. } => Some(first),
        }
    }
}

/// From where something comes, and where it goes to on the other side.
#[derive(Clone, Copy, Debug)]
struct Enter {
    by: f64,
    blur: (f64, f64),
    scale: f64,
    delay: f64,
    /// Of opacity and blur. The way itself has the spring of what moves it.
    seen: Spring,
}

const fn slide(by: f64, blur: (f64, f64), delay: f64, seen: f64) -> Enter {
    Enter {
        by,
        blur,
        scale: 1.,
        delay,
        seen: Spring::smooth(seen),
    }
}

const DAY: Enter = slide(24., (8., 4.), 0.05, 0.3);
const RIGHT_SIDE: Enter = slide(12., (4., 2.), 0.05, 0.4);
const FIRST_SECTION: Enter = slide(6., (4., 2.), 0.15, 0.4);
const SLIDE: Enter = slide(18., (4., 2.), 0.15, 0.4);
const POP: Enter = Enter {
    by: 0.,
    blur: (4., 4.),
    scale: 0.6,
    delay: 0.,
    seen: motion::LIST,
};

/// How something is drawn that comes or goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub opacity: f64,
    pub blur: f64,
    pub down: f64,
    pub scale: f64,
}

#[derive(Clone, Debug)]
pub struct Fade {
    enter: Enter,
    seen: Animated,
    down: Animated,
    leaves: bool,
}

impl Fade {
    const fn still(enter: Enter) -> Self {
        Self {
            enter,
            seen: Animated::new(1.),
            down: Animated::pixels(0.),
            leaves: false,
        }
    }

    fn come(enter: Enter, spring: Spring) -> Self {
        let mut fade = Self::still(enter);
        fade.seen.set(0.);
        fade.down.set(enter.by);
        fade.seen.later(1., enter.seen, enter.delay);
        fade.down.to(0., spring);
        fade
    }

    fn leave(&mut self, spring: Spring) {
        self.leaves = true;
        self.seen.to(0., spring);
        self.down.to(-self.enter.by, spring);
    }

    fn stay(&mut self, spring: Spring) {
        self.leaves = false;
        self.seen.to(1., self.enter.seen);
        self.down.to(0., spring);
    }

    fn gone(&self) -> bool {
        self.leaves && !self.seen.moving()
    }

    fn advance(&mut self, dt: f64) -> bool {
        self.seen.advance(dt) | self.down.advance(dt)
    }

    pub fn look(&self) -> Look {
        let p = self.seen.get().clamp(0., 1.);
        let (comes, goes) = self.enter.blur;
        Look {
            opacity: p,
            blur: (1. - p) * if self.leaves { goes } else { comes },
            down: self.down.get(),
            scale: self.enter.scale + (1. - self.enter.scale) * p,
        }
    }
}

/// Something that fades into what comes after it.
#[derive(Clone, Debug)]
pub struct Change<T> {
    pub now: T,
    pub before: T,
    pub p: Animated,
}

impl<T: Clone + PartialEq> Change<T> {
    fn new(now: T) -> Self {
        Self {
            before: now.clone(),
            now,
            p: Animated::new(1.),
        }
    }

    fn set(&mut self, now: T) {
        *self = Self::new(now);
    }

    fn to(&mut self, now: T, spring: Spring) {
        if self.now != now {
            self.before = std::mem::replace(&mut self.now, now);
            self.p.set(0.);
            self.p.to(1., spring);
        }
    }

    fn go(&mut self, now: T, spring: Option<Spring>) {
        match spring {
            Some(spring) => self.to(now, spring),
            None => self.set(now),
        }
    }

    /// 1 when the change is over.
    pub fn part(&self) -> f64 {
        self.p.get().clamp(0., 1.)
    }
}

#[derive(Clone, Debug)]
pub struct Shown {
    pub key: Key,
    pub row: Change<Row>,
    /// Below the top of its section.
    y: Animated,
    h: Animated,
    pub fade: Fade,
}

/// One day of a column.
#[derive(Clone, Debug)]
pub struct Section {
    pub day: Date,
    /// Below the top of the column.
    y: Animated,
    pub fade: Fade,
    pub rows: Vec<Shown>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    Empty,
    List,
    Month,
}

/// What a column shows, or showed until now.
#[derive(Clone, Debug)]
pub struct Panel {
    pub content: Content,
    pub fade: Fade,
    pub sections: Vec<Section>,
}

/// The two lines of a day without events.
pub type Words = [String; 2];

/// A view: the calendar, or its half of the duo.
#[derive(Clone, Debug)]
pub struct Board {
    duo: bool,
    pub header: Change<Date>,
    pub words: Change<Words>,
    pub left: Vec<Panel>,
    pub right: Vec<Panel>,
    /// Which day of the month is selected.
    cells: Vec<Animated>,
}

/// A day with its rows, before it is known where they are.
struct Plan {
    day: Date,
    rows: Vec<Row>,
}

/// What can be pressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Header,
    Weather,
    Cell(Date),
    Row(Date, Key),
}

/// How the sand lies. It is the other way round than in a real one: so it is in the reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sand {
    Low,
    Middle,
    High,
}

/// The event beside the notch, and below it.
#[derive(Clone, Debug)]
pub struct Beside {
    pub live: Option<Live>,
    /// The time beside the notch.
    pub text: Change<String>,
    /// The title and the time below it.
    pub title: Change<String>,
    pub time: Change<String>,
    /// 1 if a ring shows how much of the event is over.
    pub ring: Animated,
    pub progress: Animated,
    /// 1 if the calendar behind the clock is shown, and how far the clock is on the artwork.
    pub sheet: Animated,
    pub badge: Animated,
    pub sand: Change<Sand>,
    /// From 0, hidden, to 1. Both follow the island.
    pub row: Animated,
    pub peek: Animated,
}

/// One day of the month.
#[derive(Clone, Debug)]
pub struct Cell {
    pub day: Date,
    pub at: Rect,
    /// Of its circle.
    pub size: f64,
    pub weekend: bool,
    pub today: bool,
    /// From 0 to 1.
    pub selected: f64,
    pub marks: Vec<[u8; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Hidden,
    Open,
    /// The island closes: nothing changes any more.
    Closing,
}

pub struct Agenda {
    options: Options,
    items: Vec<Arc<Item>>,
    sky: Option<Sky>,
    /// The weather and whether it is shown.
    pub weather: Change<Option<Sky>>,
    pub weather_seen: Animated,
    /// The same moment on both clocks.
    clock: (f64, Timestamp),
    now: f64,
    today: Date,
    selected: Date,
    /// When what is shown changes by itself.
    due: Option<Timestamp>,
    stage: Stage,
    page: Page,
    /// The page before this one, while it leaves.
    old_page: Option<Page>,
    comes: Animated,
    /// 1 until it leaves.
    goes: Animated,
    boards: [Board; 2],
    pub beside: Beside,
    pointer: Option<(f64, f64)>,
    /// Where the button went down.
    down: Option<Target>,
    dim: Option<(Target, Animated)>,
    actions: Vec<Action>,
}

fn is(b: bool) -> f64 {
    f64::from(u8::from(b))
}

impl Agenda {
    pub fn new(options: Options) -> Self {
        let day = Date::constant(1970, 1, 1);
        let board = |duo| Board {
            duo,
            header: Change::new(day),
            words: Change::new(Default::default()),
            left: Vec::new(),
            right: Vec::new(),
            cells: vec![Animated::new(0.); 31],
        };
        let text = || Change::new(String::new());
        Self {
            options,
            items: Vec::new(),
            sky: None,
            weather: Change::new(None),
            weather_seen: Animated::new(0.),
            clock: (0., Timestamp::UNIX_EPOCH),
            now: 0.,
            today: day,
            selected: day,
            due: None,
            stage: Stage::Hidden,
            page: Page::Player,
            old_page: None,
            comes: Animated::new(1.),
            goes: Animated::new(0.),
            boards: [board(false), board(true)],
            beside: Beside {
                live: None,
                text: text(),
                title: text(),
                time: text(),
                ring: Animated::new(0.),
                progress: Animated::new(0.),
                sheet: Animated::new(1.),
                badge: Animated::new(0.),
                sand: Change::new(Sand::Low),
                row: Animated::new(0.),
                peek: Animated::new(0.),
            },
            pointer: None,
            down: None,
            dim: None,
            actions: Vec::new(),
        }
    }

    // Events

    pub const fn options(&self) -> &Options {
        &self.options
    }

    pub fn set_options(&mut self, options: Options) {
        self.options = options;
        self.change();
    }

    /// What the time is at `now` of the island. Say it after each pause and each change of the
    /// clock.
    pub fn set_clock(&mut self, now: f64, time: Timestamp) {
        let jumped = self.time().duration_since(time).abs() > SignedDuration::from_secs(1);
        self.clock = (now, time);
        self.now = now;
        if jumped {
            self.change();
        }
    }

    pub fn set_events(&mut self, items: Vec<Item>) {
        let mut items: Vec<_> = items.into_iter().map(Arc::new).collect();
        items.sort_by(|a, b| (a.start, &a.id).cmp(&(b.start, &b.id)));
        if items != self.items {
            self.items = items;
            self.change();
        }
    }

    pub fn set_sky(&mut self, sky: Option<Sky>) {
        self.sky = sky;
        self.show_sky(self.stage == Stage::Open);
    }

    /// The event beside the notch, and whether music plays that is not dismissed.
    pub fn set_live(&mut self, live: Option<Live>, music: bool) {
        let customs = self.options.customs;
        let b = &mut self.beside;
        // Another one that is not seen yet does not come out of the last one.
        let seen = b.row.get() > 0. && b.live.is_some();
        let spring = |s| seen.then_some(s);
        for (value, to, s) in [
            (&mut b.sheet, is(!music), motion::SHEET),
            (&mut b.badge, is(music), motion::BADGE),
        ] {
            if seen {
                value.to(to, s);
            } else {
                value.set(to);
            }
        }
        // One that ends stays as it is while it goes.
        let Some(live) = live else { return };
        let running = live.running && live.left > ALMOST_OVER.as_secs_f64();
        let item = &live.item;
        let length = item.end.duration_since(item.start).as_secs_f64();
        let left = if running { live.left } else { length };
        let prayer = item.kind == Kind::Prayer;
        let time = if prayer {
            customs.time(item.start, &self.options.zone)
        } else if length > 0. {
            customs.digits(&calendar::long(left))
        } else {
            String::new()
        };
        b.time.go(time, spring(motion::TEXT));
        b.title.go(item.title.clone(), spring(motion::RING));
        let text = if prayer && live.left <= 0. {
            tr!("now")
        } else {
            customs.digits(&calendar::compact(live.left))
        };
        b.text.go(text, spring(motion::TEXT));
        let sand = match 1. - live.progress {
            0.75.. => Sand::Low,
            0.25.. => Sand::Middle,
            _ => Sand::High,
        };
        b.sand.go(sand, spring(motion::RING));
        if seen {
            b.ring.to(is(running), motion::RING);
            b.progress.to(live.progress, motion::RING);
        } else {
            b.ring.set(is(running));
            b.progress.set(live.progress);
        }
        b.live = Some(live);
    }

    /// Nothing is beside the notch for the calendar any more.
    pub fn end_live(&mut self) {
        self.beside.live = None;
    }

    /// The island opens with this page.
    pub fn open(&mut self, page: Page) {
        self.stage = Stage::Open;
        self.page = page;
        self.old_page = None;
        self.comes.set(1.);
        self.refresh(false);
    }

    /// To another page, while it is open.
    pub fn turn(&mut self, page: Page) {
        if page == self.page || self.stage != Stage::Open {
            return;
        }
        let old = std::mem::replace(&mut self.page, page);
        self.old_page = Some(old);
        self.comes.set(0.);
        self.comes.later(1., motion::PAGE, motion::PAGE_AFTER);
        self.goes.set(1.);
        self.goes.to(0., motion::PAGE_LEAVES);
        self.refresh(false);
    }

    pub fn close(&mut self) {
        if self.stage == Stage::Open {
            self.stage = Stage::Closing;
            self.pointer = None;
            self.let_go();
        }
    }

    /// The island is closed. It may be said again and again.
    pub fn closed(&mut self) {
        if self.stage != Stage::Hidden {
            self.stage = Stage::Hidden;
            self.selected = self.today;
            self.old_page = None;
            self.pointer = None;
            self.down = None;
            self.dim = None;
        }
    }

    pub const fn page(&self) -> Page {
        self.page
    }

    /// Whether an empty day wants to show the weather now.
    pub fn wants_weather(&self) -> bool {
        let empty = |b: &Board| b.left.last().is_some_and(|p| p.content == Content::Empty);
        self.stage == Stage::Open
            && self.options.weather
            && self.selected == self.today
            && self.boards.iter().any(|b| self.is_on(b) && empty(b))
    }

    pub fn select(&mut self, day: Date) {
        if self.selected != day {
            self.selected = day;
            self.change();
        }
    }

    pub const fn selected(&self) -> Date {
        self.selected
    }

    pub fn pointer_moved(&mut self, at: (f64, f64)) {
        self.pointer = Some(at);
        self.show_press();
    }

    pub fn pointer_left(&mut self) {
        self.pointer = None;
        self.let_go();
    }

    fn let_go(&mut self) {
        self.down = None;
        self.show_press();
    }

    /// Whether something here was pressed.
    pub fn button_down(&mut self) -> bool {
        self.down = self.pointer.and_then(|at| self.target(at));
        self.show_press();
        self.down.is_some()
    }

    /// With Alt an event does the other of its two things.
    pub fn button_up(&mut self, alt: bool) {
        let over = self.pointer.and_then(|at| self.target(at));
        let down = self.down.take();
        self.show_press();
        let Some(target) = down.filter(|d| over.as_ref() == Some(d)) else {
            return;
        };
        match target {
            Target::Header => self.actions.push(Action::Day(self.selected)),
            Target::Weather => self.actions.push(Action::Weather),
            Target::Cell(day) => self.select(day),
            Target::Row(day, key) => {
                let row = self
                    .rows(self.board())
                    .find(|(d, r, _)| *d == day && r.key == key);
                if let Some(item) = row.and_then(|(_, r, _)| r.row.now.item()).cloned() {
                    let joins = matches!(key, Key::Event(_)) && self.can_join(&item) != alt;
                    self.ask(&item, joins);
                }
            }
        }
    }

    fn ask(&mut self, item: &Item, joins: bool) {
        self.actions.push(match &item.meeting {
            Some(meeting) if joins => Action::Join(meeting.clone()),
            _ => Action::Event(item.id.clone()),
        });
    }

    /// A click on the calendar beside the notch.
    pub fn open_live(&mut self) {
        if let Some(live) = self.beside.live.clone() {
            self.ask(&live.item, false);
        }
    }

    /// A click on the time beside the notch. `false` if there is no meeting: the island opens.
    pub fn join_live(&mut self) -> bool {
        let live = self.beside.live.clone();
        let Some(live) = live.filter(|l| l.item.meeting.is_some()) else {
            return false;
        };
        self.ask(&live.item, true);
        true
    }

    fn can_join(&self, item: &Item) -> bool {
        let now = self.time();
        let live = self.beside.live.as_ref();
        let near = item.start.duration_since(now) <= self.options.before;
        (near || live.is_some_and(|l| l.item.id == item.id)) && now < item.end - ALMOST_OVER
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    // Time

    pub fn time(&self) -> Timestamp {
        let passed = SignedDuration::from_secs_f64(self.now - self.clock.0);
        self.clock.1.checked_add(passed).unwrap_or(self.clock.1)
    }

    /// The next moment at which something happens by itself, on the clock of the island.
    pub fn next_event(&self) -> Option<f64> {
        // The player alone does not care what day it is; another page looks when it comes.
        let shown = self.stage == Stage::Open && self.page != Page::Player;
        let due = self.due.filter(|_| shown)?;
        // Not a moment too early, or it would be asked for again.
        let wait = due.duration_since(self.clock.1).as_secs_f64() + 1e-3;
        Some(self.clock.0 + wait)
    }

    /// Moves everything to `now`, by `dt` seconds. `false` if it stands still. The clock alone
    /// does not tell how long that is: it may have been set to `now` already.
    pub fn advance(&mut self, now: f64, dt: f64) -> bool {
        self.now = now;
        if self.stage == Stage::Open && self.due.is_some_and(|due| self.time() >= due) {
            self.refresh(true);
        }
        let b = &mut self.beside;
        let mut moving = false;
        for a in [
            &mut b.text.p,
            &mut b.title.p,
            &mut b.time.p,
            &mut b.ring,
            &mut b.progress,
            &mut b.sheet,
            &mut b.badge,
            &mut b.row,
            &mut b.peek,
        ] {
            moving |= a.advance(dt);
        }
        // Not a spring, but a fixed time.
        if b.sand.p.moving() {
            let p = (b.sand.p.get() + dt / motion::SAND).min(1.);
            b.sand.p.set(p);
            if p < 1. {
                b.sand.p.to(1., motion::RING);
            }
            moving |= p < 1.;
        }
        if self.stage != Stage::Open {
            return moving;
        }
        for a in [
            &mut self.comes,
            &mut self.goes,
            &mut self.weather.p,
            &mut self.weather_seen,
        ]
        .into_iter()
        .chain(self.dim.as_mut().map(|(_, a)| a))
        {
            moving |= a.advance(dt);
        }
        if !self.goes.moving() {
            self.old_page = None;
        }
        for board in &mut self.boards {
            moving |= board.advance(dt);
        }
        moving
    }

    /// Something else may have to be shown. It is worked out when it can be seen.
    fn change(&mut self) {
        if self.stage == Stage::Open {
            self.refresh(true);
        } else if self.stage == Stage::Hidden {
            self.pass_midnight();
        }
    }

    fn pass_midnight(&mut self) {
        let today = self.time().to_zoned(self.options.zone.clone()).date();
        if self.selected == self.today {
            self.selected = today;
        }
        self.today = today;
    }

    /// Works out what is shown, and sends everything there.
    fn refresh(&mut self, animated: bool) {
        self.pass_midnight();
        let now = self.time();
        let ends = self.items.iter().filter(|i| !i.all_day).map(|i| i.end);
        self.due = calendar::next_midnight(now, &self.options.zone)
            .into_iter()
            .chain(ends.filter(|end| *end > now))
            .min();

        let today = self.selected == self.today;
        let (left, right) = self.plan();
        // The half of the duo has nothing on its right, but is the same otherwise.
        let alone = self.day(self.selected, today, LEFT);
        let earlier =
            today && self.entries(self.today, false).len() > self.entries(self.today, true).len();
        let words = match (today, earlier) {
            (true, false) => [tr!("calendar-empty-today"), tr!("calendar-clear-today")],
            (true, true) => [tr!("calendar-over-today"), tr!("calendar-clear-today")],
            _ => [tr!("calendar-empty-day"), tr!("calendar-clear-day")],
        };
        let selected = self.selected;
        for board in &mut self.boards {
            let change = |s| animated.then_some(s);
            board.header.go(selected, change(motion::HEADER));
            board.words.go(words.clone(), change(motion::EMPTY));
            let rows = if board.duo { &alone } else { &left };
            let list = vec![Plan {
                // One list for all days: their rows change, not the list.
                day: Date::ZERO,
                rows: rows.clone(),
            }];
            if rows.is_empty() {
                show(&mut board.left, Content::Empty, vec![], DAY, animated);
            } else {
                show(&mut board.left, Content::List, list, DAY, animated);
            }
            for (i, cell) in board.cells.iter_mut().enumerate() {
                let to = is(i + 1 == selected.day() as usize);
                if animated {
                    cell.to(to, motion::CELL);
                } else {
                    cell.set(to);
                }
            }
        }
        let board = &mut self.boards[0];
        if right.is_empty() {
            show(
                &mut board.right,
                Content::Month,
                vec![],
                RIGHT_SIDE,
                animated,
            );
        } else {
            show(&mut board.right, Content::List, right, RIGHT_SIDE, animated);
        }
        self.show_sky(animated);
    }

    fn show_sky(&mut self, animated: bool) {
        let shown = self.options.weather && self.selected == self.today;
        let sky = self.sky.filter(|_| shown);
        if !animated {
            self.weather.set(sky);
            self.weather_seen.set(is(sky.is_some()));
            return;
        }
        if sky.is_some() {
            if self.weather_seen.get() > 0. {
                self.weather.to(sky, motion::WEATHER);
            } else {
                self.weather.set(sky);
            }
        }
        self.weather_seen.to(is(sky.is_some()), motion::WEATHER);
    }

    fn show_press(&mut self) {
        let over = self.pointer.and_then(|at| self.target(at));
        let pressed = self.down.clone().filter(|d| over.as_ref() == Some(d));
        if let Some(target) = pressed {
            if self.dim.as_ref().is_none_or(|(t, _)| *t != target) {
                self.dim = Some((target, Animated::new(0.)));
            }
            if let Some((_, p)) = &mut self.dim {
                p.to(1., motion::PRESS);
            }
        } else if let Some((_, p)) = &mut self.dim {
            p.to(0., motion::PRESS);
        }
    }

    // What is shown

    /// The events of a day, and whether they take all of it. One that is over is not shown
    /// today.
    fn entries(&self, day: Date, only_left: bool) -> Vec<(Arc<Item>, bool, Ends)> {
        let zone = &self.options.zone;
        let at = |day: Date| day.to_zoned(zone.clone()).map(|z| z.timestamp());
        let (Ok(from), Ok(to)) = (at(day), day.tomorrow().and_then(at)) else {
            return vec![];
        };
        let now = self.time();
        let over = |i: &Item| only_left && day == self.today && i.end <= now;
        let within =
            |i: &Item| i.start < to && (i.end > from || i.start == i.end && i.start >= from);
        self.items
            .iter()
            .filter(|i| within(i) && !over(i))
            .map(|i| {
                let (before, after) = (i.start < from, i.end > to);
                let ends = match (before, after) {
                    (true, _) => Ends::End,
                    (false, true) => Ends::Start,
                    (false, false) if i.start == i.end => Ends::Start,
                    _ => Ends::Both,
                };
                let whole = i.all_day || before && i.end >= to;
                (i.clone(), whole, ends)
            })
            .collect()
    }

    /// The next or running event.
    fn next(&self) -> Option<&str> {
        let now = self.time();
        let items = self.items.iter().filter(|i| !i.all_day && i.end > now);
        Some(&items.min_by_key(|i| i.start)?.id)
    }

    /// The rows of a day that is alone in its column.
    fn day(&self, day: Date, today: bool, budget: f64) -> Vec<Row> {
        let entries = self.entries(day, today);
        let rows = self.fitted(&entries, budget).0;
        let mut rows = self.rows_of(&entries, rows);
        let left = budget - used(&rows);
        let left = self.details(&mut rows, left);
        round_corner(&mut rows, left);
        rows
    }

    fn fitted(&self, entries: &[(Arc<Item>, bool, Ends)], budget: f64) -> (Rows, f64) {
        let all_day = entries.iter().filter(|e| e.1).count();
        let next = self.next();
        let next = entries
            .iter()
            .filter(|e| !e.1)
            .position(|e| Some(&*e.0.id) == next);
        fit(all_day, entries.len() - all_day, next, budget)
    }

    /// The rows of the left column, and the days of the right one. Without these there is the
    /// month.
    fn plan(&self) -> (Vec<Row>, Vec<Plan>) {
        let today = self.selected == self.today;
        if !today || self.options.always_month {
            return (self.day(self.selected, today, LEFT), vec![]);
        }
        let entries = self.entries(self.today, true);
        let (all_day, events): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| e.1);
        let mut right: Vec<Plan> = Vec::new();
        let mut budget = RIGHT;
        let mut left = Vec::new();
        if !(all_day.is_empty() && events.is_empty()) {
            let ((a, x, y), _) = spread(all_day.len(), events.len());
            let begin: Vec<_> = all_day.iter().chain(&events[..x]).cloned().collect();
            left = self.rows_of(&begin, (a, x));
            let free = LEFT - used(&left);
            let free = self.details(&mut left, free);
            round_corner(&mut left, free);

            let mut rows = self.rows_of(&events[x..], (0, y));
            if !rows.is_empty() {
                let free = RIGHT - 1. - used(&rows);
                budget = self.details(&mut rows, free);
                rows.insert(0, Row::Title(self.title(self.today)));
                right.push(Plan {
                    day: self.today,
                    rows,
                });
            }
        }
        for ahead in 1..=DAYS_AHEAD {
            if budget < 1. {
                break;
            }
            let Ok(day) = self.today.checked_add(ahead.days()) else {
                break;
            };
            let entries = self.entries(day, false);
            if entries.is_empty() {
                continue;
            }
            // The title takes 1, and needs something below it.
            if budget <= 1. {
                break;
            }
            let fits = self.fitted(&entries, budget - 1.).0;
            let mut rows = self.rows_of(&entries, fits);
            if used(&rows) > budget - 1. {
                continue;
            }
            let free = budget - 1. - used(&rows);
            budget = self.details(&mut rows, free);
            rows.insert(0, Row::Title(self.title(day)));
            right.push(Plan { day, rows });
        }
        // What is left goes to the days from the first one on.
        for plan in &mut right {
            budget = self.details(&mut plan.rows, budget);
        }
        if let Some(last) = right.last_mut() {
            round_corner(&mut last.rows, budget);
        }
        (left, right)
    }

    /// The first ones of a day, and a row for those that do not fit.
    fn rows_of(&self, entries: &[(Arc<Item>, bool, Ends)], (a, r): Rows) -> Vec<Row> {
        let customs = self.options.customs;
        let (all_day, events): (Vec<_>, Vec<_>) = entries.iter().partition(|e| e.1);
        let mut rows: Vec<Row> = Vec::new();
        for (item, ..) in &all_day[..a] {
            rows.push(Row::AllDay {
                item: item.clone(),
                sign: Sign::of(item.kind),
            });
        }
        let hidden = &all_day[a..];
        if let Some((first, ..)) = hidden.first() {
            let count = hidden.len();
            let key = match (a == 0, count <= 9) {
                (true, true) => "calendar-all-day",
                (true, false) => "calendar-all-day-many",
                (false, true) => "calendar-more-all-day",
                (false, false) => "calendar-more-all-day-many",
            };
            rows.push(Row::MoreAllDay {
                first: first.clone(),
                signs: one_of_each(hidden.iter().map(|e| &*e.0))
                    .map(|i| (Sign::of(i.kind), i.color))
                    .collect(),
                text: tr!(key, count = count, number = customs.number(count)),
            });
        }
        for (item, _, ends) in &events[..r] {
            rows.push(Row::Event {
                item: item.clone(),
                detail: None,
                time: self.span(item, *ends),
                corner: false,
            });
        }
        let hidden = &events[r..];
        if let Some((first, ..)) = hidden.first() {
            let count = hidden.len();
            let key = if r == 0 {
                "calendar-events"
            } else {
                "calendar-more-events"
            };
            rows.push(Row::More {
                first: first.clone(),
                colors: one_of_each(hidden.iter().map(|e| &*e.0))
                    .map(|i| i.color)
                    .collect(),
                text: tr!(key, count = count, number = customs.number(count)),
            });
        }
        rows
    }

    /// Spends what is left on places and meetings: first for the next event, then for all, if
    /// none is hidden. Returns the rest.
    fn details(&self, rows: &mut [Row], mut left: f64) -> f64 {
        let next = self.next();
        let hides = rows
            .iter()
            .any(|r| matches!(r, Row::MoreAllDay { .. } | Row::More { .. }));
        for only_next in [true, false] {
            if !only_next && hides {
                break;
            }
            for row in &mut *rows {
                if let Row::Event { item, detail, .. } = row
                    && detail.is_none()
                    && left >= 1.
                    && (!only_next || Some(&*item.id) == next)
                {
                    *detail = where_it_is(item);
                    left -= is(detail.is_some());
                }
            }
        }
        left
    }

    fn span(&self, item: &Item, ends: Ends) -> String {
        let time = |at| self.options.customs.time(at, &self.options.zone);
        match ends {
            Ends::Both => tr!(
                "calendar-span",
                start = time(item.start),
                end = time(item.end)
            ),
            Ends::Start => time(item.start),
            Ends::End => tr!("calendar-ends", time = time(item.end)),
        }
    }

    /// Above a day of the right column.
    fn title(&self, day: Date) -> String {
        let short = self.options.housing == Housing::Notch;
        // Today goes on there, which is not said on a real notch.
        if day == self.today && short {
            return " ".into();
        }
        if self.today.tomorrow().is_ok_and(|d| d == day) {
            let key = if short {
                "calendar-tomorrow-short"
            } else {
                "calendar-tomorrow"
            };
            return tr!(key).to_uppercase();
        }
        let number = self.options.customs.number(day.day());
        let weekday = weekday(day.weekday(), short);
        let text = if short {
            tr!("calendar-day-short", weekday = weekday, day = number)
        } else {
            tr!(
                "calendar-day-long",
                weekday = weekday,
                day = number,
                month = month(day, true)
            )
        };
        text.to_uppercase()
    }

    // Places

    fn is_on(&self, board: &Board) -> bool {
        let page = if board.duo { Page::Duo } else { Page::Calendar };
        self.page == page || self.old_page == Some(page)
    }

    /// The board of the page that is open.
    fn board(&self) -> &Board {
        &self.boards[usize::from(self.page == Page::Duo)]
    }

    /// The pages to draw and how: the one that goes and the one that comes.
    pub fn pages(&self) -> impl Iterator<Item = (Page, Look)> {
        let p = self.comes.get().clamp(0., 1.);
        let q = self.goes.get().clamp(0., 1.);
        let look = |opacity: f64, blur: f64, down: f64| Look {
            opacity,
            blur: blur * (1. - opacity),
            down: down * (1. - opacity),
            scale: 1.,
        };
        let old = self.old_page.map(|page| (page, look(q, 5.6, -12.)));
        old.into_iter().chain([(self.page, look(p, 8., 12.))])
    }

    /// The board for a page, and its place.
    pub fn shown(&self, duo: bool) -> (&Board, Rect) {
        let (w, h) = self.options.size;
        let area = if duo {
            let half = half(w);
            Rect::new(w / 2. - half, 0., half, h)
        } else {
            Rect::new(-w / 2., 0., w, h)
        };
        (&self.boards[usize::from(duo)], area)
    }

    /// Where something is in the writing direction of the user.
    pub fn place(&self, r: Rect) -> Rect {
        if self.options.right_to_left {
            r.mirrored()
        } else {
            r
        }
    }

    /// The left and the right column. The duo has the left one only.
    pub fn columns(&self, duo: bool) -> (Rect, Option<Rect>) {
        let (_, area) = self.shown(duo);
        let (top, left, right, bottom) = match self.options.housing {
            _ if duo => (18., 16., 18., 16.),
            Housing::Pill => (21., 22., 22., 13.),
            _ => (18., 18., 18., 16.),
        };
        let inner = Rect::new(
            area.x + left,
            top,
            area.w - left - right,
            area.h - top - bottom,
        );
        if duo {
            return (inner, None);
        }
        let w = (inner.w - COLUMN_GAP) / 2.;
        (
            Rect { w, ..inner },
            Some(Rect {
                x: inner.x + w + COLUMN_GAP,
                w,
                ..inner
            }),
        )
    }

    /// The duo has its texts at the far side of a real notch.
    pub fn header_is_trailing(&self, duo: bool) -> bool {
        duo && self.options.housing == Housing::Notch
    }

    /// Of weekday and number.
    pub fn header_at(&self, duo: bool) -> Rect {
        let column = self.columns(duo).0;
        let w = 64.;
        let x = if self.header_is_trailing(duo) {
            column.right() - w
        } else {
            column.x
        };
        Rect::new(x, column.y, w, HEADER)
    }

    /// The list of the left column.
    fn list_at(&self, duo: bool) -> Rect {
        let column = self.columns(duo).0;
        let y = column.y + HEADER - 3. + 7.;
        Rect::new(column.x, y, column.w, column.y + column.h - 7. - y)
    }

    /// The two lines of an empty day.
    pub fn words_at(&self, duo: bool) -> [Rect; 2] {
        let c = self.columns(duo).0;
        let bottom = c.y + c.h - 9.;
        [2. * 13.5 + 2., 13.5].map(|up| Rect::new(c.x, bottom - up, c.w, 13.5))
    }

    pub fn weather_at(&self, duo: bool) -> Rect {
        let [first, _] = self.words_at(duo);
        Rect::new(first.x, first.y - 4. - 15.5, first.w, 15.5)
    }

    /// The rows of a section, above which `top` is the column.
    pub fn rows_at<'a>(
        &self,
        section: &'a Section,
        top: Rect,
    ) -> impl Iterator<Item = (&'a Shown, Rect)> + use<'a> {
        let y = top.y + section.y.get();
        section
            .rows
            .iter()
            .map(move |r| (r, Rect::new(top.x, y + r.y.get(), top.w, r.h.get())))
    }

    /// Where the sections of the left or right column begin.
    pub fn list_top(&self, duo: bool, right: bool) -> Rect {
        match self.columns(duo).1 {
            Some(column) if right => column,
            _ => self.list_at(duo),
        }
    }

    /// What can be clicked of a board, with the place where it will be.
    fn rows<'a>(
        &self,
        board: &'a Board,
    ) -> impl Iterator<Item = (Date, &'a Shown, Rect)> + use<'a> {
        let duo = board.duo;
        let tops = [self.list_top(duo, false), self.list_top(duo, true)];
        let panels = [board.left.last(), board.right.last()];
        panels.into_iter().zip(tops).flat_map(|(panel, top)| {
            let sections = panel.into_iter().flat_map(|p| &p.sections);
            sections.filter(|s| !s.fade.leaves).flat_map(move |s| {
                let rows = s.rows.iter().filter(|r| !r.fade.leaves);
                rows.map(move |r| {
                    let y = top.y + s.y.target() + r.y.target();
                    (s.day, r, Rect::new(top.x, y, top.w, r.h.target()))
                })
            })
        })
    }

    /// The name of the month, and the row of weekdays.
    pub fn month_at(&self) -> Option<[Rect; 2]> {
        let column = self.columns(false).1?;
        let g = Grid::of(self.selected, self.options.customs.first);
        let y = column.y + LINE + g.gap;
        Some([
            Rect::new(column.x, column.y, column.w, LINE),
            Rect::new(column.x, y, column.w, g.weekdays),
        ])
    }

    pub fn cells(&self) -> Vec<Cell> {
        let Some([_, top]) = self.month_at() else {
            return vec![];
        };
        let customs = self.options.customs;
        let g = Grid::of(self.selected, customs.first);
        let first = self.selected.first_of_month();
        let w = top.w / 7.;
        let days = 1..=first.days_in_month();
        days.filter_map(|d| {
            let day = first.with().day(d).build().ok()?;
            let n = g.before + d as usize - 1;
            let at = Rect::new(
                top.x + w * (n % 7) as f64,
                top.y + top.h + g.week * (n / 7) as f64,
                w,
                g.week,
            );
            let marks = if self.options.indicators {
                let entries = self.entries(day, false);
                let each = one_of_each(entries.iter().map(|e| &*e.0));
                each.map(|i| i.color).take(3).collect()
            } else {
                vec![]
            };
            Some(Cell {
                day,
                at,
                size: (g.week - 1.5).clamp(14., 18.),
                weekend: customs.is_weekend(day.weekday()),
                today: day == self.today,
                selected: self.boards[0].cells[d as usize - 1].get(),
                marks,
            })
        })
        .collect()
    }

    /// The letters above the month, and whether it is the weekend.
    pub fn letters(&self) -> [(String, bool); 7] {
        let customs = self.options.customs;
        std::array::from_fn(|i| {
            let day = customs.first.wrapping_add(i as i64);
            (
                tr!(&format!("calendar-letter-{}", name_of(day))),
                customs.is_weekend(day),
            )
        })
    }

    /// Weekday, number and month of a day, for the header and above the grid.
    pub fn names(&self, day: Date) -> (String, String, String) {
        let short = self.options.housing == Housing::Notch;
        (
            weekday(day.weekday(), short).to_uppercase(),
            self.options.customs.number(day.day()),
            month(day, short).to_uppercase(),
        )
    }

    /// What is under the pointer.
    pub fn target(&self, (x, y): (f64, f64)) -> Option<Target> {
        if self.stage != Stage::Open || self.page == Page::Player {
            return None;
        }
        let at = if self.options.right_to_left {
            (-x, y)
        } else {
            (x, y)
        };
        let board = self.board();
        if let Some((day, row, _)) = self
            .rows(board)
            .find(|(_, r, place)| r.key != Key::Title && place.contains(at))
        {
            return Some(Target::Row(day, row.key.clone()));
        }
        if self.header_at(board.duo).contains(at) {
            return Some(Target::Header);
        }
        let shows = |panels: &[Panel], c| panels.last().is_some_and(|p| p.content == c);
        if shows(&board.left, Content::Empty)
            && self.weather_seen.target() > 0.
            && self.weather_at(board.duo).contains(at)
        {
            return Some(Target::Weather);
        }
        if shows(&board.right, Content::Month) {
            let cell = self.cells().into_iter().find(|c| c.at.contains(at))?;
            return Some(Target::Cell(cell.day));
        }
        None
    }

    /// Whether the button is held on this, for what changes at once.
    pub fn is_pressed(&self, target: &Target) -> bool {
        self.dim
            .as_ref()
            .is_some_and(|(t, p)| t == target && p.target() > 0.)
    }

    /// How far this is pressed, for what fades.
    pub fn pressed(&self, target: &Target) -> f64 {
        match &self.dim {
            Some((t, p)) if t == target => p.get().clamp(0., 1.),
            _ => 0.,
        }
    }
}

/// Which of its times an event shows on a day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ends {
    Both,
    Start,
    End,
}

/// The player's half of the duo, as it is on the display.
#[derive(Clone, Copy, Debug)]
pub struct Player {
    pub artwork: Rect,
    /// Title and artist.
    pub titles: [Rect; 2],
    pub controls: [(Control, Rect); 3],
}

impl Player {
    pub fn new(agenda: &Agenda) -> Self {
        let (w, _) = agenda.options.size;
        let place = |r| agenda.place(r);
        let (x, inner) = (-w / 2. + 18., half(w) - 18. - 16.);
        let top = 18. + 55. + 2.5 + 7.;
        let buttons = top + 16. + 1.5 + 15.5 + 2.5 + 3.;
        let left = place(Rect::new(x + 3., buttons, inner - 6., 40.));
        let cell = left.w / 3.;
        // They are in the same order everywhere.
        let control = |i, c| {
            (
                c,
                Rect::new(left.x + cell * f64::from(i), left.y, cell, left.h),
            )
        };
        Self {
            artwork: place(Rect::new(x, 18., 55., 55.)),
            titles: [
                place(Rect::new(x - 2., top, inner, 16.)),
                place(Rect::new(x - 2., top + 17.5, inner, 15.5)),
            ],
            controls: [
                control(0, Control::Previous),
                control(1, Control::PlayPause),
                control(2, Control::Next),
            ],
        }
    }

    /// Nothing for those that are not there.
    pub fn control(&self, control: Control) -> Option<Rect> {
        let found = self.controls.iter().find(|(c, _)| *c == control);
        found.map(|(_, at)| *at)
    }
}

/// The width of a half of the duo.
pub fn half(w: f64) -> f64 {
    ((w - 1.) / 2.).floor()
}

fn used(rows: &[Row]) -> f64 {
    rows.iter()
        .map(|r| match r {
            Row::Event { detail, .. } => 1.5 + is(detail.is_some()),
            _ => 1.,
        })
        .sum()
}

/// The last event is in the corner if nothing could come below it.
fn round_corner(rows: &mut [Row], left: f64) {
    let hides = rows
        .iter()
        .any(|r| matches!(r, Row::MoreAllDay { .. } | Row::More { .. }));
    if let Some(Row::Event { corner, .. }) = rows.last_mut() {
        *corner = left < 1. && !hides;
    }
}

fn where_it_is(item: &Item) -> Option<(bool, String)> {
    let place = item.place.lines().map(str::trim).find(|l| !l.is_empty());
    let meeting = item.meeting.as_ref().map(|m| match m.service {
        Service::FaceTime => "FaceTime",
        Service::Zoom => "Zoom",
        Service::GoogleMeet => "Google Meet",
        Service::Teams => "Microsoft Teams",
        Service::Webex => "Webex",
    });
    place
        .map(|p| (true, p.to_owned()))
        .or(meeting.map(|m| (false, m.to_owned())))
}

/// The first event of each calendar.
fn one_of_each<'a>(items: impl Iterator<Item = &'a Item>) -> impl Iterator<Item = &'a Item> {
    let mut seen: Vec<&str> = vec![];
    items.filter(move |i| {
        let new = !seen.contains(&&*i.calendar);
        if new {
            seen.push(&i.calendar);
        }
        new
    })
}

const fn name_of(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "mon",
        Weekday::Tuesday => "tue",
        Weekday::Wednesday => "wed",
        Weekday::Thursday => "thu",
        Weekday::Friday => "fri",
        Weekday::Saturday => "sat",
        Weekday::Sunday => "sun",
    }
}

fn weekday(day: Weekday, short: bool) -> String {
    let form = if short { "short" } else { "long" };
    tr!(&format!("calendar-weekday-{form}-{}", name_of(day)))
}

fn month(day: Date, short: bool) -> String {
    let form = if short { "short" } else { "long" };
    tr!(&format!("calendar-month-{form}-{}", day.month()))
}

/// The month as rows of weeks.
struct Grid {
    /// Empty days before the first one.
    before: usize,
    week: f64,
    weekdays: f64,
    gap: f64,
}

impl Grid {
    fn of(day: Date, first: Weekday) -> Self {
        let begin = day.first_of_month();
        let before = first.until(begin.weekday()) as usize;
        let weeks = (before + begin.days_in_month() as usize).div_ceil(7);
        let (week, weekdays, gap) = match weeks {
            4 => (24., 22., 7.),
            5 => (20., 18., 6.),
            _ => (100. / 6., 16., 5.),
        };
        Self {
            before,
            week,
            weekdays,
            gap,
        }
    }
}

// ---- How it gets there -------------------------------------------------------------------------

/// Another content comes as the old one goes; the same one changes its rows.
fn show(panels: &mut Vec<Panel>, content: Content, plans: Vec<Plan>, enter: Enter, animated: bool) {
    let spring = if content == Content::Empty {
        motion::EMPTY
    } else {
        motion::LIST
    };
    if !animated {
        panels.clear();
    }
    let same = panels.last().is_some_and(|p| p.content == content);
    if !same {
        for p in panels.iter_mut().filter(|p| !p.fade.leaves) {
            p.fade.leave(spring);
        }
        // It may be on its way out still.
        if let Some(at) = panels.iter().position(|p| p.content == content) {
            let mut back = panels.remove(at);
            back.fade.stay(spring);
            panels.push(back);
        } else {
            panels.push(Panel {
                content,
                fade: if animated {
                    Fade::come(enter, spring)
                } else {
                    Fade::still(enter)
                },
                sections: Vec::new(),
            });
        }
    }
    if let Some(panel) = panels.last_mut() {
        // What is new in a list that comes itself does not move in it.
        arrange(&mut panel.sections, plans, same && animated);
    }
}

fn arrange(sections: &mut Vec<Section>, plans: Vec<Plan>, animated: bool) {
    if !animated {
        sections.clear();
    }
    for s in &mut *sections {
        if plans.iter().all(|p| p.day != s.day) && !s.fade.leaves {
            s.fade.leave(motion::LIST);
        }
    }
    let mut y = 0.;
    for (i, plan) in plans.into_iter().enumerate() {
        let old = sections.iter_mut().find(|s| s.day == plan.day);
        let section = if let Some(s) = old {
            s.y.to(y, motion::LIST);
            if s.fade.leaves {
                s.fade.stay(motion::LIST);
            }
            s
        } else {
            let enter = if i == 0 { FIRST_SECTION } else { SLIDE };
            sections.push(Section {
                day: plan.day,
                y: Animated::pixels(y),
                fade: if animated {
                    Fade::come(enter, motion::LIST)
                } else {
                    Fade::still(enter)
                },
                rows: Vec::new(),
            });
            sections.last_mut().expect("it was just put there")
        };
        y += stack(&mut section.rows, plan.rows, i == 0, animated) + SECTION_GAP;
    }
}

/// Puts the rows below each other, and returns how high they are together.
fn stack(shown: &mut Vec<Shown>, rows: Vec<Row>, first: bool, animated: bool) -> f64 {
    // A section that comes itself has no rows yet, and they do not move in it.
    let animated = animated && !shown.is_empty();
    let keys: Vec<Key> = rows.iter().map(Row::key).collect();
    for s in &mut *shown {
        if !keys.contains(&s.key) && !s.fade.leaves {
            s.fade.leave(motion::LIST);
        }
    }
    let mut y = 0.;
    for (row, key) in rows.into_iter().zip(keys) {
        // The first title of a column has some room around it.
        let (above, below) = match row {
            Row::Title(_) if first => (1., 3.),
            _ => (0., 0.),
        };
        y += above;
        let h = row.height();
        if let Some(s) = shown.iter_mut().find(|s| s.key == key) {
            s.y.to(y, motion::LIST);
            s.h.to(h, motion::LIST);
            s.row.to(row, motion::LIST);
            if s.fade.leaves {
                s.fade.stay(motion::LIST);
            }
        } else {
            let enter = row.enters();
            shown.push(Shown {
                key,
                row: Change::new(row),
                y: Animated::pixels(y),
                h: Animated::pixels(h),
                fade: if animated {
                    Fade::come(enter, motion::LIST)
                } else {
                    Fade::still(enter)
                },
            });
        }
        y += h + below + ROW_GAP;
    }
    (y - ROW_GAP).max(0.)
}

impl Board {
    fn advance(&mut self, dt: f64) -> bool {
        let mut moving = self.header.p.advance(dt) | self.words.p.advance(dt);
        for cell in &mut self.cells {
            moving |= cell.advance(dt);
        }
        for panels in [&mut self.left, &mut self.right] {
            for panel in &mut *panels {
                moving |= panel.fade.advance(dt);
                for s in &mut panel.sections {
                    moving |= s.y.advance(dt) | s.fade.advance(dt);
                    for r in &mut s.rows {
                        moving |= r.y.advance(dt)
                            | r.h.advance(dt)
                            | r.fade.advance(dt)
                            | r.row.p.advance(dt);
                    }
                    s.rows.retain(|r| !r.fade.gone());
                }
                panel.sections.retain(|s| !s.fade.gone());
            }
            panels.retain(|p| !p.fade.gone());
        }
        moving
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    /// A Friday.
    const TODAY: Date = date(2027, 1, 15);
    const WIDE: [Housing; 3] = [Housing::Notch, Housing::Simulated, Housing::Pill];

    impl Agenda {
        fn step(&mut self, now: f64) -> bool {
            self.advance(now, (now - self.now).clamp(0., 1. / 30.))
        }
    }

    fn at(day: Date, hour: i8, minute: i8) -> Timestamp {
        let time = day.at(hour, minute, 0, 0);
        time.to_zoned(TimeZone::UTC).unwrap().timestamp()
    }

    fn event(id: &str, day: Date, hour: i8) -> Item {
        Item {
            id: id.into(),
            calendar: id.into(),
            color: [1, 2, 3],
            kind: Kind::Regular,
            title: id.into(),
            start: at(day, hour, 0),
            end: at(day, hour, 30),
            all_day: false,
            place: String::new(),
            meeting: None,
        }
    }

    fn whole(id: &str, day: Date) -> Item {
        Item {
            all_day: true,
            end: at(day.tomorrow().unwrap(), 0, 0),
            ..event(id, day, 0)
        }
    }

    fn placed(item: Item) -> Item {
        Item {
            place: "Room 1".into(),
            ..item
        }
    }

    fn meeting() -> Meeting {
        Meeting {
            service: Service::Zoom,
            url: "https://example.com".into(),
        }
    }

    fn many(all_day: usize, events: usize) -> Vec<Item> {
        let whole = (0..all_day).map(|i| whole(&format!("a{i}"), TODAY));
        let events = (0..events).map(|i| placed(event(&format!("e{i}"), TODAY, 10 + i as i8)));
        whole.chain(events).collect()
    }

    /// Open at 9 o'clock.
    fn agenda(items: Vec<Item>, change: impl FnOnce(&mut Options)) -> Agenda {
        let mut options = Options::default();
        change(&mut options);
        let mut a = Agenda::new(options);
        a.set_clock(0., at(TODAY, 9, 0));
        a.set_events(items);
        a.open(Page::Calendar);
        a
    }

    fn settle(a: &mut Agenda) {
        let end = a.now + 4.;
        while a.now < end {
            a.step(a.now + 1. / 120.);
        }
    }

    fn keys(panel: &Panel) -> Vec<Vec<Key>> {
        let rows = |s: &Section| s.rows.iter().map(|r| r.key.clone()).collect();
        panel.sections.iter().map(rows).collect()
    }

    fn e(id: &str) -> Key {
        Key::Event(id.into())
    }

    /// Where the row with this key is on the display.
    fn place(a: &Agenda, key: &Key) -> (f64, f64) {
        let (_, _, r) = a.rows(a.board()).find(|(_, r, _)| r.key == *key).unwrap();
        a.place(r).middle()
    }

    fn click(a: &mut Agenda, at: (f64, f64), alt: bool) -> Vec<Action> {
        a.pointer_moved(at);
        assert!(a.button_down());
        a.button_up(alt);
        a.take_actions()
    }

    #[test]
    fn what_fits_on_one_day() {
        for (all_day, events, rows, used) in [
            (0, 1, (0, 1), 1.5),
            (0, 2, (0, 2), 3.),
            (0, 3, (0, 2), 4.),
            (4, 0, (4, 0), 4.),
            (5, 0, (3, 0), 4.),
            (1, 2, (1, 2), 4.),
            // One row for both, or the second event would not fit.
            (2, 2, (0, 2), 4.),
            (3, 4, (0, 1), 3.5),
        ] {
            assert_eq!(
                fit(all_day, events, None, LEFT),
                (rows, used),
                "{all_day} {events}"
            );
        }
        // The next one is too far down: as if it was not asked for.
        assert_eq!(fit(0, 5, Some(3), LEFT).0, (0, 2));
        assert_eq!(fit(1, 2, None, 0.5), ((0, 0), 0.));
    }

    #[test]
    fn today_goes_on_at_the_right() {
        assert_eq!(spread(0, 1), ((0, 1, 0), (1.5, 0.)));
        assert_eq!(spread(1, 3), ((1, 2, 1), (4., 1.5)));
        assert_eq!(spread(0, 5), ((0, 2, 3), (3., 4.5)));
        assert_eq!(spread(0, 6), ((0, 2, 2), (3., 4.)));
        for all_day in 0..9 {
            for events in 0..12 {
                let (_, (l, r)) = spread(all_day, events);
                assert!(l <= LEFT && r <= RIGHT - 1., "{all_day} {events}");
            }
        }
    }

    #[test]
    fn hidden_events_are_counted_at_the_right() {
        let a = agenda(many(0, 6), |_| {});
        let board = &a.boards[0];
        assert_eq!(keys(&board.left[0]), [[e("e0"), e("e1")]]);
        assert_eq!(
            keys(&board.right[0]),
            [[Key::Title, e("e2"), e("e3"), Key::More]]
        );
        // The duo has one column.
        assert_eq!(keys(&a.boards[1].left[0]), [[e("e0"), e("e1"), Key::More]]);
    }

    #[test]
    fn places_are_shown_if_there_is_room() {
        let details = |a: &Agenda, i: usize| -> Vec<bool> {
            let rows = &a.boards[i].left[0].sections[0].rows;
            let has = |r: &Shown| {
                matches!(
                    &r.row.now,
                    Row::Event {
                        detail: Some(_),
                        ..
                    }
                )
            };
            rows.iter().map(has).collect()
        };
        assert_eq!(details(&agenda(many(0, 1), |_| {}), 1), [true]);
        // Only for the next one.
        assert_eq!(details(&agenda(many(0, 2), |_| {}), 1), [true, false]);
        assert_eq!(details(&agenda(many(1, 2), |_| {}), 1), [false; 3]);
    }

    #[test]
    fn the_next_days_come_after_today_and_the_month_if_there_are_none() {
        let day = |n: i64| TODAY + n.days();
        let a = agenda(vec![event("x", day(1), 9), event("y", day(6), 9)], |_| {});
        let board = &a.boards[0];
        assert_eq!(board.left[0].content, Content::Empty);
        let days: Vec<_> = board.right[0].sections.iter().map(|s| s.day).collect();
        assert_eq!(days, [day(1), day(6)]);
        for a in [
            agenda(vec![event("far", day(8), 9)], |_| {}),
            agenda(vec![event("x", day(1), 9)], |o| o.always_month = true),
        ] {
            assert_eq!(a.boards[0].right[0].content, Content::Month);
        }
    }

    #[test]
    fn an_event_goes_when_it_is_over_and_a_day_at_midnight() {
        let mut a = agenda(many(0, 2), |_| {});
        // 10:30 is 90 minutes away.
        let due = a.next_event().unwrap();
        assert!((due - 5400.).abs() < 0.01, "{due}");
        assert!(a.step(due));
        settle(&mut a);
        assert_eq!(keys(&a.boards[0].left[0]), [[e("e1")]]);
        // And the last one, and then the day.
        a.step(a.next_event().unwrap());
        settle(&mut a);
        assert_eq!(a.boards[0].left[0].content, Content::Empty);
        assert_eq!(a.boards[0].words.now[0], tr!("calendar-over-today"));
        a.step(a.next_event().unwrap());
        assert_eq!(a.selected(), TODAY.tomorrow().unwrap());
        assert_eq!(a.boards[0].words.now[0], tr!("calendar-empty-today"));
    }

    #[test]
    fn another_day_changes_the_rows_and_then_all_is_still() {
        let next = TODAY.tomorrow().unwrap();
        let mut a = agenda(vec![event("x", TODAY, 12), event("y", next, 12)], |o| {
            o.always_month = true;
        });
        assert!(!a.step(0.01), "it opens as it is");
        let cell = a.cells().into_iter().find(|c| c.day == next).unwrap();
        assert_eq!(click(&mut a, cell.at.middle(), false), []);
        assert_eq!(a.selected(), next);
        assert!(a.step(a.now + 0.01));
        assert_eq!(
            keys(&a.boards[0].left[0]),
            [[e("x"), e("y")]],
            "both for a moment"
        );
        a.pointer_left();
        settle(&mut a);
        assert!(!a.step(a.now + 0.01));
        assert_eq!(keys(&a.boards[0].left[0]), [[e("y")]]);
        let selected: Vec<_> = a.cells().into_iter().filter(|c| c.selected > 0.5).collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].day, next);
        // It opens with today again.
        a.close();
        assert_eq!(a.selected(), next, "not while it can be seen");
        a.closed();
        assert_eq!(a.selected(), TODAY);
        assert_eq!(a.next_event(), None, "nothing to wake up for");
        assert!(!a.step(a.now + 0.01));
    }

    #[test]
    fn a_page_replaces_another_one() {
        let mut a = agenda(many(0, 1), |_| {});
        a.turn(Page::Duo);
        assert_eq!(a.pages().count(), 2);
        settle(&mut a);
        let pages: Vec<_> = a.pages().collect();
        assert_eq!(pages.len(), 1);
        assert_eq!((pages[0].0, pages[0].1.opacity), (Page::Duo, 1.));
        assert!(!a.step(a.now + 0.01));
        assert!(a.next_event().is_some());
        a.turn(Page::Player);
        assert_eq!(a.next_event(), None);
    }

    #[test]
    fn rows_are_where_they_are_drawn_in_both_directions() {
        for right_to_left in [false, true] {
            let mut a = agenda(many(1, 1), |o| {
                o.right_to_left = right_to_left;
                o.always_month = true;
            });
            let at = place(&a, &e("e0"));
            assert_eq!(at.0 > 0., right_to_left);
            assert_eq!(click(&mut a, at, false), [Action::Event("e0".into())]);
            let header = a.place(a.header_at(false)).middle();
            assert_eq!(click(&mut a, header, false), [Action::Day(TODAY)]);
            for cell in a.cells() {
                let at = a.place(cell.at).middle();
                assert_eq!(a.target(at), Some(Target::Cell(cell.day)));
            }
            // The first day of the week is where the writing begins.
            let sunday = a
                .cells()
                .into_iter()
                .find(|c| c.day == date(2027, 1, 11))
                .unwrap();
            let friday = a.cells().into_iter().find(|c| c.day == TODAY).unwrap();
            let left = a.place(sunday.at).x < a.place(friday.at).x;
            assert_eq!(left, !right_to_left);
        }
    }

    #[test]
    fn letting_go_elsewhere_does_nothing() {
        let mut a = agenda(many(0, 1), |_| {});
        let at = place(&a, &e("e0"));
        a.pointer_moved(at);
        assert!(a.button_down());
        assert!(a.is_pressed(&Target::Row(a.rows(a.board()).next().unwrap().0, e("e0"))));
        a.pointer_moved((0., 170.));
        a.button_up(false);
        assert_eq!(a.take_actions(), []);
        assert!(!a.button_down(), "nothing is there");
    }

    #[test]
    fn a_meeting_is_joined_shortly_before_it() {
        let meets = |hour| Item {
            meeting: Some(meeting()),
            ..event("m", TODAY, hour)
        };
        let (join, show) = (Action::Join(meeting()), Action::Event("m".into()));
        for (hour, alt, wanted) in [
            (9, false, &join),
            (9, true, &show),
            (11, false, &show),
            (11, true, &join),
        ] {
            let mut a = agenda(vec![meets(hour)], |_| {});
            let at = place(&a, &e("m"));
            assert_eq!(click(&mut a, at, alt), std::slice::from_ref(wanted));
        }
    }

    #[test]
    fn nothing_is_outside_of_the_island() {
        for housing in WIDE {
            for (all_day, events, later) in
                (0..6).flat_map(|a| (0..8).flat_map(move |e| (0..4).map(move |l| (a, e, l))))
            {
                let mut items = many(all_day, events);
                for day in 1..=later {
                    let day = TODAY + day.days();
                    items.push(placed(event(&format!("l{day}"), day, 9)));
                }
                let mut a = agenda(items, |o| o.housing = housing);
                for page in [Page::Calendar, Page::Duo] {
                    a.open(page);
                    let duo = page == Page::Duo;
                    let (left, right) = a.columns(duo);
                    for (_, row, r) in a.rows(a.board()) {
                        let c = [Some(left), right]
                            .into_iter()
                            .flatten()
                            .find(|c| c.x == r.x);
                        let c = c.expect("it is in a column");
                        assert!(
                            r.right() <= c.right() && r.y >= c.y && r.y + r.h <= c.y + c.h,
                            "{housing:?} {page:?} {all_day} {events} {later}: {:?} {r:?} {c:?}",
                            row.key
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn months_and_the_player_fit() {
        for housing in WIDE {
            let mut a = agenda(vec![], |o| o.housing = housing);
            let (w, h) = a.options.size;
            // Of four, five and six weeks.
            for day in [date(2026, 2, 3), date(2027, 3, 3), date(2027, 1, 3)] {
                a.selected = day;
                let cells = a.cells();
                assert_eq!(cells.len(), day.days_in_month() as usize);
                assert!(
                    cells
                        .iter()
                        .all(|c| c.at.right() <= w / 2. && c.at.y + c.at.h <= h)
                );
            }
            for (_, r) in Player::new(&a).controls {
                assert!(r.x >= -w / 2. && r.right() <= 0. && r.y + r.h <= h);
            }
        }
    }

    #[test]
    fn a_long_event_has_its_times_on_its_ends() {
        let long = Item {
            end: at(TODAY + 2.days(), 11, 0),
            ..event("long", TODAY, 20)
        };
        let a = agenda(vec![long], |_| {});
        let of = |n: i64| {
            let day = TODAY + n.days();
            let (_, whole, ends) = a.entries(day, false).pop().unwrap();
            (whole, ends)
        };
        assert_eq!(of(0), (false, Ends::Start));
        assert!(of(1).0, "all of the day");
        assert_eq!(of(2), (false, Ends::End));
        assert!(a.entries(TODAY + 3.days(), false).is_empty());
    }

    #[test]
    fn customs_follow_the_region() {
        let egypt = Customs::of("ar_EG.UTF-8");
        assert_eq!(egypt.first, Weekday::Saturday);
        assert!(egypt.is_weekend(Weekday::Friday) && egypt.is_weekend(Weekday::Saturday));
        assert!(!egypt.is_weekend(Weekday::Sunday));
        assert!(egypt.half_days);
        assert_eq!(egypt.digits("10:45"), "١٠:٤٥");
        // English texts with the days of Egypt.
        assert_eq!(Customs::of("en_EG").digits("10"), "10");
        let america = Customs::of("en_US.UTF-8");
        assert_eq!(america.first, Weekday::Sunday);
        assert!(america.half_days && !america.is_weekend(Weekday::Friday));
        for plain in ["C", "", "de_DE.UTF-8"] {
            let c = Customs::of(plain);
            assert_eq!((c.first, c.half_days), (Weekday::Monday, false));
        }
    }

    #[test]
    fn what_opens_depends_on_what_happens() {
        let choice = Choice {
            player: true,
            calendar: true,
            playing: false,
            event: false,
            idle: Some(Page::Calendar),
            force: false,
            most_recent: false,
        };
        let opens = |playing, event| {
            Choice {
                playing,
                event,
                ..choice
            }
            .opens()
        };
        assert_eq!(opens(true, true), Some(Page::Duo));
        assert_eq!(opens(true, false), Some(Page::Player));
        assert_eq!(opens(false, true), Some(Page::Calendar));
        assert_eq!(opens(false, false), Some(Page::Calendar));
        assert_eq!(choice.after(Page::Calendar), Some(Page::Player));
        let alone = Choice {
            calendar: false,
            ..choice
        };
        assert_eq!(alone.opens(), None);
        assert_eq!(alone.after(Page::Player), None);
    }

    #[test]
    fn the_event_beside_the_notch_moves_only_when_it_changes() {
        let mut a = agenda(vec![], |_| {});
        let live = |running, left: f64| Live {
            item: Arc::new(event("x", TODAY, 9)),
            running,
            left,
            progress: if running { 1. - left / 1800. } else { 0. },
        };
        a.set_live(Some(live(false, 120.)), false);
        assert!(!a.step(0.01), "it is not seen yet");
        a.beside.row.set(1.);
        a.set_live(Some(live(false, 120.)), false);
        assert!(!a.step(0.02));
        a.set_live(Some(live(true, 1700.)), true);
        assert!(a.step(0.03));
        settle(&mut a);
        assert!(!a.step(a.now + 0.01));
        let b = &a.beside;
        assert_eq!((b.ring.get(), b.sheet.get(), b.badge.get()), (1., 0., 1.));
    }
}
