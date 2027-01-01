//! What niri shows and what is new there, and when the island hides for it.
//!
//! One thread reads the events of niri's socket, and sleeps in between.
//!
//! niri (26.12) does not say that a window is fullscreen. But it gives its place and its size with
//! the borders, and it stretches only a fullscreen window over the whole display, from the corner
//! on. A window that is "maximized to edges" stays beside the bars, so it is different as long as
//! a bar or a strut takes space. Without one it has the same size and place, and counts as
//! fullscreen too. So does a single window without gaps, borders and bars. Windowed ("fake")
//! fullscreen does not count, as the window does not cover the display.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::OsStr,
    io::{BufRead, BufReader, Write},
    net::Shutdown,
    os::unix::{ffi::OsStrExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::{self, Thread},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::{
    audio::{LONGEST_RETRY, lock},
    config::{Config, ShowOn},
    mpris::Track,
    privacy::Part,
    screen::is_built_in,
};

const GIVE_UP: Duration = Duration::from_secs(1);
/// Doubles up to `LONGEST_RETRY`.
const RETRY: Duration = Duration::from_millis(100);
/// Sizes are rounded to the pixels of the display.
const CLOSE: f64 = 1.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Comes first, and before the news of the same change.
    State(State),
    News(News),
}

/// What has just happened. What is so at the start or after a new connection is no news.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// A display shows another workspace. Each switch counts, also in the overview or on a display
    /// without the focus. It is none if only the focus goes to another display, or if workspaces
    /// come, go, get another name or place, or move to another display.
    Workspace {
        output: String,
        /// As niri counts them, from 1.
        index: u8,
        name: Option<String>,
        /// On this display, with the empty one that niri keeps at the end.
        count: usize,
        /// Its place among them, from 0.
        active: usize,
        /// Which of them have windows.
        occupied: Vec<bool>,
    },
    /// Another keyboard layout. None if the list of layouts changes, as for a moment when a
    /// program types with a virtual keyboard.
    Layout {
        /// "English (US)".
        name: String,
        /// "EN". If two layouts have the same language, "US" and "UK" or "EN1" and "EN2".
        short: String,
        /// From 0.
        index: usize,
        count: usize,
    },
    /// Without a path it is only in the clipboard.
    Screenshot { path: Option<PathBuf> },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// On all displays at once.
    pub overview: bool,
    /// How the screen or a window is shared or recorded. One that pauses goes on.
    pub casts: Vec<Cast>,
    /// The displays (`eDP-1`) whose visible workspace shows a fullscreen window.
    pub fullscreen: BTreeSet<String>,
    /// `None` on an empty workspace.
    pub focused: Option<Focused>,
}

/// The screen is recorded or shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cast {
    pub id: u64,
    pub part: Part,
    /// Who gets it, if niri knows.
    pub process: Option<u32>,
    /// Of PipeWire, where the one who gets it can be found.
    pub node: Option<u32>,
}

/// The window in front: the active one of the workspace with the focus. It stays the same while a
/// launcher or the overview has the keyboard, as the frontmost app does on macOS.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Focused {
    pub app_id: String,
    /// For X11 windows it is that of xwayland-satellite.
    pub pid: Option<u32>,
    pub output: Option<String>,
    /// Not Steam itself.
    pub game: bool,
}

/// Ends the thread when dropped.
pub struct Handle {
    shared: Arc<Mutex<Shared>>,
    thread: Thread,
}

#[derive(Default)]
struct Shared {
    stream: Option<UnixStream>,
    stop: bool,
}

impl Drop for Handle {
    fn drop(&mut self) {
        let mut shared = lock(&self.shared);
        shared.stop = true;
        if let Some(s) = &shared.stream {
            let _ = s.shutdown(Shutdown::Both);
        }
        self.thread.unpark();
    }
}

/// Calls `changed` in a thread for the first state, each new one and the news, until it returns
/// `false`. When niri goes away the state is empty, and when it comes back it goes on.
pub fn start(changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let socket = std::env::var_os("NIRI_SOCKET")
        .filter(|s| !s.is_empty())
        .context("NIRI_SOCKET is not set: the island cannot hide without niri")?;
    start_at(socket.into(), changed)
}

fn start_at(socket: PathBuf, changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let inside = shared.clone();
    let thread = thread::Builder::new()
        .name("niri".into())
        .spawn(move || {
            Service {
                shared: inside,
                changed: Box::new(changed),
                games: Games::default(),
                last: None,
                alive: true,
            }
            .run(&socket);
        })?
        .thread()
        .clone();
    Ok(Handle { shared, thread })
}

struct Service {
    shared: Arc<Mutex<Shared>>,
    changed: Box<dyn Fn(Event) -> bool + Send>,
    games: Games,
    last: Option<State>,
    alive: bool,
}

impl Service {
    fn run(mut self, first: &Path) {
        let mut wait = RETRY;
        loop {
            // Always ends with an error, which is no news: niri has ended, or does not run.
            let connected = sockets(first).into_iter().find_map(|s| {
                let stream = connect(&s, "EventStream").ok()?;
                Some((s, stream))
            });
            if let Some((socket, stream)) = connected {
                if self.serve(&socket, stream).is_ok() {
                    wait = RETRY;
                }
            } else {
                self.publish(State::default());
            }
            if !self.alive || lock(&self.shared).stop {
                return;
            }
            thread::park_timeout(wait);
            wait = (wait * 2).min(LONGEST_RETRY);
        }
    }

    /// Returns when the connection ends, with an error if it was of no use.
    fn serve(&mut self, socket: &Path, mut stream: BufReader<UnixStream>) -> Result<()> {
        {
            let mut shared = lock(&self.shared);
            if shared.stop {
                return Ok(());
            }
            stream.get_ref().set_read_timeout(None)?;
            shared.stream = Some(stream.get_ref().try_clone()?);
        }
        let mut model = Model::default();
        let mut useful = false;
        let mut line = Vec::new();
        while self.alive {
            line.clear();
            if stream.read_until(b'\n', &mut line).unwrap_or(0) == 0 {
                break;
            }
            let Ok(event) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            model.apply(&event);
            // One change is often several events, and they come together.
            if !stream.buffer().is_empty() || !model.complete {
                continue;
            }
            if model.ask_sizes
                && let Ok(sizes) = sizes(socket)
            {
                model.sizes = sizes;
                model.ask_sizes = false;
            }
            let state = model.state(&mut self.games);
            self.publish(state);
            for news in model.take_news() {
                self.send(Event::News(news));
            }
            useful = true;
        }
        lock(&self.shared).stream = None;
        if !useful {
            bail!("no events");
        }
        Ok(())
    }

    fn publish(&mut self, state: State) {
        if self.last.as_ref() != Some(&state) {
            self.last = Some(state.clone());
            self.send(Event::State(state));
        }
    }

    fn send(&mut self, event: Event) {
        if self.alive && !lock(&self.shared).stop {
            self.alive = (self.changed)(event);
        }
    }
}

/// A niri that was started again has another number in the name of its socket.
fn sockets(first: &Path) -> Vec<PathBuf> {
    let split = |path: &Path| {
        let name = path.file_name()?.to_str()?.strip_suffix(".sock")?;
        let (display, number) = name.rsplit_once('.')?;
        number.parse::<u32>().ok()?;
        Some(display.to_owned())
    };
    let mut all = vec![first.to_owned()];
    if !first.exists()
        && let (Some(display), Some(folder)) = (split(first), first.parent())
        && let Ok(files) = folder.read_dir()
    {
        let same = files.flatten().map(|f| f.path());
        all.extend(same.filter(|p| split(p).as_ref() == Some(&display)));
    }
    all
}

