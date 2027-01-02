//! The island on each display: surfaces, pointer, frames and commands.

use crate::agenda::{self, Sky};
use crate::airdrop::{self, AirDrop};
use crate::alarm::{self, Alarm};
use crate::apps::{Act, Apps, News};
use crate::audio;
use crate::capture;
use crate::card;
use crate::command::{self, Command};
use crate::config::{self, APPS, Config, ControlChoice, Loaded, Notifications};
use crate::diary::Diary;
use crate::draw::Painter;
use crate::gpu::{Gpu, Target};
use crate::icons::Icon;
use crate::island::{
    Action, Control, Hud, HudKind, Island, Live, Motion, Options, Place, Rect, SURFACE,
};
use crate::keys::Keys;
use crate::notices::{self, Notices};
use crate::notify::{self, Notification, Reason};
use crate::player::Player;
use crate::prayer::Prayer;
use crate::privacy::{self, Sensor, Using};
use crate::shots;
use crate::{azan, browser, i18n, notes, obs, prayer, raise, steam, torrents, tr};
use crate::{
    calendar, clipboard, devices, focus, mpris, niri, power, screen, sound, spectrum, weather,
};
use anyhow::{Context, Result};
use calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction, channel, generic::Generic};
use calloop_wayland_source::WaylandSource;
use jiff::{Timestamp, Zoned, tz::TimeZone};
use smithay_client_toolkit::{
    activation::{ActivationHandler, ActivationState, RequestData},
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    data_device_manager::{
        DataDeviceManagerState,
        data_device::{DataDevice, DataDeviceHandler},
        data_offer::{DataOfferHandler, DragOffer},
    },
    delegate_dispatch2, delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Proxy, QueueHandle,
    globals::registry_queue_init,
    protocol::{
        wl_data_device::WlDataDevice,
        wl_data_device_manager::DndAction,
        wl_output::{Transform, WlOutput},
        wl_pointer::{AxisRelativeDirection, AxisSource, WlPointer},
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

/// Of the countdown to a prayer.
const PRAYER: [u8; 3] = [52, 211, 153];
const LEFT_BUTTON: u32 = 0x110;
const RIGHT_BUTTON: u32 = 0x111;
/// For what moves all the time, such as the waveform.
const SLOW_FRAME: f64 = 1. / 30.;
/// The same while the system saves power, and for a text that runs or headphones that turn.
const SAVING_FRAME: f64 = 1. / 10.;
const SAVING_RUN: f64 = 1. / 30.;
/// After an animation the GPU keeps what it has used for this long, as another one can follow.
const KEPT: f64 = 3.;

struct Panel {
    island: Island,
    target: Option<Target>,
    layer: LayerSurface,
    viewport: WpViewport,
    fractional: WpFractionalScaleV1,
    output: WlOutput,
    /// Of its connector, such as `eDP-1`.
    name: String,
    /// In parts of 120.
    scale: u32,
    /// niri has not asked for the next frame yet.
    waiting: bool,
    pace: Pace,
    /// A text moves.
    scrolls: bool,
    drawn: f64,
    dirty: bool,
    input: [[i32; 4]; 5],
}

/// What is dragged onto the island opens it after so long. The hint needs a third of that to come.
const HINT: f64 = 0.9;

/// When the next picture comes, if nothing happens before.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pace {
    Rests,
    /// So many seconds after the last one.
    Every(f64),
    /// As often as niri asks for one.
    All,
}

impl Pace {
    /// Springs never get fewer pictures, whatever the system saves.
    const fn of(motion: Motion, saving: bool) -> Self {
        match (motion, saving) {
            (Motion::Still, _) => Self::Rests,
            (Motion::Slow, false) => Self::Every(SLOW_FRAME),
            (Motion::Slow, true) => Self::Every(SAVING_FRAME),
            (Motion::Runs, true) => Self::Every(SAVING_RUN),
            (Motion::Runs, false) | (Motion::Full, _) => Self::All,
        }
    }

    fn is_due(self, drawn: f64, now: f64) -> bool {
        match self {
            Self::Rests => false,
            Self::Every(frame) => now >= drawn + frame - SLOW_FRAME * 0.1,
            Self::All => true,
        }
    }
}

struct Desktop {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    layers: LayerShell,
    viewporter: WpViewporter,
    fractional: WpFractionalScaleManagerV1,
    /// Lets a program come to the front.
    activation: Option<ActivationState>,
    pointer: Option<WlPointer>,
    /// Tells what is dragged over the island.
    drags: Option<DataDeviceManagerState>,
    drag_device: Option<DataDevice>,
    airdrop: AirDrop,
    /// The type of what is dragged here, and whether it is on the island itself.
    dragged: Option<(String, Option<bool>)>,
    /// What is dragged beside the island counts too.
    nearby: bool,
    /// Where and when a button was pressed last.
    pressed: Option<(WlSurface, u32)>,
    gpu: Gpu,
    painter: Painter,
    panels: Vec<Panel>,
    given: Given,
    config: Config,
    player: Player,
    keys: Keys,
    notices: Notices,
    niri: niri::State,
    handle: LoopHandle<'static, Desktop>,
    diary: Diary,
    /// When to look into it again, and at the prayer times.
    alarm: Alarm,
    prayers: Option<prayer::Settings>,
    /// What was known until then is no news.
    prayers_seen: Timestamp,
    /// The user does not want to see this one, before or after it began.
    prayer_gone: Option<(Timestamp, bool)>,
    /// The one that is shown.
    prayer: Option<(Timestamp, bool)>,
    /// The call that is heard now, and its number.
    azan: Option<(u32, azan::Handle)>,
    azans: u32,
    capture: Option<capture::Handle>,
    /// Who uses the microphone and the camera.
    captured: capture::State,
    privacy: privacy::Log,
    apps: Apps,
    app_services: HashMap<&'static str, AppService>,
    /// The setting that qBittorrent's service was started with.
    torrents_key: String,
    notify: Option<notify::Handle>,
    notify_as: Notifications,
    /// Those that are on the island.
    notes: Vec<Notification>,
    /// For the app of this one a token was asked, not for the settings.
    token_for: Option<(u32, String)>,
    calendar: Option<calendar::Handle>,
    weather: Option<weather::Handle>,
    /// For which settings it was started.
    weather_of: Option<(weather::Provider, weather::Place)>,
    weather_wanted: bool,
    /// The first day that the calendar tells about.
    days: Option<jiff::civil::Date>,
    sky: Option<weather::Weather>,
    /// The last screenshot.
    shot: Option<std::path::PathBuf>,
    /// What is copied before this is no news.
    copies_from: f64,
    services: Services,
    /// The power saving of the system is on.
    low_power: bool,
    start: Instant,
    /// When to give back what an animation has used.
    tidy_at: Option<f64>,
    error: Option<anyhow::Error>,
}

/// What the command line says. It counts more than the file.
#[derive(Default)]
pub struct Given {
    pub notch: Option<(f64, f64)>,
    pub hover: bool,
    pub simulated: bool,
    pub reverse: bool,
}

impl Given {
    /// For a display of this name and scale.
    fn options(&self, config: &Config, name: &str, scale: f64) -> Options {
        let mut config = config.clone();
        config.expand_notch_on_hover |= self.hover;
        config.natural_movement ^= self.reverse;
        let found = screen::notch()
            .filter(|_| screen::is_built_in(name))
            .map(|high| screen::logical(high, scale));
        let simulated = self.simulated || config.force_simulated_notch;
        // A notch that is there is there, whatever the settings say.
        let real = self.notch.filter(|_| !simulated).or(found);
        let bar = config.bar_height;
        let (notch, pill) = match real {
            Some((w, h)) => {
                let (x, y) = (config.notch_adjusted_width, config.notch_adjusted_height);
                ((w + x, h + y), false)
            }
            None if simulated => {
                let usual = (140., if bar > 0. { bar - 1. } else { 24. });
                (self.notch.unwrap_or(usual), false)
            }
            None => ((74., if bar > 16. { bar - 5.5 } else { 19.5 }), true),
        };
        Options {
            notch,
            real_notch: real.is_some(),
            pill,
            config,
        }
    }
}

pub fn run(given: Given, font: &str, player: Player) -> Result<()> {
    let connection = Connection::connect_to_env().context("this needs a Wayland compositor")?;
    let (globals, queue) = registry_queue_init::<Desktop>(&connection)?;
    let qh = queue.handle();
    let mut events: EventLoop<Desktop> = EventLoop::try_new()?;
    WaylandSource::new(connection.clone(), queue)
        .insert(events.handle())
        .map_err(|e| e.error)?;
    let handle = events.handle();
    follow(&handle, command::serve, |desktop: &mut Desktop, c| {
        desktop.command(c)
    })
    .context("no commands")?;
    let loaded = follow(&handle, |tell| config::start(config::path()?, tell), {
        let qh = qh.clone();
        move |desktop, loaded: Loaded| desktop.configure(loaded, &qh)
    })
    .unwrap_or_default();
    complain(&loaded);
    let config = loaded.config;
    if !player.is_demo() && config::introduction_seen().is_some_and(|f| !f.exists()) {
        open_settings(&["--introduction"], None);
    }
    let (player, services, audio) = if player.is_demo() {
        (player, Services::default(), None)
    } else {
        let programs = follow(&handle, mpris::start, |desktop, track| {
            let now = desktop.now();
            desktop.player.heard(track, now);
            desktop.send_media();
        });
        let audio = follow(&handle, audio::start, |desktop, event: audio::Event| {
            if let (Some(devices), Some(output)) = (&desktop.services.devices, &event.state.output)
            {
                devices.set_output(&output.id);
            }
            desktop.keys.heard(event);
            desktop.send_sound();
        });
        let player = programs.map_or_else(Player::none, Player::programs);
        (player, Services::start(&handle, &config), audio)
    };

    let mut desktop = Desktop {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layers: LayerShell::bind(&globals, &qh)
            .context("the compositor has no layer shell; niri has")?,
        viewporter: globals.bind(&qh, 1..=1, Silent)?,
        fractional: globals.bind(&qh, 1..=1, Silent)?,
        activation: ActivationState::bind(&globals, &qh).ok(),
        pointer: None,
        drags: DataDeviceManagerState::bind(&globals, &qh).ok(),
        drag_device: None,
        airdrop: AirDrop::default(),
        dragged: None,
        nearby: false,
        pressed: None,
        gpu: Gpu::new(&connection)?,
        painter: Painter::new(font),
        panels: Vec::new(),
        given,
        config,
        player,
        keys: Keys::new(audio),
        notices: Notices::default(),
        niri: niri::State::default(),
        copies_from: 0.,
        shot: None,
        handle,
        diary: Diary::default(),
        alarm: Alarm::new()?,
        prayers: None,
        prayers_seen: Timestamp::now(),
        prayer_gone: None,
        prayer: None,
        azan: None,
        azans: 0,
        capture: None,
        captured: capture::State::default(),
        privacy: privacy::Log::default(),
        apps: Apps::default(),
        app_services: HashMap::new(),
        torrents_key: String::new(),
        notify: None,
        notify_as: Notifications::Off,
        notes: Vec::new(),
        token_for: None,
        calendar: None,
        weather: None,
        weather_of: None,
        weather_wanted: false,
        days: None,
        sky: None,
        services,
        low_power: false,
        start: Instant::now(),
        tidy_at: None,
        error: None,
    };
    desktop.player.configure(&desktop.config, 0.);
    let bell = Generic::new(desktop.alarm.bell(), Interest::READ, Mode::Level);
    desktop
        .handle
        .insert_source(bell, |_, bell, desktop: &mut Desktop| {
            alarm::heard(bell);
            desktop.wake();
            Ok(PostAction::Continue)
        })
        .map_err(|e| e.error)?;
    desktop.nearby = desktop.config.airdrop_nearby && desktop.airdrop_tools().is_some();
    desktop.set_up_airdrop();
    desktop.set_up_calendar();
    desktop.set_up_notes();
    desktop.set_up_capture();
    desktop.set_up_apps();
    loop {
        let timeout = desktop.timeout();
        events.dispatch(timeout, &mut desktop)?;
        desktop.update(&qh);
        if let Some(e) = desktop.error.take() {
            return Err(e);
        }
    }
}

/// Sends what a thread tells to `got`. Without that service the island still works.
fn follow<T: Send + 'static, H>(
    handle: &LoopHandle<'static, Desktop>,
    start: impl FnOnce(Box<dyn Fn(T) -> bool + Send>) -> Result<H>,
    got: impl Fn(&mut Desktop, T) + 'static,
) -> Option<H> {
    let (sender, receiver) = channel::channel();
    let started = start(Box::new(move |t| sender.send(t).is_ok())).and_then(|h| {
        handle
            .insert_source(receiver, move |event, (), desktop| {
                if let channel::Event::Msg(t) = event {
                    got(desktop, t);
                }
            })
            .map_err(|e| e.error)?;
        Ok(h)
    });
    started.map_err(|e| eprintln!("{e:#}")).ok()
}

