//! Bluetooth devices that come and go, and their batteries (BlueZ and librepods).
//!
//! BlueZ announces the signal strength of every stranger in the street, several times a second
//! while something scans. So there are rules only for the devices of the user, and no general one.
//!
//! The levels of AirPods come from the state file of librepods, if it runs: see `watch_file`.

use std::{
    collections::HashMap,
    io::{PipeReader, PipeWriter, pipe},
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    task::Poll,
    thread::{self, Thread},
};

use anyhow::Result;
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::inotify,
};
use zbus::{OwnedObjectPath, message::Message};

use crate::power::{
    BUS, Bus, PROPERTIES, Properties, boolean, changes, number, owner, sleep, string,
};

const BLUEZ: &str = "org.bluez";
const OBJECTS: &str = "org.freedesktop.DBus.ObjectManager";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const UPOWER: &str = "org.freedesktop.UPower";
const MAX_NAME: usize = 100;
const MAX_FILE: u64 = 64 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    AirPods,
    AirPods2,
    AirPods3,
    AirPods4,
    AirPodsPro,
    AirPodsPro2,
    AirPodsPro3,
    AirPodsMax,
    AirPodsMax2,
    Earbuds,
    Headphones,
    Speaker,
    Mouse,
    Keyboard,
    Controller,
    Watch,
    Phone,
    Computer,
    Other,
}

impl Kind {
    pub fn is_airpods(self) -> bool {
        use Kind::*;
        matches!(
            self,
            AirPods
                | AirPods2
                | AirPods3
                | AirPods4
                | AirPodsPro
                | AirPodsPro2
                | AirPodsPro3
                | AirPodsMax
                | AirPodsMax2
        )
    }

    fn read(all: &Properties) -> Self {
        let text = |key: &str| all.get(key).and_then(|v| string(v)).unwrap_or_default();
        let number = |key: &str| all.get(key).and_then(|v| number(v)).unwrap_or(0.) as u32;
        airpods(text("Modalias"))
            .or_else(|| by_appearance(number("Appearance")))
            .or_else(|| by_class(number("Class"), text("Alias")))
            .or_else(|| by_icon(text("Icon")))
            .unwrap_or(Self::Other)
    }
}

/// From vendor and product, as in `bluetooth:v004Cp2014d0101`.
fn airpods(modalias: &str) -> Option<Kind> {
    let product = modalias.strip_prefix("bluetooth:v004Cp")?.get(..4)?;
    Some(match &*product.to_ascii_lowercase() {
        "2002" => Kind::AirPods,
        "200f" => Kind::AirPods2,
        "2013" => Kind::AirPods3,
        "2019" | "201b" => Kind::AirPods4,
        "200e" => Kind::AirPodsPro,
        "2014" | "2024" => Kind::AirPodsPro2,
        "2027" => Kind::AirPodsPro3,
        "200a" => Kind::AirPodsMax,
        "201f" | "202d" => Kind::AirPodsMax2,
        _ => return None,
    })
}

/// What a low energy device says: the category in the upper ten bits, then the kind in it.
fn by_appearance(appearance: u32) -> Option<Kind> {
    Some(match (appearance >> 6, appearance & 63) {
        (1, _) => Kind::Phone,
        (2, _) => Kind::Computer,
        (3, _) => Kind::Watch,
        (15, 1) => Kind::Keyboard,
        (15, 2) => Kind::Mouse,
        (15, 3 | 4) => Kind::Controller,
        (33, _) => Kind::Speaker,
        (37, 1) => Kind::Earbuds,
        (37, _) => Kind::Headphones,
        _ => return None,
    })
}

/// The class of device of classic Bluetooth.
fn by_class(class: u32, name: &str) -> Option<Kind> {
    let (major, minor) = (class >> 8 & 31, class >> 2 & 63);
    Some(match (major, minor) {
        (1, _) => Kind::Computer,
        (2, _) => Kind::Phone,
        // There is no class for earbuds.
        (4, 1 | 2 | 6) if name.to_lowercase().contains("buds") => Kind::Earbuds,
        (4, 1 | 2 | 6) => Kind::Headphones,
        (4, 5 | 7 | 8 | 10) => Kind::Speaker,
        (5, _) if matches!(minor & 15, 1 | 2) => Kind::Controller,
        (5, _) if minor & 16 != 0 => Kind::Keyboard,
        (5, _) if minor & 32 != 0 => Kind::Mouse,
        (7, 1) => Kind::Watch,
        _ => return None,
    })
}

