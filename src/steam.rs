//! What Steam downloads right now.
//!
//! Steam tells nobody, but it writes files. None of them has everything:
//!
//! - logs/content_log.txt has each change of state at once, and the bytes when an update starts.
//! - steamapps/appmanifest_ID.acf has the name and the bytes, but only as of the last change of
//!   state. Its flags leave out "running" and "queued".
//! - steamapps/downloading/state_ID_DEPOT.patch gets a record for each finished chunk, always 64
//!   or more at once. This is what Steam itself reads to go on after a pause. The sizes of the
//!   chunks are in depotcache/DEPOT_MANIFEST.manifest.
//!
//! What a game needs, like a runtime of Steam, comes in the same update, and before the game. The log
//! and the records have bytes of their own for each, and the manifest of the game has the sum.
//!
//! So the log says what happens, and the records are added up for the exact bytes. All of it was
//! read from the client of December 2026 (1797911173) and compared with published logs. The size
//! of downloading/ID says nothing, as Steam reserves the space first.
//!
//! One thread sleeps until the log grows, and looks once a second only while an update runs.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs::{self, File},
    io::{PipeReader, PipeWriter, Read, Seek, SeekFrom, pipe},
    mem::MaybeUninit,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::inotify::{self, WatchFlags},
    io::Errno,
};

const TICK: Duration = Duration::from_secs(1);
/// One change is often ten lines, and they come together.
const TOGETHER: Duration = Duration::from_millis(50);
/// Enough for a session with many updates.
const MAX_LOG: u64 = 1 << 20;
const MAX_TEXT: u64 = 1 << 20;
/// One with 200,000 chunks, which is a game of 200 GB, has about 10 MB.
const MAX_MANIFEST: u64 = 128 << 20;
/// Of the header and of each record in a patch file.
const RECORD: usize = 24;
/// How far back the speed looks, in seconds.
const WINDOW: f64 = 20.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Compares the installed files and reserves space.
    Preparing,
    Downloading,
    /// Writes the new files, mostly from parts that are there already.
    Installing,
    Verifying,
    /// Moves the new files to their place.
    Finishing,
    /// By the user, or as a game runs, or after an error.
    Paused,
    /// Waits for its turn.
    Queued,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    pub id: u32,
    pub name: String,
    pub phase: Phase,
    /// Of `total`. It grows in steps of some MB. `None` if it is not known exactly.
    pub done: Option<u64>,
    /// Bytes to download, and bytes to write while and after the files are installed.
    pub total: u64,
    /// Bytes per second, only while downloading.
    pub speed: Option<f64>,
    pub left: Option<Duration>,
    pub picture: Option<PathBuf>,
}

impl Download {
    /// 0 to 1.
    pub fn progress(&self) -> Option<f64> {
        (self.total > 0).then_some(self.done? as f64 / self.total as f64)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `None` without a download, or without Steam.
    State(Option<Download>),
    /// Just now, and before the state that no longer has it.
    Done {
        id: u32,
        name: String,
        picture: Option<PathBuf>,
    },
}

/// Ends the thread when dropped.
pub struct Handle {
    _stop: PipeWriter,
}

/// Calls `changed` in a thread for each event, until it returns `false`. It waits for Steam if it
/// does not run or is not installed.
pub fn start(changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty());
    let home = PathBuf::from(home.context("HOME is not set")?);
    start_at(home, steam, changed)
}

fn start_at(
    home: PathBuf,
    find: impl Fn() -> Option<OwnedFd> + Send + 'static,
    changed: impl Fn(Event) -> bool + Send + 'static,
) -> Result<Handle> {
    let (stop, writer) = pipe()?;
    thread::Builder::new().name("steam".into()).spawn(move || {
        let service = Service {
            home,
            find: Box::new(find),
            changed: Box::new(changed),
            watch: None,
            steam: None,
            client: None,
            last: None,
            alive: true,
        };
        if let Err(e) = service.run(&stop) {
            eprintln!("no downloads of Steam: {e:#}");
        }
    })?;
    Ok(Handle { _stop: writer })
}

struct Service {
    home: PathBuf,
    /// The running Steam. It becomes readable when Steam ends.
    find: Box<dyn Fn() -> Option<OwnedFd> + Send>,
    changed: Box<dyn Fn(Event) -> bool + Send>,
    watch: Option<Watch>,
    steam: Option<OwnedFd>,
    client: Option<Client>,
    last: Option<Download>,
    alive: bool,
}

impl Service {
    fn run(mut self, stop: &PipeReader) -> Result<()> {
        loop {
            let tick = self.look()?;
            if !self.alive || !self.wait(stop, tick)? {
                return Ok(());
            }
        }
    }

    /// Whether to look again soon.
    fn look(&mut self) -> Result<bool> {
        let roots = roots(&self.home);
        let wanted = Watch::wanted(&self.home, &roots);
        if self.watch.as_ref().is_none_or(|w| w.paths != wanted) {
            self.watch = Some(Watch::new(wanted)?);
        }
        let logs = roots.into_iter().filter_map(|root| {
            let changed = fs::metadata(log(&root)).ok()?.modified().ok()?;
            Some((changed, root))
        });
        // With more than one Steam it is the one that wrote last.
        let root = logs.max().map(|(_, root)| root);
        if self.steam.is_none() && root.is_some() {
            self.steam = (self.find)();
        }
        let Some(root) = root.filter(|_| self.steam.is_some()) else {
            self.client = None;
            self.publish(None);
            return Ok(false);
        };
        if self.client.as_ref().is_none_or(|c| c.root != root) {
            self.client = Client::new(root);
        }
        let Some(client) = &mut self.client else {
            return Ok(false);
        };
        let news = client.read();
        let state = client.state();
        let tick = client.log.running.is_some() || (news && state.is_some());
        let done: Vec<_> = std::mem::take(&mut client.log.finished)
            .into_iter()
            .filter_map(|id| {
                let about = client.about(id)?;
                Some(Event::Done {
                    id,
                    name: about.name.clone(),
                    picture: about.picture.clone(),
                })
            })
            .collect();
        for event in done {
            self.alive = self.alive && (self.changed)(event);
        }
        self.publish(state);
        Ok(tick)
    }

    fn publish(&mut self, state: Option<Download>) {
        if self.alive && self.last != state {
            self.last.clone_from(&state);
            self.alive = (self.changed)(Event::State(state));
        }
    }

    /// `false` at the end.
    fn wait(&mut self, stop: &PipeReader, tick: bool) -> Result<bool> {
        let Some(watch) = &self.watch else {
            return Ok(false);
        };
        let mut waits = vec![
            PollFd::new(stop, PollFlags::IN),
            PollFd::new(&watch.events, PollFlags::IN),
        ];
        waits.extend(self.steam.iter().map(|s| PollFd::new(s, PollFlags::IN)));
        let timeout = tick.then(|| Timespec {
            tv_sec: TICK.as_secs() as _,
            tv_nsec: 0,
        });
        match poll(&mut waits, timeout.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
        let ready = |i: usize| waits.get(i).is_some_and(|w| !w.revents().is_empty());
        let (stopped, changed, ended) = (ready(0), ready(1), ready(2));
        drop(waits);
        if stopped {
            return Ok(false);
        }
        if changed {
            thread::sleep(TOGETHER);
            watch.clear();
        }
        if ended {
            self.steam = None;
            // Another start of Steam is another session.
            self.client = None;
        }
        Ok(true)
    }
}

/// The process of Steam that runs, also inside a sandbox.
fn steam() -> Option<OwnedFd> {
    let processes = fs::read_dir("/proc").ok()?.flatten();
    processes
        .filter_map(|p| p.file_name().to_str()?.parse::<libc::pid_t>().ok())
        .filter(|pid| {
            fs::read(format!("/proc/{pid}/comm")).is_ok_and(|name| name.trim_ascii() == b"steam")
        })
        .find_map(|pid| {
            // SAFETY: it takes two numbers, and gives a new descriptor that belongs to nobody yet.
            unsafe {
                let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0);
                (fd >= 0).then(|| OwnedFd::from_raw_fd(fd as _))
            }
        })
}

