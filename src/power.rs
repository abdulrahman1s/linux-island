//! The battery and the charger (UPower), and the low power mode (power-profiles-daemon).
//!
//! One thread sleeps until the system bus or a deadline wakes it.

use std::{
    collections::HashMap,
    num::NonZero,
    pin::Pin,
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    task::{Context, Poll, Wake, Waker},
    thread::{self, Thread},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use zbus::{
    Connection, MessageStream, OwnedObjectPath, OwnedVariant, Variant,
    connection::Builder,
    export::{futures_core::Stream, serde::Serialize},
    message::{Message, Type},
};

pub(crate) const BUS: &str = "org.freedesktop.DBus";
pub(crate) const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const DEVICE: &str = "org.freedesktop.UPower.Device";
/// All batteries together.
const DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";

/// The notification waits this long for the charger, and then comes in any case.
const CHARGER_DELAY: Duration = Duration::from_millis(200);
/// A service that hangs must not hold up the others for long.
const GIVE_UP: Duration = Duration::from_secs(1);
/// UPower has its name before it has found the battery and the chargers.
const SETTLE: Duration = Duration::from_secs(2);

/// For the widgets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// 0 to 1. `None` without a battery, and then there are no battery events either.
    pub level: Option<f64>,
    /// Plugged in, even if the battery is full.
    pub charger: bool,
    pub low_power: bool,
    /// Until full with a charger, until empty without. In whole minutes.
    pub remaining: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Comes before the other events of the same change, and is the only one at the start.
    State(State),
    ChargerConnected,
    ChargerDisconnected,
    /// Once until a charger is connected again.
    LowBattery,
    LowPower(bool),
}

enum Order {
    Threshold(f64),
    Stop,
}

/// Ends the thread when dropped.
pub struct Handle {
    orders: Sender<Order>,
    thread: Thread,
}

impl Handle {
    /// The level, 0 to 1, from which on the battery is low.
    pub fn set_threshold(&self, threshold: f64) {
        self.order(Order::Threshold(threshold));
    }

    fn order(&self, order: Order) {
        // Fails only if the thread has ended.
        let _ = self.orders.send(order);
        self.thread.unpark();
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.order(Order::Stop);
    }
}

/// Calls `changed` in a thread for each event, until it returns `false`.
pub fn start(threshold: f64, changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let bus = Bus::system()?;
    let (orders, receiver) = channel();
    let thread = thread::Builder::new()
        .name("power".into())
        .spawn(move || {
            Service {
                bus,
                changed: Box::new(changed),
                threshold,
                battery: Properties::new(),
                chargers: HashMap::new(),
                profile: None,
                rules: Rules::default(),
                state: None,
                quiet_until: None,
                charger_at: None,
                alive: true,
            }
            .run(&receiver);
        })?
        .thread()
        .clone();
    Ok(Handle { orders, thread })
}

/// What was already said.
#[derive(Debug, Default)]
struct Rules {
    /// The low battery was shown since the last charger.
    warned: bool,
}

impl Rules {
    /// Silent, but a battery that is low already is not news later.
    fn begin(&mut self, new: &State, threshold: f64) {
        self.warned = new.level.is_some_and(|l| l <= threshold) && !new.charger;
    }

    fn change(&mut self, old: &State, new: &State, threshold: f64, quiet: bool) -> Vec<Event> {
        let mut events = Vec::new();
        if quiet || old.level.is_none() {
            self.begin(new, threshold);
        } else if let Some(level) = new.level {
            if level <= threshold && !new.charger && !self.warned {
                self.warned = true;
                events.push(Event::LowBattery);
            }
            if new.charger && !old.charger {
                self.warned = false;
                events.push(Event::ChargerConnected);
            }
            if !new.charger && old.charger {
                events.insert(0, Event::ChargerDisconnected);
            }
        }
        if new.low_power != old.low_power {
            events.push(Event::LowPower(new.low_power));
        }
        events
    }
}

struct Service {
    bus: Bus,
    changed: Box<dyn Fn(Event) -> bool + Send>,
    threshold: f64,
    battery: Properties,
    /// By path, whether it gives power. A computer can have one for each socket.
    chargers: HashMap<String, bool>,
    profile: Option<String>,
    rules: Rules,
    /// `None` until the first answers.
    state: Option<State>,
    /// What UPower says after a restart is a new start, not a change.
    quiet_until: Option<Instant>,
    charger_at: Option<Instant>,
    alive: bool,
}

