//! What web browsers download right now.
//!
//! They tell nobody, but they write files:
//!
//! - Chromium writes NAME.crdownload, or "Unconfirmed 123456.crdownload" until it knows that the
//!   file is safe, and gives it the final name at the end. The rest is in its database of
//!   downloads in progress, PROFILE/shared_proto_db, and is written at once for a new download,
//!   another path and a pause. History gets a download only when it is over.
//! - Firefox writes NAME.RANDOM.EXTENSION.part and gives it the final name at the end. The rest
//!   is in PROFILE/downloads.json 1.5 seconds after a change.
//!
//! So the size of the file says what is done, its new name says that it is finished, and the
//! browser's own files say the rest. All of it was read from the source of Chromium 159 and
//! Firefox 162 and seen with Brave 1.101 and Firefox 162. Nothing is ever locked or written.
//! Private windows are in neither file, and a browser that runs as another user hides them: then
//! only the file itself is left, without a total and maybe without a name.
//!
//! One thread sleeps until something changes, and looks once a second only while bytes arrive.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    ffi::OsStr,
    fs::{self, File},
    io::{PipeReader, PipeWriter, Read, Seek, SeekFrom, pipe},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, FromRawFd, OwnedFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::inotify::{self, ReadFlags, WatchFlags},
    io::Errno,
};

const TICK: Duration = Duration::from_secs(1);
/// The new file and what the browser writes about it come together.
const TOGETHER: Duration = Duration::from_millis(100);
/// Without new bytes for this long, it is checked whether the browser still has the file open.
const QUIET: Duration = Duration::from_secs(3);
/// Without new bytes for this long, nothing is looked at until there are some.
const STILL: Duration = Duration::from_secs(10);
/// How far back the speed looks, in seconds.
const WINDOW: f64 = 8.;
/// A log of Chromium's database starts again at 4 MB.
const MAX_LOG: u64 = 32 << 20;
const MAX_TEXT: u64 = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Chromium,
    Firefox,
}

/// A browser that is supported.
#[derive(Debug, PartialEq, Eq)]
pub struct Browser {
    /// Never changes, so it can be used in the settings.
    pub id: &'static str,
    pub name: &'static str,
    /// Of its windows. Those with a dot are also its names as a Flatpak.
    pub app_ids: &'static [&'static str],
    /// With its profiles, in `$XDG_CONFIG_HOME` or with "~/" in the home folder. A Flatpak has
    /// the same ones in a folder of its own.
    pub folders: &'static [&'static str],
    /// The ends of the paths of its program.
    programs: &'static [&'static str],
    kind: Kind,
}

pub const BROWSERS: &[Browser] = &[
    Browser {
        id: "brave",
        name: "Brave",
        app_ids: &[
            "brave-browser",
            "brave-browser-beta",
            "brave-browser-dev",
            "brave-browser-nightly",
            "brave-origin",
            "brave-origin-beta",
            "brave-origin-dev",
            "brave-origin-nightly",
            "brave",
            "com.brave.Browser",
        ],
        folders: &[
            "BraveSoftware/Brave-Browser",
            "BraveSoftware/Brave-Browser-Beta",
            "BraveSoftware/Brave-Browser-Dev",
            "BraveSoftware/Brave-Browser-Nightly",
            "BraveSoftware/Brave-Origin",
            "BraveSoftware/Brave-Origin-Beta",
            "BraveSoftware/Brave-Origin-Dev",
            "BraveSoftware/Brave-Origin-Nightly",
        ],
        programs: &["brave"],
        kind: Kind::Chromium,
    },
    Browser {
        id: "chrome",
        name: "Google Chrome",
        app_ids: &[
            "google-chrome",
            "google-chrome-beta",
            "google-chrome-unstable",
            "google-chrome-canary",
            "com.google.Chrome",
        ],
        folders: &[
            "google-chrome",
            "google-chrome-beta",
            "google-chrome-unstable",
            "google-chrome-canary",
        ],
        programs: &[
            "google/chrome/chrome",
            "google/chrome-beta/chrome",
            "google/chrome-unstable/chrome",
            "google/chrome-canary/chrome",
        ],
        kind: Kind::Chromium,
    },
    Browser {
        id: "chromium",
        name: "Chromium",
        app_ids: &[
            "chromium-browser",
            "chromium",
            "org.chromium.Chromium",
            "io.github.ungoogled_software.ungoogled_chromium",
        ],
        folders: &["chromium", "~/snap/chromium/common/chromium"],
        programs: &["chromium", "chromium-browser", "chromium/chrome"],
        kind: Kind::Chromium,
    },
    Browser {
        id: "edge",
        name: "Microsoft Edge",
        app_ids: &[
            "microsoft-edge",
            "microsoft-edge-beta",
            "microsoft-edge-dev",
            "com.microsoft.Edge",
        ],
        folders: &[
            "microsoft-edge",
            "microsoft-edge-beta",
            "microsoft-edge-dev",
        ],
        programs: &["msedge"],
        kind: Kind::Chromium,
    },
    Browser {
        id: "vivaldi",
        name: "Vivaldi",
        app_ids: &[
            "vivaldi-stable",
            "vivaldi-snapshot",
            "vivaldi",
            "Vivaldi-flatpak",
            "com.vivaldi.Vivaldi",
        ],
        folders: &["vivaldi", "vivaldi-snapshot"],
        programs: &["vivaldi-bin"],
        kind: Kind::Chromium,
    },
    Browser {
        id: "opera",
        name: "Opera",
        app_ids: &[
            "opera",
            "Opera",
            "opera-beta",
            "opera-developer",
            "com.opera.Opera",
        ],
        folders: &["opera", "opera-beta", "opera-developer"],
        programs: &["opera", "opera-beta", "opera-developer"],
        kind: Kind::Chromium,
    },
    Browser {
        id: "helium",
        name: "Helium",
        app_ids: &["helium"],
        folders: &["net.imput.helium"],
        programs: &["helium"],
        kind: Kind::Chromium,
    },
    Browser {
        id: "firefox",
        name: "Firefox",
        app_ids: &[
            "firefox",
            "firefox-esr",
            "firefox-beta",
            "firefox-nightly",
            "firefox-devedition",
            "firefox-developer-edition",
            "org.mozilla.firefox",
        ],
        folders: &[
            "~/.mozilla/firefox",
            "mozilla/firefox",
            "~/snap/firefox/common/.mozilla/firefox",
        ],
        programs: &["firefox", "firefox-bin", "firefox-esr"],
        kind: Kind::Firefox,
    },
    Browser {
        id: "librewolf",
        name: "LibreWolf",
        app_ids: &["librewolf", "LibreWolf", "io.gitlab.librewolf-community"],
        folders: &["~/.librewolf", "librewolf/librewolf", "librewolf"],
        programs: &["librewolf", "librewolf-bin"],
        kind: Kind::Firefox,
    },
    Browser {
        id: "zen",
        name: "Zen",
        app_ids: &[
            "zen",
            "zen-beta",
            "zen-twilight",
            "app.zen_browser.zen",
            "io.github.zen_browser.zen",
        ],
        folders: &["~/.zen", "zen"],
        programs: &["zen", "zen-bin", "zen-beta", "zen-twilight"],
        kind: Kind::Firefox,
    },
    Browser {
        id: "waterfox",
        name: "Waterfox",
        app_ids: &["waterfox", "net.waterfox.waterfox"],
        folders: &["~/.waterfox", "waterfox"],
        programs: &["waterfox", "waterfox-bin"],
        kind: Kind::Firefox,
    },
    Browser {
        id: "floorp",
        name: "Floorp",
        app_ids: &["floorp", "one.ablaze.floorp"],
        folders: &["~/.floorp", "floorp"],
        programs: &["floorp", "floorp-bin"],
        kind: Kind::Firefox,
    },
];

