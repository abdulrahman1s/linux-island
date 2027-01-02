//! The programs of Omdrop: how they are started, and what their lines mean.

use super::{Choice, Coming, Event, Items, Peer, Problem, Receiving, Sending, Tell};
use std::{
    io::{BufRead, BufReader},
    os::{fd::OwnedFd, unix::process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

const INTERFACE: &str = "awdl0";
const RECEIVER: &str = "airdrop-receiver.service";
const STEP: Duration = Duration::from_millis(100);
/// For this long others can see this computer. The helper ends it even if the island is gone.
const WINDOW: Duration = Duration::from_secs(600);
/// After so long without an answer the user learns what helps.
const PATIENCE: Duration = Duration::from_secs(8);
const SEARCH: Duration = Duration::from_secs(300);
/// A phone listens only now and then.
const ANSWER: u64 = 30;
const RESULT: Duration = Duration::from_secs(4);
/// A problem can be read, and what has come can be opened.
const LONG_RESULT: Duration = Duration::from_secs(20);
/// How often it is made sure that others still see this computer, if they always should.
const LOOK: Duration = Duration::from_secs(30);
/// Before it is turned on again. Right after sleep the Wi-Fi joins its network first.
const AGAIN: (Duration, Duration) = (Duration::from_secs(10), Duration::from_secs(300));

/// Where the programs are.
#[derive(Clone, Debug)]
pub struct Tools {
    sender: PathBuf,
    /// Runs as root, and polkit knows it by this path.
    helper: PathBuf,
}

/// Nothing if Omdrop is not installed.
pub fn tools() -> Option<Tools> {
    let path = std::env::var_os("PATH")?;
    let sender = std::env::split_paths(&path)
        .map(|folder| folder.join("send-to-peer"))
        .find(|file| file.is_file())?
        .canonicalize()
        .ok()?;
    let helper = sender.with_file_name("omdrop-discoverable");
    helper.is_file().then_some(Tools { sender, helper })
}

impl Tools {
    fn helper(&self, words: &[&str]) -> Command {
        let mut command = Command::new("pkexec");
        command
            .arg(&self.helper)
            .args(words)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        command
    }

    fn sender(&self) -> Command {
        let mut command = Command::new(&self.sender);
        // Each line at once.
        command.env("PYTHONUNBUFFERED", "1");
        command
    }

    fn status(&self) -> Status {
        let status = Command::new(&self.helper)
            .args(["status", "--json"])
            .stdin(Stdio::null())
            .output();
        status.map_or(Status::Off, |s| {
            Status::read(&String::from_utf8_lossy(&s.stdout))
        })
    }

    fn is_visible(&self) -> bool {
        self.status() != Status::Off
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Off,
    /// Until some time. It can be one of an island that is gone.
    On,
    /// Somebody else has turned it on for as long as they want.
    Endless,
}

impl Status {
    fn read(text: &str) -> Self {
        match (
            text.contains("\"visible\":true"),
            text.contains("\"remaining\":null"),
        ) {
            (false, _) => Self::Off,
            (true, false) => Self::On,
            (true, true) => Self::Endless,
        }
    }
}

fn is(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Relaxed)
}

/// How many need the radio, and whether it was started here.
static USERS: Mutex<(usize, bool)> = Mutex::new((0, false));

/// While there is one the radio is on, and others can see this computer.
struct Window<'a> {
    tools: &'a Tools,
    since: Instant,
}

impl<'a> Window<'a> {
    fn open(tools: &'a Tools, cancelled: &AtomicBool) -> Result<Self, Problem> {
        let mut users = USERS.lock().unwrap_or_else(PoisonError::into_inner);
        if is(cancelled) {
            return Err(Problem::Cancelled);
        }
        // Also if others here need it already, as it can have ended for them.
        users.1 |= start(tools, cancelled)?;
        users.0 += 1;
        Ok(Self {
            tools,
            since: Instant::now(),
        })
    }

    /// Turns the radio on again if it went off.
    fn revive(&self, cancelled: &AtomicBool) -> Result<(), Problem> {
        if !self.tools.is_visible() {
            let mut users = USERS.lock().unwrap_or_else(PoisonError::into_inner);
            users.1 |= start(self.tools, cancelled)?;
        }
        Ok(())
    }

    /// Something large takes longer than the window.
    fn keep(&mut self) {
        if self.since.elapsed() > WINDOW / 2 {
            self.since = Instant::now();
            extend(self.tools);
        }
    }
}

impl Drop for Window<'_> {
    fn drop(&mut self) {
        let mut users = USERS.lock().unwrap_or_else(PoisonError::into_inner);
        users.0 -= 1;
        if users.0 == 0 && std::mem::take(&mut users.1) {
            let _ = self.tools.helper(&["stop"]).status();
        }
    }
}

