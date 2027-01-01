//! Sleep, restart and shut down from the lock screen. What ends the session, and with it work that
//! is not saved, has to be chosen twice. Times are seconds.

use super::prompt::Key;
use zbus::Connection;

const LOGIN: &str = "org.freedesktop.login1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Sleep,
    Restart,
    ShutDown,
}

impl Choice {
    /// In the order of their buttons.
    pub const ALL: [Self; 3] = [Self::Sleep, Self::Restart, Self::ShutDown];

    const fn method(self) -> &'static str {
        match self {
            Self::Sleep => "Suspend",
            Self::Restart => "Reboot",
            Self::ShutDown => "PowerOff",
        }
    }

    /// Without the rights of an administrator, and not against a program that wants to finish
    /// something first: then it is an error.
    pub fn carry_out(self) -> zbus::Result<()> {
        zbus::block_on(async { self.ask(&Connection::system().await?).await })
    }

    async fn ask(self, bus: &Connection) -> zbus::Result<()> {
        bus.call_method(
            Some(LOGIN),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            self.method(),
            &false,
        )
        .await
        .map(drop)
    }
}

/// How long the second time may take, and what is too fast to be meant as one.
const AGAIN: f64 = 5.;
const DOUBLE: f64 = 0.4;

#[derive(Debug, PartialEq, Eq)]
pub enum Took {
    /// It is for the password.
    Nothing,
    Key,
    Chosen(Choice),
}

#[derive(Default)]
pub struct Buttons {
    /// Under the pointer.
    pub hovered: Option<Choice>,
    /// With the Tab key.
    pub selected: Option<Choice>,
    /// Chosen once, and when.
    armed: Option<(Choice, f64)>,
}

impl Buttons {
    pub fn armed(&self) -> Option<Choice> {
        self.armed.map(|(c, _)| c)
    }

    /// The one whose name is shown.
    pub fn named(&self) -> Option<Choice> {
        self.armed().or(self.hovered).or(self.selected)
    }

    pub fn next_event(&self) -> Option<f64> {
        self.armed.map(|(_, t)| t + AGAIN)
    }

    pub fn tick(&mut self, now: f64) {
        self.armed.take_if(|(_, t)| now >= *t + AGAIN);
    }

    /// Returns it if it is to be done.
    pub fn press(&mut self, choice: Choice, now: f64) -> Option<Choice> {
        match self.armed {
            Some((c, t)) if c == choice => {
                if now < t + DOUBLE {
                    return None;
                }
                self.armed = None;
                Some(choice)
            }
            _ if choice == Choice::Sleep => {
                self.armed = None;
                Some(choice)
            }
            _ => {
                self.armed = Some((choice, now));
                None
            }
        }
    }

    pub fn disarm(&mut self) {
        self.armed = None;
    }

    /// `held`: the key repeats.
    pub fn key(&mut self, key: Key, held: bool, now: f64) -> Took {
        let at = self
            .selected
            .and_then(|s| Choice::ALL.iter().position(|c| *c == s));
        match (key, at) {
            (Key::Next | Key::Previous, _) => {
                let to = match (key, at) {
                    (Key::Next, None) => Some(0),
                    (Key::Next, Some(i)) => i.checked_add(1),
                    (_, None) => Some(Choice::ALL.len() - 1),
                    (_, Some(i)) => i.checked_sub(1),
                };
                self.selected = to.and_then(|i| Choice::ALL.get(i).copied());
                self.disarm();
                Took::Key
            }
            (Key::Enter, Some(i)) => {
                if held {
                    return Took::Key;
                }
                self.press(Choice::ALL[i], now)
                    .map_or(Took::Key, Took::Chosen)
            }
            (Key::Escape, _) if self.armed.is_some() || self.selected.is_some() => {
                self.disarm();
                self.selected = None;
                Took::Key
            }
            _ => {
                self.disarm();
                self.selected = None;
                Took::Nothing
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_ends_the_session_is_chosen_twice() {
        let mut b = Buttons::default();
        assert_eq!(b.press(Choice::Sleep, 0.), Some(Choice::Sleep));
        assert_eq!(b.press(Choice::ShutDown, 1.), None);
        assert_eq!(b.press(Choice::ShutDown, 1.2), None, "a double click");
        assert_eq!(b.press(Choice::Restart, 2.), None, "another one");
        assert_eq!(b.press(Choice::ShutDown, 3.), None);
        assert_eq!(b.press(Choice::ShutDown, 4.), Some(Choice::ShutDown));
        assert_eq!(b.armed(), None);

        b.press(Choice::Restart, 10.);
        assert_eq!(b.next_event(), Some(15.));
        b.tick(15.);
        assert_eq!(b.press(Choice::Restart, 15.), None, "too late");
    }

    #[test]
    fn keys_reach_all_and_come_back() {
        let mut b = Buttons::default();
        assert_eq!(b.key(Key::Enter, false, 0.), Took::Nothing);
        for c in Choice::ALL {
            assert_eq!(b.key(Key::Next, false, 0.), Took::Key);
            assert_eq!(b.selected, Some(c));
        }
        assert_eq!(b.key(Key::Enter, false, 1.), Took::Key);
        assert_eq!(b.key(Key::Enter, true, 2.), Took::Key, "still held");
        assert_eq!(b.key(Key::Enter, false, 3.), Took::Chosen(Choice::ShutDown));
        b.key(Key::Next, false, 3.);
        assert_eq!(b.selected, None, "the password");
        b.key(Key::Previous, false, 3.);
        assert_eq!(b.selected, Some(Choice::ShutDown));
        b.key(Key::Enter, false, 4.);
        assert_eq!(b.key(Key::Type, false, 5.), Took::Nothing);
        assert!(b.armed().is_none() && b.selected.is_none());
        b.key(Key::Next, false, 6.);
        assert_eq!(b.key(Key::Escape, false, 6.), Took::Key);
        assert_eq!(b.key(Key::Escape, false, 6.), Took::Nothing);
    }
}
