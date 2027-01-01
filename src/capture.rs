//! Which programs use the microphone or the camera right now.
//!
//! Microphone: the sound server lists all streams that record, and says when the list changes.
//!
//! Camera: the kernel says when somebody opens or closes the device (inotify). Then `/proc` tells
//! who has it open, and whether with buffers for pictures, which only a stream needs. If that is
//! PipeWire, or a filter behind it, the programs that get the pictures are asked from PipeWire.
//! Without an open camera there is no connection to it, and both threads sleep.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{Read, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, OwnedFd},
        linux::fs::MetadataExt,
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::{self, Thread},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use pulseaudio::protocol::{
    ClientInfo, ClientInfoList, Command as Call, Props, SourceInfo, SourceInfoList,
    SourceOutputInfo, SourceOutputInfoList, SubscriptionMask,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags},
    io::Errno,
};

use crate::audio::{LONGEST_RETRY, Link, Message, RETRY, Writer, lock, socket};
use crate::mpris::clean;

/// What is shorter is not worth telling, such as a browser that looks which cameras there are.
const STEADY: Duration = Duration::from_millis(300);
/// Programs open a camera several times in a row.
const SCAN: Duration = Duration::from_millis(80);
/// Nothing tells when a program that has the camera open starts or stops its stream.
const CHECK: Duration = Duration::from_millis(150);
/// For a program that keeps it open without using it.
const SLOW_CHECK: Duration = Duration::from_secs(1);
const PATIENCE: Duration = Duration::from_secs(60);
/// udev needs a moment to describe a new device.
const PLUGGED: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct User {
    /// `?` if it has none.
    pub name: String,
    /// Only if it is that for sure: programs in a sandbox have other numbers for themselves.
    pub process: Option<u32>,
}

/// Programs, sorted by their names. Empty means not in use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub microphone: Vec<User>,
    pub camera: Vec<User>,
    /// Who gets the screen, by the numbers of [`Cast`]. Those who are not known are not there.
    pub screen: BTreeMap<u64, User>,
}

/// Something to find the program of. Empty: niri knows neither.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cast {
    pub id: u64,
    pub process: Option<u32>,
    /// Of PipeWire.
    pub node: Option<u32>,
}

struct Shared {
    state: State,
    changed: Box<dyn Fn(State) -> bool + Send>,
    stop: bool,
    /// Of the microphone.
    writer: Option<Writer>,
    thread: Option<Thread>,
    /// The thread of the camera ends when this is closed, and looks at `casts` for each byte.
    alive: Option<UnixStream>,
    casts: Vec<Cast>,
}

impl Shared {
    fn stop(&mut self) {
        self.stop = true;
        self.alive = None;
        if let Some(w) = self.writer.take() {
            w.close();
        }
        if let Some(t) = &self.thread {
            t.unpark();
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut State)) {
        let old = self.state.clone();
        change(&mut self.state);
        if !self.stop && self.state != old && !(self.changed)(self.state.clone()) {
            self.stop();
        }
    }
}

/// Ends the threads when dropped.
pub struct Handle(Arc<Mutex<Shared>>);

impl Handle {
    /// The screen goes to somebody in these ways now.
    pub fn casts(&self, casts: Vec<Cast>) {
        let mut shared = lock(&self.0);
        if shared.casts == casts {
            return;
        }
        shared.casts = casts;
        if let Some(mut alive) = shared.alive.as_ref() {
            let _ = alive.write_all(&[0]);
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        lock(&self.0).stop();
    }
}

/// Calls `changed` in a thread for each change, until it returns `false`. At first nothing counts
/// as in use, and what is in use already comes as a change.
pub fn start(changed: impl Fn(State) -> bool + Send + 'static) -> Result<Handle> {
    start_at(socket()?, pipewire()?, cameras, changed)
}

fn start_at(
    sound: PathBuf,
    pipewire: PathBuf,
    cameras: fn() -> Vec<Camera>,
    changed: impl Fn(State) -> bool + Send + 'static,
) -> Result<Handle> {
    let (alive, ended) = UnixStream::pair()?;
    let shared = Arc::new(Mutex::new(Shared {
        state: State::default(),
        changed: Box::new(changed),
        stop: false,
        writer: None,
        thread: None,
        alive: Some(alive),
        casts: Vec::new(),
    }));
    // From here on an error ends what has started.
    let handle = Handle(shared.clone());
    let inside = shared.clone();
    let thread = thread::Builder::new()
        .name("microphone".into())
        .spawn(move || listen(&sound, &inside))?;
    lock(&shared).thread = Some(thread.thread().clone());
    let mut watch = Watch {
        shared,
        ended,
        pipewire,
        cameras,
        inotify: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?,
        holders: Vec::new(),
        graph: None,
        casts: Vec::new(),
        processes: HashMap::new(),
        steady: Steady::default(),
        names: Names::default(),
    };
    thread::Builder::new()
        .name("camera".into())
        .spawn(move || {
            if let Err(e) = watch.run() {
                eprintln!("camera: {e:#}");
            }
        })?;
    Ok(handle)
}

/// Lets a change through once it has lasted.
#[derive(Default)]
struct Steady {
    shown: BTreeSet<String>,
    /// Since when they differ from what is shown.
    waiting: BTreeMap<String, Instant>,
}

impl Steady {
    /// The new list if it has changed.
    fn update(&mut self, current: &BTreeSet<String>, now: Instant) -> Option<Vec<String>> {
        let differ = current.symmetric_difference(&self.shown);
        let old = std::mem::take(&mut self.waiting);
        self.waiting = differ
            .map(|name| (name.clone(), old.get(name).copied().unwrap_or(now)))
            .collect();
        let mut changed = false;
        self.waiting.retain(|name, since| {
            let wait = now.duration_since(*since) < STEADY;
            if !wait {
                changed = true;
                if !self.shown.remove(name) {
                    self.shown.insert(name.clone());
                }
            }
            wait
        });
        changed.then(|| self.shown.iter().cloned().collect())
    }

