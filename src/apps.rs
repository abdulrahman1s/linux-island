//! What other programs do, as cards: downloads of Steam, browsers and qBittorrent, and what OBS
//! records and streams.

use crate::{
    browser::{self, Browser},
    card::{Card, Clock, Face, Mark, Sort},
    config::{Config, DONE, PROGRESS, RECORDED, RECORDING, REPLAY, STREAMING},
    island::Artwork,
    niri, obs, steam, torrents, tr,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const STEAM: &str = "steam";
const BROWSERS: &str = "browsers";
const TORRENTS: &str = "qbittorrent";
const OBS: &str = "obs";

/// If more than one has something to show and none is in front, the first of these is shown.
const ORDER: [&str; 4] = [OBS, BROWSERS, STEAM, TORRENTS];

const TORRENT_WINDOWS: [&str; 2] = ["org.qbittorrent.qBittorrent", "qbittorrent"];
const OBS_WINDOWS: [&str; 2] = ["com.obsproject.Studio", "obs"];

/// Each kind has numbers of its own, above those of other cards.
fn card_id(kind: u64, id: u64) -> u64 {
    (kind << 32) + (id & 0xffff_ffff)
}

fn game_id(game: u32) -> u64 {
    card_id(2, game.into())
}

pub enum News {
    Steam(steam::Event),
    Browser(browser::Event),
    Torrents(torrents::Event),
    Obs(obs::Event),
}

/// What a press on a card does.
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    Open(PathBuf),
    ShowFile(PathBuf),
    Address(String),
    /// The window with one of these ids.
    Raise(Vec<&'static str>),
    Obs(obs::Command),
}

enum Result {
    Game(u32),
    File {
        path: PathBuf,
        windows: Vec<&'static str>,
    },
    /// Its file is not there.
    Nothing {
        windows: Vec<&'static str>,
    },
}

#[derive(Default)]
pub struct Apps {
    steam: Option<steam::Download>,
    browsers: Vec<browser::Download>,
    torrents: Vec<torrents::Download>,
    obs: Option<obs::State>,
    /// Of a game. It is read only once.
    picture: Option<(u32, Arc<[u8]>)>,
    /// Counts what is done.
    results: u64,
    /// The last one, with the number of its card.
    result: Option<(u64, Result)>,
}

/// The one of `APPS` that this window belongs to.
fn app_of(window: &str) -> Option<&'static str> {
    let is = |ids: &[&str]| ids.iter().any(|id| id.eq_ignore_ascii_case(window));
    if niri::is_steam(window) {
        Some(STEAM)
    } else if browser::BROWSERS.iter().any(|b| is(b.app_ids)) {
        Some(BROWSERS)
    } else if is(&TORRENT_WINDOWS) {
        Some(TORRENTS)
    } else {
        is(&OBS_WINDOWS).then_some(OBS)
    }
}

/// It may be shown while this window is in front.
fn allowed(config: &Config, app: &str, front: Option<&str>) -> bool {
    !config.apps_only_in_front.contains(app) || front == Some(app)
}

impl Apps {
    /// The service of this app has ended.
    pub fn forget(&mut self, app: &str) {
        match app {
            STEAM => self.steam = None,
            BROWSERS => self.browsers.clear(),
            TORRENTS => self.torrents.clear(),
            _ => self.obs = None,
        }
    }

