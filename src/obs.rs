//! What OBS Studio records and streams, and buttons for it.
//!
//! OBS has a WebSocket server since version 28 (obs-websocket 5), which is off until the user
//! switches it on. Its settings with the password are in
//! plugin_config/obs-websocket/config.json. The password goes nowhere but into the answer to the
//! server on 127.0.0.1, which is a hash, so nothing here may print a `Config`.
//!
//! Each start of OBS makes a file in logs/, and each start of the server writes to it. So one
//! thread sleeps until a log comes, then until it grows, and then until the server says
//! something. It asks on its own only during a stream, as nobody tells about lost frames.
//!
//! All of it was read from the sources of OBS 33.0.3 and tried with it.

use std::{
    collections::{BTreeSet, VecDeque},
    fs::{self, File},
    hash::{BuildHasher, Hasher, RandomState},
    io::{ErrorKind, PipeReader, PipeWriter, Read, Write, pipe},
    mem::MaybeUninit,
    net::{Ipv4Addr, SocketAddr, TcpStream},
    os::fd::{FromRawFd, OwnedFd},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::inotify::{self, WatchFlags},
    io::Errno,
};
use serde_json::{Value, json};

/// Between two looks at a stream.
const TICK: Duration = Duration::from_secs(2);
/// The server answers before OBS has loaded, but only that it is too early.
const LOADING: Duration = Duration::from_millis(500);
/// The log gets many lines at once.
const TOGETHER: Duration = Duration::from_millis(50);
/// For the server to answer. It is on this computer.
const PATIENCE: Duration = Duration::from_secs(3);
/// How far back the numbers of a stream look.
const WINDOW: Duration = Duration::from_secs(10);
/// OBS counts the frames that left the encoder, and with x264 that is almost a second behind.
/// Within this the clock here is the better one, or the time would jump back at a pause.
const BEHIND: Duration = Duration::from_secs(3);
/// A connection that ends sooner was none.
const AT_ONCE: Duration = Duration::from_secs(1);
const MAX_MESSAGE: usize = 4 << 20;
const MAX_HEAD: usize = 16 << 10;
const MAX_CONFIG: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recording {
    /// As if it had begun then, without the pauses.
    Running {
        since: Instant,
    },
    Paused {
        time: Duration,
    },
}

impl Recording {
    /// The length of the video so far.
    pub fn time(&self) -> Duration {
        match self {
            Self::Running { since } => since.elapsed(),
            Self::Paused { time } => *time,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    pub since: Instant,
    /// The connection is lost, and OBS tries again.
    pub reconnecting: bool,
    /// How full the queue to the network is, in percent and in steps of 10.
    pub congestion: u8,
    /// Frames that the network was too slow for, in percent of the last seconds.
    pub dropped: u8,
    /// In steps of 100. `None` for the first seconds.
    pub kbits: Option<u32>,
}

/// An OBS that does nothing has one too.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub recording: Option<Recording>,
    pub stream: Option<Stream>,
    /// Whether there is a replay to save.
    pub replay: bool,
    /// The one that viewers see.
    pub scene: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Recording,
    Replay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// OBS runs, but its WebSocket server is switched off, as it is at first.
    ServerOff,
    /// The password in the settings is not the one of the server. That is so if OBS was started
    /// with --websocket_password.
    NeedsPassword,
    /// Something answers at the port, but not like OBS.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `None` without OBS, or without its server.
    State(Option<State>),
    /// Just now. For a recording it comes before the state that no longer has it. If OBS split
    /// the recording, it is the last file.
    Saved { path: PathBuf, kind: Kind },
    /// Once, until a connection worked.
    Problem(Problem),
}

/// None ends a stream: one wrong press would do that in public.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Command {
    /// OBS ignores it without a word if the recording uses the encoder of the stream.
    Pause,
    Resume,
    StopRecording,
    SaveReplay,
}

impl Command {
    const ALL: [(Self, &str); 4] = [
        (Self::Pause, "PauseRecord"),
        (Self::Resume, "ResumeRecord"),
        (Self::StopRecording, "StopRecord"),
        (Self::SaveReplay, "SaveReplayBuffer"),
    ];
}

/// Ends the thread when dropped.
pub struct Handle {
    /// A byte for each command.
    commands: PipeWriter,
}

impl Handle {
    /// Does nothing without OBS. What it did comes as an event.
    pub fn send(&self, command: Command) {
        let _ = (&self.commands).write(&[command as u8]);
    }
}

/// Calls `changed` in a thread for each event, until it returns `false`. It waits for OBS if it
/// does not run or is not installed.
pub fn start(changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let folder = |name| {
        let folder = PathBuf::from(std::env::var_os(name)?);
        folder.is_absolute().then_some(folder)
    };
    let home = folder("HOME").context("HOME is not set")?;
    let config = folder("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let places = vec![
        config.join("obs-studio"),
        home.join(".var/app/com.obsproject.Studio/config/obs-studio"),
    ];
    start_at(places, obs, changed)
}

fn start_at(
    places: Vec<PathBuf>,
    find: impl Fn() -> Option<OwnedFd> + Send + 'static,
    changed: impl Fn(Event) -> bool + Send + 'static,
) -> Result<Handle> {
    let (reader, commands) = pipe()?;
    thread::Builder::new().name("obs".into()).spawn(move || {
        let service = Service {
            places,
            find: Box::new(find),
            changed: Box::new(changed),
            watch: None,
            obs: None,
            session: None,
            refused: None,
            told: Vec::new(),
            last: None,
            alive: true,
        };
        if let Err(e) = service.run(&reader) {
            eprintln!("nothing of OBS: {e:#}");
        }
    })?;
    Ok(Handle { commands })
}

struct Service {
    /// The folders of OBS, which need not exist.
    places: Vec<PathBuf>,
    /// The running OBS. It becomes readable when OBS ends.
    find: Box<dyn Fn() -> Option<OwnedFd> + Send>,
    changed: Box<dyn Fn(Event) -> bool + Send>,
    /// Only without a session.
    watch: Option<Watch>,
    obs: Option<OwnedFd>,
    session: Option<Session>,
    /// What did not work with this OBS. Each try writes to the log, so that another try would
    /// follow for ever.
    refused: Option<Config>,
    told: Vec<Problem>,
    last: Option<State>,
    alive: bool,
}

