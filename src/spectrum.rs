//! How loud five ranges of the sound are right now, for the live waveform.
//!
//! Listens to what goes to the default output, and only while asked to. Otherwise there is no
//! connection, and the thread sleeps.

use std::{
    f32::consts::PI,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::{self, Thread},
    time::Duration,
};

use anyhow::Result;
use pulseaudio::protocol::{
    ChannelMap, Command as Call, Props, RecordStreamParams, SampleFormat, SampleSpec,
    stream::{BufferAttr, StreamFlags},
};

use crate::audio::{LONGEST_RETRY, Link, Message, RETRY, Writer, lock, socket};

/// Five for the small waveform, and then six for the large one.
pub const BANDS: usize = FIVE.len() - 1 + SIX.len() - 1;
pub type Levels = [f64; BANDS];
const SILENCE: Levels = [0.; BANDS];
const SILENT_AFTER: Duration = Duration::from_millis(200);

const FIVE: [f32; 6] = [20., 170., 527., 1500., 4500., 10_000.];
const SIX: [f32; 7] = [20., 81., 170., 527., 1500., 4500., 10_000.];
/// Enough for the highest band.
const RATE: u32 = 24_000;
/// 85 ms, of which the middle counts most.
const WINDOW: usize = 2048;
/// 20 times a second. A bar takes 0.08 s to its new height.
const STEP: usize = 1200;
const SAMPLE: usize = size_of::<f32>();
/// Left and right.
const FRAME: usize = 2 * SAMPLE;

#[derive(Default)]
struct Shared {
    wanted: bool,
    stop: bool,
    writer: Option<Writer>,
}

/// Ends the thread when dropped.
pub struct Handle {
    shared: Arc<Mutex<Shared>>,
    thread: Thread,
}

impl Handle {
    /// Starts or stops listening. Asking again for the same does not wake the thread.
    pub fn listen(&self, wanted: bool) {
        if lock(&self.shared).wanted != wanted {
            self.change(|s| s.wanted = wanted);
        }
    }

    fn change(&self, change: impl FnOnce(&mut Shared)) {
        let mut shared = lock(&self.shared);
        change(&mut shared);
        if !shared.active()
            && let Some(w) = shared.writer.take()
        {
            w.close();
        }
        self.thread.unpark();
    }
}

impl Shared {
    const fn active(&self) -> bool {
        self.wanted && !self.stop
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.change(|s| s.stop = true);
    }
}

/// Calls `changed` in a thread up to 20 times a second while listening, with levels from 0 to 1,
/// until it returns `false`. Silence is reported once. After `listen(false)` one more can come.
pub fn start(changed: impl Fn(Levels) -> bool + Send + 'static) -> Result<Handle> {
    start_at(socket()?, changed)
}

fn start_at(socket: PathBuf, changed: impl Fn(Levels) -> bool + Send + 'static) -> Result<Handle> {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let inside = shared.clone();
    let thread = thread::Builder::new()
        .name("spectrum".into())
        .spawn(move || run(&socket, &inside, &changed))?
        .thread()
        .clone();
    Ok(Handle { shared, thread })
}

fn run(socket: &Path, shared: &Mutex<Shared>, changed: &dyn Fn(Levels) -> bool) {
    let mut wait = RETRY;
    loop {
        let (active, stop) = {
            let s = lock(shared);
            (s.active(), s.stop)
        };
        if stop {
            return;
        }
        if !active {
            wait = RETRY;
            thread::park();
            continue;
        }
        let mut heard = false;
        // Ends with an error when the server goes away or nobody listens any more.
        if listen(socket, shared, changed, &mut heard).is_ok() {
            return;
        }
        let mut s = lock(shared);
        s.writer = None;
        if s.active() {
            drop(s);
            if heard {
                wait = RETRY;
            }
            thread::park_timeout(wait);
            wait = (wait * 2).min(LONGEST_RETRY);
        }
    }
}

