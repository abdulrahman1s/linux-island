//! The music of other programs, over MPRIS (D-Bus).
//!
//! One thread sleeps until the bus, a command or a deadline wakes it. A change only says that
//! something is new: shortly after it all properties are read at once, because browsers send one
//! change in several signals and never announce the position.
//!
//! Titles and addresses come from web pages, so nothing here trusts them.

use std::{
    collections::{BTreeMap, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    num::NonZeroU32,
    os::unix::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::PathBuf,
    pin::Pin,
    process::{Command as Program, Stdio},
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
    Connection, MessageStream, ObjectPath, OwnedObjectPath, OwnedVariant, Variant,
    export::{futures_core::Stream, serde::Serialize},
    message::{Flags, Message, Type},
};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
/// It repeats what another player says.
const PROXY: &str = "org.mpris.MediaPlayer2.playerctld";

/// For the other signals of the same change.
const COALESCE: Duration = Duration::from_millis(50);
/// After a new track: browsers know its length and position only then.
const RECHECK: Duration = Duration::from_secs(1);
const AFTER_SEEK: Duration = Duration::from_millis(200);
const GIVE_UP: Duration = Duration::from_secs(1);
/// How long the picture of the track before stays while the new one is on its way.
const OLD_ART: Duration = Duration::from_secs(2);
/// Browsers often name two pictures, one right after the other. Only the last one is shown.
const ART_SETTLE: Duration = Duration::from_millis(250);
/// Browsers leave between two tracks, for 0.4 to 2.5 s when it was measured. After the first time
/// the track counts as paused, after the second one it is gone.
const AWAY: Duration = Duration::from_millis(500);
const GONE: Duration = Duration::from_secs(3);
const MAX_ART: usize = 8 << 20;
const MAX_LOADS: usize = 4;
const MAX_TEXT: usize = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Its address on the web.
    pub link: Option<String>,
    /// An encoded picture.
    pub art: Option<Arc<[u8]>>,
    /// Another picture has another number, and so has a track without one.
    pub art_id: u64,
    /// The picture is still on its way. Until then `art` and `art_id` are those of the track
    /// before, so that a new track changes them only once. The first track has none to show.
    pub art_pending: bool,
    pub playing: bool,
    /// Seconds, at `measured`.
    pub position: f64,
    pub measured: Instant,
    /// 0 if unknown, as in a live stream.
    pub length: f64,
    /// `None` if the player does not have it.
    pub shuffle: Option<bool>,
    pub repeat: Option<Repeat>,
    pub can_seek: bool,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    /// Its name on the bus.
    pub player: String,
    pub source: Source,
}

/// The program of a player, as far as it is known. See `is_window`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Source {
    /// Of a proxy, if the program is in a sandbox.
    pub pid: Option<u32>,
    pub desktop_entry: Option<String>,
    /// For people, such as "Brave Origin".
    pub identity: Option<String>,
}

impl Track {
    /// Whether a window belongs to the player. Sandboxed programs have another process, and some
    /// browsers give the desktop entry of another one, so any match counts.
    pub fn is_window(&self, app_id: &str, pid: Option<u32>) -> bool {
        let plain = |s: &str| {
            s.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        };
        let last = |s: &str| plain(s.rsplit('.').next().unwrap_or_default());
        let ids = [plain(app_id), last(app_id)];
        let same = |s: String| !s.is_empty() && ids.contains(&s);
        let source = &self.source;
        let entry = source.desktop_entry.as_deref();
        let bus = self.player.strip_prefix(PREFIX).unwrap_or_default();
        (pid.is_some() && pid == source.pid)
            || entry.is_some_and(|e| same(plain(e)) || same(last(e)))
            || source.identity.as_deref().is_some_and(|i| same(plain(i)))
            || same(plain(bus.split('.').next().unwrap_or_default()))
    }

    pub fn position_at(&self, now: Instant) -> f64 {
        moved(self.position, self.measured, self.playing, self.length, now)
    }

    /// Whether `new` says nothing that could not be known from this one.
    fn predicts(&self, new: &Self) -> bool {
        let now = new.measured.max(self.measured);
        (self.position_at(now) - new.position_at(now)).abs() < 0.3
            && self.title == new.title
            && self.artist == new.artist
            && self.album == new.album
            && self.art_id == new.art_id
            && self.art.is_some() == new.art.is_some()
            && self.art_pending == new.art_pending
            && self.playing == new.playing
            && self.length == new.length
            && self.link == new.link
            && self.shuffle == new.shuffle
            && self.repeat == new.repeat
            && self.can_seek == new.can_seek
            && self.can_go_next == new.can_go_next
            && self.can_go_previous == new.can_go_previous
            && self.player == new.player
            && self.source == new.source
    }
}

fn moved(position: f64, measured: Instant, playing: bool, length: f64, now: Instant) -> f64 {
    let moved = if playing {
        now.saturating_duration_since(measured).as_secs_f64()
    } else {
        0.
    };
    let end = if length > 0. { length } else { f64::MAX };
    (position + moved).clamp(0., end)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    /// To this many seconds from the start.
    Seek(f64),
    Shuffle(bool),
    Repeat(Repeat),
    /// Show the window of the player.
    Raise,
    /// Pauses all players that play.
    Hush,
    /// Ends `Hush`. With `true`, those play again that nobody has touched since.
    Unhush(bool),
}

enum Event {
    Command(Command),
    Only(Option<String>),
    Art(ArtKey, Option<Arc<[u8]>>),
    Stop,
}

/// Ends the thread when dropped.
pub struct Handle {
    events: Sender<Event>,
    thread: Thread,
}

impl Handle {
    /// To the player of the last track that was reported.
    pub fn send(&self, command: Command) {
        self.event(Event::Command(command));
    }

    /// Only players with this in their name, such as `spotify`. `None`: all.
    pub fn only(&self, name: Option<String>) {
        self.event(Event::Only(name));
    }

    fn event(&self, event: Event) {
        // Fails only if the thread has ended, and then there is no player.
        let _ = self.events.send(event);
        self.thread.unpark();
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.event(Event::Stop);
    }
}

/// Calls `changed` in a thread for each change, until it returns `false`. `None` is no music, which
/// is not reported at the start.
pub fn start(changed: impl Fn(Option<Track>) -> bool + Send + 'static) -> Result<Handle> {
    let (connection, stream) = zbus::block_on(connect()).context("no session bus")?;
    let (events, receiver) = channel();
    let sender = events.clone();
    let thread = thread::Builder::new()
        .name("mpris".into())
        .spawn(move || {
            Service {
                connection,
                events: sender,
                changed: Box::new(changed),
                players: BTreeMap::new(),
                names: None,
                starts: 0,
                only: None,
                shown: None,
                lost: None,
                art: Art::default(),
                loads: 0,
                hushed: BTreeMap::new(),
                alive: true,
            }
            .run(stream, &receiver);
        })?
        .thread()
        .clone();
    Ok(Handle { events, thread })
}

