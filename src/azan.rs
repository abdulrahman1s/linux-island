//! The call to prayer: a recording that comes with the program, or a file of the user.
//!
//! It is decoded as it plays, in a thread that is only there meanwhile.

use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    thread::{self, Thread},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use symphonia::core::{
    audio::SampleBuffer, codecs::Decoder, errors::Error as Trouble, formats::FormatReader,
    io::MediaSourceStream, probe::Hint,
};

use crate::{
    audio,
    config::{AzanVoice, Config},
    prayer::Prayer,
    sound,
};

/// How long it is quiet for a prayer without a recording: about as long as one.
const QUIET: Duration = Duration::from_secs(180);
/// For a file that is something else.
const LONGEST: f64 = 600.;
/// Seconds from full volume to silence, when it is stopped.
const FADE: f32 = 0.4;

/// What is heard for this prayer. `None`: nothing, and nothing is paused either.
pub fn wanted(c: &Config, prayer: Prayer) -> Option<AzanVoice> {
    let on = match prayer {
        Prayer::Fajr => c.azan_at_fajr,
        Prayer::Sunrise => false,
        Prayer::Dhuhr => c.azan_at_dhuhr,
        Prayer::Asr => c.azan_at_asr,
        Prayer::Maghrib => c.azan_at_maghrib,
        Prayer::Isha => c.azan_at_isha,
    };
    let voice = if prayer == Prayer::Fajr {
        c.fajr_azan_voice
    } else {
        c.azan_voice
    };
    (c.enable_azan && on).then_some(voice)
}

/// Where it is. `None` is silence.
pub fn file(c: &Config, prayer: Prayer, voice: AzanVoice) -> Option<PathBuf> {
    let name = match voice {
        AzanVoice::None => return None,
        AzanVoice::File if prayer == Prayer::Fajr => return Some(c.fajr_azan_file.trim().into()),
        AzanVoice::File => return Some(c.azan_file.trim().into()),
        _ => voice.file_name(),
    };
    let beside = std::env::current_exe().ok();
    let own = beside.and_then(|p| Some(p.parent()?.parent()?.join("share")));
    let system = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let folders = own
        .into_iter()
        .chain(system.split(':').filter(|f| !f.is_empty()).map(Into::into));
    let mut files = folders.map(|f: PathBuf| f.join("linux-island/sounds").join(&name));
    let source = || Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/sounds");
    let found = files.find(|f| f.exists());
    Some(found.unwrap_or_else(|| source().join(&name)))
}

struct Shared {
    stop: AtomicBool,
    /// A factor for the samples, as the bits of an `f32`.
    gain: AtomicU32,
}

/// Fades out when dropped.
pub struct Handle {
    shared: Arc<Shared>,
    thread: Thread,
}

impl Handle {
    /// From 0 to 100, on the curve of the system's own volume.
    pub fn set_volume(&self, percent: f64) {
        self.shared.gain.store(gain(percent).to_bits(), Relaxed);
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        self.thread.unpark();
    }
}

fn gain(percent: f64) -> f32 {
    (percent / 100.).clamp(0., 1.).powi(3) as f32
}

/// Calls `over` when it has ended, also after a problem, which is told on stderr.
pub fn start(
    file: Option<PathBuf>,
    percent: f64,
    over: impl FnOnce() + Send + 'static,
) -> Result<Handle> {
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        gain: AtomicU32::new(gain(percent).to_bits()),
    });
    let own = shared.clone();
    let thread = thread::Builder::new()
        .name("azan".into())
        .spawn(move || {
            match file {
                Some(file) => {
                    if let Err(e) = audio::socket().and_then(|socket| play_at(&socket, &file, &own))
                    {
                        eprintln!("azan, {}: {e:#}", file.display());
                    }
                }
                None => wait(&own, QUIET),
            }
            over();
        })?
        .thread()
        .clone();
    Ok(Handle { shared, thread })
}