/// Asks, and reads the answer if it is only "Handled".
fn connect(socket: &Path, question: &str) -> Result<BufReader<UnixStream>> {
    let mut stream = ask(socket, question)?;
    let mut line = String::new();
    stream.read_line(&mut line)?;
    let answer: Value = serde_json::from_str(&line)?;
    answer.get("Ok").context("niri refuses")?;
    Ok(stream)
}

fn ask(socket: &Path, question: &str) -> Result<BufReader<UnixStream>> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(GIVE_UP))?;
    stream.set_write_timeout(Some(GIVE_UP))?;
    stream.write_all(format!("\"{question}\"\n").as_bytes())?;
    Ok(BufReader::new(stream))
}

/// The logical size of each display. There is no event for it.
fn sizes(socket: &Path) -> Result<HashMap<String, (f64, f64)>> {
    let mut line = String::new();
    ask(socket, "Outputs")?.read_line(&mut line)?;
    let answer: Value = serde_json::from_str(&line)?;
    let outputs = answer["Ok"]["Outputs"].as_object().context("no outputs")?;
    let size = |o: &Value| {
        let logical = o.get("logical")?;
        Some((logical["width"].as_f64()?, logical["height"].as_f64()?))
    };
    Ok(outputs
        .iter()
        // One that is off has no size.
        .filter_map(|(name, o)| Some((name.clone(), size(o)?)))
        .collect())
}

#[derive(Debug)]
struct Workspace {
    index: u8,
    name: Option<String>,
    output: Option<String>,
    /// Visible on its display.
    active: bool,
    focused: bool,
    window: Option<u64>,
}

#[derive(Debug)]
struct Window {
    app_id: String,
    pid: Option<u32>,
    workspace: Option<u64>,
    floating: bool,
    place: Place,
}

/// A niri before 25.11 does not tell it. Then nothing is fullscreen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place {
    size: Option<(f64, f64)>,
    /// `None` outside of the view.
    position: Option<(f64, f64)>,
}

/// What the events have told.
#[derive(Debug, Default)]
struct Model {
    workspaces: HashMap<u64, Workspace>,
    windows: HashMap<u64, Window>,
    overview: bool,
    layouts: Vec<String>,
    layout: usize,
    /// By the number of the stream, and whether it has run. Sharing begins then, not while the user
    /// still chooses what to share.
    casts: BTreeMap<u64, (Cast, bool)>,
    /// Since the last time, with the number of a workspace.
    news: Vec<(Option<u64>, News)>,
    sizes: HashMap<String, (f64, f64)>,
    /// The sizes may be old.
    ask_sizes: bool,
    /// The windows are known, which come second.
    complete: bool,
}

impl Model {
    /// Nothing happens with events that are unknown or look different than they should.
    fn apply(&mut self, event: &Value) -> Option<()> {
        let (name, e) = event.as_object()?.iter().next()?;
        match name.as_str() {
            "WorkspacesChanged" => {
                let all = e.get("workspaces")?.as_array()?;
                let new = all.iter().filter_map(workspace).collect();
                let old = std::mem::replace(&mut self.workspaces, new);
                for id in switched(&old, &self.workspaces) {
                    self.tell_workspace(id);
                }
                // It comes too when a display does.
                self.ask_sizes = true;
            }
            "WorkspaceActivated" => {
                let id = e.get("id")?.as_u64()?;
                let focused = e.get("focused")?.as_bool()?;
                let Workspace { output, active, .. } = self.workspaces.get(&id)?;
                let (output, known) = (output.clone(), *active);
                for (i, w) in &mut self.workspaces {
                    if w.output == output {
                        w.active = *i == id;
                    }
                    if focused {
                        w.focused = *i == id;
                    }
                }
                // Else only the focus has come from another display.
                if !known {
                    self.tell_workspace(id);
                }
            }
            "WorkspaceActiveWindowChanged" => {
                let id = e.get("workspace_id")?.as_u64()?;
                let window = e.get("active_window_id")?.as_u64();
                self.workspaces.get_mut(&id)?.window = window;
            }
            "WindowsChanged" => {
                let all = e.get("windows")?.as_array()?;
                self.windows = all.iter().filter_map(window).collect();
                self.complete = true;
            }
            "WindowOpenedOrChanged" => {
                let (id, new) = window(e.get("window")?)?;
                let place = new.place;
                let old = self.windows.insert(id, new);
                if old.is_none_or(|o| o.place != place) {
                    self.check_size(id);
                }
            }
            "WindowClosed" => {
                self.windows.remove(&e.get("id")?.as_u64()?);
            }
            "WindowLayoutsChanged" => {
                for change in e.get("changes")?.as_array()? {
                    let id = change.get(0)?.as_u64()?;
                    if let Some(w) = self.windows.get_mut(&id) {
                        w.place = place(change.get(1)?);
                        self.check_size(id);
                    }
                }
            }
            "OverviewOpenedOrClosed" => self.overview = e.get("is_open")?.as_bool()?,
            // With another scale a display has another size.
            "ConfigLoaded" => self.ask_sizes = true,
            "KeyboardLayoutsChanged" => {
                let layouts = e.get("keyboard_layouts")?;
                let names = layouts.get("names")?.as_array()?.iter();
                self.layout = layouts.get("current_idx")?.as_u64()?.try_into().ok()?;
                self.layouts = names
                    .map(|n| n.as_str().unwrap_or_default().into())
                    .collect();
            }
            "KeyboardLayoutSwitched" => {
                let index: usize = e.get("idx")?.as_u64()?.try_into().ok()?;
                let name = self.layouts.get(index)?.clone();
                if std::mem::replace(&mut self.layout, index) != index {
                    let short = short_layout(&self.layouts, index);
                    let count = self.layouts.len();
                    self.news.push((
                        None,
                        News::Layout {
                            name,
                            short,
                            index,
                            count,
                        },
                    ));
                }
            }
            "ScreenshotCaptured" => {
                let path = e.get("path")?.as_str().map(PathBuf::from);
                self.news.push((None, News::Screenshot { path }));
            }
            // Only at the start.
            "CastsChanged" => {
                self.casts.clear();
                for c in e.get("casts")?.as_array()? {
                    self.cast(c);
                }
            }
            "CastStartedOrChanged" => {
                self.cast(e.get("cast")?);
            }
            "CastStopped" => {
                self.casts.remove(&e.get("stream_id")?.as_u64()?);
            }
            _ => {}
        }
        Some(())
    }

    fn cast(&mut self, c: &Value) -> Option<()> {
        let (id, runs) = (c["stream_id"].as_u64()?, c["is_active"].as_bool()?);
        let number = |key: &str| c[key].as_u64()?.try_into().ok();
        let target = &c["target"];
        let new = Cast {
            id,
            part: if target.get("Output").is_some() {
                Part::Display
            } else if target.get("Window").is_some() {
                Part::Window
            } else {
                Part::Any
            },
            process: number("pid"),
            node: number("pw_node_id"),
        };
        let ran = self.casts.get(&id).is_some_and(|(_, ran)| *ran);
        self.casts.insert(id, (new, ran || runs));
        Some(())
    }

    fn tell_workspace(&mut self, id: u64) {
        if let Some(news) = self.workspace_news(id) {
            self.news.push((Some(id), news));
        }
    }