/// Returns when `changed` wants no more.
fn listen(
    socket: &Path,
    shared: &Mutex<Shared>,
    changed: &dyn Fn(Levels) -> bool,
    heard: &mut bool,
) -> Result<()> {
    let mut link = Link::connect(socket)?;
    {
        let mut s = lock(shared);
        anyhow::ensure!(s.active(), "no longer wanted");
        s.writer = Some(link.writer.clone());
    }
    let mut props = Props::new();
    props.set_bytes(c"media.name", b"Waveform\0");
    // The output may still go to sleep.
    props.set_bytes(c"node.passive", b"true\0");
    link.send(&Call::CreateRecordStream(RecordStreamParams {
        sample_spec: SampleSpec {
            format: SampleFormat::Float32Le,
            // Not one: the server would take the mean of all, and the speakers of some Macs have
            // eight, of which music uses two. That was too quiet to be seen.
            channels: 2,
            sample_rate: RATE,
        },
        channel_map: ChannelMap::stereo(),
        // Follows the default output.
        source_name: Some(c"@DEFAULT_MONITOR@".into()),
        buffer_attr: BufferAttr {
            fragment_size: (STEP * FRAME) as u32,
            ..BufferAttr::default()
        },
        flags: StreamFlags {
            adjust_latency: true,
            ..StreamFlags::default()
        },
        props,
        ..RecordStreamParams::default()
    }))?;
    link.reply()?;

    let mut analyzer = Analyzer::new();
    let mut samples: Vec<f32> = Vec::new();
    let mut last = SILENCE;
    loop {
        // An output that nobody uses sends nothing at all.
        if last != SILENCE && !link.wait(SILENT_AFTER)? {
            last = SILENCE;
            samples.clear();
            if !changed(SILENCE) {
                return Ok(());
            }
        }
        match link.read()? {
            Message::Data => {}
            Message::Killed => anyhow::bail!("the stream has ended"),
            _ => continue,
        }
        *heard = true;
        let (new, _) = link.data().as_chunks::<FRAME>();
        samples.extend(new.iter().map(|frame| {
            let (sides, _) = frame.as_chunks::<SAMPLE>();
            sides.iter().map(|b| f32::from_le_bytes(*b)).sum::<f32>() / 2.
        }));
        if samples.len() < WINDOW {
            continue;
        }
        let levels = analyzer.levels(&samples[samples.len() - WINDOW..]);
        samples.drain(..samples.len() - (WINDOW - STEP));
        if levels != last {
            last = levels;
            if !changed(levels) {
                return Ok(());
            }
        }
    }
}

struct Analyzer {
    window: Vec<f32>,
    /// Turns a sum over bins into the mean square of the samples.
    scale: f32,
    /// Cosine and sine of each step around the circle.
    turns: Vec<(f32, f32)>,
    re: Vec<f32>,
    im: Vec<f32>,
    /// Of each band lately, in dB.
    loudest: [f32; BANDS],
}

impl Analyzer {
    fn new() -> Self {
        let angle = |i: usize| 2. * PI * i as f32 / WINDOW as f32;
        let window: Vec<_> = (0..WINDOW).map(|i| 0.5 - 0.5 * angle(i).cos()).collect();
        let power: f32 = window.iter().map(|w| w * w).sum();
        Self {
            scale: 2. / (WINDOW as f32 * power),
            window,
            turns: (0..WINDOW / 2)
                .map(|i| (angle(i).cos(), -angle(i).sin()))
                .collect(),
            re: vec![0.; WINDOW],
            im: vec![0.; WINDOW],
            loudest: [f32::NEG_INFINITY; BANDS],
        }
    }

