//! Notifications of apps (org.freedesktop.Notifications).
//!
//! There can be only one server for them. Either that is the island (`Mode::Server`), or another
//! program stays it, such as the shell with its history, and the island watches what it is told
//! (`Mode::Mirror`). In both modes the island decides how long it shows one, and says when it is
//! done with `Handle::close`.
//!
//! Any app can send anything, so all of it is cut to a size here, and pictures are made small in
//! this thread. What a notification says must not get into a log or onto the disk.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    fs::File,
    io::Read,
    num::NonZero,
    os::unix::{ffi::OsStringExt, fs::MetadataExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    task::{Context, Poll, Wake, Waker},
    thread::{self, Thread},
    time::Duration,
};

use anyhow::{Context as _, Result};
use skia_safe::{
    AlphaType, BlendMode, Color, ColorType, Data, EncodedImageFormat, FilterMode, FontMgr, Image,
    ImageInfo, MipmapMode, Paint, Rect, SamplingOptions, images, surfaces, svg::Dom,
};
use zbus::{
    Connection, DynamicType, MessageStream, Variant,
    connection::Builder,
    export::{futures_core::Stream, serde::Serialize},
    message::{Flags, Message, Type},
};

use crate::power::{BUS, Bus, PROPERTIES, Properties, boolean, number, owner, sleep, string};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const BUS_PATH: &str = "/org/freedesktop/DBus";
/// A program that hangs must not hold up the notifications of the others for long.
const GIVE_UP: Duration = Duration::from_secs(1);

const MAX_KEPT: usize = 64;
/// Notifications that the other server has not answered yet.
const MAX_ASKED: usize = 32;
const MAX_APP: usize = 80;
const MAX_SUMMARY: usize = 200;
const MAX_BODY: usize = 1000;
/// In bytes, before the markup is taken out.
const MAX_MARKUP: usize = 16 << 10;
const MAX_ACTIONS: usize = 6;
const MAX_LABEL: usize = 60;
/// In bytes. A key cannot be cut, as the app compares it.
const MAX_KEY: usize = 512;
const MAX_TOKEN: usize = 1024;
const MAX_SECONDS: f64 = 86400.;
/// Of the whole message. Above it the hints do not count, and with them the picture.
const MAX_MESSAGE: usize = 16 << 20;
const MAX_FILE: u64 = 16 << 20;
const MAX_TEXT_FILE: u64 = 1 << 20;
const MAX_PIXELS: i64 = 24 << 20;
/// Pictures come out with this as the longer side, at most.
const SIDE: i32 = 256;
const MAX_THEMES: usize = 12;
const MAX_PARENTS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Server,
    Mirror,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
    Low,
    Normal,
    /// Should stay until the user has seen it.
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Expired = 1,
    /// By the user.
    Dismissed = 2,
    /// By the app.
    Called = 3,
    Other = 4,
}