impl Browser {
    pub fn by_id(id: &str) -> Option<&'static Self> {
        BROWSERS.iter().find(|b| b.id == id)
    }

    /// The one of a running program.
    fn by_program(path: &Path) -> Option<&'static Self> {
        let name = path.file_name()?.to_str()?;
        // NixOS has the program as ".NAME-wrapped" next to a script.
        let name = name.strip_prefix('.').unwrap_or(name);
        let path = path.with_file_name(name.strip_suffix("-wrapped").unwrap_or(name));
        BROWSERS
            .iter()
            .find(|b| b.programs.iter().any(|p| path.ends_with(p)))
    }

    fn places(&self, home: &Path, config: &Path) -> Vec<PathBuf> {
        let place = |home: &Path, config: &Path, folder: &str| match folder.strip_prefix("~/") {
            Some(folder) => home.join(folder),
            None => config.join(folder),
        };
        let mut all: Vec<_> = self
            .folders
            .iter()
            .map(|f| place(home, config, f))
            .collect();
        for id in self.app_ids.iter().filter(|id| id.contains('.')) {
            let own = home.join(".var/app").join(id);
            let config = own.join("config");
            all.extend(self.folders.iter().map(|f| place(&own, &config, f)));
        }
        all
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    /// Stays the same until the download is over.
    pub id: u64,
    /// The final one. Empty if it is not known yet, or not at all.
    pub name: String,
    /// Where the file will be, or the unfinished file if that is not known.
    pub path: PathBuf,
    /// The id of a `Browser`.
    pub browser: &'static str,
    pub done: u64,
    pub total: Option<u64>,
    /// Bytes per second, while some arrive.
    pub speed: Option<f64>,
    pub left: Option<Duration>,
    /// By the user. If the browser cannot be asked: nothing has arrived for a while.
    pub paused: bool,
}