fn wait(shared: &Shared, time: Duration) {
    let end = Instant::now() + time;
    while !shared.stop.load(Relaxed) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        thread::park_timeout(left);
    }
}

fn play_at(socket: &Path, file: &Path, shared: &Shared) -> Result<()> {
    let mut recording = Recording::open(file)?;
    let rate = recording.rate;
    let mut now = f32::from_bits(shared.gain.load(Relaxed));
    let step = 1. / (FADE * rate as f32);
    let mut left = (LONGEST * f64::from(rate)) as usize;
    sound::stream(socket, c"Azan", rate, |frames| {
        let stop = shared.stop.load(Relaxed) || left == 0;
        if stop && now <= 0. {
            return Vec::new();
        }
        let to = if stop {
            0.
        } else {
            f32::from_bits(shared.gain.load(Relaxed))
        };
        let part = recording.next(frames);
        left = left.saturating_sub(part.len());
        part.into_iter()
            .flat_map(|frame| {
                now += (to - now).clamp(-step, step);
                frame.map(|s| ((s * now).clamp(-1., 1.) * f32::from(i16::MAX)) as i16)
            })
            .collect()
    })
}

/// A file that is decoded in parts.
struct Recording {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    rate: u32,
    /// Left and right, and what of it was taken already.
    ready: Vec<[f32; 2]>,
    taken: usize,
}

impl Recording {
    fn open(file: &Path) -> Result<Self> {
        let mut hint = Hint::new();
        if let Some(end) = file.extension().and_then(|e| e.to_str()) {
            hint.with_extension(end);
        }
        let stream = MediaSourceStream::new(Box::new(File::open(file)?), Default::default());
        let format = symphonia::default::get_probe()
            .format(&hint, stream, &Default::default(), &Default::default())
            .context("not a sound file that is known here")?
            .format;
        let track = format.default_track().context("no sound in it")?;
        let decoder =
            symphonia::default::get_codecs().make(&track.codec_params, &Default::default())?;
        let mut recording = Self {
            track: track.id,
            rate: 0,
            decoder,
            format,
            ready: Vec::new(),
            taken: 0,
        };
        // Some tell their rate only then.
        recording.more();
        anyhow::ensure!(!recording.ready.is_empty(), "no sound in it");
        Ok(recording)
    }

