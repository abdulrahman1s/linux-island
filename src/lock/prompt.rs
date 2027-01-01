//! What happens with the password and fingers, without I/O: keys and answers go in, and what to do
//! comes out. Times are seconds.

use super::auth::{Answer, Finger};
use super::secret::Secret;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// With a text.
    Type,
    Enter,
    Backspace,
    /// The whole password.
    Clear,
    /// The same, or stop a check that takes long. Without a password it leaves the field.
    Escape,
    /// Tab, and with Shift. They are for the buttons.
    Next,
    Previous,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Wrong,
    /// For this many seconds no password is checked.
    Wait(u32),
    /// What PAM says, in its words.
    Said(String),
    Broken,
    FingerWrong,
    FingerAgain,
    FingerNeedsPassword,
    /// The computer does not sleep, restart or shut down now.
    PowerRefused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Typing,
    /// The number of the try.
    Checking(u32),
    Open,
}

pub enum Do {
    Nothing,
    Check(u32, Secret),
    Cancel,
}

pub struct Prompt {
    secret: Secret,
    state: State,
    tries: u32,
    failures: u32,
    /// Until then Enter does nothing.
    closed_until: f64,
    notice: Option<Notice>,
    /// When the notice goes.
    notice_until: f64,
    /// Counts what was wrong, for the shake.
    pub shakes: u32,
    pub finger: bool,
    /// The field is there to type in, since the last key.
    active: Option<f64>,
    /// The password can be read, since the last key.
    revealed: Option<f64>,
    /// Counts what changes the password.
    pub edits: u32,
}

/// PAM itself waits two seconds after a wrong password. This is what comes on top of it.
const fn pause(failures: u32) -> u32 {
    match failures {
        0..3 => 0,
        3..6 => 5,
        6..10 => 30,
        _ => 60,
    }
}

const NOTICE: f64 = 4.;
/// An empty field that nobody types in goes after this.
const UNUSED: f64 = 30.;
/// A password that can be read is hidden again after this, as its user may have left.
const REVEALED: f64 = 20.;

impl Prompt {
    pub fn new() -> Self {
        Self {
            secret: Secret::new(),
            state: State::Typing,
            tries: 0,
            failures: 0,
            closed_until: 0.,
            notice: None,
            notice_until: 0.,
            shakes: 0,
            finger: false,
            active: None,
            revealed: None,
            edits: 0,
        }
    }

    /// Nothing else opens the lock. It stays so.
    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    pub fn checks(&self) -> bool {
        matches!(self.state, State::Checking(_))
    }

    pub fn letters(&self) -> usize {
        self.secret.letters()
    }

    /// The eye was pressed: shows the password or hides it again.
    pub fn reveal(&mut self, now: f64) {
        if self.state == State::Typing {
            self.revealed = self.revealed.is_none().then_some(now);
            self.active = Some(now);
        }
    }

    /// The password, if it is to be seen.
    pub fn revealed(&self) -> Option<&Secret> {
        self.revealed.map(|_| &self.secret)
    }

    pub const fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// When something changes by itself.
    pub fn next_event(&self) -> Option<f64> {
        let notice = self.notice.as_ref().map(|_| self.notice_until);
        let unused = self.active.filter(|_| self.is_unused()).map(|t| t + UNUSED);
        let revealed = self.revealed.map(|t| t + REVEALED);
        notice
            .into_iter()
            .chain(unused)
            .chain(revealed)
            .min_by(f64::total_cmp)
    }

    fn is_unused(&self) -> bool {
        self.state == State::Typing && self.secret.is_empty()
    }

    /// Since when the field waits for the next key.
    pub const fn active(&self) -> Option<f64> {
        self.active
    }

    /// As a click on the field does.
    pub fn activate(&mut self, now: f64) {
        if self.state == State::Typing {
            self.active = Some(now);
        }
    }

    pub fn power_refused(&mut self, now: f64) {
        self.tell(Notice::PowerRefused, now);
    }

    /// `true` if it looks different now.
    pub fn tick(&mut self, now: f64) -> bool {
        let notice =
            self.notice.is_some() && now >= self.notice_until && self.notice.take().is_some();
        let unused = self.is_unused() && self.active.take_if(|t| now >= *t + UNUSED).is_some();
        let hidden = self.revealed.take_if(|t| now >= *t + REVEALED).is_some();
        notice || unused || hidden
    }