/// When to draw next without an event. Not while niri owes us a frame: it sends none while the
/// screen is dark or locked, and nothing can be drawn before.
fn wake_at(waiting: bool, pace: Pace, drawn: f64, event: Option<f64>) -> Option<f64> {
    if waiting {
        return None;
    }
    let frame = match pace {
        Pace::Every(frame) => Some(drawn + frame),
        Pace::Rests | Pace::All => None,
    };
    frame.into_iter().chain(event).min_by(f64::total_cmp)
}

/// Ended when dropped.
#[allow(dead_code, reason = "most are only kept")]
enum AppService {
    Steam(steam::Handle),
    Browsers(browser::Handle),
    Torrents(torrents::Handle),
    Obs(obs::Handle),
}

/// Ended when dropped.
#[derive(Default)]
struct Services {
    power: Option<power::Handle>,
    devices: Option<devices::Handle>,
    focus: Option<focus::Handle>,
    spectrum: Option<spectrum::Handle>,
    _niri: Option<niri::Handle>,
}

impl Services {
    fn start(handle: &LoopHandle<'static, Desktop>, config: &Config) -> Self {
        let (battery, device) = lows(config);
        follow(handle, clipboard::start, |desktop, sort| {
            if desktop.now() >= desktop.copies_from {
                desktop.show(Hud {
                    copied: sort,
                    ..Hud::new(HudKind::Copied, 1.)
                });
            }
        });
        Self {
            power: follow(
                handle,
                |tell| power::start(battery, tell),
                |desktop, event| {
                    if let power::Event::State(state) = &event {
                        // The level changes all day, and that is no reason to draw.
                        if desktop.low_power != state.low_power {
                            desktop.low_power = state.low_power;
                            desktop.send_saving();
                        }
                    }
                    if let Some(hud) = desktop.notices.power(event, lows(&desktop.config).0) {
                        desktop.show(hud);
                    }
                },
            ),
            devices: follow(
                handle,
                |tell| devices::start(device, tell),
                |desktop, event| {
                    let low = lows(&desktop.config).1;
                    if let Some(hud) = notices::device(&event, low) {
                        desktop.show(hud);
                    } else if let Some(hud) = notices::level(&event, low) {
                        desktop.each(|island| island.correct_hud(hud));
                    }
                },
            ),
            focus: follow(handle, focus::start, |desktop, event| {
                let hud = desktop.notices.focus(event);
                let on = desktop.notices.focused();
                desktop.each(|island| island.set_focus(on));
                if let Some(hud) = hud {
                    desktop.show(hud);
                }
            }),
            spectrum: follow(handle, spectrum::start, |desktop, levels| {
                desktop.each(|island| island.set_levels(levels))
            }),
            // Other compositors have no such socket, and nothing is wrong with that.
            _niri: std::env::var_os("NIRI_SOCKET").and_then(|_| {
                follow(handle, niri::start, |desktop, event| match event {
                    niri::Event::State(state) => {
                        desktop.niri = state;
                        desktop.send_niri();
                        desktop.send_apps();
                    }
                    niri::Event::News(news) => desktop.news(&news),
                })
            }),
        }
    }
}