    fn next(&self) -> Option<Instant> {
        self.waiting.values().min().map(|since| *since + STEADY)
    }
}

// The microphone.

fn listen(socket: &Path, shared: &Mutex<Shared>) {
    let mut wait = RETRY;
    let mut steady = Steady::default();
    while !lock(shared).stop {
        // Ends with an error when the server or the handle goes away.
        let connected = Link::connect(socket).is_ok_and(|link| {
            let mut s = lock(shared);
            if s.stop {
                return false;
            }
            s.writer = Some(link.writer.clone());
            drop(s);
            let _ = follow(link, shared, &mut steady);
            true
        });
        if connected {
            wait = RETRY;
            steady = Steady::default();
            let mut s = lock(shared);
            s.writer = None;
            s.change(|s| s.microphone.clear());
            if s.stop {
                return;
            }
        }
        thread::park_timeout(wait);
        wait = (wait * 2).min(LONGEST_RETRY);
    }
}

fn follow(mut link: Link, shared: &Mutex<Shared>, steady: &mut Steady) -> Result<()> {
    link.send(&Call::Subscribe(SubscriptionMask::SOURCE_OUTPUT))?;
    link.reply()?;
    let mut names = Names::default();
    let mut current = BTreeSet::new();
    let mut processes = HashMap::new();
    let mut streams = SourceOutputInfoList::new();
    let mut clients = ClientInfoList::new();
    // The numbers of the open questions.
    let (mut owners, mut sources) = (None, None);
    let mut outputs = Some(link.send(&Call::GetSourceOutputInfoList)?);
    let mut again = false;
    loop {
        let now = Instant::now();
        if let Some(new) = steady.update(&current, now) {
            let new = users(new, &processes);
            lock(shared).change(|s| s.microphone = new);
        }
        if let Some(next) = steady.next()
            && !link.wait(next.saturating_duration_since(now).max(MOMENT))?
        {
            continue;
        }
        match link.read()? {
            Message::Event(_) => again = true,
            Message::Reply(n) if outputs == Some(n) => {
                outputs = None;
                streams = link.parse()?;
                if streams.is_empty() {
                    current.clear();
                } else {
                    owners = Some(link.send(&Call::GetClientInfoList)?);
                }
            }
            Message::Reply(n) if owners == Some(n) => {
                owners = None;
                clients = link.parse()?;
                sources = Some(link.send(&Call::GetSourceInfoList)?);
            }
            Message::Reply(n) if sources == Some(n) => {
                sources = None;
                let all: SourceInfoList = link.parse()?;
                current = streams
                    .iter()
                    .filter(|s| records(s, &all))
                    .map(|s| {
                        let name = names.find(&|key| text(&s.props, key));
                        processes.insert(name.clone(), recorder(s, &clients));
                        name
                    })
                    .collect();
            }
            Message::Failed(n) => {
                // The next change asks again.
                owners = owners.filter(|o| *o != n);
                outputs = outputs.filter(|o| *o != n);
                sources = sources.filter(|s| *s != n);
            }
            _ => {}
        }
        if again && outputs.is_none() && owners.is_none() && sources.is_none() {
            again = false;
            outputs = Some(link.send(&Call::GetSourceOutputInfoList)?);
        }
    }
}

fn users(names: Vec<String>, processes: &HashMap<String, Option<u32>>) -> Vec<User> {
    let user = |name: String| User {
        process: processes.get(&name).copied().flatten(),
        name,
    };
    names.into_iter().map(user).collect()
}

/// The one that a program with sound says it is, if there is such a process.
fn process(get: &dyn Fn(&str) -> Option<String>) -> Option<u32> {
    let id: u32 = get("application.process.id")?.parse().ok()?;
    let own = program(&Path::new("/proc").join(id.to_string()));
    let same = !own.is_empty() && own == get("application.process.binary")?;
    // Of a program that says nothing there is only the server.
    (same && !is_server(&own)).then_some(id)
}

/// Programs with PulseAudio say it for the stream, those with PipeWire only for themselves.
fn recorder(stream: &SourceOutputInfo, clients: &[ClientInfo]) -> Option<u32> {
    let own = || {
        let client = clients
            .iter()
            .find(|c| Some(c.index) == stream.client_index)?;
        process(&|key| text(&client.props, key))
    };
    process(&|key| text(&stream.props, key)).or_else(own)
}

/// A time limit of zero would be none.
const MOMENT: Duration = Duration::from_millis(1);

/// Whether a program hears a real input through this stream.
fn records(stream: &SourceOutputInfo, sources: &[SourceInfo]) -> bool {
    // These show the level of an input.
    const METERS: [&str; 2] = ["org.gnome.VolumeControl", "org.PulseAudio.pavucontrol"];
    const EFFECTS: &str = "com.github.wwmm.easyeffects";
    let source = sources.iter().find(|s| s.index == stream.source_index);
    let text = |key| text(&stream.props, key).unwrap_or_default();
    let id = text("application.id");
    let peaks = stream.resample_method.as_deref() == Some(c"peaks");
    // Both ends of a filter have the same group. Whoever listens to its other end has a stream of
    // his own. Modules of PulseAudio do this without a client.
    let filter = !text("node.link-group").is_empty()
        || text("media.category") == "Filter"
        || id == EFFECTS
        || (stream.owner_module_index.is_some() && stream.client_index.is_none());
    // Without a source it hears nothing.
    source.is_some_and(|s| s.monitor_of_sink_index.is_none())
        && !stream.corked
        && !filter
        && !peaks
        && text("stream.monitor") != "true"
        && !METERS.contains(&id.as_str())
}

fn text(props: &Props, key: &str) -> Option<String> {
    let key = std::ffi::CString::new(key).ok()?;
    let text = String::from_utf8_lossy(props.get_bytes(&key)?);
    Some(text.trim_end_matches('\0').to_owned())
}

// Names.

/// Readable names of programs, which are looked up once.
#[derive(Default)]
struct Names(HashMap<String, String>);

impl Names {
    /// From the properties of a stream.
    fn find(&mut self, get: &dyn Fn(&str) -> Option<String>) -> String {
        let get = |key| get(key).map(|s| clean(&s)).filter(|s| !s.is_empty());
        let binary = get("application.process.binary");
        let name = get("application.name").map(|n| plain(&n).to_owned());
        // These are names of libraries.
        let vague = |n: &str| matches!(n, "WEBRTC VoiceEngine" | "Chromium" | "Electron");
        let name = match (name, binary) {
            (Some(n), Some(b)) if vague(&n) && !b.contains("electron") => b,
            (Some(n), _) => n,
            (None, b) => b
                .or_else(|| get("pipewire.access.portal.app_id"))
                .or_else(|| get("node.name"))
                .or_else(|| get("media.name"))
                .unwrap_or_else(|| "?".into()),
        };
        self.readable(&name)
    }