    fn workspace_news(&self, id: u64) -> Option<News> {
        let w = self.workspaces.get(&id)?;
        let output = w.output.clone()?;
        let all = self.workspaces.iter();
        let mut all: Vec<_> = all
            .filter(|(_, o)| o.output.as_ref() == Some(&output))
            .collect();
        all.sort_by_key(|(_, o)| o.index);
        Some(News::Workspace {
            output,
            index: w.index,
            name: w.name.clone(),
            count: all.len(),
            active: all.iter().position(|(i, _)| **i == id)?,
            occupied: all.iter().map(|(_, o)| o.window.is_some()).collect(),
        })
    }

    /// A window that moves with the switch has events after it, so they tell it again here.
    fn take_news(&mut self) -> Vec<News> {
        let news = std::mem::take(&mut self.news);
        let latest = |(id, old): (Option<u64>, News)| {
            let new = id.and_then(|id| self.workspace_news(id));
            new.unwrap_or(old)
        };
        news.into_iter().map(latest).collect()
    }

    /// A window in the corner that has not the size of the display: has the display another one,
    /// as after `niri msg output`?
    fn check_size(&mut self, id: u64) {
        let Some(w) = self.windows.get(&id) else {
            return;
        };
        let workspace = w.workspace.and_then(|id| self.workspaces.get(&id));
        let output = workspace.and_then(|w| w.output.as_ref());
        let known = output.and_then(|o| self.sizes.get(o));
        if let (Some(size), Some((0., 0.)), false) = (w.place.size, w.place.position, w.floating) {
            self.ask_sizes |= known.is_none_or(|k| !is_close(size, *k));
        }
    }

    fn state(&self, games: &mut Games) -> State {
        let fullscreen = self.workspaces.iter().filter_map(|(id, workspace)| {
            let output = workspace.output.as_ref().filter(|_| workspace.active)?;
            let size = *self.sizes.get(output)?;
            let mut windows = self
                .windows
                .iter()
                .filter(|(_, w)| w.workspace == Some(*id));
            windows
                .any(|(id, w)| w.is_fullscreen(size, workspace.window == Some(*id)))
                .then(|| output.clone())
        });
        let front = self.workspaces.values().find(|w| w.focused);
        let focused = front.and_then(|workspace| {
            let w = self.windows.get(&workspace.window?)?;
            Some(Focused {
                app_id: w.app_id.clone(),
                pid: w.pid,
                output: workspace.output.clone(),
                game: games.is_game(&w.app_id, w.pid),
            })
        });
        State {
            overview: self.overview,
            casts: self
                .casts
                .values()
                .filter(|(_, ran)| *ran)
                .map(|(cast, _)| cast.clone())
                .collect(),
            fullscreen: fullscreen.collect(),
            focused,
        }
    }
}

impl Window {
    /// A floating window on top does not change it, a neighbour that scrolls into view does.
    fn is_fullscreen(&self, display: (f64, f64), active: bool) -> bool {
        // Before niri 26 tiles never have a position, and the active one is always in view.
        let corner = match self.place.position {
            Some(p) => is_close(p, (0., 0.)),
            None => active,
        };
        // It can be larger if the program insists.
        let covers = |(w, h): (f64, f64)| w > display.0 - CLOSE && h > display.1 - CLOSE;
        !self.floating && corner && self.place.size.is_some_and(covers)
    }
}

fn is_close(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < CLOSE && (a.1 - b.1).abs() < CLOSE
}

/// The workspaces that displays have switched to, if niri tells only the new list. It does when
/// one goes in the same moment: an empty one is removed as soon as it is left, and without
/// animations that is at once.
fn switched(old: &HashMap<u64, Workspace>, new: &HashMap<u64, Workspace>) -> Vec<u64> {
    let mut found: Vec<_> = new
        .iter()
        .filter(|(id, w)| {
            let here = |o: &&Workspace| o.output == w.output;
            let before = old.iter().find(|(_, o)| o.active && here(o));
            let Some((left, _)) = before.filter(|_| w.active && w.output.is_some()) else {
                return false;
            };
            left != *id
                // It was not created or brought here.
                && old.get(id).is_some_and(|o| here(&o))
                // The other one was not taken away to another display.
                && new.get(left).is_none_or(|o| here(&o))
                // Of two empty ones niri keeps one.
                && new.values().filter(here).count() > 1
        })
        .map(|(id, _)| *id)
        .collect();
    found.sort_unstable();
    found
}

fn workspace(w: &Value) -> Option<(u64, Workspace)> {
    let new = Workspace {
        index: w["idx"].as_u64()?.try_into().ok()?,
        name: w["name"].as_str().map(str::to_owned),
        output: w["output"].as_str().map(str::to_owned),
        active: w["is_active"].as_bool()?,
        focused: w["is_focused"].as_bool()?,
        window: w["active_window_id"].as_u64(),
    };
    Some((w["id"].as_u64()?, new))
}

fn window(w: &Value) -> Option<(u64, Window)> {
    let new = Window {
        app_id: w["app_id"].as_str().unwrap_or_default().to_owned(),
        pid: w["pid"].as_u64().and_then(|p| p.try_into().ok()),
        workspace: w["workspace_id"].as_u64(),
        floating: w["is_floating"].as_bool().unwrap_or(false),
        place: place(&w["layout"]),
    };
    Some((w["id"].as_u64()?, new))
}

fn place(layout: &Value) -> Place {
    let pair = |v: &Value| Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?));
    Place {
        size: pair(&layout["tile_size"]),
        position: pair(&layout["tile_pos_in_workspace_view"]),
    }
}

// Keyboard layouts.

/// The names of xkeyboard-config with its short ones, where those are not the first two letters.
const LANGUAGES: [(&str, &str); 77] = [
    ("Albanian", "SQ"),
    ("Armenian", "HY"),
    ("Asturian", "AST"),
    ("Avatime", "AVN"),
    ("Bambara", "BM"),
    ("Bangla", "BN"),
    ("Belarusian", "BY"),
    ("Berber", "BER"),
    ("Bosnian", "BS"),
    ("Brahui", "BRH"),
    ("Braille", "BRL"),
    ("Bulgarian", "BG"),
    ("Burmese", "MY"),
    ("Cherokee", "CHR"),
    ("Chinese", "ZH"),
    ("Crimean Tatar", "CRH"),
    ("Croatian", "HR"),
    ("Czech", "CS"),
    ("Dari", "FA"),
    ("Dhivehi", "DV"),
    ("Dutch", "NL"),
    ("Esperanto", "EO"),
    ("Estonian", "ET"),
    ("Ewe", "EE"),
    ("Faroese", "FO"),
    ("Filipino", "PH"),
    ("Fula", "FF"),
    ("Ga", "GAA"),
    ("Gagauz", "GAG"),
    ("Georgian", "KA"),
    ("German", "DE"),
    ("Hawaiian", "HAW"),
    ("Icelandic", "IS"),
    ("Indonesian", "ID"),
    ("Inuktitut", "IKE"),
    ("Irish", "IE"),
    ("Kabyle", "KAB"),
    ("Kannada", "KN"),
    ("Kazakh", "KK"),
    ("Khmer", "KM"),
    ("Lao", "LO"),
    ("Latvian", "LV"),
    ("Lithuanian", "LT"),
    ("Macedonian", "MK"),
    ("Malay", "MS"),
    ("Malayalam", "ML"),
    ("Maltese", "MT"),
    ("Maori", "MI"),
    ("Mara", "MRH"),
    ("Marathi", "MR"),
    ("Moldavian", "RO"),
    ("Mon", "MNW"),
    ("Mongolian", "MN"),
    ("Montenegrin", "SR"),
    ("N'Ko", "NQO"),
    ("Pashto", "PS"),
    ("Persian", "FA"),
    ("Polish", "PL"),
    ("Portuguese", "PT"),
    ("Punjabi", "PA"),
    ("Saisiyat", "XSY"),
    ("Santali", "SAT"),
    ("Scottish Gaelic", "GD"),
    ("Serbian", "SR"),
    ("Shan", "SHN"),
    ("Sindhi", "SD"),
    ("Slovak", "SK"),
    ("Spanish", "ES"),
    ("Swedish", "SV"),
    ("Syriac", "SYC"),
    ("Taiwanese", "ZH"),
    ("Tajik", "TG"),
    ("Tarifit", "RIF"),
    ("Tswana", "TN"),
    ("Turkish", "TR"),
    ("Turkmen", "TK"),
    ("Uyghur", "UG"),
];