    fn tell(&mut self, notice: Notice, now: f64) {
        self.notice_until = match notice {
            Notice::Wait(seconds) => now + f64::from(seconds),
            _ => now + NOTICE,
        };
        self.notice = Some(notice);
    }

    pub fn key(&mut self, key: Key, text: &[u8], now: f64) -> Do {
        match (self.state, key) {
            (State::Checking(_), Key::Escape) => {
                self.state = State::Typing;
                return Do::Cancel;
            }
            (State::Typing, _) => {}
            // What is typed while it is checked belongs to no try.
            _ => return Do::Nothing,
        }
        // How long to wait stays to be seen.
        if !matches!(self.notice, Some(Notice::Wait(_))) {
            self.notice = None;
        }
        self.active = Some(now);
        self.revealed = self.revealed.map(|_| now);
        self.edits += 1;
        match key {
            Key::Type => {
                self.secret.push(text);
            }
            Key::Backspace => self.secret.pop(),
            Key::Escape if self.secret.is_empty() => {
                self.active = None;
                self.revealed = None;
            }
            Key::Clear | Key::Escape => self.secret.clear(),
            Key::Enter if now >= self.closed_until && !self.secret.is_empty() => {
                self.tries += 1;
                self.state = State::Checking(self.tries);
                self.revealed = None;
                let secret = std::mem::replace(&mut self.secret, Secret::new());
                return Do::Check(self.tries, secret);
            }
            Key::Enter | Key::Next | Key::Previous => {}
        }
        Do::Nothing
    }

    pub fn answer(&mut self, number: u32, answer: Answer, now: f64) {
        // One that was given up says nothing any more, not even if it was right.
        if self.state != State::Checking(number) {
            return;
        }
        self.state = State::Typing;
        self.active = Some(now);
        match answer {
            Answer::Yes => self.open(),
            Answer::No(said) => {
                self.failures += 1;
                self.shakes += 1;
                let wait = pause(self.failures);
                self.closed_until = now + f64::from(wait);
                self.tell(
                    match said {
                        Some(said) => Notice::Said(said),
                        None if wait > 0 => Notice::Wait(wait),
                        None => Notice::Wrong,
                    },
                    now,
                );
            }
            Answer::Broken(why) => {
                eprintln!("the password could not be checked: {why}");
                self.shakes += 1;
                self.tell(Notice::Broken, now);
            }
        }
    }

    pub fn finger(&mut self, finger: Finger, now: f64) {
        if self.is_open() {
            return;
        }
        self.finger = matches!(finger, Finger::Ready | Finger::No | Finger::Again);
        match finger {
            Finger::Yes => self.open(),
            Finger::No => {
                self.shakes += 1;
                self.tell(Notice::FingerWrong, now);
            }
            Finger::Again => self.tell(Notice::FingerAgain, now),
            Finger::NeedsPassword => self.tell(Notice::FingerNeedsPassword, now),
            Finger::Ready | Finger::Busy | Finger::Nothing => {}
        }
    }

