//! The weather of a place that the user has set: from Open-Meteo, which needs no account, or from
//! Google with a key of the user.
//!
//! Nothing is sent before something shows the weather, and nothing but the rounded place. One
//! thread asks again when the answer is too old, for as long as it is shown.

use crate::config::{self, Config, WeatherProvider};
use std::{
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command as Program, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use jiff::Timestamp;
use serde_json::Value;

const OPEN_METEO: &str = "https://api.open-meteo.com";
const GOOGLE: &str = "https://weather.googleapis.com";
/// How old an answer may be: on the lock screen, and on an empty day of the calendar.
#[cfg(test)]
pub const CONDITIONS_AGE: Duration = Duration::from_secs(5400);
pub const EMPTY_DAY_AGE: Duration = Duration::from_secs(14400);
/// After a failure; each time twice as long.
const RETRY: Duration = Duration::from_secs(60);
const MAX_RETRY: Duration = Duration::from_secs(3600);
/// After a failure that only the user, or another day, can mend.
const LONG_RETRY: Duration = Duration::from_secs(6 * 3600);
/// Google's terms allow to keep the current weather for an hour. The new one comes before that.
const GOOGLE_KEEPS: Duration = Duration::from_secs(3600);
const GOOGLE_AGE: Duration = Duration::from_secs(3300);
const MAX_KEY: u64 = 4096;
const MAX_ANSWER: u64 = 256 << 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Provider {
    #[default]
    OpenMeteo,
    /// The Weather API of Google Maps Platform. The file has the key and nothing else.
    Google { key_file: PathBuf },
}

/// What the user has to know. Each is told once, until the weather comes again. There is never
/// another provider instead: the user did not choose that one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Missing, not a regular file, or without something that can be a key.
    KeyFile,
    /// Other users of the computer can read it. It is used all the same.
    KeyIsOpen,
    KeyRefused,
    /// The project of the key lacks the Weather API, or billing.
    NotEnabled,
    Quota,
}