/// Where Steam can be. It sets the first one itself, to where it really is.
const PLACES: [&str; 4] = [
    ".steam/steam",
    ".local/share/Steam",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    "snap/steam/common/.local/share/Steam",
];

fn roots(home: &Path) -> BTreeSet<PathBuf> {
    let places = PLACES
        .iter()
        .filter_map(|p| home.join(p).canonicalize().ok());
    places.filter(|root| root.join("logs").is_dir()).collect()
}

fn log(root: &Path) -> PathBuf {
    root.join("logs/content_log.txt")
}

/// Wakes the thread when a log grows or Steam comes.
struct Watch {
    events: OwnedFd,
    /// With the number of the file, as Steam renames a log that is full and starts a new one.
    paths: BTreeMap<PathBuf, Option<u64>>,
}

impl Watch {
    fn wanted(home: &Path, roots: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, Option<u64>> {
        let mut paths = BTreeMap::new();
        for root in roots {
            paths.insert(root.join("logs"), None);
            if let Ok(file) = fs::metadata(log(root)) {
                paths.insert(log(root), Some(file.ino()));
            }
        }
        // Steam can move, and then it sets the link again.
        let link = home.join(".steam");
        if link.is_dir() {
            paths.insert(link, None);
        }
        // Only without Steam: the first part of each way that is there.
        for place in PLACES.iter().filter(|_| roots.is_empty()) {
            let logs = home.join(place).join("logs");
            paths.extend(
                logs.ancestors()
                    .find(|p| p.is_dir())
                    .map(|p| (p.into(), None)),
            );
        }
        paths
    }

    fn new(paths: BTreeMap<PathBuf, Option<u64>>) -> Result<Self> {
        let events = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        for (path, file) in &paths {
            let on = match file {
                Some(_) => WatchFlags::MODIFY,
                None => WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::ONLYDIR,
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

struct Client {
    root: PathBuf,
    tail: Tail,
    log: Log,
    about: Option<About>,
    live: Option<Live>,
}

/// What does not change during an update.
struct About {
    id: u32,
    name: String,
    picture: Option<PathBuf>,
    /// The library with the game.
    manifest: PathBuf,
}

impl Client {
    fn new(root: PathBuf) -> Option<Self> {
        let tail = Tail::open(&log(&root))?;
        let mut client = Self {
            root,
            tail,
            log: Log::default(),
            about: None,
            live: None,
        };
        let text = client.tail.read();
        // The session can have begun in the log before this one.
        if !text.contains(SESSION)
            && let Some(mut old) = Tail::open(&client.root.join("logs/content_log.previous.txt"))
        {
            client.log.read(&old.read());
        }
        client.log.read(&text);
        // That was before.
        client.log.finished.clear();
        Some(client)
    }

    /// Whether the log has something new.
    fn read(&mut self) -> bool {
        let text = self.tail.read();
        self.log.read(&text);
        !text.is_empty()
    }

    fn about(&mut self, id: u32) -> Option<&About> {
        if self.about.as_ref().is_none_or(|a| a.id != id) {
            self.about = libraries(&self.root).iter().find_map(|library| {
                let manifest = library.join(format!("steamapps/appmanifest_{id}.acf"));
                Some(About {
                    id,
                    name: App::read(&manifest)?.name,
                    picture: None,
                    manifest,
                })
            });
        }
        let about = self.about.as_mut()?;
        if about.picture.is_none() {
            about.picture = picture(&self.root, id);
        }
        Some(about)
    }

    fn state(&mut self) -> Option<Download> {
        let (id, phase) = self.log.current()?;
        let about = self.about(id)?;
        let (name, picture) = (about.name.clone(), about.picture.clone());
        let saved = App::read(&about.manifest).unwrap_or_default().bytes;
        let run = self.log.runs.get(&id);
        let parts = run.map_or_else(|| vec![(id, saved)], |r| r.parts(id));
        let start = Bytes::sum(parts.iter().map(|p| p.1));

        // Another update, or the same one again after a pause.
        let number = run.map_or(0, |r| r.number);
        if self
            .live
            .as_ref()
            .is_some_and(|l| (l.id, l.number) != (id, number))
        {
            self.live = None;
        }
        let live = self.live.get_or_insert_with(|| Live::new(id, number));
        let running = self.log.running.is_some();
        if running {
            live.read(&self.root, &parts);
        }
        // While it runs, only the records are up to date. They are all there if their totals are
        // that of Steam.
        let now = live.bytes(&parts);
        let now = match now {
            None if running && phase != Phase::Preparing => None,
            now => Some(now.unwrap_or(start)),
        };
        // After a pause Steam has written it down.
        let now = now.map(|now| match running || saved.totals() != now.totals() {
            true => now,
            false => now.max(saved),
        });

        let (loads, writes) = (start.download.1, start.stage.1);
        let loaded = loads == 0 || now.is_some_and(|n| n.download.0 >= loads);
        let phase = match phase {
            Phase::Downloading if loaded => Phase::Installing,
            phase => phase,
        };
        let (done, total) = match phase {
            Phase::Verifying | Phase::Finishing => (Some(writes), writes),
            Phase::Installing => (now.map(|n| n.stage.0), writes),
            _ if loaded => (now.map(|n| n.stage.0), writes),
            _ => (now.map(|n| n.download.0), loads),
        };
        let done = done.filter(|_| total > 0).map(|done| done.min(total));

        let mut speed = None;
        if phase == Phase::Downloading {
            if let Some(now) = now {
                live.speed.add(live.written, now.download.0);
            }
            // Steam's own number comes once a minute.
            speed = live.speed.get(seconds(SystemTime::now())).or(self.log.rate);
        }
        let left = done.zip(speed.filter(|&s| s >= 1.)).map(|(done, speed)| {
            Duration::from_secs(((total - done) as f64 / speed).ceil() as u64)
        });
        Some(Download {
            id,
            name,
            phase,
            done,
            total,
            speed,
            left,
            picture,
        })
    }
}

/// Each with what is done and the total.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Bytes {
    download: (u64, u64),
    stage: (u64, u64),
}

impl Bytes {
    fn totals(self) -> (u64, u64) {
        (self.download.1, self.stage.1)
    }

    fn sum(all: impl Iterator<Item = Self>) -> Self {
        let add = |a: (u64, u64), b: (u64, u64)| (a.0.saturating_add(b.0), a.1.saturating_add(b.1));
        all.fold(Self::default(), |a, b| Self {
            download: add(a.download, b.download),
            stage: add(a.stage, b.stage),
        })
    }

    fn max(self, other: Self) -> Self {
        let max = |a: (u64, u64), b: (u64, u64)| (a.0.max(b.0), a.1);
        Self {
            download: max(self.download, other.download),
            stage: max(self.stage, other.stage),
        }
    }
}

/// The end of a log, and what is added to it.
struct Tail {
    path: PathBuf,
    file: File,
    number: u64,
    /// A line that is not complete yet.
    rest: Vec<u8>,
}

impl Tail {
    fn open(path: &Path) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let about = file.metadata().ok()?;
        let start = about.len().saturating_sub(MAX_LOG);
        // Then the first line can be half of one, which means nothing to `Log`.
        file.seek(SeekFrom::Start(start)).ok()?;
        Some(Self {
            path: path.to_owned(),
            file,
            number: about.ino(),
            rest: Vec::new(),
        })
    }

    /// The new lines that are complete.
    fn read(&mut self) -> String {
        self.more();
        let now = fs::metadata(&self.path).ok();
        if now.is_some_and(|n| n.ino() != self.number) {
            // What came before it was renamed.
            self.more();
            if let Some(mut new) = Self::open(&self.path) {
                new.rest = std::mem::take(&mut self.rest);
                *self = new;
                self.more();
            }
        } else if let (Ok(at), Ok(file)) = (self.file.stream_position(), self.file.metadata())
            && file.len() < at
        {
            self.rest.clear();
            let _ = self.file.rewind();
            self.more();
        }
        if self.rest.len() as u64 > 4 * MAX_LOG {
            self.rest.clear();
        }
        let end = self.rest.iter().rposition(|&b| b == b'\n');
        let lines = self.rest.drain(..end.map_or(0, |e| e + 1));
        String::from_utf8_lossy(lines.as_slice()).into_owned()
    }

    fn more(&mut self) {
        // A limit, as it could be anything.
        let _ = (&mut self.file)
            .take(2 * MAX_LOG)
            .read_to_end(&mut self.rest);
    }
}

/// The first line of each start of Steam.
const SESSION: &str = "] Client version: ";

const REQUIRED: u32 = 1 << 1;
const QUEUED: u32 = 1 << 3;
const PAUSED: u32 = 1 << 9;
const STARTED: u32 = 1 << 10;

/// What the log says about this session of Steam.
#[derive(Default)]
struct Log {
    /// The flags of each app that matter here.
    apps: BTreeMap<u32, u32>,
    /// There is only one at a time.
    running: Option<(u32, Phase)>,
    /// What stopped last, and how.
    stopped: Option<(u32, Phase)>,
    /// The bytes at the last start of each update.
    runs: HashMap<u32, Run>,
    /// What the one that runs brings with it, until it starts itself.
    others: BTreeMap<u32, Bytes>,
    /// Bytes per second.
    rate: Option<f64>,
    finished: Vec<u32>,
}

struct Run {
    /// Counts the starts.
    number: u64,
    start: Bytes,
    /// Other apps that come in the same update.
    others: BTreeMap<u32, Bytes>,
}

impl Run {
    fn parts(&self, id: u32) -> Vec<(u32, Bytes)> {
        let others = self.others.iter().map(|(&id, &bytes)| (id, bytes));
        others.chain([(id, self.start)]).collect()
    }
}

impl Log {
    fn read(&mut self, text: &str) {
        for line in text.lines() {
            self.line(line);
        }
    }

    fn line(&mut self, line: &str) {
        if line.contains(SESSION) {
            *self = Self::default();
            return;
        }
        // "[2026-12-31 12:00:00] TEXT", and with a setting of Steam one more number in brackets.
        let mut text = line;
        while let Some((_, rest)) = text.strip_prefix('[').and_then(|t| t.split_once(']')) {
            text = rest;
        }
        let text = text.trim();
        if let Some(rate) = text.strip_prefix("Current download rate: ") {
            let rate = rate
                .strip_suffix(" Mbps")
                .and_then(|r| r.parse::<f64>().ok());
            self.rate = rate.filter(|r| *r > 0.).map(|r| r * 1e6 / 8.);
            return;
        }
        let Some((id, text)) = text.strip_prefix("AppID ").and_then(|t| t.split_once(' ')) else {
            return;
        };
        let Ok(id) = id.parse::<u32>() else { return };
        if let Some(names) = text.strip_prefix("state changed : ") {
            self.state(id, names);
        // Before 2025 without "App". Those of the workshop and the shaders have other names.
        } else if let Some(names) = text
            .strip_prefix("App update changed : ")
            .or_else(|| text.strip_prefix("update changed : "))
        {
            self.phase(id, names);
        } else if let Some(bytes) = text.strip_prefix("update started : ") {
            // That of the shaders says the same, but then no app runs.
            let (Some(start), Some((running, _))) = (Bytes::read(bytes), self.running) else {
                return;
            };
            let others = if id == running {
                std::mem::take(&mut self.others)
            } else {
                // It can go on without the other one later.
                self.others.insert(id, start);
                BTreeMap::new()
            };
            let run = Run {
                number: self.runs.get(&id).map_or(0, |r| r.number) + 1,
                start,
                others,
            };
            self.runs.insert(id, run);
        } else if let Some(why) = text.strip_prefix("update canceled : ") {
            let turn = ["Priority (", "Restart (", "Shader Priority ("];
            let phase = match turn.iter().any(|t| why.starts_with(t)) {
                true => Phase::Queued,
                false => Phase::Paused,
            };
            if self.running.is_some_and(|(running, _)| running == id) {
                self.stopped = Some((id, phase));
            }
        } else if text.starts_with("finished update, ")
            && self.running.is_some_and(|(running, _)| running == id)
            && self.runs.remove(&id).is_some_and(|r| r.start.stage.1 > 0)
        {
            self.finished.push(id);
        }
    }

    fn state(&mut self, id: u32, names: &str) {
        let names = names.split(" (").next().unwrap_or_default();
        let flags = names.split(',').map(|name| match name.trim() {
            "Update Required" => REQUIRED,
            "Update Queued" => QUEUED,
            "Update Paused" => PAUSED,
            "Update Started" => STARTED,
            _ => 0,
        });
        self.apps.insert(id, flags.fold(0, |all, flag| all | flag));
    }

    fn phase(&mut self, id: u32, names: &str) {
        let has = |name| names.split(',').any(|n| n.trim() == name);
        if !has("Running Update") {
            if self.running.is_some_and(|(running, _)| running == id) {
                self.running = None;
                self.rate = None;
            }
            return;
        }
        let phase = if has("Committing") {
            Phase::Finishing
        } else if has("Verifying Staged") {
            Phase::Verifying
        } else if has("Downloading") {
            Phase::Downloading
        } else if has("Staging") {
            Phase::Installing
        } else if let (Some((running, phase)), false) = (
            self.running,
            has("Reconfiguring") || has("Preallocating") || has("Verifying Installed"),
        ) && running == id
        {
            // Between two phases, for a moment.
            phase
        } else {
            Phase::Preparing
        };
        if self.running.is_none_or(|(running, _)| running != id) {
            self.others.clear();
        }
        self.running = Some((id, phase));
    }

    fn current(&self) -> Option<(u32, Phase)> {
        let has = |id, flags| self.apps.get(&id).is_some_and(|f| f & flags == flags);
        let first = |flags| self.apps.keys().copied().find(|&id| has(id, flags));
        self.running
            .or_else(|| {
                let (id, phase) = self.stopped.filter(|s| has(s.0, REQUIRED | STARTED))?;
                let paused = has(id, PAUSED);
                Some((id, if paused { Phase::Paused } else { phase }))
            })
            .or_else(|| Some((first(REQUIRED | QUEUED)?, Phase::Queued)))
    }
}

impl Bytes {
    /// "download 0/1, store 0/0, reuse 0/0, delta 0/0, stage 0/1"
    fn read(text: &str) -> Option<Self> {
        let pair = |name: &str| {
            let part = text.split(", ").find_map(|p| p.trim().strip_prefix(name))?;
            let (done, total) = part.split_whitespace().next()?.split_once('/')?;
            Some((done.parse().ok()?, total.parse().ok()?))
        };
        Some(Self {
            download: pair("download ")?,
            stage: pair("stage ")?,
        })
    }
}

/// The bytes of a running update, from the records of its chunks.
struct Live {
    id: u32,
    number: u64,
    /// Each with its app.
    depots: BTreeMap<PathBuf, (u32, Depot)>,
    /// The last record.
    written: f64,
    speed: Speed,
}

impl Live {
    fn new(id: u32, number: u64) -> Self {
        Self {
            id,
            number,
            depots: BTreeMap::new(),
            written: 0.,
            speed: Speed::default(),
        }
    }

    fn read(&mut self, root: &Path, parts: &[(u32, Bytes)]) {
        // Steam can put them into another library than the game.
        let libraries = libraries(root);
        for library in &libraries {
            let Ok(files) = library.join("steamapps/downloading").read_dir() else {
                continue;
            };
            for file in files.flatten() {
                let name = file.file_name();
                let numbers = name.to_str().and_then(|name| {
                    let all = name.strip_prefix("state_")?.strip_suffix(".patch")?;
                    let mut all = all.split('_').map(str::parse::<u32>);
                    Some((all.next()?.ok()?, all.next()?.ok()?))
                });
                let Some((app, depot)) = numbers.filter(|n| parts.iter().any(|p| p.0 == n.0))
                else {
                    continue;
                };
                let (_, entry) = self
                    .depots
                    .entry(file.path())
                    .or_insert_with(|| (app, Depot::default()));
                if let Some(written) = entry.read(&file.path(), depot, &libraries) {
                    self.written = self.written.max(written);
                }
            }
        }
    }

    /// `None` if something is missing.
    fn bytes(&self, parts: &[(u32, Bytes)]) -> Option<Bytes> {
        let mut all = Vec::new();
        for &(id, start) in parts {
            let (mut now, mut writes) = (start, 0_u64);
            (now.download.0, now.stage.0) = (0, 0);
            let mut depots = self.depots.values().filter(|d| d.0 == id).peekable();
            if depots.peek().is_none() && parts.len() > 1 {
                // Its turn has not come yet.
                all.push(start);
                continue;
            }
            for (_, depot) in depots {
                depot.chunks.as_ref()?;
                now.download.0 = now.download.0.saturating_add(depot.downloaded);
                now.stage.0 = now.stage.0.saturating_add(depot.staged);
                writes = writes.saturating_add(depot.total);
            }
            if writes != start.stage.1 {
                return None;
            }
            all.push(now.max(start));
        }
        (!self.depots.is_empty()).then(|| Bytes::sum(all.into_iter()))
    }
}

/// The records of one depot, which is a part of a game.
#[derive(Default)]
struct Depot {
    header: [u8; RECORD],
    /// Bytes to write.
    total: u64,
    /// What of the file was read.
    read: u64,
    /// `None` until the manifest is there.
    chunks: Option<Chunks>,
    /// The manifest cannot be read, and trying again would cost much.
    broken: bool,
    downloaded: u64,
    staged: u64,
}

impl Depot {
    /// Says when the file was written if there is something new.
    fn read(&mut self, path: &Path, depot: u32, libraries: &[PathBuf]) -> Option<f64> {
        let mut file = File::open(path).ok()?;
        let about = file.metadata().ok()?;
        let mut header = [0; RECORD];
        file.read_exact(&mut header).ok()?;
        let old = self.read;
        if header != self.header || about.len() < self.read {
            let number = |at: usize| Some(u64::from_le_bytes(header[at..at + 8].try_into().ok()?));
            if &header[..4] != b"MO42" {
                return None;
            }
            *self = Self {
                header,
                total: number(16)?,
                read: RECORD as u64,
                ..Self::default()
            };
            let name = format!("depotcache/{depot}_{}.manifest", number(8)?);
            let manifest = libraries
                .iter()
                .find_map(|l| bytes(&l.join(&name), MAX_MANIFEST));
            if let Some(manifest) = manifest {
                self.chunks = chunks(&manifest);
                self.broken = self.chunks.is_none();
            }
            if self.chunks.is_none() && !self.broken {
                // Not there yet.
                self.header = [0; RECORD];
            }
        }
        let sizes = self.chunks.as_ref()?;
        file.seek(SeekFrom::Start(self.read)).ok()?;
        let mut new = Vec::new();
        file.take(64 << 20).read_to_end(&mut new).ok()?;
        // The last one can be half written.
        let (records, _) = new.as_chunks::<RECORD>();
        for record in records {
            // The end of the file has one that is no chunk.
            let Some(&(original, packed)) = sizes.get(&record[..20]) else {
                continue;
            };
            // Where the chunk comes from, and in how many places it was written.
            let [source, writes @ ..] = [record[20], record[21], record[22], record[23]];
            let writes = u32::from_le_bytes([writes[0], writes[1], writes[2], 0]);
            self.staged = self
                .staged
                .saturating_add(u64::from(original) * u64::from(writes));
            if source == 4 {
                self.downloaded = self.downloaded.saturating_add(packed.into());
            }
        }
        self.read += (records.len() * RECORD) as u64;
        (self.read != old).then(|| about.modified().map_or(0., seconds))
    }
}

/// By their SHA-1: the size, and that of the download.
type Chunks = HashMap<[u8; 20], (u32, u32)>;

/// Reads the manifest of a depot: blocks with a mark and a size, the first one with the files. It
/// is a ContentManifestPayload of Steam's content_manifest.proto.
fn chunks(mut manifest: &[u8]) -> Option<Chunks> {
    let mut all = Chunks::new();
    loop {
        let (mark, rest) = manifest.split_first_chunk::<4>()?;
        match u32::from_le_bytes(*mark) {
            0x71F6_17D0 => {}
            0x32C4_15AB => return (!all.is_empty()).then_some(all),
            0x1F48_12BE | 0x1B81_B817 => {
                let (size, rest) = rest.split_first_chunk::<4>()?;
                manifest = rest.get(u32::from_le_bytes(*size) as usize..)?;
                continue;
            }
            _ => return None,
        }
        let (size, rest) = rest.split_first_chunk::<4>()?;
        let (mut files, rest) = rest.split_at_checked(u32::from_le_bytes(*size) as usize)?;
        manifest = rest;
        while let Some((number, file)) = field(&mut files)? {
            let (1, Field::Bytes(mut file)) = (number, file) else {
                continue;
            };
            while let Some((number, chunk)) = field(&mut file)? {
                let (6, Field::Bytes(mut chunk)) = (number, chunk) else {
                    continue;
                };
                let (mut sha, mut original, mut packed) = (None, 0, 0);
                while let Some((number, value)) = field(&mut chunk)? {
                    match (number, value) {
                        (1, Field::Bytes(b)) => sha = b.try_into().ok(),
                        (4, Field::Number(n)) => original = n.try_into().ok()?,
                        (5, Field::Number(n)) => packed = n.try_into().ok()?,
                        _ => {}
                    }
                }
                all.insert(sha?, (original, packed));
            }
        }
    }
}

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

/// The next field of a protobuf message. `Some(None)` at its end, and `None` if it is broken.
fn field<'a>(message: &mut &'a [u8]) -> Option<Option<(u64, Field<'a>)>> {
    fn number(message: &mut &[u8]) -> Option<u64> {
        let mut all = 0;
        for shift in (0..64).step_by(7) {
            let byte = *message.split_off_first()?;
            all |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(all);
            }
        }
        None
    }
    if message.is_empty() {
        return Some(None);
    }
    let key = number(message)?;
    let value = match key & 7 {
        0 => Field::Number(number(message)?),
        1 => Field::Bytes(message.split_off(..8)?),
        2 => {
            let size = usize::try_from(number(message)?).ok()?;
            Field::Bytes(message.split_off(..size)?)
        }
        5 => Field::Bytes(message.split_off(..4)?),
        _ => return None,
    };
    Some(Some((key >> 3, value)))
}

/// From when records were written and how many bytes were done then.
#[derive(Default)]
struct Speed(VecDeque<(f64, u64)>);

impl Speed {
    fn add(&mut self, time: f64, bytes: u64) {
        if time > 0. && self.0.back().is_none_or(|&(t, b)| time > t && bytes > b) {
            self.0.push_back((time, bytes));
        }
        // Slow ones have minutes in between.
        while self.0.len() > 2 && self.0[1].0 < time - WINDOW {
            self.0.pop_front();
        }
    }

