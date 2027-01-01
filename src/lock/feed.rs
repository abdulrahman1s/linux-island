//! Where the services put what the widgets show. Each has a place, and the order is the user's.

use super::events::News;
use super::view::{Clock, Sky, Widget};
use crate::config::{self, Config, WeatherStyle};
use crate::devices::{self, Device};
use crate::icons::Icon;
use crate::{audio, calendar, focus, power, tr, weather};
use anyhow::Result;
use jiff::{SignedDuration, Timestamp, Zoned};
use std::{
    any::Any,
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Battery,
    Device,
    Focus,
    Event,
    Weather,
}

/// An event is shown this long before it begins.
const SOON: SignedDuration = SignedDuration::from_hours(17);
const WEATHER_AGE: Duration = Duration::from_secs(30 * 60);

type Changed = dyn Fn(Vec<Widget>) -> bool + Send + Sync;

/// Can be cloned into the thread of each service.
#[derive(Clone)]
pub struct Feed {
    order: Arc<[Place]>,
    widgets: Arc<Mutex<[Option<Widget>; 5]>>,
    changed: Arc<Changed>,
}

impl Feed {
    pub fn new(
        order: &[Place],
        changed: impl Fn(Vec<Widget>) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            order: order.into(),
            widgets: Arc::default(),
            changed: Arc::new(changed),
        }
    }

    /// `None` takes it away. Returns `false` when nobody listens any more, as `start` of a service
    /// wants it.
    pub fn set(&self, place: Place, widget: Option<Widget>) -> bool {
        let Ok(mut widgets) = self.widgets.lock() else {
            return false;
        };
        if widgets[place as usize] == widget || !self.order.contains(&place) {
            return true;
        }
        widgets[place as usize] = widget;
        let shown = self.order.iter();
        let shown = shown.filter_map(|p| widgets[*p as usize].clone()).collect();
        (self.changed)(shown)
    }
}

/// Those that the user wants to see, in the user's order.
pub fn wanted(c: &Config) -> Vec<Place> {
    c.lock_screen_widget_order
        .iter()
        .filter_map(|widget| {
            let (place, on) = match widget {
                config::Widget::Battery => (Place::Battery, c.allow_battery_widget_when_locked),
                config::Widget::Connectivity => {
                    (Place::Device, c.allow_connectivity_widget_when_locked)
                }
                config::Widget::Focus => (Place::Focus, c.allow_focus_widget_when_locked),
                config::Widget::Calendar => (Place::Event, c.allow_calendar_widget_when_locked),
                config::Widget::Weather => (Place::Weather, c.allow_weather_widget_when_locked),
            };
            on.then_some(place)
        })
        .collect()
}

/// They run until this is dropped.
#[derive(Default)]
pub struct Services {
    pub audio: Option<audio::Handle>,
    pub devices: Option<devices::Handle>,
    pub focus: Option<focus::Handle>,
    _others: Vec<Box<dyn Any>>,
}

/// Without one of them its widget and its events are not there.
fn works<T>(started: Result<T>) -> Option<T> {
    started.inspect_err(|e| eprintln!("{e:#}")).ok()
}

/// Connects the services of the widgets, and those whose events are told to `tell`.
pub fn start(
    feed: &Feed,
    c: &Config,
    tell: impl Fn(News) -> bool + Clone + Send + 'static,
) -> Services {
    let wants = |place| feed.order.contains(&place);
    let mut services = Services::default();
    let others = &mut services._others;

    if wants(Place::Battery) || c.allow_battery_when_locked {
        let (feed, tell) = (feed.clone(), tell.clone());
        let low = c.low_battery_threshold / 100.;
        let started = power::start(low, move |event| {
            if let power::Event::State(s) = &event {
                feed.set(Place::Battery, battery(s));
            }
            tell(News::Power(event))
        });
        others.extend(works(started).map(|h| Box::new(h) as Box<dyn Any>));
    }
    if wants(Place::Device) || c.allow_connectivity_when_locked {
        let (feed, tell) = (feed.clone(), tell.clone());
        let low = c.low_connect_battery_threshold / 100.;
        let known = Mutex::new(BTreeMap::new());
        services.devices = works(devices::start(low, move |event| {
            let Ok(mut known) = known.lock() else {
                return false;
            };
            feed.set(Place::Device, device(&mut known, event.clone()));
            tell(News::Device(event))
        }));
    }
    // A focus keeps other events away too, so it is always asked for.
    let (place, say) = (feed.clone(), tell.clone());
    services.focus = works(focus::start(move |event| {
        let on = match event {
            focus::Event::State(on) => on.unwrap_or_default(),
            focus::Event::Changed(on) => on,
        };
        let widget = on.then(|| Widget::Focus {
            icon: Icon::Moon,
            name: tr!("lock-focus"),
        });
        place.set(Place::Focus, widget);
        say(News::Focus(event))
    }));
    services.audio = works(audio::start(move |event| tell(News::Sound(event))));

    if wants(Place::Event) {
        let feed = feed.clone();
        let started = calendar::start(Zoned::now().date(), 2, move |state| {
            feed.set(Place::Event, event(&state.events, Timestamp::now()))
        });
        others.extend(works(started).map(|h| Box::new(h) as Box<dyn Any>));
    }
    if wants(Place::Weather)
        && let Some((provider, at)) = weather::chosen(c)
    {
        let (feed, style) = (feed.clone(), c.weather_style);
        let started = weather::start(provider, at, move |update| {
            let widget = match update {
                weather::Update::Weather(w) => sky(&w, style, SystemTime::now()),
                weather::Update::Expired => None,
                weather::Update::Problem(_) => return true,
            };
            feed.set(Place::Weather, widget)
        });
        others.extend(works(started).map(|h| {
            h.want(Some(WEATHER_AGE));
            Box::new(h) as Box<dyn Any>
        }));
    }
    services
}

