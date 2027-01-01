//! The volume and the output device, from PipeWire through its PulseAudio socket.
//!
//! That protocol needs no C library, and its volume is the one that `wpctl` and the shells show.
//! One thread waits for the socket. A change only says that something is new, so the answer to one
//! question tells everything, and changes that come meanwhile need only one more question.

use std::{
    collections::HashMap,
    ffi::{CStr, CString},
    io::{BufRead, BufReader, ErrorKind, Read},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread::{self, Thread},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use pulseaudio::protocol::{
    self as pulse, CardInfo, ChannelVolume, Command as Call, CommandReply, GetCardInfo, Prop,
    Props, ServerInfo, SetDeviceMuteParams, SetDeviceVolumeParams, SinkInfo, SinkInfoList,
    SubscriptionEvent, SubscriptionEventFacility as Facility, SubscriptionEventType as EventType,
    SubscriptionMask, TagStructReader, Volume,
    port_info::{PortAvailable, PortType},
};

use crate::mpris::clean;

/// 1, as the protocol says it.
const FULL: f64 = 65536.;
const LOUDEST: f64 = 1.5;
/// A new device gets its own volume back a moment after it appears. Nobody has changed it then.
const SETTLE: Duration = Duration::from_millis(500);
/// How long after a command a change can be its result.
const ECHO: Duration = Duration::from_secs(1);
/// Without a server. Doubles up to the longest.
pub const RETRY: Duration = Duration::from_secs(1);
pub const LONGEST_RETRY: Duration = Duration::from_secs(60);
const LARGEST_MESSAGE: u32 = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Speakers,
    Headphones,
    Hdmi,
    DisplayPort,
    AirPods,
    AirPodsPro,
    AirPodsMax,
    BluetoothHeadphones,
    /// A speaker, a car or something unknown.
    Bluetooth,
    Usb,
    Other,
}