    fn get(&self, now: f64) -> Option<f64> {
        let (&(from, old), &(to, new)) = (self.0.front()?, self.0.back()?);
        let steps = self.0.len() - 1;
        if steps == 0 {
            return None;
        }
        // Nothing for much longer than usual: it has become slower.
        let late = now - to - 2. * (to - from) / steps as f64;
        Some((new - old) as f64 / (to - from + late.max(0.)))
    }
}

fn seconds(time: SystemTime) -> f64 {
    let since = time.duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0., |s| s.as_secs_f64())
}

/// What is in an appmanifest.
#[derive(Debug, Default, PartialEq)]
struct App {
    name: String,
    bytes: Bytes,
}

impl App {
    fn read(path: &Path) -> Option<Self> {
        let all = vdf(&text(path)?)?;
        // Each DLC has bytes of its own, one level deeper.
        let get = |key: &str| {
            let found = all.iter().find(|(path, _)| path == &["appstate", key]);
            found.map(|(_, value)| value.as_str())
        };
        let number = |key| get(key).and_then(|v| v.parse().ok()).unwrap_or(0);
        Some(Self {
            name: get("name")?.to_owned(),
            bytes: Bytes {
                download: (number("bytesdownloaded"), number("bytestodownload")),
                stage: (number("bytesstaged"), number("bytestostage")),
            },
        })
    }
}

