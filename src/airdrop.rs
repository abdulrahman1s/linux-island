//! AirDrop with Omdrop: sends what is dropped on the island, and receives while the user wants it.
//!
//! Omdrop's tools do the work (github.com/netmojo-systems/omdrop-awdl). Nothing here knows more of
//! AirDrop than how to start them and what they write.

mod dropped;
mod radio;

pub use dropped::{Items, wanted};
pub use radio::{Tools, tools};

use crate::{
    card::{Card, Face, Mark, Sort, Stage},
    island::Artwork,
    tr,
};
use anyhow::Result;
use std::{
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

/// Above the numbers of the cards in `apps`.
const SENDING: u64 = (7 << 32) + 1;
const RECEIVING: u64 = (7 << 32) + 2;
/// With the one to cancel there is room for no more.
const PEERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The Wi-Fi card does not do it, or the user may not.
    Radio,
    Nobody,
    /// It was there, and did not answer.
    Silent,
    Declined,
    Broken,
    TooLarge,
    Unreadable,
    /// The user does not want it any more.
    Cancelled,
}

impl Problem {
    fn text(self) -> String {
        tr!(match self {
            Self::Radio => "airdrop-no-radio",
            Self::Nobody => "airdrop-nobody",
            Self::Silent => "airdrop-silent",
            Self::Declined => "airdrop-declined",
            Self::TooLarge => "airdrop-too-large",
            Self::Unreadable => "airdrop-unreadable",
            Self::Broken | Self::Cancelled => "airdrop-broken",
        })
    }

    /// It can be another one the next time.
    const fn can_repeat(self) -> bool {
        !matches!(self, Self::TooLarge | Self::Unreadable)
    }
}

/// A device that can get something. Many phones do not tell their name to strangers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub address: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Sending {
    Preparing,
    /// The radio needs up to two minutes for the first time.
    Starting,
    Searching(Vec<Peer>),
    /// It still looks. An iPhone only listens while it is used.
    NobodyYet,
    Asking(String),
    Uploading(String, f64),
    Sent(String),
    Failed(Problem),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Receiving {
    Starting,
    /// Everyone near can send something now.
    Visible,
    Coming(Coming),
    Arrived {
        from: String,
        files: Vec<PathBuf>,
    },
    Failed(Problem),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coming {
    pub from: String,
    pub names: Vec<String>,
    pub done: u64,
    /// Zero if the sender did not say it.
    pub total: u64,
}

pub enum Event {
    /// The program that it came from can forget it.
    Read,
    Items {
        title: String,
        picture: Option<Artwork>,
    },
    Send(Sending),
    Receive(Receiving),
    Over,
}

/// What the user wants of a thread that sends.
enum Choice {
    To(Peer),
    Again,
}

/// The thread ends when this is dropped.
pub struct Handle {
    cancelled: Arc<AtomicBool>,
    choices: Option<mpsc::Sender<Choice>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

pub type Tell = Box<dyn Fn(Event) -> bool + Send>;

/// Sends what is read from `pipes`, which are of these types.
pub fn send(tools: Tools, pipes: Vec<(String, OwnedFd)>, tell: Tell) -> Result<Handle> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let (choices, chosen) = mpsc::channel();
    let stop = cancelled.clone();
    std::thread::Builder::new()
        .name("airdrop-send".into())
        .spawn(move || radio::send(&tools, pipes, &chosen, &stop, &tell))?;
    Ok(Handle {
        cancelled,
        choices: Some(choices),
    })
}

/// For a while, or until the handle is dropped.
pub fn receive(tools: Tools, always: bool, tell: Tell) -> Result<Handle> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    std::thread::Builder::new()
        .name("airdrop-receive".into())
        .spawn(move || radio::receive(&tools, always, &stop, &tell))?;
    Ok(Handle {
        cancelled,
        choices: None,
    })
}

/// What a press on a card leads to outside of this.
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    Open(PathBuf),
    ShowFile(PathBuf),
    Close,
}

#[derive(Default)]
struct Outgoing {
    title: String,
    picture: Option<Artwork>,
    state: Option<Sending>,
    handle: Option<Handle>,
}

/// What the island knows of it.
#[derive(Default)]
pub struct AirDrop {
    /// Something is held over the island.
    pub held: bool,
    /// Something is held beside it, and the user wants to see that it could be sent.
    pub near: bool,
    /// What arrives goes to the clipboard too.
    pub copies: bool,
    /// Others can send something all the time, so the island does not say it.
    pub always: bool,
    sending: Option<(u64, Outgoing)>,
    receiving: Option<(u64, Option<Receiving>, Option<Handle>)>,
    /// Counts the threads, as one that ends can still say something.
    threads: u64,
}