impl Problem {
    pub fn text(self) -> String {
        crate::tr!(match self {
            Self::KeyFile => "weather-problem-key-file",
            Self::KeyIsOpen => "weather-problem-key-is-open",
            Self::KeyRefused => "weather-problem-key-refused",
            Self::NotEnabled => "weather-problem-not-enabled",
            Self::Quota => "weather-problem-quota",
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Weather(Weather),
    /// The last one may not be kept any longer, and there is no new one.
    Expired,
    Problem(Problem),
}

/// Those that the codes of the World Meteorological Organization can tell apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Clear,
    MostlyClear,
    PartlyCloudy,
    Cloudy,
    Foggy,
    Drizzle,
    Rain,
    HeavyRain,
    /// Also rain and drizzle that freeze.
    Sleet,
    Snow,
    Thunderstorms,
    Unknown,
}

impl Condition {
    fn of(code: i64) -> Self {
        match code {
            0 => Self::Clear,
            1 => Self::MostlyClear,
            2 => Self::PartlyCloudy,
            3 => Self::Cloudy,
            45 | 48 => Self::Foggy,
            51 | 53 | 55 => Self::Drizzle,
            61 | 63 | 80 | 81 => Self::Rain,
            65 | 82 => Self::HeavyRain,
            56 | 57 | 66 | 67 => Self::Sleet,
            71 | 73 | 75 | 77 | 85 | 86 => Self::Snow,
            95 | 96 | 99 => Self::Thunderstorms,
            _ => Self::Unknown,
        }
    }

    fn of_google(name: &str) -> Self {
        let found = GOOGLE_TYPES.iter().find(|(_, names)| names.contains(&name));
        found.map_or(Self::Unknown, |(condition, _)| *condition)
    }

    pub fn name(self, day: bool) -> String {
        crate::tr!(match self {
            Self::Clear if day => "weather-sunny",
            Self::MostlyClear if day => "weather-mostly-sunny",
            Self::Clear => "weather-clear",
            Self::MostlyClear => "weather-mostly-clear",
            Self::PartlyCloudy => "weather-partly-cloudy",
            Self::Cloudy => "weather-cloudy",
            Self::Foggy => "weather-foggy",
            Self::Drizzle => "weather-drizzle",
            Self::Rain => "weather-rain",
            Self::HeavyRain => "weather-heavy-rain",
            Self::Sleet => "weather-sleet",
            Self::Snow => "weather-snow",
            Self::Thunderstorms => "weather-thunderstorms",
            Self::Unknown => "weather-unknown",
        })
    }
}

/// All types of Google's documentation (November 2026). Those from "after fog" on are of Japan and
/// Korea, and tell of a whole day: what comes later in it is not what is now. Left out are
/// WINDY and VERY_HOT, which do not tell of the sky.
const GOOGLE_TYPES: &[(Condition, &[&str])] = &[
    (
        Condition::Clear,
        &[
            "CLEAR",
            "CLEAR_AFTER_FOG_IN_THE_MORNING",
            "CLEAR_BUT_LATER_TURNING_CLOUDY",
            "CLEAR_BUT_LATER_TURNING_TO_RAIN_AND_SNOW_MAIN_CONSTITUENT_RAIN",
            "CLEAR_BUT_LATER_TURNING_TO_SNOW_AND_RAIN_MAIN_CONSTITUENT_SNOW",
            "CLEAR_BUT_THUNDERSTORMS_LATER",
            "CLEAR_IN_THE_MORNING_BUT_CLOUDY_IN_THE_EVENING",
            "CLEAR_IN_THE_MORNING_WITH_BRIEF_RAIN_IN_THE_EVENING",
            "CLEAR_WITH_BRIEF_RAIN_LATER",
            "CLEAR_WITH_BRIEF_SNOW_LATER",
            "CLEAR_WITH_PERIODIC_CLOUDS_LATER",
            "CLEAR_WITH_PERIODIC_RAIN_LATER",
            "CLEAR_WITH_PERIODIC_SNOW_LATER",
            "CLEAR_WITH_RAIN_AFTER_MIDNIGHT",
            "CLEAR_WITH_RAIN_IN_THE_NIGHT",
            "CLEAR_WITH_RAIN_LATER",
            "CLEAR_WITH_SNOW_ALONG_THE_MOUNTAINS",
            "CLEAR_WITH_SNOW_LATER",
            "CLEAR_WITH_THUNDERSTORMS_ALONG_THE_MOUNTAINS",
            "CLEAR_WITH_THUNDERSTORMS_IN_THE_AFTERNOON",
        ],
    ),
    (Condition::MostlyClear, &["MOSTLY_CLEAR"]),
    (
        Condition::PartlyCloudy,
        &["PARTLY_CLOUDY", "CLOUDY_PERIODICALLY_CLEAR"],
    ),
    (
        Condition::Cloudy,
        &[
            "MOSTLY_CLOUDY",
            "CLOUDY",
            "CLOUDY_BUT_CLEAR_LATER",
            "CLOUDY_BUT_LATER_TURNING_TO_RAIN_AND_SNOW_MAIN_CONSTITUENT_RAIN",
            "CLOUDY_BUT_LATER_TURNING_TO_SNOW_AND_RAIN_MAIN_CONSTITUENT_SNOW",
            "CLOUDY_BUT_PERIODICALLY_CLEAR_LATER",
            "CLOUDY_BUT_THUNDERSTORMS_LATER",
            "CLOUDY_SNOWING_IN_THE_EVENING",
            "CLOUDY_SNOWING_IN_THE_NIGHT",
            "CLOUDY_WITH_BRIEF_RAIN_LATER",
            "CLOUDY_WITH_BRIEF_SNOW_LATER",
            "CLOUDY_WITH_FOG_ON_THE_OCEAN_AND_AT_THE_SEASHORE",
            "CLOUDY_WITH_PERIODIC_RAIN_LATER",
            "CLOUDY_WITH_PERIODIC_SNOW_LATER",
            "CLOUDY_WITH_RAIN_AFTER_MIDNIGHT",
            "CLOUDY_WITH_RAIN_FROM_ABOUT_NOON",
            "CLOUDY_WITH_RAIN_FROM_EVENING",
            "CLOUDY_WITH_RAIN_LATER",
            "CLOUDY_WITH_SNOW_FROM_AROUND_NOON",
            "CLOUDY_WITH_SNOW_LATER",
        ],
    ),
    (
        Condition::Rain,
        &[
            "WIND_AND_RAIN",
            "LIGHT_RAIN_SHOWERS",
            "CHANCE_OF_SHOWERS",
            "SCATTERED_SHOWERS",
            "RAIN_SHOWERS",
            "LIGHT_TO_MODERATE_RAIN",
            "RAIN",
            "LIGHT_RAIN",
            "CLEAR_MORNING_WITH_BRIEF_RAIN",
            "CLEAR_WITH_BRIEF_RAIN",
            "CLEAR_WITH_PERIODIC_RAIN",
            "CLOUDY_MORNING_WITH_BRIEF_RAIN",
            "CLOUDY_WITH_BRIEF_RAIN",
            "CLOUDY_WITH_PERIODIC_RAIN",
            "RAINY_BUT_PERIODICALLY_CLEAR",
            "RAIN_CLEAR_AT_NIGHT",
            "RAIN_CLEAR_FROM_AROUND_EVENING",
            "RAIN_CLEAR_FROM_AROUND_NOON",
            "RAIN_LATER_BECOMING_CLEAR",
            "RAIN_LATER_BECOMING_CLOUDY",
            "RAIN_LATER_BECOMING_SNOW",
            "RAIN_LATER_WITH_PERIODIC_SNOW",
            "RAIN_SNOW_AT_NIGHT",
            "RAIN_SNOW_IN_THE_EVENING",
            "RAIN_THAT_PERIODICALLY_STOPS",
        ],
    ),
    (
        Condition::HeavyRain,
        &[
            "HEAVY_RAIN_SHOWERS",
            "MODERATE_TO_HEAVY_RAIN",
            "HEAVY_RAIN",
            "RAIN_PERIODICALLY_HEAVY",
            "RAIN_ACCOMPANIED_BY_WINDSTORM",
            "HEAVY_RAIN_TO_RAINSTORM",
        ],
    ),
    (
        Condition::Snow,
        &[
            "LIGHT_SNOW_SHOWERS",
            "CHANCE_OF_SNOW_SHOWERS",
            "SCATTERED_SNOW_SHOWERS",
            "SNOW_SHOWERS",
            "HEAVY_SNOW_SHOWERS",
            "LIGHT_TO_MODERATE_SNOW",
            "MODERATE_TO_HEAVY_SNOW",
            "SNOW",
            "LIGHT_SNOW",
            "HEAVY_SNOW",
            "SNOWSTORM",
            "SNOW_PERIODICALLY_HEAVY",
            "HEAVY_SNOW_STORM",
            "BLOWING_SNOW",
            "CLEAR_WITH_BRIEF_SNOW",
            "CLEAR_WITH_PERIODIC_SNOW",
            "CLOUDY_WITH_BRIEF_SNOW",
            "CLOUDY_WITH_PERIODIC_SNOW",
            "SNOW_LATER_CLEAR",
            "SNOW_LATER_CLOUDY",
            "SNOW_LATER_RAIN",
            "SNOW_PERIODICALLY_CLEAR",
            "SNOW_THAT_PERIODICALLY_STOPS",
            "SNOW_TURNING_TO_RAIN_AROUND_NOON",
            "SNOW_TURNING_TO_RAIN_IN_THE_EVENING",
            "SNOW_TURNING_TO_RAIN_IN_THE_NIGHT",
        ],
    ),
    (
        Condition::Sleet,
        &[
            "RAIN_AND_SNOW",
            "HAIL",
            "HAIL_SHOWERS",
            "CLEAR_WITH_BRIEF_RAIN_AND_SNOW_RAIN_AS_MAIN_CONSTITUENT",
            "CLEAR_WITH_BRIEF_SNOW_AND_RAIN_SNOW_AS_MAIN_CONSTITUENT",
            "CLEAR_WITH_PERIODIC_RAIN_AND_SNOW_RAIN_AS_MAIN_CONSTITUENT",
            "CLEAR_WITH_PERIODIC_SNOW_AND_RAIN_SNOW_AS_MAIN_CONSTITUENT",
            "CLOUDY_WITH_BRIEF_RAIN_AND_SNOW_RAIN_AS_MAIN_CONSTITUENT",
            "CLOUDY_WITH_BRIEF_SNOW_AND_RAIN_SNOW_AS_MAIN_CONSTITUENT",
            "CLOUDY_WITH_PERIODIC_RAIN_AND_SNOW_RAIN_AS_MAIN_CONSTITUENT",
            "CLOUDY_WITH_PERIODIC_SNOW_AND_RAIN_SNOW_AS_MAIN_CONSTITUENT",
            "RAINSNOW_MIX_LATER_BECOMING_CLEAR_RAIN_AS_MAIN",
            "RAINSNOW_MIX_RAIN_AS_MAIN",
            "RAIN_TEMPORARILY_BECOMING_SLEET",
            "RAIN_WITH_BRIEF_SNOW",
            "RAIN_WITH_PERIODIC_SNOW",
            "SNOWRAIN_MIX_LATER_BECOMING_CLEAR_SNOW_AS_MAIN",
            "SNOWRAIN_MIX_LATER_BECOMING_CLOUDY_SNOW_AS_MAIN",
            "SNOWRAIN_MIX_SNOW_AS_MAIN",
            "SNOW_BECOMING_SLEET",
            "SNOW_WITH_BRIEF_RAIN",
            "SNOW_WITH_BRIEF_SLEET",
            "SNOW_WITH_PERIODIC_RAIN",
            "SLEET",
        ],
    ),
    (
        Condition::Thunderstorms,
        &[
            "THUNDERSTORM",
            "THUNDERSHOWER",
            "LIGHT_THUNDERSTORM_RAIN",
            "SCATTERED_THUNDERSTORMS",
            "HEAVY_THUNDERSTORM",
            "CLEAR_WITH_PERIODIC_RAIN_ACCOMPANIED_BY_THUNDER",
            "CLOUDY_WITH_BRIEF_THUNDERSTORM",
            "CLOUDY_WITH_PERIODIC_RAIN_ACCOMPANIED_BY_THUNDER",
            "CLOUDY_WITH_PERIODIC_SNOW_ACCOMPANIED_BY_THUNDER",
            "RAIN_ACCOMPANIED_BY_LIGHTNING",
            "SNOW_ACCOMPANIED_BY_LIGHTNING",
        ],
    ),
    (Condition::Foggy, &["FOG"]),
];

/// Temperatures are in degrees Celsius.
#[derive(Clone, Debug, PartialEq)]
pub struct Weather {
    pub condition: Condition,
    pub temperature: f64,
    /// Of today, there.
    pub high: f64,
    pub low: f64,
    /// How likely rain or snow is today, in percent.
    pub rain: Option<u8>,
    pub measured: SystemTime,
    /// Day at the time of the answer, and when that changed or changes.
    day: bool,
    turns: Vec<SystemTime>,
}

impl Weather {
    fn of_open_meteo(answer: &Value, now: SystemTime) -> Option<Self> {
        let (current, daily) = (&answer["current"], &answer["daily"]);
        let today = |key: &str| daily[key][0].as_f64();
        let times = |key: &str| {
            let days = daily[key].as_array().into_iter().flatten();
            days.filter_map(Value::as_u64)
                .filter(|t| *t > 0)
                .map(|t| UNIX_EPOCH + Duration::from_secs(t))
        };
        let mut turns: Vec<SystemTime> = times("sunrise").chain(times("sunset")).collect();
        turns.sort_unstable();
        Some(Self {
            condition: Condition::of(current["weather_code"].as_i64()?),
            temperature: current["temperature_2m"].as_f64()?,
            high: today("temperature_2m_max")?,
            low: today("temperature_2m_min")?,
            rain: today("precipitation_probability_max").map(|p| p as u8),
            measured: now,
            day: current["is_day"].as_i64()? == 1,
            turns,
        })
    }

    fn of_google(current: &Value, forecast: &Value, now: SystemTime) -> Option<Self> {
        // A zero can be left out, but not the whole temperature.
        let degrees = |temperature: &Value| {
            let parts = temperature.as_object().filter(|t| !t.is_empty())?;
            parts.get("degrees").map_or(Some(0.), Value::as_f64)
        };
        let days = forecast["forecastDays"].as_array()?;
        let today = days.first()?;
        let sun = days.iter().map(|day| &day["sunEvents"]);
        let mut turns: Vec<SystemTime> = sun
            .flat_map(|sun| [&sun["sunriseTime"], &sun["sunsetTime"]])
            .filter_map(|time| Some(time.as_str()?.parse::<Timestamp>().ok()?.into()))
            .collect();
        turns.sort_unstable();
        Some(Self {
            condition: Condition::of_google(current["weatherCondition"]["type"].as_str()?),
            temperature: degrees(&current["temperature"])?,
            high: degrees(&today["maxTemperature"])?,
            low: degrees(&today["minTemperature"])?,
            rain: today["daytimeForecast"]["precipitation"]["probability"]["percent"]
                .as_f64()
                .map(|p| p as u8),
            measured: now,
            day: current["isDaytime"].as_bool().unwrap_or(false),
            turns,
        })
    }

    pub fn is_day(&self, now: SystemTime) -> bool {
        let turned = |t: &&SystemTime| **t > self.measured && **t <= now;
        self.day ^ (self.turns.iter().filter(turned).count() % 2 == 1)
    }

    /// The next sunrise or sunset, and if it is a sunrise: what is shown changes then.
    pub fn next_turn(&self, now: SystemTime) -> Option<(SystemTime, bool)> {
        let next = self.turns.iter().copied().find(|t| *t > now)?;
        Some((next, !self.is_day(now)))
    }
}

/// Of degrees such as `30.04, 31.24`.
pub fn place(text: &str) -> Option<Place> {
    let (latitude, longitude) = text.split_once(',')?;
    let place = Place {
        latitude: latitude.trim().parse().ok()?,
        longitude: longitude.trim().parse().ok()?,
    };
    ((-90. ..=90.).contains(&place.latitude) && (-180. ..=180.).contains(&place.longitude))
        .then_some(place)
}

/// What the settings say. `None` without a place.
pub fn chosen(c: &Config) -> Option<(Provider, Place)> {
    let place = place(&c.weather_place)?;
    let provider = match c.weather_provider {
        WeatherProvider::OpenMeteo => Provider::OpenMeteo,
        WeatherProvider::Google => Provider::Google {
            key_file: config::at_home(&c.google_weather_key_file),
        },
    };
    Some((provider, place))
}

enum Order {
    Want(Option<Duration>),
    Stop,
}

/// Ends the thread when dropped.
pub struct Handle(Sender<Order>);

impl Handle {
    /// Something shows the weather, and it may be this old. `None` if nothing does any more.
    /// Say it each time it appears: a key file that was mended is only looked at then.
    pub fn want(&self, age: Option<Duration>) {
        let _ = self.0.send(Order::Want(age));
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.0.send(Order::Stop);
    }
}

/// Calls `changed` in a thread for each update, until it returns `false`. It asks for nothing
/// before [`Handle::want`]. For another place or provider start another one.
pub fn start(
    provider: Provider,
    place: Place,
    changed: impl Fn(Update) -> bool + Send + 'static,
) -> Result<Handle> {
    let server = match provider {
        Provider::OpenMeteo => OPEN_METEO,
        Provider::Google { .. } => GOOGLE,
    };
    let source = Source::new(provider, server, place);
    start_with(source, RETRY, changed)
}

fn start_with(
    source: Source,
    retry: Duration,
    changed: impl Fn(Update) -> bool + Send + 'static,
) -> Result<Handle> {
    let (sender, orders) = channel();
    thread::Builder::new()
        .name("weather".into())
        .spawn(move || run(&source, retry, &orders, &changed))?;
    Ok(Handle(sender))
}

enum Failure {
    Problem(Problem),
    /// No network, or a server that is out of order.
    Passing,
}

struct Source {
    provider: Provider,
    urls: Vec<String>,
    /// How old an answer may get at most, and when it has to be thrown away.
    limits: Option<(Duration, Duration)>,
}

impl Source {
    fn new(provider: Provider, server: &str, place: Place) -> Self {
        // About a kilometre: enough for the weather, and it does not tell the house.
        let Place {
            latitude,
            longitude,
        } = place;
        let (latitude, longitude) = (format!("{latitude:.2}"), format!("{longitude:.2}"));
        let (urls, limits) = match provider {
            Provider::OpenMeteo => (
                vec![format!(
                    "{server}/v1/forecast?latitude={latitude}&longitude={longitude}\
                     &current=temperature_2m,weather_code,is_day\
                     &daily=temperature_2m_max,temperature_2m_min,precipitation_probability_max,\
                     sunrise,sunset\
                     &forecast_days=2&timeformat=unixtime&timezone=auto"
                )],
                None,
            ),
            Provider::Google { .. } => {
                let at = format!(
                    "location.latitude={latitude}&location.longitude={longitude}\
                     &unitsSystem=METRIC"
                );
                (
                    vec![
                        format!("{server}/v1/currentConditions:lookup?{at}"),
                        format!("{server}/v1/forecast/days:lookup?{at}&days=2"),
                    ],
                    Some((GOOGLE_AGE, GOOGLE_KEEPS)),
                )
            }
        };
        Self {
            provider,
            urls,
            limits,
        }
    }

    /// The key as it is now, and whether others can read it.
    fn key(&self) -> Option<std::result::Result<(String, bool), Problem>> {
        match &self.provider {
            Provider::OpenMeteo => None,
            Provider::Google { key_file } => Some(read_key(key_file).ok_or(Problem::KeyFile)),
        }
    }

    fn fetch(&self, key: Option<&str>, now: SystemTime) -> std::result::Result<Weather, Failure> {
        let mut answers = vec![];
        for url in &self.urls {
            let (status, answer) = download(url, key).ok_or(Failure::Passing)?;
            let answer = serde_json::from_slice(&answer).unwrap_or(Value::Null);
            if status != 200 {
                let problem = key.and_then(|_| google_problem(status, &answer));
                return Err(problem.map_or(Failure::Passing, Failure::Problem));
            }
            answers.push(answer);
        }
        let weather = match &answers[..] {
            [answer] => Weather::of_open_meteo(answer, now),
            [current, forecast] => Weather::of_google(current, forecast, now),
            _ => None,
        };
        weather.ok_or(Failure::Passing)
    }
}

/// From the reason and not from the message, which can have the key in it.
fn google_problem(status: u16, answer: &Value) -> Option<Problem> {
    let details = answer["error"]["details"].as_array();
    let reason = details
        .into_iter()
        .flatten()
        .find_map(|detail| detail["reason"].as_str());
    match (status, reason) {
        (_, Some("SERVICE_DISABLED" | "BILLING_DISABLED")) => Some(Problem::NotEnabled),
        (429, _) | (_, Some("RATE_LIMIT_EXCEEDED" | "RESOURCE_QUOTA_EXCEEDED")) => {
            Some(Problem::Quota)
        }
        (401 | 403, _) => Some(Problem::KeyRefused),
        (400, Some(reason)) if reason.starts_with("API_KEY_") => Some(Problem::KeyRefused),
        _ => None,
    }
}

fn read_key(path: &Path) -> Option<(String, bool)> {
    // Opening a pipe or a device can do something, or wait forever.
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    const O_NONBLOCK: i32 = 0o4000;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .ok()?;
    // It may be another file by now.
    let about = file.metadata().ok()?;
    if !about.is_file() || about.len() > MAX_KEY {
        return None;
    }
    let mut key = String::new();
    file.take(MAX_KEY).read_to_string(&mut key).ok()?;
    let key = key.trim();
    // Anything else could end the line that curl reads, and begin another.
    let sound = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    (!key.is_empty() && key.bytes().all(sound))
        .then(|| (key.to_owned(), about.permissions().mode() & 0o004 != 0))
}

fn run(
    source: &Source,
    first_retry: Duration,
    orders: &Receiver<Order>,
    changed: &dyn Fn(Update) -> bool,
) {
    // The time of day and not of the program, because that stands still while the computer sleeps.
    let (mut wanted, mut answered) = (None::<Duration>, None::<SystemTime>);
    let (mut retry, mut failed) = (first_retry, None::<SystemTime>);
    // The key that did not work, and what was told of it.
    let (mut refused, mut told) = (None, Vec::<Problem>::new());
    loop {
        // A clock that was set back makes an answer from the future: it counts as old.
        let left = |since: SystemTime, wait: Duration| match SystemTime::now().duration_since(since)
        {
            Ok(past) => wait.saturating_sub(past),
            Err(_) => Duration::ZERO,
        };
        let wait = wanted.map(|age| {
            let age = source.limits.map_or(age, |(most, _)| age.min(most));
            let old = answered.map_or(Duration::ZERO, |t| left(t, age));
            old.max(failed.map_or(Duration::ZERO, |t| left(t, retry)))
        });
        let mut updates = vec![];
        if wait == Some(Duration::ZERO) {
            let now = SystemTime::now();
            let key = source.key();
            let result = match &key {
                Some(Err(problem)) => Err(Failure::Problem(*problem)),
                Some(Ok((key, open))) => {
                    if *open {
                        updates.push(Update::Problem(Problem::KeyIsOpen));
                    }
                    source.fetch(Some(key), now)
                }
                None => source.fetch(None, now),
            };
            match result {
                Ok(weather) => {
                    (answered, failed, retry) = (Some(now), None, first_retry);
                    told.retain(|problem| *problem == Problem::KeyIsOpen);
                    updates.push(Update::Weather(weather));
                }
                Err(failure) => {
                    (retry, refused) = match failure {
                        Failure::Problem(problem) => {
                            updates.push(Update::Problem(problem));
                            (LONG_RETRY, Some(key))
                        }
                        Failure::Passing if failed.is_some() => ((retry * 2).min(MAX_RETRY), None),
                        Failure::Passing => (first_retry, None),
                    };
                    failed = Some(now);
                }
            }
        }
        // Also if nothing shows it: it may not be kept.
        let keeps = source
            .limits
            .zip(answered)
            .map(|((_, most), t)| left(t, most));
        if keeps == Some(Duration::ZERO) {
            answered = None;
            updates.push(Update::Expired);
        }
        for update in updates {
            if let Update::Problem(problem) = &update {
                if told.contains(problem) {
                    continue;
                }
                told.push(*problem);
            }
            if !changed(update) {
                return;
            }
        }
        let waits = [wait, keeps.filter(|k| *k > Duration::ZERO)];
        let order = match waits.into_iter().flatten().min() {
            Some(wait) => match orders.recv_timeout(wait) {
                Ok(order) => order,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(_) => return,
            },
            None => match orders.recv() {
                Ok(order) => order,
                Err(_) => return,
            },
        };
        match order {
            Order::Want(age) => {
                wanted = age;
                // With another key it is worth a try at once.
                if age.is_some() && refused.as_ref().is_some_and(|key| *key != source.key()) {
                    (failed, refused, retry) = (None, None, first_retry);
                }
            }
            Order::Stop => return,
        }
    }
}

/// The status and what came. With the program curl, which saves a TLS library. There is no shell
/// in between.
fn download(url: &str, key: Option<&str>) -> Option<(u16, Vec<u8>)> {
    let mut curl = Program::new("curl")
        // The first one keeps it from reading the user's configuration.
        .args(["-q", "--silent", "--globoff", "--proto", "=http,https"])
        .args(["--connect-timeout", "10", "--max-time", "20"])
        .args(["--write-out", "\n%{http_code}"])
        // Everybody can see the arguments of a program, so the key does not go there.
        .args(["--config", "-", "--url", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let (Some(mut stdin), Some(key)) = (curl.stdin.take(), key) {
        // If it has ended already, its status says so.
        let _ = writeln!(stdin, "header = \"X-Goog-Api-Key: {key}\"");
    }
    let mut answer = vec![];
    let read = curl.stdout.take()?.take(MAX_ANSWER + 1);
    let read = { read }.read_to_end(&mut answer);
    let whole = read.is_ok() && answer.len() as u64 <= MAX_ANSWER;
    if !whole {
        let _ = curl.kill();
    }
    let ended = curl.wait().ok()?;
    if !whole || !ended.success() {
        return None;
    }
    let end = answer.iter().rposition(|b| *b == b'\n')?;
    let status = str::from_utf8(&answer[end + 1..]).ok()?.parse().ok()?;
    answer.truncate(end);
    Some((status, answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const ANSWER: &str = r#"{"current":{"time":1798800000,"temperature_2m":7.4,"weather_code":80,
        "is_day":1},"daily":{"temperature_2m_max":[9.1,8],"temperature_2m_min":[3.2,2],
        "sunrise":[1798790400,1798876800],"sunset":[1798819200,1798905600]}}"#;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn reads_an_answer() {
        let read = |text: &str, now| {
            let answer = serde_json::from_str(text).unwrap_or_default();
            Weather::of_open_meteo(&answer, now)
        };
        let w = read(ANSWER, at(1798800000)).unwrap();
        assert_eq!(w.condition, Condition::Rain);
        assert_eq!((w.temperature, w.high, w.low), (7.4, 9.1, 3.2));
        assert!(w.is_day(at(1798800000)) && w.is_day(at(1798819199)));
        assert!(!w.is_day(at(1798819200)) && w.is_day(at(1798876800)));
        assert_eq!(w.next_turn(at(1798800000)), Some((at(1798819200), false)));
        assert_eq!(w.next_turn(at(1798905600)), None);
        for bad in ["", "[]", "{}", "<html>", r#"{"error":true,"reason":"x"}"#] {
            assert_eq!(read(bad, at(0)), None, "{bad}");
        }
    }

    #[test]
    fn sends_only_the_rounded_place() {
        let place = Place {
            latitude: 51.477928,
            longitude: -0.001545,
        };
        let urls = |provider| Source::new(provider, "https://a", place).urls;
        let [url] = &urls(Provider::OpenMeteo)[..] else {
            panic!()
        };
        assert!(url.starts_with("https://a/v1/forecast?latitude=51.48&longitude=-0.00&current="));
        let at = "location.latitude=51.48&location.longitude=-0.00&unitsSystem=METRIC";
        let key_file = "/secret".into();
        assert_eq!(
            urls(Provider::Google { key_file }),
            [
                format!("https://a/v1/currentConditions:lookup?{at}"),
                format!("https://a/v1/forecast/days:lookup?{at}&days=2"),
            ]
        );
    }

    /// Answers one request after the other, and tells of each.
    fn serve(answers: Vec<(&'static str, String)>) -> (String, Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sender, asked) = channel();
        thread::spawn(move || {
            for (head, body) in answers {
                let (mut s, _) = listener.accept().unwrap();
                let mut request = [0; 2048];
                let n = s.read(&mut request).unwrap();
                let _ = s.write_all(format!("HTTP/1.0 {head}\r\n\r\n{body}").as_bytes());
                let _ = sender.send(String::from_utf8_lossy(&request[..n]).into_owned());
            }
        });
        (url, asked)
    }

    #[test]
    fn asks_only_while_it_is_wanted() {
        if Program::new("curl").arg("-V").output().is_err() {
            return;
        }
        let (server, asked) = serve(vec![
            ("500 No", "".into()),
            ("200 OK", "nonsense".into()),
            ("200 OK", ANSWER.into()),
            ("200 OK", ANSWER.into()),
        ]);
        let (sender, got) = channel();
        let place = Place {
            latitude: 1.,
            longitude: 2.,
        };
        let retry = Duration::from_millis(100);
        let weather = start_with(
            Source::new(Provider::default(), &server, place),
            retry,
            move |w| sender.send(w).is_ok(),
        )
        .unwrap();
        let quiet = || {
            let more = asked.recv_timeout(Duration::from_millis(500));
            assert!(more.is_err(), "{more:?}");
        };
        let soon = Duration::from_secs(5);
        quiet();
        weather.want(Some(CONDITIONS_AGE));
        let request = asked.recv_timeout(soon).unwrap();
        assert!(request.starts_with("GET /v1/forecast?latitude=1.00&longitude=2.00&"));
        got.recv_timeout(soon).unwrap();
        assert_eq!(asked.try_iter().count(), 2);
        // It is new enough, also if it is wanted again.
        weather.want(None);
        weather.want(Some(EMPTY_DAY_AGE));
        quiet();
        weather.want(Some(Duration::from_secs(1)));
        got.recv_timeout(soon).unwrap();
        weather.want(None);
        thread::sleep(Duration::from_millis(700));
        drop(weather);
        assert!(got.recv_timeout(soon).is_err());
    }

    /// Each name in the table of types in Google's documentation, as of November 2026.
    const DOCUMENTED: &str = "
        TYPE_UNSPECIFIED
        CLEAR
        MOSTLY_CLEAR
        PARTLY_CLOUDY
        MOSTLY_CLOUDY
        CLOUDY
        WINDY
        WIND_AND_RAIN
        LIGHT_RAIN_SHOWERS
        CHANCE_OF_SHOWERS
        SCATTERED_SHOWERS
        RAIN_SHOWERS
        HEAVY_RAIN_SHOWERS
        LIGHT_TO_MODERATE_RAIN
        MODERATE_TO_HEAVY_RAIN
        RAIN
        LIGHT_RAIN
        HEAVY_RAIN
        RAIN_PERIODICALLY_HEAVY
        LIGHT_SNOW_SHOWERS
        CHANCE_OF_SNOW_SHOWERS
        SCATTERED_SNOW_SHOWERS
        SNOW_SHOWERS
        HEAVY_SNOW_SHOWERS
        LIGHT_TO_MODERATE_SNOW
        MODERATE_TO_HEAVY_SNOW
        SNOW
        LIGHT_SNOW
        HEAVY_SNOW
        SNOWSTORM
        SNOW_PERIODICALLY_HEAVY
        HEAVY_SNOW_STORM
        BLOWING_SNOW
        RAIN_AND_SNOW
        HAIL
        HAIL_SHOWERS
        THUNDERSTORM
        THUNDERSHOWER
        LIGHT_THUNDERSTORM_RAIN
        SCATTERED_THUNDERSTORMS
        HEAVY_THUNDERSTORM
        CLEAR_AFTER_FOG_IN_THE_MORNING
        CLEAR_BUT_LATER_TURNING_CLOUDY
        CLEAR_BUT_LATER_TURNING_TO_RAIN_AND_SNOW_MAIN_CONSTITUENT_RAIN
        CLEAR_BUT_LATER_TURNING_TO_SNOW_AND_RAIN_MAIN_CONSTITUENT_SNOW
        CLEAR_BUT_THUNDERSTORMS_LATER
        CLEAR_IN_THE_MORNING_BUT_CLOUDY_IN_THE_EVENING
        CLEAR_IN_THE_MORNING_WITH_BRIEF_RAIN_IN_THE_EVENING
        CLEAR_MORNING_WITH_BRIEF_RAIN
        CLEAR_WITH_BRIEF_RAIN
        CLEAR_WITH_BRIEF_RAIN_AND_SNOW_RAIN_AS_MAIN_CONSTITUENT
        CLEAR_WITH_BRIEF_RAIN_LATER
        CLEAR_WITH_BRIEF_SNOW
        CLEAR_WITH_BRIEF_SNOW_AND_RAIN_SNOW_AS_MAIN_CONSTITUENT
        CLEAR_WITH_BRIEF_SNOW_LATER
        CLEAR_WITH_PERIODIC_CLOUDS_LATER
        CLEAR_WITH_PERIODIC_RAIN
        CLEAR_WITH_PERIODIC_RAIN_ACCOMPANIED_BY_THUNDER
        CLEAR_WITH_PERIODIC_RAIN_AND_SNOW_RAIN_AS_MAIN_CONSTITUENT
        CLEAR_WITH_PERIODIC_RAIN_LATER
        CLEAR_WITH_PERIODIC_SNOW
        CLEAR_WITH_PERIODIC_SNOW_AND_RAIN_SNOW_AS_MAIN_CONSTITUENT
        CLEAR_WITH_PERIODIC_SNOW_LATER
        CLEAR_WITH_RAIN_AFTER_MIDNIGHT
        CLEAR_WITH_RAIN_IN_THE_NIGHT
        CLEAR_WITH_RAIN_LATER
        CLEAR_WITH_SNOW_ALONG_THE_MOUNTAINS
        CLEAR_WITH_SNOW_LATER
        CLEAR_WITH_THUNDERSTORMS_ALONG_THE_MOUNTAINS
        CLEAR_WITH_THUNDERSTORMS_IN_THE_AFTERNOON
        CLOUDY_BUT_CLEAR_LATER
        CLOUDY_BUT_LATER_TURNING_TO_RAIN_AND_SNOW_MAIN_CONSTITUENT_RAIN
        CLOUDY_BUT_LATER_TURNING_TO_SNOW_AND_RAIN_MAIN_CONSTITUENT_SNOW
        CLOUDY_BUT_PERIODICALLY_CLEAR_LATER
        CLOUDY_BUT_THUNDERSTORMS_LATER
        CLOUDY_MORNING_WITH_BRIEF_RAIN
        CLOUDY_PERIODICALLY_CLEAR
        CLOUDY_SNOWING_IN_THE_EVENING
        CLOUDY_SNOWING_IN_THE_NIGHT
        CLOUDY_WITH_BRIEF_RAIN
        CLOUDY_WITH_BRIEF_RAIN_AND_SNOW_RAIN_AS_MAIN_CONSTITUENT
        CLOUDY_WITH_BRIEF_RAIN_LATER
        CLOUDY_WITH_BRIEF_SNOW
        CLOUDY_WITH_BRIEF_SNOW_AND_RAIN_SNOW_AS_MAIN_CONSTITUENT
        CLOUDY_WITH_BRIEF_SNOW_LATER
        CLOUDY_WITH_BRIEF_THUNDERSTORM
        CLOUDY_WITH_FOG_ON_THE_OCEAN_AND_AT_THE_SEASHORE
        CLOUDY_WITH_PERIODIC_RAIN
        CLOUDY_WITH_PERIODIC_RAIN_ACCOMPANIED_BY_THUNDER
        CLOUDY_WITH_PERIODIC_RAIN_AND_SNOW_RAIN_AS_MAIN_CONSTITUENT
        CLOUDY_WITH_PERIODIC_RAIN_LATER
        CLOUDY_WITH_PERIODIC_SNOW
        CLOUDY_WITH_PERIODIC_SNOW_ACCOMPANIED_BY_THUNDER
        CLOUDY_WITH_PERIODIC_SNOW_AND_RAIN_SNOW_AS_MAIN_CONSTITUENT
        CLOUDY_WITH_PERIODIC_SNOW_LATER
        CLOUDY_WITH_RAIN_AFTER_MIDNIGHT
        CLOUDY_WITH_RAIN_FROM_ABOUT_NOON
        CLOUDY_WITH_RAIN_FROM_EVENING
        CLOUDY_WITH_RAIN_LATER
        CLOUDY_WITH_SNOW_FROM_AROUND_NOON
        CLOUDY_WITH_SNOW_LATER
        FOG
        RAINSNOW_MIX_LATER_BECOMING_CLEAR_RAIN_AS_MAIN
        RAINSNOW_MIX_RAIN_AS_MAIN
        RAINY_BUT_PERIODICALLY_CLEAR
        RAIN_ACCOMPANIED_BY_LIGHTNING
        RAIN_ACCOMPANIED_BY_WINDSTORM
        RAIN_CLEAR_AT_NIGHT
        RAIN_CLEAR_FROM_AROUND_EVENING
        RAIN_CLEAR_FROM_AROUND_NOON
        RAIN_LATER_BECOMING_CLEAR
        RAIN_LATER_BECOMING_CLOUDY
        RAIN_LATER_BECOMING_SNOW
        RAIN_LATER_WITH_PERIODIC_SNOW
        RAIN_SNOW_AT_NIGHT
        RAIN_SNOW_IN_THE_EVENING
        RAIN_TEMPORARILY_BECOMING_SLEET
        RAIN_THAT_PERIODICALLY_STOPS
        RAIN_WITH_BRIEF_SNOW
        RAIN_WITH_PERIODIC_SNOW
        SNOWRAIN_MIX_LATER_BECOMING_CLEAR_SNOW_AS_MAIN
        SNOWRAIN_MIX_LATER_BECOMING_CLOUDY_SNOW_AS_MAIN
        SNOWRAIN_MIX_SNOW_AS_MAIN
        SNOW_ACCOMPANIED_BY_LIGHTNING
        SNOW_BECOMING_SLEET
        SNOW_LATER_CLEAR
        SNOW_LATER_CLOUDY
        SNOW_LATER_RAIN
        SNOW_PERIODICALLY_CLEAR
        SNOW_THAT_PERIODICALLY_STOPS
        SNOW_TURNING_TO_RAIN_AROUND_NOON
        SNOW_TURNING_TO_RAIN_IN_THE_EVENING
        SNOW_TURNING_TO_RAIN_IN_THE_NIGHT
        SNOW_WITH_BRIEF_RAIN
        SNOW_WITH_BRIEF_SLEET
        SNOW_WITH_PERIODIC_RAIN
        VERY_HOT
        SLEET
        HEAVY_RAIN_TO_RAINSTORM
    ";

    #[test]
    fn knows_all_types_of_google() {
        let documented: Vec<&str> = DOCUMENTED.split_whitespace().collect();
        assert_eq!(documented.len(), 139);
        let unknown = documented
            .iter()
            .filter(|t| Condition::of_google(t) == Condition::Unknown);
        let unknown: Vec<&&str> = unknown.collect();
        assert_eq!(unknown, [&"TYPE_UNSPECIFIED", &"WINDY", &"VERY_HOT"]);
        let known: Vec<&&str> = GOOGLE_TYPES.iter().flat_map(|(_, names)| *names).collect();
        assert_eq!(known.len(), 136, "none is there twice");
        assert!(known.iter().all(|name| documented.contains(name)));
        for (name, condition) in [
            ("CLEAR", Condition::Clear),
            ("MOSTLY_CLOUDY", Condition::Cloudy),
            ("SCATTERED_SHOWERS", Condition::Rain),
            ("HEAVY_RAIN", Condition::HeavyRain),
            ("RAIN_AND_SNOW", Condition::Sleet),
            ("HEAVY_SNOW_STORM", Condition::Snow),
            ("THUNDERSHOWER", Condition::Thunderstorms),
            ("CLEAR_BUT_THUNDERSTORMS_LATER", Condition::Clear),
            ("CLOUDY_WITH_BRIEF_RAIN", Condition::Rain),
            ("A_NEW_ONE", Condition::Unknown),
        ] {
            assert_eq!(Condition::of_google(name), condition, "{name}");
        }
    }

    // Shortened from the examples of the documentation.
    const CURRENT: &str = r#"{"currentTime":"2025-01-28T22:04:12.025273178Z",
        "timeZone":{"id":"America/Los_Angeles"},"isDaytime":true,
        "weatherCondition":{"iconBaseUri":"https://maps.gstatic.com/weather/v1/sunny",
        "description":{"text":"Sunny","languageCode":"en"},"type":"CLEAR"},
        "temperature":{"degrees":13.7,"unit":"CELSIUS"},"relativeHumidity":42}"#;
    const FORECAST: &str = r#"{"forecastDays":[
        {"displayDate":{"year":2025,"month":1,"day":28},
        "maxTemperature":{"degrees":14.3,"unit":"CELSIUS"},"minTemperature":{"unit":"CELSIUS"},
        "sunEvents":{"sunriseTime":"2025-01-28T15:13:08.3Z","sunsetTime":"2025-01-29T01:31:02Z"}},
        {"maxTemperature":{"degrees":9,"unit":"CELSIUS"},"minTemperature":{},"sunEvents":{}}],
        "timeZone":{"id":"America/Los_Angeles"}}"#;

    fn google_error(status: u16, reason: &str) -> String {
        format!(
            r#"{{"error":{{"code":{status},"message":"Consumer 'api_key:a-key' is wrong.",
            "status":"X","details":[{{"@type":"type.googleapis.com/google.rpc.ErrorInfo",
            "reason":"{reason}","domain":"googleapis.com",
            "metadata":{{"service":"weather.googleapis.com"}}}}]}}}}"#
        )
    }

    #[test]
    fn reads_answers_of_google() {
        let value = |text: &str| -> Value { serde_json::from_str(text).unwrap() };
        let now: SystemTime = "2025-01-28T22:04:12Z".parse::<Timestamp>().unwrap().into();
        let read = |current: &str| Weather::of_google(&value(current), &value(FORECAST), now);
        let w = read(CURRENT).unwrap();
        assert_eq!(w.condition, Condition::Clear);
        // A zero is not written.
        assert_eq!((w.temperature, w.high, w.low), (13.7, 14.3, 0.));
        let sunset: SystemTime = "2025-01-29T01:31:02Z".parse::<Timestamp>().unwrap().into();
        assert!(w.is_day(now) && !w.is_day(sunset));
        assert_eq!(w.next_turn(now), Some((sunset, false)));
        assert_eq!(read("{}"), None);
        assert_eq!(
            read(&CURRENT.replace(r#""degrees":13.7,"unit":"CELSIUS""#, "")),
            None
        );
    }

    #[test]
    fn tells_problems_of_google_apart() {
        for (status, reason, problem) in [
            (400, "API_KEY_INVALID", Some(Problem::KeyRefused)),
            (403, "API_KEY_SERVICE_BLOCKED", Some(Problem::KeyRefused)),
            (403, "SERVICE_DISABLED", Some(Problem::NotEnabled)),
            (403, "BILLING_DISABLED", Some(Problem::NotEnabled)),
            (403, "RATE_LIMIT_EXCEEDED", Some(Problem::Quota)),
            (429, "", Some(Problem::Quota)),
            (400, "", None),
            (404, "", None),
            (503, "", None),
        ] {
            let answer = serde_json::from_str(&google_error(status, reason)).unwrap();
            assert_eq!(
                google_problem(status, &answer),
                problem,
                "{status} {reason}"
            );
        }
        assert_eq!(google_problem(403, &Value::Null), Some(Problem::KeyRefused));
        assert_eq!(google_problem(500, &Value::Null), None);
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("island-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        fn write(&self, text: &str, mode: u32) -> PathBuf {
            let path = self.0.join("key");
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reads_only_a_sound_key_file() {
        let folder = Folder::new("key");
        let key = |text: &str, mode| read_key(&folder.write(text, mode));
        assert_eq!(key("  AIza-b_1\n", 0o600), Some(("AIza-b_1".into(), false)));
        assert_eq!(key("a", 0o640), Some(("a".into(), false)));
        assert_eq!(key("a", 0o644), Some(("a".into(), true)));
        for bad in ["", " \n", "a b", "a\nb", "a\"\nurl = \"b", "ключ"] {
            assert_eq!(key(bad, 0o600), None, "{bad}");
        }
        assert_eq!(key(&"a".repeat(MAX_KEY as usize + 1), 0o600), None);
        assert_eq!(read_key(&folder.0), None);
        assert_eq!(read_key(&folder.0.join("none")), None);
        assert_eq!(read_key(Path::new("/dev/zero")), None);
        let pipe = folder.0.join("pipe");
        let made = Program::new("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
        assert_eq!(read_key(&pipe), None);
    }

    /// Whether a program was started with this in its arguments or environment.
    fn visible(secret: &str) -> bool {
        let processes = std::fs::read_dir("/proc").unwrap().flatten();
        processes.into_iter().any(|process| {
            ["cmdline", "environ"].iter().any(|name| {
                let text = std::fs::read(process.path().join(name)).unwrap_or_default();
                text.windows(secret.len()).any(|w| w == secret.as_bytes())
            })
        })
    }

    #[test]
    fn uses_google_with_the_key_of_the_file() {
        if Program::new("curl").arg("-V").output().is_err() {
            return;
        }
        let (server, asked) = serve(vec![
            ("400 No", google_error(400, "API_KEY_INVALID")),
            ("200 OK", CURRENT.into()),
            ("200 OK", FORECAST.into()),
            ("429 No", google_error(429, "RATE_LIMIT_EXCEEDED")),
        ]);
        let folder = Folder::new("google");
        let key_file = folder.0.join("key");
        let place = Place {
            latitude: 1.,
            longitude: 2.,
        };
        let (sender, got) = channel();
        let mut source = Source::new(Provider::Google { key_file }, &server, place);
        let (most, keeps) = (Duration::from_secs(2), Duration::from_secs(3));
        source.limits = Some((most, keeps));
        let retry = Duration::from_millis(100);
        let weather = start_with(source, retry, move |w| sender.send(w).is_ok()).unwrap();
        let next = || got.recv_timeout(Duration::from_secs(5)).unwrap();
        let quiet = || {
            let more = got.recv_timeout(Duration::from_millis(400));
            assert!(more.is_err(), "{more:?}");
            assert_eq!(asked.try_iter().count(), 0);
        };
        quiet();
        let want = || weather.want(Some(CONDITIONS_AGE));
        want();
        assert_eq!(next(), Update::Problem(Problem::KeyFile));
        want();
        quiet();

        folder.write("wrong-key-of-test", 0o644);
        want();
        let request = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("GET /v1/currentConditions:lookup?location.latitude=1.00&"));
        assert!(request.contains("X-Goog-Api-Key: wrong-key-of-test\r\n"));
        assert_eq!(next(), Update::Problem(Problem::KeyIsOpen));
        assert_eq!(next(), Update::Problem(Problem::KeyRefused));
        want();
        quiet();

        // Another key is tried at once. Then the quota is used up, and the weather gets too old.
        folder.write("right-key-of-test\n", 0o600);
        want();
        assert!(matches!(next(), Update::Weather(w) if w.high == 14.3));
        let requests: Vec<String> = asked.try_iter().collect();
        assert_eq!(requests.len(), 2);
        let right = "X-Goog-Api-Key: right-key-of-test\r\n";
        assert!(requests.iter().all(|r| r.contains(right)));
        assert_eq!(next(), Update::Problem(Problem::Quota));
        assert_eq!(asked.try_iter().count(), 1);
        assert_eq!(next(), Update::Expired);
        want();
        quiet();
    }

    #[test]
    fn hides_the_key_from_other_programs() {
        if Program::new("curl").arg("-V").output().is_err() {
            return;
        }
        // It accepts and does not answer, so that curl is there to be looked at.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let secret = format!("seen-{}", std::process::id());
        let (sent, of_curl) = (secret.clone(), url.clone());
        let asks = thread::spawn(move || download(&of_curl, Some(&sent)));
        let (mut s, _) = listener.accept().unwrap();
        let mut request = [0; 2048];
        let n = s.read(&mut request).unwrap();
        assert!(String::from_utf8_lossy(&request[..n]).contains(&secret));
        assert!(visible(&url), "curl runs, and its arguments can be seen");
        assert!(!visible(&secret));
        s.write_all(b"HTTP/1.0 200 OK\r\n\r\na\nb").unwrap();
        drop(s);
        assert_eq!(asks.join().unwrap(), Some((200, b"a\nb".to_vec())));
    }

    /// Of Greenwich: cargo test weather::tests::asks_the -- --ignored --nocapture
    #[test]
    #[ignore = "needs the internet"]
    fn asks_the_real_server() {
        let place = Place {
            latitude: 51.48,
            longitude: 0.,
        };
        let (sender, got) = channel();
        let weather = start(Provider::default(), place, move |w| sender.send(w).is_ok()).unwrap();
        weather.want(Some(CONDITIONS_AGE));
        println!("{:?}", got.recv_timeout(Duration::from_secs(25)).unwrap());
    }
}
