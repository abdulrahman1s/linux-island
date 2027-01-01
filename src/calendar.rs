//! Events of the user's calendars, from Evolution Data Server (D-Bus), which also has those of
//! GNOME Online Accounts. And the rules for what the island shows of them, and when.
//!
//! One thread sleeps until the bus or a command wakes it. The server tells of changes through
//! "views". It sends a repeating event once, so the single dates are worked out here.
//!
//! Invitations come from other people, so nothing here trusts their text.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    num::NonZeroU32,
    pin::Pin,
    process::{Command as Program, Stdio},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    task::{Context, Poll, Wake, Waker},
    thread::{self, Thread},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use jiff::{
    SignedDuration, Timestamp, ToSpan,
    civil::{Date, DateTime, Weekday},
    tz::{Offset, TimeZone},
};
use zbus::{
    Connection, MessageStream, OwnedObjectPath, OwnedVariant, Variant,
    export::{futures_core::Stream, serde::Serialize},
    message::{Flags, Message, Type},
};

const BUS: &str = "org.freedesktop.DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const OBJECTS: &str = "org.freedesktop.DBus.ObjectManager";
const SERVER: &str = "org.gnome.evolution.dataserver";
const SOURCES: &str = "org.gnome.evolution.dataserver.Sources5";
const SOURCES_PATH: &str = "/org/gnome/evolution/dataserver/SourceManager";
const SOURCE: &str = "org.gnome.evolution.dataserver.Source";
const CALENDARS: &str = "org.gnome.evolution.dataserver.Calendar8";
const FACTORY: &str = "org.gnome.evolution.dataserver.CalendarFactory";
const FACTORY_PATH: &str = "/org/gnome/evolution/dataserver/CalendarFactory";
const CALENDAR: &str = "org.gnome.evolution.dataserver.Calendar";
const VIEW: &str = "org.gnome.evolution.dataserver.CalendarView";

/// For the other signals of the same change.
const COALESCE: Duration = Duration::from_millis(50);
/// How long calendars that are ready wait for one that is not.
const HOLD: Duration = Duration::from_secs(3);
/// After a calendar could not be opened; each time four times as long.
const RETRY: Duration = Duration::from_secs(5);
const MAX_TRIES: u32 = 5;
/// A server that ran this long has not failed at once.
const STABLE: Duration = Duration::from_secs(600);
const MAX_TEXT: usize = 500;
const MAX_NOTES: usize = 64 << 10;
/// Against rules that never give a date.
const MAX_PERIODS: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Regular,
    Holiday,
    Birthday,
    /// Not of a calendar.
    Prayer,
}

/// What the user answered to an invitation. Declined events are not reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    Waiting,
    Accepted,
    Tentative,
    Declined,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Calendar {
    pub id: String,
    pub name: String,
    /// 0xRRGGBB.
    pub color: Option<u32>,
    /// Whether the user ticked it in a calendar app.
    pub selected: bool,
    /// Of its account, in lower case.
    emails: Vec<String>,
    birthdays: bool,
    subscribed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// The same for the same event, also after it was moved.
    pub id: String,
    uid: String,
    /// Which one of a repeating event, as the server calls it.
    instance: Option<String>,
    pub calendar: Arc<Calendar>,
    pub kind: Kind,
    pub title: String,
    pub start: Timestamp,
    /// Not part of it any more. All-day events begin and end at midnight.
    pub end: Timestamp,
    pub all_day: bool,
    pub repeats: bool,
    pub location: String,
    pub meeting: Option<Meeting>,
    /// `None` if the user is not one of the invited.
    pub response: Option<Response>,
}

/// Sorted by start.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// `false` if there is no Evolution Data Server.
    pub available: bool,
    pub calendars: Vec<Arc<Calendar>>,
    pub events: Vec<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    FaceTime,
    Zoom,
    GoogleMeet,
    Teams,
    Webex,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meeting {
    pub service: Service,
    pub url: String,
}

impl Meeting {
    fn find(text: &str) -> Option<Self> {
        let cut = |c: char| c.is_whitespace() || "<>\"'`|()[]{}\\".contains(c);
        text.split(cut).find_map(|word| {
            let word = word.trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_']);
            // Glued to a word, as in "Join:https://", or without a scheme.
            let start = ["https://", "http://", "zoommtg:", "msteams:", "facetime:"]
                .iter()
                .filter_map(|scheme| word.to_ascii_lowercase().find(scheme))
                .min();
            let url = match start {
                Some(start) => word[start..].replace("&amp;", "&"),
                None if word.contains('/') => format!("https://{word}"),
                None => return None,
            };
            Self::of(url)
        })
    }

    fn of(url: String) -> Option<Self> {
        let lower = url.to_ascii_lowercase();
        let (scheme, rest) = lower.split_once(':')?;
        let rest = rest.trim_start_matches('/');
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (host, path) = rest.split_at(end);
        // What stands before an @ is a name, not the host.
        let host = host.rsplit('@').next()?.split(':').next()?;
        let of = |domain: &str| {
            let before = host.strip_suffix(domain);
            before.is_some_and(|b| b.is_empty() || b.ends_with('.'))
        };
        let service = match scheme {
            "facetime" => Service::FaceTime,
            "zoommtg" => Service::Zoom,
            "msteams" => Service::Teams,
            _ if host == "facetime.apple.com" && path.starts_with("/join") => Service::FaceTime,
            _ if of("zoom.us") && (path.starts_with("/j/") || path.starts_with("/w/")) => {
                Service::Zoom
            }
            _ if host == "meet.google.com" => Service::GoogleMeet,
            _ if of("teams.microsoft.com") => Service::Teams,
            _ if of("webex.com") => Service::Webex,
            _ => return None,
        };
        Some(Self { service, url })
    }

    /// In the browser, or the app that has the scheme.
    pub fn open(&self) {
        run(vec![vec!["xdg-open".into(), self.url.clone()]]);
    }
}

// ---- What to show ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Settings {
    /// How long before the start it is shown.
    pub before: SignedDuration,
    /// Only until the start.
    pub hide_during: bool,
    /// Calendars that are not shown beside the notch.
    pub hidden_calendars: Vec<String>,
    pub hourly_chime: bool,
    pub time_to_leave: bool,
    /// There is no service for routes, so this is all the time there is for the way.
    pub leave_buffer: SignedDuration,
    pub leave_duration: SignedDuration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            before: SignedDuration::from_mins(15),
            hide_during: false,
            hidden_calendars: vec![],
            hourly_chime: false,
            time_to_leave: false,
            leave_buffer: SignedDuration::from_mins(10),
            leave_duration: SignedDuration::from_secs(8),
        }
    }
}

/// An event that was moved has another one, so it is shown again.
type Mark = (String, Timestamp, Timestamp);

impl Event {
    fn mark(&self) -> Mark {
        (self.id.clone(), self.start, self.end)
    }

    /// In the calendar app.
    pub fn open(&self) {
        run(self.openers());
    }

    fn openers(&self) -> Vec<Vec<String>> {
        let (calendar, uid) = (&self.calendar.id, &self.uid);
        let instance = self.instance.as_deref();
        let gnome = match instance {
            Some(instance) => format!("{calendar}:{uid}:{instance}"),
            None => format!("{calendar}:{uid}"),
        };
        let start = self.start.strftime("%Y%m%dT%H%M%SZ");
        let evolution = format!(
            "calendar:///?startdate={start}&source-uid={}&comp-uid={}&comp-rid={}",
            percent_encode(calendar),
            percent_encode(uid),
            percent_encode(instance.unwrap_or_default()),
        );
        vec![
            vec!["gnome-calendar".into(), format!("--uuid={gnome}")],
            vec!["evolution".into(), evolution],
        ]
    }
}

/// This day in the calendar app.
pub fn open_day(day: Date) {
    let evolution = format!("calendar:///?startdate={}", day.strftime("%Y%m%d"));
    run(vec![
        vec!["gnome-calendar".into(), format!("--date={day}")],
        vec!["evolution".into(), evolution],
    ]);
}

/// Starts the first of these programs that is there.
fn run(programs: Vec<Vec<String>>) {
    let _ = thread::Builder::new().name("open".into()).spawn(move || {
        let null = Stdio::null;
        for program in programs {
            let child = Program::new(&program[0])
                .args(&program[1..])
                .stdin(null())
                .stdout(null())
                .stderr(null())
                .spawn();
            if let Ok(mut child) = child {
                // Nobody else does it, and the process would stay in the table.
                let _ = child.wait();
                return;
            }
        }
    });
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Events the user has swiped away.
#[derive(Debug, Default)]
pub struct Dismissed(Vec<Mark>);

impl Dismissed {
    pub fn add(&mut self, event: &Event) {
        if !self.has(event) {
            self.0.push(event.mark());
        }
    }

    /// Brings back the last one.
    pub fn undo(&mut self) -> bool {
        self.0.pop().is_some()
    }

    pub fn has(&self, event: &Event) -> bool {
        let same = |m: &Mark| m.0 == event.id && m.1 == event.start && m.2 == event.end;
        self.0.iter().any(same)
    }

    /// Forgets those that are over or gone.
    pub fn clean(&mut self, events: &[Event], now: Timestamp) {
        self.0.retain(|m| {
            m.2 > now
                && events
                    .iter()
                    .any(|e| (&e.id, e.start, e.end) == (&m.0, m.1, m.2))
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Activity<'a> {
    pub event: &'a Event,
    /// It has started; `left` is then the time until its end.
    pub running: bool,
    /// Seconds.
    pub left: f64,
    /// Of the time it is shown before the start, or of the event.
    pub progress: f64,
}

/// What the change from one activity to another means for sounds and the quick peek. After the
/// user dismissed one, `old` is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    /// It is shown, and has not started.
    Soon,
    /// It starts now. Not if it ran already when it was first seen.
    Starts,
}

pub fn news(old: Option<&Activity>, new: Option<&Activity>) -> Option<News> {
    match (old, new?) {
        (None, new) if !new.running => Some(News::Soon),
        (Some(old), new) if !old.running && new.running && old.event.id == new.event.id => {
            Some(News::Starts)
        }
        _ => None,
    }
}

/// After an event the next one waits a moment.
const PAUSE: SignedDuration = SignedDuration::from_secs(2);

/// The one that started first wins until it ends.
fn next<'a>(
    events: &'a [Event],
    now: Timestamp,
    settings: &Settings,
    dismissed: &Dismissed,
) -> Option<&'a Event> {
    events
        .iter()
        .filter(|e| !e.all_day && e.end > now && !(settings.hide_during && e.start < now))
        .filter(|e| !settings.hidden_calendars.contains(&e.calendar.id))
        .filter(|e| !dismissed.has(e))
        .min_by_key(|e| e.start)
}

/// When the event that was shown until a moment ago makes room for another.
fn pause_end(
    events: &[Event],
    now: Timestamp,
    settings: &Settings,
    dismissed: &Dismissed,
) -> Option<Timestamp> {
    if settings.hide_during {
        return None;
    }
    let ended = |e: &&Event| e.end <= now && now < e.end + PAUSE && e.start < e.end;
    let last = events.iter().filter(ended).max_by_key(|e| e.end)?;
    let before = last.end - SignedDuration::from_nanos(1);
    let shown = next(events, before, settings, dismissed)?;
    (shown.id == last.id).then_some(last.end + PAUSE)
}

/// What is shown beside the notch.
pub fn activity<'a>(
    events: &'a [Event],
    now: Timestamp,
    settings: &Settings,
    dismissed: &Dismissed,
) -> Option<Activity<'a>> {
    if pause_end(events, now, settings, dismissed).is_some() {
        return None;
    }
    let event = next(events, now, settings, dismissed)?;
    let running = event.start <= now;
    let (target, length) = if running {
        (event.end, event.end.duration_since(event.start))
    } else {
        (event.start, settings.before)
    };
    let left = target.duration_since(now);
    if running && settings.hide_during || !running && left > settings.before {
        return None;
    }
    let (left, length) = (left.as_secs_f64(), length.as_secs_f64());
    Some(Activity {
        event,
        running,
        left,
        progress: ((length - left) / length).clamp(0., 1.),
    })
}

/// "Time to leave" for an event with a place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Leave<'a> {
    pub event: &'a Event,
    pub at: Timestamp,
    /// How long to show it, if it is shown now.
    pub lasts: SignedDuration,
}

/// The next one, also if its moment has passed: show it then at once, but each only once.
pub fn leave<'a>(
    events: &'a [Event],
    now: Timestamp,
    settings: &Settings,
    dismissed: &Dismissed,
) -> Option<Leave<'a>> {
    if !settings.time_to_leave {
        return None;
    }
    let event = next(events, now, settings, dismissed)?;
    // It is worked out when the event appears, which may be later than the moment to go.
    let known = event.start - settings.before + PAUSE;
    let at = known.max(event.start - settings.leave_buffer);
    let left = event.start.duration_since(now.max(known)) - settings.leave_duration - PAUSE;
    let place = !event.location.is_empty() && Meeting::find(&event.location).is_none();
    (place && left > PAUSE).then(|| Leave {
        event,
        at,
        lasts: settings
            .leave_duration
            .min(left - PAUSE)
            .max(SignedDuration::from_secs(4)),
    })
}

/// The chime, at each full hour.
pub fn next_hour(now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
    let hour = now.to_zoned(zone.clone()).round(
        jiff::ZonedRound::new()
            .smallest(jiff::Unit::Hour)
            .mode(jiff::RoundMode::Floor),
    );
    Some((hour.ok()? + 1.hour()).timestamp())
}