    fn open(&mut self) {
        self.secret.clear();
        self.notice = None;
        self.active = None;
        self.revealed = None;
        self.state = State::Open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enter(p: &mut Prompt, text: &str, now: f64) -> Option<(u32, Vec<u8>)> {
        p.key(Key::Type, text.as_bytes(), now);
        match p.key(Key::Enter, b"", now) {
            Do::Check(number, secret) => Some((number, secret.bytes().to_vec())),
            _ => None,
        }
    }

    #[test]
    fn only_a_right_answer_opens() {
        let mut p = Prompt::new();
        assert_eq!(enter(&mut p, "ab", 0.), Some((1, b"ab".to_vec())));
        assert!(p.checks() && p.letters() == 0);
        p.answer(1, Answer::Broken(String::new()), 1.);
        assert!(!p.is_open());
        enter(&mut p, "ab", 1.).unwrap();
        p.answer(2, Answer::No(None), 2.);
        assert!(!p.is_open());
        assert_eq!(p.notice(), Some(&Notice::Wrong));
        enter(&mut p, "abc", 3.).unwrap();
        p.answer(3, Answer::Yes, 4.);
        assert!(p.is_open());
    }

    #[test]
    fn an_answer_without_its_question_opens_nothing() {
        let mut p = Prompt::new();
        p.answer(0, Answer::Yes, 0.);
        p.answer(1, Answer::Yes, 0.);
        assert!(!p.is_open());
        enter(&mut p, "ab", 0.).unwrap();
        assert!(matches!(p.key(Key::Escape, b"", 1.), Do::Cancel));
        p.answer(1, Answer::Yes, 1.);
        assert!(!p.is_open(), "it was given up");
        enter(&mut p, "cd", 1.).unwrap();
        p.answer(1, Answer::Yes, 1.);
        assert!(!p.is_open(), "the answer to the one before");
    }

    #[test]
    fn nothing_is_checked_without_a_password_or_while_it_waits() {
        let mut p = Prompt::new();
        assert!(enter(&mut p, "", 0.).is_none());
        for n in 1..=3 {
            let (number, _) = enter(&mut p, "x", 0.).unwrap();
            assert_eq!(number, n);
            p.answer(n, Answer::No(None), 0.);
        }
        assert_eq!(p.notice(), Some(&Notice::Wait(5)));
        assert!(enter(&mut p, "x", 4.).is_none());
        assert_eq!(p.letters(), 1, "but one can type");
        assert!(p.notice().is_some());
        assert!(p.tick(5.) && p.notice().is_none() && p.next_event().is_none());
        assert!(enter(&mut p, "y", 5.).is_some());
    }

    #[test]
    fn enter_alone_opens_the_field() {
        let mut p = Prompt::new();
        assert_eq!((p.active(), p.next_event()), (None, None));
        assert!(matches!(p.key(Key::Enter, b"", 1.), Do::Nothing));
        assert_eq!((p.active(), p.next_event()), (Some(1.), Some(31.)));
        p.key(Key::Type, b"a", 2.);
        assert_eq!(p.next_event(), None, "a password that was begun stays");
        p.key(Key::Escape, b"", 3.);
        assert!(p.letters() == 0 && p.active().is_some());
        p.key(Key::Escape, b"", 4.);
        assert_eq!(p.active(), None);

        p.activate(10.);
        assert!(!p.tick(39.) && p.tick(40.) && p.active().is_none());
        enter(&mut p, "ab", 50.).unwrap();
        assert!(!p.tick(90.), "it is checked");
        p.answer(1, Answer::No(None), 91.);
        assert_eq!(p.active(), Some(91.), "for the next try");
    }

    #[test]
    fn the_password_is_seen_only_as_long_as_one_types() {
        let mut p = Prompt::new();
        let seen = |p: &Prompt| p.revealed().map(|s| s.bytes().to_vec());
        p.key(Key::Type, b"ab", 0.);
        assert_eq!(seen(&p), None);
        p.reveal(1.);
        p.key(Key::Type, b"c", 15.);
        assert_eq!(seen(&p), Some(b"abc".to_vec()));
        assert!(!p.tick(34.) && p.next_event() == Some(35.));
        assert!(p.tick(35.) && seen(&p).is_none() && p.letters() == 3);
        p.reveal(40.);
        p.reveal(41.);
        assert_eq!(seen(&p), None, "pressed twice");
        p.reveal(42.);
        assert!(matches!(p.key(Key::Enter, b"", 43.), Do::Check(..)));
        p.reveal(43.);
        p.answer(1, Answer::No(None), 44.);
        assert_eq!(seen(&p), None, "the next try starts hidden");
    }

    #[test]
    fn keys_during_a_check_are_lost() {
        let mut p = Prompt::new();
        enter(&mut p, "ab", 0.).unwrap();
        assert!(enter(&mut p, "cd", 0.).is_none());
        assert_eq!(p.letters(), 0);
    }

    #[test]
    fn a_finger_opens_at_any_time() {
        for before in [Finger::No, Finger::Again, Finger::Ready, Finger::Busy] {
            let mut p = Prompt::new();
            enter(&mut p, "ab", 0.).unwrap();
            p.finger(before, 0.);
            assert!(!p.is_open());
            p.finger(Finger::Yes, 0.);
            assert!(p.is_open());
            p.answer(1, Answer::No(None), 1.);
            assert!(p.is_open() && p.notice().is_none());
        }
    }
}