impl Download {
    /// 0 to 1.
    pub fn progress(&self) -> Option<f64> {
        let total = self.total.filter(|&t| t > 0)?;
        Some((self.done as f64 / total as f64).min(1.))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// All that are not over, the newest first.
    State(Vec<Download>),
    /// Just now, and before the state that no longer has it. Not if it was cancelled.
    Done {
        id: u64,
        name: String,
        path: PathBuf,
        /// The id of a `Browser`.
        browser: &'static str,
    },
}

/// Ends the thread when dropped.
pub struct Handle {
    _stop: PipeWriter,
}

/// Calls `changed` in a thread for each event, until it returns `false`. The first one comes with
/// the first download.
pub fn start(changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let folder = |name| {
        let path = std::env::var_os(name).map(PathBuf::from);
        path.filter(|p| p.is_absolute())
    };
    let home = folder("HOME").context("HOME is not set")?;
    let config = folder("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    start_at(home, config, processes, changed)
}

fn start_at(
    home: PathBuf,
    config: PathBuf,
    processes: impl Fn() -> Vec<Process> + Send + 'static,
    changed: impl Fn(Event) -> bool + Send + 'static,
) -> Result<Handle> {
    let (stop, writer) = pipe()?;
    let watch = Watch::new()?;
    thread::Builder::new()
        .name("browser".into())
        .spawn(move || {
            let mut service = Service {
                home,
                config,
                processes: Box::new(processes),
                changed: Box::new(changed),
                watch,
                profiles: Vec::new(),
                items: Vec::new(),
                resting: BTreeSet::new(),
                started: 0,
                last: Vec::new(),
                alive: true,
            };
            if let Err(e) = service.run(&stop) {
                eprintln!("no downloads of browsers: {e:#}");
            }
        })?;
    Ok(Handle { _stop: writer })
}

struct Service {
    home: PathBuf,
    config: PathBuf,
    /// The browsers that run.
    processes: Box<dyn Fn() -> Vec<Process> + Send>,
    changed: Box<dyn Fn(Event) -> bool + Send>,
    watch: Watch,
    profiles: Vec<Profile>,
    items: Vec<Item>,
    /// Unfinished files that nobody downloads now.
    resting: BTreeSet<PathBuf>,
    /// Counts the downloads.
    started: u64,
    last: Vec<Download>,
    alive: bool,
}

/// A download that is not over.
struct Item {
    id: u64,
    path: PathBuf,
    /// Of the file, which stays the same with another name.
    number: (u64, u64),
    browser: &'static Browser,
    process: Process,
    /// It ends with the process.
    end: OwnedFd,
    done: u64,
    /// When the last bytes came.
    grown: Instant,
    speed: Speed,
}

impl Service {
    fn run(&mut self, stop: &PipeReader) -> Result<()> {
        self.find_profiles();
        for folder in folders(&self.home, &self.config) {
            self.watch.folder(&folder);
        }
        let mut news = self.list();
        loop {
            self.look(&mut news);
            if !self.alive || !self.wait(stop, &mut news)? {
                return Ok(());
            }
        }
    }

    /// The unfinished files that are there. They can be old.
    fn list(&self) -> News {
        let folders = self.watch.targets.values().filter_map(|t| match t {
            Target::Folder(folder) => Some(folder),
            _ => None,
        });
        let files = folders.filter_map(|f| f.read_dir().ok()).flatten();
        let paths = files.flatten().map(|f| f.path());
        News {
            found: paths.filter(|p| partial(p).is_some()).collect(),
            ..News::default()
        }
    }

    fn find_profiles(&mut self) {
        for browser in BROWSERS {
            for place in browser.places(&self.home, &self.config) {
                for (path, downloads) in profiles(browser.kind, &place) {
                    if self.profiles.iter().any(|p| p.path == path) {
                        continue;
                    }
                    let folder = match browser.kind {
                        Kind::Chromium => path.join(DATABASE),
                        Kind::Firefox => path.clone(),
                    };
                    self.watch.profile(&folder, browser.kind);
                    if let Some(folder) = downloads {
                        self.watch.folder(&folder);
                    }
                    self.profiles.push(Profile {
                        browser,
                        path,
                        source: match browser.kind {
                            Kind::Chromium => Source::Chromium(Log::new(folder)),
                            Kind::Firefox => Source::Firefox(List::new(&folder)),
                        },
                    });
                }
            }
        }
    }

    /// What the browsers say about a file, and which one.
    fn about(&self, path: &Path) -> Option<(&'static Browser, &Entry)> {
        let all = self.profiles.iter().flat_map(|p| {
            let entries = p.entries().filter(|e| e.path == path);
            entries.map(|e| (p.browser, e))
        });
        // An old one can have the same path.
        all.max_by_key(|(_, e)| e.state == State::Running)
    }

    fn look(&mut self, news: &mut News) {
        let News {
            renamed,
            new,
            grown,
            found,
        } = std::mem::take(news);
        if !new.is_empty() {
            self.find_profiles();
        }
        // Also those in a folder that nobody watches.
        let mut found = found;
        for profile in &mut self.profiles {
            if profile.read() {
                let running = profile.entries().filter(|e| e.state == State::Running);
                let running = running.filter(|e| partial(&e.path).is_some());
                found.extend(running.map(|e| e.path.clone()));
            }
        }
        for (from, to) in renamed {
            self.renamed(from, to);
        }
        for path in new {
            self.resting.remove(&path);
            self.adopt(path, true);
        }
        for path in grown {
            if self.resting.remove(&path) {
                self.adopt(path, true);
            }
        }
        self.resting.retain(|p| p.exists());
        for path in found {
            if !self.resting.contains(&path) {
                self.adopt(path, false);
            }
        }

        let mut state = Vec::new();
        for mut item in std::mem::take(&mut self.items) {
            if let Some(download) = self.measure(&mut item) {
                state.push(download);
                self.items.push(item);
            }
        }
        state.sort_by_key(|d| std::cmp::Reverse(d.id));
        if self.alive && self.last != state {
            self.last.clone_from(&state);
            self.alive = (self.changed)(Event::State(state));
        }
    }

    /// Takes a file as a download if a browser writes it. `moves` says that somebody does.
    fn adopt(&mut self, path: PathBuf, moves: bool) {
        let Some(kind) = partial(&path) else { return };
        if self.items.iter().any(|i| i.path == path) {
            return;
        }
        let Ok(file) = fs::metadata(&path) else {
            return;
        };
        let about = self.about(&path).map(|(browser, _)| browser);
        let mut processes = (self.processes)();
        let number = (file.dev(), file.ino());
        let open = processes.iter().position(|p| has_open(p.id, number));
        // One that runs as another user does not show its files.
        let hidden = || {
            let fits = |p: &Process| p.hidden && p.browser.kind == kind;
            let first = processes
                .iter()
                .position(|p| fits(p) && about.is_none_or(|b| b == p.browser));
            first.filter(|_| moves)
        };
        let process = open.or_else(hidden).map(|at| processes.swap_remove(at));
        let Some((process, end)) = process.and_then(|p| process_end(p.id).map(|end| (p, end)))
        else {
            // Others also write .part files.
            if kind == Kind::Chromium && !moves {
                self.rest(path);
            }
            return;
        };
        if let Some(folder) = path.parent() {
            self.watch.folder(folder);
        }
        let done = size(&path, &file);
        let mut speed = Speed::default();
        speed.add(done);
        self.started += 1;
        self.items.push(Item {
            id: self.started,
            number,
            browser: about.unwrap_or(process.browser),
            path,
            process,
            end,
            done,
            grown: Instant::now(),
            speed,
        });
    }

    /// Waits until somebody writes to the file again.
    fn rest(&mut self, path: PathBuf) {
        self.watch.file(&path);
        self.resting.insert(path);
    }

    fn renamed(&mut self, from: PathBuf, to: PathBuf) {
        let item = self.items.iter().position(|i| i.path == from);
        if partial(&to).is_some() {
            match item {
                Some(at) => self.items[at].path = to,
                None if self.resting.remove(&from) => self.rest(to),
                None => self.adopt(to, true),
            }
            return;
        }
        if self.resting.remove(&from) {
            // By the user.
            return;
        }
        if let Some(at) = item {
            let item = self.items.remove(at);
            self.finished(item.id, item.browser, to);
            return;
        }
        // It was so quick that nobody has seen it.
        let Some(kind) = partial(&from) else { return };
        if kind == Kind::Firefox && !firefox_names(&from, &to) {
            return;
        }
        let about = self
            .profiles
            .iter()
            .find(|p| p.browser.kind == kind && p.entries().any(|e| e.target == to));
        let browser = about.map(|p| p.browser).or_else(|| {
            let mut processes = (self.processes)();
            processes.retain(|p| p.browser.kind == kind);
            let hidden = processes.iter().find(|p| p.hidden);
            Some(hidden.or(processes.first())?.browser)
        });
        if let Some(browser) = browser {
            self.started += 1;
            self.finished(self.started, browser, to);
        }
    }

    fn finished(&mut self, id: u64, browser: &'static Browser, path: PathBuf) {
        self.alive = self.alive
            && (self.changed)(Event::Done {
                id,
                name: name(&path),
                path,
                browser: browser.id,
            });
    }

    /// `None` if it is over.
    fn measure(&mut self, item: &mut Item) -> Option<Download> {
        let about = self.about(&item.path).map(|(_, entry)| entry.clone());
        let Ok(file) = fs::metadata(&item.path) else {
            // The new name can be in a folder that nobody watches.
            let target = about.map(|e| e.target)?;
            let there = fs::metadata(&target).ok()?;
            if item.number == (there.dev(), there.ino()) {
                self.finished(item.id, item.browser, target);
            }
            return None;
        };
        let done = size(&item.path, &file);
        let grows = done > item.done;
        if grows {
            if item.grown.elapsed() >= QUIET {
                // The time without bytes says nothing about the speed now.
                item.speed = Speed::default();
            }
            item.grown = Instant::now();
        }
        item.done = done;
        item.speed.add(done);
        let quiet = item.grown.elapsed();

        let state = about.as_ref().map(|e| e.state);
        let over = match state {
            _ if ended(&item.end) => true,
            Some(State::Over) => !grows,
            Some(State::Paused) => false,
            _ => !item.process.hidden && quiet >= QUIET && !has_open(item.process.id, item.number),
        };
        if over {
            if item.browser.kind == Kind::Chromium {
                self.rest(item.path.clone());
            }
            return None;
        }
        let total = about.as_ref().and_then(|e| e.total);
        let total = total.filter(|&t| t >= done);
        let paused = match state {
            Some(State::Paused) => !grows,
            Some(_) => false,
            None => quiet >= STILL,
        };
        let speed = item.speed.get().filter(|_| !paused && quiet < QUIET);
        let left = total
            .zip(speed)
            .map(|(total, speed)| Duration::from_secs(((total - done) as f64 / speed).ceil() as _));
        let target = about.map(|e| e.target).filter(|t| t.file_name().is_some());
        let (name, path) = match (target, partial_name(&item.path)) {
            (Some(target), _) => (name(&target), target),
            (None, Some(name)) => (name.clone(), item.path.with_file_name(name)),
            (None, None) => (String::new(), item.path.clone()),
        };
        Some(Download {
            id: item.id,
            name,
            path,
            browser: item.browser.id,
            done,
            total,
            speed,
            left,
            paused,
        })
    }

    /// Until there is something to look at. `false` at the end.
    fn wait(&mut self, stop: &PipeReader, news: &mut News) -> Result<bool> {
        let quiet = |item: &&Item| item.grown.elapsed() < STILL;
        let tick = self.items.iter().any(|i| quiet(&i));
        for item in self.items.iter().filter(|i| !quiet(i)) {
            self.watch.file(&item.path);
        }
        let until = Instant::now() + TICK;
        loop {
            let mut waits = vec![
                PollFd::new(stop, PollFlags::IN),
                PollFd::new(&self.watch.events, PollFlags::IN),
            ];
            let ends = self.items.iter().map(|i| &i.end);
            waits.extend(ends.map(|e| PollFd::new(e, PollFlags::IN)));
            let timeout = tick.then(|| {
                let left = until.saturating_duration_since(Instant::now());
                Timespec {
                    tv_sec: left.as_secs() as _,
                    tv_nsec: left.subsec_nanos() as _,
                }
            });
            let count = match poll(&mut waits, timeout.as_ref()) {
                Ok(count) => count,
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            };
            let ready = |i: usize| waits.get(i).is_some_and(|w| !w.revents().is_empty());
            let (stopped, changed) = (ready(0), ready(1));
            let ended = (2..waits.len()).any(ready);
            drop(waits);
            if stopped {
                return Ok(false);
            }
            if changed {
                let mut moved = HashMap::new();
                if !self.watch.read(news, &mut moved) && !ended {
                    // Somebody else's file.
                    continue;
                }
                thread::sleep(TOGETHER);
                self.watch.read(news, &mut moved);
                if self.watch.lost {
                    self.watch.lost = false;
                    news.found.extend(self.list().found);
                }
            }
            if count == 0 || changed || ended {
                return Ok(true);
            }
        }
    }
}

/// What happened to the unfinished files since the last look.
#[derive(Default)]
struct News {
    renamed: Vec<(PathBuf, PathBuf)>,
    new: Vec<PathBuf>,
    grown: Vec<PathBuf>,
    /// They are there, but maybe for long.
    found: Vec<PathBuf>,
}

enum Target {
    /// With downloads in it.
    Folder(PathBuf),
    /// Once, when it is written to.
    File(PathBuf),
    Profile(Kind),
}

/// Wakes the thread when something happens to a download.
struct Watch {
    events: OwnedFd,
    targets: HashMap<i32, Target>,
    /// There were too many events.
    lost: bool,
}

impl Watch {
    fn new() -> Result<Self> {
        let flags = inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK;
        Ok(Self {
            events: inotify::init(flags)?,
            targets: HashMap::new(),
            lost: false,
        })
    }

    fn add(&mut self, path: &Path, on: WatchFlags, target: Target) {
        // One that is not there has no downloads.
        if let Ok(number) = inotify::add_watch(&self.events, path, on) {
            self.targets.insert(number, target);
        }
    }

    fn folder(&mut self, path: &Path) {
        let is = |t: &Target| matches!(t, Target::Folder(p) if p == path);
        if !self.targets.values().any(is) {
            let on = WatchFlags::CREATE | WatchFlags::MOVE | WatchFlags::DELETE;
            self.add(
                path,
                on | WatchFlags::ONLYDIR,
                Target::Folder(path.to_owned()),
            );
        }
    }

    fn file(&mut self, path: &Path) {
        let on = WatchFlags::MODIFY | WatchFlags::ONESHOT;
        self.add(path, on, Target::File(path.to_owned()));
    }

    fn profile(&mut self, path: &Path, kind: Kind) {
        let on = match kind {
            Kind::Chromium => WatchFlags::CREATE | WatchFlags::MODIFY,
            Kind::Firefox => WatchFlags::MOVED_TO,
        };
        self.add(path, on | WatchFlags::ONLYDIR, Target::Profile(kind));
    }

    /// Whether any of it matters. `moved` has the old names of files until the new ones come.
    fn read(&mut self, news: &mut News, moved: &mut HashMap<u32, PathBuf>) -> bool {
        let mut matters = false;
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.events, &mut buffer);
        while let Ok(event) = reader.next() {
            let what = event.events();
            if what.contains(ReadFlags::QUEUE_OVERFLOW) {
                self.lost = true;
                matters = true;
            }
            let file = OsStr::from_bytes(event.file_name().map_or(b"", |n| n.to_bytes()));
            match self.targets.get(&event.wd()) {
                Some(Target::Folder(folder)) if !file.is_empty() => {
                    let path = folder.join(file);
                    let from = match what.contains(ReadFlags::MOVED_TO) {
                        true => moved.remove(&event.cookie()),
                        false => None,
                    };
                    if let Some(from) = from {
                        news.new.retain(|p| *p != from);
                        news.renamed.push((from, path));
                    } else if partial(&path).is_none() {
                        continue;
                    } else if what.contains(ReadFlags::MOVED_FROM) {
                        moved.insert(event.cookie(), path);
                    } else if !what.contains(ReadFlags::DELETE) {
                        news.new.push(path);
                    }
                    matters = true;
                }
                Some(Target::File(path)) if what.contains(ReadFlags::MODIFY) => {
                    news.grown.push(path.clone());
                    matters = true;
                }
                Some(Target::Profile(kind)) => {
                    matters |= match kind {
                        Kind::Chromium => file.as_bytes().ends_with(b".log"),
                        Kind::Firefox => file == LIST,
                    };
                }
                _ => {}
            }
            if what.contains(ReadFlags::IGNORED) {
                self.targets.remove(&event.wd());
            }
        }
        matters
    }
}

/// Where downloads can go without a question, and the other folders of the user.
fn folders(home: &Path, config: &Path) -> BTreeSet<PathBuf> {
    let text = text(&config.join("user-dirs.dirs")).unwrap_or_default();
    let mut all = BTreeSet::new();
    let mut downloads = home.join("Downloads");
    for line in text.lines() {
        // XDG_DOWNLOAD_DIR="$HOME/Downloads"
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        let value = value.trim_matches('"').replace("\\", "");
        let path = match value.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_matches('/')),
            None => PathBuf::from(value),
        };
        if key == "XDG_DOWNLOAD_DIR" {
            downloads = path;
        } else if path.is_absolute() && !home.starts_with(&path) {
            all.insert(path);
        }
    }
    all.insert(downloads);
    all
}

