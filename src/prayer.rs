//! Islamic prayer times, calculated from the place and the date. Nothing is sent or asked.
//!
//! The sun is that of Meeus, Astronomical Algorithms, 2nd edition, chapters 22, 25 and 28. What the
//! methods make of it follows two references, which differ by some minutes: see [`Timetable`].

use std::{
    f64::consts::{PI, TAU},
    path::PathBuf,
};

use crate::config::{AsrShadow, Config, PrayerMethod};
use crate::weather;
use jiff::{
    SignedDuration, Timestamp,
    civil::{Date, Weekday},
    tz::TimeZone,
};

/// A prayer that began longer ago, before the computer woke up, is no news.
const LATE: SignedDuration = SignedDuration::from_mins(5);
/// Between two prayers of a day.
const SHORTEST: SignedDuration = SignedDuration::from_mins(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Prayer {
    Fajr,
    /// The end of Fajr and not a prayer: only in [`Times`].
    Sunrise,
    /// On Fridays Jumuah: see [`Prayer::key`].
    Dhuhr,
    Asr,
    Maghrib,
    Isha,
}

impl Prayer {
    /// The name's key in the translations, for one that begins then.
    pub fn key(self, at: Timestamp, zone: &TimeZone) -> &'static str {
        match self {
            Self::Fajr => "prayer-fajr",
            Self::Sunrise => "prayer-sunrise",
            Self::Dhuhr if zone.to_datetime(at).weekday() == Weekday::Friday => "prayer-jumuah",
            Self::Dhuhr => "prayer-dhuhr",
            Self::Asr => "prayer-asr",
            Self::Maghrib => "prayer-maghrib",
            Self::Isha => "prayer-isha",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Method {
    #[default]
    MuslimWorldLeague,
    NorthAmerica,
    Egypt,
    UmmAlQura,
    Karachi,
    Tehran,
    Jafari,
    Gulf,
    Kuwait,
    Qatar,
    Singapore,
    France,
    Turkey,
    Russia,
    Moonsighting,
    Dubai,
    Malaysia,
    Tunisia,
    Algeria,
    Indonesia,
    Morocco,
    Portugal,
    Jordan,
    /// How far the sun is below the horizon, in degrees.
    Custom {
        fajr: f64,
        isha: f64,
    },
}

/// When a prayer after sunset begins.
#[derive(Clone, Copy)]
enum Mark {
    Angle(f64),
    /// Minutes after the one before it.
    After(f64),
}

struct Rules {
    fajr: f64,
    maghrib: Mark,
    isha: Mark,
    /// What the timetable of the authority adds, in minutes, in the order of [`Times::all`].
    extra: [i64; 6],
}

impl Method {
    fn rules(self) -> Rules {
        use Mark::{After, Angle};
        let sunset = After(0.);
        let noon = [0, 0, 1, 0, 0, 0];
        let (fajr, maghrib, isha, extra) = match self {
            Self::MuslimWorldLeague => (18., sunset, Angle(17.), noon),
            Self::NorthAmerica => (15., sunset, Angle(15.), noon),
            Self::Egypt => (19.5, sunset, Angle(17.5), noon),
            Self::UmmAlQura => (18.5, sunset, After(90.), [0; 6]),
            Self::Karachi => (18., sunset, Angle(18.), noon),
            Self::Tehran => (17.7, Angle(4.5), Angle(14.), [0; 6]),
            Self::Jafari => (16., Angle(4.), Angle(14.), [0; 6]),
            Self::Gulf => (19.5, sunset, After(90.), [0; 6]),
            Self::Kuwait => (18., sunset, Angle(17.5), [0; 6]),
            Self::Qatar => (18., sunset, After(90.), [0; 6]),
            Self::Singapore => (20., sunset, Angle(18.), noon),
            Self::France => (12., sunset, Angle(12.), [0; 6]),
            Self::Turkey => (18., sunset, Angle(17.), [0, -7, 5, 4, 7, 0]),
            Self::Russia => (16., sunset, Angle(15.), [0; 6]),
            Self::Moonsighting => (18., sunset, Angle(18.), [0, 0, 5, 0, 3, 0]),
            Self::Dubai => (18.2, sunset, Angle(18.2), [0, -3, 3, 1, 3, 0]),
            Self::Malaysia | Self::Indonesia => (20., sunset, Angle(18.), [0; 6]),
            Self::Tunisia => (18., sunset, Angle(18.), [0; 6]),
            Self::Algeria => (18., sunset, Angle(17.), [0; 6]),
            Self::Morocco => (19., sunset, Angle(17.), [0, 0, 5, 0, 5, 0]),
            Self::Portugal => (18., After(3.), After(77.), [0, 0, 5, 0, 0, 0]),
            Self::Jordan => (18., After(5.), Angle(18.), [0; 6]),
            Self::Custom { fajr, isha } => (fajr, sunset, Angle(isha), [0; 6]),
        };
        Rules {
            fajr,
            maghrib,
            isha,
            extra,
        }
    }
}

/// How long the shadow is when Asr begins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Asr {
    /// Shafi, Maliki and Hanbali.
    #[default]
    Standard,
    Hanafi,
}

/// The part of the night that Fajr and Isha get at most, for where the twilight lasts too long.
/// [`Method::Moonsighting`] has its own rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HighLatitudes {
    /// A seventh beyond 48 degrees, else a half.
    #[default]
    Auto,
    #[allow(dead_code, reason = "nobody has asked for a setting yet")]
    Middle,
    #[allow(dead_code, reason = "nobody has asked for a setting yet")]
    Seventh,
    /// A sixtieth for each degree of the method.
    Angle,
}

/// Which reference the times are the same as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Timetable {
    /// What the authorities print, as the library adhan of Batoul Apps does it: with their extra
    /// minutes, and rounded up in Singapore.
    #[default]
    Official,
    /// Mostly the bare angles, as api.aladhan.com does it, and so the plugin of noctalia. Its sun is
    /// that of PrayTimes.org.
    Aladhan,
}

/// Minutes that the user adds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offsets {
    pub fajr: i32,
    pub sunrise: i32,
    pub dhuhr: i32,
    pub asr: i32,
    pub maghrib: i32,
    pub isha: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub latitude: f64,
    pub longitude: f64,
    pub method: Method,
    pub asr: Asr,
    pub high_latitudes: HighLatitudes,
    pub timetable: Timetable,
    pub offsets: Offsets,
    /// How long before a prayer the activity begins, and how long it stays after.
    pub before: SignedDuration,
    pub after: SignedDuration,
}

