//! "Do not disturb" of the shell noctalia.
//!
//! noctalia 5.7 keeps this state in its memory and announces it to nobody: no signal on D-Bus, no
//! file, no hook. It only answers on its socket. Asking again and again would wake two programs
//! for nothing, so this asks when there is a reason: when noctalia starts, when the session is
//! locked or unlocked (noctalia can switch it then), and when `Handle` is told to. A key that
//! switches it can run `linux-island msg focus` to close the gap.

use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    task::Poll,
    thread::{self, Thread},
    time::{Duration, Instant},
};

use anyhow::Result;
use zbus::OwnedObjectPath;

use crate::power::{Bus, boolean, changes, owner, sleep, string};

/// noctalia has this name on the session bus while it runs.
const NOCTALIA: &str = "dev.noctalia.Mpris";
const LOGIN: &str = "org.freedesktop.login1";
const LOGIN_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const GIVE_UP: Duration = Duration::from_secs(1);
/// noctalia has its name a moment before it has its socket. Each wait is twice the one before.
const FIRST_RETRY: Duration = Duration::from_millis(250);
const LAST_RETRY: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Found out some time after the change, or at the start, so it is no news. `None` without
    /// noctalia.
    State(Option<bool>),
    /// Switched on or off just now.
    Changed(bool),
}

enum Order {
    Check,
    Switched,
    Stop,
}

/// Ends the thread when dropped.
pub struct Handle {
    orders: Sender<Order>,
    thread: Thread,
}

impl Handle {
    /// Before something that depends on it is shown. Reports only a state that is new.
    pub fn check(&self) {
        self.order(Order::Check);
    }

    /// Somebody says that it was switched just now.
    pub fn switched(&self) {
        self.order(Order::Switched);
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
pub fn start(changed: impl Fn(Event) -> bool + Send + 'static) -> Result<Handle> {
    let session = Bus::session()?;
    let (orders, receiver) = channel();
    let thread = thread::Builder::new()
        .name("focus".into())
        .spawn(move || {
            Service {
                session,
                // Without it there is only no news from the lock screen.
                system: Bus::system().ok(),
                socket: socket(),
                changed: Box::new(changed),
                state: None,
                retry: None,
                alive: true,
            }
            .run(&receiver);
        })?
        .thread()
        .clone();
    Ok(Handle { orders, thread })
}

struct Service {
    session: Bus,
    system: Option<Bus>,
    socket: Option<PathBuf>,
    changed: Box<dyn Fn(Event) -> bool + Send>,
    state: Option<bool>,
    /// When, and after how long. Only after a start of noctalia.
    retry: Option<(Instant, Duration)>,
    alive: bool,
}

impl Service {
    fn run(mut self, orders: &Receiver<Order>) {
        self.session.watch_owner(NOCTALIA);
        if let Some(system) = &self.system
            && let Some(path) = own_session(system)
        {
            system.watch(&changes(LOGIN, &path, SESSION));
        }
        self.check(false);
        while self.alive {
            while let Ok(order) = orders.try_recv() {
                match order {
                    Order::Check => self.check(false),
                    Order::Switched => self.check(true),
                    Order::Stop => return,
                }
            }
            match self.session.poll() {
                Poll::Ready(Some(m)) => {
                    match owner(&m) {
                        Some((_, true)) => self.started(FIRST_RETRY),
                        Some((_, false)) => {
                            self.retry = None;
                            self.check(false);
                        }
                        None => {}
                    }
                    continue;
                }
                Poll::Ready(None) => return,
                Poll::Pending => {}
            }
            match self.system.as_mut().map(Bus::poll) {
                Some(Poll::Ready(Some(m))) => {
                    let body = m.body();
                    let new = body.deserialize::<(String, crate::power::Properties, Vec<String>)>();
                    // noctalia switches first and sets this after it.
                    let locked = new.ok().and_then(|(_, n, _)| boolean(n.get("LockedHint")?));
                    if locked.is_some() {
                        self.check(true);
                    }
                }
                Some(Poll::Ready(None)) => self.system = None,
                Some(Poll::Pending) | None => match self.retry {
                    Some((at, wait)) if at <= Instant::now() => self.started(wait * 2),
                    retry => sleep(retry.map(|(at, _)| at)),
                },
            }
        }
    }

    fn started(&mut self, wait: Duration) {
        self.check(false);
        let again = self.state.is_none() && wait <= LAST_RETRY;
        self.retry = again.then(|| (Instant::now() + wait, wait));
    }

    fn check(&mut self, news: bool) {
        let state = self.socket.as_deref().and_then(ask);
        let old = std::mem::replace(&mut self.state, state);
        if old == state {
            return;
        }
        self.alive = (self.changed)(match state {
            Some(on) if news && old.is_some() => Event::Changed(on),
            _ => Event::State(state),
        });
    }
}

fn own_session(bus: &Bus) -> Option<String> {
    // "auto" is the session of this process, or the one with the screen if it is a service. But
    // signals have the real path.
    let auto = format!("{LOGIN_PATH}/session/auto");
    let all = bus.properties(LOGIN, &auto, SESSION).ok()?;
    let id = string(all.get("Id")?)?;
    let reply = bus.call(LOGIN, LOGIN_PATH, MANAGER, "GetSession", &id);
    let path = reply.ok()?.body().deserialize::<OwnedObjectPath>().ok()?;
    Some(path.as_str().to_owned())
}

fn socket() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let mut name = std::ffi::OsString::from("noctalia-");
    name.push(var("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into()));
    name.push(".sock");
    Some(PathBuf::from(var("XDG_RUNTIME_DIR")?).join(name))
}

/// As `noctalia msg notification-dnd-status` does.
fn ask(socket: &Path) -> Option<bool> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(GIVE_UP)).ok()?;
    stream.set_write_timeout(Some(GIVE_UP)).ok()?;
    stream.write_all(b"notification-dnd-status").ok()?;
    stream.shutdown(Shutdown::Write).ok()?;
    let mut answer = String::new();
    stream.take(64).read_to_string(&mut answer).ok()?;
    match answer.trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}