/// The kind of browser that gives unfinished files such a name.
fn partial(path: &Path) -> Option<Kind> {
    match path.extension()?.to_str()? {
        "crdownload" => Some(Kind::Chromium),
        "part" => Some(Kind::Firefox),
        _ => None,
    }
}

/// The final name of an unfinished file, if it has it.
fn partial_name(path: &Path) -> Option<String> {
    if partial(path)? == Kind::Firefox {
        return firefox_name(path);
    }
    let name = path.file_stem()?.to_str()?;
    // "Unconfirmed 123456", in the language of the browser.
    let number = name.rsplit_once(' ').map(|(_, number)| number);
    let unconfirmed = number.is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
    (!unconfirmed).then(|| name.to_owned())
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// What of the file is there. Parts that are still to come can be empty space in it.
fn size(path: &Path, file: &fs::Metadata) -> u64 {
    use rustix::fs::{SeekFrom, seek};
    let size = file.len();
    if file.blocks() * 512 >= size {
        return size;
    }
    let Ok(file) = File::open(path) else {
        return size;
    };
    let (mut at, mut done) = (0, 0);
    while let Ok(data) = seek(&file, SeekFrom::Data(at)) {
        let Ok(hole) = seek(&file, SeekFrom::Hole(data)) else {
            return size;
        };
        done += hole - data;
        at = hole;
    }
    done
}

/// How many bytes there were at which time.
#[derive(Default)]
struct Speed(VecDeque<(Instant, u64)>);

impl Speed {
    fn add(&mut self, bytes: u64) {
        let now = Instant::now();
        if self.0.back().is_some_and(|&(_, old)| old > bytes) {
            // It starts again.
            self.0.clear();
        }
        self.0.push_back((now, bytes));
        while self.0.len() > 2 && (now - self.0[1].0).as_secs_f64() > WINDOW {
            self.0.pop_front();
        }
    }

    fn get(&self) -> Option<f64> {
        let (&(from, old), &(to, new)) = (self.0.front()?, self.0.back()?);
        let time = (to - from).as_secs_f64();
        let speed = (new - old) as f64 / time;
        (time > 0.5 && speed >= 1.).then_some(speed)
    }
}

/// A browser that runs.
#[derive(Clone)]
struct Process {
    id: libc::pid_t,
    browser: &'static Browser,
    /// It runs as another user, or protects itself, so its open files cannot be seen.
    hidden: bool,
}

fn processes() -> Vec<Process> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|p| {
        let id = p.file_name().to_str()?.parse().ok()?;
        let line = fs::read(format!("/proc/{id}/cmdline")).ok()?;
        // Each browser has one process for itself and many for its parts.
        let part = |name: &[u8]| line.windows(name.len()).any(|w| w == name);
        if part(b"--type=") || part(b"-contentproc") {
            return None;
        }
        // Chromium can write its name again, with spaces between all of it.
        let first = line.split(|&b| b == 0).next()?;
        let end = first.windows(3).position(|w| w == b" --");
        let first = &first[..end.unwrap_or(first.len())];
        let browser = fs::read_link(format!("/proc/{id}/exe"))
            .ok()
            .and_then(|program| Browser::by_program(&program))
            .or_else(|| Browser::by_program(Path::new(OsStr::from_bytes(first))))?;
        Some(Process {
            id,
            browser,
            hidden: fs::read_dir(format!("/proc/{id}/fd")).is_err(),
        })
    })
    .collect()
}