impl Service {
    fn run(mut self, orders: &Receiver<Order>) {
        for name in [UPOWER, PROFILES] {
            self.bus.watch_owner(name);
        }
        self.bus.watch(&format!(
            "type='signal',sender='{UPOWER}',path='{UPOWER_PATH}',interface='{UPOWER}'"
        ));
        self.bus.watch(&changes(UPOWER, DISPLAY, DEVICE));
        self.bus.watch(&changes(PROFILES, PROFILES_PATH, PROFILES));
        self.read_profile();
        self.read_devices();
        self.publish();
        while self.alive {
            while let Ok(order) = orders.try_recv() {
                match order {
                    Order::Threshold(t) => {
                        self.threshold = t;
                        self.publish();
                    }
                    Order::Stop => return,
                }
            }
            match self.bus.poll() {
                Poll::Ready(Some(m)) => {
                    self.message(&m);
                    continue;
                }
                Poll::Ready(None) => return,
                Poll::Pending => {}
            }
            if self.charger_at.is_some_and(|t| t <= Instant::now()) {
                self.charger_at = None;
                self.send(Event::ChargerConnected);
                continue;
            }
            sleep(self.charger_at);
        }
    }

    fn message(&mut self, m: &Message) {
        let header = m.header();
        let member = header.member().map(|m| m.as_str()).unwrap_or_default();
        let path = header.path().map(|p| p.as_str()).unwrap_or_default();
        match member {
            "NameOwnerChanged" => {
                let Some((name, there)) = owner(m) else {
                    return;
                };
                if name == PROFILES {
                    // While it restarts, the mode stays what it was.
                    if there {
                        self.read_profile();
                    }
                } else if name == UPOWER {
                    self.quiet_until = Some(Instant::now() + SETTLE);
                    self.battery.clear();
                    self.chargers.clear();
                    if there {
                        self.read_devices();
                    }
                }
            }
            "DeviceAdded" | "DeviceRemoved" => self.read_devices(),
            "PropertiesChanged" => {
                let body = m.body();
                let Ok((_, new, _)) = body.deserialize::<(String, Properties, Vec<String>)>()
                else {
                    return;
                };
                if path == PROFILES_PATH {
                    if let Some(p) = new.get("ActiveProfile").and_then(|v| string(v)) {
                        self.profile = Some(p.to_owned());
                    }
                } else if path == DISPLAY {
                    self.battery.extend(new);
                    if !self.battery.contains_key("Type") {
                        self.read_devices();
                    }
                } else if let (Some(charger), Some(online)) = (
                    self.chargers.get_mut(path),
                    new.get("Online").and_then(|v| boolean(v)),
                ) {
                    *charger = online;
                }
            }
            _ => return,
        }
        self.publish();
    }

    fn read_profile(&mut self) {
        let all = self.bus.properties(PROFILES, PROFILES_PATH, PROFILES);
        self.profile = all
            .ok()
            .and_then(|all| string(all.get("ActiveProfile")?).map(str::to_owned));
    }

    fn read_devices(&mut self) {
        let reply = self
            .bus
            .call(UPOWER, UPOWER_PATH, UPOWER, "EnumerateDevices", &());
        let paths = reply.and_then(|m| m.body().deserialize::<Vec<OwnedObjectPath>>());
        let Ok(paths) = paths else { return };
        self.battery = self
            .bus
            .properties(UPOWER, DISPLAY, DEVICE)
            .unwrap_or_default();
        let gone = |path: &String| !paths.iter().any(|p| p.as_str() == path);
        for (path, _) in self.chargers.extract_if(|path, _| gone(path)) {
            self.bus.unwatch(&changes(UPOWER, &path, DEVICE));
        }
        for path in paths.iter().map(|p| p.as_str()) {
            if self.chargers.contains_key(path) {
                continue;
            }
            // Before reading, so that no change is lost in between.
            let rule = changes(UPOWER, path, DEVICE);
            self.bus.watch(&rule);
            let all = self.bus.properties(UPOWER, path, DEVICE);
            let all = all.unwrap_or_default();
            if all.get("Type").and_then(|v| number(v)) == Some(1.) {
                let online = all.get("Online").and_then(|v| boolean(v));
                self.chargers
                    .insert(path.to_owned(), online.unwrap_or(false));
            } else {
                self.bus.unwatch(&rule);
            }
        }
    }