fn extend(tools: &Tools) {
    let seconds = WINDOW.as_secs().to_string();
    let _ = tools.helper(&["start", &seconds]).status();
}

/// Returns whether it has to be ended as well. Somebody else can have started it.
fn start(tools: &Tools, cancelled: &AtomicBool) -> Result<bool, Problem> {
    if tools.status() == Status::Endless {
        return Ok(false);
    }
    let seconds = WINDOW.as_secs().to_string();
    // The firmware does not always begin to send.
    for _ in 0..3 {
        let child = tools.helper(&["start", &seconds]).spawn();
        let mut child = child.map_err(|e| {
            eprintln!("pkexec: {e}");
            Problem::Radio
        })?;
        let code = loop {
            if is(cancelled) {
                // It also ends a start.
                let _ = tools.helper(&["stop"]).status();
                let _ = child.wait();
                return Err(Problem::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => thread::sleep(STEP),
                Err(_) => return Err(Problem::Radio),
            }
        };
        match code {
            Some(0) => return Ok(true),
            // It was on, and now goes on for the whole time.
            Some(5) if tools.is_visible() => return Ok(true),
            Some(3 | 5) => thread::sleep(Duration::from_secs(1)),
            _ => break,
        }
    }
    Err(Problem::Radio)
}

/// A program with all that it has started. It ends when this is dropped.
struct Running(Child);

impl Running {
    fn start(mut command: Command) -> Result<(Self, mpsc::Receiver<String>), Problem> {
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn();
        let mut child = child.map_err(|e| {
            eprintln!("{}: {e}", command.get_program().to_string_lossy());
            Problem::Broken
        })?;
        let output = child.stdout.take();
        let lines = lines(output);
        Ok((Self(child), lines))
    }

    fn signal(&self, signal: i32) {
        let group = self.0.id() as libc::pid_t;
        // SAFETY: only a number. The child was not waited for, so it is still its own.
        unsafe { libc::kill(-group, signal) };
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) {
            return;
        }
        // The announcement over Bluetooth has to be taken back.
        self.signal(libc::SIGTERM);
        for _ in 0..15 {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(STEP);
        }
        self.signal(libc::SIGKILL);
        let _ = self.0.wait();
    }
}