fn has_open(process: libc::pid_t, number: (u64, u64)) -> bool {
    let files = fs::read_dir(format!("/proc/{process}/fd"));
    let mut files = files.into_iter().flatten().flatten();
    // Not by the path, as a sandbox has others.
    files.any(|f| fs::metadata(f.path()).is_ok_and(|f| (f.dev(), f.ino()) == number))
}

/// It becomes readable when the process ends.
fn process_end(process: libc::pid_t) -> Option<OwnedFd> {
    // SAFETY: it takes two numbers, and gives a new descriptor that belongs to nobody yet.
    unsafe {
        let fd = libc::syscall(libc::SYS_pidfd_open, process, 0);
        (fd >= 0).then(|| OwnedFd::from_raw_fd(fd as _))
    }
}

fn ended(end: impl AsFd) -> bool {
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    poll(&mut [PollFd::new(&end, PollFlags::IN)], Some(&now)).is_ok_and(|n| n > 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Running,
    Paused,
    /// Finished, cancelled or failed.
    Over,
}

/// What a browser says about a download.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    /// Of the unfinished file.
    path: PathBuf,
    target: PathBuf,
    total: Option<u64>,
    state: State,
}

struct Profile {
    browser: &'static Browser,
    path: PathBuf,
    source: Source,
}

enum Source {
    Chromium(Log),
    Firefox(List),
}

impl Profile {
    /// Whether there is something new.
    fn read(&mut self) -> bool {
        match &mut self.source {
            Source::Chromium(log) => log.read(),
            Source::Firefox(list) => list.read(),
        }
    }

    fn entries(&self) -> Box<dyn Iterator<Item = &Entry> + '_> {
        match &self.source {
            Source::Chromium(log) => Box::new(log.entries.values()),
            Source::Firefox(list) => Box::new(list.entries.iter()),
        }
    }
}

/// The profiles in a folder of a browser, each with the download folders in its settings.
fn profiles(kind: Kind, place: &Path) -> Vec<(PathBuf, Option<PathBuf>)> {
    match kind {
        Kind::Chromium => {
            let inside = place.read_dir().into_iter().flatten().flatten();
            // Opera can have only one, which is the folder itself.
            let all = inside.map(|f| f.path()).chain([place.to_owned()]);
            all.filter(|p| p.join(DATABASE).is_dir())
                .map(|path| {
                    let settings = text(&path.join("Preferences"));
                    let settings: Option<serde_json::Value> =
                        settings.and_then(|t| serde_json::from_str(&t).ok());
                    let folder = settings.and_then(|s| {
                        let folder = s.pointer("/download/default_directory")?.as_str()?;
                        Some(PathBuf::from(folder))
                    });
                    (path, folder)
                })
                .collect()
        }
        Kind::Firefox => {
            let list = text(&place.join("profiles.ini")).unwrap_or_default();
            let paths = list.lines().filter_map(|l| l.trim().strip_prefix("Path="));
            let all: BTreeSet<_> = paths.map(|p| place.join(p)).collect();
            all.into_iter()
                .filter(|p| p.is_dir())
                .map(|path| {
                    let settings = text(&path.join("prefs.js")).unwrap_or_default();
                    let folder = settings.lines().find_map(|l| {
                        let value = l.strip_prefix("user_pref(\"browser.download.dir\", ")?;
                        let value = value.strip_suffix(");")?;
                        serde_json::from_str::<PathBuf>(value).ok()
                    });
                    (path, folder)
                })
                .collect()
        }
    }
}

/// Firefox's list of downloads that are not finished.
const LIST: &str = "downloads.json";

struct List {
    path: PathBuf,
    /// Each time it is another file.
    version: Option<(u64, SystemTime)>,
    entries: Vec<Entry>,
}

impl List {
    fn new(profile: &Path) -> Self {
        Self {
            path: profile.join(LIST),
            version: None,
            entries: Vec::new(),
        }
    }

    fn read(&mut self) -> bool {
        let file = fs::metadata(&self.path).ok();
        let version = file.and_then(|f| Some((f.ino(), f.modified().ok()?)));
        if version == self.version {
            return false;
        }
        self.version = version;
        let all = text(&self.path).and_then(|t| serde_json::from_str(&t).ok());
        self.entries = all.map(|all| list(&all)).unwrap_or_default();
        true
    }
}

fn list(all: &serde_json::Value) -> Vec<Entry> {
    let all = all.get("list").and_then(|l| l.as_array());
    let all = all.into_iter().flatten().filter_map(|download| {
        let is = |key: &str| download.get(key).is_some_and(|v| v.as_bool() == Some(true));
        let path = |key: &str| {
            let path = download.get("target")?.get(key)?.as_str()?;
            Some(PathBuf::from(path))
        };
        Some(Entry {
            path: path("partFilePath")?,
            target: path("path")?,
            total: download.get("totalBytes").and_then(|t| t.as_u64()),
            state: if is("succeeded") || download.get("error").is_some_and(|e| !e.is_null()) {
                State::Over
            } else if !is("canceled") {
                State::Running
            } else if is("hasPartialData") {
                // It is the same for Firefox.
                State::Paused
            } else {
                State::Over
            },
        })
    });
    all.collect()
}

/// The final name of NAME.RANDOM.EXTENSION.part.
fn firefox_name(path: &Path) -> Option<String> {
    let (name, rest) = path.file_stem()?.to_str()?.split_once('.')?;
    Some(format!("{name}{}", firefox_extension(rest)?))
}

/// What comes after RANDOM, which has 8 characters.
fn firefox_extension(name: &str) -> Option<&str> {
    let (random, extension) = name.split_at_checked(8)?;
    let random = random
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    (random && (extension.is_empty() || extension.starts_with('.'))).then_some(extension)
}

/// Whether it is Firefox that gives a file its final name. At first a file is RANDOM.EXTENSION.part,
/// and a small one is finished then. Others write NAME.part.
fn firefox_names(from: &Path, to: &Path) -> bool {
    let (from, to) = (from.with_extension(""), name(to));
    let first = name(&from);
    let first = firefox_extension(&first).is_some_and(|e| first != to && to.ends_with(e));
    first || firefox_name(&from.with_added_extension("part")) == Some(to)
}

/// A folder in the profile of Chromium: a LevelDB with many things, of which only the downloads
/// in progress are read.
const DATABASE: &str = "shared_proto_db";

/// The number is DOWNLOAD_DB in shared_proto_database_client_list.h.
const KEY: &[u8] = b"21_download,";

/// All that was written to the database since the browser started, or since the last 4 MB.
struct Log {
    folder: PathBuf,
    number: u64,
    /// What of it was read.
    read: u64,
    /// The first parts of a batch.
    batch: Vec<u8>,
    entries: HashMap<Vec<u8>, Entry>,
}