    /// As the menus call it, if they know it.
    fn readable(&mut self, name: &str) -> String {
        let name = unwrapped(name);
        let found = self.0.entry(name.to_owned());
        found
            .or_insert_with(|| entry(name).unwrap_or_else(|| name.to_owned()))
            .clone()
    }
}

/// Without what sound libraries add.
fn plain(name: &str) -> &str {
    let inner = ["ALSA plug-in [", "PipeWire ALSA ["]
        .iter()
        .find_map(|p| name.strip_prefix(p)?.strip_suffix(']'));
    // Chromium has one connection for each direction.
    inner
        .or_else(|| name.strip_suffix(" input"))
        .unwrap_or(name)
}

/// NixOS starts many programs through a script and renames the real one.
fn unwrapped(name: &str) -> &str {
    name.strip_prefix('.')
        .and_then(|n| n.strip_suffix("-wrapped"))
        .unwrap_or(name)
}

/// The name in the desktop entry of a program: `firefox.desktop`, `org.gnome.Snapshot.desktop`.
fn entry(program: &str) -> Option<String> {
    let var = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    let own = var("XDG_DATA_HOME").or_else(|| Some(var("HOME")? + "/.local/share"));
    let all = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    own.iter()
        .map(String::as_str)
        .chain(all.split(':'))
        .find_map(|folder| entry_in(&Path::new(folder).join("applications"), program))
}

fn entry_in(folder: &Path, program: &str) -> Option<String> {
    let file = fs::read_dir(folder).ok()?.flatten().find(|f| {
        let name = f.file_name();
        let id = name.to_str().and_then(|n| n.strip_suffix(".desktop"));
        id.is_some_and(|id| {
            let last = id.rsplit('.').next().unwrap_or(id);
            id.eq_ignore_ascii_case(program) || last.eq_ignore_ascii_case(program)
        })
    })?;
    let text = fs::read_to_string(file.path()).ok()?;
    let name = text.lines().find_map(|l| l.strip_prefix("Name="))?;
    Some(clean(name)).filter(|n| !n.is_empty())
}

// The camera.

struct Camera {
    path: PathBuf,
    device: u64,
}

/// The devices that take pictures. Opening one to ask would wake it up, but udev has asked.
fn cameras() -> Vec<Camera> {
    let all = fs::read_dir("/sys/class/video4linux").into_iter().flatten();
    all.flatten()
        .filter_map(|d| {
            let real = d.path().canonicalize().ok()?;
            let path = Path::new("/dev").join(d.file_name());
            let number = fs::read_to_string(real.join("dev")).ok()?;
            let known = fs::read_to_string(format!("/run/udev/data/c{}", number.trim())).ok();
            // Those of v4l2loopback get their pictures from a program, which has them open too.
            let ours = !real.starts_with("/sys/devices/virtual")
                && known.is_none_or(|k| takes_pictures(&k));
            let device = fs::metadata(&path).ok()?.st_rdev();
            ours.then_some(Camera { path, device })
        })
        .collect()
}

/// Decoders, encoders and metadata are video devices too.
fn takes_pictures(udev: &str) -> bool {
    let what = udev
        .lines()
        .find_map(|l| l.strip_prefix("E:ID_V4L_CAPABILITIES="));
    what.is_none_or(|w| w.contains(":capture:"))
}

/// A process that has a camera open.
#[derive(Debug)]
struct Holder {
    id: u32,
    /// Of its file.
    program: String,
    /// The open files in `/proc`, and what they are.
    files: Vec<(PathBuf, PathBuf)>,
    streams: bool,
}

/// Sees only processes of the same user.
fn holders(cameras: &HashSet<u64>) -> Vec<Holder> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|p| {
        let id = p.file_name().to_str()?.parse().ok()?;
        let files: Vec<_> = fs::read_dir(p.path().join("fd"))
            .ok()?
            .flatten()
            .filter_map(|f| {
                let target = fs::read_link(f.path()).ok()?;
                let likely = target.starts_with("/dev") || {
                    let name = target.file_name()?.as_encoded_bytes();
                    name.starts_with(b"video")
                };
                // Does not open it.
                let found = likely && cameras.contains(&fs::metadata(f.path()).ok()?.st_rdev());
                found.then(|| (f.path(), target))
            })
            .collect();
        (!files.is_empty()).then(|| Holder {
            id,
            program: program(&p.path()),
            files,
            streams: false,
        })
    })
    .collect()
}

fn program(process: &Path) -> String {
    let base = |s: &str| {
        let s = s.trim_end_matches(" (deleted)");
        s.rsplit('/').next().unwrap_or(s).to_owned()
    };
    let file = fs::read_link(process.join("exe")).unwrap_or_default();
    let name = base(&file.to_string_lossy());
    if name.starts_with("python") {
        let line = fs::read_to_string(process.join("cmdline")).unwrap_or_default();
        let mut words = line.split('\0').skip(1).filter(|w| !w.is_empty());
        if let Some(script) = words.next().filter(|w| !w.starts_with('-')) {
            return base(script);
        }
    }
    if name.is_empty() {
        let name = fs::read_to_string(process.join("comm")).unwrap_or_default();
        return name.trim().to_owned();
    }
    name
}

impl Holder {
    /// Whether it has buffers of the camera: mapped ones, or shared ones as libcamera has them.
    fn has_buffers(&self) -> bool {
        let open = |(file, target): &&(PathBuf, PathBuf)| {
            fs::read_link(file).is_ok_and(|now| now == *target)
        };
        let Some((file, _)) = self.files.iter().find(open) else {
            return false;
        };
        let Some(process) = file.parent().and_then(Path::parent) else {
            return false;
        };
        let maps = fs::read(process.join("maps")).unwrap_or_default();
        let mapped = maps.split(|b| *b == b'\n').any(|line| {
            let line = line.strip_suffix(b" (deleted)").unwrap_or(line);
            self.files
                .iter()
                .any(|(_, target)| line.ends_with(target.as_os_str().as_encoded_bytes()))
        });
        mapped || shares_buffers(process)
    }
}

fn shares_buffers(process: &Path) -> bool {
    let files = fs::read_dir(process.join("fd")).into_iter().flatten();
    files.flatten().any(|f| {
        fs::read_link(f.path())
            .is_ok_and(|t| t.as_os_str().as_encoded_bytes().starts_with(b"/dmabuf"))
            && fs::read_to_string(process.join("fdinfo").join(f.file_name()))
                .is_ok_and(|i| from_video(&i))
    })
}

/// Whether this buffer comes from a video device and not from the GPU.
fn from_video(info: &str) -> bool {
    info.lines()
        .filter_map(|l| l.strip_prefix("exp_name:"))
        .any(|n| n.trim().starts_with("videobuf2"))
}

struct Watch {
    shared: Arc<Mutex<Shared>>,
    ended: UnixStream,
    pipewire: PathBuf,
    cameras: fn() -> Vec<Camera>,
    inotify: OwnedFd,
    holders: Vec<Holder>,
    /// Only while somebody has a camera open or gets the screen.
    graph: Option<Graph>,
    casts: Vec<Cast>,
    /// Of the users of the camera, by their names.
    processes: HashMap<String, Option<u32>>,
    steady: Steady,
    names: Names,
}

impl Watch {
    fn run(&mut self) -> Result<()> {
        // Without the folder a camera that comes later is not found, and that is all.
        let changes = WatchFlags::CREATE | WatchFlags::ATTRIB | WatchFlags::ONLYDIR;
        let folder = inotify::add_watch(&self.inotify, "/dev", changes).ok();
        let mut devices = HashSet::new();
        // When to look for cameras, for processes, and for streams.
        let mut look = Some(Instant::now());
        let mut scan: Option<Instant> = None;
        let mut check: Option<Instant> = None;
        let mut opened = Instant::now();
        // When PipeWire may be asked again after it has failed.
        let mut retry = Instant::now();
        loop {
            let now = Instant::now();
            let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
            if due(look) {
                look = None;
                devices = self.look();
                scan = Some(now);
            }
            if scan.is_some_and(|at| at <= now) {
                (scan, opened) = (None, now);
                self.holders = holders(&devices);
                check = Some(now);
            }
            if check.is_some_and(|at| at <= now) {
                let mut asks = false;
                for h in self.holders.iter_mut().filter(|h| !is_server(&h.program)) {
                    h.streams = h.has_buffers();
                    asks = true;
                }
                let patient =
                    now.duration_since(opened) < PATIENCE || self.holders.iter().any(|h| h.streams);
                check = asks.then(|| now + if patient { CHECK } else { SLOW_CHECK });
            }
            let streams = self.casts.iter().any(|c| c.node.is_some());
            if self.holders.is_empty() && !streams {
                self.graph = None;
            } else if self.graph.is_none() && retry <= now {
                // Without PipeWire only the processes count.
                self.graph = Graph::connect(&self.pipewire).ok();
                if self.graph.is_none() {
                    retry = now + RETRY;
                    scan.get_or_insert(retry);
                }
            }

            let current = self.current();
            if let Some(new) = self.steady.update(&current, now) {
                let new = users(new, &self.processes);
                lock(&self.shared).change(|s| s.camera = new);
            }
            let screen = self.screen();
            lock(&self.shared).change(|s| s.screen = screen);
            let next = [look, scan, check, self.steady.next()];
            let [events, graph] = match self.wait(next.into_iter().flatten().min())? {
                Some(ready) => ready,
                None => return Ok(()),
            };
            self.casts.clone_from(&lock(&self.shared).casts);
            if graph && self.graph.as_mut().is_some_and(|g| g.read().is_err()) {
                self.graph = None;
                retry = Instant::now() + RETRY;
                scan.get_or_insert(retry);
            }
            if events {
                let (plugged, used) = self.events(folder)?;
                if plugged {
                    look = Some(Instant::now() + PLUGGED);
                }
                if used {
                    scan =
                        Some(scan.map_or(Instant::now() + SCAN, |s| s.min(Instant::now() + SCAN)));
                }
            }
        }
    }