impl Kind {
    pub const fn is_bluetooth(self) -> bool {
        matches!(
            self,
            Self::AirPods
                | Self::AirPodsPro
                | Self::AirPodsMax
                | Self::BluetoothHeadphones
                | Self::Bluetooth
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// For `Command::Output`.
    pub id: String,
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Of the loudest channel, as `wpctl` shows it: 1 is 100 %, and it can be more.
    pub volume: f64,
    pub muted: bool,
    /// The default one. `None` if there is no device at all.
    pub output: Option<Output>,
    pub outputs: Vec<Output>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// The first state, also after the server was away.
    Start,
    /// Another default output, or other headphones or speakers on the same one. The volume is
    /// that of the new device.
    Device,
    /// Only the volume or mute.
    Volume,
    /// Only the list or a name.
    Outputs,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub what: What,
    /// A command of this program did it.
    pub own: bool,
    pub state: State,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// From 0 to 1.5. The balance stays.
    Volume(f64),
    Muted(bool),
    /// The `id` of the new default output.
    #[allow(dead_code, reason = "no view offers it yet")]
    Output(String),
}

/// What is known about a sink.
#[derive(Clone, Debug)]
struct Sink {
    output: Output,
    port: String,
    channels: Vec<u32>,
    muted: bool,
    unplugged: bool,
}

#[derive(Default)]
struct Shared {
    writer: Option<Writer>,
    /// The default one.
    sink: Option<Sink>,
    sent: Vec<(Command, Instant)>,
    stop: bool,
}

/// Ends the thread when dropped.
pub struct Handle {
    shared: Arc<Mutex<Shared>>,
    thread: Thread,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Handle {
    /// Does nothing without a server or a device.
    pub fn send(&self, command: Command) {
        let mut shared = lock(&self.shared);
        let Shared {
            writer: Some(writer),
            sink: Some(sink),
            sent,
            ..
        } = &mut *shared
        else {
            return;
        };
        let device_name = CString::new(sink.output.id.as_str()).ok();
        let call = match &command {
            Command::Volume(v) if v.is_finite() => Call::SetSinkVolume(SetDeviceVolumeParams {
                device_index: None,
                device_name,
                volume: scaled(&sink.channels, *v),
            }),
            Command::Volume(_) => return,
            Command::Muted(mute) => Call::SetSinkMute(SetDeviceMuteParams {
                device_index: None,
                device_name,
                mute: *mute,
            }),
            Command::Output(id) => match CString::new(id.as_str()) {
                Ok(id) => Call::SetDefaultSink(id),
                Err(_) => return,
            },
        };
        let now = Instant::now();
        sent.retain(|(_, at)| now - *at < ECHO);
        sent.push((command, now));
        // If it fails the thread notices that the server is gone.
        let _ = writer.send(&call);
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let mut shared = lock(&self.shared);
        shared.stop = true;
        if let Some(w) = &shared.writer {
            w.close();
        }
        self.thread.unpark();
    }
}

/// Calls `changed` in a thread for each change, until it returns `false`. Waits for a server that
/// is not there yet or goes away.
pub fn start(changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    start_at(socket()?, changed)
}

fn start_at(socket: PathBuf, changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let inside = shared.clone();
    let thread = thread::Builder::new()
        .name("audio".into())
        .spawn(move || run(&socket, &inside, &changed))?
        .thread()
        .clone();
    Ok(Handle { shared, thread })
}

fn run(socket: &Path, shared: &Mutex<Shared>, changed: &dyn Fn(Event) -> bool) {
    let mut wait = RETRY;
    while !lock(shared).stop {
        if let Ok(link) = Link::connect(socket) {
            let mut service = Service {
                shared,
                changed,
                last: None,
                settled: Instant::now(),
                questions: Vec::new(),
                again: false,
                default: None,
                sinks: Vec::new(),
                cards: HashMap::new(),
            };
            lock(shared).writer = Some(link.writer.clone());
            // Ends with an error when the server or the handle goes away.
            if service.serve(link).is_ok() {
                return;
            }
            if service.last.is_some() {
                wait = RETRY;
            }
            let mut shared = lock(shared);
            (shared.writer, shared.sink) = (None, None);
            shared.sent.clear();
            if shared.stop {
                return;
            }
        }
        thread::park_timeout(wait);
        wait = (wait * 2).min(LONGEST_RETRY);
    }
}

enum Question {
    Server,
    Sinks,
    Card(u32),
}

struct Service<'a> {
    shared: &'a Mutex<Shared>,
    changed: &'a dyn Fn(Event) -> bool,
    last: Option<State>,
    /// Until then a change of the volume belongs to the new device.
    settled: Instant,
    questions: Vec<(u32, Question)>,
    /// Something changed after the questions were asked.
    again: bool,
    default: Option<CString>,
    sinks: Vec<SinkInfo>,
    /// The Bluetooth model of a card, which its sinks do not tell.
    cards: HashMap<u32, Option<u16>>,
}

impl Service<'_> {
    /// Returns when `changed` wants no more.
    fn serve(&mut self, mut link: Link) -> Result<()> {
        link.send(&Call::Subscribe(
            SubscriptionMask::SINK | SubscriptionMask::SERVER | SubscriptionMask::CARD,
        ))?;
        self.ask(&link)?;
        loop {
            match link.read()? {
                Message::Event(e) => {
                    if e.event_facility == Facility::Card
                        && e.event_type == EventType::Removed
                        && let Some(card) = e.index
                    {
                        self.cards.remove(&card);
                    }
                    self.again = true;
                }
                Message::Reply(serial) => self.answer(&link, serial, true)?,
                Message::Failed(serial) => self.answer(&link, serial, false)?,
                Message::Data | Message::Killed | Message::Other => {}
            }
            if self.again && self.questions.is_empty() {
                self.ask(&link)?;
            }
        }
    }

    fn ask(&mut self, link: &Link) -> Result<()> {
        self.again = false;
        self.questions = vec![
            (link.send(&Call::GetServerInfo)?, Question::Server),
            (link.send(&Call::GetSinkInfoList)?, Question::Sinks),
        ];
        Ok(())
    }

    fn answer(&mut self, link: &Link, serial: u32, good: bool) -> Result<()> {
        let Some(i) = self.questions.iter().position(|(s, _)| *s == serial) else {
            return Ok(());
        };
        match self.questions.swap_remove(i).1 {
            Question::Server if good => {
                self.default = link.parse::<ServerInfo>()?.default_sink_name;
            }
            Question::Sinks if good => {
                self.sinks = link.parse::<SinkInfoList>()?;
                for sink in &self.sinks {
                    let Some(card) = sink.card_index.filter(|_| is_bluetooth(&sink.props)) else {
                        continue;
                    };
                    if let std::collections::hash_map::Entry::Vacant(e) = self.cards.entry(card) {
                        e.insert(None);
                        let call = Call::GetCardInfo(GetCardInfo {
                            index: Some(card),
                            name: None,
                        });
                        self.questions
                            .push((link.send(&call)?, Question::Card(card)));
                    }
                }
            }
            Question::Card(card) if good => {
                let model = link
                    .parse::<CardInfo>()
                    .ok()
                    .and_then(|c| apple_model(&c.props));
                self.cards.insert(card, model);
            }
            _ => {}
        }
        if self.questions.is_empty() {
            self.compare()?;
        }
        Ok(())
    }

    fn compare(&mut self) -> Result<()> {
        let sinks: Vec<_> = self.sinks.iter().filter_map(|s| self.sink(s)).collect();
        let default = self.default.as_deref().map(CStr::to_string_lossy);
        let sink = sinks
            .iter()
            .find(|s| Some(s.output.id.as_str()) == default.as_deref());
        if sink.is_none() && !sinks.is_empty() {
            // Between two devices. Another change follows.
            return Ok(());
        }
        let state = State {
            volume: sink.map_or(0., |s| loudest(&s.channels)),
            muted: sink.is_some_and(|s| s.muted),
            output: sink.map(|s| s.output.clone()),
            outputs: sinks
                .iter()
                .filter(|s| !s.unplugged || Some(&s.output.id) == sink.map(|s| &s.output.id))
                .map(|s| s.output.clone())
                .collect(),
        };
        let now = Instant::now();
        let mut shared = lock(self.shared);
        let port = shared.sink.as_ref().map(|s| &s.port) != sink.map(|s| &s.port);
        let what = difference(self.last.as_ref(), &state, port);
        let Some(mut what) = what else {
            shared.sink = sink.cloned();
            return Ok(());
        };
        let own = self
            .last
            .as_ref()
            .is_some_and(|old| is_own(&shared.sent, old, &state, now));
        match what {
            What::Start | What::Device => self.settled = now + SETTLE,
            What::Volume if !own && now < self.settled => what = What::Device,
            _ => {}
        }
        shared.sink = sink.cloned();
        drop(shared);
        self.last = Some(state.clone());
        if !(self.changed)(Event { what, own, state }) {
            lock(self.shared).stop = true;
            bail!("no longer wanted");
        }
        Ok(())
    }

    fn sink(&self, s: &SinkInfo) -> Option<Sink> {
        // The server's own, for programs that cannot be without one.
        if s.name.as_bytes() == b"auto_null" {
            return None;
        }
        let id = s.name.to_str().ok()?.to_owned();
        let port = s.ports.get(s.active_port);
        let name = s.description.as_ref().map(|d| clean(&d.to_string_lossy()));
        let name = name.filter(|n| !n.is_empty()).unwrap_or_else(|| clean(&id));
        let model = s.card_index.and_then(|c| *self.cards.get(&c)?);
        let port_type = port.map_or(PortType::Unknown, |p| p.port_type);
        Some(Sink {
            output: Output {
                kind: kind(&s.props, port_type, model, &format!("{id} {name}")),
                id,
                name,
            },
            port: port.map_or_else(String::new, |p| p.name.to_string_lossy().into_owned()),
            channels: s.cvolume.channels().iter().map(Volume::as_u32).collect(),
            muted: s.muted,
            unplugged: port.is_some_and(|p| p.available == PortAvailable::No),
        })
    }
}

fn loudest(channels: &[u32]) -> f64 {
    f64::from(channels.iter().copied().max().unwrap_or_default()) / FULL
}

fn scaled(channels: &[u32], volume: f64) -> ChannelVolume {
    let volume = volume.clamp(0., LOUDEST);
    let old = loudest(channels);
    let mut all = ChannelVolume::empty();
    for &c in channels {
        let part = if old > 0. {
            f64::from(c) / FULL / old
        } else {
            1.
        };
        all.push(Volume::from_u32_clamped(
            (volume * part * FULL).round() as u32
        ));
    }
    all
}

fn same_volume(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-4
}

fn difference(old: Option<&State>, new: &State, other_port: bool) -> Option<What> {
    let Some(old) = old else {
        return Some(What::Start);
    };
    let id = |s: &State| s.output.as_ref().map(|o| (o.id.clone(), o.kind));
    if id(old) != id(new) || other_port {
        Some(What::Device)
    } else if !same_volume(old.volume, new.volume) || old.muted != new.muted {
        Some(What::Volume)
    } else if old != new {
        Some(What::Outputs)
    } else {
        None
    }
}

/// Whether commands explain all that is new.
fn is_own(sent: &[(Command, Instant)], old: &State, new: &State, now: Instant) -> bool {
    let recent = || {
        sent.iter()
            .filter(|(_, at)| now - *at < ECHO)
            .map(|(c, _)| c)
    };
    let id = |s: &State| s.output.as_ref().map(|o| o.id.clone());
    if id(old) != id(new) {
        return recent().any(|c| matches!(c, Command::Output(o) if Some(o) == id(new).as_ref()));
    }
    // Headphones answer with the nearest of their few steps.
    let bluetooth = new.output.as_ref().is_some_and(|o| o.kind.is_bluetooth());
    let near = if bluetooth { 0.035 } else { 0.001 };
    let volume = same_volume(old.volume, new.volume)
        || recent().any(
            |c| matches!(c, Command::Volume(v) if (v.clamp(0., LOUDEST) - new.volume).abs() < near),
        );
    let muted = old.muted == new.muted || recent().any(|c| *c == Command::Muted(new.muted));
    let changed = !same_volume(old.volume, new.volume) || old.muted != new.muted;
    changed && volume && muted
}

fn text<'a>(props: &'a Props, key: &CStr) -> &'a str {
    let bytes = props.get_bytes(key).unwrap_or_default();
    std::str::from_utf8(bytes)
        .unwrap_or_default()
        .trim_end_matches('\0')
}