/// When the days of the list have to move on.
pub fn next_midnight(now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
    let tomorrow = now.to_zoned(zone.clone()).date().tomorrow().ok()?;
    Some(tomorrow.to_zoned(zone.clone()).ok()?.timestamp())
}

/// The next moment at which any of this changes: sleep until then.
pub fn next_change(
    events: &[Event],
    now: Timestamp,
    settings: &Settings,
    dismissed: &Dismissed,
    zone: &TimeZone,
) -> Option<Timestamp> {
    let pause = pause_end(events, now, settings, dismissed);
    let shown = next(events, now, settings, dismissed).filter(|_| pause.is_none());
    let shown = shown.map(|event| {
        if event.start <= now {
            return tick(now, event.end);
        }
        let begin = event.start - settings.before;
        if begin > now {
            begin
        } else {
            tick(now, event.start)
        }
    });
    let leave = leave(events, now, settings, dismissed);
    let leave = leave.map(|l| l.at).filter(|at| *at > now);
    let hour = settings.hourly_chime.then(|| next_hour(now, zone));
    [
        pause,
        shown,
        leave,
        hour.flatten(),
        next_midnight(now, zone),
    ]
    .into_iter()
    .flatten()
    .min()
}

/// The steps get smaller towards the end, and are whole numbers before it.
fn tick(now: Timestamp, target: Timestamp) -> Timestamp {
    let left = target.duration_since(now).as_nanos();
    let second = 1_000_000_000;
    let step = match left {
        n if n > 300 * second => 60 * second,
        n if n > 60 * second => 10 * second,
        _ => second,
    };
    let rest = left % step;
    let wait = if rest == 0 { step } else { rest };
    now + SignedDuration::from_nanos_i128(wait.min(left))
}

/// For beside the notch: one number, rounded up.
pub fn compact(seconds: f64) -> String {
    let (key, count) = compact_parts(seconds);
    crate::tr!(key, count = count)
}

fn compact_parts(seconds: f64) -> (&'static str, i64) {
    let seconds = seconds.max(0.);
    let (key, unit) = match seconds {
        s if s >= 86400. => ("duration-days", 86400.),
        s if s >= 3600. => ("duration-hours", 3600.),
        s if s >= 60. => ("duration-minutes", 60.),
        _ => ("duration-seconds", 1.),
    };
    (key, (seconds / unit).ceil() as i64)
}

/// For the quick peek: hours and minutes, without the part of a minute.
pub fn long(seconds: f64) -> String {
    let (key, count, minutes) = long_parts(seconds);
    crate::tr!(key, count = count, minutes = minutes)
}

fn long_parts(seconds: f64) -> (&'static str, i64, i64) {
    let seconds = seconds.max(0.) as i64;
    match seconds / 60 {
        0 => ("duration-seconds", seconds, 0),
        m @ 1..60 => ("duration-minutes", m, 0),
        m if m >= 1440 => ("duration-days", m / 1440, 0),
        m if m % 60 == 0 => ("duration-hours", m / 60, 0),
        m => ("duration-hours-minutes", m / 60, m % 60),
    }
}

// ---- iCalendar ------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    /// A whole day.
    Day,
    /// The same hour everywhere.
    Floating,
    Utc,
    Zone(String),
}

/// A date as it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
struct When {
    at: DateTime,
    place: Place,
}

/// Days are as long as they are; the rest is exact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Length {
    days: i64,
    seconds: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Frequency {
    Secondly,
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Debug)]
struct Rule {
    frequency: Frequency,
    interval: i64,
    count: Option<usize>,
    until: Option<When>,
    months: Vec<i32>,
    weeks: Vec<i32>,
    year_days: Vec<i32>,
    month_days: Vec<i32>,
    /// With a number: the second, or the last, of the month or year.
    week_days: Vec<(i32, Weekday)>,
    hours: Vec<i32>,
    minutes: Vec<i32>,
    seconds: Vec<i32>,
    positions: Vec<i32>,
    week_start: Weekday,
}

#[derive(Clone, Debug, Default)]
struct Component {
    uid: String,
    start: Option<When>,
    end: Option<When>,
    length: Option<Length>,
    /// Which one of a repeating event this stands for.
    instance: Option<(String, When)>,
    rules: Vec<Rule>,
    more: Vec<(When, Option<Length>)>,
    except: Vec<When>,
    title: String,
    location: String,
    meeting: Option<Meeting>,
    invited: Vec<(String, Response)>,
    cancelled: bool,
    /// Last changed before 1980: calendars with holidays are made like that.
    ancient: bool,
}

/// One half of a time zone that is described in the calendar itself.
#[derive(Clone, Debug)]
struct Season {
    start: DateTime,
    before: Offset,
    offset: Offset,
    rules: Vec<Rule>,
    more: Vec<DateTime>,
}

#[derive(Clone, Debug)]
enum Zone {
    Known(TimeZone),
    Described(Vec<Season>),
}

struct Line {
    name: String,
    parameters: Vec<(String, String)>,
    value: String,
}

impl Line {
    fn read(line: &str) -> Option<Self> {
        // A colon or semicolon within quotes is part of the parameter.
        let mut quoted = false;
        let mut cuts = vec![];
        let end = line.char_indices().find_map(|(i, c)| {
            match c {
                '"' => quoted = !quoted,
                ';' if !quoted => cuts.push(i),
                ':' if !quoted => return Some(i),
                _ => {}
            }
            None
        })?;
        cuts.push(end);
        let parameters = cuts.windows(2).filter_map(|w| {
            let (name, value) = line[w[0] + 1..w[1]].split_once('=')?;
            Some((name.to_ascii_uppercase(), value.trim_matches('"').into()))
        });
        Some(Self {
            name: line[..cuts[0]].to_ascii_uppercase(),
            parameters: parameters.collect(),
            value: line[end + 1..].to_owned(),
        })
    }

    fn parameter(&self, name: &str) -> Option<&str> {
        let found = self.parameters.iter().find(|(n, _)| n == name);
        found.map(|(_, value)| value.as_str())
    }

    fn when(&self) -> Option<When> {
        When::read(&self.value, self.parameter("TZID"))
    }

    fn whens(&self) -> impl Iterator<Item = When> {
        let zone = self.parameter("TZID");
        self.value
            .split(',')
            .filter_map(move |v| When::read(v, zone))
    }

    fn text(&self) -> String {
        let mut text = String::with_capacity(self.value.len());
        let mut chars = self.value.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('n' | 'N') => text.push('\n'),
                    Some(c) => text.push(c),
                    None => {}
                },
                c => text.push(c),
            }
        }
        text
    }
}

/// For one line on the island.
fn clean(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let mut out = String::new();
    for word in words.filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().take(MAX_TEXT));
    }
    match out.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => out[..end].to_owned(),
        None => out,
    }
}

impl When {
    fn read(text: &str, zone: Option<&str>) -> Option<Self> {
        let text = text.trim();
        let digits = |range: std::ops::Range<usize>| -> Option<i16> {
            let part = text.get(range)?;
            let digits = part.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| part.parse().ok())?
        };
        let (month, day) = (digits(4..6)? as i8, digits(6..8)? as i8);
        let date = Date::new(digits(0..4)?, month, day).ok()?;
        if text.len() == 8 {
            let (at, place) = (date.into(), Place::Day);
            return Some(Self { at, place });
        }
        // A leap second is not a time here.
        let (hour, minute, second) = (digits(9..11)?, digits(11..13)?, digits(13..15)?.min(59));
        let time = jiff::civil::Time::new(hour as i8, minute as i8, second as i8, 0).ok()?;
        let place = match (text.as_bytes().get(15), zone) {
            (Some(b'Z' | b'z'), _) => Place::Utc,
            (_, Some(zone)) => Place::Zone(zone.to_owned()),
            _ => Place::Floating,
        };
        let at = date.to_datetime(time);
        Some(Self { at, place })
    }

    fn all_day(&self) -> bool {
        self.place == Place::Day
    }
}

impl Length {
    fn read(text: &str) -> Option<Self> {
        let (sign, text) = match text.strip_prefix('-') {
            Some(rest) => (-1, rest),
            None => (1, text.trim_start_matches('+')),
        };
        let mut length = Self {
            days: 0,
            seconds: 0,
        };
        let mut number = 0_i64;
        for c in text.strip_prefix('P')?.chars() {
            if let Some(digit) = c.to_digit(10) {
                number = number.checked_mul(10)?.checked_add(digit.into())?;
                continue;
            }
            let (field, unit) = match c {
                'T' => continue,
                'W' => (&mut length.days, 7),
                'D' => (&mut length.days, 1),
                'H' => (&mut length.seconds, 3600),
                'M' => (&mut length.seconds, 60),
                'S' => (&mut length.seconds, 1),
                _ => return None,
            };
            *field = field.checked_add(number.checked_mul(unit * sign)?)?;
            number = 0;
        }
        Some(length)
    }
}

fn week_day(text: &str) -> Option<Weekday> {
    Some(match text {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    })
}

fn days_between(from: Date, to: Date) -> i64 {
    to.duration_since(from).as_hours() / 24
}

fn add_days(date: Date, days: i64) -> Option<Date> {
    date.checked_add(SignedDuration::from_hours(days.checked_mul(24)?))
        .ok()
}

fn week_begin(date: Date, first: Weekday) -> Option<Date> {
    add_days(date, -i64::from(date.weekday().since(first)))
}

/// Whether the list has this number, also counted from the end.
fn has(list: &[i32], number: i64, count: i64) -> bool {
    let found = |n: &i32| i64::from(*n) == number || i64::from(*n) == number - count - 1;
    list.iter().any(found)
}

