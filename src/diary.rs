//! What the events of the calendar mean for the island at a moment: which one is shown, what is
//! news, and when to look again.

use crate::agenda::{Item, Live};
use crate::calendar::{self, Dismissed, Event, News, Settings};
use crate::config::{CalendarShown, Config};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};

#[derive(Default)]
pub struct Diary {
    events: Vec<Event>,
    settings: Settings,
    dismissed: Dismissed,
    /// What was shown: an event and if it ran.
    shown: Option<(Event, bool)>,
    /// The event whose way was announced.
    left_for: Option<(String, Timestamp)>,
    /// The next full hour.
    hour: Option<Timestamp>,
}

#[derive(Debug, Default)]
pub struct Step {
    pub live: Option<Live>,
    pub news: Option<News>,
    /// Time to leave: how long the way may take, in seconds.
    pub leave: Option<f64>,
    pub chime: bool,
    /// Look again then.
    pub wake: Option<Timestamp>,
}

impl Diary {
    pub fn configure(&mut self, c: &Config) {
        let minutes = |m: f64| SignedDuration::from_secs_f64(m * 60.);
        let only_expanded = c
            .calendar_display_modes
            .iter()
            .filter(|(_, shown)| **shown == CalendarShown::Expanded)
            .map(|(id, _)| id);
        self.settings = Settings {
            before: minutes(c.time_before_event),
            hide_during: c.disable_activity_during_events,
            hidden_calendars: only_expanded
                .chain(&c.excluded_calendars)
                .cloned()
                .collect(),
            hourly_chime: c.play_hourly_chime,
            time_to_leave: c.notify_when_time_to_leave,
            leave_buffer: minutes(c.time_to_leave_buffer),
            leave_duration: SignedDuration::from_secs_f64(c.time_to_leave_duration),
        };
    }

    pub fn set_events(&mut self, events: Vec<Event>, now: Timestamp) {
        self.dismissed.clean(&events, now);
        self.events = events;
    }

    /// For the expanded view.
    pub fn items(&self, c: &Config) -> Vec<Item> {
        let hidden = |id: &String| {
            c.excluded_calendars.contains(id)
                || c.calendar_display_modes.get(id) == Some(&CalendarShown::LiveActivity)
        };
        self.events
            .iter()
            .filter(|e| !hidden(&e.calendar.id))
            .map(Item::from)
            .collect()
    }

    pub fn event(&self, id: &str) -> Option<&Event> {
        self.events.iter().find(|e| e.id == id)
    }

    /// The one that is shown goes until it changes.
    pub fn dismiss(&mut self) {
        if let Some((event, _)) = self.shown.take() {
            self.dismissed.add(&event);
        }
    }

    pub fn undo(&mut self) {
        self.dismissed.undo();
    }

    pub fn step(&mut self, now: Timestamp) -> Step {
        let zone = TimeZone::system();
        let activity = calendar::activity(&self.events, now, &self.settings, &self.dismissed);
        let old = self
            .shown
            .as_ref()
            .map(|(event, running)| calendar::Activity {
                event,
                running: *running,
                left: 0.,
                progress: 0.,
            });
        let news = calendar::news(old.as_ref(), activity.as_ref());
        let leave = calendar::leave(&self.events, now, &self.settings, &self.dismissed)
            .filter(|l| l.at <= now)
            .map(|l| (l.event.id.clone(), l.event.start))
            .filter(|mark| self.left_for.as_ref() != Some(mark));
        let chime = self.hour.is_some_and(|hour| {
            // Not for one that was slept through.
            hour <= now && now.duration_since(hour) < SignedDuration::from_secs(5)
        });
        let step = Step {
            live: activity.map(Live::from),
            news,
            leave: leave
                .as_ref()
                .map(|_| self.settings.leave_buffer.as_secs_f64()),
            chime,
            wake: calendar::next_change(&self.events, now, &self.settings, &self.dismissed, &zone),
        };
        self.shown = activity.map(|a| (a.event.clone(), a.running));
        if leave.is_some() {
            self.left_for = leave;
        }
        self.hour = self
            .settings
            .hourly_chime
            .then(|| calendar::next_hour(now, &zone))
            .flatten();
        step
    }
}