/// From these parts on the battery of the computer and those of devices are low.
fn lows(c: &Config) -> (f64, f64) {
    (
        c.low_battery_threshold / 100.,
        c.low_connect_battery_threshold / 100.,
    )
}

fn complain(loaded: &Loaded) {
    for problem in &loaded.problems {
        eprintln!("{problem}");
    }
}

/// With the program that keeps it after this one has lost the focus.
fn copy(text: &str) {
    copy_as(text.to_owned(), &[]);
}

fn copy_as(text: String, arguments: &'static [&'static str]) {
    std::thread::spawn(move || {
        use std::io::Write;
        let done = std::process::Command::new("wl-copy")
            .args(arguments)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                if let Some(mut input) = child.stdin.take() {
                    input.write_all(text.as_bytes())?;
                }
                child.wait()
            });
        if let Err(e) = done {
            eprintln!("wl-copy: {e}");
        }
    });
}

/// `token` lets its window come to the front.
fn open_settings(arguments: &[&str], token: Option<String>) {
    const NAME: &str = "linux-island-settings";
    let program = std::env::var_os("LINUX_ISLAND_SETTINGS")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let beside = std::env::current_exe().ok()?.with_file_name(NAME);
            beside.exists().then_some(beside)
        })
        .unwrap_or_else(|| NAME.into());
    let mut command = std::process::Command::new(&program);
    command.args(arguments).stdin(std::process::Stdio::null());
    if let Some(token) = token {
        command.env("XDG_ACTIVATION_TOKEN", token);
    }
    match command.spawn() {
        // Someone has to take note of its end.
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => eprintln!("{}: {e}", program.display()),
    }
}

impl Desktop {
    fn configure(&mut self, loaded: Loaded, qh: &QueueHandle<Self>) {
        complain(&loaded);
        self.config = loaded.config;
        let (battery, device) = lows(&self.config);
        if let Some(power) = &self.services.power {
            power.set_threshold(battery);
        }
        if let Some(devices) = &self.services.devices {
            devices.set_threshold(device);
        }
        let now = self.now();
        if self.player.configure(&self.config, now) {
            self.send_media();
        }
        self.place_islands(qh);
        self.send_options();
        self.send_saving();
        if !self.config.enable_airdrop {
            self.airdrop.stop();
        }
        self.nearby = self.config.airdrop_nearby && self.airdrop_tools().is_some();
        self.set_up_airdrop();
        self.set_up_calendar();
        self.set_up_notes();
        self.set_up_capture();
        self.set_up_apps();
        if let Some((_, azan)) = &self.azan {
            azan.set_volume(self.config.azan_volume);
        }
        if !self.config.enable_azan || !self.config.enable_prayer_times {
            self.end_azan();
        }
    }

    /// Starts and ends the calendar and the weather, as the settings want it.
    fn set_up_calendar(&mut self) {
        if self.player.is_demo() {
            return;
        }
        let c = &self.config;
        self.diary.configure(c);
        self.prayers = prayer::chosen(c);
        let weather =
            weather::chosen(c).filter(|_| c.enable_calendar && c.show_weather_on_empty_day);
        if !self.config.enable_calendar {
            self.calendar = None;
            self.diary.set_events(Vec::new(), Timestamp::now());
        } else if self.calendar.is_none() {
            let (from, days) = calendar::usual_days(Zoned::now().date());
            self.calendar = follow(
                &self.handle,
                |tell| calendar::start(from, days, tell),
                |desktop, state: calendar::State| {
                    desktop.diary.set_events(state.events, Timestamp::now());
                    desktop.send_events();
                },
            );
        }
        if weather != self.weather_of {
            self.weather_of.clone_from(&weather);
            self.weather_wanted = false;
            self.sky = None;
            self.weather = weather.and_then(|(provider, place)| {
                follow(
                    &self.handle,
                    |tell| weather::start(provider, place, tell),
                    |desktop, update| {
                        match update {
                            weather::Update::Weather(w) => desktop.sky = Some(w),
                            weather::Update::Expired => desktop.sky = None,
                            weather::Update::Problem(p) => eprintln!("{}", p.text()),
                        }
                        desktop.send_sky();
                    },
                )
            });
            self.send_sky();
        }
        self.send_events();
    }

    fn send_sky(&mut self) {
        let sky = self.sky.as_ref().map(|w| Sky {
            condition: w.condition,
            day: w.is_day(std::time::SystemTime::now()),
        });
        self.each(|island| island.agenda.set_sky(sky));
    }

    fn send_events(&mut self) {
        let items = self.diary.items(&self.config);
        self.each(|island| island.agenda.set_events(items.clone()));
        self.look_into_diary();
    }

    /// What the calendar means now.
    fn look_into_diary(&mut self) {
        let now = Timestamp::now();
        let step = self.diary.step(now);
        let c = &self.config;
        let zone = TimeZone::system();
        let prayers = self.prayers.as_ref();
        let wake = step.wake.filter(|_| c.enable_calendar);
        let wake = wake
            .into_iter()
            .chain(prayers.and_then(|p| prayer::next_change(now, p, &zone)));
        // Not a moment too early, or it would be asked for again.
        let soon = jiff::SignedDuration::from_millis(1);
        self.alarm.set(wake.min().map(|at| at + soon));
        let began = prayers.and_then(|p| prayer::news(self.prayers_seen, now, p, &zone));
        self.prayers_seen = now;
        let prayer = prayers
            .and_then(|p| prayer::activity(now, p, &zone))
            .filter(|a| self.prayer_gone != Some((a.at, a.begun)));
        self.prayer = prayer.map(|a| (a.at, a.begun));
        let prayer = prayer.map(|a| agenda::Live {
            item: Arc::new(agenda::Item {
                id: String::new(),
                calendar: String::new(),
                color: PRAYER,
                kind: calendar::Kind::Prayer,
                title: i18n::with(a.prayer.key(a.at, &zone), None),
                start: a.at,
                end: a.at,
                all_day: false,
                place: String::new(),
                meeting: None,
            }),
            running: false,
            left: a.left,
            progress: a.progress,
        });
        let calls = began
            .map(|(prayer, _)| prayer)
            .filter(|p| azan::wanted(c, *p).is_some())
            .filter(|_| c.allow_azan_when_focused || !self.notices.focused());
        if began.is_some() && calls.is_none() && c.play_sound_on_prayer && !self.notices.focused() {
            sound::play(sound::Sound::Event);
        }
        let live = prayer.or(step.live);
        let peeks = began.is_some() && live.is_some()
            || c.enable_calendar_quick_peek
                && match step.news {
                    Some(calendar::News::Soon) => c.before_event_starts,
                    Some(calendar::News::Starts) => c.when_event_is_starting,
                    None => false,
                };
        if step.news == Some(calendar::News::Starts) && c.play_sound_on_calendar_event {
            sound::play(sound::Sound::Event);
        } else if step.chime && c.enable_calendar {
            sound::play(sound::Sound::Chime);
        }
        if let Some(way) = step.leave {
            if c.play_sound_on_time_to_leave {
                sound::play(sound::Sound::TimeToLeave);
            }
            self.show(Hud {
                icon: Some(Icon::Walk),
                ..Hud::new(HudKind::Leave, way)
            });
        }
        self.each(|island| {
            match &live {
                Some(live) => {
                    let music = island.plays();
                    island.agenda.set_live(Some(live.clone()), music);
                }
                None => island.agenda.end_live(),
            }
            if peeks {
                island.peek();
            }
        });
        self.send_sky();
        if let Some(prayer) = calls {
            self.call_to_prayer(prayer);
        }
    }

    fn call_to_prayer(&mut self, prayer: Prayer) {
        let c = &self.config;
        let Some(voice) = azan::wanted(c, prayer) else {
            return;
        };
        let (file, volume) = (azan::file(c, prayer, voice), c.azan_volume);
        self.azans += 1;
        let number = self.azans;
        let azan = follow(
            &self.handle,
            |over| {
                azan::start(file, volume, move || {
                    over(());
                })
            },
            move |desktop, ()| {
                // Not that of one which was stopped for another.
                if desktop.azan.as_ref().is_some_and(|(n, _)| *n == number) {
                    desktop.end_azan();
                }
            },
        );
        if azan.is_some() && self.config.pause_media_on_azan {
            self.player.hush();
        }
        self.azan = azan.map(|azan| (number, azan));
    }

