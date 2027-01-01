//! How one artwork becomes the next: the old one is squeezed to a line, and the new one
//! springs out of it. They never cross.

use crate::spring::{Spring, ease_in, ease_out};

const OUT: f64 = 0.15;
const IN: Spring = Spring::new(0.275, 0.375);
/// Of the blur and light on the new one.
const LIGHT: f64 = 0.55;
const LIGHT_DELAY: f64 = 0.05;
const THIN: f64 = 0.0825;

/// How to draw the artwork now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// The one before is shown.
    pub old: bool,
    pub width: f64,
    pub blur: f64,
    /// White over it.
    pub light: f64,
}

#[derive(Clone, Debug)]
pub struct Squeeze<T> {
    old: T,
    new: T,
    /// Comes after the one that is on its way. Only the last one counts.
    next: Option<T>,
    start: f64,
}

impl<T: Clone + PartialEq> Squeeze<T> {
    pub const fn new(first: T) -> Self
    where
        T: Copy,
    {
        Self {
            old: first,
            new: first,
            next: None,
            start: f64::NEG_INFINITY,
        }
    }

    pub fn to(&mut self, new: T, now: f64) {
        if self.moving(now) {
            self.next = (new != self.new).then_some(new);
        } else if new != self.new {
            self.old = std::mem::replace(&mut self.new, new);
            self.start = now;
        }
    }

    /// Without an animation.
    pub fn set(&mut self, new: T) {
        self.new = new;
        self.next = None;
        self.start = f64::NEG_INFINITY;
    }

    pub fn moving(&self, now: f64) -> bool {
        now < self.start + OUT + LIGHT_DELAY + LIGHT
    }

    /// `true` while it moves.
    pub fn advance(&mut self, now: f64) -> bool {
        if !self.moving(now)
            && let Some(next) = self.next.take()
        {
            self.to(next, now);
        }
        self.moving(now)
    }

    pub fn shown(&self, now: f64) -> (&T, Look) {
        let look = self.look(now);
        (if look.old { &self.old } else { &self.new }, look)
    }

    fn look(&self, now: f64) -> Look {
        let t = now - self.start;
        let width = |p: f64| THIN + (1. - THIN) * p;
        if t < OUT {
            let p = ease_in(t / OUT);
            return Look {
                old: true,
                width: width(1. - p),
                blur: 2.5 * p,
                light: 0.,
            };
        }
        let p = if self.moving(now) { IN.at(t - OUT) } else { 1. };
        let e = ease_out((t - OUT - LIGHT_DELAY) / LIGHT);
        Look {
            old: false,
            width: width(p),
            blur: 4.5 * (1. - e),
            light: 0.225 * (1. - e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_goes_before_the_other_comes() {
        let mut s = Squeeze::new(1);
        s.to(2, 10.);
        assert_eq!(s.shown(10.).1.width, 1.);
        let (id, look) = s.shown(10.149);
        assert_eq!(*id, 1);
        assert!(look.width < 0.11, "{look:?}");
        let (id, look) = s.shown(10.151);
        assert_eq!(*id, 2);
        assert!(look.width < 0.11 && look.blur > 4., "{look:?}");
        let end = s.shown(11.);
        assert_eq!((*end.0, end.1.width, end.1.blur), (2, 1., 0.));
    }

    #[test]
    fn only_the_last_of_many_follows() {
        let mut s = Squeeze::new(1);
        s.to(2, 0.);
        s.to(3, 0.1);
        s.to(4, 0.2);
        assert!(s.advance(0.5));
        assert_eq!(*s.shown(0.5).0, 2);
        assert!(s.advance(0.8));
        assert_eq!(*s.shown(1.5).0, 4);
        assert!(!s.advance(2.));
    }
}