/// Records never cross from one block of a log into the next.
const BLOCK: u64 = 32 << 10;
/// Of a record: a checksum, a size and a type.
const HEADER: u64 = 7;

impl Log {
    fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            number: 0,
            read: 0,
            batch: Vec::new(),
            entries: HashMap::new(),
        }
    }

    fn read(&mut self) -> bool {
        let before = (self.number, self.read);
        let files = self.folder.read_dir().into_iter().flatten().flatten();
        let numbers = files.filter_map(|f| {
            let name = f.file_name();
            name.to_str()?.strip_suffix(".log")?.parse::<u64>().ok()
        });
        let numbers: BTreeSet<_> = numbers.collect();
        if numbers.last().is_some_and(|&last| last < self.number) {
            // Another database.
            *self = Self::new(std::mem::take(&mut self.folder));
        }
        for number in numbers.range(self.number..).copied() {
            if number != self.number {
                self.number = number;
                self.read = 0;
                self.batch.clear();
            }
            self.more();
        }
        (self.number, self.read) != before
    }

    fn more(&mut self) -> Option<()> {
        let mut file = File::open(self.folder.join(format!("{:06}.log", self.number))).ok()?;
        let size = file.metadata().ok()?.len();
        if size == self.read {
            return None;
        }
        if size < self.read {
            self.read = 0;
            self.batch.clear();
        }
        file.seek(SeekFrom::Start(self.read)).ok()?;
        let mut new = Vec::new();
        file.take(MAX_LOG).read_to_end(&mut new).ok()?;
        let mut new = new.as_slice();
        loop {
            let left = BLOCK - self.read % BLOCK;
            if left < HEADER {
                new.split_off(..left as usize)?;
                self.read += left;
                continue;
            }
            // A record that is not complete yet is read again later.
            let header = new.get(..HEADER as usize)?;
            let size = u16::from_le_bytes([header[4], header[5]]);
            let kind = header[6];
            let record = new.get(..HEADER as usize + usize::from(size))?;
            if !(1..=4).contains(&kind) || record.len() as u64 > left {
                // It is broken, and the next block can be good.
                new.split_off(..left as usize)?;
                self.read += left;
                self.batch.clear();
                continue;
            }
            new = &new[record.len()..];
            self.read += record.len() as u64;
            // 1 is all, 2 the first, 3 a middle and 4 the last part.
            if kind <= 2 {
                self.batch.clear();
            }
            self.batch.extend(&record[HEADER as usize..]);
            if kind == 1 || kind == 4 {
                let batch = std::mem::take(&mut self.batch);
                self.batch(&batch);
            }
        }
    }

    fn batch(&mut self, batch: &[u8]) -> Option<()> {
        // It starts with its number and the count of changes.
        let mut rest = batch.get(12..)?;
        loop {
            let kind = *rest.split_off_first()?;
            let key = part(&mut rest)?;
            let value = match kind {
                0 => None,
                1 => Some(part(&mut rest)?),
                _ => return None,
            };
            if key.starts_with(KEY) {
                match value.and_then(entry) {
                    Some(entry) => self.entries.insert(key.to_owned(), entry),
                    None => self.entries.remove(key),
                };
            }
        }
    }
}

/// Reads a DownloadDBEntry of Chromium's download_entry.proto. `None` also without a path.
fn entry(mut message: &[u8]) -> Option<Entry> {
    // DownloadDBEntry.download_info and DownloadInfo.in_progress_info.
    for wanted in [1, 4] {
        message = loop {
            if let (number, Field::Bytes(inside)) = field(&mut message)??
                && number == wanted
            {
                break inside;
            }
        };
    }
    let (mut path, mut target) = (PathBuf::new(), PathBuf::new());
    let (mut total, mut state, mut paused) = (None, 0, false);
    while let Some((number, value)) = field(&mut message)? {
        match (number, value) {
            (10, Field::Number(n)) => total = i64::try_from(n).ok().filter(|&n| n > 0),
            (13, Field::Bytes(b)) => path = pickle(b)?,
            (14, Field::Bytes(b)) => target = pickle(b)?,
            (21, Field::Number(n)) => state = n,
            (24, Field::Number(n)) => paused = n != 0,
            _ => {}
        }
    }
    (!path.as_os_str().is_empty()).then(|| Entry {
        path,
        target,
        total: total.map(|t| t as u64),
        state: match (state, paused) {
            (0, false) => State::Running,
            (0, true) => State::Paused,
            _ => State::Over,
        },
    })
}

/// A path as Chromium writes it: the size of it all, the size of the path, the path.
fn pickle(bytes: &[u8]) -> Option<PathBuf> {
    let (size, rest) = bytes.get(4..)?.split_first_chunk::<4>()?;
    let path = rest.get(..u32::from_le_bytes(*size) as usize)?;
    Some(PathBuf::from(OsStr::from_bytes(path)))
}

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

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

/// Bytes with their size before them.
fn part<'a>(message: &mut &'a [u8]) -> Option<&'a [u8]> {
    let size = usize::try_from(number(message)?).ok()?;
    message.split_off(..size)
}

/// The next field of a protobuf message. `Some(None)` at its end, and `None` if it is broken.
fn field<'a>(message: &mut &'a [u8]) -> Option<Option<(u64, Field<'a>)>> {
    if message.is_empty() {
        return Some(None);
    }
    let key = number(message)?;
    let value = match key & 7 {
        0 => Field::Number(number(message)?),
        1 => Field::Bytes(message.split_off(..8)?),
        2 => Field::Bytes(part(message)?),
        5 => Field::Bytes(message.split_off(..4)?),
        _ => return None,
    };
    Some(Some((key >> 3, value)))
}