    /// Someone wants to hear something else. The player then does what its button says.
    fn stop_azan_for(&mut self, pressed: Control) {
        if pressed == Control::PlayPause && self.azan.take().is_some() {
            self.player.unhush(false);
        }
    }

    /// Also when it has ended by itself. `false` if there is none.
    fn end_azan(&mut self) -> bool {
        let some = self.azan.take().is_some();
        if some {
            self.player.unhush(self.config.resume_media_after_azan);
        }
        some
    }

    /// It is time to look into the calendar again.
    fn wake(&mut self) {
        if let Some(calendar) = &self.calendar {
            let (from, days) = calendar::usual_days(Zoned::now().date());
            if self.days != Some(from) {
                self.days = Some(from);
                calendar.show(from, days);
            }
        }
        self.look_into_diary();
    }

    fn set_up_capture(&mut self) {
        let c = &self.config;
        let any = c.show_microphone_use || c.show_camera_use || c.show_screen_recording;
        let wanted = any && !self.player.is_demo();
        if !wanted {
            self.capture = None;
            self.captured = capture::State::default();
        } else if self.capture.is_none() {
            self.privacy.starts(Timestamp::now());
            self.capture = follow(&self.handle, capture::start, |desktop, state| {
                desktop.captured = state;
                desktop.send_niri();
            });
        }
        self.send_niri();
    }

    /// Starts the services of the other programs that the user wants to see, and ends the others.
    fn set_up_apps(&mut self) {
        let wanted: Vec<bool> = APPS
            .iter()
            .map(|app| {
                let some = app.events.iter().any(|e| self.config.app_event(app.id, e));
                some && !self.player.is_demo()
            })
            .collect();
        if self.torrents_key != self.config.qbittorrent_key_file {
            self.torrents_key
                .clone_from(&self.config.qbittorrent_key_file);
            self.app_services.remove("qbittorrent");
        }
        for (app, wanted) in APPS.iter().zip(wanted) {
            if !wanted {
                self.app_services.remove(app.id);
                self.apps.forget(app.id);
            } else if !self.app_services.contains_key(app.id) {
                let handle = &self.handle;
                let service = match app.id {
                    "steam" => follow(handle, steam::start, |desktop, event| {
                        desktop.hear_app(News::Steam(event));
                    })
                    .map(AppService::Steam),
                    "browsers" => follow(handle, browser::start, |desktop, event| {
                        desktop.hear_app(News::Browser(event));
                    })
                    .map(AppService::Browsers),
                    "qbittorrent" => {
                        let key = self.config.qbittorrent_key_file.trim();
                        let key = (!key.is_empty()).then(|| config::at_home(key));
                        let start = |changed| torrents::start(key, changed);
                        follow(handle, start, |desktop, event| {
                            desktop.hear_app(News::Torrents(event));
                        })
                        .map(AppService::Torrents)
                    }
                    _ => follow(handle, obs::start, |desktop, event| {
                        desktop.hear_app(News::Obs(event));
                    })
                    .map(AppService::Obs),
                };
                if let Some(service) = service {
                    self.app_services.insert(app.id, service);
                }
            }
        }
        self.send_apps();
    }

    fn hear_app(&mut self, news: News) {
        let window = self.niri.focused.as_ref().map(|w| w.app_id.as_str());
        let quiet = self.gaming() && !self.config.allow_notifications_when_gaming;
        if let Some(card) = self.apps.hear(news, &self.config, window)
            && !quiet
        {
            let stays = self.config.notification_duration;
            self.each(|island| island.show_card(card.clone(), stays));
        }
        self.send_apps();
    }

    /// The user plays now. One whose window is somewhere behind does not count.
    fn gaming(&self) -> bool {
        self.niri.focused.as_ref().is_some_and(|w| w.game)
    }

    fn send_apps(&mut self) {
        let now = self.now();
        let window = self.niri.focused.as_ref().map(|w| w.app_id.as_str());
        let (card, first) = match self.airdrop.card() {
            Some((card, true)) => (Some(card), true),
            // It only waits, so what goes on comes first.
            Some((card, false)) => match self.apps.running(&self.config, window, now) {
                (None, _) => (Some(card), false),
                other => other,
            },
            None => self.apps.running(&self.config, window, now),
        };
        self.each(|island| island.set_download(card.clone(), first));
    }

    fn hear_airdrop(&mut self, thread: u64, event: airdrop::Event) {
        if matches!(event, airdrop::Event::Read) {
            self.end_drag();
        }
        let arrived = self.airdrop.hears_files(thread, &event);
        if self.config.copy_airdrop
            && let Some(files) = arrived
        {
            copy_as(shots::addresses(files), &["--type", "text/uri-list"]);
            // The card says it.
            self.copies_from = self.now() + 1.;
        }
        self.airdrop.copies = self.config.copy_airdrop;
        let news = self.airdrop.hear(thread, event);
        self.send_apps();
        if news && let Some((card, _)) = self.airdrop.card() {
            let stays = self.config.notification_duration;
            self.each(|island| island.show_card(card.clone(), stays));
        }
    }

    fn act_on_airdrop(&mut self, button: Option<usize>) {
        let card = self.panels.iter().find_map(|p| p.island.shown_card());
        match card.and_then(|card| self.airdrop.press(card, button)) {
            Some(airdrop::Act::Open(path)) => shots::open(&path),
            Some(airdrop::Act::ShowFile(path)) => shots::show(path),
            Some(airdrop::Act::Close) => {}
            None => return,
        }
        self.each(Island::close);
        self.send_apps();
    }

    /// Receives all the time, if the settings want it. One that the user has stopped stays so.
    fn set_up_airdrop(&mut self) {
        let always = self.config.airdrop_always && self.airdrop_tools().is_some();
        if always == self.airdrop.always {
            return;
        }
        self.airdrop.always = always;
        self.airdrop.stop_receiving();
        if always {
            self.start_receiving();
        }
        self.send_apps();
    }

    /// Lets others send something for a while, or ends that. What is always on is only shown.
    fn switch_receiving(&mut self) {
        if !self.airdrop.is_receiving() {
            self.start_receiving();
        } else if !self.airdrop.always {
            self.airdrop.stop_receiving();
            self.send_apps();
        }
        if self.airdrop.always
            && let Some(card) = self.airdrop.status()
        {
            let stays = self.config.notification_duration;
            self.each(|island| island.show_card(card.clone(), stays));
        }
    }

    fn start_receiving(&mut self) {
        let Some(tools) = self.airdrop_tools() else {
            eprintln!("{}", tr!("airdrop-not-installed"));
            return;
        };
        let always = self.airdrop.always;
        let thread = self.airdrop.next();
        let handle = follow(
            &self.handle,
            |tell| airdrop::receive(tools, always, tell),
            move |desktop, event| desktop.hear_airdrop(thread, event),
        );
        if let Some(handle) = handle {
            self.airdrop.receives(thread, handle);
            self.send_apps();
        }
    }

    fn airdrop_tools(&self) -> Option<airdrop::Tools> {
        let wanted = self.config.enable_airdrop && !self.player.is_demo();
        wanted.then(airdrop::tools).flatten()
    }

    fn drag_offer(&self) -> Option<DragOffer> {
        self.drag_device.as_ref()?.data().drag_offer()
    }

    /// On the island it can be dropped, and beside it nothing happens to it.
    fn drag_to(&mut self, (x, y): (f64, f64)) {
        let (Some(offer), Some((kind, was_on))) = (self.drag_offer(), self.dragged.clone()) else {
            return;
        };
        let at = (x - f64::from(SURFACE.0) / 2., y);
        let on = self
            .panel(&offer.surface)
            .is_some_and(|p| p.island.is_on(at));
        if was_on == Some(on) {
            return;
        }
        self.airdrop.held = on;
        self.airdrop.near = !on && self.nearby;
        self.dragged = Some((kind.clone(), Some(on)));
        offer.accept_mime_type(offer.serial, on.then_some(kind));
        // Never a move: the file stays where it is.
        let action = if on {
            DndAction::Copy
        } else {
            DndAction::empty()
        };
        offer.set_actions(action, action);
        self.send_apps();
        if on {
            let hints = self.config.airdrop_hint;
            self.hold_airdrop(if hints { HINT } else { 0. });
        } else {
            if was_on == Some(true) {
                self.each(Island::close);
            }
            self.each_dragged(Island::come_near);
        }
    }