    /// Gives a card for something that is done. `window` is the app id of the one in front.
    pub fn hear(&mut self, news: News, config: &Config, window: Option<&str>) -> Option<Card> {
        let front = window.and_then(app_of);
        let wanted =
            |app: &str, event: &str| config.app_event(app, event) && allowed(config, app, front);
        match news {
            News::Steam(steam::Event::State(d)) => self.steam = d,
            News::Steam(steam::Event::Done { id, name, picture }) if wanted(STEAM, DONE) => {
                let picture = self.picture(id, picture.as_deref());
                let mut card = self.done(STEAM, name, tr!("steam-done"), Result::Game(id));
                card.picture = picture;
                return Some(card);
            }
            News::Browser(browser::Event::State(all)) => self.browsers = all,
            News::Browser(browser::Event::Done {
                name,
                path,
                browser,
                ..
            }) if wanted(BROWSERS, DONE) && !config.excluded_browsers.contains(browser) => {
                let browser = Browser::by_id(browser)?;
                let windows = browser.app_ids.to_vec();
                let result = Result::File { path, windows };
                let mut card = self.done(BROWSERS, named(&name), tr!("download-done"), result);
                browser.name.clone_into(&mut card.over);
                return Some(card);
            }
            News::Torrents(torrents::Event::State(all)) => self.torrents = all,
            News::Torrents(torrents::Event::Done { name, path, .. }) if wanted(TORRENTS, DONE) => {
                let windows = TORRENT_WINDOWS.to_vec();
                let result = match path {
                    Some(path) => Result::File { path, windows },
                    None => Result::Nothing { windows },
                };
                let mut card = self.done(TORRENTS, named(&name), tr!("download-done"), result);
                card.over = "qBittorrent".into();
                return Some(card);
            }
            News::Torrents(torrents::Event::NeedsPermission) => {
                eprintln!("{}", tr!("qbittorrent-needs-key"));
            }
            News::Obs(obs::Event::State(state)) => self.obs = state,
            News::Obs(obs::Event::Saved { path, kind }) => {
                let (event, text, mark) = match kind {
                    obs::Kind::Recording => (RECORDED, tr!("obs-recorded"), Mark::Record),
                    obs::Kind::Replay => (REPLAY, tr!("obs-replay-saved"), Mark::Record),
                };
                if wanted(OBS, event) {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let (name, windows) = (name.into_owned(), OBS_WINDOWS.to_vec());
                    let mut card = self.done(OBS, name, text, Result::File { path, windows });
                    card.over = "OBS Studio".into();
                    card.mark = mark;
                    return Some(card);
                }
            }
            News::Obs(obs::Event::Problem(obs::Problem::ServerOff)) => {
                eprintln!("{}", tr!("obs-server-off"));
            }
            News::Obs(obs::Event::Problem(problem)) => {
                eprintln!(
                    "{}",
                    tr!("obs-no-connection", problem = format!("{problem:?}"))
                );
            }
            // The user does not want to see it.
            News::Steam(_) | News::Browser(_) | News::Torrents(_) => {}
        }
        None
    }

    /// What goes on now, and whether its app is in front. `now` is the time of the islands.
    pub fn running(
        &mut self,
        config: &Config,
        window: Option<&str>,
        now: f64,
    ) -> (Option<Card>, bool) {
        let front = window.and_then(app_of);
        let order = front.into_iter().chain(ORDER);
        for app in order.filter(|app| allowed(config, app, front)) {
            let in_front = front == Some(app);
            let card = match app {
                OBS => self.obs(config, now),
                _ if !config.app_event(app, PROGRESS) => None,
                STEAM => self.game(),
                BROWSERS => self.browser(config, window.filter(|_| in_front)),
                _ => self.torrent(in_front),
            };
            if card.is_some() {
                return (card, in_front);
            }
        }
        (None, false)
    }

