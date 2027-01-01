//! Springs with the parameters of SwiftUI, solved exactly, so that the frame rate does not
//! change how they move.

use std::f64::consts::TAU;

/// How a value moves to its target. The mass is 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    omega: f64,
    damping: f64,
}

impl Spring {
    /// `bounce` is 0 for none, up to 1; negative ones are slower at the end.
    pub const fn new(duration: f64, bounce: f64) -> Self {
        Self {
            omega: TAU / duration,
            damping: if bounce >= 0. {
                1. - bounce
            } else {
                1. / (1. + bounce)
            },
        }
    }

    /// Without bounce.
    pub const fn smooth(response: f64) -> Self {
        Self::new(response, 0.)
    }

    /// On the way from 0 to 1, `t` seconds after it began at rest.
    pub fn at(self, t: f64) -> f64 {
        1. + self.step(-1., 0., t.max(0.)).0
    }

    /// Distance to the target and speed after `t` seconds, from those at the start.
    fn step(self, x: f64, v: f64, t: f64) -> (f64, f64) {
        let (w, z) = (self.omega, self.damping);
        if (z - 1.).abs() < 1e-6 {
            let c = v + w * x;
            let e = (-w * t).exp();
            ((x + c * t) * e, (v - w * c * t) * e)
        } else if z < 1. {
            let wd = w * (1. - z * z).sqrt();
            let b = (v + z * w * x) / wd;
            let e = (-z * w * t).exp();
            let (s, c) = (wd * t).sin_cos();
            (
                e * (x * c + b * s),
                e * ((b * wd - z * w * x) * c - (x * wd + z * w * b) * s),
            )
        } else {
            let r = w * (z * z - 1.).sqrt();
            let (r1, r2) = (-z * w + r, -z * w - r);
            let c2 = (v - r1 * x) / (r2 - r1);
            let c1 = x - c2;
            let (e1, e2) = ((r1 * t).exp(), (r2 * t).exp());
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        }
    }
}

/// The curves of Core Animation, for a part of the time from 0 to 1.
pub fn ease_in(t: f64) -> f64 {
    bezier(t, (0.42, 0.), (1., 1.))
}

pub fn ease_out(t: f64) -> f64 {
    bezier(t, (0., 0.), (0.58, 1.))
}