impl Reason {
    fn read(number: u32) -> Self {
        match number {
            1 => Self::Expired,
            2 => Self::Dismissed,
            3 => Self::Called,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Notification {
    pub id: u32,
    /// As the app calls itself. Can be empty, or the name of a tool such as `notify-send`.
    pub app: String,
    /// The name of its desktop entry, which most windows have as their app id.
    pub app_id: Option<String>,
    /// One line.
    pub summary: String,
    /// Plain text, can have more lines. Links are only their text.
    pub body: String,
    /// Of the app. PNG, at most 256 pixels wide and high.
    pub icon: Option<Arc<[u8]>>,
    /// What it is about, such as a face or a screenshot. As `icon`.
    pub image: Option<Arc<[u8]>>,
    pub urgency: Urgency,
    /// The buttons, as key and label. Only if `Handle::invoke` can do them.
    pub actions: Vec<(String, String)>,
    /// A click can be told to the app, with the key `default`. Without it, the island can bring
    /// the window to the front itself. In `Mode::Mirror` it should do that in any case, as the app
    /// gets no activation token.
    pub default_action: bool,
    /// Not worth keeping after it was shown.
    pub transient: bool,
    /// Seconds. 0 is until the user closes it, `None` is as the island likes.
    pub timeout: Option<f64>,
    /// The app makes its own sound, or wants none.
    pub silent: bool,
    /// Only shows the volume or the brightness, for which the island has its own.
    pub system_level: bool,
    /// Who sent it. This is a helper if the app runs in a sandbox or uses `notify-send`.
    pub pid: Option<u32>,
    /// The processes that have started `pid`, the nearest first. One of them can have the window,
    /// such as the terminal of a script.
    pub parents: Vec<u32>,
}

/// Without the texts, so that they cannot get into a log by accident.
impl fmt::Debug for Notification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Notification({})", self.id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// The island is the server.
    Serving,
    /// It is not, as this program is. It becomes the server when that one ends.
    Waiting(String),
    /// What this server gets is shown, with the actions if it can do them for others.
    Mirroring { server: String, actions: bool },
    /// Nobody is the server, so there is nothing to mirror. Changes by itself.
    NoServer,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The first event, and whenever it changes.
    State(State),
    Shown(Notification),
    /// Takes the place of the one with the same id.
    Replaced(Notification),
    /// Comes once for each that was shown, also after `Handle::close`.
    Closed {
        id: u32,
        reason: Reason,
    },
}

enum Order {
    Close(u32, Reason),
    Invoke(u32, String, Option<String>),
    Stop,
}

/// Ends the thread when dropped, and gives the name back.
pub struct Handle {
    orders: Sender<Order>,
    thread: Thread,
}

impl Handle {
    /// `Expired` if its time on the island is over, `Dismissed` if the user does not want it any
    /// more. A mirror keeps the first to itself, so that it stays unread in the history.
    pub fn close(&self, id: u32, reason: Reason) {
        self.order(Order::Close(id, reason));
    }

    /// The user has clicked: `default`, or the key of an action. Closes it too, unless the app
    /// wants it to stay. With a token of xdg-activation the app can raise its window.
    pub fn invoke(&self, id: u32, key: &str, activation_token: Option<String>) {
        self.order(Order::Invoke(id, key.to_owned(), activation_token));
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
pub fn start(mode: Mode, changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let (orders, receiver) = channel();
    let out = Out {
        changed: Box::new(changed),
        state: None,
        kept: Vec::new(),
        alive: true,
    };
    let thread = thread::Builder::new().name("notify".into());
    let thread = match mode {
        Mode::Server => {
            let server = Server::new(out)?;
            thread.spawn(move || server.run(&receiver))
        }
        Mode::Mirror => {
            let mirror = Mirror::new(out)?;
            thread.spawn(move || mirror.run(&receiver))
        }
    }?;
    let thread = thread.thread().clone();
    Ok(Handle { orders, thread })
}

/// What must be known about a notification after it was shown.
struct Kept {
    id: u32,
    app: String,
    sender: String,
    keys: Vec<String>,
    resident: bool,
    critical: bool,
}

/// What both modes have in common: the notifications that are open, and who wants to know.
struct Out {
    changed: Box<dyn Fn(Event) -> bool + Send>,
    state: Option<State>,
    /// The oldest first.
    kept: Vec<Kept>,
    alive: bool,
}

impl Out {
    fn send(&mut self, event: Event) {
        self.alive = self.alive && (self.changed)(event);
    }

    fn state(&mut self, state: State) {
        if self.state.as_ref() != Some(&state) {
            self.state = Some(state.clone());
            self.send(Event::State(state));
        }
    }

    fn find(&self, id: u32) -> Option<&Kept> {
        self.kept.iter().find(|k| k.id == id)
    }

    /// One that has to go if there are too many now.
    fn show(&mut self, sender: String, asked: Asked) -> Option<u32> {
        let Asked {
            notification: n,
            resident,
            ..
        } = asked;
        let mut keys: Vec<_> = n.actions.iter().map(|(key, _)| key.clone()).collect();
        if n.default_action {
            keys.push(DEFAULT.into());
        }
        let new = Kept {
            id: n.id,
            app: n.app.clone(),
            sender,
            keys,
            resident,
            critical: n.urgency == Urgency::Critical,
        };
        let count = self.kept.len();
        self.kept.retain(|k| k.id != n.id);
        let replaced = self.kept.len() < count;
        self.kept.push(new);
        self.send(if replaced {
            Event::Replaced(n)
        } else {
            Event::Shown(n)
        });
        let old = &self.kept[..self.kept.len() - 1];
        let first = || old.iter().find(|k| !k.critical).or(old.first());
        (self.kept.len() > MAX_KEPT).then(first)?.map(|k| k.id)
    }

    fn remove(&mut self, id: u32, reason: Reason) -> Option<Kept> {
        let at = self.kept.iter().position(|k| k.id == id)?;
        let kept = self.kept.remove(at);
        self.send(Event::Closed { id, reason });
        Some(kept)
    }
}

// The server.

const DEFAULT: &str = "default";

struct Server {
    line: Line,
    out: Out,
    last: u32,
}

impl Server {
    fn new(out: Out) -> Result<Self> {
        let line = Line::session()?;
        // 0 is to wait for the name if another program has it, and to keep it for good.
        let reply = line.call(BUS, BUS_PATH, BUS, "RequestName", &(NAME, 0_u32));
        let reply = reply.and_then(|m| m.body().deserialize::<u32>());
        reply.context("the bus does not allow to be the server of the notifications")?;
        Ok(Self { line, out, last: 0 })
    }

    fn run(mut self, orders: &Receiver<Order>) {
        let owner = self
            .line
            .call(BUS, BUS_PATH, BUS, "GetNameOwner", &NAME)
            .and_then(|m| m.body().deserialize::<String>());
        let own = self.line.connection.unique_name().map(|n| n.as_str());
        self.out.state(if owner.ok().as_deref() == own {
            State::Serving
        } else {
            let server = self
                .line
                .call(NAME, PATH, NAME, "GetServerInformation", &());
            State::Waiting(
                server
                    .ok()
                    .and_then(|m| server_name(&m))
                    .unwrap_or_default(),
            )
        });
        while self.out.alive {
            while let Ok(order) = orders.try_recv() {
                match order {
                    Order::Close(id, reason) => self.close(id, reason),
                    Order::Invoke(id, key, token) => self.invoke(id, &key, token),
                    Order::Stop => return,
                }
            }
            match self.line.poll() {
                Poll::Ready(Some(m)) => self.message(&m),
                Poll::Ready(None) => return,
                Poll::Pending => sleep(None),
            }
        }
    }

    fn message(&mut self, m: &Message) {
        let header = m.header();
        let member = header.member().map(|m| m.as_str()).unwrap_or_default();
        let sender = header.sender().map(|s| s.as_str()).unwrap_or_default();
        match m.message_type() {
            Type::Signal if sender == BUS && member == "NameAcquired" => {
                if m.body().deserialize::<&str>().is_ok_and(|n| n == NAME) {
                    self.out.state(State::Serving);
                }
            }
            Type::MethodCall => {
                let interface = header.interface().map(|i| i.as_str());
                let path = header.path().map(|p| p.as_str());
                self.answer(m, path, interface, member, sender);
            }
            _ => {}
        }
    }

    fn answer(
        &mut self,
        m: &Message,
        path: Option<&str>,
        interface: Option<&str>,
        member: &str,
        sender: &str,
    ) {
        let body = m.body();
        match (interface.unwrap_or(NAME), member) {
            ("org.freedesktop.DBus.Peer", "Ping") => self.reply(m, &()),
            _ if path != Some(PATH) => self.refuse(m, "UnknownObject"),
            ("org.freedesktop.DBus.Introspectable", "Introspect") => self.reply(m, &INTROSPECTION),
            (PROPERTIES, "GetAll") => self.reply(m, &HashMap::<&str, Variant>::new()),
            (NAME, "GetCapabilities") => self.reply(m, &vec!["actions", "body", "icon-static"]),
            (NAME, "GetServerInformation") => {
                let (name, version) = (env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
                self.reply(m, &(name, name, version, "1.3"));
            }
            (NAME, "CloseNotification") => match body.deserialize::<u32>() {
                Ok(id) if self.out.find(id).is_some() => {
                    self.reply(m, &());
                    self.close(id, Reason::Called);
                }
                Ok(_) => self.refuse(m, "Failed"),
                Err(_) => self.refuse(m, "InvalidArgs"),
            },
            (NAME, "Notify") => {
                let Some(mut asked) = Asked::read(m) else {
                    return self.refuse(m, "InvalidArgs");
                };
                // Before the answer, as tools such as notify-send end with it.
                asked.find_sender(self.line.call(BUS, BUS_PATH, BUS, PID, &sender));
                let id = self.id(asked.replaces, &asked.notification.app);
                asked.notification.id = id;
                self.reply(m, &id);
                if let Some(old) = self.out.show(sender.to_owned(), asked) {
                    self.close(old, Reason::Expired);
                }
            }
            _ => self.refuse(m, "UnknownMethod"),
        }
    }

    /// An app that remembers an id from another server must not replace what is not its own.
    fn id(&mut self, replaces: u32, app: &str) -> u32 {
        if replaces != 0 && self.out.find(replaces).is_none_or(|k| k.app == app) {
            return replaces;
        }
        loop {
            self.last = self.last.checked_add(1).unwrap_or(1);
            if self.out.find(self.last).is_none() {
                return self.last;
            }
        }
    }

    fn close(&mut self, id: u32, reason: Reason) {
        if let Some(kept) = self.out.remove(id, reason) {
            self.signal(&kept.sender, "NotificationClosed", &(id, reason as u32));
        }
    }

    fn invoke(&mut self, id: u32, key: &str, token: Option<String>) {
        let Some(kept) = self.out.find(id) else {
            return;
        };
        if kept.keys.iter().any(|k| k == key) {
            if let Some(token) = token.filter(|t| t.len() <= MAX_TOKEN) {
                self.signal(&kept.sender, "ActivationToken", &(id, token));
            }
            self.signal(&kept.sender, "ActionInvoked", &(id, key));
        }
        if !kept.resident {
            self.close(id, Reason::Dismissed);
        }
    }

    /// Only to the app, as the other servers do. It is nobody else's business.
    fn signal(&self, to: &str, member: &str, body: &(impl Serialize + DynamicType)) {
        // Fails only if the connection is gone, which `poll` finds out.
        let connection = &self.line.connection;
        let _ = zbus::block_on(connection.emit_signal(Some(to), PATH, NAME, member, body));
    }

    fn reply(&self, m: &Message, body: &(impl Serialize + DynamicType)) {
        if wants_reply(m) {
            let _ = zbus::block_on(self.line.connection.reply(&m.header(), body));
        }
    }

    fn refuse(&self, m: &Message, error: &str) {
        if wants_reply(m) {
            let (header, error) = (m.header(), format!("{BUS}.Error.{error}"));
            let reply = self.line.connection.reply_error(&header, error, &"");
            let _ = zbus::block_on(reply);
        }
    }
}

fn wants_reply(m: &Message) -> bool {
    !m.primary_header()
        .flags()
        .contains(Flags::NO_REPLY_EXPECTED)
}

const INTROSPECTION: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
 <interface name="org.freedesktop.Notifications">
  <method name="GetCapabilities"><arg type="as" direction="out"/></method>
  <method name="Notify">
   <arg name="app_name" type="s" direction="in"/>
   <arg name="replaces_id" type="u" direction="in"/>
   <arg name="app_icon" type="s" direction="in"/>
   <arg name="summary" type="s" direction="in"/>
   <arg name="body" type="s" direction="in"/>
   <arg name="actions" type="as" direction="in"/>
   <arg name="hints" type="a{sv}" direction="in"/>
   <arg name="expire_timeout" type="i" direction="in"/>
   <arg name="id" type="u" direction="out"/>
  </method>
  <method name="CloseNotification"><arg name="id" type="u" direction="in"/></method>
  <method name="GetServerInformation">
   <arg name="name" type="s" direction="out"/>
   <arg name="vendor" type="s" direction="out"/>
   <arg name="version" type="s" direction="out"/>
   <arg name="spec_version" type="s" direction="out"/>
  </method>
  <signal name="NotificationClosed"><arg name="id" type="u"/><arg name="reason" type="u"/></signal>
  <signal name="ActionInvoked"><arg name="id" type="u"/><arg name="action_key" type="s"/></signal>
  <signal name="ActivationToken">
   <arg name="id" type="u"/><arg name="activation_token" type="s"/>
  </signal>
 </interface>
</node>
"#;

// The mirror.

/// What the other server can do beside the specification. noctalia can do both.
struct Other {
    name: String,
    /// `InvokeAction`: to send the signal to the app in its name. If this program sent the signal,
    /// libnotify, GLib, Qt and Chromium would drop it, as it is not from the server.
    invokes: bool,
    /// `GetNotifications`: to see what it has forgotten already.
    lists: bool,
}

struct Mirror {
    /// Becomes a monitor, and may not send anything then.
    line: Line,
    bus: Bus,
    out: Out,
    server: Option<Other>,
    /// By sender and serial number, until the answer with the id.
    asked: VecDeque<(String, u32, Asked)>,
}

impl Mirror {
    fn new(out: Out) -> Result<Self> {
        let bus = Bus::session()?;
        bus.watch_owner(NAME);
        Ok(Self {
            line: monitor()?,
            bus,
            out,
            server: None,
            asked: VecDeque::new(),
        })
    }

    fn run(mut self, orders: &Receiver<Order>) {
        self.look();
        while self.out.alive {
            while let Ok(order) = orders.try_recv() {
                match order {
                    Order::Close(id, reason) => self.close(id, reason),
                    // The server has no way to pass on a token.
                    Order::Invoke(id, key, _) => self.invoke(id, &key),
                    Order::Stop => return,
                }
            }
            match self.line.poll() {
                Poll::Ready(Some(m)) => {
                    self.message(&m);
                    continue;
                }
                Poll::Ready(None) => {
                    // The bus drops a monitor that is too slow for a flood.
                    let Ok(line) = monitor() else { return };
                    self.line = line;
                    self.asked.clear();
                    continue;
                }
                Poll::Pending => {}
            }
            match self.bus.poll() {
                Poll::Ready(Some(m)) => {
                    if owner(&m).is_some() {
                        // Its ids mean nothing to the next one.
                        self.server = None;
                        self.asked.clear();
                        while let Some(kept) = self.out.kept.first() {
                            self.out.remove(kept.id, Reason::Other);
                        }
                        self.look();
                    }
                }
                Poll::Ready(None) => return,
                Poll::Pending => sleep(None),
            }
        }
    }

    /// Asks who the server is.
    fn look(&mut self) {
        // Nothing may start one.
        let there = self
            .bus
            .call(BUS, BUS_PATH, BUS, "NameHasOwner", &NAME)
            .and_then(|m| m.body().deserialize::<bool>());
        if !there.unwrap_or(false) {
            return self.out.state(State::NoServer);
        }
        let name = self.bus.call(NAME, PATH, NAME, "GetServerInformation", &());
        let introspectable = "org.freedesktop.DBus.Introspectable";
        let methods = self.bus.call(NAME, PATH, introspectable, "Introspect", &());
        let methods = methods.and_then(|m| m.body().deserialize::<String>());
        // It can be too busy at its start. Then the next notification asks again.
        self.server = name.ok().and_then(|m| server_name(&m)).map(|name| {
            let has = |method| methods.as_ref().is_ok_and(|m| m.contains(method));
            Other {
                name,
                invokes: has("\"InvokeAction\""),
                lists: has("\"GetNotifications\""),
            }
        });
        let server = self.server.as_ref();
        self.out.state(State::Mirroring {
            server: server.map(|s| s.name.clone()).unwrap_or_default(),
            actions: server.is_some_and(|s| s.invokes),
        });
    }

    fn message(&mut self, m: &Message) {
        let header = m.header();
        let member = header.member().map(|m| m.as_str()).unwrap_or_default();
        let sender = header.sender().map(|s| s.as_str()).unwrap_or_default();
        let body = m.body();
        match (m.message_type(), member) {
            (Type::MethodCall, "Notify") => {
                let Some(mut asked) = Asked::read(m) else {
                    return;
                };
                asked.find_sender(self.bus.call(BUS, BUS_PATH, BUS, PID, &sender));
                if self.asked.len() >= MAX_ASKED {
                    self.asked.pop_front();
                }
                let serial = m.primary_header().serial_num().get();
                self.asked.push_back((sender.to_owned(), serial, asked));
            }
            // Not every server has a signal for each that it closes.
            (Type::MethodCall, "CloseNotification") => {
                if let Ok(id) = body.deserialize::<u32>() {
                    self.out.remove(id, Reason::Called);
                }
            }
            (Type::Signal, "NotificationClosed") => {
                if let Ok((id, reason)) = body.deserialize::<(u32, u32)>() {
                    self.out.remove(id, Reason::read(reason));
                }
            }
            (Type::MethodReturn, _) => {
                let to = header.destination().map(|d| d.as_str());
                let serial = header.reply_serial().map(|s| s.get());
                let same = |(from, number, _): &(String, u32, Asked)| {
                    Some(from.as_str()) == to && Some(*number) == serial
                };
                let Some(at) = self.asked.iter().position(same) else {
                    return;
                };
                if let Some((sender, _, asked)) = self.asked.remove(at)
                    && let Ok(id) = body.deserialize::<u32>()
                {
                    self.show(id, sender, asked);
                }
            }
            _ => {}
        }
    }

    fn show(&mut self, id: u32, sender: String, mut asked: Asked) {
        if self.server.is_none() {
            self.look();
        }
        let n = &mut asked.notification;
        n.id = id;
        if (n.default_action || !n.actions.is_empty()) && !self.can_invoke(id) {
            n.default_action = false;
            n.actions.clear();
        }
        if let Some(old) = self.out.show(sender, asked) {
            self.out.remove(old, Reason::Expired);
        }
    }

    /// noctalia forgets at once what it neither shows nor keeps in its history.
    fn can_invoke(&self, id: u32) -> bool {
        let Some(server) = self.server.as_ref().filter(|s| s.invokes) else {
            return false;
        };
        if !server.lists {
            return true;
        }
        let reply = self.bus.call(NAME, PATH, NAME, "GetNotifications", &());
        let all = reply.and_then(|m| m.body().deserialize::<Vec<Properties>>());
        all.is_ok_and(|all| {
            let ids = all.iter().filter_map(|n| number(n.get("id")?));
            ids.into_iter().any(|i| i == f64::from(id))
        })
    }

    fn close(&mut self, id: u32, reason: Reason) {
        if self.out.remove(id, reason).is_some() && reason != Reason::Expired {
            // Fails if the server has closed it already.
            let _ = self.bus.call(NAME, PATH, NAME, "CloseNotification", &id);
        }
    }

    fn invoke(&mut self, id: u32, key: &str) {
        let Some(kept) = self.out.find(id) else {
            return;
        };
        if kept.keys.iter().any(|k| k == key) {
            let _ = self.bus.call(NAME, PATH, NAME, "InvokeAction", &(id, key));
        }
        if !kept.resident {
            self.close(id, Reason::Dismissed);
        }
    }
}

/// Sees only what these rules name, and not what else is said on the bus. An answer does not tell
/// what it answers, so these are all answers of the server.
fn monitor() -> Result<Line> {
    let to =
        |member| format!("type='method_call',path='{PATH}',interface='{NAME}',member='{member}'");
    let rules = [
        to("Notify"),
        to("CloseNotification"),
        format!("type='method_return',sender='{NAME}'"),
        format!(
            "type='signal',sender='{NAME}',path='{PATH}',interface='{NAME}',\
             member='NotificationClosed'"
        ),
    ];
    let line = Line::session()?;
    let monitoring = "org.freedesktop.DBus.Monitoring";
    line.call(
        BUS,
        BUS_PATH,
        monitoring,
        "BecomeMonitor",
        &(&rules[..], 0_u32),
    )
    .context("the bus does not allow to watch the notifications")?;
    Ok(line)
}

fn server_name(m: &Message) -> Option<String> {
    let body = m.body();
    let (name, ..) = body.deserialize::<(&str, &str, &str, &str)>().ok()?;
    Some(line_of(name, MAX_APP))
}

// What an app sends.

const PID: &str = "GetConnectionUnixProcessID";

struct Asked {
    /// Without the id and the processes.
    notification: Notification,
    replaces: u32,
    /// Stays after an action.
    resident: bool,
}

type Texts<'a> = (&'a str, u32, &'a str, &'a str, &'a str, Vec<&'a str>);
type Notify<'a> = (
    &'a str,
    u32,
    &'a str,
    &'a str,
    &'a str,
    Vec<&'a str>,
    HashMap<&'a str, Variant<'a>>,
    i32,
);

impl Asked {
    fn read(m: &Message) -> Option<Self> {
        let body = m.body();
        if body.signature().to_string() != "(susssasa{sv}i)" {
            return None;
        }
        let (app, replaces, app_icon, summary, text, actions, mut hints, timeout) =
            if body.len() <= MAX_MESSAGE {
                body.deserialize::<Notify>().ok()?
            } else {
                // The hints come after the texts, and are left unread.
                let all = body.deserialize_ignore_signature::<Texts>().ok()?;
                let (app, replaces, icon, summary, text, actions) = all;
                let hints = HashMap::new();
                (app, replaces, icon, summary, text, actions, hints, -1)
            };
        let is = |key: &str| {
            let value = hints.get(key);
            // Scripts also send 1 for `true`.
            value.is_some_and(|v| boolean(v) == Some(true) || number(v).is_some_and(|n| n != 0.))
        };
        let (transient, resident, silent) = (is("transient"), is("resident"), is("suppress-sound"));
        let text_of = |key: &str| hints.get(key).and_then(|v| string(v));
        let urgency = match hints.get("urgency").and_then(|v| number(v)) {
            Some(0.) => Urgency::Low,
            Some(2.) => Urgency::Critical,
            _ => Urgency::Normal,
        };
        let system_level = text_of("x-canonical-private-synchronous").is_some_and(is_level);

        let app = line_of(app, MAX_APP);
        let icons = Icons::new();
        let hint = text_of("desktop-entry").and_then(entry_name);
        // Many send no hint, but have an entry with their name.
        let guess = app.to_lowercase().replace(' ', "-");
        let (app_id, entry) = match hint {
            Some(id) => (Some(id.to_owned()), icons.entry(id)),
            None => match entry_name(&guess).and_then(|id| Some((id.to_owned(), icons.entry(id)?)))
            {
                Some((id, entry)) => (Some(id), Some(entry)),
                None => (None, None),
            },
        };
        let (name, entry_icon) = entry.unwrap_or_default();
        let icon = icons
            .picture(app_icon)
            .or_else(|| icons.picture(&entry_icon?))
            .or_else(|| icons.picture(app_id.as_deref()?));
        let path = text_of("image-path").or_else(|| text_of("image_path"));
        let path = path.filter(|p| *p != app_icon).map(str::to_owned);
        let mut raw = |key: &str| small(&pixels(hints.remove(key)?)?);
        let image = raw("image-data")
            .or_else(|| raw("image_data"))
            .or_else(|| icons.picture(&path?))
            .or_else(|| raw("icon_data"))
            // Some send their icon as both.
            .filter(|i| Some(i) != icon.as_ref());

        let (default_action, actions) = buttons(&actions);
        Some(Self {
            notification: Notification {
                id: 0,
                app: if app.is_empty() {
                    line_of(&name.unwrap_or_default(), MAX_APP)
                } else {
                    app
                },
                app_id,
                summary: line_of(summary, MAX_SUMMARY),
                body: cut(plain(text).trim(), MAX_BODY),
                icon,
                image,
                urgency,
                actions,
                default_action,
                transient,
                timeout: (timeout >= 0).then(|| (f64::from(timeout) / 1000.).min(MAX_SECONDS)),
                silent,
                system_level,
                pid: None,
                parents: Vec::new(),
            },
            replaces,
            resident,
        })
    }

    /// From the answer of the bus. `None` if it is gone already.
    fn find_sender(&mut self, pid: zbus::Result<Message>) {
        let pid = pid.and_then(|m| m.body().deserialize::<u32>()).ok();
        let Some(pid) = pid.filter(|p| *p > 1) else {
            return;
        };
        self.notification.pid = Some(pid);
        let parents = std::iter::successors(parent(pid), |p| parent(*p));
        self.notification.parents = parents.take(MAX_PARENTS).collect();
    }
}

pub fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let stat = String::from_utf8_lossy(&stat);
    // The name before it can have spaces and brackets.
    let parent = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
    parent.parse().ok().filter(|p| *p > 1)
}

/// Scripts for the keys of the keyboard set this to what they show.
fn is_level(tag: &str) -> bool {
    let tag = tag.to_lowercase();
    ["volume", "brightness", "backlight", "audio", "mic", "mute"]
        .iter()
        .any(|word| tag.contains(word))
}

/// Whether there is a default action, and the others.
fn buttons(actions: &[&str]) -> (bool, Vec<(String, String)>) {
    let pairs = || {
        actions
            .as_chunks()
            .0
            .iter()
            .map(|[key, label]| (*key, *label))
    };
    let buttons = pairs()
        // An answer that is typed in is another signal, which is not in the specification.
        .filter(|(key, _)| ![DEFAULT, "", "inline-reply"].contains(key) && key.len() <= MAX_KEY)
        .map(|(key, label)| (key.to_owned(), line_of(label, MAX_LABEL)))
        .filter(|(_, label)| !label.is_empty())
        .take(MAX_ACTIONS)
        .collect();
    (pairs().any(|(key, _)| key == DEFAULT), buttons)
}

/// Without `.desktop`, which some add. It must not lead out of the folders.
fn entry_name(name: &str) -> Option<&str> {
    let name = name.strip_suffix(".desktop").unwrap_or(name);
    let good = !name.is_empty() && name.len() <= 200 && !name.starts_with('.');
    (good && !name.contains(['/', '\0'])).then_some(name)
}

// Texts.

/// At most `max` characters, with an ellipsis if there were more.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max - 1) {
        Some((at, c)) if at + c.len_utf8() < text.len() => {
            format!("{}…", text[..at].trim_end())
        }
        _ => text.to_owned(),
    }
}