impl Rule {
    fn read(text: &str) -> Option<Self> {
        let parts: HashMap<String, String> = text
            .split(';')
            .filter_map(|part| part.split_once('='))
            .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().to_ascii_uppercase()))
            .collect();
        let part = |name: &str| parts.get(name).map(String::as_str);
        let list = |name: &str| -> Vec<i32> {
            let numbers = part(name).unwrap_or_default().split(',');
            numbers.filter_map(|n| n.trim().parse().ok()).collect()
        };
        Some(Self {
            frequency: match part("FREQ")? {
                "SECONDLY" => Frequency::Secondly,
                "MINUTELY" => Frequency::Minutely,
                "HOURLY" => Frequency::Hourly,
                "DAILY" => Frequency::Daily,
                "WEEKLY" => Frequency::Weekly,
                "MONTHLY" => Frequency::Monthly,
                "YEARLY" => Frequency::Yearly,
                _ => return None,
            },
            interval: match part("INTERVAL") {
                Some(n) => n.parse().ok().filter(|n| (1..=1_000_000).contains(n))?,
                None => 1,
            },
            count: part("COUNT").and_then(|n| n.parse().ok()),
            until: match part("UNTIL") {
                Some(until) => Some(When::read(until, None)?),
                None => None,
            },
            months: list("BYMONTH"),
            weeks: list("BYWEEKNO"),
            year_days: list("BYYEARDAY"),
            month_days: list("BYMONTHDAY"),
            week_days: part("BYDAY")
                .unwrap_or_default()
                .split(',')
                .filter_map(|day| {
                    let day = day.trim();
                    let (number, name) = day.split_at_checked(day.len().checked_sub(2)?)?;
                    let number = match number {
                        "" => 0,
                        n => n.parse().ok()?,
                    };
                    Some((number, week_day(name)?))
                })
                .collect(),
            hours: list("BYHOUR"),
            minutes: list("BYMINUTE"),
            seconds: list("BYSECOND"),
            positions: list("BYSETPOS"),
            week_start: part("WKST").and_then(week_day).unwrap_or(Weekday::Monday),
        })
    }

    /// What the rule leaves open comes from the first date.
    fn complete(&mut self, start: DateTime) {
        let day = start.date();
        let open = self.weeks.is_empty()
            && self.year_days.is_empty()
            && self.month_days.is_empty()
            && self.week_days.is_empty();
        let week_only = !self.weeks.is_empty() && self.week_days.is_empty();
        match self.frequency {
            Frequency::Yearly if open => {
                if self.months.is_empty() {
                    self.months.push(day.month().into());
                }
                self.month_days.push(day.day().into());
            }
            // The standard says each month, but those who write this mean one, and so reads it
            // libical, which GNOME's calendar uses.
            Frequency::Yearly if !self.month_days.is_empty() && self.months.is_empty() => {
                self.months.push(day.month().into());
            }
            Frequency::Monthly if open => self.month_days.push(day.day().into()),
            Frequency::Weekly if open => self.week_days.push((0, day.weekday())),
            Frequency::Yearly if week_only => self.week_days.push((0, day.weekday())),
            _ => {}
        }
        let parts = [
            (&mut self.hours, Frequency::Hourly, start.hour()),
            (&mut self.minutes, Frequency::Minutely, start.minute()),
            (&mut self.seconds, Frequency::Secondly, start.second()),
        ];
        for (list, step, value) in parts {
            if list.is_empty() && self.frequency > step {
                list.push(value.into());
            }
        }
    }

    fn allows(&self, day: Date) -> bool {
        let (month_day, month_length) = (i64::from(day.day()), i64::from(day.days_in_month()));
        let (year_day, year_length) = (i64::from(day.day_of_year()), i64::from(day.days_in_year()));
        // Numbers of week days count within the month or the year.
        let in_month = self.frequency == Frequency::Monthly || !self.months.is_empty();
        let (at, length) = if in_month {
            (month_day, month_length)
        } else {
            (year_day, year_length)
        };
        let week_day = |&(number, name): &(i32, Weekday)| {
            let from_end = -((length - at) / 7 + 1);
            let numbered = self.frequency >= Frequency::Monthly && number != 0;
            name == day.weekday()
                && (!numbered
                    || i64::from(number) == (at - 1) / 7 + 1
                    || i64::from(number) == from_end)
        };
        (self.months.is_empty() || self.months.contains(&day.month().into()))
            && (self.month_days.is_empty() || has(&self.month_days, month_day, month_length))
            && (self.year_days.is_empty() || has(&self.year_days, year_day, year_length))
            && (self.week_days.is_empty() || self.week_days.iter().any(week_day))
    }

    /// The first day of this year's first week, which has at least four of its days.
    fn first_week(&self, year: i16) -> Option<Date> {
        week_begin(Date::new(year, 1, 4).ok()?, self.week_start)
    }

    fn days(&self, start: Date, period: i64) -> Option<Vec<Date>> {
        let step = period.checked_mul(self.interval)?;
        let (first, count) = match self.frequency {
            Frequency::Yearly => {
                let year = i16::try_from(i64::from(start.year()).checked_add(step)?).ok()?;
                if !self.weeks.is_empty() {
                    let first = self.first_week(year)?;
                    let weeks = days_between(first, self.first_week(year + 1)?) / 7;
                    let days = (0..weeks)
                        .filter(|week| has(&self.weeks, week + 1, weeks))
                        .flat_map(|week| (0..7).map(move |day| week * 7 + day))
                        .filter_map(|n| add_days(first, n));
                    return Some(days.filter(|d| self.allows(*d)).collect());
                }
                let first = Date::new(year, 1, 1).ok()?;
                (first, first.days_in_year().into())
            }
            Frequency::Monthly => {
                let month = i64::from(start.year()) * 12 + i64::from(start.month()) - 1;
                let month = month.checked_add(step)?;
                let year = i16::try_from(month.div_euclid(12)).ok()?;
                let first = Date::new(year, month.rem_euclid(12) as i8 + 1, 1).ok()?;
                (first, first.days_in_month().into())
            }
            Frequency::Weekly => {
                let first = week_begin(start, self.week_start)?;
                (add_days(first, step.checked_mul(7)?)?, 7)
            }
            _ => (add_days(start, step)?, 1),
        };
        let days = (0..count).filter_map(|n| add_days(first, n));
        Some(days.filter(|d| self.allows(*d)).collect())
    }

    /// The dates of one year, month and so on. `None` after the end of time.
    fn period(&self, start: DateTime, period: i64) -> Option<Vec<DateTime>> {
        let (days, clock) = if self.frequency >= Frequency::Daily {
            (self.days(start.date(), period)?, None)
        } else {
            let at = start.checked_add(self.pace()?.checked_mul(period.try_into().ok()?)?);
            let at = at.ok()?;
            let day = self.allows(at.date()).then_some(at.date());
            (day.into_iter().collect(), Some(at.time()))
        };
        // For those faster than a day the lists only leave out.
        let pick = |list: &[i32], step: Frequency, now: Option<i8>| -> Vec<i32> {
            match now.map(i32::from) {
                Some(now) if self.frequency <= step => {
                    let fits = list.is_empty() || list.contains(&now);
                    fits.then_some(now).into_iter().collect()
                }
                _ => list.to_vec(),
            }
        };
        let hours = pick(&self.hours, Frequency::Hourly, clock.map(|c| c.hour()));
        let minutes = pick(
            &self.minutes,
            Frequency::Minutely,
            clock.map(|c| c.minute()),
        );
        let seconds = pick(
            &self.seconds,
            Frequency::Secondly,
            clock.map(|c| c.second()),
        );
        let mut dates = vec![];
        for day in days {
            for &hour in &hours {
                for &minute in &minutes {
                    for &second in &seconds {
                        let [h, m, s] = [hour, minute, second].map(|n| n.clamp(-1, 99) as i8);
                        let time = jiff::civil::Time::new(h, m, s, 0);
                        dates.extend(time.ok().map(|time| day.to_datetime(time)));
                    }
                }
            }
        }
        dates.sort_unstable();
        dates.dedup();
        if self.positions.is_empty() {
            return Some(dates);
        }
        let count = dates.len() as i64;
        let chosen = (1..).zip(dates);
        Some(
            chosen
                .filter(|(n, _)| has(&self.positions, *n, count))
                .map(|(_, date)| date)
                .collect(),
        )
    }

    /// Between two dates, if it is the same always.
    fn pace(&self) -> Option<SignedDuration> {
        let seconds = match self.frequency {
            Frequency::Secondly => 1,
            Frequency::Minutely => 60,
            Frequency::Hourly => 3600,
            Frequency::Daily => 86400,
            Frequency::Weekly => 7 * 86400,
            Frequency::Monthly | Frequency::Yearly => return None,
        };
        Some(SignedDuration::from_secs(seconds * self.interval))
    }

    /// All from `from` to `to`, in the local time of the event. The end of the rule is only
    /// kept if it is a number: a date can be in another time zone.
    fn dates(&self, start: DateTime, from: DateTime, to: DateTime) -> Vec<DateTime> {
        let mut rule = self.clone();
        rule.complete(start);
        let mut found = vec![];
        let mut left = rule.count.unwrap_or(usize::MAX);
        // The first date is one also if the rule would not give it.
        if left == 0 || start > to {
            return found;
        }
        left -= 1;
        found.push(start);
        // Without a number, years can be skipped.
        let mut period = 0;
        if rule.count.is_none() && from > start {
            let months = |d: DateTime| i64::from(d.year()) * 12 + i64::from(d.month());
            let past = match rule.pace() {
                Some(pace) => from.duration_since(start).as_secs() / pace.as_secs(),
                None if rule.frequency == Frequency::Monthly => {
                    (months(from) - months(start)) / rule.interval
                }
                None => (months(from) - months(start)) / 12 / rule.interval,
            };
            period = (past - 1).max(0);
        }
        for period in (period..).take(MAX_PERIODS) {
            let Some(dates) = rule.period(start, period) else {
                break;
            };
            // Also in a period without a date it has to end.
            let begin = match rule.pace() {
                Some(pace) => i32::try_from(period)
                    .ok()
                    .and_then(|n| pace.checked_mul(n))
                    .and_then(|past| start.checked_add(past).ok()),
                None => {
                    let months = if rule.frequency == Frequency::Monthly {
                        1
                    } else {
                        12
                    };
                    let months = period.saturating_mul(rule.interval * months);
                    jiff::Span::new()
                        .try_months(months)
                        .ok()
                        .and_then(|past| start.checked_add(past).ok())
                }
            };
            for date in dates {
                if date <= start {
                    continue;
                }
                if left == 0 || date > to {
                    return found;
                }
                left -= 1;
                found.push(date);
            }
            // A period can begin up to a year before the date it was counted from.
            let over = |begin: DateTime| {
                let early = begin.checked_sub(SignedDuration::from_hours(366 * 24));
                early.is_ok_and(|early| early > to)
            };
            if begin.is_none_or(over) {
                break;
            }
        }
        found
    }
}

impl Season {
    /// The last time at or before `at` that it began.
    fn begin(&self, at: DateTime) -> Option<DateTime> {
        let year = at.checked_sub(SignedDuration::from_hours(400 * 24)).ok()?;
        let until = |rule: &Rule, date: &DateTime| {
            let until = rule.until.as_ref();
            until.is_none_or(|u| match u.place {
                Place::Utc => self
                    .before
                    .to_timestamp(*date)
                    .is_ok_and(|t| Offset::UTC.to_timestamp(u.at).is_ok_and(|until| t <= until)),
                _ => *date <= u.at,
            })
        };
        // An old rule that has ended still says what was the last change.
        let since = |rule: &Rule| match &rule.until {
            Some(u) => year.min(u.at.checked_sub(400.days()).unwrap_or(year)),
            None => year,
        };
        let ruled = self.rules.iter().flat_map(|rule| {
            let dates = rule.dates(self.start, since(rule), at);
            dates.into_iter().filter(move |date| until(rule, date))
        });
        let all = ruled.chain(self.more.iter().copied()).chain([self.start]);
        all.filter(|date| *date <= at).max()
    }
}

impl Zone {
    /// Its name can have an address in front: `/citadel.org/20250101_1/Africa/Cairo`.
    fn known(name: &str) -> Option<Self> {
        let parts = name.match_indices('/').map(|(i, _)| &name[i + 1..]);
        std::iter::once(name)
            .chain(parts)
            .filter(|name| !name.is_empty())
            .find_map(|name| TimeZone::get(name).ok())
            .map(Self::Known)
    }

    fn instant(&self, at: DateTime) -> Option<Timestamp> {
        match self {
            // An hour that is left out is the one after it, as iCalendar says.
            Self::Known(zone) => zone.to_ambiguous_timestamp(at).compatible().ok(),
            Self::Described(seasons) => {
                let last = seasons
                    .iter()
                    .filter_map(|s| Some((s.begin(at)?, s)))
                    .max_by_key(|(begin, _)| *begin);
                let offset = match last {
                    Some((_, season)) => season.offset,
                    None => seasons.iter().min_by_key(|s| s.start)?.before,
                };
                offset.to_timestamp(at).ok()
            }
        }
    }
}

fn read_offset(text: &str) -> Option<Offset> {
    let sign = if text.starts_with('-') { -1 } else { 1 };
    let digits = text.trim_start_matches(['-', '+']);
    let part = |at: usize| digits.get(at..at + 2)?.parse::<i32>().ok();
    let seconds = part(0)? * 3600 + part(2)? * 60 + part(4).unwrap_or(0);
    Offset::from_seconds(sign * seconds).ok()
}

/// Events, and the time zones that are described with them.
fn read(text: &str) -> (Vec<Component>, Vec<(String, Zone)>) {
    let text = text.replace("\r\n", "\n");
    let text = text.replace("\n ", "").replace("\n\t", "");
    let (mut events, mut zones) = (vec![], vec![]);
    let (mut inside, mut event) = (Vec::<String>::new(), Component::default());
    let (mut zone, mut seasons) = (String::new(), vec![]);
    let (mut season, mut offsets) = (vec![], (None, None));
    // Searched for a meeting in this order, whatever order they are written in.
    let (mut url, mut conference, mut notes) = (String::new(), vec![], String::new());
    for line in text.lines().filter_map(Line::read) {
        match line.name.as_str() {
            "BEGIN" => {
                inside.push(line.value.trim().to_ascii_uppercase());
                match inside.last().map(String::as_str) {
                    Some("VEVENT") => {
                        event = Component::default();
                        (url, conference, notes) = (String::new(), vec![], String::new());
                    }
                    Some("VTIMEZONE") => (zone, seasons) = (String::new(), vec![]),
                    Some("STANDARD" | "DAYLIGHT") => (season, offsets) = (vec![], (None, None)),
                    _ => {}
                }
                continue;
            }
            "END" => {
                match inside.pop().as_deref() {
                    Some("VEVENT") => {
                        let links = [&event.location, &url]
                            .into_iter()
                            .chain(&conference)
                            .chain([&notes]);
                        event.meeting = links.into_iter().find_map(|text| Meeting::find(text));
                        event.location = clean(&event.location);
                        if event.start.is_some() && !event.uid.is_empty() {
                            events.push(std::mem::take(&mut event));
                        }
                    }
                    Some("VTIMEZONE") if !seasons.is_empty() => {
                        let seasons = std::mem::take(&mut seasons);
                        zones.push((std::mem::take(&mut zone), Zone::Described(seasons)));
                    }
                    Some("STANDARD" | "DAYLIGHT") => {
                        let start = season.iter().find(|l: &&Line| l.name == "DTSTART");
                        let start = start.and_then(Line::when);
                        if let (Some(start), (Some(before), Some(offset))) = (start, offsets) {
                            let named = |name| season.iter().filter(move |l| l.name == name);
                            seasons.push(Season {
                                start: start.at,
                                before,
                                offset,
                                rules: named("RRULE")
                                    .filter_map(|l| Rule::read(&l.value))
                                    .collect(),
                                more: named("RDATE").flat_map(Line::whens).map(|w| w.at).collect(),
                            });
                        }
                    }
                    _ => {}
                }
                continue;
            }
            _ => {}
        }
        match inside.last().map(String::as_str) {
            Some("VEVENT") => match line.name.as_str() {
                "DESCRIPTION" => {
                    notes = line.text();
                    let end = (0..=MAX_NOTES.min(notes.len())).rev();
                    let end = end.into_iter().find(|i| notes.is_char_boundary(*i));
                    notes.truncate(end.unwrap_or(0));
                }
                "URL" => url = line.value,
                "CONFERENCE"
                | "X-GOOGLE-CONFERENCE"
                | "X-MICROSOFT-SKYPETEAMSMEETINGURL"
                | "X-MICROSOFT-ONLINEMEETINGCONFLINK" => conference.push(line.value),
                _ => event.take(&line),
            },
            Some("VTIMEZONE") if line.name == "TZID" => zone = line.value,
            Some("STANDARD" | "DAYLIGHT") => match line.name.as_str() {
                "TZOFFSETFROM" => offsets.0 = read_offset(&line.value),
                "TZOFFSETTO" => offsets.1 = read_offset(&line.value),
                _ => season.push(line),
            },
            _ => {}
        }
    }
    (events, zones)
}