    /// `None` for a press on the card itself.
    pub fn press(&self, card: u64, button: Option<usize>) -> Option<Act> {
        if let Some((_, result)) = self.result.as_ref().filter(|(id, _)| *id == card) {
            return Some(match (result, button) {
                (Result::Game(game), Some(_)) => Act::Address(format!("steam://rungameid/{game}")),
                (Result::Game(_), None) => steam_downloads(),
                (Result::File { path, .. }, Some(0)) => Act::Open(path.clone()),
                (Result::File { path, .. }, Some(_)) => Act::ShowFile(path.clone()),
                (Result::File { windows, .. } | Result::Nothing { windows }, _) => {
                    Act::Raise(windows.clone())
                }
            });
        }
        if card == card_id(5, 0) {
            let commands = obs_buttons(self.obs.as_ref()?);
            return match button {
                Some(i) => commands.get(i).map(|c| Act::Obs(*c)),
                None => Some(Act::Raise(OBS_WINDOWS.to_vec())),
            };
        }
        if let Some(d) = self.browsers.iter().find(|d| card_id(3, d.id) == card) {
            let browser = Browser::by_id(d.browser)?;
            return Some(Act::Raise(browser.app_ids.to_vec()));
        }
        if self.torrents.iter().any(|d| torrent_id(&d.id) == card) {
            return Some(Act::Raise(TORRENT_WINDOWS.to_vec()));
        }
        let steam = self.steam.as_ref().is_some_and(|d| game_id(d.id) == card);
        steam.then(steam_downloads)
    }

    fn picture(&mut self, game: u32, path: Option<&Path>) -> Option<Artwork> {
        if self.picture.as_ref().is_none_or(|(id, _)| *id != game) {
            self.picture = std::fs::read(path?).ok().map(|b| (game, b.into()));
        }
        let (_, bytes) = self.picture.as_ref()?;
        Some(Artwork {
            id: game_id(game),
            bytes: Some(bytes.clone()),
        })
    }

    fn done(&mut self, app: &'static str, name: String, text: String, result: Result) -> Card {
        self.results += 1;
        let id = card_id(6, self.results);
        let buttons = match &result {
            Result::Game(_) => vec![Face::Text(tr!("steam-play"))],
            Result::File { .. } => vec![
                Face::Text(tr!("download-open")),
                Face::Text(tr!("download-show")),
            ],
            Result::Nothing { .. } => Vec::new(),
        };
        self.result = Some((id, result));
        Card {
            title: name,
            text,
            buttons,
            ..empty(app, id)
        }
    }

    /// None for one that waits: nothing happens with it.
    fn game(&mut self) -> Option<Card> {
        use steam::Phase;
        let d = self.steam.clone()?;
        let phase = match d.phase {
            Phase::Preparing => tr!("steam-preparing"),
            Phase::Downloading => tr!("steam-downloading"),
            Phase::Installing => tr!("steam-installing"),
            Phase::Verifying => tr!("steam-verifying"),
            Phase::Finishing => tr!("steam-finishing"),
            Phase::Paused | Phase::Queued => return None,
        };
        Some(Card {
            picture: self.picture(d.id, d.picture.as_deref()),
            progress: d.progress(),
            ends: [
                part(d.done, Some(d.total)),
                d.left.map(left).unwrap_or_default(),
            ],
            title: d.name,
            text: with_speed(phase, d.speed),
            ..empty(STEAM, game_id(d.id))
        })
    }

    /// The newest that is not paused. Those of the browser in front come first.
    fn browser(&self, config: &Config, window: Option<&str>) -> Option<Card> {
        let goes =
            |d: &&browser::Download| !d.paused && !config.excluded_browsers.contains(d.browser);
        let here = |d: &browser::Download| {
            let ids = Browser::by_id(d.browser).map_or(&[][..], |b| b.app_ids);
            window.is_some_and(|w| ids.iter().any(|id| id.eq_ignore_ascii_case(w)))
        };
        let all: Vec<_> = self.browsers.iter().filter(goes).collect();
        let d = all.iter().find(|d| here(d)).or(all.first())?;
        let name = Browser::by_id(d.browser)?.name;
        Some(Card {
            over: count(name, all.len()),
            title: named(&d.name),
            text: match d.total {
                Some(_) => with_speed(tr!("steam-downloading"), d.speed),
                None => with_speed(part(Some(d.done), None), d.speed),
            },
            progress: d.progress(),
            ends: [
                part(Some(d.done), d.total),
                d.left.map(left).unwrap_or_default(),
            ],
            ..empty(BROWSERS, card_id(3, d.id))
        })
    }