fn is_bluetooth(props: &Props) -> bool {
    text(props, c"device.bus") == "bluetooth" || text(props, c"device.api").starts_with("bluez")
}

/// The number of a product of Apple.
fn apple_model(props: &Props) -> Option<u16> {
    let vendor = text(props, c"device.vendor.id");
    let number = |s: &str| {
        let s = s.rsplit(':').next()?.trim_start_matches("0x");
        u16::from_str_radix(s, 16).ok()
    };
    number(vendor).filter(|&v| v == 0x4c || v == 0x5ac)?;
    number(text(props, c"device.product.id"))
}

fn kind(props: &Props, port: PortType, model: Option<u16>, name: &str) -> Kind {
    let name = name.to_lowercase();
    let mut form = text(props, c"device.form_factor");
    if form.is_empty() {
        form = text(props, c"device.form-factor");
    }
    let worn = matches!(form, "headphone" | "headset" | "hands-free" | "earpiece");
    if is_bluetooth(props) {
        return match model {
            Some(0x2002 | 0x200f | 0x2013 | 0x2019 | 0x201b) => Kind::AirPods,
            Some(0x200e | 0x2014 | 0x2024 | 0x2027) => Kind::AirPodsPro,
            Some(0x200a | 0x201f) => Kind::AirPodsMax,
            _ if name.contains("airpods max") => Kind::AirPodsMax,
            _ if name.contains("airpods pro") => Kind::AirPodsPro,
            _ if name.contains("airpods") => Kind::AirPods,
            _ if worn || matches!(port, PortType::Headphones | PortType::Headset) => {
                Kind::BluetoothHeadphones
            }
            _ => Kind::Bluetooth,
        };
    }
    match port {
        PortType::Headphones | PortType::Headset => return Kind::Headphones,
        PortType::Hdmi | PortType::Tv if !name.contains("displayport") => return Kind::Hdmi,
        PortType::Hdmi | PortType::Tv => return Kind::DisplayPort,
        PortType::Speaker => return Kind::Speakers,
        _ => {}
    }
    let icon = props.get(Prop::DeviceIconName).unwrap_or_default();
    let icon = String::from_utf8_lossy(icon);
    if name.contains("displayport") {
        Kind::DisplayPort
    } else if name.contains("hdmi") {
        Kind::Hdmi
    } else if worn || name.contains("headphone") || icon.contains("head") {
        Kind::Headphones
    } else if text(props, c"device.bus") == "usb" {
        Kind::Usb
    } else if matches!(form, "internal" | "speaker")
        || icon.starts_with("audio-speakers")
        || name.contains("speaker")
    {
        Kind::Speakers
    } else {
        Kind::Other
    }
}