impl Service {
    fn run(mut self, commands: &PipeReader) -> Result<()> {
        loop {
            if self.session.is_none() {
                self.look()?;
            }
            if !self.alive || !self.wait(commands)? {
                return Ok(());
            }
        }
    }

    /// For OBS and its server.
    fn look(&mut self) -> Result<()> {
        let newest = self.places.iter().filter_map(|p| newest_log(p));
        let newest = newest.max().map(|(_, log)| log);
        // Before all else is read, so that no change is missed.
        let wanted = Watch::wanted(&self.places, newest.as_deref());
        if self.watch.as_ref().is_none_or(|w| w.paths != wanted) {
            self.watch = Some(Watch::new(wanted)?);
        }
        if self.obs.is_none() && newest.is_some() {
            self.obs = (self.find)();
        }
        self.publish(None);
        let place = newest.as_deref().and_then(|log| log.parent()?.parent());
        let Some(place) = place.filter(|_| self.obs.is_some()) else {
            return Ok(());
        };
        // At the first start there is none yet.
        let Some(config) = Config::read(place) else {
            return Ok(());
        };
        if !config.enabled {
            self.problem(Problem::ServerOff);
            return Ok(());
        }
        if self.refused.as_ref() == Some(&config) {
            return Ok(());
        }
        match Session::open(&config) {
            Ok(session) => {
                self.session = Some(session);
                self.watch = None;
                self.refused = None;
                self.told.clear();
            }
            // The log says when it is there.
            Err(Closed::ABSENT | Closed::LEAVING) => {}
            Err(why) => {
                self.refused = Some(config);
                self.problem(match why {
                    Closed::PASSWORD => Problem::NeedsPassword,
                    _ => Problem::Failed,
                });
            }
        }
        Ok(())
    }

    fn send(&mut self, event: Event) {
        self.alive = self.alive && (self.changed)(event);
    }

    fn problem(&mut self, problem: Problem) {
        if !self.told.contains(&problem) {
            self.told.push(problem);
            self.send(Event::Problem(problem));
        }
    }

    fn publish(&mut self, state: Option<State>) {
        if self.last != state {
            self.last.clone_from(&state);
            self.send(Event::State(state));
        }
    }

    /// `false` at the end.
    fn wait(&mut self, commands: &PipeReader) -> Result<bool> {
        let mut waits = vec![PollFd::new(commands, PollFlags::IN)];
        if let Some(session) = &self.session {
            waits.push(PollFd::new(&session.socket.stream, PollFlags::IN));
        } else {
            let Some(watch) = &self.watch else {
                return Ok(false);
            };
            waits.push(PollFd::new(&watch.events, PollFlags::IN));
            waits.extend(self.obs.iter().map(|o| PollFd::new(o, PollFlags::IN)));
        }
        let next = self.session.as_ref().and_then(|s| s.next);
        let timeout = next.map(|next| {
            let left = next.saturating_duration_since(Instant::now());
            Timespec {
                tv_sec: left.as_secs() as _,
                tv_nsec: left.subsec_nanos() as _,
            }
        });
        match poll(&mut waits, timeout.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
        let ready = |i: usize| waits.get(i).is_some_and(|w| !w.revents().is_empty());
        let (commanded, changed, ended) = (ready(0), ready(1), ready(2));
        drop(waits);

        let mut command = None;
        if commanded {
            let mut byte = [0];
            if (&mut &*commands).read(&mut byte)? == 0 {
                return Ok(false);
            }
            command = Command::ALL.get(byte[0] as usize);
        }
        if let Some(session) = &mut self.session {
            let mut events = Vec::new();
            let result = session.step(changed, command.map(|c| c.1), &mut events);
            let state = session.state();
            for event in events {
                self.send(event);
            }
            match result {
                Ok(()) if state.is_some() => self.publish(state),
                Ok(()) => {}
                Err(why) => self.lost(why),
            }
            return Ok(true);
        }
        if changed {
            thread::sleep(TOGETHER);
            if let Some(watch) = &self.watch {
                watch.clear();
            }
        }
        if ended {
            self.obs = None;
            self.refused = None;
        }
        Ok(true)
    }

    fn lost(&mut self, why: Closed) {
        let Some(session) = self.session.take() else {
            return;
        };
        // The user threw the island out, or it would go on like this.
        let at_once = session.opened.elapsed() < AT_ONCE && why != Closed::LEAVING;
        if why == Closed::THROWN_OUT || at_once {
            self.refused = Some(session.config);
        }
    }
}

/// The process of OBS that runs, also inside a sandbox.
fn obs() -> Option<OwnedFd> {
    let processes = fs::read_dir("/proc").ok()?.flatten();
    processes
        .filter_map(|p| p.file_name().to_str()?.parse::<libc::pid_t>().ok())
        .filter(|pid| {
            // The second one is that of NixOS.
            fs::read(format!("/proc/{pid}/comm"))
                .is_ok_and(|name| matches!(name.trim_ascii(), b"obs" | b".obs-wrapped"))
        })
        .find_map(|pid| {
            // SAFETY: it takes two numbers, and gives a new descriptor that belongs to nobody yet.
            unsafe {
                let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0);
                (fd >= 0).then(|| OwnedFd::from_raw_fd(fd as _))
            }
        })
}

/// With its time.
fn newest_log(place: &Path) -> Option<(std::time::SystemTime, PathBuf)> {
    let logs = fs::read_dir(place.join("logs")).ok()?.flatten();
    logs.filter_map(|log| {
        let about = log.metadata().ok().filter(|a| a.is_file())?;
        Some((about.modified().ok()?, log.path()))
    })
    .max()
}

/// Wakes the thread when OBS starts or writes to its log.
struct Watch {
    events: OwnedFd,
    paths: BTreeSet<PathBuf>,
}