    /// One that waits for others can do that for weeks, so it is shown only `in_front`.
    fn torrent(&self, in_front: bool) -> Option<Card> {
        use torrents::Phase;
        let goes = |d: &&torrents::Download| match d.phase {
            Phase::Checking | Phase::Downloading | Phase::Moving => !d.paused,
            Phase::Metadata | Phase::Stalled => !d.paused && in_front,
            Phase::Queued | Phase::Failed => false,
        };
        let all: Vec<_> = self.torrents.iter().filter(goes).collect();
        let d = all.first()?;
        let phase = match d.phase {
            Phase::Metadata => tr!("steam-preparing"),
            Phase::Checking => tr!("steam-verifying"),
            Phase::Moving => tr!("steam-finishing"),
            Phase::Stalled => tr!("torrent-stalled"),
            _ => tr!("steam-downloading"),
        };
        Some(Card {
            over: count("qBittorrent", all.len()),
            title: named(&d.name),
            text: with_speed(phase, d.speed),
            progress: d.progress(),
            ends: [part(d.done, d.total), d.left.map(left).unwrap_or_default()],
            ..empty(TORRENTS, torrent_id(&d.id))
        })
    }

    fn obs(&self, config: &Config, now: f64) -> Option<Card> {
        let state = self.obs.as_ref()?;
        let recording = state.recording.filter(|_| config.app_event(OBS, RECORDING));
        let stream = state.stream.filter(|_| config.app_event(OBS, STREAMING));
        let paused = matches!(recording, Some(obs::Recording::Paused { .. }));
        let (title, time, runs) = match (recording, stream) {
            (_, Some(s)) => (tr!("obs-live"), s.since.elapsed(), true),
            (Some(r), None) if paused => (tr!("obs-paused"), r.time(), false),
            (Some(r), None) => (tr!("obs-recording"), r.time(), true),
            (None, None) => return None,
        };
        let text = match stream {
            Some(s) if s.reconnecting => tr!("obs-reconnecting"),
            Some(s) if s.dropped > 0 => tr!("obs-dropped", part = i64::from(s.dropped)),
            Some(_) if recording.is_some() && !paused => tr!("obs-also-recording"),
            _ => state.scene.clone(),
        };
        let buttons = obs_buttons(state).into_iter().map(|c| {
            Face::Text(match c {
                obs::Command::Pause => tr!("obs-pause"),
                obs::Command::Resume => tr!("obs-resume"),
                obs::Command::StopRecording => tr!("obs-stop"),
                obs::Command::SaveReplay => tr!("obs-save-replay"),
            })
        });
        Some(Card {
            mark: if stream.is_some() {
                Mark::Stream
            } else {
                Mark::Record
            },
            clock: Some(Clock {
                seconds: time.as_secs_f64(),
                at: now,
                runs,
            }),
            over: "OBS Studio".into(),
            title,
            text,
            buttons: buttons.collect(),
            ..empty(OBS, card_id(5, 0))
        })
    }
}

/// There is none to end a stream: one wrong press would do that in front of everybody.
fn obs_buttons(state: &obs::State) -> Vec<obs::Command> {
    use obs::{Command, Recording};
    let mut all = match state.recording {
        Some(Recording::Running { .. }) => vec![Command::Pause, Command::StopRecording],
        Some(Recording::Paused { .. }) => vec![Command::Resume, Command::StopRecording],
        None => Vec::new(),
    };
    if state.replay {
        all.push(Command::SaveReplay);
    }
    all
}

fn steam_downloads() -> Act {
    Act::Address("steam://open/downloads".into())
}

fn torrent_id(id: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    card_id(4, hasher.finish())
}

fn empty(app: &'static str, id: u64) -> Card {
    Card {
        sort: Sort::App(app),
        id,
        picture: None,
        mark: Mark::Download,
        clock: None,
        aspect: 1.,
        over: String::new(),
        title: String::new(),
        text: String::new(),
        lines: 1,
        progress: None,
        ends: Default::default(),
        buttons: Vec::new(),
        rows: Vec::new(),
    }
}