fn language(name: &str) -> String {
    let language = name.split(" (").next().unwrap_or_default();
    let known = LANGUAGES.iter().find(|(l, _)| *l == language);
    let letters = language.chars().filter(|c| c.is_alphabetic()).take(2);
    known.map_or_else(
        || letters.flat_map(char::to_uppercase).collect(),
        |(_, short)| (*short).to_owned(),
    )
}

/// "US" in "English (US, intl., with dead keys)".
fn region(name: &str) -> Option<&str> {
    let inside = name.split_once(" (")?.1;
    let region = inside.split([',', ')']).next()?;
    let good = (2..=3).contains(&region.len()) && region.bytes().all(|b| b.is_ascii_uppercase());
    good.then_some(region)
}

/// Different for each layout of the list.
pub fn short_layout(all: &[String], index: usize) -> String {
    let short = language(&all[index]);
    let same: Vec<_> = (0..all.len())
        .filter(|i| language(&all[*i]) == short)
        .collect();
    if same.len() == 1 && !short.is_empty() {
        return short;
    }
    let of = |i: &usize| region(&all[*i]);
    match of(&index) {
        Some(region) if same.iter().filter(|i| of(i) == Some(region)).count() == 1 => region.into(),
        _ => {
            let number = same.iter().position(|i| *i == index).unwrap_or(0) + 1;
            format!("{short}{number}")
        }
    }
}

// Games. Linux has no mark for them either, so these are the traces that launchers leave.

/// Launchers set one of these for a game and all that it starts. 0 is no game.
const GAME_VARIABLES: [&str; 7] = [
    "SteamAppId",
    "SteamGameId",
    "STEAM_COMPAT_APP_ID",
    // Proton, also without Steam. Wine alone is not enough, as it runs office programs too.
    "STEAM_COMPAT_DATA_PATH",
    "UMU_ID",
    "LUTRIS_GAME_UUID",
    "HEROIC_APP_NAME",
];
/// In the category of the games, but nobody plays them.
const LAUNCHERS: [&str; 9] = [
    "steam",
    "lutris",
    "heroic",
    "heroicgameslauncher",
    "bottles",
    "prismlauncher",
    "itch",
    "protonup-qt",
    "protonplus",
];
const MOST_PARENTS: usize = 16;

/// Remembers the last answer, as niri tells each new title, and what the desktop entries say.
#[derive(Default)]
struct Games {
    last: Option<(String, Option<u32>, bool)>,
    entries: HashMap<String, bool>,
}

impl Games {
    fn is_game(&mut self, app_id: &str, pid: Option<u32>) -> bool {
        if let Some((a, p, game)) = &self.last
            && (a.as_str(), *p) == (app_id, pid)
        {
            return *game;
        }
        let game = !is_steam(app_id)
            && (is_game_id(app_id)
                || pid.is_some_and(|p| is_game_process(app_id, p))
                || *self
                    .entries
                    .entry(app_id.to_owned())
                    .or_insert_with(|| is_game_entry(&data_folders(), app_id)));
        self.last = Some((app_id.to_owned(), pid, game));
        game
    }
}

/// A window of Steam itself, not of its games.
pub fn is_steam(app_id: &str) -> bool {
    ["steam", "com.valvesoftware.Steam"]
        .iter()
        .any(|s| app_id.eq_ignore_ascii_case(s))
}

fn is_game_id(app_id: &str) -> bool {
    app_id.starts_with("steam_app_") || app_id == "gamescope"
}

fn is_game_process(app_id: &str, pid: u32) -> bool {
    if name_of(pid).starts_with("xwayland-satell") {
        // It stands for all X11 programs. Their class is mostly the name of the program.
        return x11_programs(app_id).any(started_as_game);
    }
    started_as_game(pid)
}

/// The kernel keeps 15 bytes of a name.
fn x11_programs(class: &str) -> impl Iterator<Item = u32> {
    let class = class.as_bytes();
    let class = class[..class.len().min(15)].to_ascii_lowercase();
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|p| p.file_name().to_str()?.parse().ok())
        .filter(move |p| !class.is_empty() && name_of(*p).to_ascii_lowercase().as_bytes() == class)
}

fn name_of(pid: u32) -> String {
    let name = std::fs::read(format!("/proc/{pid}/comm")).unwrap_or_default();
    String::from_utf8_lossy(&name).trim_end().to_owned()
}

/// Looks at the process and those that have started it.
fn started_as_game(pid: u32) -> bool {
    let parent = |pid: &u32| {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let stat = String::from_utf8_lossy(&stat);
        // The name before it can have spaces and brackets.
        let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
        parent.parse().ok().filter(|p| *p > 1)
    };
    std::iter::successors(Some(pid), parent)
        .take(MOST_PARENTS)
        .any(|pid| {
            // Those of other users cannot be read.
            let variables = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            name_of(pid).starts_with("gamescope")
                || variables.split(|b| *b == 0).any(is_game_variable)
        })
}

fn is_game_variable(variable: &[u8]) -> bool {
    let Some((name, value)) = std::str::from_utf8(variable)
        .ok()
        .and_then(|v| v.split_once('='))
    else {
        return false;
    };
    // `gamemoderun` loads libgamemodeauto.so into the game.
    name == "LD_PRELOAD" && value.contains("libgamemode")
        || GAME_VARIABLES.contains(&name) && !value.is_empty() && value != "0"
}

fn data_folders() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let own = var("XDG_DATA_HOME").map(PathBuf::from);
    let own = own.or_else(|| Some(PathBuf::from(var("HOME")?).join(".local/share")));
    let shared = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let shared = shared
        .as_bytes()
        .split(|b| *b == b':')
        .filter(|f| !f.is_empty())
        .map(|f| PathBuf::from(OsStr::from_bytes(f)));
    own.into_iter().chain(shared).collect()
}