/// Where the games are. The first one is Steam itself.
fn libraries(root: &Path) -> Vec<PathBuf> {
    let mut all = vec![root.to_owned()];
    let list = text(&root.join("steamapps/libraryfolders.vdf")).and_then(|t| vdf(&t));
    for (key, value) in list.unwrap_or_default() {
        if let [_, _, name] = key.as_slice()
            && name == "path"
            && let Ok(path) = PathBuf::from(value).canonicalize()
            && !all.contains(&path)
        {
            all.push(path);
        }
    }
    all
}

/// The values of a file in Steam's own format, each with its keys from the outside in and in
/// small letters. `None` if the file is not complete.
fn vdf(text: &str) -> Option<Vec<(Vec<String>, String)>> {
    let mut all = Vec::new();
    let (mut path, mut key) = (Vec::new(), None::<String>);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut word = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => word.push(match chars.next()? {
                            'n' => '\n',
                            't' => '\t',
                            c => c,
                        }),
                        c => word.push(c),
                    }
                }
                match key.take() {
                    None => key = Some(word.to_lowercase()),
                    Some(key) => {
                        let mut keys = path.clone();
                        keys.push(key);
                        all.push((keys, word));
                    }
                }
            }
            '{' => path.push(key.take()?),
            '}' => drop(path.pop()?),
            c if c.is_whitespace() => {}
            _ => return None,
        }
    }
    (path.is_empty() && key.is_none() && !all.is_empty()).then_some(all)
}

