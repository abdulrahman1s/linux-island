//! Wakes up at a time of the day. It counts the time that the computer sleeps, and looks again when
//! someone sets the clock.

use anyhow::Result;
use jiff::Timestamp;
use rustix::{
    fs::Timespec,
    time::{
        Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, timerfd_create,
        timerfd_settime,
    },
};
use std::{os::fd::OwnedFd, rc::Rc};

pub struct Alarm(Rc<OwnedFd>);

impl Alarm {
    pub fn new() -> Result<Self> {
        let flags = TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC;
        Ok(Self(Rc::new(timerfd_create(
            TimerfdClockId::Realtime,
            flags,
        )?)))
    }

    /// Readable when it is time. Call [`heard`] then.
    pub fn bell(&self) -> Rc<OwnedFd> {
        self.0.clone()
    }

    pub fn set(&self, at: Option<Timestamp>) {
        // Zero would be never.
        let time = |t: Timestamp| (t.as_second().max(1), t.subsec_nanosecond().max(0));
        let (seconds, nanoseconds) = at.map_or((0, 0), time);
        let time = Itimerspec {
            it_interval: Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: Timespec {
                tv_sec: seconds,
                tv_nsec: i64::from(nanoseconds),
            },
        };
        let flags = TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET;
        if let Err(e) = timerfd_settime(&*self.0, flags, &time) {
            eprintln!("no alarm: {e}");
        }
    }
}

/// An error is also an answer: the clock was set.
pub fn heard(bell: &OwnedFd) {
    let _ = rustix::io::read(bell, &mut [0_u8; 8]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::event::{PollFd, PollFlags, poll};

    #[test]
    fn rings_at_its_time() {
        let alarm = Alarm::new().unwrap();
        let bell = alarm.bell();
        let rings = |ms: i64| {
            let wait = Timespec {
                tv_sec: 0,
                tv_nsec: ms * 1_000_000,
            };
            poll(&mut [PollFd::new(&*bell, PollFlags::IN)], Some(&wait)).unwrap() == 1
        };
        alarm.set(None);
        assert!(!rings(10));
        alarm.set(Some(
            Timestamp::now() + jiff::SignedDuration::from_millis(60),
        ));
        assert!(!rings(1));
        assert!(rings(500));
        heard(&bell);
        assert!(!rings(1));
        alarm.set(Some(Timestamp::UNIX_EPOCH));
        assert!(rings(100), "a time that has passed");
    }
}