impl Watch {
    fn wanted(places: &[PathBuf], log: Option<&Path>) -> BTreeSet<PathBuf> {
        let logs = places.iter().map(|p| p.join("logs"));
        let mut paths: BTreeSet<_> = logs.clone().filter(|l| l.is_dir()).collect();
        // Only if OBS never ran: the first part of each way that is there.
        if paths.is_empty() {
            paths = logs
                .filter_map(|l| l.ancestors().find(|p| p.is_dir()).map(Path::to_owned))
                .collect();
        }
        paths.extend(log.map(Path::to_owned));
        paths
    }

    fn new(paths: BTreeSet<PathBuf>) -> Result<Self> {
        let events = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        for path in &paths {
            let on = match path.is_dir() {
                true => WatchFlags::CREATE | WatchFlags::MOVED_TO,
                false => WatchFlags::MODIFY,
            };
            // One that is gone again is noticed at the next look.
            let _ = inotify::add_watch(&events, path, on);
        }
        Ok(Self { events, paths })
    }

    /// What exactly happened does not matter.
    fn clear(&self) {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.events, &mut buffer);
        while reader.next().is_ok() {}
    }
}

/// Of the server. It has no `Debug`, as it has the password.
#[derive(Clone, PartialEq)]
struct Config {
    enabled: bool,
    port: u16,
    password: String,
}

impl Config {
    /// What is missing is as OBS has it at first.
    fn read(place: &Path) -> Option<Self> {
        let file = File::open(place.join("plugin_config/obs-websocket/config.json")).ok()?;
        let mut text = Vec::new();
        file.take(MAX_CONFIG).read_to_end(&mut text).ok()?;
        // While OBS writes it, it is no JSON. The log grows after that.
        let all: Value = serde_json::from_slice(&text).ok()?;
        let port = all["server_port"].as_u64().map(u16::try_from);
        Some(Self {
            enabled: all["server_enabled"].as_bool().unwrap_or(false),
            port: port.and_then(Result::ok).unwrap_or(4455),
            password: all["server_password"].as_str().unwrap_or("").to_owned(),
        })
    }
}

/// Why a connection ended, with the numbers of WebSocket and of OBS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Closed(u16);

impl Closed {
    /// Nobody listens. Not a number of a server.
    const ABSENT: Self = Self(0);
    const LEAVING: Self = Self(1001);
    const WRONG: Self = Self(1002);
    /// Without a goodbye.
    const LOST: Self = Self(1006);
    const TOO_BIG: Self = Self(1009);
    const PASSWORD: Self = Self(4009);
    const THROWN_OUT: Self = Self(4011);
}

/// Scenes and outputs.
const EVENTS: u32 = 1 << 2 | 1 << 6;

const RECORD: &str = "GetRecordStatus";
const STREAM: &str = "GetStreamStatus";
const REPLAY: &str = "GetReplayBufferStatus";
const SCENE: &str = "GetCurrentProgramScene";

/// With an OBS that has let the island in.
struct Session {
    socket: Socket,
    config: Config,
    opened: Instant,
    state: State,
    /// Questions without an answer yet. Until then the state is not complete.
    open: usize,
    loading: bool,
    /// The outputs that have stopped. For a moment OBS goes on to call them active.
    over: BTreeSet<&'static str>,
    /// When to ask again.
    next: Option<Instant>,
    /// The file after a split. OBS itself goes on to name the first one.
    file: Option<String>,
    samples: VecDeque<Sample>,
}

/// Of a stream, since it began or was connected again.
#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    bytes: u64,
    dropped: u64,
    frames: u64,
}

impl Session {
    fn open(config: &Config) -> Result<Self, Closed> {
        let until = Instant::now() + PATIENCE;
        let mut socket = Socket::open(config.port, until)?;
        let hello = socket.wait(until)?;
        if hello["op"] != 0 {
            return Err(Closed::WRONG);
        }
        let mut answer = json!({ "rpcVersion": 1, "eventSubscriptions": EVENTS });
        let asked = &hello["d"]["authentication"];
        if let (Some(salt), Some(challenge)) = (asked["salt"].as_str(), asked["challenge"].as_str())
        {
            answer["authentication"] = prove(&config.password, salt, challenge).into();
        }
        socket.send(&json!({ "op": 1, "d": answer }))?;
        if socket.wait(until)?["op"] != 2 {
            return Err(Closed::WRONG);
        }
        let mut session = Self {
            socket,
            config: config.clone(),
            opened: Instant::now(),
            state: State::default(),
            open: 0,
            loading: false,
            over: BTreeSet::new(),
            next: None,
            file: None,
            samples: VecDeque::new(),
        };
        session.ask_all()?;
        Ok(session)
    }

    fn ask_all(&mut self) -> Result<(), Closed> {
        [RECORD, STREAM, REPLAY, SCENE]
            .into_iter()
            .try_for_each(|what| self.ask(what))
    }

    fn ask(&mut self, what: &str) -> Result<(), Closed> {
        self.open += 1;
        self.request(what)
    }

    fn request(&mut self, what: &str) -> Result<(), Closed> {
        // The answer has the name of the request too, so the number is not needed.
        let request = json!({ "requestType": what, "requestId": "" });
        self.socket.send(&json!({ "op": 6, "d": request }))
    }

    /// Once it is known.
    fn state(&self) -> Option<State> {
        (self.open == 0 && !self.loading).then(|| self.state.clone())
    }

    fn step(
        &mut self,
        readable: bool,
        command: Option<&str>,
        events: &mut Vec<Event>,
    ) -> Result<(), Closed> {
        if let Some(command) = command {
            self.request(command)?;
        }
        if readable {
            self.socket.read()?;
            while let Some(message) = self.socket.next()? {
                self.message(&message, events)?;
            }
        }
        if self.next.is_some_and(|next| next <= Instant::now()) {
            self.next = None;
            if std::mem::take(&mut self.loading) {
                self.ask_all()?;
            } else if self.state.stream.is_some() {
                self.ask(STREAM)?;
            }
        }
        Ok(())
    }