    fn hold_airdrop(&mut self, delay: f64) {
        if let Some((card, _)) = self.airdrop.card() {
            self.each_dragged(|island| island.hold(card.clone(), delay));
        }
    }

    /// The island to which something is dragged.
    fn each_dragged(&mut self, mut change: impl FnMut(&mut Island)) {
        let now = self.now();
        let surface = self.drag_offer().map(|o| o.surface);
        if let Some(p) = surface.and_then(|s| self.panel(&s)) {
            // Delays count from now, not from the last frame.
            p.island.now = p.island.now.max(now - SLOW_FRAME / 4.);
            p.dirty = true;
            change(&mut p.island);
        }
    }

    /// The other program can forget what it has dragged.
    fn end_drag(&self) {
        if let Some(offer) = self.drag_offer().filter(|o| o.dropped) {
            // Without an action that is a mistake of ours, and niri would end the connection.
            if offer.selected_action == DndAction::Copy {
                offer.finish();
            }
            offer.destroy();
        }
    }

    fn act_on_app(&mut self, button: Option<usize>) {
        let card = self.panels.iter().find_map(|p| p.island.shown_card());
        match card.and_then(|card| self.apps.press(card, button)) {
            Some(Act::Open(path)) => shots::open(&path),
            Some(Act::ShowFile(path)) => shots::show(path),
            Some(Act::Address(address)) => shots::open(address.as_ref()),
            Some(Act::Raise(ids)) => {
                raise::window(ids.into_iter().map(str::to_owned).collect(), Vec::new());
            }
            Some(Act::Obs(command)) => {
                if let Some(AppService::Obs(obs)) = self.app_services.get("obs") {
                    obs.send(command);
                }
                // To see what it did.
                return;
            }
            None => {}
        }
        self.each(Island::close);
    }

    fn set_up_notes(&mut self) {
        let wanted = self.config.notifications;
        if self.player.is_demo() || wanted == self.notify_as {
            return;
        }
        self.notify_as = wanted;
        // The name has to be free before it can be taken again.
        self.notify = None;
        for note in std::mem::take(&mut self.notes) {
            self.each(|island| island.take_card(notes::card_id(note.id)));
        }
        let mode = match wanted {
            Notifications::Off => return,
            Notifications::Mirror => notify::Mode::Mirror,
            Notifications::Server => notify::Mode::Server,
        };
        self.notify = follow(
            &self.handle,
            |tell| notify::start(mode, tell),
            |desktop, event| desktop.heard_note(event),
        );
    }

    fn heard_note(&mut self, event: notify::Event) {
        match event {
            notify::Event::State(notify::State::Waiting(server)) => {
                eprintln!("{server} shows the notifications, so the island does not");
            }
            notify::Event::State(_) => {}
            notify::Event::Shown(note) | notify::Event::Replaced(note) => {
                self.notes.retain(|n| n.id != note.id);
                // noctalia does not tell when it changes.
                if let Some(focus) = &self.services.focus {
                    focus.check();
                }
                let (focused, gaming) = (self.notices.focused(), self.gaming());
                if notes::wanted(&note, &self.config, focused, gaming)
                    && let Some(panel) = self.panels.first()
                {
                    let (wide, _) = panel.island.expanded_size();
                    let painter = &self.painter;
                    let count = |text: &str, most, wide| painter.count_lines(text, most, wide);
                    let card = notes::card(&note, wide, count);
                    let stays = notes::stays(&note, &self.config);
                    self.each(|island| island.show_card(card.clone(), stays));
                }
                self.notes.push(note);
                self.sweep_notes();
            }
            notify::Event::Closed { id, .. } => {
                self.notes.retain(|n| n.id != id);
                self.each(|island| island.take_card(notes::card_id(id)));
            }
        }
    }

    /// Those that are on no island any more are done.
    fn sweep_notes(&mut self) {
        let panels = &self.panels;
        let notify = &self.notify;
        self.notes.retain(|n| {
            let id = notes::card_id(n.id);
            let held = panels.iter().any(|p| p.island.holds_card(id));
            if let Some(notify) = notify.as_ref().filter(|_| !held) {
                notify.close(n.id, Reason::Expired);
            }
            held
        });
    }

    /// A button of the notification, or a click on itself.
    fn act_on_note(&mut self, button: Option<usize>, qh: &QueueHandle<Self>) {
        let shown = self.panels.iter().find_map(|p| p.island.shown_card());
        let id = shown.and_then(notes::note_id);
        let Some(i) = self.notes.iter().position(|n| Some(n.id) == id) else {
            return;
        };
        let note = self.notes.remove(i);
        let key = match button {
            Some(i) => notes::buttons(&note).nth(i).map(|(key, _)| key.clone()),
            None => note.default_action.then(|| "default".to_owned()),
        };
        match key {
            // The app can only raise its window itself with a token, and it gets none in a mirror.
            Some(key) if self.notify_as == Notifications::Server => {
                self.token_for = Some((note.id, key));
                if !self.ask_for_token(qh) {
                    self.invoke(None);
                }
            }
            Some(key) => {
                self.token_for = Some((note.id, key));
                self.invoke(None);
            }
            None => {
                if let Some(notify) = &self.notify {
                    notify.close(note.id, Reason::Dismissed);
                }
            }
        }
        if button.is_none() {
            raise::window(
                note.app_id.into_iter().collect(),
                note.pid.into_iter().chain(note.parents).collect(),
            );
        }
        self.each(Island::close);
    }

    /// Tells the app that waits for it.
    fn invoke(&mut self, token: Option<String>) {
        if let (Some((id, key)), Some(notify)) = (self.token_for.take(), &self.notify) {
            notify.invoke(id, &key, token);
        }
    }

    /// Opens what was clicked in the calendar.
    fn act_on_calendar(&self, action: &agenda::Action) {
        match action {
            agenda::Action::Event(id) => {
                if let Some(event) = self.diary.event(id) {
                    event.open();
                }
            }
            agenda::Action::Join(meeting) => meeting.open(),
            agenda::Action::Day(day) => calendar::open_day(*day),
            agenda::Action::Weather => open_settings(&["--page", "calendar"], None),
        }
    }

    /// Opens the settings as soon as niri says that their window may come to the front.
    fn settings(&self, qh: &QueueHandle<Self>) {
        if !self.ask_for_token(qh) {
            open_settings(&[], None);
        }
    }