    fn publish(&mut self) {
        // Without an answer from UPower the low power mode is still worth knowing.
        let new = State {
            low_power: self.profile.as_deref() == Some("power-saver"),
            ..battery(&self.battery, &self.chargers)
        };
        let events = match &self.state {
            None => {
                self.rules.begin(&new, self.threshold);
                Vec::new()
            }
            Some(old) => {
                let quiet = self.quiet_until.is_some_and(|t| Instant::now() < t);
                self.rules.change(old, &new, self.threshold, quiet)
            }
        };
        if self.state.as_ref() != Some(&new) {
            self.state = Some(new.clone());
            self.send(Event::State(new));
        }
        for event in events {
            if event == Event::ChargerConnected {
                self.charger_at = Some(Instant::now() + CHARGER_DELAY);
            } else {
                self.send(event);
            }
        }
    }

    fn send(&mut self, event: Event) {
        self.alive = self.alive && (self.changed)(event);
    }
}

fn battery(all: &Properties, chargers: &HashMap<String, bool>) -> State {
    let number = |key: &str| all.get(key).and_then(|v| number(v));
    // Some drivers have no device for the charger. 1 is charging, 4 is full, 5 waits to charge.
    let charger = if chargers.is_empty() {
        matches!(number("State"), Some(1. | 4. | 5.))
    } else {
        chargers.values().any(|&on| on)
    };
    // 2 is a battery. The display device exists without one, too.
    let present = all.get("IsPresent").and_then(|v| boolean(v)) == Some(true);
    if !present || number("Type") != Some(2.) {
        return State {
            charger,
            ..State::default()
        };
    }
    let time = number(if charger { "TimeToFull" } else { "TimeToEmpty" });
    State {
        level: number("Percentage").map(|p| (p.round() / 100.).clamp(0., 1.)),
        charger,
        low_power: false,
        remaining: time
            .map(|s| (s / 60.).round() as u64 * 60)
            .filter(|&s| s > 0)
            .map(Duration::from_secs),
    }
}

// What power, devices and focus have in common.

pub(crate) type Properties = HashMap<String, OwnedVariant>;

/// A connection for a thread that waits for signals and now and then asks something.
pub(crate) struct Bus {
    connection: Connection,
    stream: MessageStream,
    /// Of the thread that polls.
    waker: Option<Waker>,
}

impl Bus {
    pub(crate) fn system() -> Result<Self> {
        Self::new(Builder::system()).context("no system bus")
    }

    pub(crate) fn session() -> Result<Self> {
        Self::new(Builder::session()).context("no session bus")
    }

    fn new(builder: Builder<'_>) -> Result<Self> {
        let connection = zbus::block_on(builder.method_timeout(GIVE_UP).build())?;
        let mut stream = MessageStream::from(&connection);
        // While the thread asks something, nobody takes the signals out. If they filled the
        // queue, the answer could not come in.
        stream.set_max_queued(NonZero::new(1024).unwrap());
        Ok(Self {
            connection,
            stream,
            waker: None,
        })
    }

    pub(crate) fn watch(&self, rule: &str) {
        self.rule("AddMatch", rule);
    }

    pub(crate) fn unwatch(&self, rule: &str) {
        self.rule("RemoveMatch", rule);
    }

    fn rule(&self, method: &str, rule: &str) {
        // Fails only if the connection is gone, which `poll` finds out.
        let _ = self.call(BUS, "/org/freedesktop/DBus", BUS, method, &rule);
    }

    /// For when a service starts and stops: see `owner`.
    pub(crate) fn watch_owner(&self, name: &str) {
        self.watch(&format!(
            "type='signal',sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',arg0='{name}'"
        ));
    }

    pub(crate) fn call(
        &self,
        to: &str,
        path: &str,
        interface: &str,
        method: &str,
        body: &(impl Serialize + zbus::DynamicType),
    ) -> zbus::Result<Message> {
        zbus::block_on(
            self.connection
                .call_method(Some(to), path, Some(interface), method, body),
        )
    }