    fn message(&mut self, message: &Value, events: &mut Vec<Event>) -> Result<(), Closed> {
        let d = &message["d"];
        match message["op"].as_u64() {
            Some(5) => {
                let name = d["eventType"].as_str().unwrap_or("");
                self.event(name, &d["eventData"], events)
            }
            Some(7) => {
                self.answer(d);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn event(&mut self, name: &str, data: &Value, events: &mut Vec<Event>) -> Result<(), Closed> {
        let mut saved = |path: &str, kind| {
            // A recording can also go to an address.
            if path.starts_with('/') {
                let path = path.into();
                events.push(Event::Saved { path, kind });
            }
        };
        match name {
            "RecordStateChanged" => {
                if stopped(data) {
                    let file = self.file.take();
                    // Without one it never began.
                    if self.state.recording.take().is_some()
                        && let Some(path) = file.as_deref().or(data["outputPath"].as_str())
                    {
                        saved(path, Kind::Recording);
                    }
                }
                self.output(RECORD, data)
            }
            "RecordFileChanged" => {
                self.file = data["newOutputPath"].as_str().map(str::to_owned);
                Ok(())
            }
            "StreamStateChanged" => {
                if stopped(data) {
                    self.state.stream = None;
                    self.samples.clear();
                }
                self.output(STREAM, data)
            }
            "ReplayBufferStateChanged" => {
                self.state.replay &= !stopped(data);
                self.output(REPLAY, data)
            }
            "ReplayBufferSaved" => {
                saved(data["savedReplayPath"].as_str().unwrap_or(""), Kind::Replay);
                Ok(())
            }
            "CurrentProgramSceneChanged" | "SceneNameChanged" => self.ask(SCENE),
            _ => Ok(()),
        }
    }

    /// Asks for more if it has just started or changed.
    fn output(&mut self, what: &'static str, data: &Value) -> Result<(), Closed> {
        if stopped(data) {
            self.over.insert(what);
            return Ok(());
        }
        let state = data["outputState"].as_str().unwrap_or("");
        // Nothing has happened yet.
        if state.ends_with("_STARTING") || state.ends_with("_STOPPING") {
            return Ok(());
        }
        self.over.remove(what);
        self.ask(what)
    }

    fn answer(&mut self, answer: &Value) {
        const TOO_EARLY: u64 = 207;
        let what = answer["requestType"].as_str().unwrap_or("");
        if ![RECORD, STREAM, REPLAY, SCENE].contains(&what) {
            return;
        }
        self.open = self.open.saturating_sub(1);
        if answer["requestStatus"]["code"] == TOO_EARLY {
            self.loading = true;
            self.next = Some(Instant::now() + LOADING);
            return;
        }
        // It is empty if it failed, as for a replay that is not set up.
        let data = &answer["responseData"];
        let active = data["outputActive"] == true && !self.over.contains(what);
        let now = Instant::now();
        let time = Duration::from_millis(data["outputDuration"].as_u64().unwrap_or(0));
        let begun = |time| now.checked_sub(time).unwrap_or(now);
        match what {
            RECORD => {
                let paused = data["outputPaused"] == true;
                let old = self
                    .state
                    .recording
                    .filter(|old| old.time().abs_diff(time) < BEHIND);
                self.state.recording = active.then(|| match old {
                    Some(old) if matches!(old, Recording::Paused { .. }) == paused => old,
                    old => {
                        let time = old.map_or(time, |old| old.time());
                        match paused {
                            true => Recording::Paused { time },
                            false => Recording::Running { since: begun(time) },
                        }
                    }
                });
            }
            STREAM => self.stream(active.then_some(data), now, begun(time)),
            REPLAY => self.state.replay = active,
            _ => {
                let scene = data["sceneName"].as_str();
                // Its name in the first versions.
                let scene = scene.or(data["currentProgramSceneName"].as_str());
                self.state.scene = scene.unwrap_or("").to_owned();
            }
        }
    }

    fn stream(&mut self, data: Option<&Value>, now: Instant, since: Instant) {
        let Some(data) = data else {
            self.state.stream = None;
            self.samples.clear();
            return;
        };
        if !self.loading {
            self.next = Some(now + TICK);
        }
        let number = |name: &str| data[name].as_u64().unwrap_or(0);
        let sample = Sample {
            at: now,
            bytes: number("outputBytes"),
            dropped: number("outputSkippedFrames"),
            frames: number("outputTotalFrames"),
        };
        let reconnecting = data["outputReconnecting"] == true;
        // OBS counts from zero again with each connection.
        let again = |s: &Sample| s.bytes > sample.bytes || s.frames > sample.frames;
        if reconnecting || self.samples.back().is_some_and(again) {
            self.samples.clear();
        }
        if !reconnecting {
            self.samples.push_back(sample);
        }
        // One of them is older than the window, so that it is whole.
        while self.samples.get(1).is_some_and(|s| now - s.at >= WINDOW) {
            self.samples.pop_front();
        }
        let first = self.samples.front().copied().unwrap_or(sample);
        let seconds = (now - first.at).as_secs_f64();
        let bits = (sample.bytes - first.bytes) as f64 * 8.;
        let dropped = sample.dropped.saturating_sub(first.dropped) as f64;
        let frames = (sample.frames - first.frames).max(1) as f64;
        let congestion = data["outputCongestion"].as_f64().unwrap_or(0.);
        self.state.stream = Some(Stream {
            // For the same reason its time is of use only once.
            since: self.state.stream.map_or(since, |s| s.since),
            reconnecting,
            congestion: (congestion.clamp(0., 1.) * 10.).round() as u8 * 10,
            dropped: (dropped / frames * 100.).round().min(100.) as u8,
            kbits: (seconds >= 1.).then(|| (bits / seconds / 1e5).round() as u32 * 100),
        });
    }
}

fn stopped(data: &Value) -> bool {
    data["outputState"] == "OBS_WEBSOCKET_OUTPUT_STOPPED"
}

/// That the password is known, without the password.
fn prove(password: &str, salt: &str, challenge: &str) -> String {
    let secret = base64(&sha256(format!("{password}{salt}").as_bytes()));
    base64(&sha256(format!("{secret}{challenge}").as_bytes()))
}

const TEXT: u8 = 1;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

/// The part of WebSocket (RFC 6455) that a client of OBS needs.
struct Socket {
    stream: TcpStream,
    /// What has come and is not a whole frame yet.
    bytes: Vec<u8>,
    /// The frames of a message before its last one.
    parts: Option<Vec<u8>>,
}

impl Socket {
    fn open(port: u16, until: Instant) -> Result<Self, Closed> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = TcpStream::connect_timeout(&address, PATIENCE).map_err(|_| Closed::ABSENT)?;
        let _ = stream.set_nodelay(true);
        let limit = stream.set_write_timeout(Some(PATIENCE));
        limit.map_err(|_| Closed::LOST)?;
        let mut socket = Self {
            stream,
            bytes: Vec::new(),
            parts: None,
        };
        let key = [random(), random()].map(u64::to_ne_bytes).concat();
        let request = format!(
            "GET / HTTP/1.1\r\nHost: {address}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: obswebsocket.json\r\n\r\n",
            base64(&key)
        );
        socket.write(request.as_bytes())?;
        let end = loop {
            if let Some(at) = socket.bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
            if socket.bytes.len() > MAX_HEAD {
                return Err(Closed::WRONG);
            }
            socket.read_until(until)?;
        };
        // Whether the server has understood the key is of no use here: the hello of OBS follows.
        let upgraded = socket.bytes.starts_with(b"HTTP/1.1 101 ");
        socket.bytes.drain(..end);
        upgraded.then_some(socket).ok_or(Closed::WRONG)
    }

    fn wait(&mut self, until: Instant) -> Result<Value, Closed> {
        loop {
            if let Some(message) = self.next()? {
                return Ok(message);
            }
            self.read_until(until)?;
        }
    }

    fn read_until(&mut self, until: Instant) -> Result<(), Closed> {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || self.stream.set_read_timeout(Some(left)).is_err() {
            return Err(Closed::LOST);
        }
        self.read()
    }

    /// Once. It does not wait if there is something.
    fn read(&mut self) -> Result<(), Closed> {
        let mut buffer = [0; 16 << 10];
        match self.stream.read(&mut buffer) {
            Ok(0) => Err(Closed::LOST),
            Ok(n) => {
                self.bytes.extend_from_slice(&buffer[..n]);
                Ok(())
            }
            Err(e) => match e.kind() {
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => Ok(()),
                _ => Err(Closed::LOST),
            },
        }
    }

    /// The next message that is complete. Answers what belongs to WebSocket itself.
    fn next(&mut self) -> Result<Option<Value>, Closed> {
        while let Some((last, kind, content)) = self.frame()? {
            match kind {
                PING => self.write_frame(PONG, &content)?,
                PONG => {}
                CLOSE => {
                    // OBS waits for the answer before it stops its server.
                    let _ = self.write_frame(CLOSE, &content);
                    let code = content.first_chunk().map(|c| u16::from_be_bytes(*c));
                    return Err(code.map_or(Closed::LOST, Closed));
                }
                // The first frame has the kind, and the others 0.
                TEXT | 0 if (kind == 0) == self.parts.is_some() => {
                    let mut all = self.parts.take().unwrap_or_default();
                    if all.len() + content.len() > MAX_MESSAGE {
                        return Err(Closed::TOO_BIG);
                    }
                    all.extend(content);
                    if last {
                        let message = serde_json::from_slice(&all);
                        return message.map(Some).map_err(|_| Closed::WRONG);
                    }
                    self.parts = Some(all);
                }
                _ => return Err(Closed::WRONG),
            }
        }
        Ok(None)
    }

    /// Whether it is the last of its message, its kind, and what is in it.
    fn frame(&mut self) -> Result<Option<(bool, u8, Vec<u8>)>, Closed> {
        let Some(&[first, second]) = self.bytes.first_chunk() else {
            return Ok(None);
        };
        let (last, kind) = (first & 0x80 != 0, first & 0x0f);
        // No extension was asked for, and a server does not mask.
        if first & 0x70 != 0 || second & 0x80 != 0 {
            return Err(Closed::WRONG);
        }
        if kind >= CLOSE && (!last || second > 125) {
            return Err(Closed::WRONG);
        }
        let rest = &self.bytes[2..];
        let (head, length) = match second {
            126 => (2, rest.first_chunk().map(|b| u16::from_be_bytes(*b).into())),
            127 => (8, rest.first_chunk().map(|b| u64::from_be_bytes(*b))),
            length => (0, Some(length.into())),
        };
        let Some(length) = length else {
            return Ok(None);
        };
        if length > MAX_MESSAGE as u64 {
            return Err(Closed::TOO_BIG);
        }
        let (start, end) = (2 + head, 2 + head + length as usize);
        if self.bytes.len() < end {
            return Ok(None);
        }
        let content = self.bytes[start..end].to_vec();
        self.bytes.drain(..end);
        Ok(Some((last, kind, content)))
    }

    fn send(&mut self, message: &Value) -> Result<(), Closed> {
        self.write_frame(TEXT, message.to_string().as_bytes())
    }

    fn write_frame(&mut self, kind: u8, content: &[u8]) -> Result<(), Closed> {
        let mut frame = vec![0x80 | kind];
        match content.len() {
            length @ 0..126 => frame.push(0x80 | length as u8),
            length @ 126..=0xffff => {
                frame.push(0x80 | 126);
                frame.extend((length as u16).to_be_bytes());
            }
            length => {
                frame.push(0x80 | 127);
                frame.extend((length as u64).to_be_bytes());
            }
        }
        let mask = (random() as u32).to_ne_bytes();
        frame.extend(mask);
        frame.extend(content.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
        self.write(&frame)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), Closed> {
        self.stream.write_all(bytes).map_err(|_| Closed::LOST)
    }
}

/// Good enough for a mask, which protects old proxies and no secret.
fn random() -> u64 {
    RandomState::new().build_hasher().finish()
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let all = (0..3).fold(0, |all, i| {
            all << 8 | u32::from(*three.get(i).unwrap_or(&0))
        });
        for i in 0..4 {
            let letter = LETTERS[(all >> (18 - 6 * i) & 63) as usize];
            text.push(if i > three.len() { '=' } else { letter.into() });
        }
    }
    text
}

/// FIPS 180-4.
fn sha256(bytes: &[u8]) -> [u8; 32] {
    #[rustfmt::skip]
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut hash: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut all = bytes.to_vec();
    all.push(0x80);
    all.resize((all.len() + 8).next_multiple_of(64) - 8, 0);
    all.extend((bytes.len() as u64 * 8).to_be_bytes());
    for block in all.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (w, b) in w.iter_mut().zip(block.as_chunks().0) {
            *w = u32::from_be_bytes(*b);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let a = a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3;
            let b = b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10;
            w[i] = [w[i - 16], a, w[i - 7], b]
                .into_iter()
                .fold(0, u32::wrapping_add);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = hash;
        for (k, w) in K.iter().zip(w) {
            let s = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let one = [h, s, e & f ^ !e & g, *k, w]
                .into_iter()
                .fold(0, u32::wrapping_add);
            let s = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let two = s.wrapping_add(a & b ^ a & c ^ b & c);
            (h, g, f, e) = (g, f, e, d.wrapping_add(one));
            (d, c, b, a) = (c, b, a, one.wrapping_add(two));
        }
        for (sum, new) in hash.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *sum = sum.wrapping_add(new);
        }
    }
    let mut out = [0; 32];
    for (out, word) in out.as_chunks_mut().0.iter_mut().zip(hash) {
        *out = word.to_be_bytes();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::TcpListener,
        sync::mpsc::{Receiver, channel},
    };

    const LONG: Duration = Duration::from_secs(10);

    /// A folder of OBS that is removed at the end.
    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            let place = std::env::temp_dir().join(format!("linux-island-obs-{name}-{id}"));
            let _ = fs::remove_dir_all(&place);
            fs::create_dir_all(&place).unwrap();
            Self(place)
        }
        fn config(&self, enabled: bool, port: u16, password: &str) {
            let folder = self.0.join("obs-studio/plugin_config/obs-websocket");
            fs::create_dir_all(&folder).unwrap();
            let config = json!({
                "server_enabled": enabled, "server_port": port, "server_password": password,
            });
            fs::write(folder.join("config.json"), config.to_string()).unwrap();
        }
        fn log(&self) {
            let folder = self.0.join("obs-studio/logs");
            fs::create_dir_all(&folder).unwrap();
            let file = File::options()
                .append(true)
                .create(true)
                .open(folder.join("1.txt"));
            file.unwrap().write_all(b"a line\n").unwrap();
        }
        /// With an OBS that runs until the writer is dropped.
        fn start(&self) -> (Handle, Receiver<Event>, PipeWriter) {
            let (obs, end) = pipe().unwrap();
            let (send, events) = channel();
            let find = move || obs.try_clone().ok().map(OwnedFd::from);
            let places = vec![self.0.join("obs-studio")];
            let handle = start_at(places, find, move |e| send.send(e).is_ok()).unwrap();
            (handle, events, end)
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn listen() -> (TcpListener, u16) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    fn frame(first: u8, content: &[u8]) -> Vec<u8> {
        let mut frame = vec![first];
        match content.len() {
            length @ 0..126 => frame.push(length as u8),
            length => {
                frame.push(126);
                frame.extend((length as u16).to_be_bytes());
            }
        }
        frame.extend(content);
        frame
    }

    /// The side of OBS.
    struct Server(TcpStream);

    impl Server {
        /// Up to the handshake of WebSocket.
        fn accept(listener: &TcpListener) -> Self {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(LONG)).unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n")
                .unwrap();
            Self(stream)
        }
        /// Lets in whoever knows "secret".
        fn identified(listener: &TcpListener) -> Option<Self> {
            let mut server = Self::accept(listener);
            let auth = json!({ "salt": "salt", "challenge": "challenge" });
            server.send(json!({ "op": 0, "d": { "rpcVersion": 1, "authentication": auth } }));
            let identify = server.read_json();
            assert_eq!(identify["d"]["eventSubscriptions"], 68);
            if identify["d"]["authentication"] != prove("secret", "salt", "challenge") {
                server.close(4009);
                return None;
            }
            server.send(json!({ "op": 2, "d": { "negotiatedRpcVersion": 1 } }));
            Some(server)
        }
        fn read(&mut self) -> (u8, Vec<u8>) {
            let mut head = [0; 2];
            self.0.read_exact(&mut head).unwrap();
            assert!(head[1] & 0x80 != 0, "not masked");
            let mut length = (head[1] & 0x7f) as usize;
            if length == 126 {
                let mut more = [0; 2];
                self.0.read_exact(&mut more).unwrap();
                length = u16::from_be_bytes(more).into();
            }
            let mut mask = [0; 4];
            self.0.read_exact(&mut mask).unwrap();
            let mut content = vec![0; length];
            self.0.read_exact(&mut content).unwrap();
            for (byte, mask) in content.iter_mut().zip(mask.iter().cycle()) {
                *byte ^= mask;
            }
            (head[0], content)
        }
        fn read_json(&mut self) -> Value {
            let (first, content) = self.read();
            assert_eq!(first, 0x81);
            serde_json::from_slice(&content).unwrap()
        }
        fn send(&mut self, message: Value) {
            let message = frame(0x81, message.to_string().as_bytes());
            self.0.write_all(&message).unwrap();
        }
        fn close(&mut self, code: u16) {
            self.0.write_all(&frame(0x88, &code.to_be_bytes())).unwrap();
            assert_eq!(self.read(), (0x88, code.to_be_bytes().to_vec()));
        }
        fn event(&mut self, name: &str, data: Value) {
            self.send(json!({ "op": 5, "d": { "eventType": name, "eventData": data } }));
        }
        fn output(&mut self, name: &str, state: &str, path: Option<&str>) {
            let state = format!("OBS_WEBSOCKET_OUTPUT_{state}");
            self.event(name, json!({ "outputState": state, "outputPath": path }));
        }
        /// Checks the question.
        fn answer(&mut self, what: &str, data: Value) {
            assert_eq!(self.read_json()["d"]["requestType"], what);
            let status = json!({ "result": true, "code": 100 });
            self.send(json!({ "op": 7, "d": {
                "requestType": what, "requestStatus": status, "responseData": data,
            } }));
        }
        fn answer_all(&mut self, record: Value) {
            self.answer(RECORD, record);
            self.answer(STREAM, json!({ "outputActive": false }));
            self.answer(REPLAY, json!({ "outputActive": false }));
            self.answer(SCENE, json!({ "sceneName": "Desk" }));
        }
    }