    /// Whether there are events of files, and of PipeWire. `None` at the end.
    fn wait(&self, until: Option<Instant>) -> Result<Option<[bool; 2]>> {
        let mut fds = vec![
            PollFd::new(&self.ended, PollFlags::IN),
            PollFd::new(&self.inotify, PollFlags::IN),
        ];
        if let Some(g) = &self.graph {
            fds.push(PollFd::from_borrowed_fd(g.stream.as_fd(), PollFlags::IN));
        }
        let time = until.map(|u| u.saturating_duration_since(Instant::now()));
        let time = time.and_then(|t| Timespec::try_from(t).ok());
        match poll(&mut fds, time.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
        let ready = |i: usize| fds.get(i).is_some_and(|f| !f.revents().is_empty());
        if ready(0) && (&self.ended).read(&mut [0; 64])? == 0 {
            return Ok(None);
        }
        Ok(Some([ready(1), ready(2)]))
    }

    /// Whether a video device has come or changed, and whether one was opened or closed.
    fn events(&self, folder: Option<i32>) -> Result<(bool, bool)> {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut events = inotify::Reader::new(&self.inotify, &mut buffer);
        let (mut plugged, mut used) = (false, false);
        loop {
            match events.next() {
                Ok(e) if Some(e.wd()) == folder => {
                    let name = e.file_name().map(|n| n.to_bytes());
                    plugged |= name.is_some_and(|n| n.starts_with(b"video"));
                }
                Ok(e) => {
                    used = true;
                    plugged |= e.events().contains(ReadFlags::QUEUE_OVERFLOW);
                }
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => return Ok((plugged, used)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Watches all cameras and returns their numbers.
    fn look(&self) -> HashSet<u64> {
        let uses = WatchFlags::OPEN | WatchFlags::CLOSE;
        (self.cameras)()
            .into_iter()
            .filter(|c| {
                // Fails without the right to use it. udev may give that later, which is a change.
                inotify::add_watch(&self.inotify, &c.path, uses).is_ok()
            })
            .map(|c| c.device)
            .collect()
    }

    fn screen(&mut self) -> BTreeMap<u64, User> {
        let mut found = BTreeMap::new();
        for cast in &self.casts {
            let user = match (cast.process, cast.node, &self.graph) {
                (Some(id), ..) => {
                    let name = program(&Path::new("/proc").join(id.to_string()));
                    (!name.is_empty()).then(|| User {
                        name: self.names.readable(&name),
                        process: Some(id),
                    })
                }
                (None, Some(node), Some(graph)) => graph.reader(node, &mut self.names),
                _ => None,
            };
            found.extend(user.map(|u| (cast.id, u)));
        }
        found
    }

    fn current(&mut self) -> BTreeSet<String> {
        let (found, filters) = self
            .graph
            .as_ref()
            .map(|g| g.users(&mut self.names))
            .unwrap_or_default();
        let held = self.holders.iter().filter(|h| h.streams);
        let held: Vec<_> = held
            .filter(|h| !filters.contains(&h.id))
            .map(|h| User {
                name: self.names.readable(&h.program),
                process: Some(h.id),
            })
            .collect();
        let all = found.into_iter().chain(held);
        all.map(|u| {
            self.processes.insert(u.name.clone(), u.process);
            u.name
        })
        .collect()
    }
}

/// It reads the camera for others.
fn is_server(program: &str) -> bool {
    matches!(
        unwrapped(program),
        "pipewire" | "wireplumber" | "pipewire-media-session"
    )
}

// What PipeWire does with the cameras.

fn pipewire() -> Result<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let folder = var("PIPEWIRE_RUNTIME_DIR").or_else(|| var("XDG_RUNTIME_DIR"));
    let name = var("PIPEWIRE_REMOTE").unwrap_or_else(|| "pipewire-0".into());
    // `join` takes a full path as it is.
    Ok(PathBuf::from(folder.context("XDG_RUNTIME_DIR is not set")?).join(name))
}

const CORE: u32 = 0;
const CLIENT: u32 = 1;
const REGISTRY: u32 = 2;
const RUNNING: i64 = 3;
const LARGEST_MESSAGE: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Client,
    Node,
    Link,
}

#[derive(Debug)]
struct Object {
    kind: Kind,
    props: HashMap<String, String>,
    running: bool,
}

impl Object {
    fn get(&self, key: &str) -> &str {
        self.props.get(key).map_or("", String::as_str)
    }

    fn number(&self, key: &str) -> Option<u32> {
        self.get(key).parse().ok()
    }

    /// A shared screen is a source of video too, without this role.
    fn is_camera(&self) -> bool {
        self.kind == Kind::Node
            && self.get("media.class") == "Video/Source"
            && self.get("media.role") == "Camera"
            && self.get("api.v4l2.cap.driver") != "v4l2 loopback"
    }
}

/// The clients, nodes and links of PipeWire. Speaks its own protocol, which is small for someone
/// who only looks: messages of four numbers and a structure of typed values (SPA POD).
struct Graph {
    stream: UnixStream,
    input: Vec<u8>,
    sent: u32,
    /// The number that the next object gets on this connection.
    next: u32,
    /// From those numbers to the keys of `objects`.
    bound: HashMap<u32, u32>,
    objects: HashMap<u32, Object>,
}

impl Graph {
    fn connect(socket: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket)?;
        stream.set_write_timeout(Some(Duration::from_millis(200)))?;
        let mut graph = Self {
            stream,
            input: Vec::new(),
            sent: 0,
            next: REGISTRY + 1,
            bound: HashMap::new(),
            objects: HashMap::new(),
        };
        // Hello.
        graph.send(CORE, 1, &[int(4)])?;
        let name = [int(1), string("application.name"), string("linux-island")];
        graph.send(CLIENT, 2, &[structure(&name)])?;
        graph.send(CORE, 5, &[int(3), int(REGISTRY)])?;
        Ok(graph)
    }

    fn send(&mut self, to: u32, method: u32, values: &[Vec<u8>]) -> Result<()> {
        let body = structure(values);
        let mut message = Vec::new();
        for n in [to, method << 24 | body.len() as u32, self.sent, 0] {
            message.extend(n.to_le_bytes());
        }
        message.extend(body);
        self.sent = self.sent.wrapping_add(1);
        Ok(self.stream.write_all(&message)?)
    }

    /// Call it when there is something to read.
    fn read(&mut self) -> Result<()> {
        let mut buffer = [0; 1 << 16];
        let count = self.stream.read(&mut buffer)?;
        ensure!(count > 0, "PipeWire has ended");
        self.input.extend(&buffer[..count]);
        let input = std::mem::take(&mut self.input);
        let mut rest = &input[..];
        while let Some((head, body)) = rest.split_at_checked(16) {
            let word = |i: usize| number(&head[i * 4..]);
            let size = (word(1) & 0xff_ffff) as usize;
            ensure!(size <= LARGEST_MESSAGE, "a message of {size} bytes");
            let Some((body, after)) = body.split_at_checked(size) else {
                break;
            };
            self.message(word(0), word(1) >> 24, body)?;
            rest = after;
        }
        self.input = rest.to_vec();
        Ok(())
    }

    fn message(&mut self, from: u32, event: u32, body: &[u8]) -> Result<()> {
        let Some(Value::Struct(mut values)) = Values(body).next() else {
            return Ok(());
        };
        match (from, event) {
            // A question whether we are alive.
            (CORE, 2) => {
                if let (Some(a), Some(b)) = (values.int(), values.int()) {
                    self.send(CORE, 3, &[int(a as u32), int(b as u32)])?;
                }
            }
            (CORE, 4) => {
                self.bound
                    .remove(&(values.int().unwrap_or_default() as u32));
            }
            (REGISTRY, 0) => {
                let (Some(id), _, Some(Value::Text(name)), Some(version)) =
                    (values.int(), values.int(), values.next(), values.int())
                else {
                    return Ok(());
                };
                let kind = match name {
                    "PipeWire:Interface:Client" => Kind::Client,
                    "PipeWire:Interface:Node" => Kind::Node,
                    "PipeWire:Interface:Link" => Kind::Link,
                    _ => return Ok(()),
                };
                let (id, props) = (id as u32, values.dictionary());
                // Sound changes its state often, and links tell all at once.
                let sound = props
                    .get("media.class")
                    .is_some_and(|c| c.contains("Audio") || c.contains("Midi"));
                if sound {
                    return Ok(());
                }
                if kind != Kind::Link {
                    let all = [int(id), string(name), int(version as u32), int(self.next)];
                    self.send(REGISTRY, 1, &all)?;
                    self.bound.insert(self.next, id);
                    self.next += 1;
                }
                let object = Object {
                    kind,
                    props,
                    running: false,
                };
                self.objects.insert(id, object);
            }
            (REGISTRY, 1) => {
                let id = values.int().unwrap_or_default() as u32;
                self.objects.remove(&id);
                self.bound.retain(|_, global| *global != id);
            }
            (_, 0) => {
                let object = self
                    .bound
                    .get(&from)
                    .and_then(|id| self.objects.get_mut(id));
                let Some(object) = object else {
                    return Ok(());
                };
                if object.kind == Kind::Node {
                    // Number, two limits, what is new, two counts, state, error.
                    object.running = values.nth(6) == Some(Value::Int(RUNNING));
                    values.next();
                } else {
                    values.nth(1);
                }
                // Empty if they are not new.
                object.props.extend(values.dictionary());
            }
            _ => {}
        }
        Ok(())
    }

    fn user(&self, node: &Object, names: &mut Names) -> User {
        let client = node
            .number("client.id")
            .and_then(|id| self.objects.get(&id));
        User {
            name: names.find(&|key| {
                let of = |o: &Object| o.props.get(key).cloned();
                client.and_then(of).or_else(|| of(node))
            }),
            process: client.and_then(|c| {
                // PipeWire has the other one from the kernel. That is the portal, if the portal has
                // made the connection for the program.
                let portal = |id: &u32| {
                    let program = program(&Path::new("/proc").join(id.to_string()));
                    unwrapped(&program).starts_with("xdg-desktop-portal")
                };
                process(&|key| c.props.get(key).cloned())
                    .or_else(|| c.number("pipewire.sec.pid").filter(|id| !portal(id)))
            }),
        }
    }

    /// The program that gets what comes out of this node.
    fn reader(&self, node: u32, names: &mut Names) -> Option<User> {
        let mut links = self.objects.values().filter(|o| o.kind == Kind::Link);
        let link = links.find(|l| l.number("link.output.node") == Some(node))?;
        let reader = self.objects.get(&link.number("link.input.node")?)?;
        Some(self.user(reader, names)).filter(|u| u.name != "?")
    }

    /// The programs that get pictures from a camera, and the processes that only filter them.
    fn users(&self, names: &mut Names) -> (Vec<User>, HashSet<u32>) {
        let cameras = || self.objects.values().filter(|o| o.is_camera());
        // Who reads a camera and offers one is a filter, and its readers are found by themselves.
        let offers: HashSet<_> = cameras().filter_map(|c| c.number("client.id")).collect();
        let users = self.objects.values().filter_map(|link| {
            let end = |key| self.objects.get(&link.number(key)?).filter(|n| n.running);
            (link.kind == Kind::Link).then_some(())?;
            end("link.output.node").filter(|n| n.is_camera())?;
            let node = end("link.input.node")?;
            let id = node.number("client.id");
            if id.is_some_and(|id| offers.contains(&id)) || !node.get("node.link-group").is_empty()
            {
                return None;
            }
            Some(self.user(node, names))
        });
        let processes = offers
            .iter()
            .filter_map(|id| self.objects.get(id))
            .flat_map(|c| {
                let ids = ["pipewire.sec.pid", "application.process.id"];
                ids.into_iter().filter_map(|key| c.number(key))
            });
        (users.collect(), processes.collect())
    }
}

fn number(bytes: &[u8]) -> u32 {
    bytes
        .first_chunk()
        .map_or(0, |b: &[u8; 4]| u32::from_le_bytes(*b))
}

#[derive(Debug, PartialEq)]
enum Value<'a> {
    Int(i64),
    Text(&'a str),
    Struct(Values<'a>),
    Other,
}

/// Values one after the other, each with its size, its type and up to a multiple of 8 bytes.
#[derive(Debug, PartialEq)]
struct Values<'a>(&'a [u8]);

impl<'a> Iterator for Values<'a> {
    type Item = Value<'a>;

    fn next(&mut self) -> Option<Value<'a>> {
        let (head, rest) = self.0.split_at_checked(8)?;
        let (body, _) = rest.split_at_checked(number(head) as usize)?;
        self.0 = rest
            .get(body.len().next_multiple_of(8)..)
            .unwrap_or_default();
        Some(match number(&head[4..]) {
            3 | 4 => Value::Int(i64::from(number(body).cast_signed())),
            5 => Value::Int(body.first_chunk().map_or(0, |b| i64::from_le_bytes(*b))),
            8 => {
                let text = body.split(|b| *b == 0).next().unwrap_or_default();
                std::str::from_utf8(text).map_or(Value::Other, Value::Text)
            }
            14 => Value::Struct(Values(body)),
            _ => Value::Other,
        })
    }
}

impl Values<'_> {
    fn int(&mut self) -> Option<i64> {
        match self.next()? {
            Value::Int(n) => Some(n),
            _ => None,
        }
    }