    fn levels(&mut self, samples: &[f32]) -> Levels {
        for (i, (s, w)) in samples.iter().zip(&self.window).enumerate() {
            let to = i.reverse_bits() >> (usize::BITS - WINDOW.ilog2());
            self.re[to] = if s.is_finite() { s * w } else { 0. };
        }
        self.im.fill(0.);
        self.transform();
        std::array::from_fn(|n| {
            let five = FIVE.len() - 1;
            let (edges, band) = if n < five {
                (&FIVE[..], n)
            } else {
                (&SIX[..], n - five)
            };
            let bin = |edge: f32| (edge * WINDOW as f32 / RATE as f32).round() as usize;
            let bins = bin(edges[band]).max(1)..bin(edges[band + 1]);
            let sum: f32 = bins
                .map(|i| self.re[i] * self.re[i] + self.im[i] * self.im[i])
                .sum();
            // The lowest one of the five is two of the six.
            let band = band + usize::from(n < five && band > 0);
            height(10. * (sum * self.scale).log10(), &mut self.loudest[n], band)
        })
    }

    /// The fast Fourier transform, from inputs in the order of reversed bits.
    fn transform(&mut self) {
        let mut half = 1;
        while half < WINDOW {
            for start in (0..WINDOW).step_by(half * 2) {
                for i in 0..half {
                    let (c, s) = self.turns[i * (WINDOW / 2 / half)];
                    let (a, b) = (start + i, start + i + half);
                    let re = self.re[b] * c - self.im[b] * s;
                    let im = self.re[b] * s + self.im[b] * c;
                    (self.re[b], self.im[b]) = (self.re[a] - re, self.im[a] - im);
                    self.re[a] += re;
                    self.im[a] += im;
                }
            }
            half *= 2;
        }
    }
}