    /// Decodes the next part. Nothing is ready afterwards at the end.
    fn more(&mut self) {
        self.ready.clear();
        self.taken = 0;
        while self.ready.is_empty() {
            let Ok(packet) = self.format.next_packet() else {
                return;
            };
            if packet.track_id() != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(sound) => {
                    let spec = *sound.spec();
                    if self.rate == 0 {
                        self.rate = spec.rate;
                    }
                    let channels = spec.channels.count().max(1);
                    let mut samples = SampleBuffer::<f32>::new(sound.capacity() as u64, spec);
                    samples.copy_interleaved_ref(sound);
                    let frames = samples.samples().chunks_exact(channels);
                    self.ready
                        .extend(frames.map(|f| [f[0], f[usize::from(channels > 1)]]));
                }
                // A damaged place is left out.
                Err(Trouble::DecodeError(_)) => {}
                Err(_) => return,
            }
        }
    }

    /// As many as there are up to `frames`, and none only at the end.
    fn next(&mut self, frames: usize) -> Vec<[f32; 2]> {
        let mut part = Vec::with_capacity(frames);
        while part.len() < frames {
            if self.taken == self.ready.len() {
                self.more();
                if self.ready.is_empty() {
                    break;
                }
            }
            let end = (self.taken + frames - part.len()).min(self.ready.len());
            part.extend_from_slice(&self.ready[self.taken..end]);
            self.taken = end;
        }
        part
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::tests::Private;
    use pulseaudio::protocol::Command as Call;

    const OURS: [(AzanVoice, std::ops::Range<f64>); 4] = [
        (AzanVoice::Medina, 180.0..190.),
        (AzanVoice::Azeez, 80.0..90.),
        (AzanVoice::Andrewler, 175.0..190.),
        (AzanVoice::Takbir, 28.0..31.),
    ];

    fn ours(voice: AzanVoice) -> PathBuf {
        file(&Config::default(), Prayer::Dhuhr, voice).unwrap()
    }

    #[test]
    fn our_recordings_are_whole_and_about_as_loud() {
        for (voice, length) in OURS {
            let mut recording = Recording::open(&ours(voice)).unwrap();
            assert_eq!(recording.rate, 48000);
            let (mut frames, mut peak, mut last) = (0, 0f32, 0f32);
            loop {
                let part = recording.next(4800);
                let Some(loudest) = part.iter().map(|f| f[0].abs()).reduce(f32::max) else {
                    break;
                };
                assert!(part.iter().all(|f| f[0] == f[1]), "the same on both sides");
                (frames, peak, last) = (frames + part.len(), peak.max(loudest), loudest);
            }
            let seconds = frames as f64 / 48000.;
            assert!(length.contains(&seconds), "{voice:?}: {seconds} s");
            assert!((0.4..1.).contains(&peak), "{voice:?}: {peak}");
            assert!(last < 0.1, "{voice:?} ends with {last}");
        }
    }

    #[test]
    fn each_prayer_has_its_voice() {
        let mut c = Config::default();
        assert_eq!(wanted(&c, Prayer::Asr), None, "off until someone wants it");
        c.enable_azan = true;
        assert_eq!(wanted(&c, Prayer::Asr), Some(AzanVoice::Medina));
        assert_eq!(wanted(&c, Prayer::Fajr), Some(AzanVoice::Takbir));
        c.azan_at_asr = false;
        assert_eq!(wanted(&c, Prayer::Asr), None);
        assert_eq!(wanted(&c, Prayer::Maghrib), Some(AzanVoice::Medina));

        c.azan_file = "/a.mp3".into();
        c.fajr_azan_file = " /f.mp3 ".into();
        let own = |prayer| file(&c, prayer, AzanVoice::File).unwrap();
        assert_eq!(own(Prayer::Isha), Path::new("/a.mp3"));
        assert_eq!(own(Prayer::Fajr), Path::new("/f.mp3"));
        assert_eq!(file(&c, Prayer::Isha, AzanVoice::None), None);
    }

    #[test]
    fn what_is_no_recording_is_only_an_error() {
        assert!(Recording::open(Path::new("/nonexistent.mp3")).is_err());
        assert!(Recording::open(Path::new("")).is_err());
        let text = Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md");
        assert!(Recording::open(&text).is_err());
    }

    #[test]
    fn plays_until_it_is_stopped() {
        let Some(mut server) = Private::start("azan") else {
            return;
        };
        server.add("one", "device.description=One");
        server.call(&Call::SetDefaultSink(c"one".into()));
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            gain: AtomicU32::new(gain(50.).to_bits()),
        });
        let (socket, own) = (server.socket(), shared.clone());
        let player = thread::spawn(move || play_at(&socket, &ours(AzanVoice::Takbir), &own));
        // Longer than what the server has in advance: it asks for more, and gets it.
        thread::sleep(Duration::from_millis(1500));
        assert!(!player.is_finished());
        let stopped = Instant::now();
        shared.stop.store(true, Relaxed);
        player.join().unwrap().unwrap();
        let took = stopped.elapsed().as_secs_f64();
        assert!((0.2..2.).contains(&took), "{took} s");
    }

    #[test]
    fn silence_ends_when_it_is_stopped() {
        let (sender, over) = std::sync::mpsc::channel();
        let handle = start(None, 50., move || sender.send(()).unwrap()).unwrap();
        assert!(over.recv_timeout(Duration::from_millis(100)).is_err());
        drop(handle);
        over.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn the_volume_is_that_of_the_system() {
        assert_eq!((gain(0.), gain(100.), gain(200.)), (0., 1., 1.));
        assert!((gain(50.) - 0.125).abs() < 1e-6);
    }
}