async fn connect() -> zbus::Result<(Connection, MessageStream)> {
    let connection = Connection::session().await?;
    let changes = format!("type='signal',path='{PATH}'");
    for rule in [
        format!(
            "type='signal',sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',\
             arg0namespace='{ROOT}'"
        ),
        format!("{changes},interface='{PROPERTIES}',member='PropertiesChanged',arg0='{PLAYER}'"),
        format!("{changes},interface='{PLAYER}',member='Seeked'"),
    ] {
        connection
            .call_method(
                Some(BUS),
                "/org/freedesktop/DBus",
                Some(BUS),
                "AddMatch",
                &rule,
            )
            .await?;
    }
    let stream = MessageStream::from(&connection);
    Ok((connection, stream))
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

type Properties = HashMap<String, OwnedVariant>;

/// What a player says, without the position.
#[derive(Clone, Debug, Default, PartialEq)]
struct Info {
    title: String,
    artist: String,
    album: String,
    link: Option<String>,
    art: String,
    track: Option<OwnedObjectPath>,
    length: f64,
    playing: bool,
    stopped: bool,
    shuffle: Option<bool>,
    repeat: Option<Repeat>,
    can_seek: bool,
    can_go_next: bool,
    can_go_previous: bool,
}

struct Question {
    serial: NonZeroU32,
    give_up: Instant,
    recheck: bool,
}

#[derive(Default)]
struct Player {
    /// Its unique name, which signals come from.
    owner: String,
    source: Source,
    properties: Properties,
    info: Info,
    position: f64,
    measured: Option<Instant>,
    /// Counts up over all players. 0 if it has never played.
    started: u64,
    read_at: Option<Instant>,
    recheck_at: Option<Instant>,
    question: Option<Question>,
    root_question: Option<NonZeroU32>,
    pid_question: Option<NonZeroU32>,
}

impl Player {
    fn position_at(&self, now: Instant) -> f64 {
        let measured = self.measured.unwrap_or(now);
        moved(
            self.position,
            measured,
            self.info.playing,
            self.info.length,
            now,
        )
    }

    fn usable(&self) -> bool {
        !self.info.stopped && !self.info.title.is_empty()
    }

    fn deadline(&self) -> Option<Instant> {
        match &self.question {
            Some(q) => Some(q.give_up),
            None => self.read_at.into_iter().chain(self.recheck_at).min(),
        }
    }

    /// Takes over the properties. `true` if it is another track.
    fn settle(&mut self, now: Instant, starts: &mut u64) -> bool {
        let new = Info::read(&self.properties);
        let other = (&new.title, &new.artist) != (&self.info.title, &self.info.artist);
        let expected = if other { 0. } else { self.position_at(now) };
        // Only true now, so it must not be found again later.
        let position = self.properties.remove("Position");
        let position = position.and_then(|p| number(&p)).map(|p| p / 1e6);
        self.position = match position {
            // Of the track before.
            Some(p) if other && new.length > 0. && p > new.length => 0.,
            Some(p) => p.max(0.),
            None => expected,
        };
        self.measured = Some(now);
        if new.playing && !self.info.playing {
            *starts += 1;
            self.started = *starts;
        }
        let other = other || new.art != self.info.art;
        self.info = new;
        other
    }
}

fn plain<'a, 'v>(mut v: &'a Variant<'v>) -> &'a Variant<'v> {
    while let Variant::Variant(inner) = v {
        v = inner;
    }
    v
}

fn string<'a>(v: &'a Variant<'_>) -> Option<&'a str> {
    match plain(v) {
        Variant::Str(s) => Some(s.as_str()),
        Variant::ObjectPath(p) => Some(p.as_str()),
        _ => None,
    }
}

fn number(v: &Variant<'_>) -> Option<f64> {
    let n = match plain(v) {
        Variant::I64(n) => *n as f64,
        Variant::U64(n) => *n as f64,
        Variant::I32(n) => f64::from(*n),
        Variant::U32(n) => f64::from(*n),
        Variant::F64(n) => *n,
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn boolean(v: &Variant<'_>) -> Option<bool> {
    match plain(v) {
        Variant::Bool(b) => Some(*b),
        _ => None,
    }
}

/// One line of a sensible length.
pub fn clean(s: &str) -> String {
    let line: String = s
        .chars()
        .take(MAX_TEXT)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    line.trim().to_owned()
}

/// A list, or a single string from players that do not follow the specification.
fn names(v: &Variant<'_>) -> String {
    let list = match plain(v) {
        Variant::Array(a) => a.inner().iter().filter_map(string).collect(),
        v => string(v).into_iter().collect::<Vec<_>>(),
    };
    let list: Vec<_> = list
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    clean(&list.join(", "))
}

impl Info {
    fn read(properties: &Properties) -> Self {
        let get = |name: &str| properties.get(name).map(|v| &**v);
        let mut info = Self {
            can_seek: get("CanSeek").and_then(boolean).unwrap_or(false),
            can_go_next: get("CanGoNext").and_then(boolean).unwrap_or(false),
            can_go_previous: get("CanGoPrevious").and_then(boolean).unwrap_or(false),
            shuffle: get("Shuffle").and_then(boolean),
            repeat: get("LoopStatus").and_then(string).and_then(|s| match s {
                "None" => Some(Repeat::Off),
                "Playlist" => Some(Repeat::All),
                "Track" => Some(Repeat::One),
                _ => None,
            }),
            ..Self::default()
        };
        match get("PlaybackStatus").and_then(string) {
            Some("Playing") => info.playing = true,
            Some("Paused") => {}
            _ => info.stopped = true,
        }
        let Some(Variant::Dict(metadata)) = get("Metadata").map(plain) else {
            return info;
        };
        let (mut file, mut album_artist) = (String::new(), String::new());
        for (key, value) in metadata.iter() {
            let text = || string(value).unwrap_or_default();
            match string(key).unwrap_or_default() {
                "xesam:title" => info.title = clean(text()),
                "xesam:artist" => info.artist = names(value),
                "xesam:albumArtist" => album_artist = names(value),
                "xesam:album" => info.album = clean(text()),
                "xesam:url" => {
                    file = file_name(text()).unwrap_or_default();
                    let link = text();
                    let plain = link.len() < 2048 && !link.contains(char::is_whitespace);
                    info.link = (is_remote(link) && plain).then(|| link.to_owned());
                }
                "mpris:artUrl" => info.art = text().to_owned(),
                "mpris:trackid" => {
                    let id = ObjectPath::try_from(text()).ok();
                    info.track = id.filter(|p| !p.ends_with("/NoTrack")).map(Into::into);
                }
                "mpris:length" => {
                    // Live streams have the largest number there is.
                    let seconds = number(value).unwrap_or_default() / 1e6;
                    let sensible = (0. ..30. * 86400.).contains(&seconds);
                    info.length = if sensible { seconds } else { 0. };
                }
                _ => {}
            }
        }
        if info.artist.is_empty() {
            info.artist = album_artist;
        }
        if info.title.is_empty() {
            info.title = file;
        }
        info
    }
}

fn file_name(url: &str) -> Option<String> {
    let path = file_path(url)?;
    Some(clean(&path.file_name()?.to_string_lossy()))
}

fn is_wanted(name: &str, only: Option<&str>) -> bool {
    let name = name.strip_prefix(ROOT).unwrap_or(name).to_lowercase();
    only.is_none_or(|only| name.contains(&only.to_lowercase()))
}

/// The one that started last, also of those that have paused since.
fn choose<'a>(
    players: &'a BTreeMap<String, Player>,
    shown: Option<&str>,
    only: Option<&str>,
) -> Option<&'a str> {
    players
        .iter()
        .filter(|(name, p)| p.usable() && is_wanted(name, only))
        .max_by_key(|(name, p)| (p.info.playing, p.started, Some(name.as_str()) == shown))
        .map(|(name, _)| name.as_str())
}

/// Address, and the track if the same address can have another picture.
type ArtKey = (String, String);

#[derive(Default)]
struct Art {
    key: ArtKey,
    bytes: Option<Arc<[u8]>>,
    id: u64,
    /// Not loaded yet, and no thread does it.
    wanted: bool,
    /// Once is not the end: perhaps the file was not written yet.
    failures: u32,
    /// `bytes` and `id` are of the track before, until this moment at the latest.
    old_until: Option<Instant>,
    /// Loaded, but another one may follow until this moment. `None` inside if there is none.
    ready: Option<(Instant, Option<Arc<[u8]>>)>,
    asked_at: Option<Instant>,
}

impl Art {
    /// There is a picture, or there will be none.
    fn show(&mut self, bytes: Option<Arc<[u8]>>) {
        self.id = bytes.as_ref().map_or_else(|| hash(&self.key), hash);
        self.bytes = bytes;
        self.old_until = None;
        self.ready = None;
    }

    fn deadlines(&self) -> impl Iterator<Item = Instant> {
        let ready = self.ready.as_ref().map(|(at, _)| *at);
        [self.old_until, ready].into_iter().flatten()
    }
}

fn hash(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

fn is_remote(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

struct Service {
    /// What the user has chosen.
    only: Option<String>,
    connection: Connection,
    events: Sender<Event>,
    changed: Box<dyn Fn(Option<Track>) -> bool + Send>,
    players: BTreeMap<String, Player>,
    /// The question for the players that were there before.
    names: Option<NonZeroU32>,
    starts: u64,
    shown: Option<Track>,
    /// Since when the player of `shown` has nothing to show.
    lost: Option<Instant>,
    art: Art,
    loads: usize,
    alive: bool,
    /// The players that `Hush` has paused, and whether they have said so.
    hushed: BTreeMap<String, bool>,
}

impl Service {
    fn run(mut self, mut stream: MessageStream, events: &Receiver<Event>) {
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        let mut context = Context::from_waker(&waker);
        self.names = self.ask(BUS, "/org/freedesktop/DBus", BUS, "ListNames", &());
        while self.alive {
            while let Ok(e) = events.try_recv() {
                self.event(e);
            }
            let idle = match Pin::new(&mut stream).poll_next(&mut context) {
                Poll::Ready(Some(Ok(m))) => {
                    self.message(&m);
                    false
                }
                Poll::Ready(Some(Err(_))) => false,
                Poll::Ready(None) => {
                    self.players.clear();
                    self.publish();
                    return;
                }
                Poll::Pending => true,
            };
            self.meet_deadlines();
            if !idle || !self.alive {
                continue;
            }
            let players = self.players.values().filter_map(Player::deadline);
            match players
                .chain(self.art.deadlines())
                .chain(self.lost_deadline())
                .min()
            {
                Some(t) => thread::park_timeout(t.saturating_duration_since(Instant::now())),
                None => thread::park(),
            }
        }
    }

    /// Sends without waiting, so that a player that hangs holds up nothing.
    fn call(
        &self,
        to: &str,
        path: &str,
        interface: &str,
        method: &str,
        flags: Flags,
        body: &(impl Serialize + zbus::DynamicType),
    ) -> zbus::Result<NonZeroU32> {
        let message = Message::method_call(path, method)
            .destination(to)
            .interface(interface)
            // A name without a program must not start one.
            .with_flags(flags | Flags::NO_AUTO_START)
            .build(body)?;
        zbus::block_on(self.connection.send(&message))?;
        Ok(message.primary_header().serial_num())
    }

    fn ask(
        &self,
        to: &str,
        path: &str,
        interface: &str,
        method: &str,
        body: &(impl Serialize + zbus::DynamicType),
    ) -> Option<NonZeroU32> {
        self.call(to, path, interface, method, Flags::empty(), body)
            .ok()
    }

    fn add(&mut self, name: &str, owner: &str) {
        if !name.starts_with(PREFIX) || name == PROXY {
            return;
        }
        let player = Player {
            owner: owner.to_owned(),
            read_at: Some(Instant::now()),
            root_question: self.ask(name, PATH, PROPERTIES, "GetAll", &ROOT),
            pid_question: self.ask(
                BUS,
                "/org/freedesktop/DBus",
                BUS,
                "GetConnectionUnixProcessID",
                &name,
            ),
            ..Player::default()
        };
        self.players.insert(name.to_owned(), player);
    }

    fn meet_deadlines(&mut self) {
        let now = Instant::now();
        let due = |t: Option<Instant>| t.is_some_and(|t| t <= now);
        let names: Vec<_> = self
            .players
            .iter()
            .filter(|(_, p)| due(p.deadline()))
            .map(|(name, _)| name.clone())
            .collect();
        for name in names {
            if self.players[&name].question.is_some() {
                // What the signals said has to do.
                self.settle(&name);
                continue;
            }
            let serial = self.ask(&name, PATH, PROPERTIES, "GetAll", &PLAYER);
            let Some(p) = self.players.get_mut(&name) else {
                continue;
            };
            let recheck = due(p.recheck_at);
            p.read_at = None;
            if recheck {
                p.recheck_at = None;
            }
            p.question = serial.map(|serial| Question {
                serial,
                give_up: now + GIVE_UP,
                recheck,
            });
        }
        if let Some((_, bytes)) = self.art.ready.take_if(|(at, _)| *at <= now) {
            self.art.show(bytes);
            self.publish();
        }
        if due(self.lost_deadline()) {
            self.publish();
        }
        if due(self.art.old_until) {
            self.art.show(None);
            self.publish();
        }
    }

    fn settle(&mut self, name: &str) {
        let now = Instant::now();
        let Some(p) = self.players.get_mut(name) else {
            return;
        };
        let recheck = p.question.take().is_some_and(|q| q.recheck);
        let other = p.settle(now, &mut self.starts);
        // Without any properties it was probably asked before it was ready.
        if !recheck && (other || p.properties.is_empty()) {
            p.recheck_at = Some(now + RECHECK);
        }
        if recheck && self.art.old_until.is_some() {
            if self.art.key.0.is_empty() {
                // It had the time to name one.
                self.art.show(None);
            } else if self.art.failures == 1 {
                self.art.wanted = true;
            }
        }
        self.publish();
    }

    fn message(&mut self, m: &Message) {
        let header = m.header();
        let sender = header.sender().map(|s| s.as_str()).unwrap_or_default();
        match m.message_type() {
            Type::MethodReturn | Type::Error => {
                if let Some(serial) = header.reply_serial() {
                    self.reply(serial, sender, m);
                }
            }
            Type::Signal => match header.member().map(|m| m.as_str()) {
                Some("NameOwnerChanged") if sender == BUS => {
                    if let Ok((name, _, owner)) = m.body().deserialize::<(String, String, String)>()
                    {
                        let gone = self.players.remove(&name).is_some();
                        if !owner.is_empty() {
                            self.add(&name, &owner);
                        } else if gone {
                            self.publish();
                        }
                    }
                }
                Some("PropertiesChanged") => self.properties_changed(sender, m),
                Some("Seeked") => {
                    if let Ok(position) = m.body().deserialize::<i64>() {
                        self.seeked(sender, position as f64 / 1e6);
                    }
                }
                _ => {}
            },
            Type::MethodCall => {}
        }
    }

    fn reply(&mut self, serial: NonZeroU32, sender: &str, m: &Message) {
        let good = m.message_type() == Type::MethodReturn;
        if self.names == Some(serial) {
            self.names = None;
            for name in m.body().deserialize::<Vec<String>>().unwrap_or_default() {
                if !self.players.contains_key(&name) {
                    self.add(&name, "");
                }
            }
            return;
        }
        let body = m.body();
        let properties = || body.deserialize::<Properties>().ok().filter(|_| good);
        let found = self.players.iter_mut().find(|(_, p)| {
            p.root_question == Some(serial)
                || p.pid_question == Some(serial)
                || p.question.as_ref().is_some_and(|q| q.serial == serial)
        });
        let Some((name, p)) = found else { return };
        if p.pid_question == Some(serial) {
            p.pid_question = None;
            p.source.pid = body.deserialize::<u32>().ok().filter(|_| good);
            self.publish();
            return;
        }
        if sender.starts_with(':') {
            sender.clone_into(&mut p.owner);
        }
        if p.root_question == Some(serial) {
            p.root_question = None;
            let all = properties().unwrap_or_default();
            let text = |key| string(all.get(key)?).map(clean).filter(|s| !s.is_empty());
            p.source.desktop_entry = text("DesktopEntry").filter(|s| !s.contains('/'));
            p.source.identity = text("Identity");
            self.publish();
            return;
        }
        if let Some(all) = properties() {
            p.properties = all;
        }
        let name = name.clone();
        self.settle(&name);
    }

    fn properties_changed(&mut self, sender: &str, m: &Message) {
        let body = m.body();
        let Ok((interface, changed, _)) = body.deserialize::<(String, Properties, Vec<String>)>()
        else {
            return;
        };
        if interface != PLAYER {
            return;
        }
        let at = Instant::now() + COALESCE;
        // One program can have several names.
        for p in self.players.values_mut().filter(|p| p.owner == sender) {
            for (key, value) in &changed {
                if let Ok(value) = value.try_clone() {
                    p.properties.insert(key.clone(), value);
                }
            }
            p.read_at.get_or_insert(at);
        }
    }

    fn seeked(&mut self, sender: &str, position: f64) {
        for p in self.players.values_mut().filter(|p| p.owner == sender) {
            p.position = position.max(0.);
            p.measured = Some(Instant::now());
        }
        // During another change it may already belong to the next track.
        let busy = |p: &Player| p.owner == sender && (p.read_at.is_some() || p.question.is_some());
        if !self.players.values().any(busy) {
            self.publish();
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Stop => self.alive = false,
            Event::Command(c) => self.command(c),
            Event::Only(name) => self.only = name,
            Event::Art(key, bytes) => {
                self.loads -= 1;
                if key == self.art.key {
                    self.art.failures += u32::from(bytes.is_none());
                    if bytes.is_some() || self.art.failures > 1 {
                        match self.art.asked_at.map(|t| t + ART_SETTLE) {
                            Some(t) if t > Instant::now() => {
                                self.art.ready = Some((t, bytes));
                            }
                            _ => self.art.show(bytes),
                        }
                    }
                }
                self.publish();
            }
        }
    }

    fn hush(&mut self) {
        for (name, p) in &self.players {
            if p.info.playing && !self.hushed.contains_key(name) {
                let flags = Flags::NO_REPLY_EXPECTED;
                if self.call(name, PATH, PLAYER, "Pause", flags, &()).is_ok() {
                    self.hushed.insert(name.clone(), false);
                }
            }
        }
    }

    fn unhush(&mut self, resume: bool) {
        for name in std::mem::take(&mut self.hushed).into_keys() {
            let waits = self.players.get(&name).is_some_and(Player::usable);
            if resume && waits {
                let flags = Flags::NO_REPLY_EXPECTED;
                let _ = self.call(&name, PATH, PLAYER, "Play", flags, &());
            }
        }
    }

    /// One that plays again, or has gone, is no longer ours.
    fn watch_hushed(&mut self) {
        let players = &self.players;
        self.hushed.retain(|name, paused| {
            let Some(p) = players.get(name) else {
                return false;
            };
            let again = *paused && p.info.playing;
            *paused |= !p.info.playing;
            !again
        });
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Hush => return self.hush(),
            Command::Unhush(resume) => return self.unhush(resume),
            _ => {}
        }
        let Some(name) = self.shown.as_ref().map(|t| t.player.clone()) else {
            return;
        };
        let now = Instant::now();
        let Some(p) = self.players.get(&name) else {
            return;
        };
        let call = |interface: &str, method: &str| {
            self.call(
                &name,
                PATH,
                interface,
                method,
                Flags::NO_REPLY_EXPECTED,
                &(),
            )
        };
        let set = |property: &str, value: Variant<'_>| {
            let body = (PLAYER, property, value);
            self.call(
                &name,
                PATH,
                PROPERTIES,
                "Set",
                Flags::NO_REPLY_EXPECTED,
                &body,
            )
        };
        // Whatever fails, the island keeps showing what the player says.
        let _ = match command {
            Command::PlayPause => call(PLAYER, "PlayPause"),
            Command::Next => call(PLAYER, "Next"),
            Command::Previous => call(PLAYER, "Previous"),
            Command::Raise => call(ROOT, "Raise"),
            Command::Hush | Command::Unhush(_) => return,
            Command::Shuffle(on) => set("Shuffle", on.into()),
            Command::Repeat(r) => {
                let status = match r {
                    Repeat::Off => "None",
                    Repeat::All => "Playlist",
                    Repeat::One => "Track",
                };
                set("LoopStatus", status.into())
            }
            Command::Seek(to) => {
                if !to.is_finite() || !p.info.can_seek {
                    return;
                }
                let length = p.info.length;
                let to = to.clamp(0., if length > 0. { length } else { f64::MAX });
                let micros = |s: f64| (s * 1e6) as i64;
                let flags = Flags::NO_REPLY_EXPECTED;
                let sent = if let Some(track) = &p.info.track {
                    let body = (track, micros(to));
                    self.call(&name, PATH, PLAYER, "SetPosition", flags, &body)
                } else {
                    let by = micros(to - p.position_at(now));
                    self.call(&name, PATH, PLAYER, "Seek", flags, &by)
                };
                // Not every player says that it has moved.
                if let Some(p) = self.players.get_mut(&name) {
                    p.recheck_at = Some(now + AFTER_SEEK);
                }
                sent
            }
        };
    }

    fn lost_deadline(&self) -> Option<Instant> {
        let playing = self.shown.as_ref().is_some_and(|t| t.playing);
        self.lost.map(|t| t + if playing { AWAY } else { GONE })
    }

    fn publish(&mut self) {
        if !self.alive {
            return;
        }
        self.watch_hushed();
        // At the start the first answer is not always from the best player.
        if self.shown.is_none() && self.players.values().any(|p| p.question.is_some()) {
            return;
        }
        let now = Instant::now();
        let shown = self.shown.as_ref().map(|t| t.player.as_str());
        let only = self.only.as_deref();
        let chosen = choose(&self.players, shown, only);
        let lost = shown.is_some_and(|s| {
            !is_wanted(s, only) || !self.players.get(s).is_some_and(Player::usable)
        });
        // A paused one does not step in at once either.
        let plays = chosen.is_some_and(|name| self.players[name].info.playing);
        if lost && !plays {
            let since = *self.lost.get_or_insert(now);
            if now < since + GONE {
                if now >= since + AWAY
                    && let Some(track) = self.shown.as_mut().filter(|t| t.playing)
                {
                    track.position = track.position_at(since);
                    (track.measured, track.playing) = (now, false);
                    self.alive = (self.changed)(Some(track.clone()));
                }
                return;
            }
        }
        let Some(name) = chosen.map(str::to_owned) else {
            self.lost = None;
            self.art = Art::default();
            if self.shown.take().is_some() {
                self.alive = (self.changed)(None);
            }
            return;
        };
        self.lost = None;
        self.load_art(&name);
        let p = &self.players[&name];
        let info = p.info.clone();
        let track = Track {
            position: p.position_at(now),
            measured: now,
            title: info.title,
            artist: info.artist,
            album: info.album,
            art: self.art.bytes.clone(),
            art_id: self.art.id,
            art_pending: self.art.old_until.is_some(),
            playing: info.playing,
            length: info.length,
            link: info.link,
            shuffle: info.shuffle,
            repeat: info.repeat,
            can_seek: info.can_seek,
            can_go_next: info.can_go_next,
            can_go_previous: info.can_go_previous,
            source: p.source.clone(),
            player: name,
        };
        if self.shown.as_ref().is_some_and(|old| old.predicts(&track)) {
            return;
        }
        self.shown = Some(track.clone());
        self.alive = (self.changed)(Some(track));
    }

    fn load_art(&mut self, name: &str) {
        let info = &self.players[name].info;
        // Some players write each picture to the same file.
        let track = if is_remote(&info.art) || info.art.starts_with("data:") {
            String::new()
        } else {
            format!("{}\n{}\n{}", info.title, info.artist, info.album)
        };
        let key = (info.art.clone(), track);
        if key != self.art.key {
            self.art.wanted = !key.0.is_empty();
            self.art.failures = 0;
            self.art.ready = None;
            let now = Instant::now();
            self.art.asked_at = Some(now);
            self.art.old_until.get_or_insert(now + OLD_ART);
            self.art.key = key;
            if self.art.id == 0 {
                self.art.id = hash(&self.art.key);
            }
        }
        if !self.art.wanted || self.loads >= MAX_LOADS {
            return;
        }
        self.art.wanted = false;
        let (key, events, waiting) = (self.art.key.clone(), self.events.clone(), thread::current());
        let loader = thread::Builder::new()
            .name("artwork".into())
            .spawn(move || {
                let bytes = load(&key.0).filter(|b| !b.is_empty()).map(Arc::from);
                let _ = events.send(Event::Art(key, bytes));
                waiting.unpark();
            });
        if loader.is_ok() {
            self.loads += 1;
        }
    }
}

fn load(url: &str) -> Option<Vec<u8>> {
    if let Some(data) = url.strip_prefix("data:") {
        return decode_data(data);
    }
    if is_remote(url) {
        return download(url);
    }
    let path = file_path(url)?;
    // Opening a pipe or a device can do something, or wait forever.
    if !std::fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    const O_NONBLOCK: i32 = 0o4000;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .ok()?;
    // It may be another file by now.
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    read_limited(file)
}

fn read_limited(from: impl Read) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    from.take(MAX_ART as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= MAX_ART).then_some(bytes)
}