fn bezier(x: f64, (ax, ay): (f64, f64), (bx, by): (f64, f64)) -> f64 {
    if x <= 0. {
        return 0.;
    }
    if x >= 1. {
        return 1.;
    }
    let at = |a: f64, b: f64, t: f64| {
        let u = 1. - t;
        3. * u * u * t * a + 3. * u * t * t * b + t * t * t
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..30 {
        let t = (low + high) / 2.;
        if at(ax, bx, t) < x {
            low = t;
        } else {
            high = t;
        }
    }
    at(ay, by, low)
}

/// A number that follows its target. A new target keeps the speed.
#[derive(Clone, Debug)]
pub struct Animated {
    value: f64,
    speed: f64,
    target: f64,
    spring: Spring,
    delay: f64,
    /// It has arrived when it is this close.
    close: f64,
}

impl Animated {
    /// For values from 0 to 1.
    pub const fn new(value: f64) -> Self {
        Self::with(value, 5e-4)
    }

    pub const fn pixels(value: f64) -> Self {
        Self::with(value, 0.02)
    }

    const fn with(value: f64, close: f64) -> Self {
        Self {
            value,
            speed: 0.,
            target: value,
            spring: Spring::smooth(0.25),
            delay: 0.,
            close,
        }
    }

    pub const fn get(&self) -> f64 {
        self.value
    }

    pub const fn target(&self) -> f64 {
        self.target
    }

    pub fn to(&mut self, target: f64, spring: Spring) {
        self.later(target, spring, 0.);
    }

    /// Does nothing if it is on the way there already, so it may be called for each frame.
    pub fn later(&mut self, target: f64, spring: Spring, delay: f64) {
        if self.target != target {
            self.target = target;
            self.spring = spring;
            self.delay = delay;
        }
    }

    /// Jump there.
    pub const fn set(&mut self, value: f64) {
        self.value = value;
        self.target = value;
        self.speed = 0.;
        self.delay = 0.;
    }

    /// `true` while it moves.
    pub fn advance(&mut self, mut dt: f64) -> bool {
        if !self.moving() {
            return false;
        }
        if self.delay > 0. {
            let wait = self.delay.min(dt);
            self.delay -= wait;
            dt -= wait;
        }
        let (x, v) = self
            .spring
            .step(self.value - self.target, self.speed, dt.max(0.));
        self.value = self.target + x;
        self.speed = v;
        if self.delay <= 0. && x.abs() < self.close && v.abs() < self.close * 10. {
            self.set(self.target);
        }
        self.moving()
    }

    pub fn moving(&self) -> bool {
        self.value != self.target || self.speed != 0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same equation in tiny steps.
    fn simulate(s: Spring, mut x: f64, mut v: f64, t: f64) -> (f64, f64) {
        let n = 200_000;
        let h = t / f64::from(n);
        for _ in 0..n {
            v += h * (-s.omega * s.omega * x - 2. * s.damping * s.omega * v);
            x += h * v;
        }
        (x, v)
    }

    #[test]
    fn agrees_with_a_simulation() {
        for bounce in [0.344, 0., -0.195] {
            let s = Spring::new(0.5, bounce);
            for t in [0.05, 0.2, 0.6] {
                let (x, v) = s.step(1., -3., t);
                let (sx, sv) = simulate(s, 1., -3., t);
                assert!((x - sx).abs() < 1e-3, "{bounce} {t}: {x} {sx}");
                assert!((v - sv).abs() < 1e-2, "{bounce} {t}: {v} {sv}");
            }
        }
    }

    #[test]
    fn curves() {
        // From CSS, where these are `ease-in` and `ease-out`.
        assert!((ease_in(0.5) - 0.3154).abs() < 1e-3);
        assert!((ease_out(0.5) - 0.6846).abs() < 1e-3);
        assert_eq!((ease_in(-1.), ease_out(7.)), (0., 1.));
    }

    #[test]
    fn frame_rate_changes_nothing() {
        let s = Spring::new(0.594, 0.344);
        let run = |hz: u32| {
            let mut a = Animated::new(0.);
            a.to(100., s);
            for _ in 0..hz / 4 {
                a.advance(1. / f64::from(hz));
            }
            a.get()
        };
        assert!((run(60) - run(240)).abs() < 1e-6);
    }

    #[test]
    fn a_new_target_keeps_the_speed() {
        let mut a = Animated::new(0.);
        a.to(100., Spring::new(0.5, 0.3));
        a.advance(0.1);
        let (value, speed) = (a.value, a.speed);
        a.to(0., Spring::smooth(0.3));
        assert_eq!((a.value, a.speed), (value, speed));
        a.advance(0.001);
        assert!(a.value > value, "it still moves on for a moment");
    }

    #[test]
    fn only_a_bounce_goes_past_the_target() {
        let peak = |bounce| {
            let mut a = Animated::new(0.);
            a.to(1., Spring::new(0.5, bounce));
            let mut peak: f64 = 0.;
            while a.advance(0.004) {
                peak = peak.max(a.get());
            }
            peak
        };
        assert!(peak(0.344) > 1.02);
        assert!(peak(0.) <= 1.);
        assert!(peak(-0.195) <= 1.);
    }

    #[test]
    fn settles_and_waits_for_the_delay() {
        let mut a = Animated::new(0.);
        a.later(1., Spring::smooth(0.2), 0.1);
        assert!(a.advance(0.05));
        assert_eq!(a.get(), 0.);
        for _ in 0..1000 {
            a.advance(0.01);
        }
        assert!(!a.moving());
        assert_eq!(a.get(), 1.);
    }
}