fn battery(s: &power::State) -> Option<Widget> {
    let left = s.remaining.filter(|_| s.charger)?;
    Some(Widget::Battery {
        minutes: (left.as_secs() / 60) as u32,
    })
}

/// The headphones that connected last.
fn device(known: &mut BTreeMap<String, Device>, event: devices::Event) -> Option<Widget> {
    match event {
        devices::Event::Disconnected(d) => drop(known.remove(&d.address)),
        devices::Event::Changed(d)
        | devices::Event::Connected(d)
        | devices::Event::Output(d)
        | devices::Event::LowBattery(d) => drop(known.insert(d.address.clone(), d)),
    }
    let pods = known.values().find(|d| d.kind.is_airpods());
    let other = || known.values().find(|d| d.kind == devices::Kind::Headphones);
    pods.or_else(other).map(|d| Widget::Device {
        icon: if d.kind.is_airpods() {
            Icon::Earbuds
        } else {
            Icon::Headphones
        },
        percent: d.battery.map(|b| (b * 100.).round() as u8),
    })
}

fn event(events: &[calendar::Event], now: Timestamp) -> Option<Widget> {
    events
        .iter()
        .filter(|e| !e.all_day && e.start > now && e.start < now + SOON)
        .filter(|e| e.response != Some(calendar::Response::Declined))
        .min_by_key(|e| e.start)
        .map(|e| Widget::Event {
            start: Clock::of(e.start.as_second()).time,
            title: e.title.clone(),
        })
}

fn sky(w: &weather::Weather, style: WeatherStyle, now: SystemTime) -> Option<Widget> {
    use weather::Condition;
    Some(match style {
        WeatherStyle::Precipitation => Widget::Umbrella { chance: w.rain },
        WeatherStyle::Sun => {
            let (turns, rises) = w.next_turn(now)?;
            let seconds = turns.duration_since(SystemTime::UNIX_EPOCH).ok()?;
            Widget::Sun {
                rises,
                time: Clock::of(seconds.as_secs() as i64).time,
            }
        }
        WeatherStyle::Conditions => Widget::Weather {
            sky: match w.condition {
                Condition::Clear | Condition::MostlyClear => Sky::Clear,
                Condition::PartlyCloudy => Sky::PartlyCloudy,
                Condition::Cloudy | Condition::Unknown => Sky::Cloudy,
                Condition::Foggy => Sky::Fog,
                Condition::Drizzle | Condition::Rain | Condition::HeavyRain => Sky::Rain,
                Condition::Sleet | Condition::Snow => Sky::Snow,
                Condition::Thunderstorms => Sky::Storm,
            },
            night: !w.is_day(now),
            degrees: w.temperature.round() as i32,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn keeps_the_order_and_says_only_what_is_new() {
        let (say, hear) = channel();
        let say = Mutex::new(say);
        let feed = Feed::new(&[Place::Focus, Place::Battery], move |w| {
            say.lock().unwrap().send(w).is_ok()
        });
        let battery = Widget::Battery { minutes: 50 };
        let focus = Widget::Focus {
            icon: Icon::Moon,
            name: "x".into(),
        };
        feed.set(Place::Battery, Some(battery.clone()));
        feed.set(Place::Battery, Some(battery.clone()));
        feed.set(Place::Focus, Some(focus.clone()));
        feed.set(Place::Battery, None);
        let all: Vec<_> = hear.try_iter().collect();
        assert_eq!(
            all,
            [
                vec![battery.clone()],
                vec![focus.clone(), battery],
                vec![focus]
            ]
        );
        drop(hear);
        assert!(!feed.set(Place::Focus, None));
    }
}
