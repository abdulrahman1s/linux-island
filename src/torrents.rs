//! What qBittorrent downloads right now.
//!
//! There are two ways to know, and the better one that works is used:
//!
//! - Its Web API on this computer has everything, and is off by default. The port is in
//!   qBittorrent.conf. Without a password it answers only if the user lets programs of this
//!   computer in, or gives a file with an API key (since 5.2).
//! - BT_backup/ID.fastresume and ID.torrent have the name, the files and the choices of the user.
//!   They are written at each change of these, and at the end, but the progress only once an hour.
//!   So that comes from the disk: a file has no blocks where nothing was written yet.
//!
//! All of it was read from the source of 4.6.4 and 5.3.1, and compared with both while they ran.
//! The files say nothing about checking, waiting for a turn, moving and errors: those look
//! stalled. They are in a database instead if the user chose that, which is not read here.
//!
//! One thread sleeps until qBittorrent starts, and looks once a second only while something
//! changes.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs::{self, File},
    io::{PipeReader, PipeWriter, Read, Write, pipe},
    mem::MaybeUninit,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::inotify::{self, WatchFlags},
    io::Errno,
};
use serde_json::{Map, Value};

const TICK: Duration = Duration::from_secs(1);
/// While nothing changes.
const SLOW: Duration = Duration::from_secs(5);
/// How long after the last change that begins.
const BUSY: Duration = Duration::from_secs(15);
/// One change writes more than one file.
const TOGETHER: Duration = Duration::from_millis(50);
/// How far back the speed looks, if it comes from the disk.
const WINDOW: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_millis(500);
const ANSWER: Duration = Duration::from_secs(3);
/// One torrent has about 2 KB there.
const MAX_ANSWER: u64 = 64 << 20;
/// The limit of qBittorrent itself is 100 MiB.
const MAX_FILE: u64 = 128 << 20;
const MAX_KEY: u64 = 4096;
/// What qBittorrent says if it does not know the time that is left: 100 days.
const NEVER: u64 = 8_640_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Only a magnet link so far. Its size is not known.
    Metadata,
    /// Compares what is on the disk. `done` is how far that is.
    Checking,
    Downloading,
    /// Nobody sends anything.
    Stalled,
    /// Waits for its turn.
    Queued,
    /// To another folder.
    Moving,
    /// It cannot write, or its files are gone.
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    /// The one of qBittorrent, which is made from the info hash.
    pub id: String,
    /// Private: not for logs.
    pub name: String,
    /// What it does, or would do if it were not paused.
    pub phase: Phase,
    /// By the user.
    pub paused: bool,
    /// Bytes of `total`.
    pub done: Option<u64>,
    /// Bytes of the files that the user wants, in whole pieces.
    pub total: Option<u64>,
    /// Bytes per second, only while downloading.
    pub speed: Option<f64>,
    pub left: Option<Duration>,
    /// The numbers are those of qBittorrent, not from the disk.
    pub exact: bool,
}