    pub(crate) fn properties(
        &self,
        to: &str,
        path: &str,
        interface: &str,
    ) -> zbus::Result<Properties> {
        self.call(to, path, PROPERTIES, "GetAll", &interface)?
            .body()
            .deserialize()
    }

    /// The next signal. `Pending` has arranged that one wakes this thread, `None` is the end of
    /// the connection.
    pub(crate) fn poll(&mut self) -> Poll<Option<Message>> {
        let unpark = || Waker::from(Arc::new(Unpark(thread::current())));
        let waker = self.waker.get_or_insert_with(unpark);
        let mut context = Context::from_waker(waker);
        loop {
            match Pin::new(&mut self.stream).poll_next(&mut context) {
                Poll::Ready(Some(Ok(m))) if m.message_type() == Type::Signal => {
                    return Poll::Ready(Some(m));
                }
                Poll::Ready(Some(_)) => {}
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Until something unparks the thread. Nothing may have been asked on a bus since the last look
/// at the orders, as waiting for the answer uses up the same wake-up.
pub(crate) fn sleep(until: Option<Instant>) {
    match until {
        Some(t) => thread::park_timeout(t.saturating_duration_since(Instant::now())),
        None => thread::park(),
    }
}

/// The rule for the properties of one object.
pub(crate) fn changes(sender: &str, path: &str, interface: &str) -> String {
    format!(
        "type='signal',sender='{sender}',path='{path}',interface='{PROPERTIES}',\
         member='PropertiesChanged',arg0='{interface}'"
    )
}

/// The name in a NameOwnerChanged, and whether it has an owner now.
pub(crate) fn owner(m: &Message) -> Option<(String, bool)> {
    let (name, _, new) = m.body().deserialize::<(String, String, String)>().ok()?;
    Some((name, !new.is_empty()))
}

fn plain<'a, 'v>(mut v: &'a Variant<'v>) -> &'a Variant<'v> {
    while let Variant::Variant(inner) = v {
        v = inner;
    }
    v
}

pub(crate) fn string<'a>(v: &'a Variant<'_>) -> Option<&'a str> {
    match plain(v) {
        Variant::Str(s) => Some(s.as_str()),
        Variant::ObjectPath(p) => Some(p.as_str()),
        _ => None,
    }
}

pub(crate) fn number(v: &Variant<'_>) -> Option<f64> {
    Some(match *plain(v) {
        Variant::U8(n) => n.into(),
        Variant::I16(n) => n.into(),
        Variant::U16(n) => n.into(),
        Variant::I32(n) => n.into(),
        Variant::U32(n) => n.into(),
        Variant::I64(n) => n as f64,
        Variant::U64(n) => n as f64,
        Variant::F64(n) if n.is_finite() => n,
        _ => return None,
    })
}

pub(crate) fn boolean(v: &Variant<'_>) -> Option<bool> {
    match *plain(v) {
        Variant::Bool(b) => Some(b),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(level: f64, charger: bool) -> State {
        State {
            level: Some(level),
            charger,
            ..State::default()
        }
    }

    /// The events of a day, from a list of levels and whether there is a charger.
    fn day(states: &[(f64, bool)]) -> Vec<Vec<Event>> {
        let mut rules = Rules::default();
        rules.begin(&at(states[0].0, states[0].1), 0.1);
        states
            .windows(2)
            .map(|w| rules.change(&at(w[0].0, w[0].1), &at(w[1].0, w[1].1), 0.1, false))
            .collect()
    }

    #[test]
    fn warns_once_per_discharge() {
        use Event::*;
        let events = day(&[
            (0.11, false),
            (0.10, false),
            (0.12, false),
            (0.09, false),
            (0.09, true),
            (0.09, false),
            (0.08, false),
        ]);
        let expected = [
            vec![LowBattery],
            vec![],
            vec![],
            vec![ChargerConnected],
            vec![ChargerDisconnected, LowBattery],
            vec![],
        ];
        assert_eq!(events, expected);
    }

    #[test]
    fn starts_silently_with_a_low_battery() {
        assert_eq!(day(&[(0.05, false), (0.04, false)]), [vec![]]);
        let events = day(&[(0.05, true), (0.05, false)]);
        assert_eq!(
            events,
            [vec![Event::ChargerDisconnected, Event::LowBattery]]
        );
    }

    #[test]
    fn no_battery_has_no_battery_events() {
        let all = Properties::from([
            ("IsPresent".into(), false.into()),
            ("Type".into(), 0_u32.into()),
            ("Percentage".into(), 0_f64.into()),
        ]);
        let one = |on| HashMap::from([("ac".into(), on)]);
        let (off, on) = (battery(&all, &one(false)), battery(&all, &one(true)));
        assert_eq!(off.level, None);
        assert_eq!(Rules::default().change(&off, &on, 0.1, false), []);
        let low = State {
            low_power: true,
            ..off.clone()
        };
        let events = Rules::default().change(&off, &low, 0.1, false);
        assert_eq!(events, [Event::LowPower(true)]);
    }

    /// Runs itself again on a bus of its own, so that it never touches the profile of the user.
    #[test]
    fn follows_the_profile_on_a_private_bus() {
        const INSIDE: &str = "LINUX_ISLAND_TEST_BUS";
        if std::env::var_os(INSIDE).is_some() {
            return on_private_bus();
        }
        let run = std::process::Command::new("dbus-run-session")
            .args(["--", "sh", "-c"])
            .arg("DBUS_SYSTEM_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS exec \"$@\"")
            .arg("sh")
            .arg(std::env::current_exe().unwrap())
            .args(["follows_the_profile_on_a_private_bus", "--nocapture"])
            .env(INSIDE, "1")
            .status();
        match run {
            Ok(status) => assert!(status.success()),
            Err(e) => eprintln!("skipped, no dbus-run-session: {e}"),
        }
    }

    fn on_private_bus() {
        let (ready, started) = channel();
        // It says `balanced` to all questions. Changes come as signals.
        thread::spawn(move || {
            zbus::block_on(async {
                let c = Connection::session().await.unwrap();
                let mut stream = MessageStream::from(&c);
                c.request_name(PROFILES).await.unwrap();
                ready.send(c.clone()).unwrap();
                while let Some(Ok(m)) =
                    std::future::poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await
                {
                    if m.message_type() == Type::MethodCall {
                        let all = HashMap::from([("ActiveProfile", Variant::from("balanced"))]);
                        c.reply(&m.header(), &all).await.unwrap();
                    }
                }
            });
        });
        let service = started.recv().unwrap();
        let choose = |profile: &str| {
            let new = HashMap::from([("ActiveProfile", Variant::from(profile))]);
            let body = (PROFILES, new, Vec::<String>::new());
            let none = None::<&str>;
            zbus::block_on(service.emit_signal(
                none,
                PROFILES_PATH,
                PROPERTIES,
                "PropertiesChanged",
                &body,
            ))
            .unwrap();
        };
        let (sender, got) = channel();
        let _handle = start(0.1, move |event| sender.send(event).is_ok()).unwrap();
        let next = || got.recv_timeout(Duration::from_secs(5)).unwrap();
        let state = |low_power| {
            Event::State(State {
                low_power,
                ..State::default()
            })
        };
        assert_eq!(next(), state(false));
        for (profile, on) in [("power-saver", true), ("performance", false)] {
            choose(profile);
            assert_eq!([next(), next()], [state(on), Event::LowPower(on)]);
        }
        // Another one that does not save is no news.
        choose("balanced");
        assert!(got.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn reads_the_battery() {
        let mut all = Properties::from([
            ("IsPresent".into(), true.into()),
            ("Type".into(), 2_u32.into()),
            ("State".into(), 2_u32.into()),
            ("Percentage".into(), 57.6_f64.into()),
            ("TimeToEmpty".into(), 5_430_i64.into()),
            ("TimeToFull".into(), 0_i64.into()),
        ]);
        let state = battery(&all, &HashMap::new());
        assert_eq!((state.level, state.charger), (Some(0.58), false));
        assert_eq!(state.remaining, Some(Duration::from_secs(91 * 60)));
        // Full, and the time is not known.
        all.insert("State".into(), 4_u32.into());
        let state = battery(&all, &HashMap::new());
        assert_eq!((state.charger, state.remaining), (true, None));
    }
}
