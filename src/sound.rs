//! The sounds of the island, which assets/sounds/make.py has made.
//!
//! Each one has a connection and a thread of its own, only while it plays. The whole sound goes to
//! the server at once, so nothing here has to keep up with it.

use std::{
    ffi::CStr,
    io::{BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use pulseaudio::protocol::{
    self as pulse, ChannelMap, Command as Call, CommandReply, CreatePlaybackStreamReply,
    PlaybackStreamParams, Prop, Props, SampleFormat, SampleSpec, TagStructReader,
    stream::BufferAttr,
};

use crate::audio;

/// Of a WAV file with nothing but the sound. A test looks at ours.
const HEADER: usize = 44;
const RATE: u32 = 48000;
/// Longer than the longest sound with the delay of a Bluetooth speaker.
const GIVE_UP: Duration = Duration::from_secs(10);
/// How much the server keeps ready, in bytes: 0.1 s.
const READY: u32 = RATE / 10 * 2;
const LARGEST_MESSAGE: u32 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    LowBattery,
    /// A calendar event begins.
    Event,
    /// Each hour.
    Chime,
    TimeToLeave,
    Lock,
    Unlock,
}

impl Sound {
    const fn file(self) -> &'static [u8] {
        match self {
            Self::LowBattery => include_bytes!("../assets/sounds/low-battery.wav"),
            Self::Event => include_bytes!("../assets/sounds/event.wav"),
            Self::Chime => include_bytes!("../assets/sounds/chime.wav"),
            Self::TimeToLeave => include_bytes!("../assets/sounds/time-to-leave.wav"),
            Self::Lock => include_bytes!("../assets/sounds/lock.wav"),
            Self::Unlock => include_bytes!("../assets/sounds/unlock.wav"),
        }
    }
}

/// For a process that ends after it.
pub fn play_to_the_end(sound: Sound) {
    let played = audio::socket().and_then(|socket| play_at(&socket, sound));
    if let Err(e) = played {
        eprintln!("no sound: {e:#}");
    }
}

/// Returns at once. Without a sound server there is a line on stderr and no sound.
pub fn play(sound: Sound) {
    let started = thread::Builder::new()
        .name("sound".into())
        .spawn(move || play_to_the_end(sound));
    if let Err(e) = started {
        eprintln!("no sound: {e}");
    }
}

/// Returns when it has been heard.
fn play_at(socket: &Path, sound: Sound) -> Result<()> {
    let mut server = Server::connect(socket)?;
    let mut props = Props::new();
    props.set(Prop::MediaRole, c"event");
    props.set(Prop::MediaName, c"Notification");
    server.ask(&Call::CreatePlaybackStream(PlaybackStreamParams {
        sample_spec: SampleSpec {
            format: SampleFormat::S16Le,
            channels: 1,
            sample_rate: RATE,
        },
        channel_map: ChannelMap::mono(),
        buffer_attr: BufferAttr {
            max_length: u32::MAX,
            target_length: READY,
            pre_buffering: u32::MAX,
            minimum_request_length: u32::MAX,
            ..BufferAttr::default()
        },
        props,
        ..PlaybackStreamParams::default()
    }))?;
    let stream = server.parse::<CreatePlaybackStreamReply>()?.channel;
    let samples = &sound.file()[HEADER..];
    pulse::write_memblock(server.stream.get_mut(), stream, samples, 0)?;
    // The answer comes after the last sample.
    server.ask(&Call::DrainPlaybackStream(stream))
}

/// Something long, in stereo. `next` gives up to so many frames, left and right in turn, and nothing
/// at the end. Returns when all of it has been heard.
pub fn stream(
    socket: &Path,
    name: &CStr,
    rate: u32,
    mut next: impl FnMut(usize) -> Vec<i16>,
) -> Result<()> {
    const FRAME: usize = 4;
    let mut server = Server::connect(socket)?;
    let mut props = Props::new();
    props.set(Prop::MediaRole, c"music");
    props.set(Prop::MediaName, name);
    server.ask(&Call::CreatePlaybackStream(PlaybackStreamParams {
        sample_spec: SampleSpec {
            format: SampleFormat::S16Le,
            channels: 2,
            sample_rate: rate,
        },
        channel_map: ChannelMap::stereo(),
        buffer_attr: BufferAttr {
            max_length: u32::MAX,
            // A quarter of a second: a new volume is heard soon.
            target_length: rate / 4 * FRAME as u32,
            pre_buffering: u32::MAX,
            minimum_request_length: u32::MAX,
            ..BufferAttr::default()
        },
        props,
        ..PlaybackStreamParams::default()
    }))?;
    let reply = server.parse::<CreatePlaybackStreamReply>()?;
    let mut room = reply.requested_bytes as usize;
    loop {
        if room >= FRAME {
            let part = next(room / FRAME);
            if part.is_empty() {
                break;
            }
            let bytes: Vec<u8> = part.iter().flat_map(|s| s.to_le_bytes()).collect();
            pulse::write_memblock(server.stream.get_mut(), reply.channel, &bytes, 0)?;
            room = room.saturating_sub(bytes.len());
        } else if let Call::Request(more) = server.hear()?.1 {
            room += more.length as usize;
        }
    }
    server.ask(&Call::DrainPlaybackStream(reply.channel))
}

