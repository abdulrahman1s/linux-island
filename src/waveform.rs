//! Bars that look as if they heard the music. Every 0.2 s all of them get new heights, which
//! depend on nothing but the time and the song, so all displays show the same.

/// How it looks in a place, in logical pixels.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub bars: usize,
    pub thick: f64,
    pub gap: f64,
    pub tall: f64,
    /// Side of the picture that the bars are cut from.
    pub fill: f64,
}

/// Beside the notch, and in the expanded player.
pub const COMPACT: Shape = Shape {
    bars: 5,
    thick: 2.,
    gap: 1.5,
    tall: 12.,
    fill: 16.,
};
pub const EXPANDED: Shape = Shape {
    bars: 6,
    thick: 2.,
    gap: 2.,
    tall: 15.,
    fill: 22.,
};
/// What `spectrum` tells.
pub use crate::spectrum::BANDS;
/// A bar takes so long to a height that is heard.
const HEARD: f64 = 0.08;
const MOST: usize = 6;
const SHORT: f64 = 2.;
const TICK: f64 = 0.2;
const PAUSE: f64 = 0.3;

#[derive(Clone, Debug)]
pub struct Waveform {
    playing: bool,
    /// When it last started or stopped, and the heights at that moment.
    since: f64,
    from: [[f64; MOST]; 2],
    seed: u64,
    live: Option<Live>,
}

/// Heights that follow the music, from 0 to 1.
#[derive(Clone, Debug)]
struct Live {
    from: [f64; BANDS],
    to: [f64; BANDS],
    since: f64,
}

impl Live {
    fn at(&self, now: f64) -> [f64; BANDS] {
        let p = crate::spring::ease_out(((now - self.since) / HEARD).clamp(0., 1.));
        std::array::from_fn(|i| self.from[i] + (self.to[i] - self.from[i]) * p)
    }
}

impl Waveform {
    pub const fn new(seed: u64) -> Self {
        Self {
            playing: false,
            since: f64::NEG_INFINITY,
            from: [[SHORT; MOST]; 2],
            seed,
            live: None,
        }
    }

    pub fn play(&mut self, playing: bool, now: f64, song: u64) {
        if playing != self.playing {
            self.from = [COMPACT, EXPANDED].map(|s| self.heights(now, song, s));
            self.since = now;
            self.playing = playing;
        }
    }

    /// Shows this from now on.
    pub fn hear(&mut self, to: [f64; BANDS], now: f64) {
        let from = self.live.as_ref().map_or([0.; BANDS], |l| l.at(now));
        self.live = Some(Live {
            from,
            to,
            since: now,
        });
    }

    /// Back to the pattern.
    pub fn deaf(&mut self) {
        self.live = None;
    }

    /// `true` while the bars go down after a stop.
    pub fn settling(&self, now: f64) -> bool {
        !self.playing && now < self.since + PAUSE
    }

    /// Those of the first `shape.bars` count.
    pub fn heights(&self, now: f64, song: u64, shape: Shape) -> [f64; MOST] {
        let from = self.from[usize::from(shape.bars != COMPACT.bars)];
        if !self.playing {
            let p = crate::spring::ease_out((now - self.since) / PAUSE);
            return from.map(|h| h + (SHORT - h) * p);
        }
        if let Some(live) = &self.live {
            let l = live.at(now);
            let first = if shape.bars == COMPACT.bars {
                0
            } else {
                COMPACT.bars
            };
            return std::array::from_fn(|i| {
                (l[(first + i).min(BANDS - 1)] * shape.tall).clamp(SHORT, shape.tall)
            });
        }
        let tick = (now / TICK).floor();
        let begin = tick * TICK;
        std::array::from_fn(|bar| {
            let target = self.level(tick as u64, bar as u64, song, shape);
            let (from, t) = if begin <= self.since {
                (from[bar], now - self.since)
            } else {
                let before = (tick as u64).wrapping_sub(1);
                (self.level(before, bar as u64, song, shape), now - begin)
            };
            target + (from - target) * left(t)
        })
    }

    /// Whole pixels from `SHORT` to the tallest.
    fn level(&self, tick: u64, bar: u64, song: u64, shape: Shape) -> f64 {
        const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;
        const A: u64 = 0xBF58_476D_1CE4_E5B9;
        const B: u64 = 0x94D0_49BB_1331_11EB;
        // splitmix64
        let mut z =
            tick.wrapping_mul(A) ^ bar.wrapping_mul(B) ^ self.seed ^ song.wrapping_mul(GOLDEN);
        z = z.wrapping_add(GOLDEN);
        z = (z ^ (z >> 30)).wrapping_mul(A);
        z = (z ^ (z >> 27)).wrapping_mul(B);
        z ^= z >> 31;
        (z % (shape.tall as u64 - 1)) as f64 + SHORT
    }
}

/// The part of the way that is left after `t`: a spring of stiffness 100 and damping 10. After a
/// tick 15 % are left, and the bars jump. That belongs to the look.
fn left(t: f64) -> f64 {
    let w = 75f64.sqrt();
    let (s, c) = (w * t).sin_cos();
    (-5. * t).exp() * (c + 5. / w * s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_in_its_limits_and_rests_after_a_stop() {
        let mut w = Waveform::new(7);
        w.play(true, 1., 3);
        let mut seen = [f64::MAX, f64::MIN];
        for i in 0..2000 {
            for h in w.heights(1. + f64::from(i) / 60., 3, COMPACT) {
                seen = [seen[0].min(h), seen[1].max(h)];
            }
        }
        // The spring is cut before it goes past its target.
        assert!(seen[0] >= SHORT && seen[1] <= COMPACT.tall, "{seen:?}");
        assert!(seen[1] - seen[0] > 8.);
        w.play(false, 40., 3);
        assert!(w.settling(40.2));
        assert_eq!(w.heights(40.3, 3, COMPACT), [SHORT; MOST]);
        assert!(!w.settling(40.3));
    }

    #[test]
    fn starts_and_stops_without_a_jump() {
        let mut w = Waveform::new(7);
        w.play(true, 1.03, 0);
        for shape in [COMPACT, EXPANDED] {
            assert_eq!(w.heights(1.03, 0, shape), [SHORT; MOST]);
        }
        let before = w.heights(5.1, 0, EXPANDED);
        w.play(false, 5.1, 0);
        assert_eq!(w.heights(5.1, 0, EXPANDED), before);
    }
}