impl Settings {
    pub fn new(latitude: f64, longitude: f64) -> Self {
        Self {
            latitude,
            longitude,
            method: Method::default(),
            asr: Asr::default(),
            high_latitudes: HighLatitudes::default(),
            timetable: Timetable::default(),
            offsets: Offsets::default(),
            before: SignedDuration::from_mins(15),
            after: SignedDuration::from_mins(5),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Times {
    pub fajr: Timestamp,
    pub sunrise: Timestamp,
    pub dhuhr: Timestamp,
    pub asr: Timestamp,
    pub maghrib: Timestamp,
    /// Can be after midnight.
    pub isha: Timestamp,
}

impl Times {
    pub fn all(&self) -> [(Prayer, Timestamp); 6] {
        [
            (Prayer::Fajr, self.fajr),
            (Prayer::Sunrise, self.sunrise),
            (Prayer::Dhuhr, self.dhuhr),
            (Prayer::Asr, self.asr),
            (Prayer::Maghrib, self.maghrib),
            (Prayer::Isha, self.isha),
        ]
    }
}

struct Sun {
    declination: f64,
    /// How far the sundial is ahead of the clock, in hours.
    equation: f64,
}

/// `day`: since noon of 1 January 2000, in universal time. The minute between that and the time of
/// the formulas moves the sun by less than can be seen here.
fn sun(day: f64, timetable: Timetable) -> Sun {
    let (mean, longitude, tilt, nutation);
    if timetable == Timetable::Aladhan {
        // The short formulas of the Astronomical Almanac, good to a hundredth of a degree.
        let anomaly = (357.529 + 0.98560028 * day).to_radians();
        mean = 280.459 + 0.98564736 * day;
        longitude = mean + 1.915 * anomaly.sin() + 0.020 * (2. * anomaly).sin();
        tilt = 23.439 - 0.00000036 * day;
        nutation = 0.;
    } else {
        let t = day / 36525.;
        let anomaly = (357.52911 + t * (35999.05029 - t * 0.0001537)).to_radians();
        let node = (125.04 - 1934.136 * t).to_radians();
        let center = (1.914602 - t * (0.004817 + t * 0.000014)) * anomaly.sin()
            + (0.019993 - 0.000101 * t) * (2. * anomaly).sin()
            + 0.000289 * (3. * anomaly).sin();
        let mean_longitude = 280.46646 + t * (36000.76983 + t * 0.0003032);
        longitude = mean_longitude + center - 0.00569 - 0.00478 * node.sin();
        tilt = 23.439291 - 0.013004 * t + 0.00256 * node.cos();
        mean = mean_longitude - 0.0057183;
        nutation = -0.00478 * node.sin() * tilt.to_radians().cos();
    }
    let (longitude, tilt) = (longitude.to_radians(), tilt.to_radians());
    let ascension = (tilt.cos() * longitude.sin()).atan2(longitude.cos());
    let equation = (mean + nutation).to_radians() - ascension;
    Sun {
        declination: (tilt.sin() * longitude.sin()).asin(),
        equation: (equation - TAU * (equation / TAU).round()) * 12. / PI,
    }
}

/// One day at one place. All times are in hours since midnight, UTC, of the date.
struct Day {
    /// That midnight, as `sun` wants it.
    midnight: f64,
    /// In radians.
    latitude: f64,
    /// When it is noon for a clock that follows the mean sun of the place.
    mean_noon: f64,
    timetable: Timetable,
}

impl Day {
    fn next(&self) -> Self {
        Self {
            mean_noon: self.mean_noon + 24.,
            ..*self
        }
    }

    /// Follows the sun to the moment that `find` gives for its place. One reference takes the place
    /// at a fixed hour instead, which makes a minute of difference now and then.
    fn solve(&self, guess: f64, find: impl Fn(&Sun, f64) -> Option<f64>) -> Option<f64> {
        let mut time = self.mean_noon + guess;
        let rounds = match self.timetable {
            Timetable::Official => 12,
            Timetable::Aladhan => 1,
        };
        for _ in 0..rounds {
            let sun = sun(self.midnight + time / 24., self.timetable);
            let before = time;
            time = find(&sun, self.mean_noon - sun.equation)?;
            if (time - before).abs() < 1e-6 {
                return Some(time);
            }
        }
        (self.timetable == Timetable::Aladhan).then_some(time)
    }

    fn noon(&self) -> Option<f64> {
        self.solve(0., |_, noon| Some(noon))
    }

    /// `height` of the sun's middle in degrees; `side` is -1 before noon and 1 after it.
    fn at_height(&self, height: f64, guess: f64, side: f64) -> Option<f64> {
        let height = height.to_radians();
        let time = self.solve(guess, |sun, noon| {
            Some(noon + side * self.hours_from_noon(sun, height)?)
        });
        if time.is_some() || self.timetable == Timetable::Aladhan {
            return time;
        }
        // Where the sun only just gets so low, it can be missed on the way: halve the half day.
        let above = |time: f64| {
            let sun = sun(self.midnight + time / 24., self.timetable);
            let angle = (time - self.mean_noon + sun.equation) * PI / 12.;
            let across = self.latitude.cos() * sun.declination.cos() * angle.cos();
            self.latitude.sin() * sun.declination.sin() + across > height.sin()
        };
        let mut high = self.noon()?;
        let mut low = high + side * 12.;
        if !above(high) || above(low) {
            return None;
        }
        for _ in 0..40 {
            let middle = (high + low) / 2.;
            *(if above(middle) { &mut high } else { &mut low }) = middle;
        }
        Some(high)
    }

    fn hours_from_noon(&self, sun: &Sun, height: f64) -> Option<f64> {
        let across = self.latitude.cos() * sun.declination.cos();
        let angle = (height.sin() - self.latitude.sin() * sun.declination.sin()) / across;
        (-1. ..=1.)
            .contains(&angle)
            .then(|| angle.acos() * 12. / PI)
    }

    fn asr(&self, asr: Asr) -> Option<f64> {
        let shadow = match asr {
            Asr::Standard => 1.,
            Asr::Hanafi => 2.,
        };
        // To the shadow at noon, or what one reference takes for it.
        let noon = match self.timetable {
            Timetable::Official => self.noon()?,
            Timetable::Aladhan => self.mean_noon + 1.,
        };
        let declination = sun(self.midnight + noon / 24., self.timetable).declination;
        let length = shadow + (self.latitude - declination).abs().tan();
        let height = (1. / length).atan().to_degrees();
        // The whole sun has to be above the horizon.
        (height > 16. / 60.).then(|| self.at_height(height, 1., 1.))?
    }
}

/// How long a twilight is, and what it is if it is longer or hardly there.
fn limit(length: Option<f64>, most: f64) -> f64 {
    let length = length.filter(|length| *length >= SHORTEST.as_secs_f64() / 3600.);
    length.map_or(most, |length| length.min(most))
}

/// The minutes of twilight of moonsighting.com: of four days of the year, and between them.
fn season(date: Date, latitude: f64, slopes: [f64; 4]) -> f64 {
    let (year, offset) = (
        i32::from(date.days_in_year()),
        i32::from(date.day_of_year()),
    );
    let since_solstice = if latitude >= 0. {
        offset + 10
    } else {
        offset - year + 193
    };
    let day = f64::from(since_solstice.rem_euclid(year));
    let [a, b, c, d] = slopes.map(|slope| 75. + slope / 55. * latitude.abs());
    let steps = [
        (0., a),
        (91., b),
        (137., c),
        (183., d),
        (229., c),
        (275., b),
        (366., a),
    ];
    let next = steps.iter().position(|(from, _)| day < *from).unwrap_or(6);
    let ((from, low), (to, high)) = (steps[next - 1], steps[next]);
    low + (high - low) * (day - from) / (to - from)
}

/// The times of a day, or nothing if the place is not on earth.
pub fn times(date: Date, settings: &Settings, zone: &TimeZone) -> Option<Times> {
    let on_earth = settings.latitude.abs() <= 90. && settings.longitude.abs() <= 180.;
    if !on_earth {
        return None;
    }
    // Where the sun does not rise or set, the nearest latitude where it does counts.
    let mut latitudes = (0..=180).map(|step| {
        let distance = settings.latitude.abs() - f64::from(step) * 0.5;
        distance.max(0.).copysign(settings.latitude)
    });
    latitudes.find_map(|latitude| times_at(date, latitude, settings, zone))
}

fn times_at(date: Date, latitude: f64, settings: &Settings, zone: &TimeZone) -> Option<Times> {
    let official = settings.timetable == Timetable::Official;
    let midnight = date.to_zoned(TimeZone::UTC).ok()?.timestamp();
    let noon = date.at(12, 0, 0, 0).to_zoned(zone.clone()).ok()?;
    let noon = noon.timestamp().duration_since(midnight).as_secs_f64() / 3600.;
    // Near the date line the sun's noon is that of another day in UTC.
    let mean_noon = 12. - settings.longitude / 15.;
    let day = Day {
        // From noon of 1 January 2000.
        midnight: (midnight.as_second() - 946_728_000) as f64 / 86400.,
        latitude: latitude.to_radians(),
        mean_noon: mean_noon + 24. * ((noon - mean_noon) / 24.).round(),
        timetable: settings.timetable,
    };
    let rules = settings.method.rules();

    let horizon = if official { -50. / 60. } else { -0.833 };
    let sunrise = day.at_height(horizon, -6., -1.)?;
    let sunset = day.at_height(horizon, 6., 1.)?;
    let dhuhr = day.noon()?;
    let asr = day.asr(settings.asr)?;
    let next_sunrise = if official {
        day.next().at_height(horizon, -6., -1.)?
    } else {
        sunrise + 24.
    };
    let night = next_sunrise - sunset;
    let portion = |angle: f64| {
        night
            * match settings.high_latitudes {
                HighLatitudes::Auto if latitude.abs() > 48. => 1. / 7.,
                HighLatitudes::Auto | HighLatitudes::Middle => 0.5,
                HighLatitudes::Seventh => 1. / 7.,
                HighLatitudes::Angle => angle / 60.,
            }
    };
    let twilight = day.at_height(-rules.fajr, -7., -1.);
    let twilight = twilight.map(|time| sunrise - time);
    let after_sunset = |angle: f64| day.at_height(-angle, 6., 1.).map(|time| time - sunset);

    let mut maghrib = sunset;
    let (before_sunrise, isha);
    if settings.method == Method::Moonsighting {
        let mut dawn = season(date, latitude, [28.65, 19.44, 32.74, 48.1]) / 60.;
        let mut dusk = season(date, latitude, [25.6, 2.05, -9.21, 6.14]) / 60.;
        if !official {
            (dawn, dusk) = ((dawn * 60.).round() / 60., (dusk * 60.).round() / 60.);
        } else if latitude.abs() >= 55. {
            (dawn, dusk) = (limit(Some(night / 7.), dawn), limit(Some(night / 7.), dusk));
        } else {
            (dawn, dusk) = (limit(twilight, dawn), limit(after_sunset(18.), dusk));
        }
        (before_sunrise, isha) = (dawn, sunset + dusk);
    } else {
        before_sunrise = limit(twilight, portion(rules.fajr));
        maghrib += match rules.maghrib {
            Mark::After(minutes) => minutes / 60.,
            Mark::Angle(angle) => {
                let time = after_sunset(angle);
                match official {
                    true => time.unwrap_or(f64::INFINITY),
                    false => time.unwrap_or(f64::INFINITY).min(portion(angle)),
                }
            }
        };
        isha = match rules.isha {
            Mark::After(minutes) => {
                let longer = settings.method == Method::UmmAlQura
                    && hijri(date).is_some_and(|hijri| hijri.month == 9);
                maghrib + (minutes + if longer { 30. } else { 0. }) / 60.
            }
            Mark::Angle(angle) => sunset + limit(after_sunset(angle), portion(angle)),
        };
        // So short a night has no room for a twilight of its own.
        if matches!(rules.maghrib, Mark::Angle(_)) && maghrib >= isha {
            maghrib = sunset;
        }
    }

    let own = settings.offsets;
    let own = [
        own.fajr,
        own.sunrise,
        own.dhuhr,
        own.asr,
        own.maghrib,
        own.isha,
    ];
    let hours = [sunrise - before_sunrise, sunrise, dhuhr, asr, maghrib, isha];
    // Of the minutes of the timetables the other reference has only these.
    let extra = match settings.method {
        _ if official => rules.extra,
        Method::Turkey | Method::Portugal | Method::Morocco => rules.extra,
        Method::Dubai => [0, 0, 3, 0, 3, 0],
        _ => [0; 6],
    };
    let mut all = [midnight; 6];
    for (i, time) in all.iter_mut().enumerate() {
        let seconds = (hours[i] * 3600.).floor() as i64;
        let minutes = if official && settings.method == Method::Singapore {
            (seconds + 59).div_euclid(60)
        } else {
            (seconds + 30).div_euclid(60)
        };
        *time = midnight + SignedDuration::from_mins(minutes + extra[i]);
    }
    // Else the day is too short for the prayers: another latitude has to do.
    let apart = |pair: &[Timestamp]| pair[1].duration_since(pair[0]) >= SHORTEST;
    if !all.windows(2).all(apart) {
        return None;
    }
    for (time, minutes) in all.iter_mut().zip(own) {
        *time += SignedDuration::from_mins(minutes.into());
    }
    let [fajr, sunrise, dhuhr, asr, maghrib, isha] = all;
    Some(Times {
        fajr,
        sunrise,
        dhuhr,
        asr,
        maghrib,
        isha,
    })
}

type Begin = (Prayer, Timestamp);

/// From yesterday until tomorrow, in order: Isha of yesterday can be after midnight.
fn three_days(now: Timestamp, settings: &Settings, zone: &TimeZone) -> Vec<Begin> {
    let today = zone.to_datetime(now).date();
    let days = [today.yesterday().ok(), Some(today), today.tomorrow().ok()];
    let mut all: Vec<Begin> = days
        .into_iter()
        .flatten()
        .filter_map(|date| times(date, settings, zone))
        .flat_map(|times| times.all())
        .collect();
    all.sort_by_key(|(_, at)| *at);
    all
}

/// The prayer that began last and the one that begins next.
fn around(now: Timestamp, settings: &Settings, zone: &TimeZone) -> (Option<Begin>, Option<Begin>) {
    let mut all = three_days(now, settings, zone);
    all.retain(|(prayer, _)| *prayer != Prayer::Sunrise);
    let begun = all.partition_point(|(_, at)| *at <= now);
    let last = begun.checked_sub(1).map(|i| all[i]);
    (last, all.get(begun).copied())
}

/// The prayer that begins next, and when.
#[cfg(test)]
pub fn next(now: Timestamp, settings: &Settings, zone: &TimeZone) -> Option<Begin> {
    around(now, settings, zone).1
}

/// The prayer whose time it is, and since when. None between sunrise and noon.
#[cfg(test)]
pub fn current(now: Timestamp, settings: &Settings, zone: &TimeZone) -> Option<Begin> {
    let all = three_days(now, settings, zone);
    let last = all.into_iter().rfind(|(_, at)| *at <= now);
    last.filter(|(prayer, _)| *prayer != Prayer::Sunrise)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Activity {
    pub prayer: Prayer,
    pub at: Timestamp,
    /// It has begun: nothing is left to count.
    pub begun: bool,
    /// Seconds until it begins.
    pub left: f64,
    /// Of the time before it, from 0 to 1.
    pub progress: f64,
}

/// What is shown beside the notch: the countdown to a prayer, then for a while that it has begun.
pub fn activity(now: Timestamp, settings: &Settings, zone: &TimeZone) -> Option<Activity> {
    let (last, next) = around(now, settings, zone);
    if let Some((prayer, at)) = last
        && now < at + settings.after
    {
        return Some(Activity {
            prayer,
            at,
            begun: true,
            left: 0.,
            progress: 1.,
        });
    }
    let (prayer, at) = next?;
    let left = at.duration_since(now);
    (left <= settings.before).then(|| {
        let (left, length) = (left.as_secs_f64(), settings.before.as_secs_f64());
        Activity {
            prayer,
            at,
            begun: false,
            left,
            progress: ((length - left) / length).clamp(0., 1.),
        }
    })
}

/// The prayer that has just begun, when the time went from `before` to `now`.
pub fn news(
    before: Timestamp,
    now: Timestamp,
    settings: &Settings,
    zone: &TimeZone,
) -> Option<Begin> {
    let (last, _) = around(now, settings, zone);
    last.filter(|(_, at)| *at > before && now.duration_since(*at) <= LATE)
}

/// When to look again. Sleep by the clock on the wall, and look also after the computer wakes up
/// and when the time zone changes.
pub fn next_change(now: Timestamp, settings: &Settings, zone: &TimeZone) -> Option<Timestamp> {
    let (last, next) = around(now, settings, zone);
    let end = last.map(|(_, at)| at + settings.after);
    let end = end.filter(|end| *end > now);
    let next = next.map(|(_, at)| {
        let begin = at - settings.before;
        match begin > now {
            true => begin,
            false if end.is_some() => at,
            false => tick(now, at),
        }
    });
    let today = zone.to_datetime(now).date();
    let midnight = today.tomorrow().ok();
    let midnight = midnight.and_then(|date| date.to_zoned(zone.clone()).ok());
    let midnight = midnight.map(|midnight| midnight.timestamp());
    [end, next, midnight].into_iter().flatten().min()
}

/// As in the calendar: the steps get smaller towards the end, and are whole numbers before it.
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
    now + SignedDuration::from_nanos(wait as i64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hijri {
    pub year: i16,
    /// From 1; Ramadan is 9.
    pub month: i8,
    pub day: i8,
}

/// The months with 30 days of each year from 1437 to 1500, the first month in the lowest bit: the
/// calendar of Umm al-Qura, from ICU 78 (islamic-umalqura).
const LONG_MONTHS: [u16; 64] = [
    0x94d, 0x49d, 0x95d, 0x2ba, 0x5b5, 0x5aa, 0xd55, 0xa9a, 0x92e, 0x26e, 0x55d, 0xada, 0x6d4,
    0x6a5, 0xb27, 0xa4d, 0x4ad, 0x56d, 0xb5a, 0x754, 0xf49, 0xe92, 0xd26, 0xa56, 0x356, 0x6b5,
    0xbaa, 0xb92, 0xb25, 0x68b, 0xa9b, 0x55a, 0xada, 0x5b4, 0xda9, 0xb52, 0xa9a, 0x536, 0x276,
    0x575, 0xaf2, 0x6d4, 0x6a9, 0x555, 0x2ad, 0x4bd, 0x9ba, 0x574, 0xb69, 0xb52, 0xa95, 0x52d,
    0xa5d, 0x4da, 0xad9, 0x6b2, 0xe95, 0xe2a, 0xc96, 0x92e, 0xaad, 0x56a, 0xd65, 0xd4a,
];
const FIRST_YEAR: Date = jiff::civil::date(2015, 10, 14);

/// From October 2015 until November 2077. The day begins at midnight here, not at sunset.
pub fn hijri(date: Date) -> Option<Hijri> {
    let mut left = date.duration_since(FIRST_YEAR).as_hours() / 24;
    if left < 0 {
        return None;
    }
    for (year, long) in (1437..).zip(LONG_MONTHS) {
        for month in 0..12 {
            let length = 29 + i64::from(long >> month & 1);
            if left < length {
                return Some(Hijri {
                    year,
                    month: month + 1,
                    day: left as i8 + 1,
                });
            }
            left -= length;
        }
    }
    None
}

/// What the user has set in noctalia's plugin ycf/mawaqit, if it is on. The plugin knows only the
/// name of the city; where it is comes from noctalia's weather, if that is set to the same one.
pub fn from_noctalia() -> Option<Settings> {
    let folder = |variable: &str, usual: &str| {
        let set = std::env::var_os(variable).map(PathBuf::from);
        let set = set.filter(|path| path.is_absolute());
        set.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(usual)))
    };
    let state = folder("XDG_STATE_HOME", ".local/state")?;
    let cache = folder("XDG_CACHE_HOME", ".cache")?;
    let settings = std::fs::read_to_string(state.join("noctalia/settings.toml")).ok()?;
    let place = std::fs::read_to_string(cache.join("noctalia/location.json")).ok()?;
    read_noctalia(&settings, &place)
}

fn read_noctalia(settings: &str, place: &str) -> Option<Settings> {
    const PLUGIN: &str = "ycf/mawaqit";
    let document: toml_edit::DocumentMut = settings.parse().ok()?;
    let enabled = document.get("plugins")?.get("enabled")?.as_array()?;
    if !enabled.iter().any(|name| name.as_str() == Some(PLUGIN)) {
        return None;
    }
    let plugin = document.get("plugin_settings")?.get(PLUGIN)?;
    let text = |key: &str| plugin.get(key).and_then(|value| value.as_str());
    let angle = |key: &str| text(key)?.parse().ok().filter(|a| *a > 0. && *a < 90.);

    let place: serde_json::Value = serde_json::from_str(place).ok()?;
    let city = text("city")?.trim().to_lowercase();
    let same = ["name", "address"].iter().any(|key| {
        let name = place[key].as_str().unwrap_or_default().to_lowercase();
        name.split(',').any(|part| part.trim() == city)
    });
    if !same {
        return None;
    }
    let degrees = |key: &str| {
        let value = &place[key];
        value.as_f64().or_else(|| value.as_str()?.parse().ok())
    };

    let method = match text("method").unwrap_or("3") {
        "0" => Method::Jafari,
        "1" => Method::Karachi,
        "2" => Method::NorthAmerica,
        "3" => Method::MuslimWorldLeague,
        "4" => Method::UmmAlQura,
        "5" => Method::Egypt,
        "7" => Method::Tehran,
        "8" => Method::Gulf,
        "9" => Method::Kuwait,
        "10" => Method::Qatar,
        "11" => Method::Singapore,
        "12" => Method::France,
        "13" => Method::Turkey,
        "14" => Method::Russia,
        "15" => Method::Moonsighting,
        "16" => Method::Dubai,
        "17" => Method::Malaysia,
        "18" => Method::Tunisia,
        "19" => Method::Algeria,
        "20" => Method::Indonesia,
        "21" => Method::Morocco,
        "22" => Method::Portugal,
        "23" => Method::Jordan,
        "99" => Method::Custom {
            fajr: angle("fajrAngle")?,
            isha: angle("ishaAngle")?,
        },
        _ => return None,
    };
    let tuned = plugin.get("tune").and_then(|value| value.as_bool()) == Some(true);
    let minutes = |key: &str| {
        let minutes = plugin.get(key).and_then(|value| value.as_integer());
        minutes.filter(|_| tuned).unwrap_or(0).clamp(-60, 60) as i32
    };
    Some(Settings {
        method,
        asr: match text("school") {
            Some("1") => Asr::Hanafi,
            _ => Asr::Standard,
        },
        // What the service does if it is not asked for another.
        high_latitudes: HighLatitudes::Angle,
        timetable: Timetable::Aladhan,
        offsets: Offsets {
            fajr: minutes("tuneFajr"),
            sunrise: 0,
            dhuhr: minutes("tuneDhuhr"),
            asr: minutes("tuneAsr"),
            maghrib: minutes("tuneMaghrib"),
            isha: minutes("tuneIsha"),
        },
        ..Settings::new(degrees("latitude")?, degrees("longitude")?)
    })
}

/// As the user wants it, if the place is known.
pub fn chosen(c: &Config) -> Option<Settings> {
    use PrayerMethod as P;
    if !c.enable_prayer_times {
        return None;
    }
    let own = weather::place(&c.prayer_place).map(|p| Settings::new(p.latitude, p.longitude));
    let mut settings = own.or_else(from_noctalia).or_else(|| {
        weather::place(&c.weather_place).map(|p| Settings::new(p.latitude, p.longitude))
    })?;
    settings.method = match c.prayer_method {
        P::Auto => settings.method,
        P::MuslimWorldLeague => Method::MuslimWorldLeague,
        P::NorthAmerica => Method::NorthAmerica,
        P::Egypt => Method::Egypt,
        P::UmmAlQura => Method::UmmAlQura,
        P::Karachi => Method::Karachi,
        P::Tehran => Method::Tehran,
        P::Jafari => Method::Jafari,
        P::Gulf => Method::Gulf,
        P::Kuwait => Method::Kuwait,
        P::Qatar => Method::Qatar,
        P::Singapore => Method::Singapore,
        P::France => Method::France,
        P::Turkey => Method::Turkey,
        P::Russia => Method::Russia,
        P::Moonsighting => Method::Moonsighting,
        P::Dubai => Method::Dubai,
        P::Malaysia => Method::Malaysia,
        P::Tunisia => Method::Tunisia,
        P::Algeria => Method::Algeria,
        P::Indonesia => Method::Indonesia,
        P::Morocco => Method::Morocco,
        P::Portugal => Method::Portugal,
        P::Jordan => Method::Jordan,
    };
    if c.prayer_asr == AsrShadow::Hanafi {
        settings.asr = Asr::Hanafi;
    }
    settings.before = SignedDuration::from_secs_f64(c.time_before_prayer * 60.);
    Some(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Table {
        latitude: f64,
        longitude: f64,
        zone: &'static str,
        method: Method,
        asr: Asr,
        /// The minutes that a time may differ.
        off: i64,
        /// Fajr, sunrise, Dhuhr, Asr, Maghrib and Isha.
        days: &'static [&'static str],
    }

    /// Printed timetables of the authorities, from the tests of github.com/batoulapps/adhan-js
    /// (Shared/Times at aa94a4b; MIT License, Copyright Batoul Apps), with the tolerance there: some
    /// authorities add minutes that no formula tells. Of the long ones the first day of each month.
    const TABLES: &[Table] = &[
        Table {
            latitude: 39.939382,
            longitude: 32.819713,
            zone: "Europe/Istanbul",
            method: Method::Turkey,
            asr: Asr::Standard,
            off: 2,
            days: &[
                "2019-01-01 06:33 08:03 12:57 15:20 17:40 19:05",
                "2019-01-15 06:33 08:02 13:03 15:32 17:54 19:17",
                "2019-02-01 06:25 07:51 13:07 15:49 18:14 19:34",
                "2019-02-15 06:11 07:35 13:08 16:02 18:30 19:49",
                "2019-03-01 05:53 07:16 13:06 16:14 18:46 20:04",
                "2019-03-15 05:31 06:54 13:03 16:23 19:01 20:19",
                "2019-04-01 05:01 06:27 12:58 16:31 19:19 20:39",
                "2019-04-15 04:35 06:05 12:54 16:35 19:33 20:56",
                "2019-05-01 04:07 05:43 12:51 16:40 19:49 21:18",
                "2019-05-15 03:44 05:27 12:50 16:43 20:03 21:39",
                "2019-06-01 03:24 05:15 12:51 16:48 20:17 22:00",
                "2019-06-15 03:17 05:12 12:54 16:51 20:26 22:12",
            ],
        },
        Table {
            latitude: 25.283897,
            longitude: 51.52877,
            zone: "Asia/Riyadh",
            method: Method::Qatar,
            asr: Asr::Standard,
            off: 0,
            days: &[
                "2016-01-01 04:58 06:19 11:37 14:35 16:55 18:25",
                "2016-02-01 04:59 06:17 11:47 14:56 17:18 18:48",
                "2016-03-01 04:41 05:57 11:46 15:07 17:36 19:06",
                "2016-04-01 04:08 05:25 11:38 15:06 17:51 19:21",
                "2016-05-01 03:36 04:58 11:31 15:00 18:05 19:35",
                "2016-06-01 03:15 04:43 11:32 14:56 18:20 19:50",
                "2016-07-01 03:18 04:47 11:38 15:01 18:28 19:58",
                "2016-08-01 03:37 05:01 11:40 15:08 18:19 19:49",
                "2016-09-01 03:56 05:15 11:34 15:03 17:53 19:23",
                "2016-10-01 04:10 05:26 11:23 14:47 17:20 18:50",
                "2016-11-01 04:24 05:42 11:17 14:29 16:53 18:23",
                "2016-12-01 04:42 06:03 11:23 14:23 16:43 18:13",
            ],
        },
        Table {
            latitude: 25.07725,
            longitude: 55.30927,
            zone: "Asia/Dubai",
            method: Method::Dubai,
            asr: Asr::Standard,
            off: 1,
            days: &[
                "2026-01-01 05:42 07:00 12:25 15:22 17:44 19:03",
                "2026-02-01 05:42 06:58 12:35 15:42 18:07 19:23",
                "2026-04-01 04:52 06:07 12:26 15:52 18:39 19:53",
                "2026-07-01 04:02 05:29 12:26 15:46 19:16 20:43",
                "2026-11-01 05:08 06:23 12:05 15:15 17:42 18:57",
            ],
        },
        Table {
            latitude: 29.370865,
            longitude: 47.979139,
            zone: "Asia/Kuwait",
            method: Method::Kuwait,
            asr: Asr::Standard,
            off: 2,
            days: &[
                "2016-01-01 05:18 06:42 11:51 14:42 17:01 18:23",
                "2016-02-01 05:16 06:38 12:02 15:05 17:26 18:45",
                "2016-03-01 04:56 06:15 12:01 15:19 17:47 19:04",
                "2016-04-01 04:18 05:38 11:52 15:23 18:06 19:24",
                "2016-05-01 03:41 05:07 11:45 15:21 18:24 19:47",
                "2016-06-01 03:15 04:49 11:46 15:20 18:43 20:13",
                "2016-07-01 03:16 04:52 11:52 15:26 18:52 20:23",
                "2016-08-01 03:39 05:08 11:54 15:30 18:40 20:06",
                "2016-09-01 04:03 05:25 11:48 15:22 18:11 19:30",
                "2016-10-01 04:22 05:41 11:38 15:02 17:34 18:51",
                "2016-11-01 04:40 06:01 11:32 14:39 17:02 18:20",
                "2016-12-01 05:01 06:24 11:37 14:30 16:49 18:11",
            ],
        },
        Table {
            latitude: 51.507194,
            longitude: -0.116711,
            zone: "Europe/London",
            method: Method::Moonsighting,
            asr: Asr::Hanafi,
            off: 0,
            days: &[
                "2016-01-01 06:25 08:06 12:09 14:15 16:05 17:38",
                "2016-02-01 06:02 07:40 12:19 15:00 16:52 18:18",
                "2016-03-01 05:10 06:45 12:18 15:49 17:44 19:03",
                "2016-04-01 04:59 06:35 13:09 17:32 19:37 20:49",
                "2016-05-01 03:47 05:32 13:03 18:05 20:27 21:32",
                "2016-06-01 02:55 04:49 13:03 18:31 21:12 22:23",
                "2016-07-01 02:51 04:48 13:09 18:40 21:24 22:38",
                "2016-08-01 03:37 05:25 13:12 18:23 20:51 21:56",
                "2016-09-01 04:35 06:14 13:05 17:39 19:49 20:58",
                "2016-10-01 05:28 07:02 12:55 16:42 18:40 19:57",
                "2016-11-01 05:18 06:55 11:49 14:43 16:36 18:00",
                "2016-12-01 06:04 07:44 11:55 14:08 15:58 17:29",
            ],
        },
        Table {
            latitude: 21.427009,
            longitude: 39.828685,
            zone: "Asia/Riyadh",
            method: Method::UmmAlQura,
            asr: Asr::Standard,
            off: 0,
            days: &[
                "2016-01-05 05:38 07:00 12:26 15:31 17:52 19:22",
                "2016-02-04 05:39 06:57 12:35 15:48 18:12 19:42",
                "2016-03-05 05:22 06:38 12:32 15:55 18:27 19:57",
                "2016-04-03 04:55 06:12 12:24 15:49 18:36 20:06",
                "2016-05-02 04:28 05:49 12:18 15:39 18:47 20:17",
                "2016-06-04 04:11 05:38 12:19 15:36 19:01 20:31",
                "2016-07-08 04:18 05:45 12:26 15:43 19:07 20:37",
                "2016-08-02 04:31 05:54 12:27 15:46 18:59 20:29",
                "2016-09-04 04:47 06:05 12:20 15:45 18:34 20:04",
                "2016-10-06 04:57 06:13 12:09 15:31 18:04 19:34",
                "2016-11-05 05:08 06:26 12:04 15:18 17:42 19:12",
                "2016-12-04 05:23 06:44 12:11 15:17 17:38 19:08",
            ],
        },
        Table {
            latitude: 1.370844612058886,
            longitude: 103.80145644060552,
            zone: "Asia/Singapore",
            method: Method::Singapore,
            asr: Asr::Standard,
            off: 2,
            days: &[
                "2020-01-01 05:44 07:07 13:10 16:34 19:10 20:25",
                "2020-02-01 05:57 07:17 13:20 16:41 19:21 20:33",
                "2020-03-01 05:57 07:15 13:18 16:30 19:20 20:29",
                "2020-04-01 05:48 07:05 13:10 16:16 19:13 20:22",
                "2020-05-01 05:38 06:57 13:03 16:23 19:08 20:19",
                "2020-06-01 05:34 06:58 13:04 16:29 19:09 20:24",
                "2020-07-01 05:40 07:04 13:10 16:35 19:15 20:30",
                "2020-08-01 05:46 07:06 13:13 16:34 19:17 20:29",
                "2020-09-01 05:43 07:01 13:06 16:16 19:09 20:18",
                "2020-10-01 05:35 06:51 12:56 16:03 18:58 20:06",
                "2020-11-01 05:27 06:47 12:50 16:10 18:51 20:02",
                "2020-12-01 05:30 06:53 12:56 16:19 18:56 20:10",
            ],
        },
        Table {
            latitude: 35.715298,
            longitude: 51.404343,
            zone: "Asia/Tehran",
            method: Method::Tehran,
            asr: Asr::Standard,
            off: 1,
            days: &[
                "2018-01-01 05:44 07:14 12:08 14:44 17:22 18:12",
                "2018-02-01 05:39 07:05 12:18 15:10 17:51 18:39",
                "2018-03-01 05:11 06:35 12:17 15:30 18:17 19:04",
                "2018-04-01 05:26 06:51 13:08 16:42 19:44 20:32",
                "2018-05-01 04:40 06:13 13:02 16:46 20:10 21:02",
                "2018-06-01 04:06 05:50 13:02 16:51 20:36 21:34",
                "2018-07-01 04:06 05:52 13:08 16:57 20:45 21:45",
                "2018-08-01 04:35 06:12 13:11 16:58 20:29 21:23",
                "2018-09-01 05:09 06:36 13:04 16:43 19:51 20:40",
                "2018-10-01 04:36 05:59 11:54 15:16 18:07 18:54",
                "2018-11-01 05:01 06:26 11:48 14:46 17:28 18:16",
                "2018-12-01 05:27 06:55 11:53 14:32 17:11 18:01",
            ],
        },
    ];

    /// Answers of api.aladhan.com of January 2027. Asr is left out: the service takes the shadow
    /// from the sun of the moment of the request, so that its Asr changes by a minute or two.
    const ALADHAN: &[(Method, f64, f64, &str, &str)] = &[
        (
            Method::UmmAlQura,
            21.3890824,
            39.8579118,
            "Asia/Riyadh",
            "2026-03-19 05:10 06:26 12:28 18:31 20:31",
        ),
        (
            Method::UmmAlQura,
            21.3890824,
            39.8579118,
            "Asia/Riyadh",
            "2026-03-20 05:09 06:25 12:28 18:32 20:02",
        ),
        (
            Method::MuslimWorldLeague,
            51.5194682,
            -0.1360365,
            "Europe/London",
            "2026-06-21 02:31 04:43 13:02 21:22 23:27",
        ),
        (
            Method::Moonsighting,
            51.5194682,
            -0.1360365,
            "Europe/London",
            "2026-04-11 04:35 06:14 13:02 19:50 21:02",
        ),
        (
            Method::Karachi,
            24.8614622,
            67.0099388,
            "Asia/Karachi",
            "2026-10-06 05:10 06:26 12:20 18:14 19:30",
        ),
        (
            Method::Tehran,
            35.6891975,
            51.3889736,
            "Asia/Tehran",
            "2026-04-11 04:10 05:37 12:06 18:53 19:42",
        ),
        (
            Method::Portugal,
            38.7222524,
            -9.1393366,
            "Europe/Lisbon",
            "2026-01-16 06:19 07:53 12:51 17:43 19:00",
        ),
        (
            Method::Turkey,
            39.9333635,
            32.8597419,
            "Europe/Istanbul",
            "2026-09-16 04:58 06:23 12:48 19:03 20:22",
        ),
        (
            Method::NorthAmerica,
            39.7042123,
            -86.3994387,
            "America/Indiana/Indianapolis",
            "2026-12-21 06:42 08:03 12:44 17:25 18:45",
        ),
        (
            Method::Indonesia,
            -6.2087634,
            106.845599,
            "Asia/Jakarta",
            "2026-02-11 04:37 05:57 12:07 18:16 19:28",
        ),
        (
            Method::Dubai,
            25.0762677,
            55.087404,
            "Asia/Dubai",
            "2026-05-11 04:13 05:37 12:19 18:58 20:20",
        ),
        (
            Method::Morocco,
            33.9715904,
            -6.8498129,
            "Africa/Casablanca",
            "2026-07-11 04:36 06:25 13:38 20:46 22:16",
        ),
        (
            Method::Jafari,
            34.6415764,
            50.8746035,
            "Asia/Tehran",
            "2026-07-11 03:32 05:02 12:12 19:39 20:39",
        ),
        (
            Method::MuslimWorldLeague,
            59.9138688,
            10.7522454,
            "Europe/Oslo",
            "2026-06-21 02:21 03:54 13:19 22:44 00:12",
        ),
        (
            Method::Russia,
            54.734791,
            55.9578555,
            "Asia/Yekaterinburg",
            "2026-06-21 02:52 04:39 13:18 21:57 23:38",
        ),
    ];

    fn zone(name: &str) -> TimeZone {
        TimeZone::get(name).unwrap()
    }

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn day(text: &str) -> Date {
        text.parse().unwrap()
    }

    fn clock(times: &Times, zone: &TimeZone) -> [String; 6] {
        let clock = |(_, at)| zone.to_datetime(at).strftime("%H:%M").to_string();
        times.all().map(clock)
    }

    fn minutes(clock: &str) -> i64 {
        let (hours, minutes) = clock.split_once(':').unwrap();
        hours.parse::<i64>().unwrap() * 60 + minutes.parse::<i64>().unwrap()
    }

    fn mecca() -> (Settings, TimeZone) {
        let mut settings = Settings::new(21.427009, 39.828685);
        settings.method = Method::UmmAlQura;
        (settings, zone("Asia/Riyadh"))
    }

    #[test]
    fn same_as_the_timetables_of_the_authorities() {
        for table in TABLES {
            let settings = Settings {
                method: table.method,
                asr: table.asr,
                high_latitudes: HighLatitudes::Middle,
                ..Settings::new(table.latitude, table.longitude)
            };
            let zone = zone(table.zone);
            for line in table.days {
                let (date, want) = line.split_once(' ').unwrap();
                let got = clock(&times(day(date), &settings, &zone).unwrap(), &zone);
                for (got, want) in got.iter().zip(want.split(' ')) {
                    let off = (minutes(got) - minutes(want)).abs();
                    assert!(
                        off <= table.off,
                        "{:?} {line}: {got}, not {want}",
                        table.method
                    );
                }
            }
        }
    }

    #[test]
    fn same_as_aladhan() {
        for (method, latitude, longitude, name, line) in ALADHAN {
            let settings = Settings {
                method: *method,
                high_latitudes: HighLatitudes::Angle,
                timetable: Timetable::Aladhan,
                ..Settings::new(*latitude, *longitude)
            };
            let zone = zone(name);
            let (date, want) = line.split_once(' ').unwrap();
            let [fajr, sunrise, dhuhr, _, maghrib, isha] =
                clock(&times(day(date), &settings, &zone).unwrap(), &zone);
            let got = [fajr, sunrise, dhuhr, maghrib, isha].join(" ");
            assert_eq!(got, want, "{method:?} {date}");
        }
    }

    #[test]
    fn isha_is_later_in_ramadan_with_umm_al_qura() {
        let settings = Settings {
            method: Method::UmmAlQura,
            ..Settings::new(21.427009, 39.828685)
        };
        let after = |date| {
            let times = times(day(date), &settings, &zone("Asia/Riyadh")).unwrap();
            times.isha.duration_since(times.maghrib).as_mins()
        };
        assert_eq!((after("2026-02-17"), after("2026-02-18")), (90, 120));
        assert_eq!((after("2026-03-19"), after("2026-03-20")), (120, 90));
    }

    #[test]
    fn hijri_dates() {
        let hijri = |date| hijri(day(date)).map(|h| (h.year, h.month, h.day));
        assert_eq!(hijri("2015-10-14"), Some((1437, 1, 1)));
        assert_eq!(hijri("2026-02-18"), Some((1447, 9, 1)));
        assert_eq!(hijri("2026-03-20"), Some((1447, 10, 1)));
        assert_eq!(hijri("2027-01-01"), Some((1448, 7, 23)));
        assert_eq!(hijri("2077-11-16"), Some((1500, 12, 30)));
        assert_eq!(hijri("2015-10-13"), None);
        assert_eq!(hijri("2077-11-17"), None);
    }

    #[test]
    fn hanafi_asr_is_later_and_offsets_are_added() {
        let (mut settings, zone) = mecca();
        let usual = times(day("2027-01-01"), &settings, &zone).unwrap();
        settings.asr = Asr::Hanafi;
        settings.offsets.fajr = -3;
        settings.offsets.isha = 2;
        let own = times(day("2027-01-01"), &settings, &zone).unwrap();
        assert!(own.asr > usual.asr + SignedDuration::from_mins(30));
        assert_eq!(own.fajr, usual.fajr - SignedDuration::from_mins(3));
        assert_eq!(own.isha, usual.isha + SignedDuration::from_mins(2));
        assert_eq!(own.maghrib, usual.maghrib);
    }

    #[test]
    fn everywhere_on_earth_the_prayers_are_in_order() {
        for latitude in (-90..=90).step_by(5) {
            for longitude in (-180..=180).step_by(60) {
                for timetable in [Timetable::Official, Timetable::Aladhan] {
                    for date in ["2027-03-20", "2027-06-21", "2027-12-21"] {
                        let mut settings = Settings::new(latitude.into(), longitude.into());
                        settings.timetable = timetable;
                        let times = times(day(date), &settings, &TimeZone::UTC).unwrap();
                        assert!(times.all().is_sorted_by(|a, b| a.1 < b.1), "{settings:?}");
                    }
                }
            }
        }
        for (latitude, longitude) in [(91., 0.), (0., 181.), (f64::NAN, 0.)] {
            let settings = Settings::new(latitude, longitude);
            assert_eq!(times(day("2027-01-01"), &settings, &TimeZone::UTC), None);
            let now = time("2027-01-01T00:00:00Z");
            assert_eq!(activity(now, &settings, &TimeZone::UTC), None);
        }
    }

    #[test]
    fn the_day_is_that_of_the_zone_beyond_the_date_line() {
        // Samoa is west of the line by its clock, and east of it on the map.
        let zone = zone("Pacific/Apia");
        let times = times(day("2027-01-05"), &Settings::new(-13.83, -171.77), &zone).unwrap();
        for (_, at) in times.all() {
            assert_eq!(zone.to_datetime(at).date(), day("2027-01-05"));
        }
    }

    #[test]
    fn isha_after_midnight_is_of_the_day_before() {
        let settings = Settings {
            high_latitudes: HighLatitudes::Middle,
            ..Settings::new(54.97, -1.61)
        };
        let zone = zone("Europe/London");
        let today = times(day("2027-06-21"), &settings, &zone).unwrap();
        assert_eq!(zone.to_datetime(today.isha).date(), day("2027-06-22"));
        let now = time("2027-06-21T23:01:00Z");
        assert_eq!(
            next(now, &settings, &zone),
            Some((Prayer::Isha, today.isha))
        );
        let (prayer, _) = current(now, &settings, &zone).unwrap();
        assert_eq!(prayer, Prayer::Maghrib);
    }

    #[test]
    fn the_sun_does_not_know_of_summer_time() {
        let settings = Settings::new(51.507, -0.117);
        let zone = zone("Europe/London");
        let noon = |date| times(day(date), &settings, &zone).unwrap().dhuhr;
        let between = noon("2027-03-28").duration_since(noon("2027-03-27"));
        assert!((between.as_mins() - 24 * 60).abs() <= 1);
        // Another zone changes the day's clock, not the moments.
        let there = TimeZone::get("Europe/Berlin").unwrap();
        let same = times(day("2027-03-28"), &settings, &there).unwrap().dhuhr;
        assert_eq!(same, noon("2027-03-28"));
    }

    #[test]
    fn counts_down_then_tells() {
        let (settings, zone) = mecca();
        let times = times(day("2027-01-01"), &settings, &zone).unwrap();
        let at = times.dhuhr;
        let after = |seconds| at + SignedDuration::from_secs(seconds);
        let shown = |seconds| activity(after(seconds), &settings, &zone);
        assert_eq!(shown(-901), None);
        let begin = shown(-900).unwrap();
        assert_eq!(
            (begin.prayer, begin.at, begin.begun),
            (Prayer::Dhuhr, at, false)
        );
        assert_eq!((begin.left, begin.progress), (900., 0.));
        assert_eq!(shown(-450).unwrap().progress, 0.5);
        assert!(shown(0).unwrap().begun && shown(299).unwrap().begun);
        assert_eq!(shown(300), None);
        assert_eq!(activity(times.sunrise, &settings, &zone), None);

        let news = |from, to| news(after(from), after(to), &settings, &zone);
        assert_eq!(news(-1, 0), Some((Prayer::Dhuhr, at)));
        assert_eq!(news(0, 1), None);
        assert_eq!(news(-3600, 200), Some((Prayer::Dhuhr, at)));
        // The computer slept for long, or its clock was set back.
        assert_eq!(news(-3600, 301), None);
        assert_eq!(news(60, 30), None);

        assert_eq!(Prayer::Dhuhr.key(at, &zone), "prayer-jumuah");
        let tomorrow = after(24 * 3600);
        assert_eq!(Prayer::Dhuhr.key(tomorrow, &zone), "prayer-dhuhr");
    }

    #[test]
    fn knows_whose_time_it_is() {
        let (settings, zone) = mecca();
        let times = times(day("2027-01-02"), &settings, &zone).unwrap();
        let second = SignedDuration::from_secs(1);
        let at = |now| current(now, &settings, &zone).map(|(prayer, _)| prayer);
        assert_eq!(at(times.fajr - second), Some(Prayer::Isha));
        assert_eq!(at(times.fajr), Some(Prayer::Fajr));
        assert_eq!(at(times.sunrise - second), Some(Prayer::Fajr));
        assert_eq!(at(times.sunrise), None);
        assert_eq!(at(times.dhuhr), Some(Prayer::Dhuhr));
        let (prayer, tomorrow) = next(times.isha, &settings, &zone).unwrap();
        assert_eq!(prayer, Prayer::Fajr);
        assert_eq!(zone.to_datetime(tomorrow).date(), day("2027-01-03"));
    }

    #[test]
    fn sleeps_until_something_changes() {
        let (settings, zone) = mecca();
        let state = |now| {
            let activity = activity(now, &settings, &zone);
            (
                activity.map(|a| (a.prayer, a.begun)),
                zone.to_datetime(now).date(),
            )
        };
        let start = time("2027-01-01T06:00:00Z");
        let end = start + SignedDuration::from_hours(24);
        let (mut now, mut wakes, mut told) = (start, 0, Vec::new());
        while now < end {
            let then = next_change(now, &settings, &zone).unwrap();
            assert!(then > now);
            assert_eq!(state(then - SignedDuration::from_nanos(1)), state(now));
            told.extend(news(now, then, &settings, &zone).map(|(prayer, _)| prayer));
            (now, wakes) = (then, wakes + 1);
        }
        use Prayer::{Asr, Dhuhr, Fajr, Isha, Maghrib};
        assert_eq!(told, [Dhuhr, Asr, Maghrib, Isha, Fajr]);
        // Each time the beginning, 10 minutes, 24 times ten seconds, 60 seconds and the end. Then
        // midnight, and the one after the day.
        assert_eq!(wakes, 5 * (1 + 10 + 24 + 60 + 1) + 2);
    }

    #[test]
    fn reads_the_plugin_of_noctalia() {
        let file = |more: &str| {
            format!(
                "[plugins]\nenabled = [\"a/b\", \"ycf/mawaqit\"]\n\
                 [plugin_settings.\"ycf/mawaqit\"]\ncity = \"Mecca\"\ncountry = \"SA\"\n{more}"
            )
        };
        let place = r#"{"name": "Mecca, Saudi Arabia", "latitude": 21.4, "longitude": "39.8"}"#;
        let settings = read_noctalia(&file(""), place).unwrap();
        assert_eq!((settings.latitude, settings.longitude), (21.4, 39.8));
        assert_eq!(settings.method, Method::MuslimWorldLeague);
        assert_eq!(settings.timetable, Timetable::Aladhan);

        let more = "method = \"4\"\nschool = \"1\"\ntuneFajr = 2\n";
        let settings = read_noctalia(&file(more), place).unwrap();
        assert_eq!(
            (settings.method, settings.asr),
            (Method::UmmAlQura, Asr::Hanafi)
        );
        assert_eq!(settings.offsets, Offsets::default());
        let settings = read_noctalia(&file(&format!("{more}tune = true\n")), place).unwrap();
        assert_eq!(settings.offsets.fajr, 2);

        let custom = "method = \"99\"\nfajrAngle = \"18.5\"\nishaAngle = \"17\"\n";
        let (fajr, isha) = (18.5, 17.);
        let settings = read_noctalia(&file(custom), place).unwrap();
        assert_eq!(settings.method, Method::Custom { fajr, isha });

        // Another city, or the plugin is off.
        assert_eq!(read_noctalia(&file(""), r#"{"name": "Medina"}"#), None);
        let off = file("").replace("\"a/b\", \"ycf/mawaqit\"", "");
        assert_eq!(read_noctalia(&off, place), None);
    }
}