/// How tall a bar is that is so loud, in dB. It is as tall as it can be at what was the loudest
/// lately, so quiet music moves as much as loud music, and high tones as much as low ones.
fn height(loud: f32, loudest: &mut f32, band: usize) -> f64 {
    /// Of the six: what is always quieter than this is a low bar.
    const QUIET: [f32; 6] = [-42., -42., -42., -48., -55., -60.];
    /// From the lowest bar to the tallest. Low tones change less.
    const SPAN: [f32; 6] = [9., 9., 10., 12., 15., 15.];
    /// 3 dB in a second.
    const FORGETS: f32 = 3. * STEP as f32 / RATE as f32;
    *loudest = (*loudest - FORGETS).max(loud).max(QUIET[band]);
    f64::from((1. - (*loudest - loud) / SPAN[band]).clamp(0., 1.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::tests::{Private, cpu, wait_for, wakes};
    use std::sync::mpsc::channel;
    use std::time::Instant;

    fn tone(hertz: f32, amplitude: f32, rate: u32, count: usize) -> Vec<f32> {
        (0..count)
            .map(|i| amplitude * (2. * PI * hertz * i as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn finds_the_band_of_a_tone() {
        let mut a = Analyzer::new();
        assert_eq!(a.levels(&[0.; WINDOW]), [0.; BANDS]);
        for (band, hertz) in [95., 330., 1000., 3000., 7000.].into_iter().enumerate() {
            let levels = a.levels(&tone(hertz, 0.5, RATE, WINDOW));
            assert!(levels[band] > 0.99, "{band}: {levels:?}");
            for (other, l) in levels[..5].iter().enumerate() {
                assert!(other == band || *l < 0.1, "{band}: {levels:?}");
            }
        }
        // The lowest one of the five is two of the six.
        for (band, hertz) in [50., 125., 330., 1000., 3000., 7000.]
            .into_iter()
            .enumerate()
        {
            let levels = a.levels(&tone(hertz, 0.5, RATE, WINDOW));
            let six = &levels[5..];
            assert!(six.iter().all(|l| *l <= six[band]), "{band}: {levels:?}");
        }
    }

    #[test]
    fn quiet_music_moves_as_much_as_loud_music() {
        for band in 0..6 {
            let mut loudest = f32::NEG_INFINITY;
            assert_eq!(height(f32::NEG_INFINITY, &mut loudest, band), 0.);
            assert!(height(-90., &mut loudest, band) < 0.01);
            for loud in [-6., -36.] {
                // It gets used to what is quieter now.
                for _ in 0..220 {
                    height(loud, &mut loudest, band);
                }
                assert!(height(loud, &mut loudest, band) > 0.95, "{band} {loud}");
                let less = height(loud - 6., &mut loudest, band);
                assert!((0.2..0.7).contains(&less), "{band} {loud}: {less}");
                assert_eq!(height(loud - 30., &mut loudest, band), 0.);
            }
        }
    }

    #[test]
    fn listens_only_while_asked_to() {
        let Some(mut server) = Private::start("spectrum") else {
            return;
        };
        server.add("one", "device.description=One");
        // As the speakers of a MacBook Pro.
        let eight = "device.description=Two";
        server.add("two channels=8", eight);
        server.call(&Call::SetDefaultSink(c"one".into()));
        let file = server.folder().join("tone.wav");
        // Anything louder would be as tall as it can be, also if it got quieter on the way.
        wave(&file, &tone(330., 0.01, 48_000, 48_000 * 20));
        let mut player = server.play(&file);

        let (sender, got) = channel();
        let handle = start_at(server.socket(), move |l| sender.send(l).is_ok()).unwrap();
        assert!(got.recv_timeout(Duration::from_millis(300)).is_err());
        let streams =
            |server: &Private| server.run("pw-dump").matches("Stream/Input/Audio").count();
        assert_eq!(streams(&server), 0);

        let loud = |l: &Levels| l[1] > 0.5 && l[0] < 0.2 && l[2] < 0.2;
        handle.listen(true);
        let hear = || wait_for(|| got.try_iter().find(loud));
        let height = hear()[1];
        assert_eq!(streams(&server), 1);

        let (own, others, begin) = (cpu(std::process::id()), server.cpu(), Instant::now());
        thread::sleep(Duration::from_secs(10));
        let share = |used: f64| used * 100. / begin.elapsed().as_secs_f64();
        eprintln!(
            "listening: {:.1} % of a core here, {:.1} % in the server",
            share(cpu(std::process::id()) - own),
            share(server.cpu() - others)
        );

        // The music moves to another output, and so do we.
        server.call(&Call::SetDefaultSink(c"two".into()));
        thread::sleep(Duration::from_millis(500));
        got.try_iter().count();
        let other = hear()[1];
        assert!((other - height).abs() < 0.1, "{height} and then {other}");
        // Off and on again at once.
        handle.listen(false);
        handle.listen(true);
        got.try_iter().count();
        hear();

        handle.listen(false);
        wait_for(|| (streams(&server) == 0).then_some(()));
        got.try_iter().count();
        let (before, others, begin) = (wakes("spectrum"), server.cpu(), Instant::now());
        for _ in 0..100 {
            handle.listen(false);
        }
        assert!(got.recv_timeout(Duration::from_secs(3)).is_err());
        assert_eq!(wakes("spectrum"), before);
        let share = (server.cpu() - others) * 100. / begin.elapsed().as_secs_f64();
        eprintln!("not listening: {share:.1} % in the server");

        handle.listen(true);
        hear();
        let _ = player.kill();
        let _ = player.wait();
        // Silence is the end, and is said once.
        wait_for(|| got.try_iter().find(|l| *l == [0.; BANDS]));
        assert!(got.recv_timeout(Duration::from_millis(500)).is_err());
        drop(handle);
        wait_for(|| wakes("spectrum").is_empty().then_some(()));
    }

    fn wave(file: &Path, samples: &[f32]) {
        // Left and right.
        let size = (samples.len() * 4) as u32;
        let mut b = b"RIFF".to_vec();
        b.extend((36 + size).to_le_bytes());
        b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
        b.extend(48_000_u32.to_le_bytes());
        b.extend(192_000_u32.to_le_bytes());
        b.extend(b"\x04\0\x10\0data");
        b.extend(size.to_le_bytes());
        for s in samples {
            b.extend(
                [(s * 32767.) as i16; 2]
                    .map(i16::to_le_bytes)
                    .as_flattened(),
            );
        }
        std::fs::write(file, b).unwrap();
    }
}