    fn recorded(ms: u64, paused: bool) -> Value {
        json!({ "outputActive": true, "outputPaused": paused, "outputDuration": ms })
    }

    fn off() -> Value {
        json!({ "outputActive": false })
    }

    #[track_caller]
    fn state(events: &Receiver<Event>) -> State {
        match events.recv_timeout(LONG) {
            Ok(Event::State(Some(state))) => state,
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn silent(events: &Receiver<Event>) {
        let event = events.recv_timeout(Duration::from_millis(300));
        assert!(event.is_err(), "{event:?}");
    }

    fn near(time: Duration, ms: u64) -> bool {
        time.abs_diff(Duration::from_millis(ms)) < Duration::from_millis(900)
    }

    #[test]
    fn hashes() {
        let hex = |text: &str| -> String {
            let hash = sha256(text.as_bytes());
            hash.iter().map(|b| format!("{b:02x}")).collect()
        };
        // FIPS 180-4, and one where the length needs a block of its own.
        assert_eq!(
            hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // RFC 4648.
        for (bytes, text) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(bytes.as_bytes()), text);
        }
    }

    #[test]
    fn records() {
        let place = Place::new("records");
        let (listener, port) = listen();
        place.config(true, port, "secret");
        place.log();
        let (handle, events, _obs) = place.start();
        let mut obs = Server::identified(&listener).unwrap();
        obs.answer_all(off());
        let first = state(&events);
        assert_eq!((first.recording, first.scene.as_str()), (None, "Desk"));

        obs.output("RecordStateChanged", "STARTING", None);
        obs.output("RecordStateChanged", "STARTED", Some("/v/1.mkv"));
        obs.answer(RECORD, recorded(60_000, false));
        assert!(near(state(&events).recording.unwrap().time(), 60_000));

        handle.send(Command::Pause);
        obs.answer("PauseRecord", Value::Null);
        obs.output("RecordStateChanged", "PAUSED", None);
        // The encoder is behind, and the time does not jump back.
        obs.answer(RECORD, recorded(59_000, true));
        let paused = state(&events).recording.unwrap();
        assert!(matches!(paused, Recording::Paused { .. }) && near(paused.time(), 60_000));

        handle.send(Command::Resume);
        obs.answer("ResumeRecord", Value::Null);
        obs.output("RecordStateChanged", "RESUMED", None);
        obs.answer(RECORD, recorded(59_000, false));
        let running = state(&events).recording.unwrap();
        assert!(matches!(running, Recording::Running { .. }) && near(running.time(), 60_000));

        obs.event("RecordFileChanged", json!({ "newOutputPath": "/v/2.mkv" }));
        handle.send(Command::StopRecording);
        obs.answer("StopRecord", Value::Null);
        obs.output("RecordStateChanged", "STOPPING", None);
        obs.output("RecordStateChanged", "STOPPED", Some("/v/1.mkv"));
        let saved = Event::Saved {
            path: "/v/2.mkv".into(),
            kind: Kind::Recording,
        };
        assert_eq!(events.recv_timeout(LONG), Ok(saved));
        assert_eq!(state(&events).recording, None);

        // Without a start nothing was recorded.
        obs.output("RecordStateChanged", "STOPPED", Some("/v/3.mkv"));
        silent(&events);
    }

    #[test]
    fn answer_after_the_end() {
        let place = Place::new("late");
        let (listener, port) = listen();
        place.config(true, port, "secret");
        place.log();
        let (_handle, events, _obs) = place.start();
        let mut obs = Server::identified(&listener).unwrap();
        obs.answer_all(recorded(1000, false));
        state(&events);
        obs.output("RecordStateChanged", "PAUSED", None);
        obs.output("RecordStateChanged", "STOPPED", Some("rtmp://somewhere"));
        // OBS still calls it active.
        obs.answer(RECORD, recorded(1000, false));
        assert_eq!(state(&events).recording, None);
        silent(&events);
    }

    #[test]
    fn saves_replays() {
        let place = Place::new("replay");
        let (listener, port) = listen();
        place.config(true, port, "secret");
        place.log();
        let (handle, events, _obs) = place.start();
        let mut obs = Server::identified(&listener).unwrap();
        obs.answer_all(off());
        state(&events);
        obs.output("ReplayBufferStateChanged", "STARTED", None);
        obs.answer(REPLAY, json!({ "outputActive": true }));
        assert!(state(&events).replay);
        handle.send(Command::SaveReplay);
        obs.answer("SaveReplayBuffer", Value::Null);
        obs.event(
            "ReplayBufferSaved",
            json!({ "savedReplayPath": "/v/r.mkv" }),
        );
        let saved = Event::Saved {
            path: "/v/r.mkv".into(),
            kind: Kind::Replay,
        };
        assert_eq!(events.recv_timeout(LONG), Ok(saved));
        obs.output("ReplayBufferStateChanged", "STOPPED", None);
        assert!(!state(&events).replay);
    }

    #[test]
    fn streams() {
        let place = Place::new("streams");
        let (listener, port) = listen();
        place.config(true, port, "secret");
        place.log();
        let (_handle, events, _obs) = place.start();
        let mut obs = Server::identified(&listener).unwrap();
        obs.answer_all(off());
        state(&events);
        let numbers = |ms: u64, bytes: u64, dropped: u64, frames: u64, reconnecting: bool| {
            json!({
                "outputActive": true, "outputReconnecting": reconnecting, "outputDuration": ms,
                "outputCongestion": 0.52, "outputBytes": bytes, "outputSkippedFrames": dropped,
                "outputTotalFrames": frames,
            })
        };
        obs.output("StreamStateChanged", "STARTED", None);
        obs.answer(STREAM, numbers(60_000, 1_000_000, 0, 1800, false));
        let first = state(&events).stream.unwrap();
        assert!(near(first.since.elapsed(), 60_000));
        assert_eq!((first.congestion, first.kbits), (50, None));

        // It asks again by itself.
        obs.answer(STREAM, numbers(62_000, 2_000_000, 15, 1860, false));
        let second = state(&events).stream.unwrap();
        assert_eq!((second.since, second.dropped), (first.since, 25));
        assert!((3000..=4100).contains(&second.kbits.unwrap()), "{second:?}");

        obs.output("StreamStateChanged", "RECONNECTING", None);
        obs.answer(STREAM, numbers(0, 0, 0, 0, true));
        let lost = state(&events).stream.unwrap();
        assert!(lost.reconnecting && lost.since == first.since && lost.kbits.is_none());

        // OBS counts from zero, but the stream is still the same.
        obs.output("StreamStateChanged", "RECONNECTED", None);
        obs.answer(STREAM, numbers(100, 1000, 0, 3, false));
        let back = state(&events).stream.unwrap();
        assert!(!back.reconnecting && back.since == first.since && back.dropped == 0);

        obs.output("StreamStateChanged", "STOPPED", None);
        assert_eq!(state(&events).stream, None);
    }

    #[test]
    fn asks_again_while_obs_loads() {
        let place = Place::new("loads");
        let (listener, port) = listen();
        place.config(true, port, "secret");
        place.log();
        let (_handle, events, _obs) = place.start();
        let mut obs = Server::identified(&listener).unwrap();
        for _ in 0..4 {
            let what = obs.read_json()["d"]["requestType"].clone();
            let status = json!({ "result": false, "code": 207 });
            obs.send(json!({ "op": 7, "d": { "requestType": what, "requestStatus": status } }));
        }
        obs.answer_all(recorded(5000, true));
        let paused = Recording::Paused {
            time: Duration::from_secs(5),
        };
        assert_eq!(state(&events).recording, Some(paused));
    }

    #[test]
    fn wrong_password() {
        let place = Place::new("password");
        let (listener, port) = listen();
        place.config(true, port, "old");
        place.log();
        let (_handle, events, _obs) = place.start();
        assert!(Server::identified(&listener).is_none());
        let problem = Event::Problem(Problem::NeedsPassword);
        assert_eq!(events.recv_timeout(LONG), Ok(problem));

        // OBS writes that down, which is no reason to try the same again.
        place.log();
        silent(&events);
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
        listener.set_nonblocking(false).unwrap();

        place.config(true, port, "secret");
        place.log();
        let mut obs = Server::identified(&listener).unwrap();
        obs.answer_all(off());
        state(&events);
    }

    #[test]
    fn server_off_and_on() {
        let place = Place::new("off");
        let (listener, port) = listen();
        // OBS comes later than the island.
        let (_handle, events, _obs) = place.start();
        silent(&events);
        place.config(false, port, "secret");
        fs::create_dir_all(place.0.join("obs-studio/logs")).unwrap();
        silent(&events);
        place.log();
        let problem = Event::Problem(Problem::ServerOff);
        assert_eq!(events.recv_timeout(LONG), Ok(problem));
        place.log();
        silent(&events);

        place.config(true, port, "secret");
        place.log();
        let mut obs = Server::identified(&listener).unwrap();
        obs.answer_all(off());
        state(&events);

        place.config(false, port, "secret");
        obs.close(1001);
        assert_eq!(events.recv_timeout(LONG), Ok(Event::State(None)));
    }

    #[test]
    fn obs_is_killed_and_comes_back() {
        let place = Place::new("killed");
        let (listener, port) = listen();
        place.config(true, port, "secret");
        place.log();
        let (handle, events, _obs) = place.start();
        let mut obs = Server::identified(&listener).unwrap();
        obs.answer_all(recorded(1000, false));
        state(&events);
        // Less than that is no connection.
        thread::sleep(AT_ONCE);
        drop(obs);
        assert_eq!(events.recv_timeout(LONG), Ok(Event::State(None)));
        let mut obs = Server::identified(&listener).unwrap();
        obs.answer_all(off());
        state(&events);
        // Without the handle nobody listens any more.
        drop(handle);
        assert!(events.recv_timeout(LONG).is_err());
    }

    #[test]
    fn something_else_answers() {
        let place = Place::new("else");
        let (listener, port) = listen();
        place.config(true, port, "secret");
        place.log();
        let (_handle, events, _obs) = place.start();
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n").unwrap();
        let problem = Event::Problem(Problem::Failed);
        assert_eq!(events.recv_timeout(LONG), Ok(problem));
    }

    /// What a server sends after the handshake, and what the client makes of it.
    fn receive(bytes: Vec<u8>) -> (Result<Value, Closed>, Server) {
        let (listener, port) = listen();
        let server = thread::spawn(move || {
            let mut server = Server::accept(&listener);
            // In pieces.
            for piece in bytes.chunks(bytes.len().div_ceil(7)) {
                server.0.write_all(piece).unwrap();
                thread::sleep(Duration::from_millis(5));
            }
            server
        });
        let until = Instant::now() + LONG;
        let mut socket = Socket::open(port, until).unwrap();
        let result = socket.wait(until);
        (result, server.join().unwrap())
    }

    #[test]
    fn frames() {
        // A message in parts with a ping between them.
        let long = "x".repeat(300);
        let all = format!("[\"{long}\"]");
        let (one, two) = all.as_bytes().split_at(200);
        let bytes = [frame(0x01, one), frame(0x89, b"hi"), frame(0x80, two)].concat();
        let (result, mut server) = receive(bytes);
        assert_eq!(result, Ok(json!([long])));
        assert_eq!(server.read(), (0x8a, b"hi".to_vec()));

        let mut huge = vec![0x81, 127];
        huge.extend((MAX_MESSAGE as u64 + 1).to_be_bytes());
        assert_eq!(receive(huge).0, Err(Closed::TOO_BIG));
        for wrong in [
            frame(0x82, b"{}"),
            frame(0x80, b"{}"),
            frame(0xc1, b"{}"),
            frame(0x81, b"{"),
            vec![0x81, 0x82, 0, 0, 0, 0, b'{', b'}'],
        ] {
            assert_eq!(receive(wrong).0, Err(Closed::WRONG));
        }
        assert_eq!(receive(frame(0x88, b"")).0, Err(Closed::LOST));
    }
}