pub fn socket() -> Result<PathBuf> {
    let server = std::env::var("PULSE_SERVER").ok();
    if let Some(path) = server.as_deref().and_then(|s| s.strip_prefix("unix:")) {
        return Ok(path.into());
    }
    let folder = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(folder).join("pulse/native"))
}

/// Sends from any thread, while another one reads.
#[derive(Clone)]
pub struct Writer(Arc<Mutex<(UnixStream, u32)>>, u16);

impl Writer {
    /// Returns the number that the answer will have.
    pub fn send(&self, call: &Call) -> Result<u32> {
        let mut inner = lock(&self.0);
        let (stream, serial) = &mut *inner;
        *serial = (*serial + 1) % (u32::MAX - 1);
        let mut bytes = Vec::new();
        pulse::write_command_message(&mut bytes, *serial, call, self.1)?;
        if let Err(e) = std::io::Write::write_all(stream, &bytes) {
            // Half a message is the end.
            let _ = stream.shutdown(Shutdown::Both);
            return Err(e.into());
        }
        Ok(*serial)
    }

    /// Wakes up the thread that reads, which finds the end.
    pub fn close(&self) {
        let _ = lock(&self.0).0.shutdown(Shutdown::Both);
    }
}

pub enum Message {
    Event(SubscriptionEvent),
    Reply(u32),
    Failed(u32),
    /// Sound, in `Link::data`.
    Data,
    /// The server has ended a stream.
    Killed,
    Other,
}