/// On one line.
fn line_of(text: &str, max: usize) -> String {
    let text = &text[..text.floor_char_boundary(MAX_MARKUP)];
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<_> = words.filter(|w| !w.is_empty()).collect();
    cut(&words.join(" "), max)
}

/// The tags of the specification and those that apps use as well. Anything else in angle brackets
/// is text, as both modes tell apps that they do not know markup, and many send plain text.
const TAGS: [&str; 20] = [
    "a", "b", "big", "br", "code", "div", "em", "font", "i", "img", "li", "p", "pre", "s", "small",
    "span", "strong", "tt", "u", "ul",
];

/// The text without the markup. It is no parser of HTML: what it does not understand stays.
fn plain(markup: &str) -> String {
    let mut rest = &markup[..markup.floor_char_boundary(MAX_MARKUP)];
    let mut out = String::with_capacity(rest.len());
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some((name, closes, inside, after)) = tag(rest)
        {
            match name.as_str() {
                "br" | "li" => new_line(&mut out),
                "p" | "div" if closes => new_line(&mut out),
                "img" => out.push_str(&alternative(inside)),
                _ => {}
            }
            rest = after;
        } else if c == '&'
            && let Some((decoded, after)) = entity(rest)
        {
            push(&mut out, decoded);
            rest = after;
        } else {
            push(&mut out, c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn push(out: &mut String, c: char) {
    match c {
        '\n' | '\u{2028}' | '\u{2029}' => new_line(out),
        '\t' => out.push(' '),
        c if c.is_control() => {}
        c => out.push(c),
    }
}

/// At most one empty line.
fn new_line(out: &mut String) {
    if !out.ends_with("\n\n") {
        out.push('\n');
    }
}

/// The name of the tag at the start, whether it is a closing one, its attributes, and the rest.
fn tag(text: &str) -> Option<(String, bool, &str, &str)> {
    let inner = text.strip_prefix('<')?;
    let (closes, inner) = match inner.strip_prefix('/') {
        Some(inner) => (true, inner),
        None => (false, inner),
    };
    let end = inner.find(|c: char| !c.is_ascii_alphanumeric())?;
    let name = inner[..end].to_ascii_lowercase();
    // Not `<b@example.org>`.
    let after = inner[end..].chars().next()?;
    if !TAGS.contains(&name.as_str()) || !(after.is_whitespace() || "/>".contains(after)) {
        return None;
    }
    let mut quote = None;
    for (at, c) in inner.char_indices().skip(end) {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some((name, closes, &inner[end..at], &inner[at + 1..])),
            None if c == '<' => return None,
            None => {}
        }
    }
    None
}

/// The text of `alt="…"`.
fn alternative(attributes: &str) -> String {
    let find = || {
        let value = attributes.split_once("alt=")?.1;
        let quote = value.chars().next().filter(|c| "\"'".contains(*c))?;
        value[1..].split(quote).next()
    };
    let mut out = String::new();
    let mut rest = find().unwrap_or_default();
    while let Some(c) = rest.chars().next() {
        let (c, after) = entity(rest).unwrap_or((c, &rest[c.len_utf8()..]));
        push(&mut out, c);
        rest = after;
    }
    out
}

/// The character of an entity at the start, and the rest.
fn entity(text: &str) -> Option<(char, &str)> {
    let inner = text.strip_prefix('&')?;
    let end = inner.bytes().take(10).position(|b| b == b';')?;
    let (name, after) = (&inner[..end], &inner[end + 1..]);
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?)?
        }
    };
    Some((c, after))
}