/// Whether its desktop entry has the category of the games. The first entry counts.
fn is_game_entry(folders: &[PathBuf], app_id: &str) -> bool {
    // Such as "org.prismlauncher.PrismLauncher".
    let launcher = |part: &str| LAUNCHERS.iter().any(|l| part.eq_ignore_ascii_case(l));
    if app_id.is_empty() || app_id.contains('/') || app_id.split('.').any(launcher) {
        return false;
    }
    let folders = || folders.iter().map(|f| f.join("applications"));
    let read = |file: PathBuf| std::fs::read_to_string(file).ok();
    let named = folders().find_map(|f| {
        let lower = app_id.to_lowercase();
        read(f.join(format!("{app_id}.desktop")))
            .or_else(|| read(f.join(format!("{lower}.desktop"))))
    });
    let entry = named.or_else(|| {
        let files = folders().filter_map(|f| f.read_dir().ok()).flatten();
        let files = files.flatten().map(|f| f.path());
        files
            .filter(|f| f.extension().is_some_and(|e| e == "desktop"))
            .filter_map(read)
            .find(|e| value(e, "StartupWMClass").is_some_and(|c| c.eq_ignore_ascii_case(app_id)))
    });
    entry
        .is_some_and(|e| value(&e, "Categories").is_some_and(|c| c.split(';').any(|c| c == "Game")))
}

/// From the first group of a desktop entry. Those after it are its actions.
fn value<'a>(entry: &'a str, key: &str) -> Option<&'a str> {
    entry
        .lines()
        .skip_while(|l| l.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == key).then(|| v.trim())
        })
}

// The rules.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Around a real notch, which cannot hide.
    Notch,
    /// A notch that is only drawn.
    Simulated,
    Pill,
}

/// Each one includes those after it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hidden {
    /// All of it, with its notifications.
    pub island: bool,
    /// Notifications still come.
    pub activities: bool,
    /// Only the music, and at once, without the time that a paused one stays.
    pub playing: bool,
}