impl Component {
    fn take(&mut self, line: &Line) {
        match line.name.as_str() {
            "UID" => self.uid = line.value.trim().to_owned(),
            "DTSTART" => self.start = line.when(),
            "DTEND" => self.end = line.when(),
            "DURATION" => self.length = Length::read(line.value.trim()),
            "RECURRENCE-ID" => {
                let name = line.value.trim().to_owned();
                self.instance = line.when().map(|when| (name, when));
            }
            "RRULE" => self.rules.extend(Rule::read(&line.value)),
            "EXDATE" => self.except.extend(line.whens()),
            "RDATE" => {
                // Can have an end: 20270101T080000Z/PT2H.
                let zone = line.parameter("TZID");
                for value in line.value.split(',') {
                    let (start, end) = value.split_once('/').unwrap_or((value, ""));
                    if let Some(when) = When::read(start, zone) {
                        let until = When::read(end, zone).map(|end| Length {
                            days: 0,
                            seconds: end.at.duration_since(when.at).as_secs(),
                        });
                        self.more.push((when, Length::read(end).or(until)));
                    }
                }
            }
            "SUMMARY" => self.title = clean(&line.text()),
            "LOCATION" => self.location = line.text(),
            "STATUS" => self.cancelled = line.value.trim().eq_ignore_ascii_case("CANCELLED"),
            "LAST-MODIFIED" => {
                self.ancient = line.when().is_some_and(|when| when.at.year() < 1980);
            }
            "ATTENDEE" => {
                let state = line.parameter("PARTSTAT").unwrap_or_default();
                let response = match state.to_ascii_uppercase().as_str() {
                    "ACCEPTED" => Response::Accepted,
                    "TENTATIVE" => Response::Tentative,
                    "DECLINED" => Response::Declined,
                    _ => Response::Waiting,
                };
                self.invited.push((address(&line.value), response));
                // Some servers put the real address here.
                if let Some(email) = line.parameter("EMAIL") {
                    self.invited.push((address(email), response));
                }
            }
            _ => {}
        }
    }

    /// The date of a repeating event that this changes, or nothing.
    fn date(&self) -> &str {
        self.instance.as_ref().map_or("", |(name, _)| name)
    }

    fn repeats(&self) -> bool {
        !self.rules.is_empty() || !self.more.is_empty() || self.instance.is_some()
    }

    fn zones(&self) -> impl Iterator<Item = &str> {
        let whens = self.start.iter().chain(&self.end).chain(&self.except);
        let whens = whens.chain(self.more.iter().map(|(when, _)| when));
        whens
            .chain(self.instance.iter().map(|(_, when)| when))
            .filter_map(|when| match &when.place {
                Place::Zone(name) => Some(name.as_str()),
                _ => None,
            })
    }
}

fn address(text: &str) -> String {
    let text = text.trim().to_lowercase();
    text.strip_prefix("mailto:").unwrap_or(&text).to_owned()
}

struct Zones {
    here: TimeZone,
    /// Those that are not in the time zones of this computer. `None` while it is being asked for.
    described: HashMap<String, Option<Zone>>,
}

impl Zones {
    fn instant(&self, when: &When, at: DateTime) -> Option<Timestamp> {
        let here = || Zone::Known(self.here.clone()).instant(at);
        match &when.place {
            Place::Utc => Offset::UTC.to_timestamp(at).ok(),
            Place::Day | Place::Floating => here(),
            Place::Zone(name) => match Zone::known(name) {
                Some(zone) => zone.instant(at),
                None => match self.described.get(name) {
                    Some(Some(zone)) => zone.instant(at),
                    _ => here(),
                },
            },
        }
    }
}

/// From the start of the first day to the end of the last.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    from: Timestamp,
    to: Timestamp,
}

/// One event with all its changed dates, as single dates within the span.
fn expand(parts: &[Component], calendar: &Arc<Calendar>, span: Span, zones: &Zones) -> Vec<Event> {
    let mut events = vec![];
    for part in parts {
        let Some(start) = &part.start else { continue };
        let single = |when: &DateTime, length: Option<Length>| {
            let begin = zones.instant(start, *when)?;
            let length = length.or(part.length);
            let end = match (&part.end, length) {
                (_, Some(length)) => {
                    let day = when.checked_add(SignedDuration::from_hours(length.days * 24));
                    zones.instant(start, day.ok()?)? + SignedDuration::from_secs(length.seconds)
                }
                (Some(end), _) if start.all_day() => {
                    let days = days_between(start.at.date(), end.at.date()).max(1);
                    zones.instant(start, add_days(when.date(), days)?.into())?
                }
                (Some(end), _) => {
                    let first = zones.instant(start, start.at)?;
                    begin + zones.instant(end, end.at)?.duration_since(first)
                }
                (None, _) if start.all_day() => {
                    zones.instant(start, when.date().tomorrow().ok()?.into())?
                }
                (None, _) => begin,
            };
            let (begin, end) = (begin, end.max(begin));
            let inside = begin < span.to && (end > span.from || begin >= span.from);
            inside.then_some((begin, end))
        };
        if part.cancelled {
            continue;
        }
        if let Some((name, _)) = &part.instance {
            if let Some(times) = single(&start.at, None) {
                events.extend(part.event(calendar, times, Some(name.clone())));
            }
            continue;
        }
        let changed = parts.iter().filter_map(|p| p.instance.as_ref());
        let left_out: Vec<&When> = part.except.iter().chain(changed.map(|(_, w)| w)).collect();
        let left_out = |at: &DateTime| {
            left_out.iter().any(|when| match when.place {
                Place::Day => when.at.date() == at.date(),
                // So writes the server itself: in the time of the event.
                Place::Floating => when.at == *at,
                _ => zones.instant(when, when.at) == zones.instant(start, *at),
            })
        };
        // In local time a day can be another one, and a long event begins before the span.
        let length = single(&start.at, None).map(|(begin, end)| end.duration_since(begin));
        let length = length.or_else(|| {
            let end = part.end.as_ref()?;
            Some(end.at.duration_since(start.at).abs())
        });
        let length = length
            .or_else(|| {
                part.length
                    .map(|l| SignedDuration::from_secs(l.days * 86400 + l.seconds))
            })
            .unwrap_or_default();
        let day = SignedDuration::from_hours(48);
        let utc = |t: Timestamp| Offset::UTC.to_datetime(t);
        let (Ok(from), Ok(to)) = (
            utc(span.from).checked_sub(day.saturating_add(length)),
            utc(span.to).checked_add(day),
        ) else {
            continue;
        };
        let mut dates: BTreeMap<DateTime, Option<Length>> = BTreeMap::new();
        if part.rules.is_empty() {
            dates.insert(start.at, None);
        }
        for rule in &part.rules {
            let until = rule.until.as_ref().map(|until| match until.place {
                Place::Day => Err(until.at.date()),
                // Without a zone it is in that of the event.
                Place::Floating => Ok(zones.instant(start, until.at)),
                _ => Ok(zones.instant(until, until.at)),
            });
            let early = |date: &DateTime| match &until {
                None => true,
                Some(Err(last)) => date.date() <= *last,
                Some(Ok(last)) => zones.instant(start, *date) <= *last,
            };
            let all = rule.dates(start.at, from, to);
            dates.extend(all.into_iter().filter(early).map(|date| (date, None)));
        }
        for (when, length) in &part.more {
            // It can be in another zone than the start.
            let shift = match (zones.instant(when, when.at), zones.instant(start, when.at)) {
                (Some(a), Some(b)) if !when.all_day() => a.duration_since(b),
                _ => SignedDuration::ZERO,
            };
            if let Ok(at) = when.at.checked_add(shift) {
                dates.insert(at, *length);
            }
        }
        for (at, length) in dates.iter().filter(|(at, _)| !left_out(at)) {
            let name = part.repeats().then(|| match start.place {
                Place::Day => at.strftime("%Y%m%d").to_string(),
                Place::Utc => at.strftime("%Y%m%dT%H%M%SZ").to_string(),
                _ => at.strftime("%Y%m%dT%H%M%S").to_string(),
            });
            if let Some(times) = single(at, *length) {
                events.extend(part.event(calendar, times, name));
            }
        }
    }
    events
}

impl Component {
    /// `None` if the user has declined.
    fn event(
        &self,
        calendar: &Arc<Calendar>,
        (start, end): (Timestamp, Timestamp),
        instance: Option<String>,
    ) -> Option<Event> {
        let own = self.invited.iter().find(|i| calendar.emails.contains(&i.0));
        let response = own.map(|(_, response)| *response);
        if response == Some(Response::Declined) {
            return None;
        }
        Some(Event {
            id: format!(
                "{}/{}/{}",
                calendar.id,
                self.uid,
                instance.as_deref().unwrap_or_default()
            ),
            uid: self.uid.clone(),
            instance,
            calendar: calendar.clone(),
            kind: if calendar.birthdays {
                Kind::Birthday
            } else if calendar.subscribed || self.ancient {
                Kind::Holiday
            } else {
                Kind::Regular
            },
            title: self.title.clone(),
            start,
            end,
            all_day: self.start.as_ref().is_some_and(When::all_day),
            repeats: self.repeats(),
            location: self.location.clone(),
            meeting: self.meeting.clone(),
            response,
        })
    }
}

// ---- The server -----------------------------------------------------------------------------

/// A file with sections, as GLib writes it. Translated names have a language in brackets.
fn read_keys(text: &str) -> HashMap<(String, String), String> {
    let (mut section, mut keys) = (String::new(), HashMap::new());
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_owned();
        } else if let Some((key, value)) = line.split_once('=').filter(|_| !line.starts_with('#')) {
            let mut text = String::new();
            let mut chars = value.trim_start().chars();
            while let Some(c) = chars.next() {
                match (c, c == '\\') {
                    (_, true) => text.push(match chars.next() {
                        Some('s') => ' ',
                        Some('n' | 't' | 'r') => ' ',
                        Some(c) => c,
                        None => break,
                    }),
                    (c, false) => text.push(c),
                }
            }
            keys.insert((section.clone(), key.trim().to_owned()), text);
        }
    }
    keys
}

fn read_color(text: &str) -> Option<u32> {
    if let Some(digits) = text.strip_prefix('#') {
        let number = u32::from_str_radix(digits, 16).ok()?;
        return match digits.len() {
            6 => Some(number),
            3 => {
                let wide = |n: u32| (number >> n & 15) * 17;
                Some(wide(8) << 16 | wide(4) << 8 | wide(0))
            }
            // Twice as exact as needed.
            12 => {
                let part = |at: usize| u32::from_str_radix(digits.get(at..at + 2)?, 16).ok();
                Some(part(0)? << 16 | part(4)? << 8 | part(8)?)
            }
            _ => None,
        };
    }
    let numbers = text.strip_prefix("rgb(")?.strip_suffix(')')?;
    let numbers = numbers.split(',').map(|n| n.trim().parse::<u8>().ok());
    numbers
        .take(3)
        .try_fold(0, |all, n| Some(all << 8 | u32::from(n?)))
}

/// The calendars that are on, by id. An account that is off turns off its calendars.
fn read_sources(sources: &HashMap<String, String>) -> Vec<Calendar> {
    let all: HashMap<&str, _> = sources
        .iter()
        .map(|(id, text)| (id.as_str(), read_keys(text)))
        .collect();
    let get = |id: &str, section: &str, key: &str| -> Option<&str> {
        let keys = all.get(id)?;
        let value = keys.get(&(section.to_owned(), key.to_owned()));
        value.map(String::as_str).filter(|v| !v.is_empty())
    };
    let parents = |id: &str| {
        let mut family = vec![id.to_owned()];
        while let Some(parent) = get(&family[family.len() - 1], "Data Source", "Parent") {
            if family.len() > 8 {
                break;
            }
            family.push(parent.to_owned());
        }
        family
    };
    let mut calendars: Vec<Calendar> = all
        .keys()
        .filter_map(|id| {
            let backend = get(id, "Calendar", "BackendName")?;
            let family = parents(id);
            let on = |id: &String| get(id, "Data Source", "Enabled") != Some("false");
            if !family.iter().all(on) || get(id, "Calendar", "Enabled") == Some("false") {
                return None;
            }
            let emails = family
                .iter()
                .filter_map(|id| get(id, "Collection", "Identity"))
                .map(address);
            Some(Calendar {
                id: (*id).to_owned(),
                name: clean(get(id, "Data Source", "DisplayName").unwrap_or_default()),
                color: get(id, "Calendar", "Color").and_then(read_color),
                selected: get(id, "Calendar", "Selected") != Some("false"),
                emails: emails.collect(),
                birthdays: backend == "contacts",
                subscribed: backend == "webcal",
            })
        })
        .collect();
    calendars.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    calendars
}

enum Order {
    Show(Date, u16),
    Stop,
}

/// Ends the thread when dropped.
pub struct Handle {
    orders: Sender<Order>,
    thread: Thread,
}

impl Handle {
    /// Other days, from midnight here. Also after the time zone of the computer changed.
    pub fn show(&self, from: Date, days: u16) {
        self.order(Order::Show(from, days));
    }