impl AirDrop {
    /// The number for what comes next.
    pub const fn next(&mut self) -> u64 {
        self.threads += 1;
        self.threads
    }

    pub fn sends(&mut self, thread: u64, handle: Handle) {
        let outgoing = Outgoing {
            title: "AirDrop".into(),
            state: Some(Sending::Preparing),
            handle: Some(handle),
            ..Outgoing::default()
        };
        self.sending = Some((thread, outgoing));
    }

    pub fn receives(&mut self, thread: u64, handle: Handle) {
        self.receiving = Some((thread, Some(Receiving::Starting), Some(handle)));
    }

    pub const fn is_receiving(&self) -> bool {
        self.receiving.is_some()
    }

    pub fn stop_receiving(&mut self) {
        self.receiving = None;
    }

    pub fn stop(&mut self) {
        self.sending = None;
        self.receiving = None;
        (self.held, self.near) = (false, false);
    }

    /// A transfer that has begun is not replaced by another one.
    pub fn is_busy(&self) -> bool {
        matches!(
            self.sending.as_ref().and_then(|(_, s)| s.state.as_ref()),
            Some(Sending::Asking(_) | Sending::Uploading(..))
        )
    }

    /// The files that have just come, if it is from the thread that still counts.
    pub fn hears_files<'a>(&self, thread: u64, event: &'a Event) -> Option<&'a [PathBuf]> {
        let counts = self.receiving.as_ref().is_some_and(|(t, ..)| *t == thread);
        match event {
            Event::Receive(Receiving::Arrived { files, .. }) if counts => Some(files),
            _ => None,
        }
    }

    /// Returns whether the user should see it although nobody has opened the island.
    pub fn hear(&mut self, thread: u64, event: Event) -> bool {
        if let Some((_, sending)) = self.sending.as_mut().filter(|(t, _)| *t == thread) {
            match event {
                Event::Items { title, picture } => {
                    (sending.title, sending.picture) = (title, picture);
                }
                Event::Send(state) => {
                    let found = |s: &Sending| matches!(s, Sending::Searching(p) if !p.is_empty());
                    let first = found(&state) && !sending.state.as_ref().is_some_and(found);
                    let ends = matches!(state, Sending::Sent(_) | Sending::Failed(_));
                    sending.state = Some(state);
                    return first || ends;
                }
                Event::Over => self.sending = None,
                Event::Read | Event::Receive(_) => {}
            }
        } else if let Some((_, state, _)) = self.receiving.as_mut().filter(|(t, ..)| *t == thread) {
            match event {
                Event::Receive(new) => {
                    let comes = |r: &Receiving| matches!(r, Receiving::Coming(_));
                    // Also not when it waits for the next one again.
                    let waits = matches!(
                        (&state, &new),
                        (
                            Some(
                                Receiving::Arrived { .. }
                                    | Receiving::Coming(_)
                                    | Receiving::Failed(_)
                            ),
                            Receiving::Visible
                        )
                    );
                    let goes_on = comes(&new) && state.as_ref().is_some_and(comes);
                    let starts = new == Receiving::Starting;
                    *state = Some(new);
                    return !waits && !goes_on && !starts && !self.is_quiet();
                }
                Event::Over => self.receiving = None,
                _ => {}
            }
        }
        false
    }

    fn is_quiet(&self) -> bool {
        let state = self.receiving.as_ref().and_then(|(_, s, _)| s.as_ref());
        self.always && matches!(state, Some(Receiving::Starting | Receiving::Visible))
    }

    /// What it says to somebody who asks.
    pub fn status(&self) -> Option<Card> {
        let (_, state, _) = self.receiving.as_ref()?;
        Some(receiving_card(state.as_ref()?, self.copies, self.always))
    }

    /// Whether the card comes before the music.
    pub fn card(&self) -> Option<(Card, bool)> {
        let drop = || Card {
            title: "AirDrop".into(),
            text: tr!("airdrop-drop"),
            // Beside the notch.
            ends: ["AirDrop".into(), String::new()],
            ..empty(SENDING, Stage::Drop)
        };
        if self.held {
            return Some((drop(), true));
        }
        if let Some((_, sending)) = &self.sending {
            return Some((sending_card(sending)?, true));
        }
        if self.near {
            return Some((drop(), true));
        }
        if self.is_quiet() {
            return None;
        }
        let waits = matches!(self.receiving, Some((_, Some(Receiving::Visible), _)));
        Some((self.status()?, !waits))
    }

    /// `None` for a press on the card itself.
    pub fn press(&mut self, card: u64, button: Option<usize>) -> Option<Act> {
        if card == SENDING {
            let button = button?;
            let (_, sending) = self.sending.as_ref()?;
            let choices = sending.handle.as_ref().and_then(|h| h.choices.as_ref());
            let choice = match sending.state.as_ref()? {
                Sending::Searching(peers) => peers
                    .iter()
                    .take(PEERS)
                    .nth(button)
                    .cloned()
                    .map(Choice::To),
                Sending::Failed(p) if p.can_repeat() && button == 0 => Some(Choice::Again),
                _ => None,
            };
            if let (Some(choice), Some(choices)) = (choice, choices)
                && choices.send(choice).is_ok()
            {
                return None;
            }
            self.sending = None;
            return Some(Act::Close);
        }
        let (_, state, _) = self.receiving.as_mut()?;
        match state.as_ref()? {
            Receiving::Arrived { files, .. } => {
                let file = files.first()?.clone();
                Some(match button {
                    Some(0) if files.len() == 1 => Act::Open(file),
                    None if files.len() == 1 => Act::Open(file),
                    _ => Act::ShowFile(file),
                })
            }
            Receiving::Failed(_) if self.always => {
                button?;
                *state = Some(Receiving::Visible);
                Some(Act::Close)
            }
            _ => {
                button?;
                self.receiving = None;
                Some(Act::Close)
            }
        }
    }
}