/// A connection to the server. Used by `spectrum` too.
pub struct Link {
    reader: BufReader<UnixStream>,
    pub writer: Writer,
    version: u16,
    body: Vec<u8>,
}

impl Link {
    pub fn connect(socket: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket)?;
        // It is the display thread that sends.
        stream.set_write_timeout(Some(Duration::from_millis(200)))?;
        let writer = Arc::new(Mutex::new((stream.try_clone()?, 0)));
        let mut link = Self {
            reader: BufReader::new(stream),
            writer: Writer(writer, pulse::MAX_VERSION),
            version: pulse::MAX_VERSION,
            body: Vec::new(),
        };
        // The same user needs no cookie, but it has to have the right length.
        link.send(&Call::Auth(pulse::AuthParams {
            version: pulse::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: vec![0; 256],
        }))?;
        link.reply()?;
        link.version = link
            .parse::<pulse::AuthReply>()?
            .version
            .min(pulse::MAX_VERSION);
        link.writer.1 = link.version;
        let mut props = Props::new();
        props.set(Prop::ApplicationName, c"linux-island");
        link.send(&Call::SetClientName(props))?;
        link.reply()?;
        Ok(link)
    }

    pub fn send(&self, call: &Call) -> Result<u32> {
        self.writer.send(call)
    }

    /// The next message, which has to be an answer.
    pub fn reply(&mut self) -> Result<()> {
        match self.read()? {
            Message::Reply(_) => Ok(()),
            _ => bail!("the sound server refuses"),
        }
    }

    /// Whether a message comes in this time.
    pub fn wait(&mut self, time: Duration) -> Result<bool> {
        if !self.reader.buffer().is_empty() {
            return Ok(true);
        }
        self.reader.get_ref().set_read_timeout(Some(time))?;
        let found = self.reader.fill_buf().map(|_| ());
        self.reader.get_ref().set_read_timeout(None)?;
        match found {
            Ok(()) => Ok(true),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub fn read(&mut self) -> Result<Message> {
        let head = pulse::read_descriptor(&mut self.reader)?;
        if head.length > LARGEST_MESSAGE {
            bail!("a message of {} bytes", head.length);
        }
        self.body.resize(head.length as usize, 0);
        self.reader.read_exact(&mut self.body)?;
        if head.channel != u32::MAX {
            return Ok(Message::Data);
        }
        let read = Call::read_tag_prefixed(&mut self.body.as_slice(), self.version);
        Ok(match read {
            Ok((_, Call::SubscribeEvent(e))) => Message::Event(e),
            Ok((_, Call::RecordStreamKilled(_))) => Message::Killed,
            Ok((serial, Call::Reply)) => Message::Reply(serial),
            Ok((serial, Call::Error(_))) => Message::Failed(serial),
            // Also what this version does not know.
            _ => Message::Other,
        })
    }

    /// The content of the answer that was read last.
    pub fn parse<T: CommandReply>(&self) -> Result<T> {
        // After the kind and the number, both with a tag of one byte.
        let mut rest = self.body.get(10..).context("a short answer")?;
        Ok(TagStructReader::new(&mut rest, self.version).read()?)
    }

    pub fn data(&self) -> &[u8] {
        &self.body
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::process::{Child, Command as Program, Stdio};
    use std::sync::mpsc::{Receiver, channel};

    /// A PipeWire of its own, without hardware and far from that of the user. Ends when dropped.
    pub struct Private {
        folder: PathBuf,
        programs: Vec<Child>,
        link: Link,
    }

    impl Private {
        /// `None` if PipeWire is not installed.
        pub fn start(name: &str) -> Option<Self> {
            let shared = |program: &str| {
                let all = std::env::var_os("PATH")?;
                let found = std::env::split_paths(&all).find(|f| f.join(program).is_file())?;
                let real = found.join(program).canonicalize().ok()?;
                Some(real.parent()?.parent()?.join("share").join(program))
            };
            let (Some(pipewire), Some(_)) = (shared("pipewire"), shared("wireplumber")) else {
                eprintln!("skipped, no PipeWire");
                return None;
            };
            let folder = Self::place(name);
            std::fs::create_dir_all(&folder).unwrap();
            let mut programs = Vec::new();
            for (program, socket) in [
                (&["pipewire"][..], "pipewire-0"),
                (&["wireplumber", "-p", "policy"], ""),
                (&["pipewire-pulse"], "pulse/native"),
            ] {
                let child = Self::command(&folder, program[0])
                    .args(&program[1..])
                    // Else it would read the settings of this computer, with its real devices.
                    .env("PIPEWIRE_CONFIG_DIR", &pipewire)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                programs.push(child.unwrap());
                wait_for(|| folder.join(socket).exists().then_some(()));
            }
            let link = Link::connect(&folder.join("pulse/native")).unwrap();
            Some(Self {
                folder,
                programs,
                link,
            })
        }

        fn place(name: &str) -> PathBuf {
            std::env::temp_dir().join(format!("island-{name}-{}", std::process::id()))
        }

        fn command(folder: &Path, program: &str) -> Program {
            let mut c = Program::new(program);
            for key in [
                "XDG_RUNTIME_DIR",
                "PIPEWIRE_RUNTIME_DIR",
                "PULSE_RUNTIME_PATH",
            ] {
                c.env(key, folder);
            }
            for key in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "HOME"] {
                c.env(key, folder.join("home"));
            }
            for key in ["DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS"] {
                c.env(key, "unix:path=/nonexistent");
            }
            c.env("PULSE_RUNTIME_PATH", folder.join("pulse"));
            c.env_remove("PIPEWIRE_REMOTE").env_remove("PULSE_SERVER");
            c
        }

        pub fn socket(&self) -> PathBuf {
            self.folder.join("pulse/native")
        }

        pub fn run(&self, line: &str) -> String {
            // wpctl fails until WirePlumber has chosen the default.
            wait_for(|| self.try_run(line))
        }

        fn try_run(&self, line: &str) -> Option<String> {
            let words: Vec<_> = line.split(' ').collect();
            let out = Self::command(&self.folder, words[0])
                .args(&words[1..])
                .output()
                .unwrap();
            let text = String::from_utf8(out.stdout).unwrap();
            out.status.success().then_some(text)
        }

        pub fn play(&self, file: &Path) -> Child {
            Self::command(&self.folder, "pw-play")
                .arg(file)
                .spawn()
                .unwrap()
        }

        pub fn folder(&self) -> &Path {
            &self.folder
        }

        /// The CPU seconds that the server has used.
        pub fn cpu(&self) -> f64 {
            self.programs.iter().map(|p| cpu(p.id())).sum()
        }

        pub fn call(&mut self, call: &Call) {
            // It refuses some calls until all its parts are there.
            wait_for(|| {
                self.link.send(call).unwrap();
                self.link.reply().ok()
            });
        }

        pub fn add(&mut self, name: &str, properties: &str) {
            let arguments = format!("sink_name={name} sink_properties='{properties}'");
            self.call(&Call::LoadModule(pulse::LoadModuleParams {
                name: c"module-null-sink".into(),
                arguments: Some(CString::new(arguments).unwrap()),
            }));
        }
    }

    impl Drop for Private {
        fn drop(&mut self) {
            for p in self.programs.iter_mut().rev() {
                let _ = p.kill();
                let _ = p.wait();
            }
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    pub fn cpu(process: u32) -> f64 {
        let all = std::fs::read_to_string(format!("/proc/{process}/stat")).unwrap();
        let after = all.rsplit(')').next().unwrap();
        let ticks = after.split_whitespace().skip(11).take(2);
        ticks.map(|t| t.parse::<f64>().unwrap()).sum::<f64>() / 100.
    }

    pub fn wait_for<T>(mut ready: impl FnMut() -> Option<T>) -> T {
        for _ in 0..200 {
            if let Some(t) = ready() {
                return t;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("it did not happen");
    }

    /// They look at the threads of this program by their names.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn quiet(got: &Receiver<Event>, ms: u64) {
        let more = got.recv_timeout(Duration::from_millis(ms));
        assert!(more.is_err(), "{more:?}");
    }

    #[test]
    fn follows_a_private_server() {
        let _alone = lock(&ONE_AT_A_TIME);
        let Some(mut server) = Private::start("audio") else {
            return;
        };
        server.add(
            "one",
            "device.description=One device.icon-name=audio-speakers",
        );
        server.add("two", "device.description=Two device.form-factor=headphone");
        server.call(&Call::SetDefaultSink(c"one".into()));
        // The default is known a moment later.
        wait_for(|| server.try_run("wpctl get-volume @DEFAULT_AUDIO_SINK@"));
        server.run("wpctl set-volume @DEFAULT_AUDIO_SINK@ 0.57");

        let (sender, got) = channel();
        let handle = start_at(server.socket(), move |e| sender.send(e).is_ok()).unwrap();
        let next = || got.recv_timeout(Duration::from_secs(3)).unwrap();
        let first = next();
        assert_eq!((first.what, first.own), (What::Start, false));
        assert!((first.state.volume - 0.57).abs() < 1e-3, "{first:?}");
        assert_eq!(first.state.outputs.len(), 2);
        let output = first.state.output.unwrap();
        assert_eq!((&*output.name, output.kind), ("One", Kind::Speakers));
        thread::sleep(SETTLE);

        server.run("wpctl set-volume @DEFAULT_AUDIO_SINK@ 1.2");
        let e = next();
        assert_eq!((e.what, e.own), (What::Volume, false));
        assert!((e.state.volume - 1.2).abs() < 1e-3);
        server.run("wpctl set-mute @DEFAULT_AUDIO_SINK@ 1");
        assert!(next().state.muted);

        handle.send(Command::Muted(false));
        let e = next();
        assert!(e.own && !e.state.muted && e.what == What::Volume);
        handle.send(Command::Volume(0.33));
        let e = next();
        assert!(e.own && (e.state.volume - 0.33).abs() < 1e-3);
        let shown = server.run("wpctl get-volume @DEFAULT_AUDIO_SINK@");
        assert_eq!(shown.trim(), "Volume: 0.33");
        // Again by someone else, right after a command.
        server.run("wpctl set-volume @DEFAULT_AUDIO_SINK@ 0.4");
        assert!(!next().own);

        handle.send(Command::Output("two".into()));
        let e = next();
        assert_eq!((e.what, e.own), (What::Device, true));
        assert_eq!(e.state.output.unwrap().kind, Kind::Headphones);
        server.call(&Call::SetDefaultSink(c"one".into()));
        let e = next();
        assert_eq!((e.what, e.own), (What::Device, false));
        assert!((e.state.volume - 0.4).abs() < 1e-3);
        server.add("three", "device.description=Three");
        let e = next();
        assert_eq!((e.what, e.state.outputs.len()), (What::Outputs, 3));

        // Nothing wakes the thread while nothing changes.
        quiet(&got, 300);
        let before = wakes("audio");
        quiet(&got, 1500);
        assert_eq!(wakes("audio"), before);

        drop(server);
        drop(handle);
        wait_for(|| match got.try_recv() {
            Err(e) => (e == std::sync::mpsc::TryRecvError::Disconnected).then_some(()),
            Ok(e) => panic!("{e:?}"),
        });
    }

    #[test]
    fn waits_for_a_server_and_finds_it_again() {
        let _alone = lock(&ONE_AT_A_TIME);
        let (sender, got) = channel();
        let socket = Private::place("late").join("pulse/native");
        let _handle = start_at(socket, move |e| sender.send(e).is_ok()).unwrap();
        quiet(&got, 200);
        for _ in 0..2 {
            let Some(server) = Private::start("late") else {
                return;
            };
            let e = got.recv_timeout(Duration::from_secs(9)).unwrap();
            assert_eq!(e.what, What::Start);
            // It has no device.
            assert!(e.state.output.is_none() && e.state.outputs.is_empty());
            drop(server);
        }
    }

    /// How often threads of this name have slept.
    pub fn wakes(name: &str) -> Vec<String> {
        let all = std::fs::read_dir("/proc/self/task").unwrap().flatten();
        all.filter(|t| {
            std::fs::read_to_string(t.path().join("comm")).is_ok_and(|n| n.trim() == name)
        })
        .filter_map(|t| std::fs::read_to_string(t.path().join("status")).ok())
        .map(|s| s.lines().filter(|l| l.contains("ctxt")).collect())
        .collect()
    }

    fn props(all: &[(&CStr, &str)]) -> Props {
        let mut p = Props::new();
        for (key, value) in all {
            p.set_bytes(key, CString::new(*value).unwrap().as_bytes_with_nul());
        }
        p
    }

    #[test]
    fn knows_devices() {
        let none = props(&[]);
        let blue = props(&[(c"device.bus", "bluetooth")]);
        let worn = props(&[
            (c"device.api", "bluez5"),
            (c"device.form_factor", "headset"),
        ]);
        for (props, port, model, name, want) in [
            (&none, PortType::Hdmi, None, "HDMI 1", Kind::Hdmi),
            (
                &none,
                PortType::Hdmi,
                None,
                "DisplayPort",
                Kind::DisplayPort,
            ),
            (&none, PortType::Headphones, None, "x", Kind::Headphones),
            (
                &none,
                PortType::Unknown,
                None,
                "MacBook Pro Speakers",
                Kind::Speakers,
            ),
            (&none, PortType::Unknown, None, "x", Kind::Other),
            (&blue, PortType::Unknown, None, "Box", Kind::Bluetooth),
            (
                &worn,
                PortType::Unknown,
                None,
                "Box",
                Kind::BluetoothHeadphones,
            ),
            (
                &worn,
                PortType::Unknown,
                None,
                "My AirPods Pro",
                Kind::AirPodsPro,
            ),
            (
                &worn,
                PortType::Unknown,
                Some(0x2014),
                "Ears",
                Kind::AirPodsPro,
            ),
            (
                &worn,
                PortType::Unknown,
                Some(0x200a),
                "Ears",
                Kind::AirPodsMax,
            ),
        ] {
            assert_eq!(kind(props, port, model, name), want, "{name}");
        }
        let card = [
            (c"device.vendor.id", "bluetooth:004c"),
            (c"device.product.id", "0x2014"),
        ];
        assert_eq!(apple_model(&props(&card)), Some(0x2014));
        assert_eq!(apple_model(&props(&card[1..])), None);
    }

    #[test]
    fn tells_changes_apart() {
        let output = |id: &str, kind| Output {
            id: id.into(),
            name: id.into(),
            kind,
        };
        let a = State {
            volume: 0.5,
            output: Some(output("a", Kind::Speakers)),
            ..State::default()
        };
        let louder = State {
            volume: 0.6,
            ..a.clone()
        };
        let b = State {
            output: Some(output("b", Kind::AirPods)),
            ..louder.clone()
        };
        assert_eq!(difference(None, &a, false), Some(What::Start));
        assert_eq!(difference(Some(&a), &a, false), None);
        assert_eq!(difference(Some(&a), &louder, false), Some(What::Volume));
        assert_eq!(difference(Some(&a), &b, false), Some(What::Device));
        assert_eq!(difference(Some(&a), &a, true), Some(What::Device));

        let now = Instant::now();
        let sent = [(Command::Volume(0.58), now), (Command::Muted(false), now)];
        assert!(!is_own(&sent, &a, &louder, now));
        // The steps of Bluetooth.
        let quiet = State {
            volume: 0.5,
            ..b.clone()
        };
        assert!(is_own(&sent, &quiet, &b, now));
        assert!(!is_own(&sent, &quiet, &b, now + ECHO));
        assert!(!is_own(&sent, &a, &b, now));
        let muted = State {
            muted: true,
            ..b.clone()
        };
        assert!(!is_own(&sent, &quiet, &muted, now));
        assert!(is_own(&sent, &muted, &b, now));
    }

    #[test]
    fn keeps_the_balance() {
        let raw = |v: ChannelVolume| v.channels().iter().map(Volume::as_u32).collect::<Vec<_>>();
        assert_eq!(raw(scaled(&[65536, 32768], 0.5)), [32768, 16384]);
        assert_eq!(raw(scaled(&[0, 0], 0.5)), [32768, 32768]);
        assert_eq!(raw(scaled(&[65536], 9.)), [98304]);
    }

    /// Only listens: cargo test audio::tests::shows -- --ignored --nocapture
    #[test]
    #[ignore = "needs the devices of the user"]
    fn shows_the_volume_now() {
        let _handle = start(|e| {
            println!("{e:#?}");
            true
        })
        .unwrap();
        thread::sleep(Duration::from_secs(3));
        let before = wakes("audio");
        thread::sleep(Duration::from_secs(5));
        println!("{before:?}\n{:?}", wakes("audio"));
    }
}