fn named(name: &str) -> String {
    if name.is_empty() {
        tr!("download-unnamed")
    } else {
        name.to_owned()
    }
}

fn count(app: &str, n: usize) -> String {
    if n > 1 {
        tr!("download-count", app = app.to_owned(), count = n as i64)
    } else {
        app.to_owned()
    }
}

fn with_speed(phase: String, speed: Option<f64>) -> String {
    match speed.filter(|s| *s >= 1.) {
        Some(speed) => tr!("steam-speed", phase = phase, speed = size(speed)),
        None => phase,
    }
}

pub fn part(done: Option<u64>, total: Option<u64>) -> String {
    let write = |bytes: u64| size(bytes as f64);
    match (done, total.filter(|t| *t > 0)) {
        (Some(done), Some(total)) => tr!("steam-of", done = write(done), total = write(total)),
        (None, Some(total)) => write(total),
        (Some(done), None) if done > 0 => write(done),
        _ => String::new(),
    }
}

/// As Steam and browsers write it: a kilobyte has 1024 bytes.
fn size(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes;
    let mut unit = 0;
    while value >= 1000. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    let digits = usize::from(unit > 1 && value < 100.);
    format!("{value:.digits$}\u{a0}{}", UNITS[unit])
}

fn left(time: Duration) -> String {
    let seconds = time.as_secs().max(1) as i64;
    let minutes = (seconds + 59) / 60;
    if seconds < 60 {
        tr!("steam-seconds-left", count = seconds)
    } else if minutes < 60 {
        tr!("steam-minutes-left", count = minutes)
    } else {
        tr!(
            "steam-hours-left",
            hours = minutes / 60,
            minutes = minutes % 60
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn game() -> steam::Download {
        steam::Download {
            id: 400,
            name: "Game".into(),
            phase: steam::Phase::Downloading,
            done: Some(1 << 30),
            total: 4 << 30,
            speed: Some(1048576.),
            left: Some(Duration::from_secs(3700)),
            picture: None,
        }
    }

    fn file(id: u64, browser: &'static str) -> browser::Download {
        browser::Download {
            id,
            name: format!("{id}.iso"),
            path: "/x".into(),
            browser,
            done: 1 << 20,
            total: None,
            speed: None,
            left: None,
            paused: false,
        }
    }

    fn torrent(phase: torrents::Phase) -> torrents::Download {
        torrents::Download {
            id: "abc".into(),
            name: "Torrent".into(),
            phase,
            paused: false,
            done: Some(1),
            total: Some(2),
            speed: None,
            left: None,
            exact: true,
        }
    }

    fn title(apps: &mut Apps, config: &Config, window: Option<&str>) -> Option<(String, bool)> {
        let (card, first) = apps.running(config, window, 0.);
        card.map(|c| (c.title, first))
    }

    #[test]
    fn the_settings_know_all_browsers() {
        let ours = browser::BROWSERS.iter().map(|b| (b.id, b.name));
        assert!(ours.eq(crate::config::BROWSERS.iter().copied()));
    }

    #[test]
    fn writes_sizes_as_steam_does() {
        let written = |b: f64| size(b).replace('\u{a0}', " ");
        assert_eq!(written(999.), "999 B");
        assert_eq!(written(1023. * 1024.), "1.0 MB");
        assert_eq!(written(25.3 * 1048576.), "25.3 MB");
        assert_eq!(written(140. * 1073741824.), "140 GB");
    }

    #[test]
    fn hides_what_waits() {
        let config = Config::default();
        let mut apps = Apps {
            steam: Some(game()),
            ..Apps::default()
        };
        let (card, first) = apps.running(&config, Some("steam"), 0.);
        let card = card.unwrap();
        assert!(first);
        assert_eq!(card.progress, Some(0.25));
        assert!(card.text.contains("1.0\u{a0}MB"), "{}", card.text);
        assert!(card.ends[1].contains('2'), "{}", card.ends[1]);
        assert_eq!(title(&mut apps, &config, None), None, "only in front");
        apps.steam.as_mut().unwrap().phase = steam::Phase::Paused;
        assert_eq!(title(&mut apps, &config, Some("steam")), None);
    }

    #[test]
    fn the_app_in_front_comes_first() {
        let mut config = Config::default();
        let mut apps = Apps {
            steam: Some(game()),
            browsers: vec![file(2, "firefox"), file(1, "brave")],
            torrents: vec![torrent(torrents::Phase::Downloading)],
            ..Apps::default()
        };
        let at = |t: &str, first| Some((t.to_owned(), first));
        assert_eq!(title(&mut apps, &config, None), at("2.iso", false));
        assert_eq!(title(&mut apps, &config, Some("steam")), at("Game", true));
        let brave = Some("brave-browser");
        assert_eq!(title(&mut apps, &config, brave), at("1.iso", true));
        let torrents = Some("org.qbittorrent.qBittorrent");
        assert_eq!(title(&mut apps, &config, torrents), at("Torrent", true));
        config.excluded_browsers.insert("firefox".into());
        assert_eq!(title(&mut apps, &config, None), at("1.iso", false));
        config
            .app_events_off
            .insert("browsers/download-progress".into());
        assert_eq!(title(&mut apps, &config, brave), at("Torrent", false));
        apps.torrents[0].phase = torrents::Phase::Stalled;
        assert_eq!(title(&mut apps, &config, None), None, "for weeks");
        assert_eq!(title(&mut apps, &config, torrents), at("Torrent", true));
    }

    #[test]
    fn a_press_does_what_the_card_says() {
        let config = Config::default();
        let mut apps = Apps::default();
        let path = PathBuf::from("/home/x/a.iso");
        let news = News::Browser(browser::Event::Done {
            id: 7,
            name: "a.iso".into(),
            path: path.clone(),
            browser: "brave",
        });
        let card = apps.hear(news, &config, None).unwrap();
        assert_eq!(card.buttons.len(), 2);
        assert_eq!(apps.press(card.id, Some(0)), Some(Act::Open(path.clone())));
        assert_eq!(apps.press(card.id, Some(1)), Some(Act::ShowFile(path)));
        let Some(Act::Raise(windows)) = apps.press(card.id, None) else {
            panic!("the browser");
        };
        assert!(windows.contains(&"brave-browser"));

        apps.obs = Some(obs::State {
            recording: Some(obs::Recording::Paused {
                time: Duration::from_secs(5),
            }),
            ..obs::State::default()
        });
        let (live, _) = apps.running(&config, None, 3.);
        let live = live.unwrap();
        let clock = live.clock.unwrap();
        assert_eq!((clock.seconds, clock.runs), (5., false));
        let resume = Some(Act::Obs(obs::Command::Resume));
        assert_eq!(apps.press(live.id, Some(0)), resume);
        assert_ne!(live.id, card.id);
        apps.forget(OBS);
        assert_eq!(apps.press(live.id, Some(0)), None);
    }

    #[test]
    fn a_stream_goes_before_its_recording() {
        let mut config = Config::default();
        let since = Instant::now();
        let stream = obs::Stream {
            since,
            reconnecting: false,
            congestion: 0,
            dropped: 0,
            kbits: None,
        };
        let mut apps = Apps {
            obs: Some(obs::State {
                recording: Some(obs::Recording::Running { since }),
                stream: Some(stream),
                ..obs::State::default()
            }),
            ..Apps::default()
        };
        let mark = |apps: &mut Apps, config: &Config| {
            apps.running(config, None, 0.).0.map(|card| card.mark)
        };
        assert_eq!(mark(&mut apps, &config), Some(Mark::Stream));
        config.app_events_off.insert("obs/streaming".into());
        assert_eq!(mark(&mut apps, &config), Some(Mark::Record));
        config.app_events_off.insert("obs/recording".into());
        assert_eq!(mark(&mut apps, &config), None);
    }
}
