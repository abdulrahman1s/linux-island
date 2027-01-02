//! Where the music comes from: other programs, or the invented songs of `--demo`.

use crate::config::{Config, ControlChoice};
use crate::draw::sample_picture;
use crate::island::{Action, Artwork, Control, Media};
use crate::mpris::{self, Command, Repeat, Track};
use std::time::Instant;

const SONGS: [(&str, &str, f64); 4] = [
    ("Midnight Harbour", "The Paper Lanterns", 214.),
    ("ليل طويل", "نور الساحل", 187.),
    (
        "A Rather Long Title That Does Not Fit Beside the Artwork",
        "Cassette Club",
        251.,
    ),
    ("Glasshouse", "Ines Varga", 176.),
];

/// YouTube calls the channels of musicians so.
fn plain(text: &str) -> String {
    text.strip_suffix(" - Topic").unwrap_or(text).trim().into()
}

/// Without what is in brackets, such as the names of guests. Not if nothing else is left.
fn without_extras(title: &str) -> String {
    let mut depth = 0u32;
    let mut short = String::new();
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => short.push(c),
            _ => {}
        }
    }
    match short.trim() {
        "" => title.into(),
        short => short.into(),
    }
}

const fn after(r: Repeat) -> Repeat {
    match r {
        Repeat::Off => Repeat::All,
        Repeat::All => Repeat::One,
        Repeat::One => Repeat::Off,
    }
}

enum Source {
    Nothing,
    Demo(usize),
    Programs(mpris::Handle),
}

pub struct Player {
    source: Source,
    media: Option<Media>,
    /// As the program tells it.
    track: Option<Track>,
    choice: ControlChoice,
    short_titles: bool,
}

impl Player {
    pub const fn none() -> Self {
        Self {
            source: Source::Nothing,
            media: None,
            track: None,
            choice: ControlChoice::Shuffle,
            short_titles: false,
        }
    }

    pub fn programs(handle: mpris::Handle) -> Self {
        let mut p = Self::none();
        p.source = Source::Programs(handle);
        p
    }

    pub fn demo() -> Self {
        let mut p = Self::none();
        p.load(0, 0.);
        if let Some(m) = &mut p.media {
            m.position = 61.;
        }
        p
    }

    /// `true` if it changes something that is shown.
    pub fn configure(&mut self, config: &Config, now: f64) -> bool {
        self.choice = config.control_choice;
        if let Source::Programs(handle) = &self.source {
            let name = Some(config.music_app.clone());
            handle.only(
                name.filter(|n| !config.automatic_music_app && !n.is_empty() && n != "system"),
            );
        }
        let changed = self.short_titles != config.hide_song_title_extras;
        self.short_titles = config.hide_song_title_extras;
        if changed && self.track.is_some() {
            self.heard(self.track.clone(), now);
        }
        changed
    }

    pub fn link(&self) -> Option<&str> {
        self.media.as_ref()?.link.as_deref()
    }

    pub const fn track(&self) -> Option<&Track> {
        self.track.as_ref()
    }

    /// Pauses everything that plays, for a while.
    pub fn hush(&self) {
        if let Source::Programs(handle) = &self.source {
            handle.send(Command::Hush);
        }
    }

    /// Ends that. What was paused plays again if `resume`.
    pub fn unhush(&self, resume: bool) {
        if let Source::Programs(handle) = &self.source {
            handle.send(Command::Unhush(resume));
        }
    }

    pub const fn is_demo(&self) -> bool {
        matches!(self.source, Source::Demo(_))
    }

    fn load(&mut self, song: usize, now: f64) {
        let song = song % SONGS.len();
        self.source = Source::Demo(song);
        let (title, artist, length) = SONGS[song];
        let old = self.media.take().unwrap_or_default();
        let id = song as u64 * 5 + 4;
        self.media = Some(Media {
            title: title.into(),
            artist: artist.into(),
            artwork: Artwork {
                id,
                bytes: sample_picture(id),
            },
            playing: true,
            position: 0.,
            measured: now,
            length,
            shuffle: Some(old.shuffle.unwrap_or_default()),
            repeat: Some(old.repeat.unwrap_or_default()),
            link: Some("https://example.org/song".into()),
            ..old
        });
    }

    pub fn media(&self) -> Option<Media> {
        self.media.clone()
    }

    /// Programs play something else. `now` is the time of the island at this moment.
    pub fn heard(&mut self, track: Option<Track>, now: f64) {
        self.track.clone_from(&track);
        let title = |t: &str| {
            let plain = plain(t);
            if self.short_titles {
                without_extras(&plain)
            } else {
                plain
            }
        };
        self.media = track.map(|t| Media {
            position: t.position_at(Instant::now()),
            measured: now,
            title: title(&t.title),
            artist: plain(&t.artist),
            album: t.album,
            artwork: Artwork {
                id: t.art_id,
                bytes: t.art,
            },
            playing: t.playing,
            length: t.length,
            shuffle: t.shuffle,
            repeat: t.repeat,
            link: t.link,
            last: !t.can_go_next,
            first: !t.can_go_previous,
        });
    }

    /// `true` if something has changed.
    pub fn tick(&mut self, now: f64) -> bool {
        let Source::Demo(song) = self.source else {
            return false;
        };
        let over = |m: &Media| m.playing && m.position_at(now) >= m.length;
        let next = self.media.as_ref().is_some_and(over);
        if next {
            self.load(song + 1, now);
        }
        next
    }

    pub fn act(&mut self, action: Action, now: f64) {
        let Some(m) = &mut self.media else { return };
        if let Source::Programs(handle) = &self.source {
            handle.send(match action {
                Action::Press(Control::Next) => Command::Next,
                Action::Press(Control::Previous) => Command::Previous,
                Action::Press(Control::PlayPause) => Command::PlayPause,
                Action::Press(Control::Action) => match self.choice {
                    ControlChoice::Shuffle => Command::Shuffle(!m.shuffle.unwrap_or_default()),
                    ControlChoice::Repeat => Command::Repeat(after(m.repeat.unwrap_or_default())),
                    ControlChoice::Like | ControlChoice::CopyLink => return,
                },
                Action::Seek(part) => Command::Seek(part * m.length),
                Action::Raise => Command::Raise,
                _ => return,
            });
        }
        match action {
            Action::Press(c @ (Control::Next | Control::Previous)) => {
                // Programs say themselves what comes next.
                if let Source::Demo(song) = self.source {
                    let step = if c == Control::Next {
                        1
                    } else {
                        SONGS.len() - 1
                    };
                    self.load(song + step, now);
                }
            }
            Action::Press(Control::Action) => match self.choice {
                ControlChoice::Shuffle => m.shuffle = m.shuffle.map(|s| !s),
                ControlChoice::Repeat => m.repeat = m.repeat.map(after),
                ControlChoice::Like | ControlChoice::CopyLink => {}
            },
            Action::Press(Control::PlayPause) => {
                m.position = m.position_at(now);
                m.measured = now;
                m.playing = !m.playing;
            }
            Action::Seek(part) => {
                m.position = part * m.length;
                m.measured = now;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_titles() {
        for (title, short) in [
            ("Song (feat. X [Y]) - Live", "Song  - Live"),
            ("(Intro)", "(Intro)"),
            ("Plain", "Plain"),
            ("Half (open", "Half"),
        ] {
            assert_eq!(without_extras(title), short);
        }
    }
}