impl Download {
    /// 0 to 1.
    pub fn progress(&self) -> Option<f64> {
        let total = self.total.filter(|t| *t > 0)?;
        Some(self.done? as f64 / total as f64)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// All that are not complete: first those that download, then those that wait, then those that
    /// are paused, and the newest first in each. Empty without qBittorrent.
    State(Vec<Download>),
    /// Just now, and before the state that no longer has it.
    Done {
        id: String,
        name: String,
        /// The file, or the folder with the files. `None` if it is not there.
        path: Option<PathBuf>,
    },
    /// The Web API is on, but wants a password or another key. Comes once for each start of
    /// qBittorrent. The state goes on, from the disk.
    NeedsPermission,
}

/// Ends the thread when dropped.
pub struct Handle {
    _stop: PipeWriter,
}

/// Calls `changed` in a thread for each event, until it returns `false`. It waits for qBittorrent
/// if that does not run or is not installed. `key_file` has an API key and nothing else.
pub fn start(
    key_file: Option<PathBuf>,
    changed: impl Fn(Event) -> bool + Send + 'static,
) -> Result<Handle> {
    let folder = |name: &str| {
        let folder = std::env::var_os(name).map(PathBuf::from);
        folder.filter(|f| f.is_absolute())
    };
    let home = folder("HOME").context("HOME is not set")?;
    let sandbox = home.join(".var/app/org.qbittorrent.qBittorrent");
    let config = folder("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let data = folder("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    let places = vec![
        Place::new(&config, &data),
        Place::new(&sandbox.join("config"), &sandbox.join("data")),
    ];
    start_at(places, key_file, qbittorrent, changed)
}

fn start_at(
    places: Vec<Place>,
    key_file: Option<PathBuf>,
    find: impl Fn() -> Option<OwnedFd> + Send + 'static,
    changed: impl Fn(Event) -> bool + Send + 'static,
) -> Result<Handle> {
    let (stop, writer) = pipe()?;
    thread::Builder::new()
        .name("torrents".into())
        .spawn(move || {
            let service = Service {
                places,
                key_file,
                find: Box::new(find),
                changed: Box::new(changed),
                watch: None,
                process: None,
                web: None,
                refused: None,
                told: false,
                files: None,
                history: History::default(),
                last: Vec::new(),
                news: true,
                busy: Instant::now(),
                alive: true,
            };
            if let Err(e) = service.run(&stop) {
                eprintln!("no downloads of qBittorrent: {e:#}");
            }
        })?;
    Ok(Handle { _stop: writer })
}

/// Where qBittorrent keeps its files.
struct Place {
    config: PathBuf,
    backup: PathBuf,
}

impl Place {
    fn new(config: &Path, data: &Path) -> Self {
        Self {
            config: config.join("qBittorrent"),
            backup: data.join("qBittorrent/BT_backup"),
        }
    }
}

struct Service {
    places: Vec<Place>,
    key_file: Option<PathBuf>,
    /// The running qBittorrent. It becomes readable when that ends.
    find: Box<dyn Fn() -> Option<OwnedFd> + Send>,
    changed: Box<dyn Fn(Event) -> bool + Send>,
    watch: Option<Watch>,
    process: Option<OwnedFd>,
    web: Option<Web>,
    /// Not asked again with the same settings.
    refused: Option<Access>,
    told: bool,
    files: Option<Files>,
    history: History,
    last: Vec<Download>,
    /// A file changed.
    news: bool,
    /// The last change of anything.
    busy: Instant,
    alive: bool,
}

impl Service {
    fn run(mut self, stop: &PipeReader) -> Result<()> {
        loop {
            let pause = self.look()?;
            if !self.alive || !self.wait(stop, pause)? {
                return Ok(());
            }
        }
    }

    /// When to look again, if no file changes before.
    fn look(&mut self) -> Result<Option<Duration>> {
        let wanted = Watch::wanted(&self.places);
        if self.watch.as_ref().is_none_or(|w| w.paths != wanted) {
            self.watch = Some(Watch::new(wanted)?);
            self.news = true;
        }
        // It makes a file there at each start, so with more than one it is the newest.
        let place = self.places.iter().max_by_key(|p| {
            let about = fs::metadata(&p.config).and_then(|m| m.modified());
            about.unwrap_or(UNIX_EPOCH)
        });
        let Some(place) = place.filter(|p| p.config.is_dir()) else {
            return Ok(None);
        };
        if self.process.is_none() {
            self.process = (self.find)();
            self.history.began = seconds(SystemTime::now());
        }
        if self.process.is_none() {
            self.web = None;
            self.refused = None;
            self.told = false;
            self.files = None;
            self.publish(Vec::new());
            return Ok(None);
        }
        if std::mem::take(&mut self.news) {
            self.busy = Instant::now();
            if let Some(files) = &mut self.files {
                files.news = true;
            }
        }

        let access = Access::read(&place.config, self.key_file.as_deref());
        let backup = place.backup.clone();
        let torrents = access.as_ref().and_then(|access| self.ask(access));
        // It can also be on and not ready yet.
        let web = access.is_some() && self.refused.is_none();
        let torrents = torrents.unwrap_or_else(|| {
            if self.files.as_ref().is_none_or(|f| f.folder != backup) {
                self.files = Some(Files::new(backup));
            }
            self.files.as_mut().map(Files::read).unwrap_or_default()
        });
        let (state, done) = self.history.add(torrents);
        for event in done {
            self.alive = self.alive && (self.changed)(event);
        }
        let waits = web || state.iter().any(|d| !d.paused);
        self.publish(state);
        let pause = if self.busy.elapsed() < BUSY {
            TICK
        } else {
            SLOW
        };
        Ok(waits.then_some(pause))
    }

    /// What the Web API says.
    fn ask(&mut self, access: &Access) -> Option<Vec<Torrent>> {
        if self.refused.as_ref() == Some(access) {
            return None;
        }
        self.refused = None;
        if self.web.as_ref().is_none_or(|w| w.access != *access) {
            self.web = Some(Web::new(access.clone()));
        }
        match self.web.as_mut()?.read() {
            Ok(torrents) => {
                self.told = false;
                self.files = None;
                Some(torrents)
            }
            Err(problem) => {
                // Once can be by chance, or as it is about to end.
                let web = self.web.take();
                if problem == Problem::Away
                    && let Some(mut web) = web.filter(|w| w.last > 0 && !w.missed)
                {
                    web.missed = true;
                    let torrents = web.list();
                    self.web = Some(web);
                    return Some(torrents);
                }
                if problem == Problem::Refused {
                    self.refused = Some(access.clone());
                    if !std::mem::replace(&mut self.told, true) {
                        self.alive = self.alive && (self.changed)(Event::NeedsPermission);
                    }
                }
                None
            }
        }
    }

    fn publish(&mut self, state: Vec<Download>) {
        if self.alive && self.last != state {
            self.busy = Instant::now();
            self.last.clone_from(&state);
            self.alive = (self.changed)(Event::State(state));
        }
    }

    /// `false` at the end.
    fn wait(&mut self, stop: &PipeReader, pause: Option<Duration>) -> Result<bool> {
        let Some(watch) = &self.watch else {
            return Ok(false);
        };
        let mut waits = vec![
            PollFd::new(stop, PollFlags::IN),
            PollFd::new(&watch.events, PollFlags::IN),
        ];
        waits.extend(self.process.iter().map(|p| PollFd::new(p, PollFlags::IN)));
        let timeout = pause.map(|pause| Timespec {
            tv_sec: pause.as_secs() as _,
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
            self.news = true;
        }
        if ended {
            self.process = None;
        }
        Ok(true)
    }
}

/// The process of qBittorrent of this user, also inside a sandbox.
fn qbittorrent() -> Option<OwnedFd> {
    let user = fs::metadata("/proc/self").ok()?.uid();
    let processes = fs::read_dir("/proc").ok()?.flatten();
    processes
        .filter_map(|p| p.file_name().to_str()?.parse::<libc::pid_t>().ok())
        .filter(|pid| {
            let folder = PathBuf::from(format!("/proc/{pid}"));
            // On NixOS it is ".qbittorrent-wrapped", and the kernel keeps 15 letters.
            let name = fs::read(folder.join("comm")).unwrap_or_default();
            let name = name.strip_prefix(b".").unwrap_or(&name);
            name.starts_with(b"qbittorrent") && fs::metadata(folder).is_ok_and(|m| m.uid() == user)
        })
        .find_map(|pid| {
            // SAFETY: it takes two numbers, and gives a new descriptor that belongs to nobody yet.
            unsafe {
                let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0);
                (fd >= 0).then(|| OwnedFd::from_raw_fd(fd as _))
            }
        })
}

/// Wakes the thread when qBittorrent starts, and when it writes down a setting or a torrent.
struct Watch {
    events: OwnedFd,
    paths: BTreeSet<PathBuf>,
}

impl Watch {
    fn wanted(places: &[Place]) -> BTreeSet<PathBuf> {
        let used: Vec<_> = places.iter().filter(|p| p.config.is_dir()).collect();
        // Before its first start: the first part of each way that is there.
        let all = match used.is_empty() {
            true => places.iter().collect(),
            false => used,
        };
        let folders = all.into_iter().flat_map(|p| [&p.config, &p.backup]);
        folders
            .filter_map(|f| f.ancestors().find(|f| f.is_dir()))
            .map(Path::to_owned)
            .collect()
    }

    fn new(paths: BTreeSet<PathBuf>) -> Result<Self> {
        let events = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        for path in &paths {
            // qBittorrent writes a new file and renames it. Each start makes a lock and a socket.
            let on = WatchFlags::CREATE
                | WatchFlags::MOVED_TO
                | WatchFlags::DELETE
                | WatchFlags::ONLYDIR;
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

/// One torrent, from either way.
struct Torrent {
    download: Download,
    /// Whether it is complete. `None` if that cannot be said right now.
    finished: Option<bool>,
    /// Bytes that came from others, ever.
    loaded: u64,
    /// In seconds, as the two below.
    completed: u64,
    added: u64,
    path: Option<PathBuf>,
}

/// Tells a download that just finished from one that was complete before.
#[derive(Default)]
struct History {
    /// When this qBittorrent was seen first.
    began: u64,
    /// What had come from others when it was seen first, or `None` for complete ones.
    seen: HashMap<String, Option<u64>>,
}

impl History {
    fn add(&mut self, torrents: Vec<Torrent>) -> (Vec<Download>, Vec<Event>) {
        let (mut state, mut done) = (Vec::new(), Vec::new());
        let mut old = std::mem::take(&mut self.seen);
        for torrent in torrents {
            let id = torrent.download.id.clone();
            let before = old.remove(&id);
            let now = match torrent.finished {
                Some(true) => {
                    let started = before.unwrap_or_else(|| {
                        // A small one can be complete at once. Others are only loaded late.
                        (torrent.completed >= self.began).then_some(0)
                    });
                    // Files that were there already need nothing from others.
                    if started.is_some_and(|bytes| torrent.loaded > bytes) {
                        done.push(Event::Done {
                            id: id.clone(),
                            name: torrent.download.name,
                            path: torrent.path,
                        });
                    }
                    Some(None)
                }
                Some(false) => {
                    state.push((torrent.added, torrent.download));
                    Some(before.flatten().or(Some(torrent.loaded)))
                }
                None => {
                    if let Some(Some(_)) = before {
                        state.push((torrent.added, torrent.download));
                    }
                    before
                }
            };
            self.seen.extend(now.map(|now| (id, now)));
        }
        state.sort_by(|(a_added, a), (b_added, b)| {
            let rank = |d: &Download| (d.paused, d.phase != Phase::Downloading);
            let newest = b_added.cmp(a_added).then_with(|| a.id.cmp(&b.id));
            rank(a).cmp(&rank(b)).then(newest)
        });
        (state.into_iter().map(|(_, d)| d).collect(), done)
    }
}

/// How to reach the Web API.
#[derive(Clone, PartialEq)]
struct Access {
    address: SocketAddr,
    key: Option<String>,
}

impl Access {
    /// `None` if it is off, or cannot be reached without TLS or from this computer.
    fn read(config: &Path, key_file: Option<&Path>) -> Option<Self> {
        let text = bytes(&config.join("qBittorrent.conf"), MAX_FILE)?;
        let text = String::from_utf8_lossy(&text);
        // Since 5.3 the settings have a group of their own.
        let (mut new, mut old) = (HashMap::new(), HashMap::new());
        let mut group = "";
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                group = name;
            } else if let Some((key, value)) = line.split_once('=') {
                match (group, key.strip_prefix("WebUI\\")) {
                    ("WebUI", _) => new.insert(key, value),
                    ("Preferences", Some(key)) => old.insert(key, value),
                    _ => None,
                };
            }
        }
        let get = |key| new.get(key).or_else(|| old.get(key)).copied();
        let on = |key| get(key).is_some_and(|v| v.eq_ignore_ascii_case("true"));
        if !on("Enabled") || on("HTTPS\\Enabled") {
            return None;
        }
        let address = match get("Address").unwrap_or_default().trim_matches('"').trim() {
            "" | "*" => Ipv4Addr::LOCALHOST.into(),
            address => match address.parse::<IpAddr>().ok()? {
                all if all.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
                one => Some(one).filter(IpAddr::is_loopback)?,
            },
        };
        let port = get("Port").map_or(Some(8080), |p| p.parse().ok())?;
        let key = key_file.and_then(|f| bytes(f, MAX_KEY)).and_then(|key| {
            let key = String::from_utf8(key).ok()?.trim().to_owned();
            // It goes into a header.
            (!key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic())).then_some(key)
        });
        Some(Self {
            address: SocketAddr::new(address, port),
            key,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    Refused,
    /// Nobody answers, or not with what was asked for.
    Away,
}

/// What is used of each torrent.
const KEYS: [&str; 14] = [
    "added_on",
    "amount_left",
    "completed",
    "completion_on",
    "content_path",
    "dlspeed",
    "downloaded",
    "eta",
    "magnet_uri",
    "name",
    "progress",
    "size",
    "state",
    "total_size",
];

/// A session with the Web API. It sends each time what changed since the last answer.
struct Web {
    access: Access,
    /// Without it each request begins a session, and there is room for 15.
    cookie: Option<String>,
    last: u64,
    /// The last request had no answer.
    missed: bool,
    torrents: BTreeMap<String, Map<String, Value>>,
}

impl Web {
    fn new(access: Access) -> Self {
        Self {
            access,
            cookie: None,
            last: 0,
            missed: false,
            torrents: BTreeMap::new(),
        }
    }

    fn read(&mut self) -> Result<Vec<Torrent>, Problem> {
        let answer = self.get(&format!("/api/v2/sync/maindata?rid={}", self.last))?;
        let mut answer: Value = serde_json::from_slice(&answer).map_err(|_| Problem::Away)?;
        self.last = answer["rid"].as_u64().ok_or(Problem::Away)?;
        self.missed = false;
        if answer["full_update"] == true {
            self.torrents.clear();
        }
        for id in answer["torrents_removed"].as_array().into_iter().flatten() {
            self.torrents.remove(id.as_str().unwrap_or_default());
        }
        if let Value::Object(torrents) = answer["torrents"].take() {
            for (id, new) in torrents {
                let Value::Object(new) = new else { continue };
                let new = new.into_iter().filter(|(k, _)| KEYS.contains(&k.as_str()));
                self.torrents.entry(id).or_default().extend(new);
            }
        }
        Ok(self.list())
    }

    fn list(&self) -> Vec<Torrent> {
        self.torrents.iter().map(|(id, t)| of_web(id, t)).collect()
    }

    fn get(&mut self, path: &str) -> Result<Vec<u8>, Problem> {
        let (status, head, body) = self.request(path).map_err(|_| Problem::Away)?;
        match status {
            200 => {}
            401 | 403 => return Err(Problem::Refused),
            _ => return Err(Problem::Away),
        }
        if let Some(cookie) = header(&head, "set-cookie") {
            self.cookie = cookie.split(';').next().map(str::to_owned);
        }
        Ok(body)
    }

    fn request(&self, path: &str) -> Result<(u16, String, Vec<u8>)> {
        let Access { address, key } = &self.access;
        let mut stream = TcpStream::connect_timeout(address, CONNECT)?;
        stream.set_read_timeout(Some(ANSWER))?;
        stream.set_write_timeout(Some(ANSWER))?;
        let mut request = format!("GET {path} HTTP/1.1\r\nHost: {address}\r\n");
        if let Some(key) = key {
            request += &format!("Authorization: Bearer {key}\r\n");
        } else if let Some(cookie) = &self.cookie {
            request += &format!("Cookie: {cookie}\r\n");
        }
        stream.write_all((request + "Connection: close\r\n\r\n").as_bytes())?;

        let mut all = Vec::new();
        let end = loop {
            let mut part = [0; 4096];
            let size = stream.read(&mut part)?;
            anyhow::ensure!(size > 0 && all.len() < 1 << 16, "no answer");
            all.extend_from_slice(&part[..size]);
            if let Some(end) = all.windows(4).position(|w| w == b"\r\n\r\n") {
                break end;
            }
        };
        let mut body = all.split_off(end + 4);
        let head = String::from_utf8_lossy(&all).into_owned();
        let status = head.split(' ').nth(1).context("no status")?.parse()?;
        // It leaves the connection open whatever it is told.
        let size: u64 = header(&head, "content-length").map_or(Ok(0), str::parse)?;
        anyhow::ensure!(size <= MAX_ANSWER, "too much");
        let rest = size.saturating_sub(body.len() as u64);
        stream.take(rest).read_to_end(&mut body)?;
        anyhow::ensure!(body.len() as u64 == size, "half an answer");
        Ok((status, head, body))
    }
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let mut lines = head.lines().filter_map(|l| l.split_once(':'));
    let (_, value) = lines.find(|(key, _)| key.eq_ignore_ascii_case(name))?;
    Some(value.trim())
}

fn of_web(id: &str, torrent: &Map<String, Value>) -> Torrent {
    // Some are -1 when they are not known.
    let number = |key: &str| torrent.get(key).and_then(Value::as_u64);
    let text = |key: &str| torrent.get(key).and_then(Value::as_str).unwrap_or_default();
    let complete = number("amount_left") == Some(0) && number("completion_on").unwrap_or(0) > 0;
    // Before 5.0 "stopped" was "paused".
    let (phase, paused, finished) = match text("state") {
        "metaDL" | "forcedMetaDL" => (Phase::Metadata, false, Some(false)),
        "downloading" | "forcedDL" => (Phase::Downloading, false, Some(false)),
        "stalledDL" => (Phase::Stalled, false, Some(false)),
        "queuedDL" => (Phase::Queued, false, Some(false)),
        "checkingDL" => (Phase::Checking, false, Some(false)),
        "stoppedDL" | "pausedDL" => (Phase::Downloading, true, Some(false)),
        "error" | "missingFiles" => (Phase::Failed, false, Some(complete)),
        // Also those that are complete.
        "moving" if !complete => (Phase::Moving, false, Some(false)),
        "moving" => (Phase::Moving, false, None),
        "checkingResumeData" => (Phase::Checking, false, None),
        state if state.ends_with("UP") || state == "uploading" => {
            (Phase::Downloading, false, Some(true))
        }
        _ => (Phase::Stalled, false, None),
    };
    // The selected files can also have nothing in them.
    let known = number("total_size").is_some_and(|t| t > 0);
    let phase = match phase {
        Phase::Downloading if paused && !known => Phase::Metadata,
        phase => phase,
    };
    let total = number("size").filter(|_| known);
    let done = match phase {
        Phase::Checking => total.and_then(|total| {
            let progress = torrent.get("progress")?.as_f64()?;
            Some((progress * total as f64) as u64)
        }),
        _ => number("completed"),
    };
    let loads = phase == Phase::Downloading && !paused;
    let name = Some(text("name")).filter(|n| !n.is_empty()).unwrap_or(id);
    Torrent {
        download: Download {
            id: id.to_owned(),
            name: name.to_owned(),
            phase,
            paused,
            done: done.zip(total).map(|(done, total)| done.min(total)),
            total,
            speed: number("dlspeed").filter(|_| loads).map(|s| s as f64),
            left: number("eta")
                .filter(|&s| loads && s < NEVER)
                .map(Duration::from_secs),
            exact: true,
        },
        finished,
        loaded: number("downloaded").unwrap_or(0),
        completed: number("completion_on").unwrap_or(0),
        added: number("added_on").unwrap_or(0),
        path: Some(PathBuf::from(text("content_path"))).filter(|p| p.exists()),
    }
}

/// The torrents as qBittorrent saves them for its next start.
struct Files {
    folder: PathBuf,
    /// Something was written since the last look.
    news: bool,
    torrents: BTreeMap<String, Saved>,
}

/// One of them.
struct Saved {
    /// The time and the number of the file.
    version: (SystemTime, u64),
    resume: Resume,
    /// `None` for a magnet link without metadata.
    about: Option<About>,
    disk: Disk,
}

impl Files {
    fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            news: true,
            torrents: BTreeMap::new(),
        }
    }

    fn read(&mut self) -> Vec<Torrent> {
        if std::mem::take(&mut self.news) {
            self.update();
        }
        let now = Instant::now();
        let torrents = self.torrents.iter_mut();
        torrents.map(|(id, t)| t.state(id, now)).collect()
    }

    fn update(&mut self) {
        let mut old = std::mem::take(&mut self.torrents);
        for file in self.folder.read_dir().into_iter().flatten().flatten() {
            let path = file.path();
            let (Some(id), Ok(about)) =
                (path.file_stem().and_then(|s| s.to_str()), file.metadata())
            else {
                continue;
            };
            if path.extension().is_none_or(|e| e != "fastresume") {
                continue;
            }
            let version = (about.modified().unwrap_or(UNIX_EPOCH), about.ino());
            let before = old.remove(id);
            let saved = match before {
                Some(saved) if saved.version == version => Some(saved),
                before => self.load(id, version, before),
            };
            self.torrents
                .extend(saved.map(|saved| (id.to_owned(), saved)));
        }
    }

    fn load(&self, id: &str, version: (SystemTime, u64), old: Option<Saved>) -> Option<Saved> {
        let file = |kind: &str| bytes(&self.folder.join(format!("{id}.{kind}")), MAX_FILE);
        let resume = Resume::read(&file("fastresume")?)?;
        let (about, disk) = old.map_or((None, None), |o| (o.about, Some(o.disk)));
        // That never changes once it is there. Complete ones need only the name.
        let about = about.or_else(|| About::read(&file("torrent")?));
        let mut new = Disk::new(id, &resume, about.as_ref());
        // Another selection has other bytes.
        if let Some(old) = disk.filter(|old| old.total == new.total) {
            new.reserved |= old.reserved;
            new.looked = old.looked;
            new.speed = old.speed;
        }
        Some(Saved {
            version,
            resume,
            about,
            disk: new,
        })
    }
}

impl Saved {
    fn state(&mut self, id: &str, now: Instant) -> Torrent {
        let Self {
            resume,
            about,
            disk,
            ..
        } = self;
        let (mut done, mut speed, mut writes) = (None, None, false);
        if !resume.finished && about.is_some() {
            done = disk.read();
            writes = done.is_none() && disk.writes();
            if let (Some(done), false) = (done, resume.paused) {
                disk.speed.add(now, done);
                speed = disk.speed.get();
            }
            if resume.paused {
                disk.speed = Speed::default();
            }
        }
        let phase = match about {
            None => Phase::Metadata,
            Some(_) if resume.paused || speed.is_some() || writes => Phase::Downloading,
            Some(_) => Phase::Stalled,
        };
        let total = about.as_ref().map(|_| disk.total);
        let left = match (done, total, speed) {
            (Some(done), Some(total), Some(speed)) if speed >= 1. => {
                let left = total.saturating_sub(done) as f64 / speed;
                Some(Duration::from_secs(left.ceil() as u64))
            }
            _ => None,
        };
        let names = [
            resume.name.as_str(),
            about.as_ref().map_or("", |a| &a.name),
            id,
        ];
        let name = names.into_iter().find(|n| !n.is_empty());
        let path = about.as_ref().filter(|_| resume.finished);
        Torrent {
            download: Download {
                id: id.to_owned(),
                name: name.unwrap_or_default().to_owned(),
                phase,
                paused: resume.paused,
                done,
                total,
                speed,
                left,
                exact: false,
            },
            finished: Some(resume.finished),
            loaded: resume.loaded,
            completed: resume.completed,
            added: resume.added,
            path: path.and_then(|about| about.path(resume)),
        }
    }
}

/// What is used of a fastresume file.
#[derive(Debug, Default, PartialEq)]
struct Resume {
    name: String,
    paused: bool,
    finished: bool,
    loaded: u64,
    completed: u64,
    added: u64,
    /// Where the files are, and where they belong when they are complete.
    folder: PathBuf,
    target: PathBuf,
    /// Of each file. 0 is for one that the user does not want, and a missing one is normal.
    priorities: Vec<i64>,
    /// The names of all files, if one is not as in the torrent.
    renamed: Vec<String>,
    /// The space was taken before the download.
    reserved: bool,
}

impl Resume {
    fn read(data: &[u8]) -> Option<Self> {
        let all = Bencode::read(data)?;
        let number = |key| all.get(key).and_then(Bencode::number).unwrap_or(0);
        let text = |key| all.get(key).and_then(Bencode::text).unwrap_or_default();
        let list = |key| all.get(key).map(Bencode::list).unwrap_or_default();
        let name = Some(text("qBt-name")).filter(|n| !n.is_empty());
        Some(Self {
            name: name.unwrap_or_else(|| text("name")),
            // One that only waits for its turn is also managed.
            paused: number("paused") > 0 && number("auto_managed") == 0,
            finished: number("qBt-seedStatus") > 0,
            loaded: number("total_downloaded").try_into().unwrap_or(0),
            completed: number("completed_time").try_into().unwrap_or(0),
            added: number("added_time").try_into().unwrap_or(0),
            folder: text("save_path").into(),
            target: text("qBt-savePath").into(),
            priorities: list("file_priority")
                .iter()
                .map(|p| p.number().unwrap_or(1))
                .collect(),
            renamed: list("mapped_files")
                .iter()
                .map(|n| n.text().unwrap_or_default())
                .collect(),
            reserved: text("allocation") == "allocate" || text("allocation") == "full",
        })
    }

    fn wants(&self, file: usize) -> bool {
        self.priorities.get(file).is_none_or(|p| *p != 0)
    }
}

/// What is used of a torrent file.
#[derive(Debug, PartialEq)]
struct About {
    name: String,
    piece: u64,
    files: Vec<Entry>,
}

#[derive(Debug, PartialEq)]
struct Entry {
    /// With the name of the torrent in front.
    path: String,
    size: u64,
    /// It only fills a piece, and is on no disk.
    filler: bool,
}

impl About {
    fn read(data: &[u8]) -> Option<Self> {
        let all = Bencode::read(data)?;
        let info = all.get("info")?;
        // Old torrents have both, and then the plain one is in another code.
        let text = |of: &Bencode, key: &str| {
            let found = of.get(&format!("{key}.utf-8")).or_else(|| of.get(key));
            found.and_then(Bencode::text)
        };
        let size = |of: &Bencode| u64::try_from(of.get("length")?.number()?).ok();
        let name = text(info, "name").unwrap_or_default();
        let mut files = Vec::new();
        if let Some(list) = info.get("files") {
            for file in list.list() {
                let parts = file.get("path.utf-8").or_else(|| file.get("path"));
                let parts = parts?.list().iter().filter_map(Bencode::text);
                let parts: Vec<String> = [name.clone()].into_iter().chain(parts).collect();
                files.push(Entry {
                    path: parts.join("/"),
                    size: size(file)?,
                    filler: text(file, "attr").is_some_and(|a| a.contains('p')),
                });
            }
        } else if let Some(size) = size(info) {
            files.push(Entry {
                path: name.clone(),
                size,
                filler: false,
            });
        } else {
            tree(info.get("file tree")?, &name, &mut files)?;
            // One file has no folder.
            if let [file] = files.as_mut_slice()
                && file.path == format!("{name}/{name}")
            {
                file.path.clone_from(&name);
            }
        }
        // So that no sum of them is too much.
        let all = files
            .iter()
            .try_fold(0, |all: u64, f| all.checked_add(f.size));
        all.filter(|all| *all < 1 << 62)?;
        let piece = info.get("piece length")?.number()?;
        Some(Self {
            name,
            piece: u64::try_from(piece)
                .ok()
                .filter(|p| (1..1 << 62).contains(p))?,
            files,
        })
    }

    fn name_of<'a>(&'a self, file: usize, resume: &'a Resume) -> &'a str {
        let renamed = resume.renamed.get(file).filter(|n| !n.is_empty());
        let name = renamed.unwrap_or(&self.files[file].path);
        // As it is now, which the file need not know yet.
        name.strip_suffix(UNFINISHED).unwrap_or(name)
    }

    /// The bytes of all pieces that have something of a wanted file.
    fn total(&self, resume: &Resume) -> u64 {
        let all: u64 = self.files.iter().map(|f| f.size).sum();
        let (mut at, mut counted, mut total) = (0, 0, 0);
        for (i, file) in self.files.iter().enumerate() {
            let end = at + file.size;
            if resume.wants(i) && !file.filler && file.size > 0 {
                let first = (at / self.piece * self.piece).max(counted);
                let last = end.next_multiple_of(self.piece).min(all);
                total += last.saturating_sub(first);
                counted = counted.max(last);
            }
            at = end;
        }
        // Fillers are never downloaded.
        let (mut at, mut fillers) = (0_u64, 0);
        for (i, file) in self.files.iter().enumerate() {
            let before = i.checked_sub(1).is_some_and(|i| resume.wants(i));
            if file.filler && before && !at.is_multiple_of(self.piece) {
                fillers += file.size;
            }
            at += file.size;
        }
        total.saturating_sub(fillers)
    }

    /// Where the complete files are.
    fn path(&self, resume: &Resume) -> Option<PathBuf> {
        let mut names = (0..self.files.len()).map(|i| self.name_of(i, resume));
        let first = names.next()?;
        let root = match self.files.len() {
            1 => first,
            _ => {
                let root = first.split('/').next().filter(|r| r.len() < first.len());
                let same = |root: &&str| {
                    names.all(|n| n.strip_prefix(root).is_some_and(|n| n.starts_with('/')))
                };
                root.filter(same).unwrap_or("")
            }
        };
        let folders = [&resume.target, &resume.folder];
        let paths = folders.into_iter().filter(|f| f.is_absolute());
        paths.map(|f| f.join(root)).find(|p| p.exists())
    }
}

/// The files of a torrent of version 2, which are in folders in each other.
fn tree(folder: &Bencode, path: &str, files: &mut Vec<Entry>) -> Option<()> {
    let Bencode::Dictionary(entries) = folder else {
        return None;
    };
    for (name, entry) in entries {
        let path = format!("{path}/{}", String::from_utf8_lossy(name));
        match entry.get("").and_then(|file| file.get("length")) {
            Some(size) => files.push(Entry {
                path,
                size: size.number()?.try_into().ok()?,
                filler: false,
            }),
            None => tree(entry, &path, files)?,
        }
    }
    Some(())
}

/// The end of the name of each file that is not complete, if the user wants that.
const UNFINISHED: &str = ".!qB";

/// How much of a torrent is on the disk.
struct Disk {
    total: u64,
    /// The wanted files that are not complete.
    open: Vec<(PathBuf, u64)>,
    complete: u64,
    /// Here are the ends of pieces that belong to files that are not wanted.
    parts: PathBuf,
    /// The blocks say nothing.
    reserved: bool,
    looked: bool,
    speed: Speed,
}

impl Disk {
    fn new(id: &str, resume: &Resume, about: Option<&About>) -> Self {
        let mut open = Vec::new();
        if let Some(about) = about.filter(|_| !resume.finished) {
            for (i, file) in about.files.iter().enumerate() {
                if resume.wants(i) && !file.filler {
                    open.push((resume.folder.join(about.name_of(i, resume)), file.size));
                }
            }
        }
        Self {
            total: about.map_or(0, |a| a.total(resume)),
            open,
            complete: 0,
            parts: resume.folder.join(format!(".{id}.parts")),
            reserved: resume.reserved,
            looked: false,
            speed: Speed::default(),
        }
    }

    fn read(&mut self) -> Option<u64> {
        // All of it before the first byte came: it was there before, or the space is reserved.
        if !std::mem::replace(&mut self.looked, true) {
            let full = self.open.iter().all(|(path, size)| blocks(path) >= *size);
            self.reserved |= full && self.total > 0;
        }
        if self.reserved {
            return None;
        }
        let mut done = 0;
        self.open.retain(|(path, size)| {
            let has = blocks(path).min(*size);
            if has == *size {
                self.complete += size;
            } else {
                done += has;
            }
            has < *size
        });
        done += self.complete;
        if done < self.total {
            // No more than what the files lack in the end.
            let rest = self.open.iter().map(|(_, size)| size).sum::<u64>() + self.complete;
            let parts = blocks(&self.parts);
            done += parts.min(self.total.saturating_sub(rest));
        }
        Some(done.min(self.total))
    }

    /// Whether something was written just now.
    fn writes(&self) -> bool {
        self.open.iter().any(|(path, _)| {
            let time = on_disk(path).and_then(|m| m.modified().ok());
            let age = time.and_then(|t| SystemTime::now().duration_since(t).ok());
            age.is_some_and(|age| age < WINDOW)
        })
    }
}

fn on_disk(path: &Path) -> Option<fs::Metadata> {
    fs::metadata(path).ok().or_else(|| {
        let mut path = path.to_owned().into_os_string();
        path.push(UNFINISHED);
        fs::metadata(path).ok()
    })
}

/// The bytes that a file really has. Also those that the kernel did not write yet.
fn blocks(path: &Path) -> u64 {
    on_disk(path).map_or(0, |m| m.blocks() * 512)
}

/// What was there at each look.
#[derive(Default)]
struct Speed(VecDeque<(Instant, u64)>);

impl Speed {
    fn add(&mut self, now: Instant, bytes: u64) {
        // It was checked again and lost something.
        if self.0.back().is_some_and(|&(_, old)| bytes < old) {
            self.0.clear();
        }
        self.0.push_back((now, bytes));
        // The time before it began does not count.
        while self.0.len() > 2
            && (self.0[0].1 == self.0[1].1 || now.duration_since(self.0[1].0) >= WINDOW)
        {
            self.0.pop_front();
        }
    }

    /// `None` if nothing came.
    fn get(&self) -> Option<f64> {
        let (&(from, old), &(to, new)) = (self.0.front()?, self.0.back()?);
        let time = to.duration_since(from).as_secs_f64();
        (new > old && time > 0.).then(|| (new - old) as f64 / time)
    }
}

/// The format of torrents.
#[derive(Debug, PartialEq)]
enum Bencode<'a> {
    Number(i64),
    Bytes(&'a [u8]),
    List(Vec<Bencode<'a>>),
    Dictionary(Vec<(&'a [u8], Bencode<'a>)>),
}

impl<'a> Bencode<'a> {
    fn read(mut data: &'a [u8]) -> Option<Self> {
        Self::next(&mut data, 0)
    }

    fn next(data: &mut &'a [u8], depth: usize) -> Option<Self> {
        // The limit of qBittorrent too.
        if depth > 100 {
            return None;
        }
        let end = |data: &mut &'a [u8]| {
            let rest = data.strip_prefix(b"e")?;
            *data = rest;
            Some(())
        };
        match *data.first()? {
            b'i' => {
                *data = &data[1..];
                Some(Self::Number(until(data, b'e')?))
            }
            b'l' => {
                *data = &data[1..];
                let mut all = Vec::new();
                while end(data).is_none() {
                    all.push(Self::next(data, depth + 1)?);
                }
                Some(Self::List(all))
            }
            b'd' => {
                *data = &data[1..];
                let mut all = Vec::new();
                while end(data).is_none() {
                    let Self::Bytes(key) = Self::next(data, depth + 1)? else {
                        return None;
                    };
                    all.push((key, Self::next(data, depth + 1)?));
                }
                Some(Self::Dictionary(all))
            }
            _ => {
                let size = usize::try_from(until(data, b':')?).ok()?;
                let (bytes, rest) = data.split_at_checked(size)?;
                *data = rest;
                Some(Self::Bytes(bytes))
            }
        }
    }

    fn get(&self, key: &str) -> Option<&Self> {
        let Self::Dictionary(all) = self else {
            return None;
        };
        let found = all.iter().find(|(k, _)| *k == key.as_bytes());
        found.map(|(_, value)| value)
    }

    fn number(&self) -> Option<i64> {
        match self {
            Self::Number(number) => Some(*number),
            _ => None,
        }
    }

    fn text(&self) -> Option<String> {
        match self {
            Self::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        }
    }

    fn list(&self) -> &[Self] {
        match self {
            Self::List(list) => list,
            _ => &[],
        }
    }
}

/// The number before a sign, and steps over both.
fn until(data: &mut &[u8], sign: u8) -> Option<i64> {
    let end = data.iter().take(24).position(|b| *b == sign)?;
    let number = str::from_utf8(&data[..end]).ok()?.parse().ok()?;
    *data = &data[end + 1..];
    Some(number)
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs())
}

fn bytes(path: &Path, most: u64) -> Option<Vec<u8>> {
    let mut all = Vec::new();
    let file = File::open(path).ok()?;
    file.take(most).read_to_end(&mut all).ok()?;
    Some(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::TcpListener,
        os::unix::fs::FileExt,
        sync::{
            Arc, Mutex,
            mpsc::{Receiver, RecvTimeoutError, channel},
        },
    };

    const ID: &str = "0123456789abcdef0123456789abcdef01234567";
    const LONG: Duration = Duration::from_secs(10);

    /// A home with qBittorrent in it, which is removed at the end.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            let home = std::env::temp_dir().join(format!("linux-island-torrents-{name}-{id}"));
            let _ = fs::remove_dir_all(&home);
            fs::create_dir_all(home.join("down")).unwrap();
            Self(home.canonicalize().unwrap())
        }
        fn place(&self) -> Place {
            Place::new(&self.0.join("config"), &self.0.join("data"))
        }
        /// As qBittorrent does it: a new file takes the place of the old one.
        fn write(&self, path: &Path, content: &[u8]) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let new = self.0.join("new");
            fs::write(&new, content).unwrap();
            fs::rename(new, path).unwrap();
        }
        fn settings(&self, text: &str) {
            let path = self.place().config.join("qBittorrent.conf");
            self.write(&path, text.as_bytes());
        }
        fn save(&self, kind: &str, content: &str) {
            let path = self.place().backup.join(format!("{ID}.{kind}"));
            self.write(&path, content.as_bytes());
        }
        /// `more` has to begin after "q" and end before "save_path".
        fn resume(&self, finished: u8, loaded: u64, more: &str) {
            let down = self.0.join("down");
            let down = down.to_str().unwrap();
            self.save(
                "fastresume",
                &format!(
                    "d10:added_timei5e12:auto_managedi1e14:completed_timei{}e6:pausedi0e\
                     14:qBt-seedStatusi{finished}e{more}9:save_path{}:{down}\
                     16:total_downloadedi{loaded}ee",
                    if finished == 1 { u32::MAX } else { 0 },
                    down.len()
                ),
            );
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const ONE: &str = "d4:infod6:lengthi1048576e4:name5:a.bin12:piece lengthi262144eee";

    type Answer = (u16, &'static str, String);

    /// Gives one answer after the other, and the last one again and again. It keeps the requests.
    fn server(answers: Vec<Answer>) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let kept = requests.clone();
        thread::spawn(move || {
            // qBittorrent leaves them open.
            let mut open = Vec::new();
            for (i, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let size = stream.read(&mut request).unwrap();
                let text = String::from_utf8_lossy(&request[..size]).into_owned();
                kept.lock().unwrap().push(text);
                let (status, head, body) = &answers[i.min(answers.len() - 1)];
                let size = body.len();
                let _ = stream.write_all(
                    format!("HTTP/1.1 {status} x\r\n{head}content-length: {size}\r\n\r\n{body}")
                        .as_bytes(),
                );
                open.push(stream);
            }
        });
        (port, requests)
    }

    fn on(port: u16) -> String {
        format!("[WebUI]\nEnabled=true\nPort={port}\n")
    }

    fn json(state: &str, completed: u64, more: &str) -> String {
        format!(
            r#""{ID}":{{"name":"A","state":"{state}","size":100,"total_size":200,
            "completed":{completed},"amount_left":{},"downloaded":{completed},"added_on":7,
            "dlspeed":10,"eta":5,"completion_on":-1{more}}}"#,
            100 - completed
        )
    }

    fn full(torrents: &str) -> Answer {
        let body = format!(r#"{{"rid":1,"full_update":true,"torrents":{{{torrents}}}}}"#);
        (200, "", body)
    }

    /// A service with a process that ends when the pipe is dropped.
    fn run(home: &Home) -> (Handle, Receiver<Event>, PipeWriter) {
        let (process, end) = pipe().unwrap();
        let process = Mutex::new(Some(OwnedFd::from(process)));
        let (sender, events) = channel();
        let handle = start_at(
            vec![home.place()],
            None,
            move || process.lock().unwrap().take(),
            move |event| sender.send(event).is_ok(),
        );
        (handle.unwrap(), events, end)
    }

    /// The next state that is as wanted.
    fn until_state(events: &Receiver<Event>, wanted: impl Fn(&[Download]) -> bool) {
        loop {
            match events.recv_timeout(LONG).unwrap() {
                Event::State(state) if wanted(&state) => return,
                Event::State(_) => {}
                event => panic!("{event:?}"),
            }
        }
    }

    fn of(state: &str) -> Torrent {
        let all: Value = serde_json::from_str(&format!("{{{}}}", json(state, 40, ""))).unwrap();
        of_web(ID, all[ID].as_object().unwrap())
    }

    #[test]
    fn finds_the_web_api() {
        let home = Home::new("settings");
        let config = home.place().config;
        let read = |text: &str| {
            home.settings(text);
            Access::read(&config, None).map(|a| a.address.to_string())
        };
        assert_eq!(Access::read(&config, None).map(|a| a.address), None);
        assert_eq!(read("[Preferences]\nWebUI\\Port=1\n"), None);
        let old = "[Preferences]\nWebUI\\Enabled=true\nWebUI\\Address=*\n";
        assert_eq!(read(old).unwrap(), "127.0.0.1:8080");
        let both = format!("{old}WebUI\\Port=1\n[WebUI]\nEnabled=true\nPort=2\n");
        assert_eq!(read(&both).unwrap(), "127.0.0.1:2");
        let on = "[WebUI]\nEnabled=true\nAddress=";
        assert_eq!(read(&format!("{on}::1")).unwrap(), "[::1]:8080");
        assert_eq!(read(&format!("{on}0.0.0.0")).unwrap(), "127.0.0.1:8080");
        assert_eq!(read(&format!("{on}192.168.1.2")), None);
        assert_eq!(read(&format!("{on}*\nHTTPS\\Enabled=true")), None);

        let key = home.0.join("key");
        for (text, wanted) in [
            (" qbt_abc\n", Some("qbt_abc")),
            ("a\nb", None),
            ("\n", None),
        ] {
            fs::write(&key, text).unwrap();
            home.settings(on);
            let access = Access::read(&config, Some(&key)).unwrap();
            assert_eq!(access.key.as_deref(), wanted);
        }
    }

    /// The states of 4.6 and 5.3.
    #[test]
    fn knows_the_states() {
        for (state, phase, paused) in [
            ("metaDL", Phase::Metadata, false),
            ("downloading", Phase::Downloading, false),
            ("forcedDL", Phase::Downloading, false),
            ("stalledDL", Phase::Stalled, false),
            ("queuedDL", Phase::Queued, false),
            ("checkingDL", Phase::Checking, false),
            ("pausedDL", Phase::Downloading, true),
            ("stoppedDL", Phase::Downloading, true),
            ("moving", Phase::Moving, false),
            ("error", Phase::Failed, false),
        ] {
            let torrent = of(state);
            let found = (torrent.download.phase, torrent.download.paused);
            assert_eq!(found, (phase, paused), "{state}");
            assert_eq!(torrent.finished, Some(false), "{state}");
            let loads = state == "downloading" || state == "forcedDL";
            assert_eq!(torrent.download.speed.is_some(), loads, "{state}");
            assert_eq!(torrent.download.left.is_some(), loads, "{state}");
        }
        for state in [
            "uploading",
            "stalledUP",
            "pausedUP",
            "stoppedUP",
            "forcedUP",
        ] {
            assert_eq!(of(state).finished, Some(true), "{state}");
        }
        assert_eq!(of("checkingResumeData").finished, None);
        assert_eq!(of("downloading").download.progress(), Some(0.4));
        let Value::Object(magnet) = serde_json::json!({"state": "stoppedDL", "name": "", "size": 0,
            "total_size": -1, "completed": 0, "eta": NEVER})
        else {
            unreachable!()
        };
        let magnet = of_web(ID, &magnet).download;
        assert_eq!((magnet.phase, magnet.paused), (Phase::Metadata, true));
        assert_eq!((magnet.done, magnet.total), (None, None));
        assert_eq!(magnet.name, ID);
    }

    #[test]
    fn keeps_a_session() {
        let first = full(&json("downloading", 10, ""));
        let cookie = "Set-Cookie: QBT_SID_1=abc; HttpOnly; path=/\r\n";
        let (port, requests) = server(vec![
            (200, cookie, first.2),
            (
                200,
                "",
                format!(r#"{{"rid":2,"torrents":{{"{ID}":{{"completed":30}}}}}}"#),
            ),
            (
                200,
                "",
                format!(r#"{{"rid":3,"torrents_removed":["{ID}"]}}"#),
            ),
            (200, "", "{".into()),
            (403, "", "Forbidden".into()),
        ]);
        let mut web = Web::new(Access {
            address: (Ipv4Addr::LOCALHOST, port).into(),
            key: None,
        });
        assert_eq!(web.read().ok().unwrap()[0].download.done, Some(10));
        let next = web.read().ok().unwrap();
        assert_eq!(next[0].download.done, Some(30));
        assert_eq!(next[0].download.name, "A");
        assert!(web.read().ok().unwrap().is_empty());
        assert_eq!(web.read().err(), Some(Problem::Away));
        assert_eq!(web.read().err(), Some(Problem::Refused));
        let requests = requests.lock().unwrap();
        assert!(requests[0].starts_with("GET /api/v2/sync/maindata?rid=0 HTTP/1.1\r\n"));
        assert!(!requests[0].contains("Cookie"));
        assert!(
            requests[1].contains("rid=1 ") && requests[1].contains("Cookie: QBT_SID_1=abc\r\n")
        );
        assert!(requests[2].contains("rid=2 "));
    }

    #[test]
    fn follows_the_web_api() {
        let home = Home::new("web");
        let (port, _) = server(vec![
            full(&json("downloading", 10, "")),
            full(&json("downloading", 60, "")),
            full(&json("stalledUP", 100, r#","completion_on":9"#)),
        ]);
        home.settings(&on(port));
        let (_handle, events, end) = run(&home);
        until_state(&events, |s| s[0].done == Some(10) && s[0].exact);
        until_state(&events, |s| s[0].done == Some(60));
        let done = Event::Done {
            id: ID.into(),
            name: "A".into(),
            path: None,
        };
        assert_eq!(events.recv_timeout(LONG), Ok(done));
        assert_eq!(events.recv_timeout(LONG), Ok(Event::State(Vec::new())));
        drop(end);
    }

    #[test]
    fn follows_the_disk_if_it_may_not_ask() {
        let home = Home::new("disk");
        let (port, requests) = server(vec![(403, "", "Forbidden".into())]);
        home.settings(&on(port));
        home.save("torrent", ONE);
        home.resume(0, 0, "");
        let (handle, events, end) = run(&home);
        assert_eq!(events.recv_timeout(LONG), Ok(Event::NeedsPermission));
        until_state(&events, |s| {
            s[0].done == Some(0) && s[0].phase == Phase::Stalled && !s[0].exact
        });
        let file = File::create(home.0.join("down/a.bin.!qB")).unwrap();
        file.set_len(1 << 20).unwrap();
        // Not at the start, as the pieces come in any order.
        file.write_all_at(&[1; 1 << 18], 1 << 19).unwrap();
        until_state(&events, |s| {
            s[0].progress() == Some(0.25) && s[0].speed.is_some() && s[0].left.is_some()
        });
        fs::rename(home.0.join("down/a.bin.!qB"), home.0.join("down/a.bin")).unwrap();
        home.resume(1, 1 << 20, "");
        let done = loop {
            match events.recv_timeout(LONG).unwrap() {
                Event::State(state) => assert!(!state.is_empty()),
                event => break event,
            }
        };
        let path = Some(home.0.join("down/a.bin"));
        assert!(matches!(done, Event::Done { name, path: p, .. } if name == "a.bin" && p == path));
        assert_eq!(events.recv_timeout(LONG), Ok(Event::State(Vec::new())));
        // Nothing changed that could make it allowed.
        assert_eq!(requests.lock().unwrap().len(), 1);
        drop(end);
        drop(handle);
        assert_eq!(
            events.recv_timeout(LONG),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn waits_for_the_first_start_and_ends() {
        let home = Home::new("first");
        let (_handle, events, end) = run(&home);
        assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
        home.settings("[WebUI]\nEnabled=false\n");
        // A magnet link, so there is no torrent file.
        home.resume(0, 0, "");
        until_state(&events, |s| {
            s.first()
                .is_some_and(|d| d.phase == Phase::Metadata && d.total.is_none())
        });
        drop(end);
        assert_eq!(events.recv_timeout(LONG), Ok(Event::State(Vec::new())));
    }

    #[test]
    fn tells_what_just_finished() {
        let mut history = History {
            began: 100,
            ..History::default()
        };
        let mut add = |finished, loaded, completed| {
            let torrent = Torrent {
                finished,
                loaded,
                completed,
                ..of("downloading")
            };
            let (state, done) = history.add(vec![torrent]);
            (state.len(), done.len())
        };
        // Loaded late, and complete for long.
        assert_eq!(add(None, 0, 0), (0, 0));
        assert_eq!(add(Some(true), 50, 90), (0, 0));
        // More files are wanted now.
        assert_eq!(add(Some(false), 50, 90), (1, 0));
        assert_eq!(add(Some(false), 70, 90), (1, 0));
        // To another folder first.
        assert_eq!(add(None, 80, 110), (1, 0));
        assert_eq!(add(Some(true), 80, 110), (0, 1));
        assert_eq!(add(Some(true), 80, 110), (0, 0));
        // Checked again, and all was there.
        assert_eq!(add(Some(false), 80, 110), (1, 0));
        assert_eq!(add(Some(true), 80, 120), (0, 0));

        let small = |loaded| Torrent {
            finished: Some(true),
            loaded,
            completed: 100,
            ..of("uploading")
        };
        let mut history = History {
            began: 100,
            ..History::default()
        };
        assert_eq!(history.add(vec![small(5)]).1.len(), 1);
        history.seen.clear();
        assert_eq!(history.add(vec![small(0)]).1.len(), 0);
    }

    #[test]
    fn sorts_them() {
        let torrent = |id: &str, state: &str, added| {
            let mut torrent = of(state);
            torrent.download.id = id.into();
            torrent.added = added;
            torrent
        };
        let (state, _) = History::default().add(vec![
            torrent("paused", "stoppedDL", 9),
            torrent("old", "downloading", 1),
            torrent("waits", "queuedDL", 8),
            torrent("new", "downloading", 2),
        ]);
        let ids: Vec<_> = state.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["new", "old", "waits", "paused"]);
    }

    /// As in a run of 5.3.1, which said 31345682 for all and 22694930 without the second one.
    #[test]
    fn counts_whole_pieces() {
        let torrent = "d4:infod5:filesl\
            d6:lengthi10000001e4:pathl5:a.binee\
            d6:lengthi9000003e4:pathl5:b.binee\
            d6:lengthi12345678e4:pathl5:c.bineee\
            4:name4:many12:piece lengthi262144eee";
        let about = About::read(torrent.as_bytes()).unwrap();
        let wants = |priorities: &[i64]| Resume {
            priorities: priorities.to_vec(),
            ..Resume::default()
        };
        assert_eq!(about.total(&wants(&[])), 31_345_682);
        assert_eq!(about.total(&wants(&[1, 0, 1])), 22_694_930);
        assert_eq!(about.total(&wants(&[0, 0, 0])), 0);
        assert_eq!(about.name_of(2, &Resume::default()), "many/c.bin");
        let renamed = Resume {
            renamed: vec!["x/a.bin.!qB".into()],
            ..Resume::default()
        };
        assert_eq!(about.name_of(0, &renamed), "x/a.bin");

        // A filler up to the end of the piece.
        let filled = "d4:infod5:filesl\
            d6:lengthi10e4:pathl1:aee\
            d4:attr1:p6:lengthi6e4:pathl4:.pad1:6ee\
            d6:lengthi10e4:pathl1:beee\
            4:name1:n12:piece lengthi16eee";
        let about = About::read(filled.as_bytes()).unwrap();
        assert_eq!(about.total(&wants(&[])), 20);
        assert_eq!(about.total(&wants(&[1, 1, 0])), 10);
    }

    #[test]
    fn reads_the_second_version() {
        let tree = |tree: &str| {
            let text = format!("d4:infod9:file tree{tree}4:name1:n12:piece lengthi16eee");
            let about = About::read(text.as_bytes()).unwrap();
            let files = about.files.into_iter().map(|f| (f.path, f.size));
            files.collect::<Vec<_>>()
        };
        assert_eq!(tree("d1:nd0:d6:lengthi5eeee"), [("n".into(), 5)]);
        assert_eq!(
            tree("d1:ad0:d6:lengthi5eee1:dd1:bd0:d6:lengthi7eeeee"),
            [("n/a".into(), 5), ("n/d/b".into(), 7)]
        );
    }

    #[test]
    fn refuses_broken_files() {
        for text in [
            "",
            "i5",
            "i5x",
            "5:abc",
            "-1:",
            "l",
            "d1:a",
            "di1ei1ee",
            "99999999999999999999:",
        ] {
            assert_eq!(Bencode::read(text.as_bytes()), None, "{text}");
        }
        assert_eq!(Bencode::read("l".repeat(1 << 20).as_bytes()), None);
        assert_eq!(About::read(b"d4:infod6:lengthi5e4:name1:aee"), None);
        assert!(About::read(b"d4:infod6:lengthi5e4:name1:a12:piece lengthi0eee").is_none());
    }

    #[test]
    fn says_nothing_about_reserved_space() {
        let home = Home::new("reserved");
        home.save("torrent", ONE);
        home.resume(0, 0, "");
        fs::write(home.0.join("down/a.bin"), vec![1; 1 << 20]).unwrap();
        let mut files = Files::new(home.place().backup);
        let torrent = files.read().remove(0).download;
        assert_eq!((torrent.done, torrent.speed), (None, None));
        assert_eq!(torrent.total, Some(1 << 20));
        // It was written just now.
        assert_eq!(torrent.phase, Phase::Downloading);
        let file = File::options().write(true).open(home.0.join("down/a.bin"));
        file.unwrap().set_modified(UNIX_EPOCH).unwrap();
        assert_eq!(files.read()[0].download.phase, Phase::Stalled);
    }

    #[test]
    fn measures_the_speed() {
        let start = Instant::now();
        let mut speed = Speed::default();
        let mut add = |second, bytes| {
            speed.add(start + Duration::from_secs(second), bytes);
            speed.get()
        };
        assert_eq!(add(0, 0), None);
        assert_eq!(add(5, 0), None);
        assert_eq!(add(6, 100), Some(100.));
        assert_eq!(add(8, 300), Some(100.));
        // It stops.
        assert_eq!(add(15, 300), Some(300. / 10.));
        assert_eq!(add(30, 300), None);
    }
}