// Pictures.

/// Finds the icons of the theme that the apps use, as in the Icon Theme Specification.
struct Icons {
    /// Where programs put their files, the folder of the user first.
    data: Vec<PathBuf>,
    /// The theme of the user, in the files of GTK.
    settings: Vec<PathBuf>,
}

/// A folder of a theme, such as `48x48/apps`, and how much its icons are liked.
type Folder = (String, i32);

impl Icons {
    fn new() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let home = var("HOME").map(PathBuf::from);
        let of = |name: &str, other: &str| {
            let given = var(name).map(PathBuf::from);
            given.or_else(|| Some(home.as_ref()?.join(other)))
        };
        let shared = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let shared = std::env::split_paths(&shared).filter(|f| f.is_absolute());
        let config = of("XDG_CONFIG_HOME", ".config");
        let gtk = ["gtk-4.0", "gtk-3.0"].iter();
        Self {
            data: of("XDG_DATA_HOME", ".local/share")
                .into_iter()
                .chain(shared)
                .collect(),
            settings: config
                .iter()
                .flat_map(|c| gtk.clone().map(|g| c.join(g).join("settings.ini")))
                .collect(),
        }
    }

    /// The name and the icon of a desktop entry.
    fn entry(&self, id: &str) -> Option<(Option<String>, Option<String>)> {
        let lower = id.to_lowercase();
        let text = self.data.iter().find_map(|f| {
            let read = |id: &str| read_text(&f.join("applications").join(format!("{id}.desktop")));
            read(id).or_else(|| read(&lower))
        })?;
        let group = groups(&text).find(|(name, _)| *name == "Desktop Entry")?.1;
        let value = |key| value(&group, key).map(str::to_owned);
        Some((value("Name"), value("Icon")))
    }

    /// From a path, a `file://` URL or the name of an icon. Others are not fetched.
    fn picture(&self, source: &str) -> Option<Arc<[u8]>> {
        if source.is_empty() || source.len() > 4096 {
            return None;
        }
        if let Some(path) = file_path(source) {
            return small(&open(&path, false)?);
        }
        if source.contains(['/', ':', '\0']) || source.starts_with('.') {
            return None;
        }
        let name = [".png", ".svg"]
            .iter()
            .find_map(|e| source.strip_suffix(e))
            .unwrap_or(source);
        small(&open(&self.find(name)?, true)?)
    }

    fn find(&self, name: &str) -> Option<PathBuf> {
        let roots: Vec<_> = self.data.iter().map(|d| d.join("icons")).collect();
        let setting = |file: &PathBuf| {
            let text = read_text(file)?;
            let group = groups(&text).find(|(name, _)| *name == "Settings")?.1;
            value(&group, "gtk-icon-theme-name").map(str::to_owned)
        };
        let mut waiting: VecDeque<_> = self.settings.iter().find_map(setting).into_iter().collect();
        // Every theme ends at hicolor, where the apps put their own. Adwaita has the general ones.
        let mut last = VecDeque::from(["hicolor".to_owned(), "Adwaita".to_owned()]);
        let mut seen = Vec::new();
        while let Some(theme) = waiting.pop_front().or_else(|| last.pop_front()) {
            let skip = seen.contains(&theme) || last.contains(&theme) || theme.contains('/');
            if skip || seen.len() >= MAX_THEMES {
                continue;
            }
            let roots: Vec<_> = roots.iter().map(|r| r.join(&theme)).collect();
            seen.push(theme);
            let index = roots.iter().find_map(|r| read_text(&r.join("index.theme")));
            let Some((parents, folders)) = index.as_deref().map(read_theme) else {
                continue;
            };
            waiting.extend(parents);
            let files = folders
                .iter()
                .flat_map(|(folder, score)| roots.iter().map(move |r| (r.join(folder), *score)));
            let files = files.flat_map(|(folder, score)| {
                // Of the same size, the one that can be made larger.
                [("svg", score + 1), ("png", score)]
                    .map(|(e, score)| (folder.join(format!("{name}.{e}")), score))
            });
            let found = files.filter(|(f, _)| f.is_file()).max_by_key(|(_, s)| *s);
            if let Some((file, _)) = found {
                return Some(file);
            }
        }
        let pixmaps = self.data.iter().map(|d| d.join("pixmaps"));
        roots
            .iter()
            .cloned()
            .chain(pixmaps)
            .flat_map(|f| ["svg", "png"].map(|e| f.join(format!("{name}.{e}"))))
            .find(|f| f.is_file())
    }
}