fn by_icon(icon: &str) -> Option<Kind> {
    Some(match icon {
        "audio-headphones" | "audio-headset" => Kind::Headphones,
        "audio-card" | "audio-speakers" => Kind::Speaker,
        "input-mouse" | "input-tablet" => Kind::Mouse,
        "input-keyboard" => Kind::Keyboard,
        "input-gaming" => Kind::Controller,
        "phone" => Kind::Phone,
        "computer" => Kind::Computer,
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// As in `AA:BB:CC:DD:EE:FF`.
    pub address: String,
    pub name: String,
    pub kind: Kind,
    /// 0 to 1, of the emptier earbud. `None` if unknown: it can follow later, or never.
    pub battery: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Connected already at the start, or the name, kind or battery is new.
    Changed(Device),
    Connected(Device),
    Disconnected(Device),
    /// The sound goes to this device now.
    Output(Device),
    /// The battery fell to the threshold while connected.
    LowBattery(Device),
}

enum Order {
    Threshold(f64),
    Output(Option<String>),
    Pods(Option<Pods>),
    Stop,
}

/// Ends the thread when dropped.
pub struct Handle {
    orders: Sender<Order>,
    thread: Thread,
    /// Its other end tells the thread of the file that this is gone.
    _file: Option<PipeWriter>,
}

impl Handle {
    /// The level, 0 to 1, from which on a battery is low.
    pub fn set_threshold(&self, threshold: f64) {
        self.order(Order::Threshold(threshold));
    }

    /// The name of the default sink in PipeWire, whenever it changes. The first is not news.
    pub fn set_output(&self, sink: &str) {
        self.order(Order::Output(address(sink)));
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

/// From `bluez_output.AA_BB_CC_DD_EE_FF.1`.
fn address(sink: &str) -> Option<String> {
    let rest = sink.strip_prefix("bluez_output.")?.get(..17)?;
    Some(rest.replace('_', ":").to_uppercase())
}

/// Calls `changed` in a thread for each event, until it returns `false`.
pub fn start(threshold: f64, changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let bus = Bus::system()?;
    let (orders, receiver) = channel();
    let thread = thread::Builder::new()
        .name("devices".into())
        .spawn(move || {
            Service {
                bus,
                changed: Box::new(changed),
                threshold,
                objects: HashMap::new(),
                known: HashMap::new(),
                pods: None,
                output: None,
                alive: true,
            }
            .run(&receiver);
        })?
        .thread()
        .clone();
    let file = state_folder().and_then(|folder| {
        let (reader, writer) = pipe().ok()?;
        let (orders, service) = (orders.clone(), thread.clone());
        let send = move |pods| {
            let sent = orders.send(Order::Pods(pods)).is_ok();
            service.unpark();
            sent
        };
        thread::Builder::new()
            .name("librepods".into())
            // If it fails there is no battery of AirPods, and the rest works.
            .spawn(move || watch_file(&folder, &reader, send))
            .ok()?;
        Some(writer)
    });
    Ok(Handle {
        orders,
        thread,
        _file: file,
    })
}

type Interfaces = HashMap<String, Properties>;

struct Known {
    device: Device,
    /// The battery was low, or it is not known whether it ever was not.
    warned: bool,
}

struct Service {
    bus: Bus,
    changed: Box<dyn Fn(Event) -> bool + Send>,
    threshold: f64,
    /// The paired devices by path, connected or not. Each has its rules on the bus.
    objects: HashMap<String, Interfaces>,
    /// The connected ones of them.
    known: HashMap<String, Known>,
    pods: Option<Pods>,
    /// `None` before the first answer. The address is `None` if it is not Bluetooth.
    output: Option<Option<String>>,
    alive: bool,
}

/// The rules for one device.
fn rules(path: &str) -> [String; 4] {
    let objects = |member: &str| {
        format!(
            "type='signal',sender='{BLUEZ}',interface='{OBJECTS}',member='{member}',\
             arg0path='{path}'"
        )
    };
    [
        changes(BLUEZ, path, DEVICE),
        changes(BLUEZ, path, BATTERY),
        objects("InterfacesAdded"),
        objects("InterfacesRemoved"),
    ]
}

impl Service {
    fn run(mut self, orders: &Receiver<Order>) {
        self.bus.watch_owner(BLUEZ);
        // Each of these is rare, and can mean that a device was paired just now. BlueZ itself
        // announces that in a way that cannot be told from the strangers.
        for interface in ["org.bluez.Adapter1", "org.bluez.MediaControl1"] {
            self.bus.watch(&format!(
                "type='signal',sender='{BLUEZ}',interface='{PROPERTIES}',\
                 member='PropertiesChanged',arg0='{interface}'"
            ));
        }
        self.bus.watch(&format!(
            "type='signal',sender='{UPOWER}',interface='{UPOWER}',member='DeviceAdded'"
        ));
        self.list();
        self.publish(true);
        while self.alive {
            while let Ok(order) = orders.try_recv() {
                match order {
                    Order::Threshold(t) => self.threshold = t,
                    Order::Output(address) => self.output(address),
                    Order::Pods(pods) => self.pods = pods,
                    Order::Stop => return,
                }
                self.publish(false);
            }
            match self.bus.poll() {
                Poll::Ready(Some(m)) => self.message(&m),
                Poll::Ready(None) => return,
                Poll::Pending => sleep(None),
            }
        }
    }

    fn message(&mut self, m: &Message) {
        let header = m.header();
        let member = header.member().map(|m| m.as_str()).unwrap_or_default();
        let path = header.path().map(|p| p.as_str()).unwrap_or_default();
        let body = m.body();
        match member {
            "NameOwnerChanged" => match owner(m) {
                Some((_, true)) => {
                    self.list();
                    // As at the start: they did not come just now.
                    self.publish(true);
                    return;
                }
                Some((_, false)) => {
                    for (path, _) in std::mem::take(&mut self.objects) {
                        self.forget(&path);
                    }
                }
                None => return,
            },
            "PropertiesChanged" => {
                let Some(interfaces) = self.objects.get_mut(path) else {
                    self.list();
                    self.publish(false);
                    return;
                };
                let Ok((interface, new, _)) =
                    body.deserialize::<(String, Properties, Vec<String>)>()
                else {
                    return;
                };
                // The battery of a device that is gone must not come back.
                if let Some(all) = interfaces.get_mut(&interface) {
                    all.extend(new);
                }
            }
            "InterfacesAdded" => {
                let Ok((path, new)) = body.deserialize::<(OwnedObjectPath, Interfaces)>() else {
                    return;
                };
                if let Some(interfaces) = self.objects.get_mut(path.as_str()) {
                    interfaces.extend(new);
                }
            }
            "InterfacesRemoved" => {
                let Ok((path, gone)) = body.deserialize::<(OwnedObjectPath, Vec<String>)>() else {
                    return;
                };
                if gone.iter().any(|i| i == DEVICE) {
                    self.objects.remove(path.as_str());
                    self.forget(path.as_str());
                } else if let Some(interfaces) = self.objects.get_mut(path.as_str()) {
                    interfaces.retain(|i, _| !gone.contains(i));
                }
            }
            // A device of UPower.
            _ => self.list(),
        }
        self.publish(false);
    }

    fn forget(&self, path: &str) {
        for rule in rules(path) {
            self.bus.unwatch(&rule);
        }
    }

    /// Reads all devices, and sets rules for those that were paired since the last time.
    fn list(&mut self) {
        loop {
            // The name has no owner if Bluetooth is off for good, and nothing must start it.
            let there = self
                .bus
                .call(BUS, "/org/freedesktop/DBus", BUS, "NameHasOwner", &BLUEZ)
                .and_then(|m| m.body().deserialize::<bool>());
            if !there.unwrap_or(false) {
                return;
            }
            let reply = self.bus.call(BLUEZ, "/", OBJECTS, "GetManagedObjects", &());
            let all = reply.and_then(|m| {
                m.body()
                    .deserialize::<HashMap<OwnedObjectPath, Interfaces>>()
            });
            let Ok(all) = all else { return };
            let mut new = false;
            for (path, interfaces) in all {
                let path = path.as_str();
                if let Some(old) = self.objects.get_mut(path) {
                    *old = interfaces;
                } else if interfaces.get(DEVICE).is_some_and(is_paired) {
                    for rule in rules(path) {
                        self.bus.watch(&rule);
                    }
                    self.objects.insert(path.to_owned(), interfaces);
                    new = true;
                }
            }
            if !new {
                return;
            }
            // Once more, for what changed before the rules were there.
        }
    }

    fn output(&mut self, address: Option<String>) {
        let old = self.output.replace(address);
        if old.is_none() || old == self.output {
            return;
        }
        let Some(Some(address)) = self.output.clone() else {
            return;
        };
        let find = |s: &Self| {
            let known = s.known.values().find(|k| k.device.address == address);
            known.map(|k| k.device.clone())
        };
        let mut device = find(self);
        if device.is_none() {
            // Paired just now.
            self.list();
            self.publish(false);
            device = find(self);
        }
        if let Some(device) = device {
            self.send(Event::Output(device));
        }
    }

    fn publish(&mut self, quiet: bool) {
        let connected: HashMap<_, _> = self
            .objects
            .iter()
            .filter_map(|(path, all)| Some((path, read(all)?)))
            .collect();
        let pods = self.pods.as_ref().filter(|p| p.connected);
        // librepods has one device, and says its name but not its address.
        let named = pods.and_then(|p| {
            let mut pods = connected.iter().filter(|(_, d)| d.kind.is_airpods());
            let first = pods.clone().next();
            let same = pods.find(|(_, d)| d.name == p.name);
            same.or(first).map(|(path, _)| (*path).clone())
        });
        let mut events = Vec::new();
        self.known.retain(|path, k| {
            let stays = connected.contains_key(path);
            if !stays {
                events.push(Event::Disconnected(k.device.clone()));
            }
            stays
        });
        for (path, mut device) in connected {
            if named.as_ref() == Some(path) {
                let level = pods.and_then(|p| p.level);
                device.battery = level.or(device.battery);
            }
            let Some(known) = self.known.get_mut(path) else {
                events.push(if quiet {
                    Event::Changed(device.clone())
                } else {
                    Event::Connected(device.clone())
                });
                // The notification for the connection shows the level, so it is not news.
                let warned = true;
                self.known.insert(path.clone(), Known { device, warned });
                continue;
            };
            let level = device.battery;
            if known.device != device {
                known.device = device.clone();
                events.push(Event::Changed(device.clone()));
            }
            let Some(level) = level else { continue };
            if level > self.threshold {
                known.warned = false;
            } else if !known.warned {
                known.warned = true;
                events.push(Event::LowBattery(device));
            }
        }
        for event in events {
            self.send(event);
        }
    }

    fn send(&mut self, event: Event) {
        self.alive = self.alive && (self.changed)(event);
    }
}

fn is(all: &Properties, key: &str) -> bool {
    all.get(key).and_then(|v| boolean(v)) == Some(true)
}

/// Programs also connect to strangers, to look what they are.
fn is_paired(all: &Properties) -> bool {
    is(all, "Paired") || is(all, "Trusted")
}

/// `None` if it is not connected.
fn read(interfaces: &Interfaces) -> Option<Device> {
    let all = interfaces.get(DEVICE)?;
    if !is(all, "Connected") || !is_paired(all) {
        return None;
    }
    let text = |key: &str| all.get(key).and_then(|v| string(v)).unwrap_or_default();
    let battery = interfaces
        .get(BATTERY)
        .and_then(|b| number(b.get("Percentage")?));
    Some(Device {
        address: text("Address").to_uppercase(),
        name: clean(text("Alias")),
        kind: Kind::read(all),
        // 0 is what devices say that do not know it.
        battery: battery
            .filter(|p| (1. ..=100.).contains(p))
            .map(|p| p / 100.),
    })
}

/// The name comes from the device.
fn clean(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    name.trim().to_owned()
}

/// What librepods knows about the AirPods.
#[derive(Clone, Debug, PartialEq)]
struct Pods {
    connected: bool,
    name: String,
    level: Option<f64>,
}

impl Pods {
    fn read(text: &str) -> Option<Self> {
        let all: serde_json::Value = serde_json::from_str(text).ok()?;
        // The case does not count.
        let levels = ["left", "right", "headset"].into_iter().filter_map(|part| {
            let part = &all[part];
            let level = part["level"].as_f64()?;
            (part["available"] == true && (1. ..=100.).contains(&level)).then_some(level / 100.)
        });
        Some(Self {
            connected: all["connected"] == true,
            name: clean(all["device_name"].as_str().unwrap_or_default()),
            level: levels.min_by(f64::total_cmp),
        })
    }
}

fn state_folder() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let state = var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(var("HOME")?).join(".local/state")))?;
    Some(state.join("librepods"))
}

/// Calls `send` for each state of librepods, until it returns `false` or `stop` closes.
///
/// librepods has no D-Bus interface and its socket only answers. But it writes a file, which it
/// replaces for each change and removes when it ends, and the kernel reports that.
fn watch_file(folder: &Path, stop: &PipeReader, send: impl Fn(Option<Pods>) -> bool) -> Option<()> {
    use inotify::{CreateFlags, WatchFlags};
    let events = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).ok()?;
    let mut last = None;
    loop {
        // The same folder again changes nothing. Before the first run of librepods it is not
        // there, and then its parent says when it comes.
        let changes = WatchFlags::MOVED_TO | WatchFlags::DELETE | WatchFlags::DELETE_SELF;
        if inotify::add_watch(&events, folder, changes | WatchFlags::ONLYDIR).is_err() {
            let parent = folder.parent()?;
            let new = WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::ONLYDIR;
            inotify::add_watch(&events, parent, new).ok()?;
            // It may have come in between.
            if folder.is_dir() {
                continue;
            }
        }
        let pods = read_file(&folder.join("status.json")).and_then(|t| Pods::read(&t));
        if pods != last {
            last.clone_from(&pods);
            if !send(pods) {
                return None;
            }
        }
        let mut waits = [
            PollFd::new(&events, PollFlags::IN),
            PollFd::new(stop, PollFlags::IN),
        ];
        match poll(&mut waits, None) {
            Ok(_) if !waits[1].revents().is_empty() => return None,
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(_) => return None,
        }
        let mut buffer = [std::mem::MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(&events, &mut buffer);
        // What exactly happened does not matter. It ends with an error when all are read.
        while reader.next().is_ok() {}
    }
}

fn read_file(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_FILE).read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant;

    fn kind(pairs: &[(&str, Variant<'static>)]) -> Kind {
        let all = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.try_clone().unwrap().try_into().unwrap()));
        Kind::read(&all.collect())
    }

    #[test]
    fn knows_the_kind() {
        let pods = ("Modalias", "bluetooth:v004Cp2024dB087".into());
        assert_eq!(kind(&[pods]), Kind::AirPodsPro2);
        // The same number from another maker, or another device of Apple.
        for other in [
            "bluetooth:v0075p2024d0001",
            "bluetooth:v004Cp026Cd0001",
            "x",
        ] {
            assert!(!kind(&[("Modalias", other.into())]).is_airpods());
        }
        for (class, expected) in [
            (0x24_0404_u32, Kind::Headphones),
            (0x24_0414, Kind::Speaker),
            (0x00_2540, Kind::Keyboard),
            (0x00_2580, Kind::Mouse),
            (0x00_2508, Kind::Controller),
            (0x5a_020c, Kind::Phone),
            (0x00_0704, Kind::Watch),
            (0, Kind::Other),
        ] {
            assert_eq!(kind(&[("Class", class.into())]), expected, "{class:x}");
        }
        let buds = [("Class", 0x24_0404_u32.into()), ("Alias", "Buds2".into())];
        assert_eq!(kind(&buds), Kind::Earbuds);
        assert_eq!(kind(&[("Appearance", 0x3c2_u16.into())]), Kind::Mouse);
        assert_eq!(kind(&[("Icon", "input-gaming".into())]), Kind::Controller);
    }

    #[test]
    fn reads_the_sink() {
        let name = "bluez_output.aa_BB_CC_00_11_22.1";
        assert_eq!(address(name).as_deref(), Some("AA:BB:CC:00:11:22"));
        assert_eq!(address("alsa_output.pci"), None);
        assert_eq!(address("bluez_output.AA"), None);
    }

    #[test]
    fn reads_librepods() {
        let text = r#"{"connected": true, "device_name": "Pods",
            "left": {"available": true, "level": 62}, "right": {"available": true, "level": 0},
            "case": {"available": true, "level": 5}, "headset": {"available": false, "level": 9}}"#;
        let pods = Pods::read(text).unwrap();
        assert_eq!((pods.connected, &*pods.name), (true, "Pods"));
        assert_eq!(pods.level, Some(0.62));
        assert_eq!(Pods::read("{}").unwrap().level, None);
        assert_eq!(Pods::read("{"), None);
    }
}