/// `audio::Link` cannot send sound, and its time limits are made for a thread that waits forever.
struct Server {
    stream: BufReader<UnixStream>,
    serial: u32,
    version: u16,
    answer: Vec<u8>,
}

impl Server {
    fn connect(socket: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket).context("no sound server")?;
        stream.set_read_timeout(Some(GIVE_UP))?;
        stream.set_write_timeout(Some(GIVE_UP))?;
        let mut server = Self {
            stream: BufReader::new(stream),
            serial: 0,
            version: pulse::MAX_VERSION,
            answer: Vec::new(),
        };
        server.ask(&Call::Auth(pulse::AuthParams {
            version: pulse::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: vec![0; 256],
        }))?;
        let version = server.parse::<pulse::AuthReply>()?.version;
        server.version = version.min(pulse::MAX_VERSION);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, c"linux-island");
        server.ask(&Call::SetClientName(props))?;
        Ok(server)
    }

    /// Waits for the answer, which is in `answer` then.
    fn ask(&mut self, call: &Call) -> Result<()> {
        self.serial += 1;
        let mut bytes = Vec::new();
        pulse::write_command_message(&mut bytes, self.serial, call, self.version)?;
        self.stream.get_mut().write_all(&bytes)?;
        loop {
            match self.hear()? {
                (serial, Call::Reply) if serial == self.serial => return Ok(()),
                (serial, Call::Error(e)) if serial == self.serial => {
                    bail!("the sound server refuses: {e:?}")
                }
                // It wants more, or says that it has started.
                _ => {}
            }
        }
    }

    /// The next message that is known, which is in `answer` too.
    fn hear(&mut self) -> Result<(u32, Call)> {
        loop {
            let head = pulse::read_descriptor(&mut self.stream)?;
            if head.length > LARGEST_MESSAGE {
                bail!("a message of {} bytes", head.length);
            }
            self.answer.resize(head.length as usize, 0);
            self.stream.read_exact(&mut self.answer)?;
            match Call::read_tag_prefixed(&mut self.answer.as_slice(), self.version) {
                Ok((_, Call::PlaybackStreamKilled(_))) => bail!("the output went away"),
                Ok(message) => return Ok(message),
                Err(_) => {}
            }
        }
    }

    fn parse<T: CommandReply>(&self) -> Result<T> {
        // After the kind and the number, both with a tag of one byte.
        let mut rest = self.answer.get(10..).context("a short answer")?;
        Ok(TagStructReader::new(&mut rest, self.version).read()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::tests::{Private, wait_for};
    use pulseaudio::protocol::{RecordStreamParams, stream::StreamFlags};
    use std::time::Instant;

    const ALL: [Sound; 6] = [
        Sound::LowBattery,
        Sound::Event,
        Sound::Chime,
        Sound::TimeToLeave,
        Sound::Lock,
        Sound::Unlock,
    ];

    fn samples(sound: Sound) -> Vec<f64> {
        let (samples, rest) = sound.file()[HEADER..].as_chunks::<2>();
        assert!(rest.is_empty());
        let value = |s: &[u8; 2]| f64::from(i16::from_le_bytes(*s)) / 32768.;
        samples.iter().map(value).collect()
    }

    #[test]
    fn files_are_what_the_program_expects() {
        for sound in ALL {
            let file = sound.file();
            let number = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
            assert_eq!((&file[..4], &file[8..16]), (&b"RIFF"[..], &b"WAVEfmt "[..]));
            // PCM with one channel, 16 bits, and no other parts before the sound.
            assert_eq!((number(16), number(20)), (16, 0x1_0001));
            assert_eq!((number(24), number(32)), (RATE, 0x10_0002));
            assert_eq!(&file[36..40], b"data");
            assert_eq!(number(40) as usize, file.len() - HEADER);
        }
    }

    #[test]
    fn sounds_are_short_soft_and_without_clicks() {
        for sound in ALL {
            let all = samples(sound);
            let seconds = all.len() as f64 / f64::from(RATE);
            assert!((0.3..=1.5).contains(&seconds), "{sound:?}: {seconds} s");
            let peak = all.iter().fold(0f64, |m, s| m.max(s.abs()));
            assert!((0.5..0.708).contains(&peak), "{sound:?}: {peak}");
            assert!(all[0].abs() < 1e-3 && all[all.len() - 1].abs() < 1e-3);
            // A click is a jump. A loud tone of 2 kHz has steps of 0.17.
            let step = all.windows(2).fold(0f64, |m, w| m.max((w[1] - w[0]).abs()));
            assert!(step < 0.17, "{sound:?}: {step}");
        }
    }

    #[test]
    fn plays_on_a_private_server() {
        let Some(mut server) = Private::start("sound") else {
            return;
        };
        server.add("one", "device.description=One");
        server.call(&Call::SetDefaultSink(c"one".into()));
        // What the output gets.
        let mut ear = Server::connect(&server.socket()).unwrap();
        ear.ask(&Call::CreateRecordStream(RecordStreamParams {
            sample_spec: SampleSpec {
                format: SampleFormat::S16Le,
                channels: 1,
                sample_rate: RATE,
            },
            channel_map: ChannelMap::mono(),
            source_name: Some(c"one.monitor".into()),
            buffer_attr: BufferAttr {
                fragment_size: 960,
                ..BufferAttr::default()
            },
            flags: StreamFlags {
                adjust_latency: true,
                ..StreamFlags::default()
            },
            ..RecordStreamParams::default()
        }))
        .unwrap();
        let (sender, heard) = std::sync::mpsc::channel();
        thread::spawn(move || {
            loop {
                let head = pulse::read_descriptor(&mut ear.stream).unwrap();
                let mut body = vec![0; head.length as usize];
                if ear.stream.read_exact(&mut body).is_err()
                    || head.channel != u32::MAX && sender.send((Instant::now(), body)).is_err()
                {
                    return;
                }
            }
        });
        // The recording runs.
        heard.recv_timeout(Duration::from_secs(5)).unwrap();

        let start = Instant::now();
        play_at(&server.socket(), Sound::Unlock).unwrap();
        let took = start.elapsed().as_secs_f64();
        assert!((0.5..1.5).contains(&took), "{took} s");
        thread::sleep(Duration::from_millis(200));
        let parts: Vec<_> = heard.try_iter().collect();
        let loud = |s: &[u8; 2]| i16::from_le_bytes(*s).unsigned_abs();
        let most = |part: &[u8]| part.as_chunks().0.iter().map(loud).max().unwrap_or(0);
        let first = parts.iter().find(|(_, p)| most(p) > 300).expect("silence");
        let delay = (first.0 - start).as_secs_f64();
        assert!(delay < 0.3, "it began after {delay} s");
        // All of it, and as loud as the file.
        let peak = parts.iter().map(|(_, p)| most(p)).max().unwrap();
        let wanted = samples(Sound::Unlock)
            .iter()
            .fold(0f64, |m, s| m.max(s.abs()));
        let peak = f64::from(peak) / 32768.;
        assert!((peak - wanted).abs() < 0.03, "{peak}, not {wanted}");
    }

    #[test]
    fn is_an_event_and_leaves_nothing_behind() {
        let Some(mut server) = Private::start("sound-role") else {
            return;
        };
        server.add("one", "device.description=One");
        server.call(&Call::SetDefaultSink(c"one".into()));
        let mut watch = Server::connect(&server.socket()).unwrap();
        let socket = server.socket();
        let player = thread::spawn(move || play_at(&socket, Sound::Event));
        let inputs = |watch: &mut Server| {
            watch.ask(&Call::GetSinkInputInfoList).unwrap();
            watch.parse::<pulse::SinkInputInfoList>().unwrap()
        };
        let found = wait_for(|| inputs(&mut watch).pop());
        let role = found.props.get(Prop::MediaRole);
        assert_eq!(role, Some(&b"event\0"[..]));
        player.join().unwrap().unwrap();
        wait_for(|| inputs(&mut watch).is_empty().then_some(()));
    }

    #[test]
    fn a_missing_server_is_only_an_error() {
        let missing = Path::new("/nonexistent/native");
        assert!(play_at(missing, Sound::Lock).is_err());
    }
}