    fn dictionary(&mut self) -> HashMap<String, String> {
        let Some(Value::Struct(mut all)) = self.next() else {
            return HashMap::new();
        };
        // Their count.
        all.next();
        let mut found = HashMap::new();
        while let (Some(key), Some(value)) = (all.next(), all.next()) {
            if let (Value::Text(k), Value::Text(v)) = (key, value) {
                found.insert(k.to_owned(), v.to_owned());
            }
        }
        found
    }
}

fn value(kind: u32, body: &[u8]) -> Vec<u8> {
    let mut all = (body.len() as u32).to_le_bytes().to_vec();
    all.extend(kind.to_le_bytes());
    all.extend(body);
    all.resize(all.len().next_multiple_of(8), 0);
    all
}

fn int(n: u32) -> Vec<u8> {
    value(4, &n.to_le_bytes())
}

fn string(s: &str) -> Vec<u8> {
    value(8, &[s.as_bytes(), b"\0"].concat())
}

fn structure(values: &[Vec<u8>]) -> Vec<u8> {
    value(14, &values.concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::tests::{Private, cpu, wait_for, wakes};
    use pulseaudio::protocol::{
        ChannelMap, CorkStreamParams, CreateRecordStreamReply, RecordStreamParams, SampleFormat,
        SampleSpec,
        stream::{BufferAttr, StreamFlags},
    };
    use std::{
        ffi::CStr,
        fs::File,
        os::fd::AsRawFd,
        process::{Child, Command, Stdio},
        sync::mpsc::{Receiver, channel},
    };

    const SOON: Duration = Duration::from_secs(5);
    const NEVER: Duration = Duration::from_millis(900);

    /// They look at the threads of this program by their names.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn props(all: &[(&CStr, &str)]) -> Props {
        let mut p = Props::new();
        for (key, value) in all {
            p.set_bytes(key, [value.as_bytes(), b"\0"].concat());
        }
        p
    }

    fn set(all: &[&str]) -> BTreeSet<String> {
        all.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn only_what_lasts_counts() {
        let begin = Instant::now();
        let at = |ms| begin + Duration::from_millis(ms);
        let mut s = Steady::default();
        assert_eq!(s.update(&set(&["a"]), at(0)), None);
        assert_eq!(s.next(), Some(at(300)));
        // A blip.
        assert_eq!(s.update(&set(&[]), at(200)), None);
        assert_eq!(s.next(), None);
        assert_eq!(s.update(&set(&["a"]), at(250)), None);
        assert_eq!(s.update(&set(&["a", "b"]), at(400)), None);
        let list = |all: &[&str]| Some(all.iter().map(|s| (*s).to_owned()).collect());
        assert_eq!(s.update(&set(&["a", "b"]), at(550)), list(&["a"]));
        assert_eq!(s.update(&set(&["a", "b"]), at(700)), list(&["a", "b"]));
        // A short pause.
        assert_eq!(s.update(&set(&["b"]), at(800)), None);
        assert_eq!(s.update(&set(&["a", "b"]), at(1050)), None);
        assert_eq!(s.update(&set(&["b"]), at(1100)), None);
        assert_eq!(s.update(&set(&["b"]), at(1400)), list(&["b"]));
        assert_eq!(s.next(), None);
    }

    #[test]
    fn tells_programs_from_meters_and_filters() {
        let source = |index, monitor_of_sink_index| SourceInfo {
            index,
            monitor_of_sink_index,
            ..SourceInfo::default()
        };
        let sources = [source(1, None), source(2, Some(9))];
        let stream = |all: &[(&CStr, &str)]| SourceOutputInfo {
            source_index: 1,
            client_index: Some(5),
            props: props(all),
            ..SourceOutputInfo::default()
        };
        let plain = stream(&[(c"node.virtual", "true"), (c"node.passive", "true")]);
        assert!(records(&plain, &sources));
        for other in [
            SourceOutputInfo {
                source_index: 2,
                ..plain.clone()
            },
            SourceOutputInfo {
                source_index: u32::MAX,
                ..plain.clone()
            },
            SourceOutputInfo {
                corked: true,
                ..plain.clone()
            },
            SourceOutputInfo {
                resample_method: Some(c"peaks".into()),
                ..plain.clone()
            },
            SourceOutputInfo {
                client_index: None,
                owner_module_index: Some(3),
                ..plain.clone()
            },
            stream(&[(c"stream.monitor", "true")]),
            stream(&[(c"node.link-group", "filter-chain-4127-8")]),
            stream(&[(c"application.id", "org.PulseAudio.pavucontrol")]),
        ] {
            assert!(!records(&other, &sources), "{other:?}");
        }
    }

    #[test]
    fn makes_names_readable() {
        let folder = std::env::temp_dir().join(format!("island-names-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("org.example.Camera.desktop"),
            "[Desktop Entry]\nName=Nice\n",
        )
        .unwrap();
        assert_eq!(entry_in(&folder, "camera").as_deref(), Some("Nice"));
        assert_eq!(
            entry_in(&folder, "org.example.Camera").as_deref(),
            Some("Nice")
        );
        assert_eq!(entry_in(&folder, "example"), None);
        fs::remove_dir_all(folder).unwrap();

        let name = |all: &[(&str, &str)]| {
            let all: HashMap<_, _> = all.iter().copied().collect();
            Names::default().find(&|key| all.get(key).map(|s| (*s).to_owned()))
        };
        let (app, binary) = ("application.name", "application.process.binary");
        assert_eq!(name(&[(app, "Xyz input"), (binary, "xyz-bin")]), "Xyz");
        assert_eq!(
            name(&[(app, "WEBRTC VoiceEngine"), (binary, ".Talk-wrapped")]),
            "Talk"
        );
        assert_eq!(name(&[(app, "ALSA plug-in [xyz]"), (binary, "xyz")]), "xyz");
        assert_eq!(name(&[("node.name", "xyz")]), "xyz");
    }

    #[test]
    fn knows_cameras_and_their_buffers() {
        assert!(takes_pictures(
            "E:ID_V4L_VERSION=2\nE:ID_V4L_CAPABILITIES=:capture:\n"
        ));
        assert!(!takes_pictures("E:ID_V4L_CAPABILITIES=:\n"));
        assert!(from_video(
            "size:\t4096\ncount:\t2\nexp_name:\tvideobuf2_dma_sg\n"
        ));
        assert!(!from_video("size:\t4096\nexp_name:\tasahi\n"));
    }

    /// As `message` gets it, after the head.
    fn global(id: u32, kind: &str, all: &[(&str, &str)]) -> Vec<u8> {
        let name = format!("PipeWire:Interface:{kind}");
        structure(&[int(id), int(0), string(&name), int(3), dictionary(all)])
    }

    fn dictionary(all: &[(&str, &str)]) -> Vec<u8> {
        let mut items = vec![int(all.len() as u32)];
        items.extend(all.iter().flat_map(|(k, v)| [string(k), string(v)]));
        structure(&items)
    }

    /// The camera of this computer goes through a filter, which is a camera for others.
    #[test]
    fn looks_behind_a_filter() {
        let (stream, _server) = UnixStream::pair().unwrap();
        let mut g = Graph {
            stream,
            input: Vec::new(),
            sent: 0,
            next: 3,
            bound: HashMap::new(),
            objects: HashMap::new(),
        };
        let camera = [("media.class", "Video/Source"), ("media.role", "Camera")];
        let with = |client| [&[("client.id", client)], &camera[..]].concat();
        let reader = |client| [("client.id", client), ("media.class", "Stream/Input/Video")];
        for (id, kind, all) in [
            (10, "Client", vec![("application.name", "Manager")]),
            (
                11,
                "Client",
                vec![("application.name", "Filter"), ("pipewire.sec.pid", "77")],
            ),
            (12, "Client", vec![("application.name", "Xyz")]),
            (20, "Node", with("10")),
            (21, "Node", reader("11").to_vec()),
            (22, "Node", with("11")),
            (23, "Node", reader("12").to_vec()),
            (
                30,
                "Link",
                vec![("link.output.node", "20"), ("link.input.node", "21")],
            ),
            (
                31,
                "Link",
                vec![("link.output.node", "22"), ("link.input.node", "23")],
            ),
            // Sound is not looked at.
            (40, "Node", vec![("media.class", "Stream/Input/Audio")]),
        ] {
            g.message(REGISTRY, 0, &global(id, kind, &all)).unwrap();
        }
        assert!(!g.objects.contains_key(&40));
        let users = |g: &Graph| {
            let (users, filters) = g.users(&mut Names::default());
            let names = users.into_iter().map(|u| u.name);
            (names.collect::<BTreeSet<_>>(), filters)
        };
        // Who gets a screen is found in the same way, running or not.
        let reader = |node| g.reader(node, &mut Names::default());
        let filter = User {
            name: "Filter".into(),
            process: Some(77),
        };
        assert_eq!(reader(20), Some(filter));
        assert_eq!(reader(22).unwrap().process, None);
        assert_eq!(reader(23), None);
        assert_eq!(users(&g).0, set(&[]));
        let state = |g: &mut Graph, id, state: u32| {
            let proxy = *g.bound.iter().find(|(_, o)| **o == id).unwrap().0;
            let long = value(5, &1_u64.to_le_bytes());
            let state = value(3, &state.to_le_bytes());
            let none = value(1, &[]);
            let info = [
                int(id),
                int(1),
                int(1),
                long,
                int(1),
                int(1),
                state,
                none,
                dictionary(&[]),
            ];
            g.message(proxy, 0, &structure(&info)).unwrap();
        };
        for id in [20, 21, 22, 23] {
            state(&mut g, id, 3);
        }
        assert_eq!(users(&g), (set(&["Xyz"]), HashSet::from([77])));
        // Paused, and again.
        state(&mut g, 23, 2);
        assert_eq!(users(&g).0, set(&[]));
        state(&mut g, 23, 3);
        assert_eq!(users(&g).0, set(&["Xyz"]));
        g.message(REGISTRY, 1, &structure(&[int(31)])).unwrap();
        assert_eq!(users(&g).0, set(&[]));
        // Nonsense does no harm.
        g.message(REGISTRY, 0, &[1, 2, 3]).unwrap();
        g.message(REGISTRY, 0, &structure(&[string("x")])).unwrap();
        assert_eq!(Values(&[255; 40]).next(), None);
    }

    fn names(users: &[User]) -> Vec<&str> {
        users.iter().map(|u| u.name.as_str()).collect()
    }

    fn next(got: &Receiver<State>) -> State {
        got.recv_timeout(SOON).expect("no change")
    }

    fn quiet(got: &Receiver<State>, time: Duration) {
        let more = got.recv_timeout(time);
        assert!(more.is_err(), "{more:?}");
    }

    /// A stream as programs with PulseAudio have it. Its number is the channel.
    fn record(link: &mut Link, source: &CStr, corked: bool, meter: bool) -> u32 {
        link.send(&Call::CreateRecordStream(RecordStreamParams {
            sample_spec: SampleSpec {
                format: SampleFormat::Float32Le,
                channels: 1,
                sample_rate: 48_000,
            },
            channel_map: ChannelMap::mono(),
            source_name: Some(source.into()),
            buffer_attr: BufferAttr::default(),
            flags: StreamFlags {
                start_corked: corked,
                peak_detect: meter,
                ..StreamFlags::default()
            },
            props: props(&[(c"media.name", "test"), (c"application.name", "Xyz input")]),
            ..RecordStreamParams::default()
        }))
        .unwrap();
        answer(link);
        link.parse::<CreateRecordStreamReply>().unwrap().channel
    }

    fn answer(link: &mut Link) {
        loop {
            match link.read().unwrap() {
                Message::Reply(_) => return,
                Message::Failed(_) => panic!("refused"),
                _ => {}
            }
        }
    }

    /// Ends when dropped.
    struct Running(Child);

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn program(server: &Private, line: &str) -> Running {
        let words: Vec<_> = line.split(' ').collect();
        let child = Command::new(words[0])
            .args(&words[1..])
            .env("XDG_RUNTIME_DIR", server.folder())
            .env("PIPEWIRE_RUNTIME_DIR", server.folder())
            .env_remove("PIPEWIRE_REMOTE")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        Running(child.unwrap())
    }

    #[test]
    fn hears_who_records() {
        let _alone = lock(&ONE_AT_A_TIME);
        let Some(mut server) = Private::start("capture") else {
            return;
        };
        server.add("mic", "media.class=Audio/Source/Virtual");
        server.add("out", "device.description=Out");
        let (sender, got) = channel();
        let handle = start_at(
            server.socket(),
            server.folder().join("pipewire-0"),
            Vec::new,
            move |s| sender.send(s).is_ok(),
        )
        .unwrap();
        quiet(&got, NEVER);

        // The output, a level meter and a paused stream.
        let mut link = Link::connect(&server.socket()).unwrap();
        record(&mut link, c"out.monitor", false, false);
        record(&mut link, c"mic", false, true);
        let paused = record(&mut link, c"mic", true, false);
        quiet(&got, NEVER);
        let cork = |link: &mut Link, cork| {
            link.send(&Call::CorkRecordStream(CorkStreamParams {
                channel: paused,
                cork,
            }))
            .unwrap();
            answer(link);
        };
        let begin = Instant::now();
        cork(&mut link, false);
        assert_eq!(names(&next(&got).microphone), ["Xyz"]);
        eprintln!("microphone: on after {:?}", begin.elapsed());
        let begin = Instant::now();
        cork(&mut link, true);
        assert!(next(&got).microphone.is_empty());
        eprintln!("microphone: off after {:?}", begin.elapsed());
        // Too short.
        cork(&mut link, false);
        thread::sleep(Duration::from_millis(120));
        cork(&mut link, true);
        quiet(&got, NEVER);
        link.writer.close();

        // One that speaks to PipeWire itself.
        let file = server.folder().join("x.wav");
        let recorder = program(
            &server,
            &format!("pw-record --target mic {}", file.display()),
        );
        let one = next(&got).microphone;
        assert_eq!(names(&one), ["pw-record"]);
        assert_eq!(one[0].process, Some(recorder.0.id()));
        quiet(&got, Duration::from_millis(400));
        let before = wakes("microphone");
        quiet(&got, Duration::from_secs(2));
        assert_eq!(
            wakes("microphone"),
            before,
            "woken up while nothing happens"
        );
        drop(recorder);
        assert!(next(&got).microphone.is_empty());

        // A filter holds the microphone for nobody, until somebody listens to it.
        let filter = program(
            &server,
            "pw-loopback -C mic --capture-props={node.virtual=true} \
             --playback-props={media.class=Audio/Source,node.name=clean}",
        );
        wait_for(|| server.run("pw-dump").contains("\"clean\"").then_some(()));
        quiet(&got, NEVER);
        let recorder = program(
            &server,
            &format!("pw-record --target clean {}", file.display()),
        );
        assert_eq!(names(&next(&got).microphone), ["pw-record"]);
        drop(recorder);
        assert!(next(&got).microphone.is_empty());
        drop(filter);

        drop(server);
        drop(handle);
        wait_for(|| wakes("microphone").is_empty().then_some(()));
    }

    /// Files that stand for cameras: they can be opened, one of them mapped, and wake up nothing.
    fn pretend(path: &str) -> Vec<Camera> {
        let (path, device) = (path.into(), fs::metadata(path).unwrap().st_rdev());
        vec![Camera { path, device }]
    }

    #[test]
    fn sees_who_has_a_camera_with_buffers() {
        let _alone = lock(&ONE_AT_A_TIME);
        let (sender, got) = channel();
        let nowhere = || PathBuf::from("/nonexistent/socket");
        let handle = start_at(
            nowhere(),
            nowhere(),
            || pretend("/dev/zero"),
            move |s| sender.send(s).is_ok(),
        )
        .unwrap();
        quiet(&got, NEVER);
        let before = wakes("camera");
        quiet(&got, Duration::from_secs(1));
        assert_eq!(wakes("camera"), before, "woken up while nothing happens");

        // Open alone is no use.
        let file = File::open("/dev/zero").unwrap();
        quiet(&got, NEVER);
        let map = || {
            // SAFETY: a new mapping, which nobody reads.
            let at = unsafe {
                let (read, shared) = (libc::PROT_READ, libc::MAP_SHARED);
                libc::mmap(
                    std::ptr::null_mut(),
                    4096,
                    read,
                    shared,
                    file.as_raw_fd(),
                    0,
                )
            };
            assert_ne!(at, libc::MAP_FAILED);
            at
        };
        // SAFETY: what `map` has returned, once.
        let unmap = |at| assert_eq!(unsafe { libc::munmap(at, 4096) }, 0);
        let begin = Instant::now();
        let at = map();
        let own = super::program(Path::new("/proc/self"));
        let user = User {
            name: own.clone(),
            process: Some(std::process::id()),
        };
        assert_eq!(next(&got).camera, [user]);
        eprintln!("camera: on after {:?}", begin.elapsed());
        let begin = Instant::now();
        unmap(at);
        assert!(next(&got).camera.is_empty());
        eprintln!("camera: off after {:?}", begin.elapsed());
        let at = map();
        assert_eq!(names(&next(&got).camera), [own.as_str()]);
        let begin = Instant::now();
        drop(file);
        assert!(next(&got).camera.is_empty());
        eprintln!("camera: closed after {:?}", begin.elapsed());
        unmap(at);
        drop(handle);
        wait_for(|| wakes("camera").is_empty().then_some(()));
    }

    /// Needs GStreamer with its plugin for PipeWire, which is not in the development shell.
    #[test]
    fn asks_a_private_pipewire_for_users_of_the_camera() {
        let _alone = lock(&ONE_AT_A_TIME);
        let found = Command::new("gst-inspect-1.0")
            .args(["--exists", "pipewiresrc"])
            .status();
        if !found.is_ok_and(|s| s.success()) {
            eprintln!("skipped, no GStreamer");
            return;
        }
        let Some(server) = Private::start("camera") else {
            return;
        };
        let offer = |from: &str, name: &str| {
            let line = format!(
                "gst-launch-1.0 {from} ! videoconvert ! pipewiresink mode=provide \
                 stream-properties=p,node.name={name},media.class=Video/Source,media.role=Camera"
            );
            let child = program(&server, &line);
            let name = format!("\"{name}\"");
            wait_for(|| server.run("pw-dump").contains(&name).then_some(()));
            child
        };
        let read = |name: &str| {
            let line =
                format!("gst-launch-1.0 pipewiresrc target-object={name} ! video/x-raw ! fakesink");
            program(&server, &line)
        };
        let camera = offer("videotestsrc is-live=true", "cam");
        let (sender, got) = channel();
        let _handle = start_at(
            PathBuf::from("/nonexistent/socket"),
            server.folder().join("pipewire-0"),
            || pretend("/dev/full"),
            move |s| sender.send(s).is_ok(),
        )
        .unwrap();
        // PipeWire is asked only while a camera is open.
        let reader = read("cam");
        quiet(&got, Duration::from_secs(2));
        let _open = File::open("/dev/full").unwrap();
        assert_eq!(names(&next(&got).camera), ["gst-launch-1.0"]);
        drop(reader);
        assert!(next(&got).camera.is_empty());

        let filter = offer("pipewiresrc target-object=cam ! video/x-raw", "better");
        quiet(&got, Duration::from_secs(2));
        let reader = read("better");
        assert_eq!(names(&next(&got).camera), ["gst-launch-1.0"]);
        // The stream has to be that of the reader.
        drop(reader);
        assert!(next(&got).camera.is_empty());
        drop(filter);
        drop(camera);
    }

    /// Only looks: cargo test capture::tests::shows -- --ignored --nocapture
    #[test]
    #[ignore = "needs the devices of the user"]
    fn shows_what_is_used_now() {
        for c in cameras() {
            println!("{}", c.path.display());
        }
        let begin = Instant::now();
        println!(
            "{:?} in {:?}",
            holders(&HashSet::new()).len(),
            begin.elapsed()
        );
        let _handle = start(|s| {
            println!("{s:?}");
            true
        })
        .unwrap();
        let seconds = std::env::var("SECONDS_TO_SHOW")
            .ok()
            .and_then(|s| s.parse().ok());
        thread::sleep(Duration::from_secs(3));
        let before = (
            wakes("camera"),
            wakes("microphone"),
            cpu(std::process::id()),
        );
        thread::sleep(Duration::from_secs(seconds.unwrap_or(5)));
        println!("{before:?}");
        println!(
            "{:?}",
            (
                wakes("camera"),
                wakes("microphone"),
                cpu(std::process::id())
            )
        );
    }
}