    /// For a program to come to the front. It comes later, to `new_token`.
    fn ask_for_token(&self, qh: &QueueHandle<Self>) -> bool {
        let seat = self.seats.seats().next();
        match (&self.activation, seat, &self.pressed) {
            (Some(activation), Some(seat), Some((surface, serial))) => {
                activation.request_token(
                    qh,
                    RequestData {
                        app_id: None,
                        seat_and_serial: Some((seat, *serial)),
                        surface: Some(surface.clone()),
                        udata: (),
                    },
                );
                true
            }
            _ => false,
        }
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn command(&mut self, command: Command) {
        let now = self.now();
        if let Command::Key(key) = command {
            let Some(hud) = self.keys.press(key) else {
                return;
            };
            crate::lock::tell(hud);
            self.show(hud);
            return;
        }
        if let Command::Player(c) = command {
            self.stop_azan_for(c);
            self.player.act(Action::Press(c), now);
            self.send_media();
        }
        match command {
            Command::AirDrop => self.switch_receiving(),
            Command::Azan(prayer) => self.call_to_prayer(prayer),
            Command::StopAzan => drop(self.end_azan()),
            _ => {}
        }
        if let (Command::Focus, Some(focus)) = (command, &self.services.focus) {
            focus.switched();
            crate::lock::tell_focus();
        }
        self.each(|island| match command {
            Command::Open => island.open(),
            Command::Close => island.close(),
            Command::Toggle if island.is_open() => island.close(),
            Command::Toggle => island.open(),
            Command::Peek => island.peek(),
            Command::Hud(hud) => island.show_hud(hud),
            Command::Player(_)
            | Command::Key(_)
            | Command::Focus
            | Command::AirDrop
            | Command::Azan(_)
            | Command::StopAzan => {}
        });
    }

    fn show(&mut self, hud: Hud) {
        if !self.notices.wanted(&self.config, hud) {
            return;
        }
        let c = &self.config;
        if hud.kind == HudKind::LowBattery && c.play_sound_on_low_battery
            || hud.kind == HudKind::LowHeadphones && c.play_sound_on_low_connect_battery
        {
            sound::play(sound::Sound::LowBattery);
        }
        self.each(|island| island.show_hud(hud));
    }

    fn news(&mut self, news: &niri::News) {
        match news {
            niri::News::Workspace {
                output,
                index,
                name,
                count,
                active,
                occupied,
            } => {
                let number = index.to_string();
                let hud = Hud {
                    word: name.as_deref().unwrap_or(&number).into(),
                    place: Place {
                        at: *active as u8,
                        count: (*count).min(32) as u8,
                        used: (0..32)
                            .filter(|i| occupied.get(*i) == Some(&true))
                            .fold(0, |used, i| used | 1 << i),
                    },
                    ..Hud::new(HudKind::Workspace, *active as f64)
                };
                if self.notices.wanted(&self.config, hud) {
                    self.each_named(|island, name| {
                        if name == output {
                            island.show_hud(hud);
                        }
                    });
                }
            }
            niri::News::Layout { short, .. } => self.show(Hud {
                word: short.as_str().into(),
                ..Hud::new(HudKind::Layout, 1.)
            }),
            niri::News::Screenshot { path } => {
                // niri also copies it.
                self.copies_from = self.now() + 1.;
                let hud = Hud::new(HudKind::Screenshot, 1.);
                let wanted = self.notices.wanted(&self.config, hud);
                let Some(path) = path.clone().filter(|_| wanted) else {
                    // It is only in the clipboard.
                    self.show(hud);
                    return;
                };
                self.shot = Some(path.clone());
                follow(
                    &self.handle,
                    |tell| {
                        std::thread::spawn(move || tell(shots::card(&path)));
                        Ok(())
                    },
                    move |desktop, card| {
                        let card = card.map_err(|e| eprintln!("{e:#}")).ok();
                        desktop.each(|island| island.offer.clone_from(&card));
                        desktop.show(hud);
                    },
                );
            }
        }
    }

    /// A button of a card, or the card itself.
    fn act_on_card(&mut self, sort: card::Sort, button: Option<usize>, qh: &QueueHandle<Self>) {
        match sort {
            card::Sort::Screenshot => {
                let Some(path) = self.shot.clone() else {
                    return;
                };
                match button.and_then(|i| shots::BUTTONS.get(i)) {
                    Some(card::Sign::Copy) => {
                        self.copies_from = self.now() + 1.5;
                        match shots::copy(&path) {
                            Ok(()) => self.each(|island| island.card_did(button.unwrap_or(0))),
                            Err(e) => eprintln!("{e:#}"),
                        }
                        return;
                    }
                    Some(card::Sign::Edit) => shots::edit(&path, &self.config.screenshot_editor),
                    Some(card::Sign::Folder) => shots::show(path),
                    Some(card::Sign::Trash) => {
                        if let Err(e) = shots::discard(&path) {
                            eprintln!("{e:#}");
                        }
                    }
                    None => shots::open(&path),
                }
                self.each(Island::close);
            }
            card::Sort::App(_) => self.act_on_app(button),
            card::Sort::Note => self.act_on_note(button, qh),
            card::Sort::AirDrop => self.act_on_airdrop(button),
            // Its rows are windows.
            card::Sort::Privacy => {}
        }
    }

    /// Keeps the list of who uses what.
    fn look_who_records(&mut self) -> Option<card::Card> {
        let (now, c) = (Timestamp::now(), &self.config);
        let of = |users: &[capture::User]| users.iter().map(Using::of).collect();
        let casts = self.niri.casts.iter().map(|cast| Using {
            key: cast.id.to_string(),
            user: self
                .captured
                .screen
                .get(&cast.id)
                .cloned()
                .unwrap_or_default(),
            part: cast.part,
        });
        for (sensor, shown, users) in [
            (
                Sensor::Microphone,
                c.show_microphone_use,
                of(&self.captured.microphone),
            ),
            (Sensor::Camera, c.show_camera_use, of(&self.captured.camera)),
            (Sensor::Screen, c.show_screen_recording, casts.collect()),
        ] {
            if shown {
                self.privacy.follow(sensor, users, now);
            } else {
                self.privacy.forget(sensor);
            }
        }
        if let Some(capture) = &self.capture {
            let cast = |c: &niri::Cast| capture::Cast {
                id: c.id,
                process: c.process,
                node: c.node,
            };
            capture.casts(self.niri.casts.iter().map(cast).collect());
        }
        let (customs, zone) = (agenda::Customs::here(), jiff::tz::TimeZone::system());
        self.privacy.card(now, customs, &zone)
    }

    /// What the windows and recordings of niri mean for each island.
    fn send_niri(&mut self) {
        let privacy = self.look_who_records();
        let live = Live {
            microphone: !self.captured.microphone.is_empty() && self.config.show_microphone_use,
            camera: !self.captured.camera.is_empty() && self.config.show_camera_use,
            screen: !self.niri.casts.is_empty() && self.config.show_screen_recording,
        };
        let track = self.player.track();
        for p in &mut self.panels {
            let options = &p.island.options;
            let shape = match (options.real_notch, options.pill) {
                (true, _) => niri::Shape::Notch,
                (_, true) => niri::Shape::Pill,
                _ => niri::Shape::Simulated,
            };
            let hidden = niri::hidden(&self.niri, &self.config, &p.name, shape, track, false);
            p.island.hide(hidden);
            p.island.set_live(live);
            p.island.set_privacy(privacy.clone());
            p.dirty = true;
        }
    }

    /// Do something with the island of each display, now.
    fn each(&mut self, act: impl Fn(&mut Island)) {
        self.each_named(|island, _| act(island));
    }

    fn each_named(&mut self, act: impl Fn(&mut Island, &str)) {
        let now = self.now();
        for p in &mut self.panels {
            p.island.now = p.island.now.max(now - SLOW_FRAME / 4.);
            p.island.agenda.set_clock(p.island.now, Timestamp::now());
            act(&mut p.island, &p.name);
            p.dirty = true;
        }
    }

    /// The island of each display has its own size.
    fn send_options(&mut self) {
        for i in 0..self.panels.len() {
            self.fit(i);
        }
        self.send_niri();
    }

    /// Whether to draw less, so that the battery lasts longer.
    const fn saving(&self) -> bool {
        self.low_power && self.config.save_in_low_power_mode
    }

    fn send_saving(&mut self) {
        let saving = self.saving();
        self.each(|island| island.save_power(saving));
    }

    fn fit(&mut self, i: usize) {
        let now = self.now();
        let p = &mut self.panels[i];
        let scale = f64::from(p.scale) / 120.;
        let options = self.given.options(&self.config, &p.name, scale);
        p.island.now = p.island.now.max(now - SLOW_FRAME / 4.);
        p.island.set_options(options);
        p.dirty = true;
    }

    fn send_sound(&mut self) {
        let sound = self.keys.sound();
        self.each(|island| island.set_sound(sound));
    }

    fn act(&mut self, action: Action, now: f64, qh: &QueueHandle<Self>) {
        match action {
            Action::Settings => self.settings(qh),
            Action::Card(sort, button) => self.act_on_card(sort, button, qh),
            Action::CardGone(_) => self.sweep_notes(),
            Action::Window(process) => {
                let parents = std::iter::successors(Some(process), |p| notify::parent(*p));
                raise::window(Vec::new(), parents.take(8).collect());
                self.each(Island::close);
            }
            Action::DismissEvent => {
                self.end_azan();
                match self.prayer {
                    Some(_) => self.prayer_gone = self.prayer,
                    None => self.diary.dismiss(),
                }
                self.look_into_diary();
            }
            Action::UndoEvent => {
                if self.prayer_gone.take().is_none() {
                    self.diary.undo();
                }
                self.look_into_diary();
            }
            Action::Volume(volume) => {
                self.keys.set_volume(volume);
                self.send_sound();
            }
            Action::Remaining(on) => {
                self.config.show_remaining_time = on;
                self.send_options();
                // One from NixOS cannot be changed. Then it holds until the next start.
                let saved =
                    config::path().and_then(|p| config::save(&p, "show_remaining_time", on.into()));
                if let Err(e) = saved {
                    eprintln!("{e:#}");
                }
            }
            Action::Press(Control::Action)
                if self.config.control_choice == ControlChoice::CopyLink =>
            {
                if let Some(link) = self.player.link() {
                    copy(link);
                    // Its button shows that.
                    self.copies_from = now + 1.5;
                }
            }
            _ => {
                if let Action::Press(c) = action {
                    self.stop_azan_for(c);
                }
                self.player.act(action, now);
            }
        }
    }

    fn send_media(&mut self) {
        let media = self.player.media();
        self.each(|island| island.set_media(media.clone()));
        // The program that plays may be the one in front.
        self.send_niri();
    }

    /// Until something happens without an event.
    fn timeout(&self) -> Option<Duration> {
        let now = self.now();
        self.panels
            .iter()
            .filter(|p| p.target.is_some())
            .filter_map(|p| wake_at(p.waiting, p.pace, p.drawn, p.island.next_event()))
            .chain(self.tidy_at)
            .min_by(f64::total_cmp)
            .map(|t| Duration::from_secs_f64((t - now).max(0.)))
    }

    /// Draw what has changed, if niri wants a frame.
    fn update(&mut self, qh: &QueueHandle<Self>) {
        let now = self.now();
        if self.player.tick(now) {
            self.send_media();
        }
        if self.tidy_at.take_if(|t| *t <= now).is_some() {
            self.gpu.tidy();
        }
        let wanted = self.panels.iter().any(|p| p.island.agenda.wants_weather());
        if wanted != self.weather_wanted
            && let Some(weather) = &self.weather
        {
            self.weather_wanted = wanted;
            weather.want(wanted.then_some(weather::EMPTY_DAY_AGE));
        }
        let mut asked = Vec::new();
        let mut actions = Vec::new();
        for i in 0..self.panels.len() {
            actions.append(&mut self.panels[i].island.take_actions());
            asked.append(&mut self.panels[i].island.agenda.take_actions());
            let p = &self.panels[i];
            let event = p.island.next_event().is_some_and(|t| t <= now);
            let due = p.dirty || event || p.pace.is_due(p.drawn, now);
            if due
                && !p.waiting
                && p.target.is_some()
                && let Err(e) = self.draw(i, qh, now)
            {
                self.error = Some(e);
            }
        }
        if let Some(spectrum) = &self.services.spectrum {
            spectrum.listen(self.panels.iter().any(|p| p.island.listens()));
        }
        for action in asked {
            self.act_on_calendar(&action);
        }
        if !actions.is_empty() {
            for a in actions {
                self.act(a, now, qh);
            }
            self.send_media();
            self.update(qh);
        }
    }

    fn draw(&mut self, i: usize, qh: &QueueHandle<Self>, now: f64) -> Result<()> {
        let saving = self.saving();
        let p = &mut self.panels[i];
        // After a rest time starts again, or the first step would be as long as the rest.
        if p.pace != Pace::All {
            p.island.now = p.island.now.max(now - SLOW_FRAME / 4.);
        }
        p.island
            .agenda
            .set_clock(now.max(p.island.now), Timestamp::now());
        let mut motion = p.island.advance(now);
        if motion == Motion::Full {
            self.tidy_at = Some(now + KEPT);
        } else if p.scrolls {
            motion = Motion::Runs;
        }
        p.pace = Pace::of(motion, saving);
        p.drawn = now;
        p.dirty = false;

        let place = |r: Rect| {
            [
                (f64::from(SURFACE.0) / 2. + r.x).floor() as i32,
                0,
                r.w.ceil() as i32,
                (r.y + r.h).ceil() as i32,
            ]
        };
        p.island.look_around(self.nearby);
        let live = p.island.live_input().map(place);
        let island = p.island.around().unwrap_or_else(|| p.island.input());
        let [left, right, below] = p.island.edges().map_or([[0; 4]; 3], |edges| {
            edges.map(|r| {
                let [x, _, w, bottom] = place(r);
                let y = r.y.floor() as i32;
                [x, y, w, bottom - y]
            })
        });
        let input = [place(island), live.unwrap_or_default(), left, right, below];
        let surface = p.layer.wl_surface();
        if input != p.input {
            p.input = input;
            let region = Region::new(&self.compositor)?;
            for [x, y, w, h] in input {
                region.add(x, y, w, h);
            }
            surface.set_input_region(Some(region.wl_region()));
        }
        if p.pace == Pace::All {
            surface.frame(qh, FrameCallbackData(surface.clone()));
            p.waiting = true;
        }

        let scale = p.scale as f32 / 120.;
        let size = (
            (SURFACE.0 as f32 * scale).round() as i32,
            (SURFACE.1 as f32 * scale).round() as i32,
        );
        let target = p.target.as_mut().context("no target")?;
        let (island, painter) = (&p.island, &mut self.painter);
        let scrolls = &mut p.scrolls;
        self.gpu.frame(target, size, |canvas| {
            canvas.scale((scale, scale));
            canvas.translate((SURFACE.0 as f32 / 2., 0.));
            *scrolls = painter.draw(canvas, island);
        })
    }

    fn panel(&mut self, surface: &WlSurface) -> Option<&mut Panel> {
        self.panels
            .iter_mut()
            .find(|p| p.layer.wl_surface() == surface)
    }

    fn remove(&mut self, gone: impl Fn(&Panel) -> bool) {
        while let Some(i) = self.panels.iter().position(&gone) {
            let mut p = self.panels.swap_remove(i);
            if let Some(t) = p.target.take() {
                self.gpu.remove(t);
            }
            p.viewport.destroy();
            p.fractional.destroy();
        }
    }
}

impl OutputHandler for Desktop {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: WlOutput) {
        self.place_islands(qh);
    }

