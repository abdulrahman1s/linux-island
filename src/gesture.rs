//! Swipes with two fingers. They get harder to move towards their end, like a rubber band.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// The part of the way at which a swipe counts, and at which it no longer does.
const READY: f64 = 0.9;
const RESET: f64 = 0.8;

/// One movement of the fingers. The axis with more of it counts, which may change on the way.
#[derive(Debug, Default)]
pub struct Swipe {
    total: (f64, f64),
    way: (f64, f64),
    ready: bool,
    done: bool,
}

/// How far it can go, and how much of each step counts.
const fn limits(direction: Direction, expanded: bool) -> (f64, f64) {
    match (direction, expanded) {
        (Direction::Up, true) => (40., 0.75),
        (Direction::Down, true) => (30., 0.75),
        (Direction::Up | Direction::Down, false) => (12., 0.75),
        (_, true) => (16., 0.9),
        (_, false) => (30., 0.9),
    }
}

impl Swipe {
    /// Returns an upward or downward direction at the moment it has gone far enough.
    pub fn moved(&mut self, dx: f64, dy: f64, expanded: bool) -> Option<Direction> {
        self.total.0 += dx;
        self.total.1 += dy;
        let (x, y) = self.total;
        let sideways = match x.abs().partial_cmp(&y.abs())? {
            std::cmp::Ordering::Equal => return None,
            o => o.is_gt(),
        };
        let (direction, step, way) = if sideways {
            let d = if x > 0. {
                Direction::Right
            } else {
                Direction::Left
            };
            (d, dx, &mut self.way.0)
        } else {
            let d = if y > 0. {
                Direction::Down
            } else {
                Direction::Up
            };
            (d, dy, &mut self.way.1)
        };
        let sign = match direction {
            Direction::Right | Direction::Down => 1.,
            _ => -1.,
        };
        let (most, part) = limits(direction, expanded);
        // Going back is not held.
        let hold = if step * sign > 0. {
            1. - (way.abs() / most).min(1.)
        } else {
            1.
        };
        *way = sign * ((*way + part * step * hold) * sign).clamp(0., most);
        let p = way.abs() / most;
        if sideways {
            self.ready = p >= READY || self.ready && p >= RESET;
        } else if p > READY && !self.done {
            self.done = true;
            return Some(direction);
        }
        None
    }

    /// Where it is now, in pixels to the right and down. Nothing once it has acted.
    pub const fn way(&self) -> (f64, f64) {
        if self.done { (0., 0.) } else { self.way }
    }

    /// The fingers were lifted. Returns a sideways direction if it was far enough.
    pub fn end(&mut self) -> Option<Direction> {
        let s = std::mem::take(self);
        (s.ready && !s.done).then_some(if s.way.0 > 0. {
            Direction::Right
        } else {
            Direction::Left
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(s: &mut Swipe, dx: f64, dy: f64, n: u32, expanded: bool) -> Vec<Direction> {
        (0..n).filter_map(|_| s.moved(dx, dy, expanded)).collect()
    }

    #[test]
    fn down_acts_once_and_at_once() {
        let mut s = Swipe::default();
        assert!(s.moved(0.2, 3., false).is_none());
        assert!(s.way().1 > 2.);
        assert_eq!(steps(&mut s, 2., 3., 40, false), [Direction::Down]);
        assert_eq!(s.end(), None);
    }

    #[test]
    fn sideways_acts_when_the_fingers_leave() {
        let mut s = Swipe::default();
        assert!(steps(&mut s, -4., 1., 40, false).is_empty());
        assert!(s.way().0 <= -27. && s.way().0 >= -30.);
        assert_eq!(s.end(), Some(Direction::Left));
        // And not if they came back.
        steps(&mut s, 4., 0., 40, false);
        steps(&mut s, -3., 0., 4, false);
        assert_eq!(s.end(), None);
    }

    #[test]
    fn it_can_turn_back() {
        let mut s = Swipe::default();
        s.moved(0., 20., true);
        s.moved(0., -18., true);
        assert!(s.way().1 > 0. && s.way().1 < 3.);
        s.moved(0., -10., true);
        assert!(s.way().1 < 0.);
    }

    #[test]
    fn the_larger_way_counts() {
        let mut s = Swipe::default();
        s.moved(0., 3., false);
        let down = s.way().1;
        s.moved(10., 0., false);
        assert!(s.way().0 > 8.);
        assert_eq!(s.way().1, down, "the other stays where it was");
    }
}