    fn order(&self, order: Order) {
        // Fails only if the thread has ended, and then there are no calendars.
        let _ = self.orders.send(order);
        self.thread.unpark();
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.order(Order::Stop);
    }
}

/// Days that the open view needs: this month, and a week from now.
pub fn usual_days(today: Date) -> (Date, u16) {
    let first = today.first_of_month();
    let month = i64::from(first.days_in_month());
    let week = days_between(first, today) + 7;
    (first, month.max(week) as u16 + 1)
}

/// Calls `changed` in a thread for each change, until it returns `false`. Starts the server if
/// it is installed.
pub fn start(
    from: Date,
    days: u16,
    changed: impl Fn(State) -> bool + Send + 'static,
) -> Result<Handle> {
    let (connection, stream) = zbus::block_on(connect()).context("no session bus")?;
    let (orders, receiver) = channel();
    let thread = thread::Builder::new()
        .name("calendar".into())
        .spawn(move || {
            Server {
                connection,
                changed: Box::new(changed),
                days: (from, days),
                span: None,
                zones: Zones {
                    here: TimeZone::system(),
                    described: HashMap::new(),
                },
                sources: BTreeMap::new(),
                available: false,
                asked: HashMap::new(),
                read_at: Some(Instant::now()),
                tries: 0,
                publish_at: None,
                hold: None,
                shown: None,
                alive: true,
            }
            .run(stream, &receiver);
        })?
        .thread()
        .clone();
    Ok(Handle { orders, thread })
}