    fn update_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: WlOutput) {
        self.place_islands(qh);
    }

    fn output_destroyed(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: WlOutput) {
        self.remove(|p| p.output == output);
        self.place_islands(qh);
    }
}

impl Desktop {
    /// An island on each display where the user wants one.
    fn place_islands(&mut self, qh: &QueueHandle<Self>) {
        let found: Vec<_> = self
            .outputs
            .outputs()
            .filter_map(|output| {
                let info = self.outputs.info(&output)?;
                let display = niri::Display {
                    name: info.name?,
                    make: info.make,
                    model: info.model,
                    position: info.logical_position.unwrap_or(info.location),
                };
                Some((output, display))
            })
            .collect();
        let displays: Vec<_> = found.iter().map(|(_, d)| d.clone()).collect();
        let wanted = niri::with_island(&displays, &self.config);
        self.remove(|p| !wanted.contains(&p.name.as_str()));
        for (output, display) in found {
            if wanted.contains(&display.name.as_str())
                && !self.panels.iter().any(|p| p.name == display.name)
            {
                self.add_island(qh, output);
            }
        }
        self.send_niri();
    }

    fn add_island(&mut self, qh: &QueueHandle<Self>, output: WlOutput) {
        let surface = self.compositor.create_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, Silent);
        let fractional =
            self.fractional
                .get_fractional_scale(&surface, qh, ScaleOf(surface.clone()));
        let layer = self.layers.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some("linux-island"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP);
        layer.set_size(SURFACE.0, SURFACE.1);
        // Over the space that bars have reserved.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        let info = self.outputs.info(&output);
        let name = info
            .as_ref()
            .and_then(|i| i.name.clone())
            .unwrap_or_default();
        let scale = info.map_or(1, |i| i.scale_factor);
        let options = self.given.options(&self.config, &name, f64::from(scale));
        let mut island = Island::new(options);
        island.save_power(self.saving());
        island.now = self.now();
        island.set_media(self.player.media());
        island.set_sound(self.keys.sound());
        island.set_focus(self.notices.focused());
        self.panels.push(Panel {
            island,
            target: None,
            layer,
            viewport,
            fractional,
            output,
            name,
            scale: 120 * scale as u32,
            waiting: false,
            pace: Pace::Rests,
            scrolls: false,
            drawn: 0.,
            dirty: true,
            input: Default::default(),
        });
    }
}