/// The themes that it builds on, and its folders.
fn read_theme(index: &str) -> (Vec<String>, Vec<Folder>) {
    let (mut parents, mut folders) = (Vec::new(), Vec::new());
    for (name, lines) in groups(index) {
        if name == "Icon Theme" {
            let all = value(&lines, "Inherits").unwrap_or_default().split(',');
            parents = all.map(|p| p.trim().to_owned()).collect();
            continue;
        }
        let number = |key| value(&lines, key).and_then(|v| v.parse::<i32>().ok());
        let Some(size) = number("Size").map(|s| s.clamp(1, 4096)) else {
            continue;
        };
        let size = size * number("Scale").unwrap_or(1).clamp(1, 8);
        let scalable = value(&lines, "Type") == Some("Scalable");
        // The nearest to what is needed, and larger rather than smaller.
        let score = if scalable || size >= SIDE {
            2 * SIDE
        } else {
            2 * size
        };
        if !name.contains("..") && !name.starts_with('/') {
            folders.push((name.to_owned(), score));
        }
    }
    (parents, folders)
}

/// The groups of a desktop entry or a similar file, and their lines.
fn groups(text: &str) -> impl Iterator<Item = (&str, Vec<&str>)> {
    let mut lines = text.lines().map(str::trim).peekable();
    std::iter::from_fn(move || {
        let name = lines.find_map(|l| l.strip_prefix('[')?.strip_suffix(']'))?;
        let mut group = Vec::new();
        while let Some(line) = lines.next_if(|l| !l.starts_with('[')) {
            group.push(line);
        }
        Some((name, group))
    })
}

fn value<'a>(group: &[&'a str], key: &str) -> Option<&'a str> {
    group.iter().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim())
    })
}

/// An absolute path, also as a URL.
fn file_path(source: &str) -> Option<PathBuf> {
    let Some(url) = source.strip_prefix("file://") else {
        return source.starts_with('/').then(|| source.into());
    };
    let path = url.strip_prefix("localhost").unwrap_or(url);
    let (mut out, mut rest) = (Vec::new(), path.as_bytes());
    while let [first, after @ ..] = rest {
        let hex = after.get(..2).and_then(|h| std::str::from_utf8(h).ok());
        let byte = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
        let (byte, after) = match byte {
            Some(byte) if *first == b'%' => (byte, &after[2..]),
            _ => (*first, after),
        };
        out.push(byte);
        rest = after;
    }
    path.starts_with('/')
        .then(|| std::ffi::OsString::from_vec(out).into())
}

/// At most `max` bytes of a real file, and whether it came with the system.
fn read_file(path: &Path, max: u64) -> Option<(Vec<u8>, bool)> {
    // A pipe would wait for its other end.
    let flags = libc::O_NONBLOCK | libc::O_NOCTTY;
    let file = File::options().read(true).custom_flags(flags).open(path);
    let file = file.ok()?;
    let about = file.metadata().ok()?;
    if !about.is_file() || about.len() > max {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes).ok()?;
    Some((bytes, about.uid() == 0))
}