async fn connect() -> zbus::Result<(Connection, MessageStream)> {
    let connection = Connection::session().await?;
    let signal = "type='signal'";
    for rule in [
        format!(
            "{signal},sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',\
             arg0namespace='{SERVER}'"
        ),
        format!("{signal},sender='{SOURCES}',path='{SOURCES_PATH}',interface='{OBJECTS}'"),
        format!(
            "{signal},sender='{SOURCES}',path_namespace='{SOURCES_PATH}',\
             interface='{PROPERTIES}',arg0='{SOURCE}'"
        ),
        format!("{signal},sender='{CALENDARS}',interface='{PROPERTIES}',arg0='{CALENDAR}'"),
        format!("{signal},interface='{VIEW}'"),
    ] {
        let path = "/org/freedesktop/DBus";
        connection
            .call_method(Some(BUS), path, Some(BUS), "AddMatch", &rule)
            .await?;
    }
    let stream = MessageStream::from(&connection);
    Ok((connection, stream))
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// What a call was for. Most are for one calendar, by its id.
enum Ask {
    Sources,
    Calendar(String),
    Open(String),
    Properties(String),
    View(String),
    Start(String),
    /// An event with all its changed dates.
    Event(String, String),
    Zone(String, String),
}

impl Ask {
    fn calendar(&self) -> Option<&str> {
        match self {
            Self::Sources => None,
            Self::Calendar(id)
            | Self::Open(id)
            | Self::Properties(id)
            | Self::View(id)
            | Self::Start(id)
            | Self::Event(id, _)
            | Self::Zone(id, _) => Some(id),
        }
    }
}

struct Source {
    calendar: Arc<Calendar>,
    /// The name of the server, and the path of the calendar there.
    object: Option<(String, String)>,
    view: Option<String>,
    /// Until the view has sent what there is.
    loading: bool,
    /// When to open it again after a failure.
    open_at: Option<Instant>,
    opened: Option<Instant>,
    tries: u32,
    events: HashMap<String, Vec<Component>>,
}

type Managed = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

fn string(mut v: &Variant<'_>) -> Option<String> {
    while let Variant::Variant(inner) = v {
        v = inner;
    }
    match v {
        Variant::Str(s) => Some(s.as_str().to_owned()),
        _ => None,
    }
}

struct Server {
    connection: Connection,
    changed: Box<dyn Fn(State) -> bool + Send>,
    days: (Date, u16),
    span: Option<Span>,
    zones: Zones,
    sources: BTreeMap<String, Source>,
    available: bool,
    asked: HashMap<NonZeroU32, Ask>,
    /// When to read the list of calendars.
    read_at: Option<Instant>,
    tries: u32,
    publish_at: Option<Instant>,
    /// When to stop waiting for what is not ready.
    hold: Option<Instant>,
    shown: Option<State>,
    alive: bool,
}

impl Server {
    fn run(mut self, mut stream: MessageStream, orders: &Receiver<Order>) {
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        let mut context = Context::from_waker(&waker);
        self.set_span();
        while self.alive {
            while let Ok(order) = orders.try_recv() {
                match order {
                    Order::Stop => return,
                    Order::Show(from, days) => self.show(from, days),
                }
            }
            let idle = match Pin::new(&mut stream).poll_next(&mut context) {
                Poll::Ready(Some(Ok(m))) => {
                    self.message(&m);
                    false
                }
                Poll::Ready(Some(Err(_))) => false,
                Poll::Ready(None) => {
                    self.lose_server();
                    self.publish();
                    return;
                }
                Poll::Pending => true,
            };
            let deadline = self.meet_deadlines();
            if !idle || !self.alive {
                continue;
            }
            match deadline {
                Some(t) => thread::park_timeout(t.saturating_duration_since(Instant::now())),
                None => thread::park(),
            }
        }
    }

    fn set_span(&mut self) {
        let (from, days) = self.days;
        self.zones.here = TimeZone::system();
        let midnight = |date: Date| {
            let day = date.to_zoned(self.zones.here.clone()).ok()?;
            Some(day.timestamp())
        };
        let to = add_days(from, days.into());
        self.span = midnight(from)
            .zip(to.and_then(midnight))
            .map(|(from, to)| Span { from, to });
    }

    fn show(&mut self, from: Date, days: u16) {
        let (old, zone) = (self.span, self.zones.here.clone());
        self.days = (from, days);
        // The library keeps it for some minutes.
        jiff::tz::reset_system_time_zone_cache();
        self.set_span();
        if !self.available {
            self.read_at.get_or_insert(Instant::now());
        }
        if (old, &zone) == (self.span, &self.zones.here) {
            return;
        }
        let ids: Vec<String> = self.sources.keys().cloned().collect();
        for id in ids {
            self.open_view(&id);
        }
        self.dirty();
    }

    /// Does what is due, and says when the next thing is.
    fn meet_deadlines(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let due = |t: Option<Instant>| t.is_some_and(|t| t <= now);
        if due(self.read_at) {
            self.read_at = None;
            let all = (SOURCES, SOURCES_PATH, OBJECTS, "GetManagedObjects");
            self.ask(Ask::Sources, all, &());
        }
        let ids = self.sources.iter().filter(|(_, s)| due(s.open_at));
        let ids: Vec<String> = ids.map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.open(&id);
        }
        if due(self.publish_at) && (self.ready() || due(self.hold)) {
            self.publish();
        }
        let publish = self.publish_at.map(|at| match self.hold {
            Some(hold) if at <= now => hold,
            _ => at,
        });
        let opens = self.sources.values().filter_map(|s| s.open_at);
        opens.chain(self.read_at).chain(publish).min()
    }

    fn ready(&self) -> bool {
        let waits = |ask: &Ask| matches!(ask, Ask::Sources | Ask::Event(..) | Ask::Zone(..));
        !self.sources.values().any(|s| s.loading) && !self.asked.values().any(waits)
    }

    fn dirty(&mut self) {
        let now = Instant::now();
        self.publish_at.get_or_insert(now + COALESCE);
        self.hold.get_or_insert(now + HOLD);
    }

    fn publish(&mut self) {
        (self.publish_at, self.hold) = (None, None);
        let mut state = State {
            available: self.available,
            calendars: self.sources.values().map(|s| s.calendar.clone()).collect(),
            events: vec![],
        };
        state
            .calendars
            .sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        if let Some(span) = self.span {
            for source in self.sources.values() {
                for parts in source.events.values() {
                    let events = expand(parts, &source.calendar, span, &self.zones);
                    state.events.extend(events);
                }
            }
        }
        state
            .events
            .sort_by(|a, b| (a.start, &a.id).cmp(&(b.start, &b.id)));
        if self.shown.as_ref() != Some(&state) {
            self.shown = Some(state.clone());
            self.alive &= (self.changed)(state);
        }
    }

    /// Sends without waiting, so that a calendar that hangs holds up nothing.
    fn ask(
        &mut self,
        ask: Ask,
        (to, path, interface, method): (&str, &str, &str, &str),
        body: &(impl Serialize + zbus::DynamicType),
    ) {
        let message = Message::method_call(path, method)
            .destination(to)
            .interface(interface)
            .build(body);
        let sent = message.and_then(|m| {
            zbus::block_on(self.connection.send(&m))?;
            Ok(m.primary_header().serial_num())
        });
        match sent {
            Ok(serial) => drop(self.asked.insert(serial, ask)),
            Err(_) => self.failed(ask, false),
        }
    }

    /// To the calendar, if it is open.
    fn ask_calendar(
        &mut self,
        ask: Ask,
        interface: &str,
        method: &str,
        body: &(impl Serialize + zbus::DynamicType),
    ) {
        let source = ask.calendar().and_then(|id| self.sources.get(id));
        if let Some((name, path)) = source.and_then(|s| s.object.clone()) {
            self.ask(ask, (&name, &path, interface, method), body);
        }
    }

    fn open(&mut self, id: &str) {
        if let Some(source) = self.sources.get_mut(id) {
            (source.open_at, source.object, source.view) = (None, None, None);
            source.loading = true;
            self.asked.retain(|_, ask| ask.calendar() != Some(id));
            let open = (CALENDARS, FACTORY_PATH, FACTORY, "OpenCalendar");
            self.ask(Ask::Calendar(id.to_owned()), open, &id);
        }
    }

    fn open_view(&mut self, id: &str) {
        let Some(source) = self.sources.get_mut(id) else {
            return;
        };
        let (Some((name, _)), Some(span)) = (source.object.clone(), self.span) else {
            return;
        };
        if let Some(old) = source.view.take() {
            source.loading = true;
            let close = Message::method_call(old.as_str(), "Dispose")
                .destination(name.as_str())
                .interface(VIEW)
                .with_flags(Flags::NO_REPLY_EXPECTED)
                .build(&());
            let _ = close.and_then(|m| zbus::block_on(self.connection.send(&m)));
        }
        // An answer to an older question is for other days.
        let stale = |ask: &Ask| matches!(ask, Ask::View(i) | Ask::Start(i) if i == id);
        self.asked.retain(|_, ask| !stale(ask));
        // Days without a time zone are compared as if they were in UTC.
        let day = SignedDuration::from_hours(24);
        let time = |t: Timestamp| t.strftime("%Y%m%dT%H%M%SZ").to_string();
        // All that repeat: the server does not tell when one of the dates is moved out of the
        // days of the view.
        let query = format!(
            r#"(or (has-recurrences?) (occur-in-time-range? (make-time "{}") (make-time "{}")))"#,
            time(span.from - day),
            time(span.to + day)
        );
        self.ask_calendar(Ask::View(id.to_owned()), CALENDAR, "GetView", &query);
    }

    fn message(&mut self, m: &Message) {
        let header = m.header();
        match m.message_type() {
            Type::MethodReturn | Type::Error => {
                let ask = header.reply_serial().and_then(|s| self.asked.remove(&s));
                let Some(ask) = ask else { return };
                if m.message_type() == Type::Error {
                    let name = header.error_name().map(|n| n.as_str().to_owned());
                    let absent = name.is_some_and(|n| n.ends_with(".ServiceUnknown"));
                    return self.failed(ask, absent);
                }
                let sender = header.sender().map(|s| s.to_string());
                let id = ask.calendar().map(str::to_owned);
                if self.answer(ask, sender.unwrap_or_default(), m).is_none()
                    && let Some(id) = id
                {
                    self.retry(&id);
                }
            }
            Type::Signal => {
                let path = header.path().map(|p| p.to_string()).unwrap_or_default();
                let member = header.member().map(|m| m.to_string()).unwrap_or_default();
                let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
                match header.interface().map(|i| i.as_str()) {
                    Some(BUS) if member == "NameOwnerChanged" && sender == BUS => {
                        if let Ok((name, _, new)) = m.body().deserialize::<(&str, &str, &str)>() {
                            self.owner_changed(name, new);
                        }
                    }
                    Some(OBJECTS) => self.read_soon(COALESCE),
                    Some(PROPERTIES) if path.starts_with(SOURCES_PATH) => self.read_soon(COALESCE),
                    Some(PROPERTIES) => {
                        let object = (sender, path);
                        let of = |s: &&Source| s.object.as_ref() == Some(&object);
                        let id = self.sources.values().find(of);
                        if let Some(id) = id.map(|s| s.calendar.id.clone()) {
                            self.ask_properties(&id);
                        }
                    }
                    Some(VIEW) => {
                        let ours = |s: &&Source| {
                            s.view.as_ref() == Some(&path)
                                && s.object.as_ref().is_some_and(|(name, _)| *name == sender)
                        };
                        let id = self.sources.values().find(ours);
                        if let Some(id) = id.map(|s| s.calendar.id.clone()) {
                            self.view_signal(&id, &member, m);
                        }
                    }
                    _ => {}
                }
            }
            Type::MethodCall => {}
        }
    }

    fn read_soon(&mut self, wait: Duration) {
        self.read_at.get_or_insert(Instant::now() + wait);
    }

    fn owner_changed(&mut self, name: &str, new: &str) {
        match name {
            SOURCES if new.is_empty() => {
                // It is not left alone: others may need its answer as well.
                self.asked.retain(|_, ask| ask.calendar().is_some());
                let wait = RETRY * 4_u32.pow(self.tries.min(MAX_TRIES));
                self.tries += 1;
                if self.tries <= MAX_TRIES {
                    self.read_soon(wait);
                }
            }
            SOURCES => self.read_soon(COALESCE),
            CALENDARS if new.is_empty() => {
                let ids: Vec<String> = self.sources.keys().cloned().collect();
                for id in ids {
                    self.retry(&id);
                }
            }
            _ => {}
        }
    }

    fn lose_server(&mut self) {
        self.available = false;
        self.sources.clear();
        self.asked.clear();
    }

    fn failed(&mut self, ask: Ask, absent: bool) {
        match ask {
            Ask::Sources => {
                // Not installed: it says so itself when it comes.
                self.lose_server();
                self.dirty();
                if !absent && self.tries < MAX_TRIES {
                    self.read_soon(RETRY * 4_u32.pow(self.tries));
                    self.tries += 1;
                }
            }
            Ask::Properties(_) => {}
            Ask::Event(id, uid) => {
                // It is gone in the meantime.
                if let Some(source) = self.sources.get_mut(&id) {
                    source.events.remove(&uid);
                    self.dirty();
                }
            }
            // Then it is taken as the time here.
            Ask::Zone(..) => self.dirty(),
            Ask::Calendar(id) | Ask::Open(id) | Ask::View(id) | Ask::Start(id) => self.retry(&id),
        }
    }

    /// Opens it again after a while. What it had stays.
    fn retry(&mut self, id: &str) {
        self.asked.retain(|_, ask| ask.calendar() != Some(id));
        if let Some(source) = self.sources.get_mut(id) {
            if source.opened.take().is_some_and(|t| t.elapsed() > STABLE) {
                source.tries = 0;
            }
            (source.object, source.view, source.loading) = (None, None, false);
            source.open_at = (source.tries < MAX_TRIES)
                .then(|| Instant::now() + RETRY * 4_u32.pow(source.tries));
            source.tries += 1;
            self.dirty();
        }
    }

    fn ask_properties(&mut self, id: &str) {
        let ask = Ask::Properties(id.to_owned());
        self.ask_calendar(ask, PROPERTIES, "GetAll", &CALENDAR);
    }

    /// `None` if it makes no sense.
    fn answer(&mut self, ask: Ask, sender: String, m: &Message) -> Option<()> {
        let body = m.body();
        match ask {
            Ask::Sources => {
                let objects = body.deserialize::<Managed>().unwrap_or_default();
                let sources = objects.into_values().filter_map(|mut interfaces| {
                    let source = interfaces.remove(SOURCE)?;
                    let text = |key: &str| source.get(key).and_then(|v| string(v));
                    Some((text("UID")?, text("Data")?))
                });
                self.available = true;
                self.set_calendars(read_sources(&sources.collect()));
            }
            Ask::Calendar(id) => {
                let (path, _) = body.deserialize::<(String, String)>().ok()?;
                self.sources.get_mut(&id)?.object = Some((sender, path));
                self.ask_calendar(Ask::Open(id), CALENDAR, "Open", &());
            }
            Ask::Open(id) => {
                self.ask_properties(&id);
                self.open_view(&id);
            }
            Ask::Properties(id) => {
                let all = body.deserialize::<HashMap<String, OwnedVariant>>().ok()?;
                let email = all.get("CalEmailAddress").and_then(|v| string(v));
                let email = email.map(|e| address(&e)).filter(|e| !e.is_empty());
                let source = self.sources.get_mut(&id)?;
                // A subscription that can be changed is not one of holidays.
                let writable =
                    matches!(all.get("Writable").map(|v| &**v), Some(Variant::Bool(true)));
                let mut calendar = (*source.calendar).clone();
                calendar.subscribed &= !writable;
                if let Some(email) = email.filter(|e| !calendar.emails.contains(e)) {
                    calendar.emails.push(email);
                }
                if calendar != *source.calendar {
                    source.calendar = Arc::new(calendar);
                    self.dirty();
                }
            }
            Ask::View(id) => {
                let path = body.deserialize::<OwnedObjectPath>().ok()?.to_string();
                let source = self.sources.get_mut(&id)?;
                source.view = Some(path.clone());
                source.events.clear();
                source.loading = true;
                let name = source.object.as_ref()?.0.clone();
                self.ask(Ask::Start(id), (&name, &path, VIEW, "Start"), &());
            }
            Ask::Start(_) => {}
            Ask::Event(id, uid) => {
                let (parts, zones) = read(&body.deserialize::<String>().unwrap_or_default());
                self.described(zones);
                let names = parts.iter().flat_map(Component::zones).map(str::to_owned);
                self.ask_zones(&id, &names.collect());
                self.sources.get_mut(&id)?.events.insert(uid, parts);
                self.dirty();
            }
            Ask::Zone(_, name) => {
                let (_, zones) = read(&body.deserialize::<String>().unwrap_or_default());
                // It may call itself something else.
                if let Some((_, zone)) = zones.into_iter().next() {
                    self.zones.described.insert(name, Some(zone));
                }
                self.dirty();
            }
        }
        Some(())
    }

    fn described(&mut self, zones: Vec<(String, Zone)>) {
        let zones = zones.into_iter().map(|(name, zone)| (name, Some(zone)));
        self.zones.described.extend(zones);
    }

    fn ask_zones(&mut self, id: &str, names: &BTreeSet<String>) {
        for name in names {
            if !self.zones.described.contains_key(name) && Zone::known(name).is_none() {
                self.zones.described.insert(name.clone(), None);
                let ask = Ask::Zone(id.to_owned(), name.clone());
                self.ask_calendar(ask, CALENDAR, "GetTimezone", name);
            }
        }
    }

    fn set_calendars(&mut self, calendars: Vec<Calendar>) {
        let gone = |id: &String| !calendars.iter().any(|c| c.id == *id);
        let gone: Vec<String> = self.sources.keys().filter(|id| gone(id)).cloned().collect();
        for id in gone {
            self.sources.remove(&id);
            self.asked.retain(|_, ask| ask.calendar() != Some(&id));
        }
        for mut calendar in calendars {
            let id = calendar.id.clone();
            if let Some(source) = self.sources.get_mut(&id) {
                // These the calendar itself has told.
                for email in &source.calendar.emails {
                    if !calendar.emails.contains(email) {
                        calendar.emails.push(email.clone());
                    }
                }
                calendar.subscribed &= source.calendar.subscribed;
                source.calendar = Arc::new(calendar);
                continue;
            }
            let source = Source {
                calendar: Arc::new(calendar),
                object: None,
                view: None,
                loading: true,
                open_at: None,
                opened: None,
                tries: 0,
                events: HashMap::new(),
            };
            self.sources.insert(id.clone(), source);
            self.open(&id);
        }
        self.dirty();
    }

    fn view_signal(&mut self, id: &str, member: &str, m: &Message) {
        let body = m.body();
        let Some(source) = self.sources.get_mut(id) else {
            return;
        };
        // Events that are asked for again, with all their dates.
        let mut again = BTreeSet::new();
        let (mut fresh, mut names) = (vec![], BTreeSet::new());
        match member {
            "ObjectsAdded" | "ObjectsModified" => {
                for text in body.deserialize::<Vec<String>>().unwrap_or_default() {
                    let (parts, zones) = read(&text);
                    fresh.extend(zones);
                    for part in parts {
                        names.extend(part.zones().map(str::to_owned));
                        // Each changed date comes alone.
                        let all = source.events.entry(part.uid.clone()).or_default();
                        all.retain(|old| old.date() != part.date());
                        all.push(part);
                    }
                }
            }
            "ObjectsRemoved" => {
                for name in body.deserialize::<Vec<String>>().unwrap_or_default() {
                    let (uid, date) = name.split_once('\n').unwrap_or((&name, ""));
                    let Some(parts) = source.events.get_mut(uid) else {
                        continue;
                    };
                    if date.is_empty() && parts.len() > 1 {
                        // All of it, or only the event without its changed dates.
                        again.insert(uid.to_owned());
                        continue;
                    }
                    parts.retain(|part| part.date() != date);
                    if parts.is_empty() {
                        source.events.remove(uid);
                    }
                }
            }
            "Complete" => {
                source.loading = false;
                source.opened.get_or_insert(Instant::now());
                self.tries = 0;
            }
            _ => return,
        }
        self.described(fresh);
        self.ask_zones(id, &names);
        for uid in again {
            let ask = Ask::Event(id.to_owned(), uid.clone());
            self.ask_calendar(ask, CALENDAR, "GetObject", &(uid.as_str(), ""));
        }
        self.dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::RecvTimeoutError;

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn zones(here: &str) -> Zones {
        Zones {
            here: TimeZone::get(here).unwrap(),
            described: HashMap::new(),
        }
    }

    fn calendar() -> Calendar {
        Calendar {
            id: "c".into(),
            name: "Calendar".into(),
            color: None,
            selected: true,
            emails: vec!["me@example.org".into()],
            birthdays: false,
            subscribed: false,
        }
    }

    fn event(lines: &str) -> String {
        format!("BEGIN:VEVENT\nUID:a\n{}\nEND:VEVENT\n", lines.trim())
    }

    fn expanded(text: &str, from: &str, to: &str, here: &str) -> Vec<Event> {
        let (parts, described) = read(text);
        let mut zones = zones(here);
        for (name, zone) in described {
            zones.described.insert(name, Some(zone));
        }
        let span = Span {
            from: time(from),
            to: time(to),
        };
        let mut events = expand(&parts, &Arc::new(calendar()), span, &zones);
        events.sort_by_key(|e| e.start);
        events
    }

    fn starts(text: &str, from: &str, to: &str, here: &str) -> Vec<String> {
        let events = expanded(text, from, to, here);
        events.iter().map(|e| e.start.to_string()).collect()
    }

    #[test]
    fn reads_an_event() {
        let text = event(
            "SUMMARY:Review\\, part 2\\nof\n  three\nLOCATION:Room 1\n\
             DTSTART;TZID=\"Europe/Berlin\":20270301T100000\nDURATION:PT1H30M\n\
             ATTENDEE;CN=\"A: B; C\";PARTSTAT=TENTATIVE:mailto:Me@Example.org\n\
             DESCRIPTION:See https://example.org/a.\\nJoin:\n  https://us02web.zoom.us/j/12?pwd=a&amp\\;b=c.\n\
             BEGIN:VALARM\nSUMMARY:no\nTRIGGER:-PT15M\nEND:VALARM",
        );
        let all = expanded(&text, "2027-03-01T00:00:00Z", "2027-03-02T00:00:00Z", "UTC");
        let [e] = &all[..] else { panic!("{all:?}") };
        assert_eq!(e.title, "Review, part 2 of three");
        assert_eq!(e.location, "Room 1");
        assert_eq!(e.start, time("2027-03-01T09:00:00Z"));
        assert_eq!(e.end, time("2027-03-01T10:30:00Z"));
        assert_eq!(e.response, Some(Response::Tentative));
        let meeting = e.meeting.as_ref().unwrap();
        assert_eq!(meeting.service, Service::Zoom);
        assert_eq!(meeting.url, "https://us02web.zoom.us/j/12?pwd=a&b=c");
        assert!(!e.all_day && !e.repeats && e.kind == Kind::Regular);
    }

    #[test]
    fn leaves_out_declined_and_cancelled() {
        let day = ("2027-03-01T00:00:00Z", "2027-03-02T00:00:00Z", "UTC");
        let with = |line: &str| {
            let text = event(&format!("DTSTART:20270301T100000Z\n{line}"));
            starts(&text, day.0, day.1, day.2).len()
        };
        assert_eq!(with("ATTENDEE;PARTSTAT=DECLINED:mailto:me@example.org"), 0);
        assert_eq!(with("ATTENDEE;PARTSTAT=DECLINED:mailto:you@example.org"), 1);
        assert_eq!(with("STATUS:CANCELLED"), 0);
        assert_eq!(with("STATUS:TENTATIVE"), 1);
    }

    #[test]
    fn bears_bad_text() {
        for text in [
            "",
            "BEGIN:VEVENT",
            "END:VEVENT\nEND:VEVENT",
            "BEGIN:VEVENT\nUID:a\nDTSTART:2027\nEND:VEVENT",
            "BEGIN:VEVENT\nUID:a\nDTSTART:20270230T000000\nEND:VEVENT",
            "BEGIN:VEVENT\nUID:a\nDTSTART:2027030١\n:\n;\nEND:VEVENT",
        ] {
            assert!(read(text).0.is_empty(), "{text}");
        }
        for rule in [
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=SECONDLY;BYMONTH=13",
            "FREQ=YEARLY;BYMONTHDAY=31;BYMONTH=2",
            "FREQ=MONTHLY;BYDAY=,X,é;BYSETPOS=99",
            "FREQ=WEEKLY;INTERVAL=999999;COUNT=99999999999",
            "FREQ=DAILY;UNTIL=never",
            "FREQ=YEARLY;BYWEEKNO=60;BYHOUR=99;COUNT=3",
        ] {
            let text = event(&format!("DTSTART:20270301T100000Z\nRRULE:{rule}"));
            let begin = Instant::now();
            starts(&text, "2037-01-01T00:00:00Z", "2037-02-01T00:00:00Z", "UTC");
            assert!(begin.elapsed() < Duration::from_secs(5), "{rule}");
        }
    }

    #[test]
    fn repeats_with_changes() {
        let text = event(
            "DTSTART;TZID=Europe/Berlin:20270104T090000\nDTEND;TZID=Europe/Berlin:20270104T100000\n\
             RRULE:FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20270120T080000Z\n\
             EXDATE;TZID=Europe/Berlin:20270106T090000\nRDATE;VALUE=PERIOD:20270107T120000Z/PT2H",
        ) + &event(
            "RECURRENCE-ID:20270111T080000Z\nDTSTART;TZID=Europe/Berlin:20270112T150000\n\
             DTEND;TZID=Europe/Berlin:20270112T160000\nSUMMARY:Moved",
        ) + &event(
            "RECURRENCE-ID:20270113T080000Z\nDTSTART:20270113T080000Z\nSTATUS:CANCELLED",
        );
        let all = expanded(&text, "2027-01-01T00:00:00Z", "2027-02-01T00:00:00Z", "UTC");
        let found: Vec<String> = all.iter().map(|e| e.start.to_string()).collect();
        assert_eq!(
            found,
            [
                "2027-01-04T08:00:00Z",
                "2027-01-07T12:00:00Z",
                "2027-01-12T14:00:00Z",
                "2027-01-18T08:00:00Z",
                "2027-01-20T08:00:00Z",
            ]
        );
        assert_eq!(all[1].end, time("2027-01-07T14:00:00Z"));
        assert_eq!(all[2].title, "Moved");
        assert!(all.iter().all(|e| e.repeats));
        let ids: BTreeSet<&str> = all.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids.len(), 5);
    }

    #[test]
    fn keeps_the_hour_when_clocks_change() {
        // Cairo: forward in the night to 30 April 2027, at midnight; back in that to 29 October.
        let text =
            event("DTSTART;TZID=Africa/Cairo:20270401T100000\nDURATION:PT1H\nRRULE:FREQ=DAILY");
        let found = |from, to| starts(&text, from, to, "Africa/Cairo");
        assert_eq!(
            found("2027-04-29T00:00:00Z", "2027-05-01T00:00:00Z"),
            ["2027-04-29T08:00:00Z", "2027-04-30T07:00:00Z"]
        );
        assert_eq!(
            found("2027-10-28T00:00:00Z", "2027-10-30T00:00:00Z"),
            ["2027-10-28T07:00:00Z", "2027-10-29T08:00:00Z"]
        );
        // An hour that is left out that day.
        let text = event(
            "DTSTART;TZID=Africa/Cairo:20270429T003000\nDURATION:PT1H\nRRULE:FREQ=DAILY;COUNT=3",
        );
        assert_eq!(
            starts(&text, "2027-04-28T00:00:00Z", "2027-05-03T00:00:00Z", "UTC"),
            [
                "2027-04-28T22:30:00Z",
                "2027-04-29T22:30:00Z",
                "2027-04-30T21:30:00Z"
            ]
        );
    }

    #[test]
    fn days_are_days_here() {
        let text = event("DTSTART;VALUE=DATE:20270429\nDTEND;VALUE=DATE:20270501");
        let all = expanded(
            &text,
            "2027-04-29T22:00:00Z",
            "2027-04-30T21:00:00Z",
            "Africa/Cairo",
        );
        assert!(all[0].all_day);
        assert_eq!(all[0].start, time("2027-04-28T22:00:00Z"));
        // That day has 23 hours.
        assert_eq!(all[0].end, time("2027-04-30T21:00:00Z"));
        let text = event("DTSTART;VALUE=DATE:20200229\nRRULE:FREQ=YEARLY");
        assert_eq!(
            starts(&text, "2027-01-01T00:00:00Z", "2029-01-01T00:00:00Z", "UTC"),
            ["2028-02-29T00:00:00Z"]
        );
        let text = event(
            "DTSTART;VALUE=DATE:20270101\nRRULE:FREQ=DAILY;UNTIL=20270103\nEXDATE;VALUE=DATE:20270102",
        );
        assert_eq!(
            starts(&text, "2026-01-01T00:00:00Z", "2029-01-01T00:00:00Z", "UTC"),
            ["2027-01-01T00:00:00Z", "2027-01-03T00:00:00Z"]
        );
    }

    #[test]
    fn knows_time_zones_by_other_names() {
        for name in [
            "Africa/Cairo",
            "/citadel.org/20250101_1/Africa/Cairo",
            "/freeassociation.sourceforge.net/Africa/Cairo",
        ] {
            let Some(Zone::Known(zone)) = Zone::known(name) else {
                panic!("{name}")
            };
            assert_eq!(zone.iana_name(), Some("Africa/Cairo"));
        }
        assert!(Zone::known("My own time").is_none() && Zone::known("").is_none());
        let text = "BEGIN:VCALENDAR\nBEGIN:VTIMEZONE\nTZID:My own time\n\
             BEGIN:STANDARD\nDTSTART:20001029T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\n\
             RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\nEND:STANDARD\n\
             BEGIN:DAYLIGHT\nDTSTART:20000326T020000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\n\
             RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\nEND:DAYLIGHT\nEND:VTIMEZONE\n"
            .to_owned()
            + &event("DTSTART;TZID=My own time:20270326T100000\nRRULE:FREQ=DAILY;COUNT=4");
        assert_eq!(
            starts(&text, "2027-01-01T00:00:00Z", "2028-01-01T00:00:00Z", "UTC"),
            [
                "2027-03-26T09:00:00Z",
                "2027-03-27T09:00:00Z",
                "2027-03-28T08:00:00Z",
                "2027-03-29T08:00:00Z"
            ]
        );
    }

    #[test]
    fn follows_the_examples_of_the_standard() {
        // RFC 5545, 3.8.5.3, in New York there. The start is the first date.
        for (start, rule, expected) in [
            (
                "19970902",
                "FREQ=MONTHLY;COUNT=4;BYDAY=1FR",
                "0902 0905 1003 1107",
            ),
            (
                "19970922",
                "FREQ=MONTHLY;COUNT=3;BYDAY=-2MO",
                "0922 1020 1117",
            ),
            (
                "19970928",
                "FREQ=MONTHLY;BYMONTHDAY=-3;COUNT=3",
                "0928 1029 1128",
            ),
            (
                "19970904",
                "FREQ=MONTHLY;COUNT=3;BYDAY=TU,WE,TH;BYSETPOS=3",
                "0904 1007 1106",
            ),
            (
                "19970929",
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-2;COUNT=4",
                "0929 1030 1127 1230",
            ),
            (
                "19970805",
                "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO",
                "0805 0810 0819 0824",
            ),
            (
                "19970805",
                "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
                "0805 0817 0819 0831",
            ),
            (
                "19970512",
                "FREQ=YEARLY;BYWEEKNO=20;BYDAY=MO;COUNT=3",
                "0512 0511 0517",
            ),
            (
                "19970519",
                "FREQ=YEARLY;BYDAY=20MO;COUNT=3",
                "0519 0518 0517",
            ),
            (
                "19970101",
                "FREQ=YEARLY;INTERVAL=3;COUNT=5;BYYEARDAY=1,100,200",
                "0101 0410 0719 0101 0409",
            ),
            (
                "19970310",
                "FREQ=YEARLY;INTERVAL=2;COUNT=5;BYMONTH=1,2,3",
                "0310 0110 0210 0310 0110",
            ),
        ] {
            let start: Date = start.parse().unwrap();
            let all = Rule::read(rule).unwrap().dates(
                start.at(9, 0, 0, 0),
                start.into(),
                start.saturating_add(10.years()).into(),
            );
            let all: Vec<String> = all.iter().map(|d| d.strftime("%m%d").to_string()).collect();
            assert_eq!(all.join(" "), expected, "{rule}");
        }
    }

    #[test]
    fn skips_to_the_days_that_are_asked_for() {
        let start = Date::constant(1999, 12, 31).at(23, 30, 0, 0);
        let (from, to) = (
            Date::constant(2027, 1, 1).into(),
            Date::constant(2027, 3, 1).into(),
        );
        for rule in [
            "FREQ=HOURLY;INTERVAL=7;BYDAY=MO",
            "FREQ=DAILY;INTERVAL=3",
            "FREQ=WEEKLY;INTERVAL=5;BYDAY=SU,TH",
            "FREQ=MONTHLY;INTERVAL=2;BYDAY=-1FR",
            "FREQ=MONTHLY",
            "FREQ=YEARLY;INTERVAL=3;BYYEARDAY=1,-340",
            "FREQ=YEARLY;BYWEEKNO=1,53;BYDAY=FR",
        ] {
            let rule = Rule::read(rule).unwrap();
            let within = |from| {
                let all = rule.dates(start, from, to).into_iter();
                all.filter(|d| *d >= Date::constant(2027, 1, 1).into())
                    .collect::<Vec<_>>()
            };
            assert_eq!(within(from), within(start), "{rule:?}");
        }
    }

    #[test]
    fn finds_meetings() {
        for (text, service) in [
            (
                "https://meet.google.com/abc-defg-hij",
                Some(Service::GoogleMeet),
            ),
            ("meet.google.com/abc-defg-hij", Some(Service::GoogleMeet)),
            ("(https://zoom.us/w/1)", Some(Service::Zoom)),
            ("https://zoom.us/pricing", None),
            ("zoommtg://zoom.us/join?confno=1", Some(Service::Zoom)),
            (
                "<a href=\"https://teams.microsoft.com/l/meetup-join/1\">x</a>",
                Some(Service::Teams),
            ),
            ("Https://Acme.WebEx.com/meet/a", Some(Service::Webex)),
            (
                "https://facetime.apple.com/join#v=1",
                Some(Service::FaceTime),
            ),
            ("https://zoom.us.example.org/j/1", None),
            ("https://notzoom.us/j/1", None),
            ("https://zoom.us@example.org/j/1", None),
            ("https://example.org/?u=https://zoom.us/j/1", None),
            ("-o meet.google.com", None),
            ("Room 1/2", None),
        ] {
            let found = Meeting::find(text).map(|m| m.service);
            assert_eq!(found, service, "{text}");
        }
        // The place comes first.
        let text = event(
            "DTSTART:20270301T100000Z\nDESCRIPTION:https://meet.google.com/a\n\
             LOCATION:https://acme.webex.com/b",
        );
        assert_eq!(
            read(&text).0[0].meeting.as_ref().unwrap().service,
            Service::Webex
        );
    }

    #[test]
    fn reads_the_list_of_calendars() {
        let on = "[Data Source]\nDisplayName=Work\\sdays\nDisplayName[ar]=x\nEnabled=true\nParent=account";
        let account = "[Data Source]\nEnabled=true\n[Collection]\nIdentity=Me@Example.org";
        let calendar = "[Calendar]\nBackendName=caldav\nColor=#62a0ea\nSelected=false";
        let sources = |account: &str| {
            HashMap::from([
                ("a".to_owned(), format!("# x\n{on}\n{calendar}")),
                ("b".to_owned(), on.to_owned()),
                ("account".to_owned(), account.to_owned()),
                (
                    "loop".to_owned(),
                    "[Data Source]\nParent=loop\n[Calendar]\nBackendName=contacts".into(),
                ),
            ])
        };
        let all = read_sources(&sources(account));
        assert_eq!(all.len(), 2);
        assert!(all[0].birthdays);
        assert_eq!(all[1].name, "Work days");
        assert_eq!(all[1].color, Some(0x62a0ea));
        assert_eq!(all[1].emails, ["me@example.org"]);
        assert!(!all[1].selected);
        let off = account.replace("true", "false");
        assert_eq!(read_sources(&sources(&off)).len(), 1);
        assert_eq!(read_color("rgb(1, 2,255)"), Some(0x0102ff));
        assert_eq!(read_color("#fff"), Some(0xffffff));
        assert_eq!(read_color("#é12345"), None);
    }

    fn at(id: &str, start: &str, end: &str) -> Event {
        let text = format!("DTSTART:{start}\nDTEND:{end}\nSUMMARY:{id}\nLOCATION:Square 1");
        let text = event(&text).replace("UID:a", &format!("UID:{id}"));
        expanded(&text, "2027-01-01T00:00:00Z", "2027-02-01T00:00:00Z", "UTC").remove(0)
    }

    #[test]
    fn shows_an_event_from_before_its_start_until_its_end() {
        let events = [
            at("a", "20270105T100000Z", "20270105T103000Z"),
            at("b", "20270105T101000Z", "20270105T110000Z"),
            at("day", "20270105", "20270106"),
        ];
        let (mut settings, mut gone) = (Settings::default(), Dismissed::default());
        let utc = TimeZone::UTC;
        let show = |now: &str, settings: &Settings, gone: &Dismissed| {
            let now = time(&format!("2027-01-05T{now}Z"));
            let shown = activity(&events, now, settings, gone);
            let next = next_change(&events, now, settings, gone, &utc).unwrap();
            (
                shown.map(|a| (a.event.title.clone(), a.running, a.left, a.progress)),
                next.strftime("%H:%M:%S").to_string(),
            )
        };
        let a = |running, left, progress| Some(("a".to_owned(), running, left, progress));
        let b = |running, left, progress| Some(("b".to_owned(), running, left, progress));
        assert_eq!(
            show("09:00:00", &settings, &gone),
            (None, "09:45:00".into())
        );
        for (now, shown, next) in [
            ("09:45:00", a(false, 900., 0.), "09:46:00"),
            ("09:52:30", a(false, 450., 0.5), "09:53:00"),
            ("09:55:00", a(false, 300., 300. / 450.), "09:55:10"),
            ("09:59:00", a(false, 60., 840. / 900.), "09:59:01"),
            ("10:00:00", a(true, 1800., 0.), "10:01:00"),
            ("10:15:00", a(true, 900., 0.5), "10:16:00"),
            // The second one waits for the end of the first, and a moment more.
            ("10:30:00", None, "10:30:02"),
            ("10:30:02", b(true, 1798., 1202. / 3000.), "10:31:00"),
            ("11:00:02", None, "00:00:00"),
        ] {
            let (found, change) = show(now, &settings, &gone);
            assert_eq!(change, next, "{now}");
            if now == "09:55:00" {
                assert_eq!(found.unwrap().2, 300.);
            } else {
                assert_eq!(found, shown, "{now}");
            }
        }
        settings.hide_during = true;
        assert_eq!(
            show("10:00:01", &settings, &gone).0,
            b(false, 599., 301. / 900.)
        );
        settings.hide_during = false;
        gone.add(&events[0]);
        assert_eq!(
            show("09:54:00", &settings, &gone),
            (None, "09:55:00".into())
        );
        assert_eq!(
            show("10:05:00", &settings, &gone).0,
            b(false, 300., 600. / 900.)
        );
        // Moved: it is another one.
        assert!(!gone.has(&at("a", "20270105T100100Z", "20270105T103000Z")));
        gone.clean(&events, events[0].start);
        assert!(gone.undo() && !gone.undo());
        gone.add(&events[0]);
        gone.clean(&events, events[0].end);
        assert!(!gone.undo());
        settings.hidden_calendars.push("c".into());
        assert_eq!(
            show("09:54:00", &settings, &gone),
            (None, "00:00:00".into())
        );
    }

    #[test]
    fn tells_when_an_event_appears_and_starts() {
        let events = [at("a", "20270105T100000Z", "20270105T103000Z")];
        let (settings, gone) = (Settings::default(), Dismissed::default());
        let show = |now| activity(&events, time(now), &settings, &gone);
        let soon = show("2027-01-05T09:50:00Z");
        let runs = show("2027-01-05T10:00:00Z");
        assert_eq!(news(None, soon.as_ref()), Some(News::Soon));
        assert_eq!(news(soon.as_ref(), soon.as_ref()), None);
        assert_eq!(news(soon.as_ref(), runs.as_ref()), Some(News::Starts));
        assert_eq!(news(None, runs.as_ref()), None);
        assert_eq!(news(runs.as_ref(), None), None);
    }

    #[test]
    fn says_when_to_leave() {
        let events = [at("a", "20270105T100000Z", "20270105T103000Z")];
        let mut settings = Settings::default();
        let gone = Dismissed::default();
        let now = time("2027-01-05T09:46:00Z");
        assert_eq!(leave(&events, now, &settings, &gone), None);
        settings.time_to_leave = true;
        let get = |now: &str, settings: &Settings| {
            let found = leave(&events, time(now), settings, &gone);
            found.map(|l| (l.at.to_string(), l.lasts.as_secs()))
        };
        let at = |t: &str, lasts| Some((format!("2027-01-05T{t}Z"), lasts));
        assert_eq!(get("2027-01-05T09:46:00Z", &settings), at("09:50:00", 8));
        assert_eq!(get("2027-01-05T09:59:42Z", &settings), at("09:50:00", 6));
        assert_eq!(get("2027-01-05T09:59:45Z", &settings), at("09:50:00", 4));
        assert_eq!(get("2027-01-05T09:59:48Z", &settings), None);
        settings.leave_buffer = SignedDuration::from_mins(60);
        assert_eq!(get("2027-01-05T09:00:00Z", &settings), at("09:45:02", 8));
    }

    #[test]
    fn chimes_at_full_hours() {
        let zone = TimeZone::get("Asia/Kolkata").unwrap();
        let next = |now: &str| next_hour(time(now), &zone).unwrap().to_string();
        assert_eq!(next("2027-01-05T10:00:00Z"), "2027-01-05T10:30:00Z");
        assert_eq!(next("2027-01-05T10:30:00Z"), "2027-01-05T11:30:00Z");
        let cairo = TimeZone::get("Africa/Cairo").unwrap();
        let night = next_midnight(time("2027-04-29T12:00:00Z"), &cairo).unwrap();
        assert_eq!(night, time("2027-04-29T22:00:00Z"));
    }

    #[test]
    fn rounds_the_time_left() {
        for (left, text, peek) in [
            (-5., ("duration-seconds", 0), ("duration-seconds", 0, 0)),
            (59.2, ("duration-seconds", 60), ("duration-seconds", 59, 0)),
            (60., ("duration-minutes", 1), ("duration-minutes", 1, 0)),
            (841., ("duration-minutes", 15), ("duration-minutes", 14, 0)),
            (3601., ("duration-hours", 2), ("duration-hours", 1, 0)),
            (
                5400.,
                ("duration-hours", 2),
                ("duration-hours-minutes", 1, 30),
            ),
            (90000., ("duration-days", 2), ("duration-days", 1, 0)),
        ] {
            assert_eq!(compact_parts(left), text, "{left}");
            assert_eq!(long_parts(left), peek, "{left}");
        }
    }

    #[test]
    fn opens_events_by_name() {
        let mut e = at("a b", "20270105T100000Z", "20270105T103000Z");
        e.instance = Some("20270105T100000Z".into());
        let all = e.openers();
        assert_eq!(all[0], ["gnome-calendar", "--uuid=c:a b:20270105T100000Z"]);
        assert!(all[1][1].ends_with("&source-uid=c&comp-uid=a%20b&comp-rid=20270105T100000Z"));
    }

    #[test]
    fn asks_for_the_usual_days() {
        let days = |y, m, d| usual_days(Date::constant(y, m, d));
        assert_eq!(days(2027, 1, 1), (Date::constant(2027, 1, 1), 32));
        assert_eq!(days(2027, 2, 27), (Date::constant(2027, 2, 1), 34));
    }

    /// A server with one calendar. It answers each question and tells the methods.
    fn fake(events: Vec<String>) -> (Connection, Receiver<String>) {
        let (sender, calls) = channel();
        let ready = channel();
        thread::spawn(move || {
            zbus::block_on(async {
                let c = Connection::session().await.unwrap();
                let mut stream = MessageStream::from(&c);
                c.request_name(CALENDARS).await.unwrap();
                c.request_name(SOURCES).await.unwrap();
                ready.0.send(c.clone()).unwrap();
                while let Some(Ok(m)) =
                    std::future::poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await
                {
                    if m.message_type() != Type::MethodCall {
                        continue;
                    }
                    let header = m.header();
                    let method = header.member().unwrap().as_str();
                    let _ = sender.send(method.to_owned());
                    match method {
                        "GetManagedObjects" => {
                            let text = "[Data Source]\nDisplayName=Work\n[Calendar]\nBackendName=x";
                            let source: HashMap<&str, Variant<'_>> =
                                HashMap::from([("UID", "one".into()), ("Data", text.into())]);
                            let path = zbus::ObjectPath::try_from("/s/1").unwrap();
                            let all = HashMap::from([(path, HashMap::from([(SOURCE, source)]))]);
                            c.reply(&header, &all).await.unwrap();
                        }
                        "OpenCalendar" => c.reply(&header, &("/one", CALENDARS)).await.unwrap(),
                        "GetAll" => {
                            let all: HashMap<&str, Variant<'_>> =
                                HashMap::from([("CalEmailAddress", "me@example.org".into())]);
                            c.reply(&header, &all).await.unwrap();
                        }
                        "GetView" => {
                            let path = zbus::ObjectPath::try_from("/one/view").unwrap();
                            c.reply(&header, &path).await.unwrap();
                        }
                        "GetTimezone" => {
                            let zone = "BEGIN:VTIMEZONE\nTZID:Own\nBEGIN:STANDARD\n\
                                 DTSTART:19700101T000000\nTZOFFSETFROM:+0330\nTZOFFSETTO:+0330\n\
                                 END:STANDARD\nEND:VTIMEZONE";
                            c.reply(&header, &zone).await.unwrap();
                        }
                        "Start" => {
                            c.reply(&header, &()).await.unwrap();
                            tell(&c, "ObjectsAdded", &events).await;
                            tell(&c, "Complete", &("", "")).await;
                        }
                        _ => c.reply(&header, &()).await.unwrap(),
                    }
                }
            });
        });
        (ready.1.recv().unwrap(), calls)
    }

    async fn tell(c: &Connection, name: &str, body: &(impl Serialize + zbus::DynamicType)) {
        let to = None::<&str>;
        c.emit_signal(to, "/one/view", VIEW, name, body)
            .await
            .unwrap();
    }

    /// Runs itself again on a bus of its own, so that it never touches the user's calendars.
    #[test]
    fn follows_a_server_on_a_private_bus() {
        const INSIDE: &str = "LINUX_ISLAND_TEST_BUS";
        if std::env::var_os(INSIDE).is_some() {
            return on_private_bus();
        }
        // No folders with services: the usual configuration would start the user's own server.
        let config = std::env::temp_dir().join(format!("island-bus-{}.conf", std::process::id()));
        let text = "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
             \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\
             <busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
             <auth>EXTERNAL</auth><policy context=\"default\"><allow send_destination=\"*\"/>\
             <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>";
        std::fs::write(&config, text).unwrap();
        let run = Program::new("dbus-run-session")
            .arg(format!("--config-file={}", config.display()))
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["follows_a_server_on_a_private_bus", "--nocapture"])
            .env("TZ", "UTC")
            .env(INSIDE, "1")
            .status();
        let _ = std::fs::remove_file(config);
        match run {
            Ok(status) => assert!(status.success()),
            Err(e) => eprintln!("skipped, no dbus-run-session: {e}"),
        }
    }

    fn on_private_bus() {
        let (sender, got) = channel();
        let january = Date::constant(2027, 1, 1);
        let handle = start(january, 31, move |s| sender.send(s).is_ok()).unwrap();
        let next = || got.recv_timeout(Duration::from_secs(5)).unwrap();
        let quiet = || {
            let more = got.recv_timeout(Duration::from_millis(400));
            assert!(matches!(more, Err(RecvTimeoutError::Timeout)), "{more:?}");
        };
        let titles = |s: &State| -> Vec<String> {
            let day = |e: &Event| format!("{} {}", e.start.strftime("%d %H:%M"), e.title);
            s.events.iter().map(day).collect()
        };
        assert_eq!(next(), State::default());
        quiet();

        let (server, _calls) = fake(vec![
            event("SUMMARY:Own\nDTSTART;TZID=Own:20270102T100000"),
            event("SUMMARY:No\nDTSTART:20270102T100000Z\nATTENDEE;PARTSTAT=DECLINED:mailto:me@example.org")
                .replace("UID:a", "UID:b"),
            event("SUMMARY:Week\nDTSTART:20270110T100000Z\nRRULE:FREQ=WEEKLY;COUNT=3")
                .replace("UID:a", "UID:c"),
        ]);
        let first = next();
        assert!(first.available && first.calendars[0].name == "Work");
        let week = ["10 10:00 Week", "17 10:00 Week", "24 10:00 Week"];
        assert_eq!(titles(&first), [&["02 06:30 Own"], &week[..]].concat());
        quiet();

        let change = |name: &str, texts: &[String]| zbus::block_on(tell(&server, name, &texts));
        let moved =
            event("SUMMARY:Moved\nDTSTART:20270118T120000Z\nRECURRENCE-ID:20270117T100000Z");
        change("ObjectsModified", &[moved.replace("UID:a", "UID:c")]);
        change("ObjectsRemoved", &["a".into()]);
        assert_eq!(titles(&next()), [week[0], "18 12:00 Moved", week[2]]);
        change("ObjectsRemoved", &["c\n20270117T100000Z".into()]);
        assert_eq!(titles(&next()), week);

        handle.show(Date::constant(2027, 1, 20), 7);
        assert_eq!(titles(&next()), ["02 06:30 Own", week[2]][1..]);
        quiet();
        // The server is gone for a moment: what was there stays.
        zbus::block_on(server.release_name(CALENDARS)).unwrap();
        quiet();
        drop(handle);
        let end = got.recv_timeout(Duration::from_secs(2));
        assert!(matches!(end, Err(RecvTimeoutError::Disconnected)));
    }

    /// Only counts: cargo test calendar::tests::counts -- --ignored --nocapture
    #[test]
    #[ignore = "reads the calendars of the user"]
    fn counts_what_is_there() {
        let begin = Instant::now();
        let (from, days) = usual_days(jiff::Zoned::now().date());
        let _handle = start(from, days, move |s| {
            println!(
                "{:?}: server {}, {} calendars, {} events ({} all day, {} repeat, {} with a meeting)",
                begin.elapsed(),
                s.available,
                s.calendars.len(),
                s.events.len(),
                s.events.iter().filter(|e| e.all_day).count(),
                s.events.iter().filter(|e| e.repeats).count(),
                s.events.iter().filter(|e| e.meeting.is_some()).count(),
            );
            true
        })
        .unwrap();
        thread::sleep(Duration::from_secs(15));
    }
}