/// What hides on the display `output`. `locked`: its lock activity is shown, which fullscreen
/// windows do not hide. Games and the source of the music count on all displays, wherever they
/// are, as on macOS.
pub fn hidden(
    state: &State,
    config: &Config,
    output: &str,
    shape: Shape,
    track: Option<&Track>,
    locked: bool,
) -> Hidden {
    let fullscreen =
        config.hide_while_in_fullscreen && state.fullscreen.contains(output) && !locked;
    let overview = config.hide_while_in_mission_control && state.overview;
    let focused = state.focused.as_ref();
    let game = config.hide_while_gaming && focused.is_some_and(|f| f.game);
    let island = shape != Shape::Notch && (fullscreen || overview || game);
    let activities = island || fullscreen || overview || game && !locked;
    let source = config.hide_while_source_is_active
        && track
            .zip(focused)
            .is_some_and(|(t, f)| t.is_window(&f.app_id, f.pid));
    Hidden {
        island,
        activities,
        playing: activities || source,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Display {
    /// The connector, such as `eDP-1`.
    pub name: String,
    pub make: String,
    pub model: String,
    /// Logical, of its upper left corner.
    pub position: (i32, i32),
}

/// The names of the displays that get an island. None if the chosen one is not there.
///
/// niri has no main display. On macOS it is the one at the origin of the coordinates, so here it
/// is the one that is nearest to it; of two, the built-in one and then the first name. The user
/// chooses it with `position x=0 y=0` in the settings of niri. It is not the one with the focus.
pub fn with_island<'a>(displays: &'a [Display], config: &Config) -> Vec<&'a str> {
    let main = |d: &&Display| {
        let (x, y) = (i64::from(d.position.0), i64::from(d.position.1));
        (x * x + y * y, !is_built_in(&d.name), d.name.clone())
    };
    let chosen = |d: &&Display| {
        // As niri does, also by what the display says about itself: connectors can change.
        let product = format!("{} {}", d.make, d.model);
        d.name.eq_ignore_ascii_case(&config.display_name)
            || product.eq_ignore_ascii_case(&config.display_name)
    };
    let found: Vec<_> = match config.show_on_display {
        ShowOn::All => displays.iter().collect(),
        ShowOn::Main => displays.iter().min_by_key(main).into_iter().collect(),
        ShowOn::BuiltIn => displays
            .iter()
            .find(|d| is_built_in(&d.name))
            .into_iter()
            .collect(),
        ShowOn::Specific => displays.iter().find(chosen).into_iter().collect(),
    };
    found.into_iter().map(|d| &*d.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpris::Source;
    use serde_json::json;
    use std::{
        os::unix::net::UnixListener,
        process::Command,
        sync::mpsc::{Receiver, channel},
        time::Instant,
    };

    fn layout(size: [f64; 2], position: Option<[f64; 2]>) -> Value {
        json!({"tile_size": size, "tile_pos_in_workspace_view": position})
    }

    fn a_window(id: u64, workspace: u64, layout: Value) -> Value {
        json!({"id": id, "title": "secret", "app_id": format!("app{id}"), "pid": null,
            "workspace_id": workspace, "is_focused": false, "is_floating": false,
            "layout": layout})
    }

    fn a_workspace(id: u64, output: &str, active: bool, focused: bool, window: u64) -> Value {
        json!({"id": id, "idx": id, "name": null, "output": output, "is_active": active, "is_focused": focused,
            "active_window_id": (window > 0).then_some(window)})
    }

    fn changes(id: u64, layout: Value) -> Value {
        json!({"WindowLayoutsChanged": {"changes": [[id, layout]]}})
    }

    /// Two displays: workspaces 1 (window 1) and 2 (2) on A, 3 (3) on B. Workspaces 1 and 3 are
    /// visible, 1 has the focus. A bar takes 40.
    fn model() -> Model {
        let mut m = Model::default();
        m.apply(&json!({"WorkspacesChanged": {"workspaces": [
            a_workspace(1, "A", true, true, 1),
            a_workspace(2, "A", false, false, 2),
            a_workspace(3, "B", true, false, 3),
        ]}}));
        let normal = || layout([1336., 828.], Some([4., 41.3]));
        m.apply(&json!({"WindowsChanged": {"windows": [
            a_window(1, 1, normal()), a_window(2, 2, normal()), a_window(3, 3, normal()),
        ]}}));
        m.sizes = [("A", (1344., 872.)), ("B", (1920., 1080.))]
            .map(|(name, size)| (name.to_owned(), size))
            .into();
        m.ask_sizes = false;
        m
    }

    /// (display, place, how many, which have windows)
    fn switches(m: &mut Model) -> Vec<(String, usize, usize, Vec<bool>)> {
        let news = m.take_news().into_iter();
        news.map(|n| match n {
            News::Workspace {
                output,
                active,
                count,
                occupied,
                ..
            } => (output, active, count, occupied),
            n => panic!("{n:?}"),
        })
        .collect()
    }

    fn activated(id: u64, focused: bool) -> Value {
        json!({"WorkspaceActivated": {"id": id, "focused": focused}})
    }

    fn list(all: &[Value]) -> Value {
        json!({"WorkspacesChanged": {"workspaces": all}})
    }

    #[test]
    fn tells_each_switch_of_a_workspace() {
        let mut m = model();
        assert!(m.take_news().is_empty());
        for id in [2, 1, 2] {
            m.apply(&activated(id, true));
        }
        let (first, second) = (
            ("A".to_owned(), 0, 2, vec![true, true]),
            ("A".to_owned(), 1, 2, vec![true, true]),
        );
        assert_eq!(switches(&mut m), [second.clone(), first, second]);
        assert!(m.take_news().is_empty());
        // The focus goes to the other display and back.
        m.apply(&activated(3, true));
        m.apply(&activated(2, true));
        assert!(m.take_news().is_empty());
        // The last window of the other workspace comes along.
        m.apply(&activated(1, true));
        m.apply(&json!({"WorkspaceActiveWindowChanged":
            {"workspace_id": 2, "active_window_id": null}}));
        assert_eq!(switches(&mut m), [("A".into(), 0, 2, vec![true, false])]);
        // Without the focus.
        m.apply(&activated(2, false));
        assert_eq!(switches(&mut m).len(), 1);
    }

    #[test]
    fn a_new_list_of_workspaces_is_no_switch() {
        let (one, two) = (
            || a_workspace(1, "A", true, true, 1),
            || a_workspace(2, "A", false, false, 2),
        );
        let three = || a_workspace(3, "B", true, false, 3);
        let mut m = model();
        let mut quiet = |all: &[Value]| {
            m.apply(&list(all));
            let news = m.take_news();
            assert!(news.is_empty(), "{news:?}");
        };
        // One comes, one goes, a display goes and comes.
        quiet(&[one(), two(), three(), a_workspace(4, "A", false, false, 0)]);
        quiet(&[one(), two(), three()]);
        quiet(&[one(), two(), a_workspace(3, "A", false, false, 3)]);
        quiet(&[one(), two(), three()]);
        // The visible one goes to the other display.
        let second = || a_workspace(2, "A", true, false, 2);
        quiet(&[a_workspace(1, "B", true, true, 1), second(), {
            a_workspace(3, "B", false, false, 3)
        }]);
        // A new one is visible from the start.
        quiet(&[a_workspace(2, "A", false, false, 2), {
            a_workspace(5, "A", true, true, 0)
        }]);
    }

    #[test]
    fn a_switch_that_removes_a_workspace_counts() {
        let mut m = model();
        m.apply(&list(&[
            a_workspace(2, "A", true, true, 2),
            a_workspace(4, "A", false, false, 0),
        ]));
        // 4 is new, but 2 was there.
        assert_eq!(switches(&mut m), [("A".into(), 0, 2, vec![true, false])]);
        // The only one that is left was not chosen.
        m.apply(&list(&[a_workspace(4, "A", true, true, 0)]));
        assert!(m.take_news().is_empty());
    }

    #[test]
    fn tells_what_else_happens() {
        let mut m = model();
        let news = |m: &mut Model, e: Value| {
            m.apply(&e);
            m.take_news()
        };
        let layouts = |names: &[&str], current: usize| {
            json!({"KeyboardLayoutsChanged": {"keyboard_layouts":
                {"names": names, "current_idx": current}}})
        };
        let layout = |to: usize| json!({"KeyboardLayoutSwitched": {"idx": to}});
        assert!(news(&mut m, layouts(&["English (US)", "Arabic"], 0)).is_empty());
        let arabic = News::Layout {
            name: "Arabic".into(),
            short: "AR".into(),
            index: 1,
            count: 2,
        };
        assert_eq!(news(&mut m, layout(1)), [arabic]);
        assert!(news(&mut m, layout(1)).is_empty());
        assert!(news(&mut m, layout(7)).is_empty());
        assert!(news(&mut m, layouts(&["(unnamed)"], 0)).is_empty());

        for path in [Some("/x/a.png"), None] {
            let found = news(&mut m, json!({"ScreenshotCaptured": {"path": path}}));
            let path = path.map(PathBuf::from);
            assert_eq!(found, [News::Screenshot { path }]);
        }
    }

    #[test]
    fn knows_when_the_screen_is_shared() {
        let mut m = model();
        let cast = |id: u64, active: bool| json!({"CastStartedOrChanged": {"cast": {"stream_id": id, "is_active": active}}});
        let stopped = |id: u64| json!({"CastStopped": {"stream_id": id}});
        let mut casting = |e: Value| {
            m.apply(&e);
            assert!(m.take_news().is_empty());
            !m.state(&mut Games::default()).casts.is_empty()
        };
        // Chosen, then it runs, a second one comes, the first pauses and ends.
        assert!(!casting(json!({"CastsChanged": {"casts": []}})));
        assert!(!casting(cast(1, false)));
        assert!(casting(cast(1, true)));
        assert!(casting(cast(2, true)));
        assert!(casting(cast(1, false)));
        assert!(casting(stopped(2)));
        assert!(!casting(stopped(1)));
        // Given up before it ran.
        assert!(!casting(cast(3, false)));
        assert!(!casting(stopped(3)));
        // One that runs at the start, and its end.
        assert!(casting(
            json!({"CastsChanged": {"casts": [{"stream_id": 4, "is_active": true}]}})
        ));
        assert!(!casting(stopped(4)));

        let cast = json!({"stream_id": 5, "is_active": true, "target": {"Window": {"id": 3}},
            "pid": null, "pw_node_id": 77});
        m.apply(&json!({"CastStartedOrChanged": {"cast": cast}}));
        let all = m.state(&mut Games::default()).casts;
        let want = Cast {
            id: 5,
            part: Part::Window,
            process: None,
            node: Some(77),
        };
        assert_eq!(all, [want]);
    }

    #[test]
    fn short_names_of_layouts_differ() {
        let short = |names: &[&str]| {
            let all: Vec<_> = names.iter().map(|n| (*n).to_owned()).collect();
            (0..all.len())
                .map(|i| short_layout(&all, i))
                .collect::<Vec<_>>()
        };
        let many = [
            "English (US)",
            "Arabic",
            "German (no dead keys)",
            "Chinese",
            "Spanish",
        ];
        assert_eq!(short(&many), ["EN", "AR", "DE", "ZH", "ES"]);
        assert_eq!(short(&["English (US)", "English (UK)"]), ["US", "UK"]);
        let same = [
            "English (US)",
            "Arabic",
            "English (US, intl., with dead keys)",
        ];
        assert_eq!(short(&same), ["EN1", "AR", "EN2"]);
        assert_eq!(short(&["English (US)", "English (Dvorak)"]), ["US", "EN2"]);
        assert_eq!(short(&["Ελληνικά", ""]), ["ΕΛ", "1"]);
    }

    #[test]
    fn steam_is_not_its_games() {
        assert!(is_steam("steam") && is_steam("com.valvesoftware.Steam"));
        assert!(!is_steam("steam_app_620") && !is_steam("steamtinkerlaunch"));
        assert!(!Games::default().is_game("steam", None));
    }

    fn fullscreen(m: &Model) -> Vec<String> {
        m.state(&mut Games::default())
            .fullscreen
            .into_iter()
            .collect()
    }

    #[test]
    fn finds_fullscreen_windows() {
        let mut m = model();
        assert!(fullscreen(&m).is_empty());
        let full = || layout([1344., 872.], Some([0., 0.]));
        m.apply(&changes(1, full()));
        assert_eq!(fullscreen(&m), ["A"]);
        // A neighbour has scrolled into view.
        m.apply(&changes(1, layout([1344., 872.], Some([-900., 0.]))));
        assert!(fullscreen(&m).is_empty());
        // Maximized to edges beside a bar.
        m.apply(&changes(1, layout([1344., 832.], Some([0., 40.]))));
        assert!(fullscreen(&m).is_empty());
        // On a workspace that is not visible, until it is.
        m.apply(&changes(2, full()));
        assert!(fullscreen(&m).is_empty());
        m.apply(&json!({"WorkspaceActivated": {"id": 2, "focused": true}}));
        assert_eq!(fullscreen(&m), ["A"]);
        // The size of the other display.
        m.apply(&changes(3, full()));
        assert_eq!(fullscreen(&m), ["A"]);
        m.apply(&changes(3, layout([1920., 1080.], Some([0., 0.]))));
        assert_eq!(fullscreen(&m), ["A", "B"]);
        m.apply(&json!({"WindowClosed": {"id": 3}}));
        assert_eq!(fullscreen(&m), ["A"]);
    }

    #[test]
    fn a_floating_window_is_not_fullscreen_and_changes_nothing() {
        let mut m = model();
        let mut large = a_window(4, 1, layout([1400., 900.], Some([0., 0.])));
        large["is_floating"] = json!(true);
        m.apply(&json!({"WindowOpenedOrChanged": {"window": large}}));
        let active = json!({"WorkspaceActiveWindowChanged":
            {"workspace_id": 1, "active_window_id": 4}});
        m.apply(&active);
        assert!(fullscreen(&m).is_empty());
        m.apply(&changes(1, layout([1344., 872.], Some([0., 0.]))));
        assert_eq!(fullscreen(&m), ["A"]);
    }

    #[test]
    fn asks_for_the_sizes_only_with_a_reason() {
        let mut m = model();
        m.apply(&changes(1, layout([900., 828.], Some([4., 41.3]))));
        m.apply(&changes(1, layout([1344., 872.], Some([0., 0.]))));
        assert!(!m.ask_sizes);
        // Fullscreen with another scale.
        m.apply(&changes(1, layout([1512., 982.], Some([0., 0.]))));
        assert!(m.ask_sizes);
        m.ask_sizes = false;
        m.apply(&json!({"ConfigLoaded": {"failed": false}}));
        assert!(m.ask_sizes);
    }

    #[test]
    fn knows_the_window_in_front() {
        let mut m = model();
        let front = |m: &Model| {
            let f = m.state(&mut Games::default()).focused;
            f.map(|f| (f.app_id, f.output.unwrap()))
        };
        assert_eq!(front(&m), Some(("app1".into(), "A".into())));
        // A launcher has the keyboard.
        m.apply(&json!({"WindowFocusChanged": {"id": null}}));
        assert_eq!(front(&m), Some(("app1".into(), "A".into())));
        m.apply(&json!({"WorkspaceActivated": {"id": 3, "focused": true}}));
        assert_eq!(front(&m), Some(("app3".into(), "B".into())));
        // The other display still shows its workspace.
        assert!(m.workspaces[&1].active);
        m.apply(&json!({"WorkspaceActiveWindowChanged":
            {"workspace_id": 3, "active_window_id": null}}));
        assert_eq!(front(&m), None);
    }

    #[test]
    fn strange_events_do_no_harm() {
        let mut m = model();
        for e in [
            json!(null),
            json!("Text"),
            json!({}),
            json!({"Tomorrow": {"new": [1, 2]}}),
            json!({"WorkspaceActivated": {"id": 99, "focused": true}}),
            json!({"WorkspaceActivated": 1}),
            json!({"WindowClosed": {"id": 99}}),
            json!({"WindowLayoutsChanged": {"changes": [[99, {}], [1], 7]}}),
            json!({"WindowOpenedOrChanged": {"window": {"id": "x"}}}),
        ] {
            m.apply(&e);
        }
        // Without a layout, as from an old niri.
        m.apply(&json!({"WindowOpenedOrChanged": {"window": {"id": 1, "workspace_id": 1}}}));
        let state = m.state(&mut Games::default());
        assert!(state.fullscreen.is_empty() && state.focused.is_some());
    }

    /// Answers as niri does. Each text in the channel goes to the one that follows.
    fn fake(socket: &Path, events: Receiver<Value>) -> thread::JoinHandle<()> {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            let mut follower = None;
            while follower.is_none() {
                follower = answer(&listener);
            }
            let mut follower = follower.unwrap();
            listener.set_nonblocking(true).unwrap();
            loop {
                match events.recv_timeout(Duration::from_millis(5)) {
                    Ok(e) => writeln!(follower, "{e}").unwrap(),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        answer(&listener);
                    }
                    Err(_) => return,
                }
            }
        })
    }

    fn answer(listener: &UnixListener) -> Option<UnixStream> {
        let (mut stream, _) = listener.accept().ok()?;
        stream.set_nonblocking(false).unwrap();
        let mut question = String::new();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        reader.read_line(&mut question).unwrap();
        if question.trim() == "\"Outputs\"" {
            let off = json!({"logical": null});
            let on = json!({"logical": {"x": 0, "y": 0, "width": 1344, "height": 872}});
            let all = json!({"Ok": {"Outputs": {"A": on, "C": off}}});
            writeln!(stream, "{all}").unwrap();
            return None;
        }
        assert_eq!(question, "\"EventStream\"\n");
        writeln!(stream, "{}", json!({"Ok": "Handled"})).unwrap();
        Some(stream)
    }

    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("island-niri-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn follows_niri_and_finds_it_again() {
        let folder = folder("fake");
        let first = folder.join("niri.wayland-9.100.sock");
        let (sender, got) = channel::<Event>();
        let begin = |socket: &Path| {
            let (events, receiver) = channel();
            let thread = fake(socket, receiver);
            events
                .send(json!({"WorkspacesChanged": {"workspaces": [
                    a_workspace(1, "A", true, true, 1)]}}))
                .unwrap();
            let full = a_window(1, 1, layout([1344., 872.], Some([0., 0.])));
            let all = json!({"WindowsChanged": {"windows": [full]}});
            events.send(all).unwrap();
            (events, thread)
        };
        let next = || match got.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::State(s) => s,
            Event::News(n) => panic!("{n:?}"),
        };

        let (events, thread) = begin(&first);
        let handle = start_at(first.clone(), move |s| sender.send(s).is_ok()).unwrap();
        let state = next();
        assert!(state.fullscreen.contains("A") && !state.overview);
        assert_eq!(state.focused.unwrap().app_id, "app1");
        events
            .send(json!({"OverviewOpenedOrClosed": {"is_open": true}}))
            .unwrap();
        assert!(next().overview);
        // No news: nobody hears of it.
        events.send(json!({"Unknown": {}})).unwrap();
        events
            .send(json!({"OverviewOpenedOrClosed": {"is_open": true}}))
            .unwrap();
        assert!(got.recv_timeout(Duration::from_millis(150)).is_err());

        // First the state, then its news.
        let change = json!({"ScreenshotCaptured": {"path": null}});
        let closed = json!({"OverviewOpenedOrClosed": {"is_open": false}});
        events.send(closed).unwrap();
        assert!(!next().overview);
        events.send(change).unwrap();
        let news = got.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(news, Event::News(News::Screenshot { path: None }));

        let cast = json!({"stream_id": 1, "is_active": true});
        events
            .send(json!({"CastStartedOrChanged": {"cast": cast}}))
            .unwrap();
        assert_eq!(next().casts.len(), 1);

        // It ends, and starts again with another number.
        drop(events);
        thread.join().unwrap();
        std::fs::remove_file(&first).unwrap();
        assert_eq!(next(), State::default());
        let (events, thread) = begin(&folder.join("niri.wayland-9.200.sock"));
        let state = next();
        assert!(state.fullscreen.contains("A") && state.casts.is_empty());

        // The thread ends with the handle, also while it waits for events.
        drop(handle);
        let end = Instant::now() + Duration::from_secs(5);
        while got.try_recv() != Err(std::sync::mpsc::TryRecvError::Disconnected) {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(5));
        }
        drop(events);
        thread.join().unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn knows_games() {
        assert!(is_game_id("steam_app_620") && is_game_id("gamescope"));
        assert!(!is_game_id("steam") && !is_game_id("org.gnome.Nautilus"));
        for (variable, game) in [
            ("SteamAppId=620", true),
            ("SteamAppId=0", false),
            ("SteamAppId=", false),
            ("STEAM_COMPAT_DATA_PATH=/x", true),
            ("LD_PRELOAD=:/usr/lib/libgamemodeauto.so.0", true),
            ("LD_PRELOAD=/usr/lib/libfoo.so", false),
            ("WINEPREFIX=/x", false),
        ] {
            assert_eq!(is_game_variable(variable.as_bytes()), game, "{variable}");
        }
    }

    #[test]
    fn looks_at_the_parents_of_a_process() {
        let run = |game: bool| {
            let mut c = Command::new("sh");
            // The child has lost the variable.
            c.args(["-c", "env -u SteamAppId sleep 30 & echo $!; wait"]);
            for v in GAME_VARIABLES.iter().chain(&["LD_PRELOAD"]) {
                c.env_remove(v);
            }
            if game {
                c.env("SteamAppId", "620");
            }
            let mut shell = c.stdout(std::process::Stdio::piped()).spawn().unwrap();
            let mut line = String::new();
            let out = shell.stdout.take().unwrap();
            BufReader::new(out).read_line(&mut line).unwrap();
            let child: u32 = line.trim().parse().unwrap();
            let found = started_as_game(child);
            // The one of the shell, as the program is not everywhere.
            let kill = format!("kill {child}");
            let _ = Command::new("sh").args(["-c", &kill]).status();
            shell.wait().unwrap();
            found
        };
        assert!(run(true));
        assert!(!run(false));
        assert!(!started_as_game(u32::MAX));
    }

    #[test]
    fn reads_desktop_entries() {
        let folder = folder("entries");
        let apps = folder.join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        let write = |name: &str, text: &str| {
            let text =
                format!("[Desktop Entry]\nName=x\n{text}\n[Desktop Action a]\nCategories=Game\n");
            std::fs::write(apps.join(format!("{name}.desktop")), text).unwrap();
        };
        write("org.example.Chess", "Categories=Qt;Game;BoardGame;");
        write("editor", "Categories=Utility;GameTool;");
        write("odd", "StartupWMClass=Quake\nCategories=Game;");
        write("steam", "Categories=Network;Game;");
        write("com.heroicgameslauncher.hgl", "Categories=Game;");
        let is = |id: &str| is_game_entry(std::slice::from_ref(&folder), id);
        assert!(is("org.example.Chess") && is("quake"));
        for id in [
            "editor",
            "steam",
            "unknown",
            "",
            "../x",
            "com.heroicgameslauncher.hgl",
        ] {
            assert!(!is(id), "{id}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    fn track(entry: &str) -> Track {
        Track {
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            art: None,
            art_id: 0,
            art_pending: false,
            playing: true,
            position: 0.,
            measured: Instant::now(),
            length: 0.,
            shuffle: None,
            repeat: None,
            can_seek: false,
            can_go_next: false,
            can_go_previous: false,
            link: None,
            player: "org.mpris.MediaPlayer2.x".into(),
            source: Source {
                desktop_entry: Some(entry.into()),
                ..Source::default()
            },
        }
    }

    const ALL: Hidden = Hidden {
        island: true,
        activities: true,
        playing: true,
    };
    const ACTIVITIES: Hidden = Hidden {
        island: false,
        ..ALL
    };
    const NOTHING: Hidden = Hidden {
        island: false,
        activities: false,
        playing: false,
    };

    #[test]
    fn hides_as_the_table_says() {
        use Shape::{Notch, Pill, Simulated};
        let config = Config::default();
        let gaming = Config {
            hide_while_gaming: true,
            ..Config::default()
        };
        let fullscreen = State {
            fullscreen: ["A".to_owned()].into(),
            ..State::default()
        };
        let overview = State {
            overview: true,
            ..State::default()
        };
        let game = State {
            focused: Some(Focused {
                game: true,
                output: Some("B".into()),
                ..Focused::default()
            }),
            ..State::default()
        };
        let of = |s: &State, c: &Config, shape, locked| hidden(s, c, "A", shape, None, locked);
        for shape in [Simulated, Pill] {
            assert_eq!(of(&fullscreen, &config, shape, false), ALL);
            assert_eq!(of(&fullscreen, &config, shape, true), NOTHING);
            assert_eq!(of(&overview, &config, shape, false), ALL);
            assert_eq!(of(&game, &config, shape, false), NOTHING);
            assert_eq!(of(&game, &gaming, shape, false), ALL);
            // Unlike the other way round, the lock activity does not keep it.
            assert_eq!(of(&game, &gaming, shape, true), ALL);
        }
        assert_eq!(of(&fullscreen, &config, Notch, false), ACTIVITIES);
        assert_eq!(of(&fullscreen, &config, Notch, true), NOTHING);
        assert_eq!(of(&overview, &config, Notch, true), ACTIVITIES);
        assert_eq!(of(&game, &gaming, Notch, false), ACTIVITIES);
        assert_eq!(of(&game, &gaming, Notch, true), NOTHING);
        // Another display.
        let other = hidden(&fullscreen, &config, "B", Pill, None, false);
        assert_eq!(other, NOTHING);

        let off = Config {
            hide_while_in_fullscreen: false,
            hide_while_in_mission_control: false,
            ..Config::default()
        };
        assert_eq!(of(&fullscreen, &off, Pill, false), NOTHING);
        assert_eq!(of(&overview, &off, Pill, false), NOTHING);
    }

    #[test]
    fn only_the_music_hides_for_its_program() {
        let mut config = Config::default();
        let state = State {
            focused: Some(Focused {
                app_id: "spotify".into(),
                ..Focused::default()
            }),
            ..State::default()
        };
        let (spotify, other) = (track("spotify"), track("mpv"));
        let of = |c: &Config, t| hidden(&state, c, "A", Shape::Pill, t, false);
        assert_eq!(of(&config, Some(&spotify)), NOTHING);
        config.hide_while_source_is_active = true;
        let playing = Hidden {
            playing: true,
            ..NOTHING
        };
        assert_eq!(of(&config, Some(&spotify)), playing);
        assert_eq!(of(&config, Some(&other)), NOTHING);
        assert_eq!(of(&config, None), NOTHING);
    }

    #[test]
    fn chooses_displays() {
        let display = |name: &str, x, y| Display {
            name: name.into(),
            make: "Dell Inc.".into(),
            model: format!("U{name}"),
            position: (x, y),
        };
        let mut config = Config::default();
        let desk = [display("DP-1", 1344, 0), display("eDP-1", 0, 0)];
        assert_eq!(with_island(&desk, &config), ["eDP-1"]);
        // The external one is at the origin.
        let left = [display("eDP-1", 2560, 300), display("DP-1", 0, 0)];
        assert_eq!(with_island(&left, &config), ["DP-1"]);
        // Nobody is there.
        let away = [display("DP-2", -1920, 0), display("DP-1", 10, 10)];
        assert_eq!(with_island(&away, &config), ["DP-1"]);
        assert!(with_island(&[], &config).is_empty());

        config.show_on_display = ShowOn::BuiltIn;
        assert_eq!(with_island(&left, &config), ["eDP-1"]);
        assert!(with_island(&away, &config).is_empty());
        config.show_on_display = ShowOn::All;
        assert_eq!(with_island(&left, &config), ["eDP-1", "DP-1"]);
        config.show_on_display = ShowOn::Specific;
        assert!(with_island(&left, &config).is_empty());
        for name in ["DP-1", "dell inc. udp-1"] {
            config.display_name = name.into();
            assert_eq!(with_island(&left, &config), ["DP-1"]);
        }
    }
}