/// One of each, for pictures.
pub fn samples() -> Vec<Card> {
    let peer = |name: &str| Peer {
        address: String::new(),
        name: name.into(),
    };
    let mona = || "Mona".to_owned();
    let sends = |state| {
        sending_card(&Outgoing {
            title: "Beach.jpg".into(),
            picture: Some(Artwork {
                id: 9,
                bytes: crate::draw::sample_picture(9),
            }),
            state: Some(state),
            handle: None,
        })
    };
    let coming = Coming {
        from: mona(),
        names: vec!["Lantern Valley.mov".into()],
        done: 31 << 20,
        total: 84 << 20,
    };
    let arrived = Receiving::Arrived {
        from: mona(),
        files: vec!["/Lantern Valley.mov".into()],
    };
    let held = AirDrop {
        held: true,
        ..AirDrop::default()
    };
    let several = vec![peer("Mona’s iPhone"), peer(""), peer(""), peer("Studio")];
    [
        held.card().map(|(card, _)| card),
        sends(Sending::Searching(vec![])),
        sends(Sending::NobodyYet),
        sends(Sending::Searching(several)),
        sends(Sending::Asking(mona())),
        sends(Sending::Uploading(mona(), 0.42)),
        sends(Sending::Sent(mona())),
        sends(Sending::Failed(Problem::Declined)),
        Some(receiving_card(&Receiving::Visible, true, false)),
        Some(receiving_card(&Receiving::Coming(coming), true, false)),
        Some(receiving_card(&arrived, true, false)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn empty(id: u64, stage: Stage) -> Card {
    Card {
        over: String::new(),
        lines: 1,
        mark: Mark::AirDrop(stage),
        ..Card::empty(Sort::AirDrop, id)
    }
}

fn sending_card(sending: &Outgoing) -> Option<Card> {
    let (stage, text) = match sending.state.as_ref()? {
        Sending::Preparing => (Stage::Search, tr!("airdrop-preparing")),
        Sending::Starting => (Stage::Search, tr!("airdrop-starting")),
        Sending::Searching(p) if p.is_empty() => (Stage::Search, tr!("airdrop-searching")),
        Sending::NobodyYet => (Stage::Search, tr!("airdrop-nobody-yet")),
        Sending::Searching(_) => (Stage::Search, tr!("airdrop-choose")),
        Sending::Asking(name) => (Stage::Search, tr!("airdrop-asking", name = name.as_str())),
        Sending::Uploading(name, _) => (Stage::Up, tr!("airdrop-sending", name = name.as_str())),
        Sending::Sent(name) => (Stage::Done, tr!("airdrop-sent", name = name.as_str())),
        Sending::Failed(problem) => (Stage::Failed, problem.text()),
    };
    let mut card = Card {
        picture: sending.picture.clone(),
        over: "AirDrop".into(),
        title: sending.title.clone(),
        text,
        ..empty(SENDING, stage)
    };
    let mut button = |text| card.buttons.push(Face::Text(text));
    match sending.state.as_ref()? {
        Sending::Sent(_) => {}
        Sending::Failed(problem) => {
            if problem.can_repeat() {
                button(tr!("airdrop-again"));
            }
            button(tr!("airdrop-close"));
        }
        state => {
            if let Sending::Searching(peers) = state {
                names(peers).into_iter().take(PEERS).for_each(&mut button);
            }
            button(tr!("airdrop-cancel"));
        }
    }
    if let Sending::Uploading(_, part) = sending.state.as_ref()? {
        card.progress = Some(*part);
        card.ends[1] = percent(*part);
    }
    Some(card)
}

fn percent(part: f64) -> String {
    format!("{}\u{a0}%", (part * 100.).floor())
}

/// Those without a name get a number, if there are several.
fn names(peers: &[Peer]) -> Vec<String> {
    let several = peers.iter().filter(|p| p.name.is_empty()).count() > 1;
    let mut number = 0;
    let name = |p: &Peer| match p.name.as_str() {
        "" if several => {
            number += 1;
            tr!("airdrop-unnamed-number", number = number)
        }
        "" => tr!("airdrop-unnamed"),
        name => name.to_owned(),
    };
    peers.iter().map(name).collect()
}

fn receiving_card(state: &Receiving, copies: bool, always: bool) -> Card {
    let (stage, title, text) = match state {
        Receiving::Starting => (Stage::Search, "AirDrop".into(), tr!("airdrop-starting")),
        Receiving::Visible => (
            Stage::Rest,
            tr!("airdrop-visible"),
            tr!(if always {
                "airdrop-everyone-always"
            } else {
                "airdrop-everyone"
            }),
        ),
        Receiving::Coming(c) => (
            Stage::Down,
            title(c.names.iter().map(String::as_str)),
            tr!("airdrop-from", name = c.from.as_str()),
        ),
        Receiving::Arrived { from, files } => (
            Stage::Done,
            title(files.iter().map(|f| file_name(f))),
            if copies {
                tr!("airdrop-copied", name = from.as_str())
            } else {
                tr!("airdrop-from", name = from.as_str())
            },
        ),
        Receiving::Failed(problem) => (Stage::Failed, "AirDrop".into(), problem.text()),
    };
    let mut card = Card {
        title,
        text,
        ..empty(RECEIVING, stage)
    };
    match state {
        Receiving::Coming(c) => {
            card.over = "AirDrop".into();
            if c.total > 0 {
                let part = (c.done as f64 / c.total as f64).min(0.99);
                card.progress = Some(part);
                card.ends = [
                    crate::apps::part(Some(c.done.min(c.total)), Some(c.total)),
                    percent(part),
                ];
            }
        }
        Receiving::Arrived { files, .. } => {
            card.over = "AirDrop".into();
            if files.len() == 1 {
                card.buttons.push(Face::Text(tr!("download-open")));
            }
            card.buttons.push(Face::Text(tr!("download-show")));
        }
        Receiving::Failed(_) => card.buttons.push(Face::Text(tr!("airdrop-close"))),
        Receiving::Starting | Receiving::Visible => {
            card.buttons.push(Face::Text(tr!("airdrop-stop")));
        }
    }
    card
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("?")
}

/// The name of one, or how many there are.
fn title<'a>(names: impl ExactSizeIterator<Item = &'a str>) -> String {
    let (count, mut names) = (names.len(), names);
    match names.next() {
        Some(name) if count == 1 => name.to_owned(),
        _ => tr!("airdrop-items", count = count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle() -> (Handle, mpsc::Receiver<Choice>) {
        let (sender, receiver) = mpsc::channel();
        let handle = Handle {
            cancelled: Arc::default(),
            choices: Some(sender),
        };
        (handle, receiver)
    }

    fn peer(name: &str) -> Peer {
        Peer {
            address: format!("02:00:00:00:00:0{}", name.len()),
            name: name.into(),
        }
    }

    #[test]
    fn a_press_chooses_a_device() {
        let mut a = AirDrop::default();
        let (handle, chosen) = handle();
        let stopped = handle.cancelled.clone();
        let thread = a.next();
        a.sends(thread, handle);
        assert!(!a.hear(thread, Event::Send(Sending::Searching(vec![]))));
        let found = Sending::Searching(vec![peer("Mona"), peer("")]);
        assert!(a.hear(thread, Event::Send(found.clone())));
        // The next one does not open the island again.
        assert!(!a.hear(thread, Event::Send(found)));
        let (card, _) = a.card().unwrap();
        assert_eq!(card.buttons.len(), 3);
        assert_eq!(a.press(card.id, Some(1)), None);
        assert!(matches!(chosen.try_recv(), Ok(Choice::To(p)) if p == peer("")));
        // What another thread says is old.
        assert!(!a.hear(thread + 1, Event::Over));
        assert!(a.card().is_some());
        assert_eq!(a.press(card.id, Some(2)), Some(Act::Close));
        assert!(stopped.load(Ordering::Relaxed) && a.card().is_none());
    }

    #[test]
    fn says_that_something_near_could_be_sent() {
        let mut a = AirDrop {
            near: true,
            ..AirDrop::default()
        };
        assert_eq!(a.card().unwrap().0.mark, Mark::AirDrop(Stage::Drop));
        let thread = a.next();
        a.sends(thread, handle().0);
        let (card, _) = a.card().unwrap();
        assert_eq!(card.mark, Mark::AirDrop(Stage::Search));
    }

    #[test]
    fn nothing_replaces_a_transfer() {
        let mut a = AirDrop::default();
        let thread = a.next();
        a.sends(thread, handle().0);
        assert!(!a.is_busy());
        a.hear(thread, Event::Send(Sending::Uploading("Mona".into(), 0.5)));
        assert!(a.is_busy());
        let (card, _) = a.card().unwrap();
        assert_eq!(card.progress, Some(0.5));
        assert_eq!(card.mark, Mark::AirDrop(Stage::Up));
    }

    #[test]
    fn shows_what_comes() {
        let mut a = AirDrop::default();
        let thread = a.next();
        a.receives(thread, handle().0);
        assert!(a.hear(thread, Event::Receive(Receiving::Visible)));
        // Waiting for others does not take the place of the music.
        assert!(!a.card().unwrap().1);
        let coming = |done| {
            Event::Receive(Receiving::Coming(Coming {
                from: "Mona".into(),
                names: vec!["a.mov".into()],
                done,
                total: 100,
            }))
        };
        assert!(a.hear(thread, coming(0)));
        assert!(!a.hear(thread, coming(50)));
        let (card, first) = a.card().unwrap();
        assert!(first);
        assert_eq!(card.progress, Some(0.5));
        let file = PathBuf::from("/home/a/Downloads/a.mov");
        let files = vec![file.clone()];
        let from = "Mona".into();
        assert!(a.hear(thread, Event::Receive(Receiving::Arrived { from, files })));
        assert_eq!(a.press(card.id, Some(0)), Some(Act::Open(file.clone())));
        assert_eq!(a.press(card.id, Some(1)), Some(Act::ShowFile(file)));
        assert!(!a.hear(thread, Event::Receive(Receiving::Visible)));
        assert_eq!(a.press(card.id, Some(0)), Some(Act::Close));
        assert!(!a.is_receiving());
    }

    #[test]
    fn is_quiet_while_it_is_always_ready() {
        let mut a = AirDrop {
            always: true,
            ..AirDrop::default()
        };
        let thread = a.next();
        a.receives(thread, handle().0);
        assert!(a.card().is_none());
        assert!(!a.hear(thread, Event::Receive(Receiving::Visible)));
        assert!(a.card().is_none());
        let card = a.status().unwrap();
        let fails = || Event::Receive(Receiving::Failed(Problem::Broken));
        assert!(a.hear(thread, Event::Receive(Receiving::Coming(Coming::default()))));
        assert!(a.card().unwrap().1);
        assert!(a.hear(thread, fails()));
        // To close what it says is not to end it.
        assert_eq!(a.press(card.id, Some(0)), Some(Act::Close));
        assert!(a.is_receiving() && a.card().is_none());
        assert_eq!(a.press(card.id, Some(0)), Some(Act::Close));
        assert!(!a.is_receiving());
    }

    #[test]
    fn numbers_those_without_a_name() {
        let all = names(&[peer(""), peer("Mona"), peer("")]);
        assert_ne!(all[0], all[2]);
        assert_eq!(all[1], "Mona");
    }

    #[test]
    fn only_files_that_count_are_copied() {
        let mut airdrop = AirDrop::default();
        let event = Event::Receive(Receiving::Arrived {
            from: "A".into(),
            files: vec!["/a".into(), "/b".into()],
        });
        assert_eq!(airdrop.hears_files(1, &event), None);
        airdrop.receiving = Some((1, Some(Receiving::Visible), None));
        assert_eq!(airdrop.hears_files(1, &event).map(<[_]>::len), Some(2));
        assert_eq!(airdrop.hears_files(2, &event), None);
        assert_eq!(
            airdrop.hears_files(1, &Event::Receive(Receiving::Visible)),
            None
        );
    }
}