/// A picture of the game that Steam has for its library: the upright one, or else the wide one.
fn picture(root: &Path, id: u32) -> Option<PathBuf> {
    let folder = root.join(format!("appcache/librarycache/{id}"));
    let list = |folder: &Path| {
        let files = folder.read_dir().into_iter().flatten().flatten();
        files.map(|f| f.path()).collect::<Vec<_>>()
    };
    // Some are in a folder that has their hash for a name.
    let mut files = list(&folder);
    files.extend(files.clone().iter().flat_map(|f| list(f)));
    files.sort();
    [
        "library_600x900.jpg",
        "library_capsule.jpg",
        "library_header.jpg",
        "header.jpg",
    ]
    .iter()
    .find_map(|name| files.iter().find(|f| f.ends_with(name)).cloned())
}

fn bytes(path: &Path, most: u64) -> Option<Vec<u8>> {
    let mut all = Vec::new();
    let file = File::open(path).ok()?;
    file.take(most).read_to_end(&mut all).ok()?;
    Some(all)
}

fn text(path: &Path) -> Option<String> {
    String::from_utf8(bytes(path, MAX_TEXT)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        os::unix::fs::symlink,
        sync::{
            Arc, Mutex,
            mpsc::{Receiver, channel},
        },
    };

    /// A home with Steam in it, which is removed at the end.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            let home = std::env::temp_dir().join(format!("linux-island-steam-{name}-{id}"));
            let _ = fs::remove_dir_all(&home);
            fs::create_dir_all(&home).unwrap();
            Self(home.canonicalize().unwrap())
        }
        fn root(&self) -> PathBuf {
            self.0.join(".local/share/Steam")
        }
        fn write(&self, path: &str, content: impl AsRef<[u8]>) {
            let path = self.root().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fn add(&self, path: &str, content: impl AsRef<[u8]>) {
            let path = self.root().join(path);
            let file = File::options().append(true).create(true).open(path);
            file.unwrap().write_all(content.as_ref()).unwrap();
        }
        /// As Steam writes them, with its line ends.
        fn log(&self, lines: &[&str]) {
            let all = lines
                .iter()
                .map(|l| format!("[2026-12-31 12:00:00] {l}\r\n"));
            self.add("logs/content_log.txt", all.collect::<String>());
        }
        fn app(&self, bytes: [u64; 4]) {
            let [to_load, loaded, to_write, written] = bytes;
            let text = format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\t\"620\"\n\t\"name\"\t\t\"Portal \\\"2\\\"\"\n\
                 \t\"StateFlags\"\t\t\"1026\"\n\t\"DlcDownloads\"\n\t{{\n\t\t\"7\"\n\t\t{{\n\
                 \t\t\t\"BytesDownloaded\"\t\t\"9\"\n\t\t}}\n\t}}\n\
                 \t\"BytesToDownload\"\t\t\"{to_load}\"\n\t\"BytesDownloaded\"\t\t\"{loaded}\"\n\
                 \t\"BytesToStage\"\t\t\"{to_write}\"\n\t\"BytesStaged\"\t\t\"{written}\"\n}}\n"
            );
            self.write("steamapps/appmanifest_620.acf", text);
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn block(field: u8, content: &[u8]) -> Vec<u8> {
        let size = u8::try_from(content.len()).unwrap();
        // A size with two bytes, which is allowed for small ones too.
        [&[field << 3 | 2, size | 0x80, size >> 7][..], content].concat()
    }

    /// The manifest of a depot with one file for each chunk. All have 1 MiB, or 1000 packed.
    fn manifest(chunks: &[u8]) -> Vec<u8> {
        let files = chunks.iter().flat_map(|&c| {
            let chunk = [
                &block(1, &[c; 20])[..],
                &[0x20, 0x80, 0x80, 0x40, 0x28, 0xe8, 0x07],
            ];
            block(1, &[block(1, b"name"), block(6, &chunk.concat())].concat())
        });
        let files: Vec<u8> = files.collect();
        let mut all = 0x71F6_17D0_u32.to_le_bytes().to_vec();
        all.extend((files.len() as u32).to_le_bytes());
        all.extend(files);
        all.extend([0x1F48_12BE_u32, 2].map(u32::to_le_bytes).concat());
        all.extend([8, 1]);
        all.extend(0x32C4_15AB_u32.to_le_bytes());
        all
    }

    fn header(manifest: u64, total: u64) -> Vec<u8> {
        [
            *b"MO42\0\0\0\0",
            manifest.to_le_bytes(),
            total.to_le_bytes(),
        ]
        .concat()
    }

    fn record(chunk: u8, source: u8, writes: u8) -> Vec<u8> {
        [&[chunk; 20][..], &[source, writes, 0, 0]].concat()
    }

    const MIB: u64 = 1 << 20;

    fn log_of(text: &str) -> Log {
        let mut log = Log::default();
        log.read(text);
        log
    }

    /// Of 2025, from discussion 601917139265572945 of the group SteamClientBeta.
    #[test]
    fn follows_real_logs() {
        let mut log = log_of(
            "[2025-10-04 18:22:10] Current download rate: 185.554 Mbps\r\n\
             [2025-10-04 18:22:11] AppID 2322010 state changed : Update Required,Update Queued,Update Running,Update Started,\r\n\
             [2025-10-04 18:22:11] AppID 2322010 App update changed : Running Update,\r\n\
             [2025-10-04 18:22:11] AppID 2322010 App update changed : Running Update,Reconfiguring,\r\n",
        );
        assert_eq!(log.current(), Some((2_322_010, Phase::Preparing)));
        log.read(
            "[2025-10-04 18:22:11] AppID 2322010 App update changed : Running Update,\n\
             [2025-10-04 18:22:11] AppID 2322010 update started : download 32892274416/107627197504, store 0/0, reuse 0/0, delta 0/0, stage 42780935066/188864554983 \n\
             [2025-10-04 18:22:11] AppID 2322010 App update changed : Running Update,Downloading,Staging,\n\
             [2025-10-04 18:23:11] Current download rate: 185.272 Mbps\n",
        );
        assert_eq!(log.current(), Some((2_322_010, Phase::Downloading)));
        let start = log.runs[&2_322_010].start;
        assert_eq!(start.download, (32_892_274_416, 107_627_197_504));
        assert_eq!(start.stage, (42_780_935_066, 188_864_554_983));
        assert_eq!(log.rate, Some(23_159_000.));
        log.read(
            "[2025-10-04 18:31:37] AppID 2322010 update canceled : Disabled (Suspended)\n\
             [2025-10-04 18:31:37] AppID 2322010 App update changed : Running Update,Downloading,Staging,Stopping,\n\
             [2025-10-04 18:31:37] AppID 2322010 App update changed : Running Update,Stopping,\n\
             [2025-10-04 18:31:37] AppID 2322010 App update changed : None\n\
             [2025-10-04 18:31:37] AppID 2322010 state changed : Update Required,Update Queued,Update Started, (Suspended)\n\
             [2025-10-04 18:31:37] AppID 2322010 scheduler finished : staying in schedule (result Suspended, state 0x40a) \n",
        );
        assert_eq!(log.current(), Some((2_322_010, Phase::Paused)));
        assert_eq!(log.rate, None);
    }

    /// Of 2022, from ValveSoftware/steam-for-linux#8978: one update takes the turn of another one.
    #[test]
    fn follows_two_real_updates() {
        let mut log = log_of(
            "[2022-12-09 20:48:36] AppID 244210 state changed : Update Required,Update Queued,Update Optional,Update Running,Update Started,\n\
             [2022-12-09 20:48:36] AppID 228980 state changed : Update Required,Fully Installed,Files Corrupt,Update Running,Update Started,\n\
             [2022-12-09 20:48:36] AppID 244210 update changed : Running Update,\n\
             [2022-12-09 20:48:36] AppID 228980 update started : download 0/0, store 0/0, reuse 83943272/83943272, delta 0/0, stage 83943272/83943272 \n\
             [2022-12-09 20:48:37] AppID 244210 update started : download 36253552/14140656944, store 0/0, reuse 0/0, delta 0/0, stage 186915969/44949522749 \n\
             [2022-12-09 20:48:37] AppID 244210 update changed : Running Update,Downloading,Staging,\n\
             [2022-12-09 20:48:38] AppID 244210 update canceled : Priority (Suspended)\n\
             [2022-12-09 20:48:39] AppID 244210 update changed : None\n\
             [2022-12-09 20:48:39] AppID 244210 state changed : Update Required,Update Queued,Update Optional,Update Started, (Suspended)\n",
        );
        assert_eq!(log.current(), Some((244_210, Phase::Queued)));
        log.read(
            "[2022-12-09 20:48:39] AppID 228980 update changed : Running Update,\n\
             [2022-12-09 20:48:39] AppID 228980 update changed : Running Update,Staging,\n\
             [2022-12-09 20:48:39] AppID 228980 update changed : Running Update,\n",
        );
        assert_eq!(log.current(), Some((228_980, Phase::Installing)));
        log.read(
            "[2022-12-09 20:48:39] AppID 228980 update changed : Running Update,Committing,\n\
             [2022-12-09 20:48:39] AppID 228980 state changed : Fully Installed,Update Queued,Update Running,\n\
             [2022-12-09 20:48:39] AppID 228980 finished update, 1 mounted depots (BuildID 8899267) : 228983 (8124929965194586177),\n\
             [2022-12-09 20:48:39] AppID 228980 update changed : Running Update,\n\
             [2022-12-09 20:48:39] AppID 228980 update changed : None\n\
             [2022-12-09 20:48:39] AppID 228980 state changed : Fully Installed,Update Queued,\n",
        );
        assert_eq!(log.finished, [228_980]);
        assert_eq!(log.current(), Some((244_210, Phase::Queued)));
        log.read("[2022-12-09 21:00:00] Client version: 1670000000\n");
        assert_eq!(log.current(), None);
    }

    #[test]
    fn ignores_what_is_no_update_of_a_game() {
        let log = log_of(
            "half of a line\n[] AppID x state changed : Update Queued,\n\
             [t] AppID 5 Workshop update changed : Running Update,Downloading,\n\
             [t] AppID 5 Shader update changed : Running Update,Downloading,\n\
             [t] AppID 5 state changed : Fully Installed,Update Queued,\n\
             [t] AppID 6 update started : download 1/x, stage 2\n\
             [t] AppID 6 finished update, 0 mounted depots\n",
        );
        assert_eq!(log.current(), None);
        assert!(log.runs.is_empty() && log.finished.is_empty());
    }

    /// The first file in a manifest of depot 440, from the tests of SteamKit.
    #[test]
    fn reads_a_real_manifest() {
        let file = "0a6b0a1162696e5c647873757070 6f72742e63666710f5aa18180022147917\
                    74216ea3882602ed16bf176415634f70daa62a14daf3d66a7c86e1f3cac181ff\
                    9701b911017e6f8832240a14daf3d66a7c86e1f3cac181ff9701b911017e6f88\
                    1503b21f36180020f5aa1828e07e";
        let digits: Vec<u8> = file.bytes().filter(u8::is_ascii_hexdigit).collect();
        let (pairs, _) = digits.as_chunks::<2>();
        let byte = |p: &[u8; 2]| u8::from_str_radix(str::from_utf8(p).unwrap(), 16).unwrap();
        let payload: Vec<u8> = pairs.iter().map(byte).collect();
        let mut all = 0x71F6_17D0_u32.to_le_bytes().to_vec();
        all.extend((payload.len() as u32).to_le_bytes());
        all.extend(&payload);
        // Without its end it is not complete.
        assert_eq!(chunks(&all), None);
        all.extend(0x32C4_15AB_u32.to_le_bytes());
        let chunks = chunks(&all).unwrap();
        assert_eq!(
            chunks.into_values().collect::<Vec<_>>(),
            [(398_709, 16_224)]
        );
    }

    #[test]
    fn nonsense_is_no_manifest() {
        let good = manifest(&[1, 2, 3]);
        assert_eq!(chunks(&good).unwrap().len(), 3);
        for end in 0..good.len() {
            assert_eq!(chunks(&good[..end]), None);
        }
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0xff;
            let _ = chunks(&bad);
        }
    }

    #[test]
    fn reads_only_complete_manifests_of_apps() {
        let home = Home::new("app");
        home.app([1000, 250, 4000, 1000]);
        let path = home.root().join("steamapps/appmanifest_620.acf");
        let app = App::read(&path).unwrap();
        assert_eq!(app.name, "Portal \"2\"");
        assert_eq!(app.bytes.download, (250, 1000));
        assert_eq!(app.bytes.stage, (1000, 4000));
        let text = fs::read(&path).unwrap();
        for end in 0..text.len() - 2 {
            fs::write(&path, &text[..end]).unwrap();
            assert_eq!(App::read(&path), None);
        }
    }

    #[test]
    fn measures_the_speed() {
        let mut speed = Speed::default();
        speed.add(100., 0);
        assert_eq!(speed.get(101.), None);
        speed.add(104., 400);
        assert_eq!(speed.get(105.), Some(100.));
        // The same step again, as nothing was written.
        speed.add(104., 400);
        assert_eq!(speed.get(112.), Some(100.));
        // Something is wrong: 12 seconds longer than usual.
        assert_eq!(speed.get(124.), Some(400. / 16.));
        // Old steps do not count.
        for i in 1..30 {
            speed.add(104. + f64::from(i) * 4., 400 + i as u64 * 800);
        }
        assert_eq!(speed.get(221.), Some(200.));
    }

    #[test]
    fn prefers_the_upright_picture() {
        let home = Home::new("picture");
        let (root, cache) = (home.root(), "appcache/librarycache/620");
        assert_eq!(picture(&root, 620), None);
        home.write(&format!("{cache}/0123456789abcdef.jpg"), "icon");
        assert_eq!(picture(&root, 620), None);
        home.write(&format!("{cache}/header.jpg"), "");
        assert!(picture(&root, 620).unwrap().ends_with("header.jpg"));
        home.write(&format!("{cache}/6399de67/library_capsule.jpg"), "");
        assert!(
            picture(&root, 620)
                .unwrap()
                .ends_with("6399de67/library_capsule.jpg")
        );
    }

    /// Starts the service, with a Steam that runs as long as the writer is there.
    fn run(home: &Home) -> (Handle, Arc<Mutex<Option<PipeWriter>>>, Receiver<Event>) {
        let steam = Arc::new(Mutex::new(None::<PipeWriter>));
        let inside = steam.clone();
        let find = move || {
            let mut steam = inside.lock().unwrap();
            steam.as_ref()?;
            let (reader, writer) = pipe().unwrap();
            *steam = Some(writer);
            Some(reader.into())
        };
        let (sender, events) = channel();
        let handle = start_at(home.0.clone(), find, move |e| sender.send(e).is_ok()).unwrap();
        (handle, steam, events)
    }

    /// The first event that is as wanted, and fails after some seconds without one.
    fn until(events: &Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
        let mut seen = Vec::new();
        loop {
            match events.recv_timeout(Duration::from_secs(5)) {
                Ok(event) if wanted(&event) => return event,
                Ok(event) => seen.push(event),
                Err(e) => panic!("{e}: {seen:#?}"),
            }
        }
    }

    fn state(events: &Receiver<Event>, phase: Phase, done: Option<u64>) -> Download {
        let wanted =
            |e: &Event| matches!(e, Event::State(Some(d)) if d.phase == phase && d.done == done);
        match until(events, wanted) {
            Event::State(Some(download)) => download,
            _ => unreachable!(),
        }
    }

    #[test]
    fn follows_a_download() {
        let home = Home::new("download");
        let (handle, steam, events) = run(&home);
        // Not installed: nothing. Then it is, with a second library for the games.
        assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
        *steam.lock().unwrap() = Some(pipe().unwrap().1);
        let games = home.0.join("games");
        fs::create_dir_all(games.join("steamapps/downloading")).unwrap();
        let list = format!(
            "\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            games.display()
        );
        home.write("steamapps/libraryfolders.vdf", list);
        home.app([0, 0, 0, 0]);
        home.write("appcache/librarycache/620/library_600x900.jpg", "");
        home.write("logs/content_log.txt", "\r\n\r\n");
        home.log(&[
            "Client version: 1797911173",
            "AppID 620 state changed : Update Required,Update Queued,Update Running,",
            "AppID 620 App update changed : Running Update,Preallocating,",
        ]);
        let first = state(&events, Phase::Preparing, None);
        assert_eq!((first.id, first.name.as_str()), (620, "Portal \"2\""));
        assert!(first.picture.unwrap().ends_with("620/library_600x900.jpg"));

        // Two depots: 4 chunks to download, one of them for two places, and one that is there.
        home.write("depotcache/621_77.manifest", manifest(&[1, 2, 3, 4]));
        home.write("depotcache/622_78.manifest", manifest(&[5]));
        let folder = games.join("steamapps/downloading");
        let (one, two) = (
            folder.join("state_620_621.patch"),
            folder.join("state_620_622.patch"),
        );
        fs::write(&one, header(77, 5 * MIB)).unwrap();
        fs::write(&two, header(78, MIB)).unwrap();
        // Of another game.
        fs::write(folder.join("state_6201_1.patch"), header(1, 9)).unwrap();
        home.log(&[
            "AppID 620 update started : download 0/4000, store 0/0, reuse 0/1048576, delta 0/0, stage 0/6291456 ",
            "AppID 620 App update changed : Running Update,Downloading,Staging,",
        ]);
        let begun = state(&events, Phase::Downloading, Some(0));
        assert_eq!((begun.total, begun.progress()), (4000, Some(0.)));

        let add = |path: &Path, bytes: &[u8]| {
            File::options()
                .append(true)
                .open(path)
                .unwrap()
                .write_all(bytes)
                .unwrap();
        };
        // The last record is only half there.
        let half = record(2, 4, 2);
        add(&one, &[&record(1, 4, 1)[..], &half[..10]].concat());
        add(&two, &record(5, 2, 1));
        let more = state(&events, Phase::Downloading, Some(1000));
        assert_eq!(more.progress(), Some(0.25));
        assert!(more.speed.is_some_and(|s| s > 0.) && more.left.is_some());
        add(&one, &half[10..]);
        state(&events, Phase::Downloading, Some(2000));

        // A pause. Steam counts the last chunk only in its manifest, and its log is full.
        let (log, old) = ("logs/content_log.txt", "logs/content_log.previous.txt");
        home.log(&["AppID 620 update canceled : Disabled (Suspended)"]);
        fs::rename(home.root().join(log), home.root().join(old)).unwrap();
        home.log(&[
            "AppID 620 App update changed : None",
            "AppID 620 state changed : Update Required,Update Queued,Update Started, (Suspended)",
        ]);
        state(&events, Phase::Paused, Some(2000));
        home.app([4000, 3000, 6 * MIB, 5 * MIB]);
        let paused = state(&events, Phase::Paused, Some(3000));
        assert_eq!((paused.speed, paused.left), (None, None));

        // It goes on. Somebody who comes now sees the same.
        let all = [
            header(77, 5 * MIB),
            record(1, 4, 1),
            record(2, 4, 2),
            record(3, 4, 1),
        ];
        fs::write(&one, all.concat()).unwrap();
        home.log(&[
            "AppID 620 App update changed : Running Update,",
            "AppID 620 update started : download 3000/4000, store 0/0, reuse 1048576/1048576, delta 0/0, stage 5242880/6291456 ",
            "AppID 620 App update changed : Running Update,Downloading,Staging,",
        ]);
        state(&events, Phase::Downloading, Some(3000));
        let (second, _steam, others) = run(&home);
        *_steam.lock().unwrap() = Some(pipe().unwrap().1);
        home.log(&["Current download rate: 8.000 Mbps"]);
        state(&others, Phase::Downloading, Some(3000));
        drop(second);

        // All is there, but not yet written.
        home.log(&["AppID 620 App update changed : Running Update,Staging,"]);
        let writes = state(&events, Phase::Installing, Some(5 * MIB));
        assert_eq!((writes.total, writes.speed), (6 * MIB, None));
        home.log(&["AppID 620 App update changed : Running Update,Committing,"]);
        state(&events, Phase::Finishing, Some(6 * MIB));
        home.log(&[
            "AppID 620 state changed : Fully Installed,Update Queued,Update Running,",
            "AppID 620 finished update, 2 mounted depots (BuildID 1) : 621 (77),622 (78),",
            "AppID 620 App update changed : None",
            "AppID 620 state changed : Fully Installed,",
        ]);
        let done = until(&events, |e| matches!(e, Event::Done { .. }));
        assert!(matches!(done, Event::Done { id: 620, name, .. } if name == "Portal \"2\""));
        assert_eq!(
            events.recv_timeout(Duration::from_secs(5)),
            Ok(Event::State(None))
        );

        drop(handle);
        assert!(events.recv_timeout(Duration::from_secs(5)).is_err());
    }

    /// The lines are of a real one: Steam loads its runtime first, and the game had 0 B all the time.
    #[test]
    fn counts_what_comes_with_a_game() {
        let home = Home::new("together");
        home.app([0, 0, 0, 0]);
        home.write("depotcache/71_7.manifest", manifest(&[1, 2, 3]));
        home.write("depotcache/621_77.manifest", manifest(&[4, 5]));
        let runtime = "steamapps/downloading/state_70_71.patch";
        let game = "steamapps/downloading/state_620_621.patch";
        home.write(runtime, [header(7, 3 * MIB), record(1, 4, 1)].concat());
        home.write("logs/content_log.txt", "");
        let (_handle, steam, events) = run(&home);
        *steam.lock().unwrap() = Some(pipe().unwrap().1);
        home.log(&[
            "Client version: 1797911173",
            "AppID 620 state changed : Update Required,Update Queued,Update Running,",
            "AppID 70 state changed : Update Required,Update Queued,Update Running,",
            "AppID 620 App update changed : Running Update,",
            "AppID 70 update started : download 0/3000, store 0/0, reuse 0/0, delta 0/0, stage 0/3145728 ",
            "AppID 620 update started : download 0/2000, store 0/0, reuse 0/0, delta 0/0, stage 0/2097152 ",
            "AppID 620 App update changed : Running Update,Downloading,Staging,",
        ]);
        // The game has no records yet.
        let first = state(&events, Phase::Downloading, Some(1000));
        assert_eq!((first.id, first.total), (620, 5000));
        home.write(game, header(77, 2 * MIB));
        home.add(runtime, record(2, 4, 1));
        state(&events, Phase::Downloading, Some(2000));

        // The shaders are between, and they are not the game.
        home.log(&[
            "AppID 620 update canceled : Shader Priority (Suspended)",
            "AppID 620 App update changed : None",
            "AppID 620 state changed : Update Required,Update Queued,Update Started, (Suspended)",
            "AppID 620 Shader update changed : Running Update,",
            "AppID 620 update started : download 0/10, store 0/0, reuse 0/0, delta 0/0, stage 0/20 ",
        ]);
        // Steam writes the sum into the manifest of the game.
        home.app([5000, 2000, 5 * MIB, 2 * MIB]);
        let waits = state(&events, Phase::Queued, Some(2000));
        assert_eq!(waits.total, 5000);

        home.log(&[
            "AppID 620 App update changed : Running Update,",
            "AppID 70 update started : download 2000/3000, store 0/0, reuse 0/0, delta 0/0, stage 2097152/3145728 ",
            "AppID 620 update started : download 0/2000, store 0/0, reuse 0/0, delta 0/0, stage 0/2097152 ",
            "AppID 620 App update changed : Running Update,Downloading,Staging,",
        ]);
        home.add(runtime, record(3, 4, 1));
        state(&events, Phase::Downloading, Some(3000));
        home.add(game, record(4, 4, 1));
        state(&events, Phase::Downloading, Some(4000));
        home.log(&[
            "AppID 620 App update changed : Running Update,Committing,",
            "AppID 70 finished update, 1 mounted depots (BuildID 1) : 71 (7),",
            "AppID 620 finished update, 1 mounted depots (BuildID 1) : 621 (77),",
            "AppID 620 App update changed : None",
        ]);
        let done = until(&events, |e| matches!(e, Event::Done { .. }));
        assert!(matches!(done, Event::Done { id: 620, .. }));
    }

    #[test]
    fn says_nothing_it_does_not_know() {
        let home = Home::new("unknown");
        home.app([4000, 1000, 9 * MIB, MIB]);
        let patch = "steamapps/downloading/state_620_621.patch";
        home.write(patch, [header(77, 9 * MIB), record(1, 4, 1)].concat());
        home.write("logs/content_log.txt", "");
        home.log(&[
            "Client version: 1797911173",
            "AppID 620 App update changed : Running Update,",
            "AppID 620 update started : download 1000/4000, stage 1048576/9437184 ",
            "AppID 620 App update changed : Running Update,Downloading,Staging,",
            "Current download rate: 8.000 Mbps",
        ]);
        // The link of a Steam that has moved.
        fs::create_dir(home.0.join(".steam")).unwrap();
        symlink(home.root(), home.0.join(".steam/steam")).unwrap();
        let (_handle, steam, events) = run(&home);
        assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
        *steam.lock().unwrap() = Some(pipe().unwrap().1);
        home.log(&["anything"]);
        // No manifest of the depot, so only what Steam says itself.
        let blind = state(&events, Phase::Downloading, None);
        assert_eq!((blind.total, blind.progress()), (4000, None));
        assert_eq!((blind.speed, blind.left), (Some(1e6), None));
        // Then there is one.
        home.write("depotcache/621_77.manifest", manifest(&[1]));
        state(&events, Phase::Downloading, Some(1000));
        // The records of a depot are missing.
        home.write(patch, header(77, 8 * MIB));
        state(&events, Phase::Downloading, None);
        // Steam crashes, and comes back.
        *steam.lock().unwrap() = None;
        assert_eq!(
            until(&events, |e| *e == Event::State(None)),
            Event::State(None)
        );
        *steam.lock().unwrap() = Some(pipe().unwrap().1);
        home.log(&[
            "Client version: 1797911173",
            "AppID 620 state changed : Update Required,Update Queued,Update Started,",
        ]);
        state(&events, Phase::Queued, Some(1000));
    }
}