fn read_text(path: &Path) -> Option<String> {
    String::from_utf8(read_file(path, MAX_TEXT_FILE)?.0).ok()
}

/// `icon`: it was found by its name.
fn open(path: &Path, icon: bool) -> Option<Image> {
    let (bytes, system) = read_file(path, MAX_FILE)?;
    let start = bytes
        .iter()
        .find(|b| !b.is_ascii_whitespace() && !b"\xef\xbb\xbf".contains(b));
    if start == Some(&b'<') {
        // A small one can take for ever to draw. So not any that an app has just made.
        let text = (icon || system).then(|| String::from_utf8(bytes).ok())??;
        return vector(&text, path);
    }
    let image = Image::from_encoded(Data::new_copy(&bytes))?;
    let count = i64::from(image.width()) * i64::from(image.height());
    (count <= MAX_PIXELS).then_some(image)
}

fn vector(text: &str, path: &Path) -> Option<Image> {
    // The simple icons of KDE take the colour of the text from a style sheet, which Skia does not
    // know. They would be black on black.
    let text = text.replace("currentColor", "#ffffff");
    let mut dom = Dom::from_bytes(text.as_bytes(), FontMgr::empty()).ok()?;
    let side = SIDE as f32;
    dom.set_container_size((side, side));
    let size = dom.root().intrinsic_size();
    let mut surface = surfaces::raster_n32_premul((SIDE, SIDE))?;
    let canvas = surface.canvas();
    let longer = size.width.max(size.height);
    if longer > 0. && longer.is_finite() {
        let scale = side / longer;
        canvas.translate((
            (side - size.width * scale) / 2.,
            (side - size.height * scale) / 2.,
        ));
        canvas.scale((scale, scale));
    }
    dom.render(canvas);
    // Those of GNOME are for a light background, and are meant to be given a colour.
    let name = path.file_stem()?.to_string_lossy();
    if name.ends_with("-symbolic") {
        canvas.draw_color(Color::WHITE, BlendMode::SrcIn);
    }
    Some(surface.image_snapshot())
}

/// The picture in a hint: width, height, bytes in a row, alpha, bits, channels and the bytes.
fn pixels(hint: Variant<'_>) -> Option<Image> {
    let Variant::Structure(all) = hint else {
        return None;
    };
    let fields: [Variant; 7] = all.into_fields().try_into().ok()?;
    let [
        Variant::I32(w),
        Variant::I32(h),
        Variant::I32(row),
        Variant::Bool(_),
        Variant::I32(8),
        Variant::I32(channels @ (3 | 4)),
        Variant::Array(bytes),
    ] = fields
    else {
        return None;
    };
    let bytes = Vec::<u8>::try_from(bytes).ok()?;
    if w < 1 || h < 1 || i64::from(w) * i64::from(h) > MAX_PIXELS {
        return None;
    }
    let (row, channels) = (usize::try_from(row).ok()?, channels as usize);
    let used = w as usize * channels;
    // The last row can be shorter than the others.
    if row < used || bytes.len() < row.checked_mul(h as usize - 1)?.checked_add(used)? {
        return None;
    }
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for pixel in bytes
        .chunks(row)
        .take(h as usize)
        .flat_map(|r| r[..used].chunks_exact(channels))
    {
        out.extend([pixel[0], pixel[1], pixel[2], *pixel.get(3).unwrap_or(&255)]);
    }
    let info = ImageInfo::new((w, h), ColorType::RGBA8888, AlphaType::Unpremul, None);
    images::raster_from_data(&info, Data::new_copy(&out), w as usize * 4)
}

/// As PNG, and not larger than needed.
fn small(image: &Image) -> Option<Arc<[u8]>> {
    let (w, h) = (image.width() as f32, image.height() as f32);
    let scale = (SIDE as f32 / w.max(h)).min(1.);
    let size = ((w * scale).round().max(1.), (h * scale).round().max(1.));
    let mut surface = surfaces::raster_n32_premul((size.0 as i32, size.1 as i32))?;
    surface.canvas().draw_image_rect_with_sampling_options(
        image,
        None,
        Rect::from_wh(size.0, size.1),
        SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear),
        &Paint::default(),
    );
    let png = surface
        .image_snapshot()
        .encode(None, EncodedImageFormat::PNG, None)?;
    Some(png.as_bytes().into())
}

// The connection.

/// As `Bus`, but with the calls and answers of others too.
struct Line {
    connection: Connection,
    stream: MessageStream,
    /// Of the thread that polls.
    waker: Option<Waker>,
}

impl Line {
    fn session() -> Result<Self> {
        let builder = Builder::session().method_timeout(GIVE_UP);
        let connection = zbus::block_on(builder.build()).context("no session bus")?;
        let mut stream = MessageStream::from(&connection);
        // As in `Bus`. Fewer, as these can be large.
        stream.set_max_queued(NonZero::new(256).unwrap());
        Ok(Self {
            connection,
            stream,
            waker: None,
        })
    }

