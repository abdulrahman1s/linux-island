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
    /// The same, or stop a check that takes long.
    Escape,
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

    pub const fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// When something changes by itself.
    pub fn next_event(&self) -> Option<f64> {
        self.notice.as_ref().map(|_| self.notice_until)
    }

    /// `true` if it looks different now.
    pub fn tick(&mut self, now: f64) -> bool {
        self.notice.is_some() && now >= self.notice_until && self.notice.take().is_some()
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
        match key {
            Key::Type => {
                self.secret.push(text);
            }
            Key::Backspace => self.secret.pop(),
            Key::Clear | Key::Escape => self.secret.clear(),
            Key::Enter if now >= self.closed_until && !self.secret.is_empty() => {
                self.tries += 1;
                self.state = State::Checking(self.tries);
                let secret = std::mem::replace(&mut self.secret, Secret::new());
                return Do::Check(self.tries, secret);
            }
            Key::Enter => {}
        }
        Do::Nothing
    }

    pub fn answer(&mut self, number: u32, answer: Answer, now: f64) {
        // One that was given up says nothing any more, not even if it was right.
        if self.state != State::Checking(number) {
            return;
        }
        self.state = State::Typing;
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