fn lines(output: Option<ChildStdout>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    if let Some(output) = output {
        thread::spawn(move || {
            for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).into_owned();
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
    }
    receiver
}

/// What went over the AirDrop link so far. `way` is `rx` or `tx`.
fn traffic(way: &str) -> u64 {
    let file = format!("/sys/class/net/{INTERFACE}/statistics/{way}_bytes");
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.trim().parse().unwrap_or(0)
}

pub fn send(
    tools: &Tools,
    pipes: Vec<(String, OwnedFd)>,
    chosen: &mpsc::Receiver<Choice>,
    cancelled: &AtomicBool,
    tell: &Tell,
) {
    let fails = |problem| {
        if problem != Problem::Cancelled {
            tell(Event::Send(Sending::Failed(problem)));
        }
    };
    let items = Items::read(pipes, cancelled);
    tell(Event::Read);
    let items = items.and_then(|mut items| {
        tell(Event::Items {
            title: items.title(),
            picture: items.picture(),
        });
        items.pack(cancelled)?;
        Ok(items)
    });
    match items {
        Ok(items) => loop {
            match once(tools, &items, chosen, cancelled, tell) {
                Ok(name) => {
                    tell(Event::Send(Sending::Sent(name)));
                    rest(RESULT, cancelled);
                    break;
                }
                Err(problem) => fails(problem),
            }
            let end = Instant::now() + LONG_RESULT;
            let again = loop {
                match chosen.recv_timeout(STEP) {
                    Ok(Choice::Again) => break true,
                    Err(RecvTimeoutError::Timeout) | Ok(Choice::To(_)) => {}
                    Err(RecvTimeoutError::Disconnected) => break false,
                }
                if is(cancelled) || Instant::now() > end {
                    break false;
                }
            };
            if !again {
                break;
            }
        },
        Err(problem) => {
            fails(problem);
            rest(LONG_RESULT, cancelled);
        }
    }
    tell(Event::Over);
}

fn rest(time: Duration, cancelled: &AtomicBool) {
    let end = Instant::now() + time;
    while !is(cancelled) && Instant::now() < end {
        thread::sleep(STEP);
    }
}

/// Returns the name of the one that has got it.
fn once(
    tools: &Tools,
    items: &Items,
    chosen: &mpsc::Receiver<Choice>,
    cancelled: &AtomicBool,
    tell: &Tell,
) -> Result<String, Problem> {
    tell(Event::Send(Sending::Starting));
    let mut window = Window::open(tools, cancelled)?;
    let peer = search(tools, &window, chosen, cancelled, tell)?;
    let name = super::names(std::slice::from_ref(&peer)).remove(0);
    tell(Event::Send(Sending::Asking(name.clone())));

    let mut command = tools.sender();
    command.args(["--mac", &peer.address, "--wait", &ANSWER.to_string()]);
    for link in &items.links {
        command.args(["--url", link]);
    }
    command.arg("--").args(&items.files);
    let (mut running, lines) = Running::start(command)?;
    let mut upload = None;
    let mut told = 0.;
    let mut problem = Problem::Silent;
    loop {
        if is(cancelled) {
            return Err(Problem::Cancelled);
        }
        window.keep();
        match lines.recv_timeout(STEP) {
            Ok(line) => match Line::read(&line) {
                Some(Line::Accepted) => {
                    problem = Problem::Broken;
                    if items.links.is_empty() {
                        tell(Event::Send(Sending::Uploading(name.clone(), 0.)));
                    }
                }
                Some(Line::Declined) => problem = Problem::Declined,
                Some(Line::Upload(size)) => upload = Some((traffic("tx"), size)),
                None => {}
            },
            Err(RecvTimeoutError::Timeout) => {}
            // It closes its output when it ends.
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if let Some((before, size)) = upload {
            let part = part(traffic("tx").saturating_sub(before), size);
            if part >= told + 0.005 {
                told = part;
                tell(Event::Send(Sending::Uploading(name.clone(), part)));
            }
        }
    }
    let done = running.0.wait().is_ok_and(|status| status.success());
    done.then_some(name).ok_or(problem)
}

/// It is all there only when the other one says so.
fn part(done: u64, size: u64) -> f64 {
    (done as f64 / size.max(1) as f64).min(0.99)
}

fn search(
    tools: &Tools,
    window: &Window,
    chosen: &mpsc::Receiver<Choice>,
    cancelled: &AtomicBool,
    tell: &Tell,
) -> Result<Peer, Problem> {
    let mut peers: Vec<Peer> = Vec::new();
    tell(Event::Send(Sending::Searching(Vec::new())));
    let end = Instant::now() + SEARCH;
    let mut helps = Some(Instant::now() + PATIENCE);
    // One that is too old could mean another device.
    while chosen.try_recv().is_ok() {}
    while Instant::now() < end {
        let mut command = tools.sender();
        command.args(["--list", "--names", "--stream"]);
        let (_running, lines) = Running::start(command)?;
        let begun = Instant::now();
        loop {
            if is(cancelled) {
                return Err(Problem::Cancelled);
            }
            if helps.take_if(|t| *t <= Instant::now()).is_some() && peers.is_empty() {
                tell(Event::Send(Sending::NobodyYet));
            }
            match chosen.try_recv() {
                Ok(Choice::To(peer)) => return Ok(peer),
                Err(TryRecvError::Disconnected) => return Err(Problem::Cancelled),
                Ok(Choice::Again) | Err(TryRecvError::Empty) => {}
            }
            match lines.recv_timeout(STEP) {
                Ok(line) => {
                    let Some((address, name)) = answer(&line) else {
                        continue;
                    };
                    let before = peers.clone();
                    meet(&mut peers, address, name);
                    if peers != before {
                        tell(Event::Send(Sending::Searching(peers.clone())));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        window.revive(cancelled)?;
        // Not as fast as possible if it fails at once.
        if begun.elapsed() < Duration::from_secs(2) {
            rest(Duration::from_secs(2), cancelled);
        }
    }
    Err(Problem::Nobody)
}

/// `name` is `None` for one that did not answer.
fn meet(peers: &mut Vec<Peer>, address: &str, name: Option<&str>) {
    let Some(name) = name else {
        return peers.retain(|p| p.address != address);
    };
    // A device gets another address from time to time, so a name is worth more.
    let same = |p: &&mut Peer| p.address == address || !name.is_empty() && p.name == name;
    if let Some(peer) = peers.iter_mut().find(same) {
        address.clone_into(&mut peer.address);
        if !name.is_empty() {
            name.clone_into(&mut peer.name);
        }
    } else {
        peers.push(Peer {
            address: address.into(),
            name: name.into(),
        });
    }
}

/// A line of the list: `02:…:06   -45 dBm  [fe80::…%awdl0]:8770  Name`
fn answer(line: &str) -> Option<(&str, Option<&str>)> {
    let (address, rest) = line.split_once(' ')?;
    let is_address = address.len() == 17
        && address
            .split(':')
            .all(|p| p.len() == 2 && u8::from_str_radix(p, 16).is_ok());
    let (_, rest) = rest.split_once("]:").filter(|_| is_address)?;
    let (_, name) = rest.split_once("  ")?;
    Some((
        address,
        match name.trim() {
            "(no response)" => None,
            "(anonymous)" => Some(""),
            name => Some(name),
        },
    ))
}

/// What the sender says.
#[derive(Debug, PartialEq, Eq)]
enum Line {
    Accepted,
    Declined,
    /// So many bytes go over the air.
    Upload(u64),
}

impl Line {
    fn read(line: &str) -> Option<Self> {
        // `DATE TIME INFO send: TIME ASK -> accepted (2.10s)`
        let (_, text) = line.split_once(" INFO send: ")?;
        let (_, text) = text.split_once(' ')?;
        if let Some(answer) = text.strip_prefix("ASK -> ") {
            return Some(if answer.starts_with("accepted") {
                Self::Accepted
            } else {
                Self::Declined
            });
        }
        let (size, _) = text.strip_prefix("UPLOAD ")?.split_once(" B dvzip ")?;
        size.parse().ok().map(Self::Upload)
    }
}

/// What the receiver says. Names are those that the other device has chosen.
#[derive(Debug, PartialEq, Eq)]
enum Heard<'a> {
    Folder(&'a Path),
    Ask {
        from: &'a str,
        names: Vec<&'a str>,
        size: u64,
    },
    Begins,
    /// With which one it is, and of how many.
    Stored(&'a str, usize, usize),
    Fails,
}

impl<'a> Heard<'a> {
    fn read(line: &'a str) -> Option<Self> {
        // `DATE TIME LEVEL root: TEXT`, where only the text can have words of others.
        let mut parts = line.splitn(5, ' ').skip(3);
        let (from, text) = (parts.next()?, parts.next()?);
        if from != "root:" {
            return None;
        }
        if let Some(rest) = text.strip_prefix("serving ") {
            let (_, folder) = rest.split_once(", receiving into ")?;
            return Some(Self::Folder(Path::new(folder)));
        }
        if let Some(rest) = text.strip_prefix("ask from ") {
            let (from, rest) = rest.split_once("): type ")?;
            let from = from.rsplit_once(" (").map_or(from, |(name, _)| name);
            let (_, list) = rest.split_once(" item(s): ")?;
            let (mut names, mut size) = (Vec::new(), 0_u64);
            // `NAME TYPE SIZEB; …`
            for item in list.split("; ") {
                let mut words = item.rsplitn(3, ' ');
                let bytes = words.next().and_then(|w| w.strip_suffix('B'));
                let (_, name) = (words.next(), words.next());
                names.extend(name);
                let bytes = bytes.and_then(|b| b.parse().ok()).unwrap_or(0);
                size = size.saturating_add(bytes);
            }
            let from = if from == "None" { "" } else { from };
            return Some(Self::Ask { from, names, size });
        }
        if let Some(rest) = text.strip_prefix("link stored as ") {
            let (name, _) = rest.split_once(" -> ")?;
            return Some(Self::Stored(name, 1, 1));
        }
        if let Some(rest) = text.strip_prefix("upload ") {
            let (head, rest) = rest.split_once(": ")?;
            if let Some(name) = rest.strip_prefix("stored ") {
                let (i, count) = match head.split_once(" (") {
                    Some((_, place)) => {
                        let (i, count) = place.strip_suffix(')')?.split_once('/')?;
                        (i.parse().ok()?, count.parse().ok()?)
                    }
                    None => (1, 1),
                };
                return Some(Self::Stored(name, i, count));
            }
            return rest.contains(" free bytes allows ").then_some(Self::Begins);
        }
        let fails = text.starts_with("/Upload rejected: ")
            || text.starts_with("/Upload peer disconnected: ")
            || text.starts_with("no Upload within ");
        fails.then_some(Self::Fails)
    }
}

/// One that ends does not take the service away from the next one.
static LISTENS: Mutex<()> = Mutex::new(());

pub fn receive(tools: &Tools, always: bool, cancelled: &AtomicBool, tell: &Tell) {
    let _listens = LISTENS.lock().unwrap_or_else(PoisonError::into_inner);
    if always {
        return receive_always(tools, cancelled, tell);
    }
    if let Err(problem) = listen(tools, false, cancelled, tell)
        && problem != Problem::Cancelled
    {
        tell(Event::Receive(Receiving::Failed(problem)));
        rest(LONG_RESULT, cancelled);
    }
    tell(Event::Over);
}

/// Sleep ends it, and the radio does not always start. Nobody waits for it, so that is not shown.
fn receive_always(tools: &Tools, cancelled: &AtomicBool, tell: &Tell) {
    let mut pause = AGAIN.0;
    while !is(cancelled) {
        let begun = Instant::now();
        if let Err(problem) = listen(tools, true, cancelled, tell)
            && problem != Problem::Cancelled
        {
            eprintln!("AirDrop: {problem:?}");
        }
        if begun.elapsed() > AGAIN.1 {
            pause = AGAIN.0;
        }
        rest(pause, cancelled);
        pause = (pause * 2).min(AGAIN.1);
    }
}

/// Another one after sleep, and nothing if there is none.
fn interface() -> Option<String> {
    std::fs::read_to_string(format!("/sys/class/net/{INTERFACE}/ifindex")).ok()
}

/// The service that takes the files. It ends when this is dropped.
struct Receiver;

impl Receiver {
    fn start() -> Result<Self, Problem> {
        // Made first, as it may have started although it says that it has not.
        let receiver = Self;
        let done = Self::tell("start");
        done.then_some(receiver).ok_or(Problem::Broken)
    }

    fn is_active() -> bool {
        Self::tell("--quiet is-active")
    }

    fn tell(what: &str) -> bool {
        let status = Command::new("systemctl")
            .arg("--user")
            .args(what.split(' '))
            .arg(RECEIVER)
            .stdin(Stdio::null())
            .status();
        status.is_ok_and(|s| s.success())
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        Self::tell("stop");
    }
}

fn listen(tools: &Tools, always: bool, cancelled: &AtomicBool, tell: &Tell) -> Result<(), Problem> {
    tell(Event::Receive(Receiving::Starting));
    let mut window = Window::open(tools, cancelled)?;
    let mut journal = Command::new("journalctl");
    journal.args([
        "--user",
        "--follow",
        "--lines=0",
        "--output=cat",
        "--unit",
        RECEIVER,
    ]);
    let (_journal, lines) = Running::start(journal)?;
    // Until it listens.
    thread::sleep(3 * STEP);
    let _receiver = Receiver::start()?;
    if is(cancelled) {
        return Err(Problem::Cancelled);
    }
    tell(Event::Receive(Receiving::Visible));

    let mut folder = std::env::home_dir().unwrap_or_default().join("Downloads");
    let mut end = Instant::now() + WINDOW;
    let mut coming: Option<Coming> = None;
    let mut before = None;
    let mut files = Vec::new();
    // When a result goes.
    let mut shown: Option<Instant> = None;
    let (own, mut looked) = (interface(), Instant::now());
    while !is(cancelled) && (always || coming.is_some() || shown.is_some() || Instant::now() < end)
    {
        if always {
            // Still only for a while each time, so that it ends if the island does.
            window.keep();
            let mut works = interface() == own;
            if looked.elapsed() > LOOK {
                looked = Instant::now();
                works &= tools.is_visible() && Receiver::is_active();
            }
            if !works {
                if before.is_some() {
                    tell(Event::Receive(Receiving::Failed(Problem::Broken)));
                }
                return Err(Problem::Radio);
            }
        }
        if before.is_some() {
            // It is not cut off.
            window.keep();
            end = end.max(Instant::now() + Duration::from_secs(10));
        }
        if shown.take_if(|t| *t <= Instant::now()).is_some() {
            tell(Event::Receive(Receiving::Visible));
        }
        // Not ten times a second for the whole day.
        let waits = always && coming.is_none();
        let line = match lines.recv_timeout(if waits { 10 * STEP } else { STEP }) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => {
                if let (Some(c), Some(before)) = (&mut coming, before) {
                    let done = traffic("rx").saturating_sub(before);
                    if done.abs_diff(c.done) * 200 >= c.total.max(1 << 20) {
                        c.done = done;
                        tell(Event::Receive(Receiving::Coming(c.clone())));
                    }
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return Err(Problem::Broken),
        };
        match Heard::read(&line) {
            Some(Heard::Folder(new)) => new.clone_into(&mut folder),
            Some(Heard::Ask { from, names, size }) => {
                files.clear();
                before = None;
                coming = Some(Coming {
                    from: from.to_owned(),
                    names: names.into_iter().map(str::to_owned).collect(),
                    done: 0,
                    total: size,
                });
            }
            Some(Heard::Begins) => {
                shown = None;
                before = Some(traffic("rx"));
                let coming = coming.get_or_insert_default().clone();
                tell(Event::Receive(Receiving::Coming(coming)));
            }
            Some(Heard::Stored(name, i, count)) => {
                // A name only, never a way to somewhere else.
                files.extend(Path::new(name).file_name().map(|n| folder.join(n)));
                if i < count {
                    continue;
                }
                before = None;
                let from = coming.take().unwrap_or_default().from;
                let files = std::mem::take(&mut files);
                if !files.is_empty() {
                    shown = Some(Instant::now() + LONG_RESULT);
                    tell(Event::Receive(Receiving::Arrived { from, files }));
                }
            }
            Some(Heard::Fails) if coming.take().is_some() => {
                before = None;
                shown = Some(Instant::now() + LONG_RESULT);
                tell(Event::Receive(Receiving::Failed(Problem::Broken)));
            }
            Some(Heard::Fails) | None => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list_of_devices() {
        let row =
            |end: &str| format!("e2:9d:03:6c:58:23   -45 dBm  [fe80::e09d%awdl0]:8770  {end}");
        let address = "e2:9d:03:6c:58:23";
        assert_eq!(
            answer(&row("Mona's  Mac")),
            Some((address, Some("Mona's  Mac")))
        );
        assert_eq!(answer(&row("(anonymous)")), Some((address, Some(""))));
        assert_eq!(answer(&row("(no response)")), Some((address, None)));
        assert_eq!(
            answer("no devices found: nothing nearby is advertising."),
            None
        );

        let mut peers = Vec::new();
        meet(&mut peers, "a", Some(""));
        meet(&mut peers, "a", Some("Mona"));
        // The same one with a new address.
        meet(&mut peers, "b", Some("Mona"));
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].address, "b");
        meet(&mut peers, "c", Some(""));
        meet(&mut peers, "b", None);
        assert_eq!(peers.len(), 1);
    }

    #[test]
    fn reads_whether_it_is_on() {
        let status = |visible, remaining| {
            Status::read(&format!(
                r#"{{"visible":{visible},"remaining":{remaining},"reason":"ok"}}"#
            ))
        };
        assert_eq!(status("false", "null"), Status::Off);
        assert_eq!(status("true", "512"), Status::On);
        assert_eq!(status("true", "null"), Status::Endless);
        assert_eq!(Status::read(""), Status::Off);
    }

    #[test]
    fn reads_the_sender() {
        let line = |text: &str| Line::read(&format!("2027-01-02 10:00:00,123 INFO send: {text}"));
        assert_eq!(
            line("080000Z ASK -> accepted (2.10s)"),
            Some(Line::Accepted)
        );
        assert_eq!(
            line("080000Z ASK -> declined (2.10s)"),
            Some(Line::Declined)
        );
        let upload = "080000Z UPLOAD 1234 B dvzip (2000 B cpio) TransferID X";
        assert_eq!(line(upload), Some(Line::Upload(1234)));
        assert_eq!(line("080000Z UPLOAD a.png -> ok (900 B, 1.00s)"), None);
        assert_eq!(part(50, 100), 0.5);
        assert_eq!(part(500, 100), 0.99);
    }

    #[test]
    fn reads_the_receiver() {
        let line = |text: &str| format!("2027-01-02 10:00:00,123 INFO root: {text}");
        let text = line(
            "ask from Mona (x) (iPhone17,1): type files, 2 item(s): \
             a b.png public.png 100B; c.mov public.movie 50B",
        );
        let ask = Heard::Ask {
            from: "Mona (x)",
            names: vec!["a b.png", "c.mov"],
            size: 150,
        };
        assert_eq!(Heard::read(&text), Some(ask));
        let text = line("upload A-1: 30% of 1000 free bytes allows 300 bytes");
        assert_eq!(Heard::read(&text), Some(Heard::Begins));
        let text = line("upload A-1 (2/3): stored a: stored b.png");
        assert_eq!(
            Heard::read(&text),
            Some(Heard::Stored("a: stored b.png", 2, 3))
        );
        let text = line("upload A-1: stored a.png");
        assert_eq!(Heard::read(&text), Some(Heard::Stored("a.png", 1, 1)));
        let text = line("link stored as example.org.url -> https://example.org");
        assert_eq!(
            Heard::read(&text),
            Some(Heard::Stored("example.org.url", 1, 1))
        );
        let text = line("/Upload rejected: too many uploads in progress");
        assert_eq!(Heard::read(&text), Some(Heard::Fails));
        let text = line(
            "serving 02._airdrop._tcp.local as a (b) on [fe80::1]:8771, receiving into /home/a/My Files",
        );
        assert_eq!(
            Heard::read(&text),
            Some(Heard::Folder(Path::new("/home/a/My Files")))
        );
        // Not from the receiver itself.
        assert_eq!(
            Heard::read("2027-01-02 10:00:00,123 INFO x: upload A: stored b"),
            None
        );
    }
}