impl LayerShellHandler for Desktop {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.remove(|p| p.layer.wl_surface() == layer.wl_surface());
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        _: LayerSurfaceConfigure,
        _: u32,
    ) {
        let Some(i) = self
            .panels
            .iter()
            .position(|p| p.layer.wl_surface() == layer.wl_surface())
        else {
            return;
        };
        let p = &mut self.panels[i];
        p.viewport
            .set_destination(SURFACE.0 as i32, SURFACE.1 as i32);
        p.dirty = true;
        if p.target.is_none() {
            let size = (SURFACE.0 as i32, SURFACE.1 as i32);
            match self.gpu.target(layer.wl_surface(), size) {
                Ok(t) => p.target = Some(t),
                Err(e) => self.error = Some(e),
            }
        }
    }
}

impl CompositorHandler for Desktop {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if let Some(p) = self.panel(surface) {
            p.waiting = false;
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl PointerHandler for Desktop {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        let now = self.now();
        for e in events {
            if let PointerEventKind::Press { serial, .. } = e.kind {
                self.pressed = Some((e.surface.clone(), serial));
            }
            let Some(p) = self.panel(&e.surface) else {
                continue;
            };
            let at = (e.position.0 - f64::from(SURFACE.0) / 2., e.position.1);
            p.dirty = true;
            // Delays count from now, not from the last frame.
            p.island.now = p.island.now.max(now - SLOW_FRAME / 4.);
            match &e.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. }
                    if p.island.steps_aside(at) => {}
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    p.island.pointer_moved(at);
                }
                PointerEventKind::Leave { .. } => p.island.pointer_left(),
                PointerEventKind::Press { button, .. } if *button == LEFT_BUTTON => {
                    p.island.button_down();
                }
                PointerEventKind::Press { button, .. } if *button == RIGHT_BUTTON => {
                    p.island.menu();
                }
                PointerEventKind::Release { button, .. } if *button == LEFT_BUTTON => {
                    p.island.button_up();
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    source,
                    ..
                } => {
                    // With natural scrolling the content follows the fingers, which is the
                    // other way round than the values. niri says which one it is.
                    let fingers = |a: &smithay_client_toolkit::seat::pointer::AxisScroll| {
                        if a.relative_direction == Some(AxisRelativeDirection::Identical) {
                            a.absolute
                        } else {
                            -a.absolute
                        }
                    };
                    // A wheel has steps and no end.
                    if *source == Some(AxisSource::Finger) {
                        p.island.swiped(fingers(horizontal), fingers(vertical));
                        if horizontal.stop || vertical.stop {
                            p.island.swipe_ended();
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

impl DataDeviceHandler for Desktop {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataDevice,
        x: f64,
        y: f64,
        _: &WlSurface,
    ) {
        let Some(offer) = self.drag_offer() else {
            return;
        };
        let best = offer.with_mime_types(|types| airdrop::wanted(types).into_iter().next());
        let wanted = !self.airdrop.is_busy() && self.airdrop_tools().is_some();
        self.dragged = best.filter(|_| wanted).map(|kind| (kind, None));
        if self.dragged.is_none() {
            offer.accept_mime_type(offer.serial, None);
            offer.set_actions(DndAction::empty(), DndAction::empty());
        }
        self.drag_to((x, y));
    }

    /// Also comes after a drop.
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if self.dragged.take().is_some() {
            self.each(Island::let_go);
        }
        let near = std::mem::take(&mut self.airdrop.near);
        if std::mem::take(&mut self.airdrop.held) {
            self.send_apps();
            self.each(Island::close);
        } else if near {
            self.send_apps();
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        self.drag_to((x, y));
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if self.dragged.take().is_some() {
            self.each(Island::let_go);
        }
        let near = std::mem::take(&mut self.airdrop.near);
        if !std::mem::take(&mut self.airdrop.held) {
            if near {
                self.send_apps();
            }
            return;
        }
        if let (Some(offer), Some(tools)) = (self.drag_offer(), self.airdrop_tools()) {
            let pipes = offer.with_mime_types(airdrop::wanted).into_iter();
            let pipes = pipes.filter_map(|kind| {
                let pipe = offer.receive(kind.clone());
                Some((kind, pipe.map_err(|e| eprintln!("{e}")).ok()?.into()))
            });
            let (pipes, thread) = (pipes.collect(), self.airdrop.next());
            let handle = follow(
                &self.handle,
                |tell| airdrop::send(tools, pipes, tell),
                move |desktop, event| desktop.hear_airdrop(thread, event),
            );
            if let Some(handle) = handle {
                self.airdrop.sends(thread, handle);
                self.send_apps();
                // It can still be closed, if that was quick.
                self.hold_airdrop(0.);
                self.each(Island::let_go);
                return;
            }
        }
        self.send_apps();
        self.each(Island::close);
    }
}

impl DataOfferHandler for Desktop {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

impl SeatHandler for Desktop {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
            let drags = self.drags.as_ref();
            self.drag_device = drags.map(|d| d.get_data_device(qh, &seat));
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl ActivationHandler for Desktop {
    type RequestUdata = ();
    fn new_token(&mut self, token: String, _: &RequestData<()>) {
        if self.token_for.is_some() {
            self.invoke(Some(token));
        } else {
            open_settings(&[], Some(token));
        }
    }
}

/// For objects that have no events.
struct Silent;

impl<I: Proxy> Dispatch2<I, Desktop> for Silent {
    fn event(&self, _: &mut Desktop, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<Desktop>) {
    }
}

struct ScaleOf(WlSurface);

impl Dispatch2<WpFractionalScaleV1, Desktop> for ScaleOf {
    fn event(
        &self,
        state: &mut Desktop,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<Desktop>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(i) = state
                .panels
                .iter()
                .position(|p| *p.layer.wl_surface() == self.0)
        {
            state.panels[i].scale = scale;
            state.fit(i);
        }
    }
}

impl ProvidesRegistryState for Desktop {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(Desktop);
delegate_dispatch2!(Desktop);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeps_while_the_screen_is_dark() {
        // An event that is long over must not keep the loop running.
        let slow = Pace::Every(SLOW_FRAME);
        for pace in [Pace::Rests, slow, Pace::All] {
            assert_eq!(wake_at(true, pace, 5., Some(1.)), None);
        }
        assert_eq!(wake_at(false, Pace::All, 5., None), None);
        assert_eq!(wake_at(false, Pace::Rests, 5., Some(9.)), Some(9.));
        assert_eq!(wake_at(false, slow, 5., None), Some(5. + SLOW_FRAME));
        assert_eq!(wake_at(false, slow, 5., Some(1.)), Some(1.));
    }

    #[test]
    fn saves_power_only_where_no_spring_moves() {
        for saving in [false, true] {
            assert_eq!(Pace::of(Motion::Full, saving), Pace::All);
            assert_eq!(Pace::of(Motion::Still, saving), Pace::Rests);
        }
        assert_eq!(Pace::of(Motion::Runs, false), Pace::All);
        let often = |motion, saving| match Pace::of(motion, saving) {
            Pace::Every(frame) => (1. / frame).round(),
            pace => panic!("{pace:?}"),
        };
        assert_eq!(often(Motion::Slow, false), 30.);
        assert_eq!(often(Motion::Slow, true), 10.);
        assert_eq!(often(Motion::Runs, true), 30.);
        // What it waits for is due when it wakes.
        for frame in [SLOW_FRAME, SAVING_FRAME, SAVING_RUN] {
            let pace = Pace::Every(frame);
            let at = wake_at(false, pace, 5., None).unwrap();
            assert!(pace.is_due(5., at) && !pace.is_due(5., at - frame * 0.2));
        }
    }
}