    fn call(
        &self,
        to: &str,
        path: &str,
        interface: &str,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> zbus::Result<Message> {
        let call = self
            .connection
            .call_method(Some(to), path, Some(interface), method, body);
        zbus::block_on(call)
    }

    /// The next message. `Pending` has arranged that one wakes this thread, `None` is the end of
    /// the connection.
    fn poll(&mut self) -> Poll<Option<Message>> {
        let unpark = || Waker::from(Arc::new(Unpark(thread::current())));
        let waker = self.waker.get_or_insert_with(unpark);
        let mut context = Context::from_waker(waker);
        loop {
            match Pin::new(&mut self.stream).poll_next(&mut context) {
                Poll::Ready(Some(Ok(m))) => return Poll::Ready(Some(m)),
                Poll::Ready(Some(Err(_))) => {}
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::RecvTimeoutError, time::Instant};

    #[test]
    fn takes_the_markup_out() {
        for (markup, text) in [
            ("<b>Bold</b> and <i>so</i> on", "Bold and so on"),
            (
                "a &lt;b&gt; &amp;amp; &#39;x&#39; &#x2026;",
                "a <b> &amp; 'x' …",
            ),
            ("<a href=\"https://x.org/?a=1>2\">A link</a>!", "A link!"),
            ("one<br/>two<BR>three", "one\ntwo\nthree"),
            (
                "<img src='/a.png' alt='A &quot;cat&quot;'/> sits",
                "A \"cat\" sits",
            ),
            // Plain text that only looks like it.
            ("if a < b && c > d & e", "if a < b && c > d & e"),
            (
                "mail <b@example.org> <unknown>",
                "mail <b@example.org> <unknown>",
            ),
            (
                "&nothing; &; &#xffffffff; &#0;x",
                "&nothing; &; &#xffffffff; x",
            ),
            ("<b", "<b"),
            ("<a href=\"never ends", "<a href=\"never ends"),
            ("\u{1b}[31mred\u{7}\r\n\n\n\n\nend", "[31mred\n\nend"),
        ] {
            assert_eq!(plain(markup), text, "{markup}");
        }
    }

    #[test]
    fn cuts_texts() {
        assert_eq!(cut("مرحبا", 5), "مرحبا");
        assert_eq!(cut("مرحبا بك", 7), "مرحبا…");
        assert_eq!(line_of(" a\n\tb  c ", 9), "a b c");
        let long = "é".repeat(MAX_MARKUP);
        assert_eq!(line_of(&long, 20).chars().count(), 20);
        assert!(plain(&long).len() <= MAX_MARKUP);
        // Must not take long.
        let begin = Instant::now();
        plain(&"<a ".repeat(MAX_MARKUP));
        plain(&"<a x='".repeat(MAX_MARKUP));
        assert!(begin.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn sorts_the_actions() {
        let long = "k".repeat(MAX_KEY + 1);
        let all = [
            "default",
            "",
            "a",
            "Reply",
            "inline-reply",
            "x",
            &long,
            "y",
            "b",
        ];
        assert_eq!(buttons(&all), (true, vec![("a".into(), "Reply".into())]));
        assert_eq!(buttons(&["a", "1"].repeat(99)).1.len(), MAX_ACTIONS);
    }

    #[test]
    fn checks_names_and_levels() {
        assert_eq!(entry_name("org.x.App.desktop"), Some("org.x.App"));
        for bad in ["", "../x", "a/b", ".hidden"] {
            assert_eq!(entry_name(bad), None, "{bad}");
        }
        assert!(is_level("volume") && is_level("my-Brightness"));
        assert!(!is_level("download"));
    }

    #[test]
    fn reads_urls() {
        let path = |s| file_path(s).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(path("file:///a%20b%zz").as_deref(), Some("/a b%zz"));
        assert_eq!(path("file://localhost/a").as_deref(), Some("/a"));
        assert_eq!(path("/a%20b").as_deref(), Some("/a%20b"));
        for bad in ["file://server/a", "https://x.org/a.png", "a", "file://"] {
            assert_eq!(path(bad), None, "{bad}");
        }
    }

    fn hint(w: i32, h: i32, row: i32, channels: i32, bytes: Vec<u8>) -> Variant<'static> {
        Variant::from((w, h, row, channels == 4, 8_i32, channels, bytes))
    }

    fn size(png: &[u8]) -> (i32, i32) {
        let image = Image::from_encoded(Data::new_copy(png)).unwrap();
        (image.width(), image.height())
    }

    /// Red, green, blue and alpha in the middle.
    fn middle(png: &[u8]) -> Color {
        let image = Image::from_encoded(Data::new_copy(png)).unwrap();
        let mut s = surfaces::raster_n32_premul((image.width(), image.height())).unwrap();
        s.canvas().draw_image(&image, (0, 0), None);
        let bitmap = s.peek_pixels().unwrap();
        bitmap.get_color((image.width() / 2, image.height() / 2))
    }

    #[test]
    fn reads_pixels() {
        // The last row is without its padding.
        let row = [10, 20, 30, 10, 20, 30, 0, 0];
        let bytes = [&row[..], &row[..6]].concat();
        let png = small(&pixels(hint(2, 2, 8, 3, bytes.clone())).unwrap()).unwrap();
        assert_eq!(
            (size(&png), middle(&png)),
            ((2, 2), Color::from_rgb(10, 20, 30))
        );
        let large = pixels(hint(1000, 500, 4000, 4, vec![99; 2_000_000])).unwrap();
        assert_eq!(size(&small(&large).unwrap()), (256, 128));
        for bad in [
            hint(2, 3, 8, 3, bytes.clone()),
            hint(2, 2, 5, 3, bytes.clone()),
            hint(-2, 2, 8, 3, bytes.clone()),
            hint(i32::MAX, i32::MAX, i32::MAX, 4, bytes.clone()),
            hint(1, i32::MAX, i32::MAX, 4, bytes.clone()),
            hint(2, 2, 8, 2, bytes),
            Variant::from("text"),
        ] {
            assert!(pixels(bad).is_none());
        }
    }

    const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'>\
                       <path fill='COLOR' d='M0 0h16v16H0z'/></svg>";

    /// A folder that is gone after the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("notify-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn finds_icons() {
        let folder = Folder::new("icons");
        let png = |side| small(&pixels(hint(side, side, side * 4, 4, vec![255; 65536]))?);
        let png = |side| png(side).unwrap();
        folder.write("settings.ini", "[Settings]\ngtk-icon-theme-name = Mine\n");
        folder.write(
            "icons/Mine/index.theme",
            "[Icon Theme]\nInherits=Mine,Other\n",
        );
        folder.write(
            "icons/Other/index.theme",
            "[Icon Theme]\n[16/apps]\nSize=16\n[64]\nSize=32\nScale=2\n[s]\nSize=16\nType=Scalable\n",
        );
        folder.write("icons/Other/16/apps/app.png", png(16));
        folder.write("icons/Other/64/app.png", png(64));
        let red = SVG.replace("COLOR", "#ff0000");
        folder.write("icons/Other/s/other.svg", &red);
        folder.write("icons/Other/16/apps/other.png", png(16));
        folder.write(
            "icons/Other/s/plain.svg",
            SVG.replace("COLOR", "currentColor"),
        );
        folder.write(
            "icons/Other/s/line-symbolic.svg",
            SVG.replace("COLOR", "#333"),
        );
        folder.write("icons/hicolor/index.theme", "[32/apps]\nSize=32\n");
        folder.write("icons/hicolor/32/apps/mine.png", png(32));
        folder.write("pixmaps/old.png", png(8));
        folder.write(
            "applications/org.x.App.desktop",
            "[Desktop Action a]\nIcon=no\n[Desktop Entry]\nName=An App\nIcon = mine\n",
        );
        let icons = Icons {
            data: vec![folder.0.clone()],
            settings: vec![folder.0.join("none"), folder.0.join("settings.ini")],
        };
        let side = |name: &str| icons.picture(name).map(|p| size(&p).0);
        assert_eq!(side("app"), Some(64));
        assert_eq!(side("app.png"), Some(64));
        assert_eq!(side("mine"), Some(32));
        assert_eq!(side("old"), Some(8));
        assert_eq!(side("missing"), None);
        assert_eq!(side("../pixmaps/old"), None);
        let color = |name: &str| middle(&icons.picture(name).unwrap());
        assert_eq!(color("other"), Color::RED);
        assert_eq!(color("plain"), Color::WHITE);
        assert_eq!(color("line-symbolic"), Color::WHITE);
        let entry = icons.entry("org.x.App").unwrap();
        assert_eq!(entry, (Some("An App".into()), Some("mine".into())));

        // By path only pictures that are not made to take long.
        let path = |name: &str| folder.0.join(name).to_string_lossy().into_owned();
        assert_eq!(side(&path("icons/Other/64/app.png")), Some(64));
        assert_eq!(
            side(&format!("file://{}", path("pixmaps/old.png"))),
            Some(8)
        );
        assert_eq!(side(&path("icons/Other/s/other.svg")), None);
        assert_eq!(side("/dev/zero"), None);
        assert_eq!(side(&path("pixmaps")), None);
        // Nobody writes into it.
        let pipe = path("pipe");
        let name = std::ffi::CString::new(pipe.as_str()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(side(&pipe), None);
    }

    // On a bus of their own: NOTIFY_TEST=1 dbus-run-session -- cargo test notify -- --ignored
    // --test-threads=1. That with noctalia also needs NOTIFY_NOCTALIA=1 and it running there.

    type Hints = Vec<(&'static str, Variant<'static>)>;

    fn wait(events: &Receiver<Event>) -> Event {
        events
            .recv_timeout(Duration::from_secs(3))
            .expect("an event")
    }

    fn nothing(events: &Receiver<Event>) {
        let next = events.recv_timeout(Duration::from_millis(300));
        assert_eq!(next, Err(RecvTimeoutError::Timeout));
    }

    fn shown(events: &Receiver<Event>) -> Notification {
        match wait(events) {
            Event::Shown(n) => n,
            other => panic!("{other:?}"),
        }
    }

    fn begin(mode: Mode) -> (Handle, Receiver<Event>) {
        assert!(
            std::env::var_os("NOTIFY_TEST").is_some(),
            "needs its own bus"
        );
        let (sender, events) = channel();
        (
            start(mode, move |e| sender.send(e).is_ok()).unwrap(),
            events,
        )
    }

    fn send(app: &Line, name: &str, replaces: u32, actions: &[&str], hints: Hints) -> u32 {
        let hints: HashMap<_, _> = hints.into_iter().collect();
        let body = (
            name,
            replaces,
            "",
            "One\ntwo",
            "<b>x</b> &amp; y",
            actions,
            hints,
            2500,
        );
        let reply = app.call(NAME, PATH, NAME, "Notify", &body).unwrap();
        reply.body().deserialize().unwrap()
    }

    /// The next signal of the server to the app, and its arguments as text.
    fn heard(app: &mut Line) -> String {
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            match app.poll() {
                Poll::Ready(Some(m)) if m.message_type() == Type::Signal => {
                    let (header, body) = (m.header(), m.body());
                    let member = header.member().unwrap().as_str();
                    if let Ok((id, text)) = body.deserialize::<(u32, String)>() {
                        return format!("{member} {id} {text}");
                    }
                    if let Ok((id, number)) = body.deserialize::<(u32, u32)>() {
                        return format!("{member} {id} {number}");
                    }
                }
                Poll::Ready(_) => {}
                Poll::Pending => sleep(Some(end)),
            }
        }
        panic!("no signal");
    }

    fn close_by_app(app: &Line, id: u32) -> bool {
        app.call(NAME, PATH, NAME, "CloseNotification", &id).is_ok()
    }

    #[test]
    #[ignore = "needs its own bus"]
    fn serves() {
        let (handle, events) = begin(Mode::Server);
        assert_eq!(wait(&events), Event::State(State::Serving));
        let mut app = Line::session().unwrap();
        let raw = hint(2, 2, 8, 4, vec![200; 16]);
        let hints = vec![
            ("urgency", Variant::from(2_u8)),
            ("transient", true.into()),
            ("image-data", raw),
            ("desktop-entry", "org.x.App".into()),
            ("x-canonical-private-synchronous", "volume".into()),
        ];
        let id = send(&app, "Test", 0, &["default", "", "a", "Yes"], hints);
        let n = shown(&events);
        assert_eq!((n.id, &*n.app, &*n.summary), (id, "Test", "One two"));
        assert_eq!(
            (&*n.body, n.timeout, n.urgency),
            ("x & y", Some(2.5), Urgency::Critical)
        );
        assert!(n.default_action && n.transient && n.system_level && !n.silent);
        assert_eq!(n.actions, [("a".to_owned(), "Yes".to_owned())]);
        assert_eq!(
            (n.app_id.as_deref(), size(&n.image.unwrap())),
            (Some("org.x.App"), (2, 2))
        );
        assert_eq!(n.pid, Some(std::process::id()));
        assert!(!n.parents.is_empty());

        // In place, then a click with a token.
        assert_eq!(send(&app, "Test", id, &["a", "Yes"], vec![]), id);
        assert!(matches!(wait(&events), Event::Replaced(n) if n.id == id && !n.default_action));
        handle.invoke(id, "a", Some("token".into()));
        assert_eq!(heard(&mut app), format!("ActivationToken {id} token"));
        assert_eq!(heard(&mut app), format!("ActionInvoked {id} a"));
        assert_eq!(heard(&mut app), format!("NotificationClosed {id} 2"));
        let reason = Reason::Dismissed;
        assert_eq!(wait(&events), Event::Closed { id, reason });

        // Another app cannot take its place, but an id that nobody has can be used.
        let id = send(
            &app,
            "Test",
            0,
            &["a", "Yes"],
            vec![("resident", true.into())],
        );
        shown(&events);
        let other = send(&app, "Other", id, &[], vec![]);
        assert_ne!(other, id);
        shown(&events);
        assert_eq!(send(&app, "Other", 77, &[], vec![]), 77);
        shown(&events);
        // A resident one stays, and a key that it does not have is not sent.
        handle.invoke(id, "b", None);
        handle.invoke(id, "a", None);
        assert_eq!(heard(&mut app), format!("ActionInvoked {id} a"));
        nothing(&events);
        handle.close(other, Reason::Expired);
        assert_eq!(heard(&mut app), format!("NotificationClosed {other} 1"));
        wait(&events);
        assert!(close_by_app(&app, 77) && !close_by_app(&app, 77));
        let reason = Reason::Called;
        assert_eq!(wait(&events), Event::Closed { id: 77, reason });
        assert_eq!(heard(&mut app), "NotificationClosed 77 3");

        // Too many: the oldest goes, but not one that is important.
        handle.close(id, Reason::Dismissed);
        wait(&events);
        let urgent = send(&app, "Test", 0, &[], vec![("urgency", 2_u8.into())]);
        let first = send(&app, "Test", 0, &[], vec![]);
        for _ in 2..=MAX_KEPT {
            send(&app, "Test", 0, &[], vec![]);
        }
        let all: Vec<_> = (0..=MAX_KEPT + 1).map(|_| wait(&events)).collect();
        assert!(matches!(&all[0], Event::Shown(n) if n.id == urgent));
        let reason = Reason::Expired;
        assert_eq!(all.last(), Some(&Event::Closed { id: first, reason }));

        // Too large for its picture.
        let bytes = Variant::from(vec![0_u8; MAX_MESSAGE]);
        send(
            &app,
            "Large",
            0,
            &[],
            vec![("image-data", bytes), ("transient", true.into())],
        );
        let n = shown(&events);
        assert!(n.app == "Large" && n.body == "x & y" && !n.transient && n.timeout.is_none());

        // A second one waits for the name.
        let (_second, waits) = begin(Mode::Server);
        let name = env!("CARGO_PKG_NAME").to_owned();
        assert_eq!(wait(&waits), Event::State(State::Waiting(name)));
        drop(handle);
        assert_eq!(wait(&waits), Event::State(State::Serving));
        send(&app, "Test", 0, &[], vec![]);
        shown(&waits);
    }

    #[test]
    #[ignore = "needs its own bus"]
    fn mirrors() {
        let (handle, events) = begin(Mode::Mirror);
        assert_eq!(wait(&events), Event::State(State::NoServer));
        let (server, served) = begin(Mode::Server);
        wait(&served);
        let state = State::Mirroring {
            server: env!("CARGO_PKG_NAME").into(),
            actions: false,
        };
        assert_eq!(wait(&events), Event::State(state));
        let mut app = Line::session().unwrap();
        let id = send(&app, "Test", 0, &["default", "", "a", "Yes"], vec![]);
        let (real, seen) = (shown(&served), shown(&events));
        assert_eq!((seen.id, seen.pid), (id, Some(std::process::id())));
        // This server cannot do an action for others, so there are none.
        assert!(real.default_action && !seen.default_action && seen.actions.is_empty());
        send(&app, "Test", id, &[], vec![]);
        wait(&served);
        assert!(matches!(wait(&events), Event::Replaced(n) if n.id == id));
        handle.close(id, Reason::Dismissed);
        let closed = |reason| Event::Closed { id, reason };
        assert_eq!(wait(&events), closed(Reason::Dismissed));
        assert_eq!(wait(&served), closed(Reason::Called));
        assert_eq!(heard(&mut app), format!("NotificationClosed {id} 3"));

        // That its time is over is not told to the server.
        let id = send(&app, "Test", 0, &[], vec![]);
        shown(&served);
        shown(&events);
        handle.close(id, Reason::Expired);
        wait(&events);
        nothing(&served);
        // Closed there.
        let id = send(&app, "Test", 0, &[], vec![]);
        shown(&served);
        shown(&events);
        server.close(id, Reason::Expired);
        let reason = Reason::Expired;
        assert_eq!(wait(&events), Event::Closed { id, reason });
        // The server ends.
        let id = send(&app, "Test", 0, &[], vec![]);
        shown(&events);
        drop(server);
        let reason = Reason::Other;
        assert_eq!(wait(&events), Event::Closed { id, reason });
        assert_eq!(wait(&events), Event::State(State::NoServer));
    }

    #[test]
    #[ignore = "needs noctalia on its own bus"]
    fn mirrors_noctalia() {
        let Some(_) = std::env::var_os("NOTIFY_NOCTALIA") else {
            return;
        };
        let (handle, events) = begin(Mode::Mirror);
        let state = State::Mirroring {
            server: "noctalia".into(),
            actions: true,
        };
        assert_eq!(wait(&events), Event::State(state));
        let mut app = Line::session().unwrap();
        let actions = ["default", "", "a", "Yes"];
        let id = send(&app, "Test", 0, &actions, vec![]);
        let n = shown(&events);
        assert!(n.id == id && n.default_action && n.actions.len() == 1);
        // noctalia's own time for it is over, but its history can still do the action.
        thread::sleep(Duration::from_secs(3));
        nothing(&events);
        handle.invoke(id, "a", None);
        assert_eq!(heard(&mut app), format!("ActionInvoked {id} a"));
        assert_eq!(heard(&mut app), format!("NotificationClosed {id} 3"));
        let reason = Reason::Dismissed;
        assert_eq!(wait(&events), Event::Closed { id, reason });
        // It does not keep this one, if its popups are off.
        send(&app, "Test", 0, &actions, vec![("transient", true.into())]);
        let n = shown(&events);
        assert!(!n.default_action && n.actions.is_empty());
        handle.close(n.id, Reason::Expired);
        wait(&events);
        // One that the app takes back.
        let id = send(&app, "Test 2", 0, &[], vec![]);
        shown(&events);
        assert!(close_by_app(&app, id));
        let reason = Reason::Called;
        assert_eq!(wait(&events), Event::Closed { id, reason });
    }
}