fn text(path: &Path) -> Option<String> {
    let mut all = String::new();
    let file = File::open(path).ok()?;
    file.take(MAX_TEXT).read_to_string(&mut all).ok()?;
    Some(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        process::{Child, Command},
        sync::mpsc::{Receiver, channel},
    };

    /// A home with browsers in it, which is removed at the end.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            let home = std::env::temp_dir().join(format!("linux-island-browser-{name}-{id}"));
            let _ = fs::remove_dir_all(&home);
            fs::create_dir_all(home.join("Downloads")).unwrap();
            Self(home.canonicalize().unwrap())
        }
        fn path(&self, path: &str) -> PathBuf {
            self.0.join(path)
        }
        fn write(&self, path: &str, content: impl AsRef<[u8]>) {
            let path = self.path(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fn add(&self, path: &str, content: impl AsRef<[u8]>) {
            let file = File::options().append(true).open(self.path(path));
            file.unwrap().write_all(content.as_ref()).unwrap();
        }
        fn rename(&self, from: &str, to: &str) {
            fs::rename(self.path(from), self.path(to)).unwrap();
        }
        fn start(&self, browser: &str, program: libc::pid_t, hidden: bool) -> Events {
            let browser = Browser::by_id(browser).unwrap();
            let process = Process {
                id: program,
                browser,
                hidden,
            };
            let (sender, events) = channel();
            let handle = start_at(
                self.0.clone(),
                self.path(".config"),
                move || vec![process.clone()],
                move |event| sender.send(event).is_ok(),
            );
            // Until it watches the folders.
            thread::sleep(Duration::from_millis(300));
            Events(events, handle.unwrap())
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct Events(Receiver<Event>, #[expect(dead_code)] Handle);

    impl Events {
        fn next(&self) -> Event {
            self.0.recv_timeout(Duration::from_secs(8)).unwrap()
        }
        /// The next state that is as wanted.
        fn state(&self, wanted: impl Fn(&[Download]) -> bool) -> Vec<Download> {
            loop {
                match self.next() {
                    Event::State(state) if wanted(&state) => return state,
                    Event::State(_) => {}
                    done => panic!("{done:?}"),
                }
            }
        }
        fn one(&self, wanted: impl Fn(&Download) -> bool) -> Download {
            self.state(|s| s.len() == 1 && wanted(&s[0])).remove(0)
        }
        fn done(&self) -> (u64, String, PathBuf, &'static str) {
            loop {
                if let Event::Done {
                    id,
                    name,
                    path,
                    browser,
                } = self.next()
                {
                    return (id, name, path, browser);
                }
            }
        }
        fn silent(&self) {
            let event = self.0.recv_timeout(Duration::from_millis(1500));
            assert!(event.is_err(), "{event:?}");
        }
    }

    /// Something that runs until it is dropped.
    struct Program(Child);

    impl Program {
        fn new() -> Self {
            Self(Command::new("sleep").arg("60").spawn().unwrap())
        }
        fn id(&self) -> libc::pid_t {
            self.0.id() as _
        }
    }

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn me() -> libc::pid_t {
        std::process::id() as _
    }

    fn bytes(field: u8, content: &[u8]) -> Vec<u8> {
        let size = content.len();
        let size = [size as u8 | 0x80, (size >> 7) as u8];
        // The number of a field above 15 needs two bytes.
        let key = match field {
            0..16 => vec![field << 3 | 2],
            _ => vec![(field << 3 | 2) | 0x80, field >> 4],
        };
        [&key[..], &size, content].concat()
    }

    /// What Chromium writes about one download.
    fn message(path: &Path, target: &Path, total: u32, state: u8, paused: bool) -> Vec<u8> {
        let pickle = |path: &Path| {
            let path = path.as_os_str().as_bytes();
            let size = path.len() as u32;
            [&(size + 4).to_le_bytes()[..], &size.to_le_bytes(), path].concat()
        };
        let mut size = vec![10 << 3];
        size.extend([0, 7, 14, 21].map(|by| (total >> by) as u8 & 0x7f | 0x80));
        size.push(0);
        let info = [
            bytes(1, b"http://127.0.0.1/"),
            size,
            bytes(13, &pickle(path)),
            bytes(14, &pickle(target)),
            vec![0xa8, 1, state, 0xc0, 1, paused.into()],
        ];
        bytes(1, &[bytes(1, b"guid"), bytes(4, &info.concat())].concat())
    }

    fn change(key: &[u8], value: Option<&[u8]>) -> Vec<u8> {
        let part = |bytes: &[u8]| {
            let size = bytes.len();
            [&[size as u8 | 0x80, (size >> 7) as u8][..], bytes].concat()
        };
        let mut all = vec![0; 12];
        all.push(value.is_some().into());
        all.extend(part(key));
        all.extend(value.map(part).unwrap_or_default());
        all
    }

    fn record(kind: u8, content: &[u8]) -> Vec<u8> {
        let size = (content.len() as u16).to_le_bytes();
        [&[0; 4][..], &size, &[kind], content].concat()
    }

    const PROFILE: &str = ".config/BraveSoftware/Brave-Browser/Default";

    fn log_of(number: u32) -> String {
        format!("{PROFILE}/shared_proto_db/{number:06}.log")
    }

    #[test]
    fn a_log() {
        let home = Home::new("log");
        let entry = |name: &str, total, state, paused| {
            let path = PathBuf::from(format!("/a/{name}.crdownload"));
            message(
                &path,
                &PathBuf::from(format!("/a/{name}")),
                total,
                state,
                paused,
            )
        };
        let one = change(b"21_download,1", Some(&entry("1", 300, 0, false)));
        let other = change(b"20_download,1", Some(&entry("x", 1, 0, false)));
        let two = change(b"21_download,2", Some(&entry("2", 0, 0, true)));
        home.write(
            &log_of(3),
            [record(1, &one), record(1, &other), record(2, &two[..40])].concat(),
        );
        let mut log = Log::new(home.path(&format!("{PROFILE}/{DATABASE}")));
        assert!(log.read());
        let all: Vec<_> = log.entries.values().cloned().collect();
        let first = Entry {
            path: "/a/1.crdownload".into(),
            target: "/a/1".into(),
            total: Some(300),
            state: State::Running,
        };
        assert_eq!(all, [first]);
        assert!(!log.read());
        // The rest comes in parts, and not all at once.
        let rest = [record(3, &two[40..50]), record(4, &two[50..])].concat();
        home.add(&log_of(3), &rest[..30]);
        assert!(log.read());
        assert_eq!(log.entries.len(), 1);
        home.add(&log_of(3), &rest[30..]);
        log.read();
        let second = &log.entries[&b"21_download,2"[..]];
        assert_eq!((second.total, second.state), (None, State::Paused));
        // Up to the end of the block there is no place for a record.
        let size = fs::metadata(home.path(&log_of(3))).unwrap().len();
        let fill = vec![0; (BLOCK - size - 2 * HEADER - 3) as usize];
        let fill = [record(1, &fill), vec![0; HEADER as usize + 3]].concat();
        home.add(&log_of(3), &fill);
        log.read();
        home.add(&log_of(3), record(1, &change(b"21_download,1", None)));
        log.read();
        assert_eq!(log.entries.len(), 1);
        // The next file goes on with the same downloads.
        let over = change(b"21_download,2", Some(&entry("2", 0, 2, false)));
        home.write(&log_of(5), record(1, &over));
        log.read();
        assert_eq!(log.entries[&b"21_download,2"[..]].state, State::Over);
        // Nothing to read, but no end either.
        home.add(&log_of(5), vec![0xff; 3 * BLOCK as usize]);
        log.read();
        assert_eq!(log.entries.len(), 1);
    }

    #[test]
    fn chromium() {
        let home = Home::new("chromium");
        let (path, target) = (
            home.path("Downloads/Unconfirmed 12.crdownload"),
            home.path("Downloads/a b.zip"),
        );
        let entry = |state, paused| {
            let message = message(&path, &target, 4000, state, paused);
            record(1, &change(b"21_download,1", Some(&message)))
        };
        home.write(&log_of(3), "");
        let events = home.start("brave", me(), false);
        let mut file = File::create(&path).unwrap();
        file.write_all(&[1; 1000]).unwrap();
        home.add(&log_of(3), entry(0, false));
        let first = events.one(|d| d.total.is_some());
        assert_eq!(first.name, "a b.zip");
        assert_eq!(first.path, target);
        assert_eq!((first.browser, first.done), ("brave", 1000));
        assert_eq!(first.progress(), Some(0.25));
        assert!(!first.paused && first.speed.is_none());
        file.write_all(&[1; 1000]).unwrap();
        let next = events.one(|d| d.speed.is_some());
        assert_eq!((next.id, next.done), (first.id, 2000));
        assert!(next.left.is_some());
        home.add(&log_of(3), entry(0, true));
        let paused = events.one(|d| d.paused);
        assert_eq!((paused.speed, paused.left), (None, None));
        home.add(&log_of(3), entry(0, false));
        events.one(|d| !d.paused);
        file.write_all(&[1; 2000]).unwrap();
        drop(file);
        fs::rename(&path, &target).unwrap();
        home.add(&log_of(3), entry(1, false));
        let done = events.done();
        assert_eq!(done, (first.id, "a b.zip".into(), target, "brave"));
        assert_eq!(events.next(), Event::State(Vec::new()));
        events.silent();
    }

    #[test]
    fn two_and_one_is_cancelled() {
        let home = Home::new("cancelled");
        home.write(&log_of(3), "");
        // A folder that nobody watches.
        let (path, target) = (home.path("Other/a.crdownload"), home.path("Other/a"));
        fs::create_dir(home.path("Other")).unwrap();
        let events = home.start("brave", me(), false);
        let _file = File::create(&path).unwrap();
        let entry = |state| {
            let message = message(&path, &target, 0, state, false);
            record(1, &change(b"21_download,1", Some(&message)))
        };
        home.add(&log_of(3), entry(0));
        let first = events.one(|d| d.name == "a");
        assert_eq!((first.total, first.progress()), (None, None));
        let second = File::create(home.path("Downloads/b.iso.crdownload")).unwrap();
        let both = events.state(|s| s.len() == 2);
        assert_eq!(both[0].name, "b.iso");
        assert_eq!(both[0].path, home.path("Downloads/b.iso"));
        assert!(both[0].id > both[1].id);
        fs::remove_file(&path).unwrap();
        home.add(&log_of(3), entry(2));
        events.one(|d| d.name == "b.iso");
        // Closed, but still there: it has failed.
        drop(second);
        assert!(events.state(|_| true).is_empty());
        events.silent();
    }

    #[test]
    fn firefox() {
        let home = Home::new("firefox");
        home.write(
            ".config/mozilla/firefox/profiles.ini",
            "[Profile0]\nName=default\nIsRelative=1\nPath=x.default\n",
        );
        let list = ".config/mozilla/firefox/x.default/downloads.json";
        home.write(list, "{\"list\":[]}");
        let path = home.path("Downloads/a.Ab3-_9xy.tar.gz.part");
        let target = home.path("Downloads/a.tar.gz");
        let write = |canceled| {
            let all = serde_json::json!({"list": [{
                "source": {"url": "http://127.0.0.1/"},
                "target": {"path": target, "partFilePath": path},
                "totalBytes": 4000, "hasPartialData": true, "canceled": canceled,
            }]});
            home.write("new", all.to_string());
            home.rename("new", list);
        };
        let events = home.start("firefox", me(), false);
        home.write("Downloads/a.tar.gz", "");
        let mut file = File::create(home.path("Downloads/Ab3-_9xy.gz.part")).unwrap();
        let first = events.one(|_| true);
        assert_eq!((first.name.as_str(), first.total), ("", None));
        fs::rename(home.path("Downloads/Ab3-_9xy.gz.part"), &path).unwrap();
        let named = events.one(|d| !d.name.is_empty());
        assert_eq!((named.id, named.name.as_str()), (first.id, "a.tar.gz"));
        file.write_all(&[1; 1000]).unwrap();
        write(false);
        events.one(|d| d.total == Some(4000) && d.done == 1000);
        // A pause closes the file.
        drop(file);
        write(true);
        events.one(|d| d.paused);
        let file = File::options().append(true).open(&path);
        write(false);
        events.one(|d| !d.paused);
        file.unwrap().write_all(&[1; 3000]).unwrap();
        fs::rename(&path, &target).unwrap();
        let done = events.done();
        assert_eq!(done, (first.id, "a.tar.gz".into(), target, "firefox"));
    }

    #[test]
    fn others_write_part_files_too() {
        let home = Home::new("part");
        let program = Program::new();
        let events = home.start("firefox", program.id(), false);
        home.write("Downloads/video.mp4.part", "1");
        home.rename("Downloads/video.mp4.part", "Downloads/video.mp4");
        events.silent();
        // So small that it is over at once.
        home.write("Downloads/Ab3-_9xy.pdf.part", "1");
        home.rename("Downloads/Ab3-_9xy.pdf.part", "Downloads/a.pdf");
        assert_eq!(events.done().1, "a.pdf");
    }

    #[test]
    fn a_hidden_browser() {
        let home = Home::new("hidden");
        home.write("Downloads/old.zip.crdownload", "1");
        let program = Program::new();
        let events = home.start("brave", program.id(), true);
        // Nobody knows whether it is a download until it grows.
        events.silent();
        home.add("Downloads/old.zip.crdownload", "1");
        let old = events.one(|_| true);
        assert_eq!((old.name.as_str(), old.total), ("old.zip", None));
        home.write("Downloads/Unconfirmed 7.crdownload", "1");
        let both = events.state(|s| s.len() == 2);
        assert_eq!((both[0].name.as_str(), both[0].browser), ("", "brave"));
        home.rename("Downloads/Unconfirmed 7.crdownload", "Downloads/b.exe");
        assert_eq!(events.done().1, "b.exe");
        // The other one is left when the browser ends.
        drop(program);
        events.state(<[_]>::is_empty);
    }

    #[test]
    fn a_file_with_holes() {
        let home = Home::new("holes");
        let path = home.path("a");
        let mut file = File::create(&path).unwrap();
        file.write_all(&[1; 65536]).unwrap();
        file.seek(SeekFrom::Start(10 << 20)).unwrap();
        file.write_all(&[1; 65536]).unwrap();
        let size = size(&path, &file.metadata().unwrap());
        assert_eq!(size, 2 * 65536);
    }

    #[test]
    fn names() {
        let name = |name: &str| partial_name(Path::new(name));
        assert_eq!(name("a b.zip.crdownload").as_deref(), Some("a b.zip"));
        assert_eq!(name("Unconfirmed 123.crdownload"), None);
        assert_eq!(name("غير مؤكد 123.crdownload"), None);
        assert_eq!(name("a.12345678.tar.gz.part").as_deref(), Some("a.tar.gz"));
        assert_eq!(name("a.12345678.part").as_deref(), Some("a"));
        assert_eq!(name("12345678.gz.part"), None);
        assert_eq!(name("a.zip"), None);
    }

    #[test]
    fn programs() {
        let id = |path: &str| Browser::by_program(Path::new(path)).map(|b| b.id);
        let brave = "/nix/store/x-brave-1/opt/brave.com/brave-origin/brave";
        assert_eq!(id(brave), Some("brave"));
        assert_eq!(id("/opt/google/chrome/chrome"), Some("chrome"));
        assert_eq!(id("/app/chromium/chrome"), Some("chromium"));
        assert_eq!(id("/nix/store/x/bin/.firefox-wrapped"), Some("firefox"));
        assert_eq!(id("/usr/bin/bash"), None);
    }

    #[test]
    fn browsers() {
        let mut ids: Vec<_> = BROWSERS.iter().map(|b| b.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), BROWSERS.len());
        let places = Browser::by_id("firefox").unwrap();
        let places = places.places(Path::new("/h"), Path::new("/c"));
        assert!(places.contains(&"/c/mozilla/firefox".into()));
        let flatpak = "/h/.var/app/org.mozilla.firefox";
        assert!(places.contains(&format!("{flatpak}/.mozilla/firefox").into()));
        assert!(places.contains(&format!("{flatpak}/config/mozilla/firefox").into()));
    }

    #[test]
    fn download_folders() {
        let home = Home::new("folders");
        let all = |home: &Home| folders(&home.0, &home.path(".config"));
        assert_eq!(all(&home), [home.path("Downloads")].into());
        home.write(
            ".config/user-dirs.dirs",
            "# XDG_A=\nXDG_DESKTOP_DIR=\"$HOME/\"\nXDG_DOWNLOAD_DIR=\"/data/new\"\n\
             XDG_PICTURES_DIR=\"$HOME/Pictures\"\n",
        );
        let wanted = [home.path("Pictures"), "/data/new".into()];
        assert_eq!(all(&home), wanted.into());
    }
}