/// With the program curl, which saves a TLS library. There is no shell in between.
fn download(url: &str) -> Option<Vec<u8>> {
    let mut curl = Program::new("curl")
        // The first one keeps it from reading the user's configuration.
        .args(["-q", "--silent", "--fail", "--globoff", "--location"])
        .args(["--max-redirs", "3", "--proto", "=http,https"])
        .args(["--connect-timeout", "5", "--max-time", "10"])
        .args(["--max-filesize", &MAX_ART.to_string()])
        .args(["--url", url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let bytes = curl.stdout.take().and_then(read_limited);
    if bytes.is_none() {
        let _ = curl.kill();
    }
    let status = curl.wait().ok()?;
    bytes.filter(|_| status.success())
}

fn file_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let path = rest.starts_with('/').then(|| percent_decode(rest))?;
    Some(std::ffi::OsString::from_vec(path).into())
}

fn percent_decode(s: &str) -> Vec<u8> {
    let (mut out, mut rest) = (Vec::with_capacity(s.len()), s.as_bytes());
    while let Some((&first, after)) = rest.split_first() {
        let digit = |i: usize| char::from(*after.get(i)?).to_digit(16);
        if let (b'%', Some(a), Some(b)) = (first, digit(0), digit(1)) {
            out.push((a * 16 + b) as u8);
            rest = &after[2..];
        } else {
            out.push(first);
            rest = after;
        }
    }
    out
}

fn decode_data(data: &str) -> Option<Vec<u8>> {
    let (kind, body) = data.split_once(',')?;
    if body.len() > MAX_ART * 3 {
        return None;
    }
    let body = percent_decode(body);
    let bytes = if kind.ends_with(";base64") {
        decode_base64(&body)?
    } else {
        body
    };
    (bytes.len() <= MAX_ART).then_some(bytes)
}

fn decode_base64(s: &[u8]) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut count) = (Vec::with_capacity(s.len() / 4 * 3), 0_u32, 0);
    for &c in s {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, mpsc::RecvTimeoutError};

    type Pairs = Vec<(&'static str, Variant<'static>)>;

    fn properties(pairs: Pairs) -> Properties {
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.try_into().unwrap()))
            .collect()
    }

    fn song(title: &str, more: Pairs) -> Variant<'static> {
        let mut all: HashMap<String, Variant<'static>> =
            more.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        all.insert("xesam:title".into(), title.to_owned().into());
        all.into()
    }

    fn player(title: &str, status: &'static str, started: u64) -> Player {
        let all = properties(vec![
            ("PlaybackStatus", status.into()),
            ("Metadata", song(title, vec![])),
        ]);
        Player {
            info: Info::read(&all),
            started,
            ..Player::default()
        }
    }

    #[test]
    fn reads_metadata() {
        let artists = vec!["", "Ines Varga", " ", "نور"];
        for length in [Variant::I64(214_500_000), Variant::U64(214_500_000)] {
            let info = Info::read(&properties(vec![
                ("PlaybackStatus", "Playing".into()),
                ("LoopStatus", "Track".into()),
                ("Shuffle", false.into()),
                ("CanSeek", true.into()),
                (
                    "Metadata",
                    song(
                        " Glass\nhouse ",
                        vec![
                            ("mpris:length", length),
                            ("xesam:artist", artists.clone().into()),
                            ("mpris:trackid", "/a/b".into()),
                            ("mpris:artUrl", "https://a/b".into()),
                        ],
                    ),
                ),
            ]));
            assert_eq!(info.title, "Glass house");
            assert_eq!(info.artist, "Ines Varga, نور");
            assert_eq!(info.length, 214.5);
            assert_eq!(info.track.unwrap().as_str(), "/a/b");
            assert_eq!(info.art, "https://a/b");
            assert_eq!(info.repeat, Some(Repeat::One));
            assert_eq!(info.shuffle, Some(false));
            assert!(info.playing && info.can_seek && !info.stopped);
        }
    }

    #[test]
    fn bears_bad_metadata() {
        assert!(Info::read(&Properties::new()).stopped);
        let info = Info::read(&properties(vec![
            ("PlaybackStatus", 7_u32.into()),
            ("Metadata", "nothing".into()),
        ]));
        assert!(info.stopped && info.title.is_empty());
        let info = Info::read(&properties(vec![(
            "Metadata",
            song(
                "",
                vec![
                    ("mpris:length", i64::MAX.into()),
                    ("xesam:artist", "One".into()),
                    ("mpris:trackid", "not a path".into()),
                    ("xesam:url", "file:///music/A%20song.ogg".into()),
                ],
            ),
        )]));
        assert_eq!((info.length, info.track), (0., None));
        assert_eq!((&*info.title, &*info.artist), ("A song.ogg", "One"));
        assert_eq!(clean(&"ل".repeat(9999)).chars().count(), MAX_TEXT);
    }

    #[test]
    fn chooses_a_player() {
        let mut all = BTreeMap::new();
        assert_eq!(choose(&all, None, None), None);
        for (name, title, status, started) in [
            ("a", "A", "Playing", 1),
            ("b", "B", "Playing", 3),
            ("c", "C", "Paused", 4),
            ("d", "", "Playing", 5),
            ("e", "E", "Stopped", 6),
        ] {
            all.insert(name.to_owned(), player(title, status, started));
        }
        assert_eq!(choose(&all, Some("a"), None), Some("b"));
        all.remove("b");
        assert_eq!(choose(&all, Some("b"), None), Some("a"));
        // Nothing plays: the last one stays.
        all.insert("a".into(), player("A", "Paused", 7));
        assert_eq!(choose(&all, Some("a"), None), Some("a"));
        all.remove("a");
        assert_eq!(choose(&all, Some("a"), None), Some("c"));
        all.insert("b".into(), player("B", "Paused", 4));
        assert_eq!(choose(&all, Some("b"), None), Some("b"));
        assert_eq!(choose(&all, Some("c"), None), Some("c"));
        let spotify = format!("{ROOT}.spotify");
        all.insert(spotify.clone(), player("S", "Paused", 1));
        assert_eq!(choose(&all, None, Some("Spotify")), Some(&*spotify));
        assert_eq!(choose(&all, None, Some("mpris")), None);
    }

    #[test]
    fn corrects_positions() {
        let (mut p, mut starts, now) = (Player::default(), 0, Instant::now());
        let mut say = |p: &mut Player, title: &str, position: Option<i64>, at: u64| {
            let length = vec![("mpris:length", Variant::I64(100_000_000))];
            let mut all = vec![
                ("PlaybackStatus", "Playing".into()),
                ("Metadata", song(title, length)),
            ];
            all.extend(position.map(|n| ("Position", Variant::I64(n))));
            p.properties = properties(all);
            p.settle(now + Duration::from_secs(at), &mut starts)
        };
        assert!(say(&mut p, "A", Some(5_000_000), 0));
        assert_eq!(p.position, 5.);
        // Missing: it went on.
        assert!(!say(&mut p, "A", None, 10));
        assert_eq!(p.position, 15.);
        // Left from a longer track.
        assert!(say(&mut p, "B", Some(500_000_000), 20));
        assert_eq!(p.position, 0.);
        assert!(!say(&mut p, "B", Some(-5), 21));
        assert_eq!(p.position, 0.);
        assert_eq!(p.position_at(now + Duration::from_secs(999)), 100.);
        assert_eq!(p.started, 1);
    }

    #[test]
    fn loads_artwork_from_safe_places_only() {
        assert_eq!(load("data:image/png;base64,aGVsbG8%3D").unwrap(), b"hello");
        assert_eq!(load("data:,a%20b").unwrap(), b"a b");
        assert_eq!(load("data:;base64,a*b"), None);
        let folder = std::env::temp_dir().join(format!("linux island {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let url = |name: &str| format!("file://{}/{name}", folder.display()).replace(' ', "%20");
        std::fs::write(folder.join("a b"), b"picture").unwrap();
        assert_eq!(load(&url("a b")).unwrap(), b"picture");
        let big = std::fs::File::create(folder.join("big")).unwrap();
        big.set_len(MAX_ART as u64 + 1).unwrap();
        assert_eq!(load(&url("big")), None);
        let pipe = folder.join("pipe");
        assert!(
            Program::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(load(&url("pipe")), None);
        for bad in [
            "file:///dev/zero",
            "file:///tmp",
            "file://host/a",
            "/etc/hostname",
            "-o",
            "",
        ] {
            assert_eq!(load(bad), None, "{bad}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn finds_its_window() {
        let track = |player: &str, pid, entry: &str, identity: &str| Track {
            title: String::new(),
            artist: String::new(),
            link: None,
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
            player: format!("{PREFIX}{player}"),
            source: Source {
                pid: Some(pid),
                desktop_entry: Some(entry.into()),
                identity: Some(identity.into()),
            },
        };
        let sandboxed = track("brave.instance10", 7, "chromium-browser", "Brave Origin");
        assert!(sandboxed.is_window("brave-origin", Some(9)));
        assert!(sandboxed.is_window("anything", Some(7)));
        assert!(!sandboxed.is_window("com.mitchellh.ghostty", Some(9)));
        assert!(!sandboxed.is_window("", None));
        let t = track("spotify", 7, "", "");
        assert!(t.is_window("Spotify", None) && t.is_window("com.example.spotify", None));
        assert!(track("x", 7, "org.gnome.Music", "").is_window("org.gnome.Music", None));
    }

    /// A web server for one answer.
    fn serve(head: &'static str, body: Vec<u8>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a[1]", listener.local_addr().unwrap());
        thread::spawn(move || {
            use std::io::Write;
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.read(&mut [0; 2048]);
            thread::sleep(Duration::from_millis(150));
            let _ = s.write_all(format!("HTTP/1.0 {head}\r\n\r\n").as_bytes());
            let _ = s.write_all(&body);
        });
        url
    }

    #[test]
    fn downloads_with_a_limit() {
        if Program::new("curl").arg("-V").output().is_err() {
            return;
        }
        assert_eq!(load(&serve("200 OK", b"web".to_vec())).unwrap(), b"web");
        assert_eq!(load(&serve("404 No", b"web".to_vec())), None);
        assert_eq!(load(&serve("200 OK", vec![1; MAX_ART + 1])), None);
        assert_eq!(
            load(&serve("302 Go\r\nLocation: file:///etc/hostname", vec![])),
            None
        );
    }

    /// A player that answers from `properties` and writes down the other calls.
    struct Fake {
        connection: Connection,
        properties: Arc<Mutex<Properties>>,
        calls: Receiver<String>,
    }

    impl Fake {
        fn new(name: &str, pairs: Pairs) -> Self {
            let all = Arc::new(Mutex::new(properties(pairs)));
            let (sender, calls) = channel();
            let (shared, ready) = (all.clone(), channel());
            let name = format!("{PREFIX}{name}");
            thread::spawn(move || {
                zbus::block_on(async {
                    let c = Connection::session().await.unwrap();
                    let mut stream = MessageStream::from(&c);
                    c.request_name(name.as_str()).await.unwrap();
                    ready.0.send(c.clone()).unwrap();
                    while let Some(Ok(m)) =
                        std::future::poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await
                    {
                        if m.message_type() != Type::MethodCall {
                            continue;
                        }
                        let (header, body) = (m.header(), m.body());
                        let method = header.member().unwrap().as_str();
                        if method == "GetAll" {
                            let root = body.deserialize::<&str>().unwrap() == ROOT;
                            let answer = if root {
                                properties(vec![
                                    ("DesktopEntry", "org.fake.App".into()),
                                    ("Identity", "Fake Player".into()),
                                ])
                            } else {
                                let all = shared.lock().unwrap();
                                all.iter()
                                    .map(|(k, v)| (k.clone(), v.try_clone().unwrap()))
                                    .collect()
                            };
                            c.reply(&header, &answer).await.unwrap();
                            continue;
                        }
                        let text = match method {
                            "Set" => {
                                let (_, key, value) =
                                    body.deserialize::<(&str, &str, Variant<'_>)>().unwrap();
                                format!("{key} {value:?}")
                            }
                            "SetPosition" => {
                                let (track, to) =
                                    body.deserialize::<(ObjectPath<'_>, i64)>().unwrap();
                                format!("{method} {track} {to}")
                            }
                            "Seek" => format!("{method} {}", body.deserialize::<i64>().unwrap()),
                            _ => method.to_owned(),
                        };
                        let _ = sender.send(text);
                    }
                });
            });
            Self {
                connection: ready.1.recv().unwrap(),
                properties: all,
                calls,
            }
        }

        /// Changes them, and says so in one signal each.
        fn change(&self, pairs: Pairs) {
            for (key, value) in pairs {
                let value: OwnedVariant = value.try_into().unwrap();
                let signal = HashMap::from([(key, value.try_clone().unwrap())]);
                self.properties.lock().unwrap().insert(key.into(), value);
                let body = (PLAYER, signal, Vec::<String>::new());
                self.emit(PROPERTIES, "PropertiesChanged", &body);
            }
        }

        fn emit(&self, interface: &str, name: &str, body: &(impl Serialize + zbus::DynamicType)) {
            zbus::block_on(
                self.connection
                    .emit_signal(None::<&str>, PATH, interface, name, body),
            )
            .unwrap();
        }

        fn call(&self) -> String {
            self.calls.recv_timeout(Duration::from_secs(2)).unwrap()
        }
    }

    /// Runs itself again on a bus of its own, so that it never touches the user's players.
    #[test]
    fn follows_players_on_a_private_bus() {
        const INSIDE: &str = "LINUX_ISLAND_TEST_BUS";
        if std::env::var_os(INSIDE).is_some() {
            return on_private_bus();
        }
        let run = Program::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["follows_players_on_a_private_bus", "--nocapture"])
            .env(INSIDE, "1")
            .status();
        match run {
            Ok(status) => assert!(status.success()),
            Err(e) => eprintln!("skipped, no dbus-run-session: {e}"),
        }
    }

    fn on_private_bus() {
        let playing = |title: &str, more: Pairs| -> Pairs {
            vec![
                ("PlaybackStatus", "Playing".into()),
                ("CanSeek", true.into()),
                ("CanGoNext", true.into()),
                ("Metadata", song(title, more)),
            ]
        };
        let track = || -> Pairs {
            vec![
                ("mpris:trackid", "/t/1".into()),
                ("mpris:length", 100_000_000_u64.into()),
            ]
        };
        let old = Fake::new("old", playing("Old", track()));
        let _proxy = Fake::new("playerctld", playing("Proxy", vec![]));

        let (sender, got) = channel();
        let handle = start(move |t| sender.send(t).is_ok()).unwrap();
        let next = || got.recv_timeout(Duration::from_secs(2)).unwrap();
        let quiet = |ms| {
            let more = got.recv_timeout(Duration::from_millis(ms));
            assert!(matches!(more, Err(RecvTimeoutError::Timeout)), "{more:?}");
        };
        // What is known about the program can come before or after the properties.
        let settled = |title: &str| loop {
            let t = next().unwrap();
            assert_eq!(t.title, title);
            if t.source.identity.is_some() && t.source.pid.is_some() && !t.art_pending {
                return t;
            }
        };
        let t = settled("Old");
        assert_eq!((t.length, t.source.pid), (100., Some(std::process::id())));
        assert!(t.can_go_next && !t.can_go_previous);
        quiet(1300);

        handle.send(Command::PlayPause);
        handle.send(Command::Next);
        handle.send(Command::Previous);
        handle.send(Command::Raise);
        handle.send(Command::Seek(500.));
        handle.send(Command::Shuffle(true));
        handle.send(Command::Repeat(Repeat::All));
        for call in [
            "PlayPause",
            "Next",
            "Previous",
            "Raise",
            "SetPosition /t/1 100000000",
        ] {
            assert_eq!(old.call(), call);
        }
        assert!(old.call().starts_with("Shuffle"));
        assert!(old.call().contains("Playlist"));

        old.emit(PLAYER, "Seeked", &42_000_000_i64);
        assert!((next().unwrap().position - 42.).abs() < 0.1);

        // Several signals, one report. The picture follows, without a placeholder in between.
        let none = t.art_id;
        let mut picture = none;
        for (title, answer, art) in [
            ("One", "200 OK", Some(&b"web"[..])),
            ("Two", "404 No", None),
        ] {
            let url = serve(answer, b"web".to_vec());
            old.change(vec![
                ("Metadata", song("Half", vec![])),
                ("PlaybackStatus", "Paused".into()),
                ("Metadata", song(title, vec![("mpris:artUrl", url.into())])),
                ("PlaybackStatus", "Playing".into()),
            ]);
            let first = next().unwrap();
            assert_eq!((&*first.title, first.playing), (title, true));
            assert!(first.art_pending && first.position < 1.);
            assert_eq!(first.art_id, picture);
            let second = got.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
            assert_eq!(second.art.as_deref(), art);
            assert!(!second.art_pending && second.art_id != picture);
            picture = second.art_id;
        }
        // Gone for a moment, then two pictures right after each other.
        old.change(vec![("PlaybackStatus", "Stopped".into())]);
        let t = next().unwrap();
        assert!(t.title == "Two" && !t.playing);
        let picture = |data: &str| {
            let url = format!("data:,{data}");
            song("Three", vec![("mpris:artUrl", url.into())])
        };
        old.change(vec![
            ("Metadata", picture("small")),
            ("PlaybackStatus", "Playing".into()),
        ]);
        let t = next().unwrap();
        assert!(t.title == "Three" && t.art_pending && t.art.is_none());
        old.change(vec![("Metadata", picture("large"))]);
        assert_eq!(next().unwrap().art.as_deref(), Some(&b"large"[..]));
        // One that names no picture at all.
        old.change(vec![("Metadata", song("New", vec![]))]);
        assert!(next().unwrap().art_pending);
        assert!(!next().unwrap().art_pending);
        // Without an id of the track it can only move by some seconds.
        handle.send(Command::Seek(30.));
        let by = old.call().strip_prefix("Seek ").unwrap().parse::<i64>();
        assert!((20_000_000..30_000_000).contains(&by.unwrap()));

        let new = Fake::new("new", playing("Second", vec![]));
        assert!(settled("Second").player.ends_with(".new"));
        new.change(vec![("PlaybackStatus", "Paused".into())]);
        assert_eq!(next().unwrap().title, "New");
        // Nothing plays: the one that started last.
        old.change(vec![("PlaybackStatus", "Paused".into())]);
        let t = next().unwrap();
        assert_eq!((&*t.title, t.playing), ("Second", false));

        // All that play are paused, and only those play again.
        new.change(vec![("PlaybackStatus", "Playing".into())]);
        assert!(settled("Second").playing);
        handle.send(Command::Hush);
        assert_eq!(new.call(), "Pause");
        new.change(vec![("PlaybackStatus", "Paused".into())]);
        assert!(!settled("Second").playing);
        handle.send(Command::Unhush(true));
        assert_eq!(new.call(), "Play");
        new.change(vec![("PlaybackStatus", "Playing".into())]);
        assert!(settled("Second").playing);
        // One that someone has started and paused meanwhile is left alone.
        handle.send(Command::Hush);
        assert_eq!(new.call(), "Pause");
        for (status, plays) in [("Paused", false), ("Playing", true), ("Paused", false)] {
            new.change(vec![("PlaybackStatus", status.into())]);
            assert_eq!(settled("Second").playing, plays);
        }
        handle.send(Command::Unhush(true));
        let silent = Duration::from_millis(300);
        assert!(new.calls.recv_timeout(silent).is_err());
        assert!(old.calls.recv_timeout(silent).is_err());

        zbus::block_on(new.connection.release_name(format!("{PREFIX}new"))).unwrap();
        let next = || got.recv_timeout(Duration::from_secs(4)).unwrap();
        assert_eq!(next().unwrap().title, "New");
        zbus::block_on(old.connection.release_name(format!("{PREFIX}old"))).unwrap();
        assert!(got.recv_timeout(Duration::from_secs(4)).unwrap().is_none());
        quiet(1300);
        drop(handle);
        let end = got.recv_timeout(Duration::from_secs(2));
        assert!(matches!(end, Err(RecvTimeoutError::Disconnected)));
    }

    /// Only listens: cargo test mpris::tests::shows -- --ignored --nocapture
    #[test]
    #[ignore = "needs the players of the user"]
    fn shows_what_plays_now() {
        let begin = Instant::now();
        let _handle = start(move |t| {
            let art = t.as_ref().and_then(|t| t.art.as_ref()).map(|a| a.len());
            let t = t.map(|t| Track { art: None, ..t });
            println!("{:?} art {art:?} {t:#?}", begin.elapsed());
            true
        })
        .unwrap();
        thread::sleep(Duration::from_secs(20));
    }
}
