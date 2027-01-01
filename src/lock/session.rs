//! The locked session: a surface on each display, keys, and frames.
//!
//! [`Locker::unlock`] is the only place that opens the session, and it asks [`Prompt::is_open`].
//! Every error ends the process instead, and then the screen stays locked.

use super::auth::{self, Try};
use super::background::{self, Background};
use super::events::{Ear, Events, News, Said, Show};
use super::keyboard::{Keyboard, Stroke};
use super::power::{Choice, Took};
use super::prompt::{Do, Prompt};
use super::view::{self, Hit, Painter, Pointer, View};
use super::{LOCKED, Options, feed};
use crate::gpu::{Gpu, Target};
use crate::island::Action;
use crate::mpris;
use crate::player::Player;
use anyhow::{Context, Result};
use calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken, channel,
    generic::Generic,
    timer::{TimeoutAction, Timer},
};
use calloop_wayland_source::WaylandSource;
use skia_safe::{AlphaType, Canvas, ColorType, ImageInfo, surfaces};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_dispatch2, delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{
            PointerEvent, PointerEventKind, PointerHandler, cursor_shape::CursorShapeManager,
        },
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use std::{
    io::Write,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::Arc,
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Proxy, QueueHandle, WEnum,
    globals::registry_queue_init,
    protocol::{
        wl_keyboard::{self, KeyState, KeymapFormat, WlKeyboard},
        wl_output::{Transform, WlOutput},
        wl_pointer::WlPointer,
        wl_seat::WlSeat,
        wl_shm,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::{
    cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    idle_inhibit::zv1::client::{
        zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
        zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

const LEFT_BUTTON: u32 = 0x110;
/// For what moves all the time, such as the waveform.
const SLOW_FRAME: f64 = 1. / 30.;
/// A reader that is gone comes back without telling.
const FINGER_AGAIN: f64 = 1.;
/// The lock does not wait longer for the wallpaper.
const WALLPAPER: Duration = Duration::from_millis(400);

pub enum End {
    Unlocked,
    /// Another program has locked the screen.
    Denied,
}

enum Event {
    Background(Background),
    Answer(u32, auth::Answer),
    Finger(auth::Finger),
    Media(Option<mpris::Track>),
    Widgets(Vec<view::Widget>),
    News(News),
    PowerRefused(Choice, zbus::Error),
}

/// What draws. Memory always works.
enum Canvases {
    Gpu(Box<Gpu>),
    Memory(SlotPool),
}

struct Screen {
    surface: SessionLockSurface,
    target: Option<Target>,
    viewport: WpViewport,
    fractional: WpFractionalScaleV1,
    /// Keeps the displays on.
    awake: Option<ZwpIdleInhibitorV1>,
    output: WlOutput,
    /// In logical pixels. `None` until niri says it.
    size: Option<(u32, u32)>,
    /// In parts of 120.
    scale: u32,
    /// niri has not asked for the next frame yet.
    waiting: bool,
    dirty: bool,
    drawn: f64,
}

struct Locker {
    connection: Connection,
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    shm: Shm,
    viewporter: WpViewporter,
    fractional: WpFractionalScaleManagerV1,
    cursors: Option<CursorShapeManager>,
    pointer: Option<(WlPointer, Option<WpCursorShapeDeviceV1>)>,
    keys: Option<(WlSeat, WlKeyboard)>,
    keyboard: Keyboard,
    repeat: Option<RegistrationToken>,
    handle: LoopHandle<'static, Locker>,
    sender: channel::Sender<Event>,
    lock: Option<SessionLock>,
    locked: bool,
    screens: Vec<Screen>,
    canvases: Canvases,
    painter: Painter,
    view: View,
    motion: view::Motion,
    prompt: Prompt,
    service: &'static str,
    check: Option<Try>,
    /// When to look for the reader again: another program has it, or the lid is closed over it.
    finger_later: Option<f64>,
    fingers: Arc<auth::Past>,
    player: Player,
    /// What is shown at the notch. `None` for the plain lock screen.
    events: Option<Events>,
    services: feed::Services,
    /// Its socket goes with it.
    ear: Option<RegistrationToken>,
    idle: Option<ZwpIdleInhibitManagerV1>,
    /// How long the displays stay on after the lock, and until when that is.
    keep_awake: Option<f64>,
    awake_until: Option<f64>,
    /// When the session opens, after the animation.
    unlock_at: Option<f64>,
    start: Instant,
    end: Option<End>,
    error: Option<anyhow::Error>,
}

pub fn run(options: Options, service: &'static str) -> Result<End> {
    // A thread that panics would leave a locker behind that does not react.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        std::process::abort();
    }));

    let connection = Connection::connect_to_env().context("this needs a Wayland compositor")?;
    let (globals, mut queue) = registry_queue_init::<Locker>(&connection)?;
    let qh = queue.handle();
    let mut events: EventLoop<'static, Locker> = EventLoop::try_new()?;
    let (sender, receiver) = channel::channel();

    let (say, wallpaper) = std::sync::mpsc::channel();
    let asked = Instant::now();
    if !options.safe {
        background::load(options.wallpaper.clone(), move |b| drop(say.send(b)));
    }

    let shm = Shm::bind(&globals, &qh)?;
    let gpu = (!options.safe)
        .then(|| {
            let mut gpu = Gpu::new(&connection)?;
            // Pictures as large as the displays, which would be loaded again for each frame.
            gpu.cache(256 << 20);
            Ok::<_, anyhow::Error>(gpu)
        })
        .and_then(|gpu| {
            gpu.inspect_err(|e| eprintln!("the locker draws without the GPU: {e:#}"))
                .ok()
        });
    let canvases = match gpu {
        Some(gpu) => Canvases::Gpu(Box::new(gpu)),
        None => Canvases::Memory(SlotPool::new(1 << 20, &shm)?),
    };
    let mut locker = Locker {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        shm,
        viewporter: globals.bind(&qh, 1..=1, Silent)?,
        fractional: globals.bind(&qh, 1..=1, Silent)?,
        cursors: CursorShapeManager::bind(&globals, &qh).ok(),
        pointer: None,
        keys: None,
        keyboard: Keyboard::new(),
        repeat: None,
        handle: events.handle(),
        sender: sender.clone(),
        lock: None,
        locked: false,
        screens: Vec::new(),
        canvases,
        painter: Painter::new(&options.font),
        view: View::new(&options),
        motion: view::Motion::Still,
        prompt: Prompt::new(),
        service,
        check: None,
        finger_later: None,
        fingers: Arc::default(),
        player: Player::none(),
        events: None,
        services: feed::Services::default(),
        ear: None,
        idle: globals.bind(&qh, 1..=1, Silent).ok(),
        // R 36f40c: not for the plain lock screen.
        keep_awake: Some(options.config.keep_awake * 60.)
            .filter(|s| *s > 0. && options.config.enable_lock_screen),
        awake_until: None,
        unlock_at: None,
        start: Instant::now(),
        end: None,
        error: None,
        connection: connection.clone(),
    };
    // Otherwise a dark screen would flash before the picture comes.
    let wallpaper_waits = WALLPAPER.saturating_sub(asked.elapsed());
    let late = match wallpaper.recv_timeout(wallpaper_waits) {
        Ok(b) => {
            locker.painter.set_background(b);
            None
        }
        Err(_) => Some(wallpaper),
    };
    if let Some(late) = late {
        let sender = sender.clone();
        std::thread::spawn(move || {
            if let Ok(b) = late.recv() {
                let _ = sender.send(Event::Background(b));
            }
        });
    }

    let lock = SessionLockState::new(&globals, &qh)
        .lock(&qh)
        .context("the compositor has no ext-session-lock; niri has")?;
    locker.lock = Some(lock);
    // The displays that are there. Those that come later arrive in the same way.
    queue.roundtrip(&mut locker)?;

    WaylandSource::new(connection, queue)
        .insert(events.handle())
        .map_err(|e| e.error)?;
    events
        .handle()
        .insert_source(receiver, |event, (), locker| {
            if let channel::Event::Msg(event) = event {
                locker.event(event);
            }
        })
        .map_err(|e| e.error)?;
    clock(&events.handle())?;
    let config = &options.config;
    if !options.safe && config.enable_lock_screen {
        if config.allow_now_playing_widget_when_locked {
            let media = sender.clone();
            match mpris::start(move |track| media.send(Event::Media(track)).is_ok()) {
                Ok(programs) => locker.player = Player::programs(programs),
                Err(e) => eprintln!("{e:#}"),
            }
        }
        let widgets = sender.clone();
        let places = feed::wanted(config);
        let feed = feed::Feed::new(&places, move |w| widgets.send(Event::Widgets(w)).is_ok());
        let news = sender.clone();
        locker.services = feed::start(&feed, config, move |n| news.send(Event::News(n)).is_ok());
        locker.events = Some(Events::new(config, locker.services.audio.take()));
        locker.listen();
    }
    locker.watch_finger();

    loop {
        let timeout = locker.timeout();
        events.dispatch(timeout, &mut locker)?;
        locker.update(&qh);
        if let Some(e) = locker.error.take() {
            return Err(e);
        }
        if let Some(end) = locker.end.take() {
            if let Some(ear) = locker.ear.take() {
                locker.handle.remove(ear);
            }
            return Ok(end);
        }
    }
}

/// Wakes at each full minute of the wall clock, also after a suspend or if the time is set.
fn clock(handle: &LoopHandle<'static, Locker>) -> Result<()> {
    // SAFETY: a new file descriptor, or an error.
    let fd = unsafe {
        let fd = libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_CLOEXEC | libc::TFD_NONBLOCK);
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        OwnedFd::from_raw_fd(fd)
    };
    let arm = |fd: &OwnedFd| {
        // SAFETY: plain calls with values that live long enough.
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let zero = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            let next = libc::itimerspec {
                it_interval: zero,
                it_value: libc::timespec {
                    tv_sec: now - now.rem_euclid(60) + 60,
                    ..zero
                },
            };
            let flags = libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET;
            libc::timerfd_settime(fd.as_raw_fd(), flags, &raw const next, std::ptr::null_mut());
        }
    };
    arm(&fd);
    handle
        .insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            move |_, fd, locker| {
                let mut count = [0u8; 8];
                // SAFETY: the buffer has the eight bytes that are asked for. An error says that
                // the time was set, and that is cleared by reading too.
                unsafe { libc::read(fd.as_raw_fd(), count.as_mut_ptr().cast(), 8) };
                arm(fd);
                locker.view.set_clock(view::Clock::now());
                locker.redraw();
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| e.error)?;
    Ok(())
}

impl Locker {
    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn redraw(&mut self) {
        for s in &mut self.screens {
            s.dirty = true;
        }
    }

    fn event(&mut self, event: Event) {
        let now = self.now();
        match event {
            Event::Background(b) => self.painter.set_background(b),
            Event::Answer(number, answer) => {
                self.check = None;
                self.prompt.answer(number, answer, now);
            }
            Event::Finger(f) => {
                if f == auth::Finger::Busy {
                    self.finger_later = Some(now + FINGER_AGAIN);
                    if !self.prompt.finger {
                        return;
                    }
                }
                self.prompt.finger(f, now);
            }
            Event::Media(track) => {
                self.player.heard(track, now);
                self.view.set_media(self.player.media(), now);
            }
            Event::Widgets(w) => self.view.set_widgets(w),
            Event::News(news) => self.news(news, now),
            Event::PowerRefused(choice, why) => {
                eprintln!("{choice:?} was refused: {why}");
                self.prompt.power_refused(now);
            }
        }
        self.redraw();
    }

    fn news(&mut self, news: News, now: f64) {
        let Some(events) = &mut self.events else {
            return;
        };
        if let News::Sound(event) = &news
            && let (Some(devices), Some(output)) = (&self.services.devices, &event.state.output)
        {
            devices.set_output(&output.id);
        }
        let show = events.hear(news, now, self.view.has_slider());
        self.view.set_sound(events.sound(), now);
        match show {
            Some(Show::New(hud)) => self.view.show_hud(hud, now),
            Some(Show::More(hud)) => self.view.correct_hud(hud),
            None => {}
        }
    }

    fn act(&mut self, action: Action, now: f64) {
        if let (Action::Volume(volume), Some(events)) = (&action, &mut self.events) {
            events.set_volume(*volume);
            self.view.set_sound(events.sound(), now);
            return;
        }
        self.player.act(action, now);
        self.view.set_media(self.player.media(), now);
    }

    /// The island may tell from now on what the keys do. Some compositors lock before the services
    /// run, so this is called after both.
    fn listen(&mut self) {
        if !self.locked || self.events.is_none() {
            return;
        }
        let heard = Ear::open().and_then(|ear| {
            let source = Generic::new(ear, Interest::READ, Mode::Level);
            self.handle
                .insert_source(source, |_, ear, locker| {
                    for said in ear.heard() {
                        match said {
                            Said::Key(hud) => locker.event(Event::News(News::Key(hud))),
                            Said::Focus => {
                                if let Some(focus) = &locker.services.focus {
                                    focus.switched();
                                }
                            }
                        }
                    }
                    Ok(PostAction::Continue)
                })
                .map_err(|e| e.error.into())
        });
        self.ear = heard
            .inspect_err(|e| eprintln!("the keys of the island are not shown: {e:#}"))
            .ok();
    }

    /// Until its time is over. niri counts it while the surface is on a display.
    fn stay_awake(&mut self, qh: &QueueHandle<Self>) {
        let (Some(idle), Some(_)) = (&self.idle, self.awake_until) else {
            return;
        };
        for s in &mut self.screens {
            s.awake
                .get_or_insert_with(|| idle.create_inhibitor(s.surface.wl_surface(), qh, Silent));
        }
    }

    fn watch_finger(&mut self) {
        let sender = self.sender.clone();
        if let Err(e) = auth::watch_finger(self.fingers.clone(), move |f| {
            sender.send(Event::Finger(f)).is_ok()
        }) {
            eprintln!("no fingerprints: {e:#}");
        }
    }

    /// The screen stays locked meanwhile, and after it.
    fn power(&self, choice: Choice) {
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            if let Err(e) = choice.carry_out() {
                let _ = sender.send(Event::PowerRefused(choice, e));
            }
        });
    }

    /// `held`: the key repeats.
    fn stroke(&mut self, stroke: Option<&Stroke>, held: bool) {
        let Some(s) = stroke else { return };
        let now = self.now();
        match self.view.power.key(s.key, held, now) {
            Took::Nothing => {}
            Took::Key => return self.redraw(),
            Took::Chosen(choice) => {
                self.power(choice);
                return self.redraw();
            }
        }
        match self.prompt.key(s.key, s.bytes(), now) {
            Do::Nothing => {}
            Do::Cancel => {
                if let Some(check) = self.check.take() {
                    check.cancel();
                }
            }
            Do::Check(number, secret) => {
                let sender = self.sender.clone();
                let answer = move |a| drop(sender.send(Event::Answer(number, a)));
                match auth::check(self.service, secret, answer) {
                    Ok(check) => self.check = Some(check),
                    Err(e) => {
                        self.prompt
                            .answer(number, auth::Answer::Broken(format!("{e:#}")), now)
                    }
                }
            }
        }
        self.redraw();
    }

    fn repeat_after(&mut self, wait: Option<Duration>) {
        if let Some(old) = self.repeat.take() {
            self.handle.remove(old);
        }
        let Some(wait) = wait else { return };
        let timer = self
            .handle
            .insert_source(Timer::from_duration(wait), |_, (), locker| {
                match locker.keyboard.repeat() {
                    Some((stroke, gap)) => {
                        locker.stroke(stroke.as_ref(), true);
                        TimeoutAction::ToDuration(gap)
                    }
                    None => {
                        locker.repeat = None;
                        TimeoutAction::Drop
                    }
                }
            });
        self.repeat = timer.ok();
    }

    /// The only way out. What is drawn has to say the same at that time, so it comes after that.
    fn unlock(&mut self) {
        if !self.prompt.is_open() || !self.locked {
            return;
        }
        let Some(lock) = self.lock.take() else { return };
        lock.unlock();
        // niri has to read it before this process ends.
        match self.connection.roundtrip() {
            Ok(_) => self.end = Some(End::Unlocked),
            Err(e) => self.error = Some(e.into()),
        }
    }

    /// Until something happens without an event.
    fn timeout(&self) -> Option<Duration> {
        let now = self.now();
        let frames = self
            .screens
            .iter()
            .filter(|s| s.size.is_some() && !s.waiting && self.motion == view::Motion::Slow)
            .map(|s| s.drawn + SLOW_FRAME);
        self.prompt
            .next_event()
            .into_iter()
            .chain(self.view.next_event())
            .chain(self.unlock_at)
            .chain(self.awake_until)
            .chain(self.finger_later)
            .chain(frames)
            .min_by(f64::total_cmp)
            .map(|t| Duration::from_secs_f64((t - now).max(0.)))
    }

    fn update(&mut self, qh: &QueueHandle<Self>) {
        let now = self.now();
        let due = self.view.next_event().is_some_and(|t| now >= t);
        if due {
            // A display that is off asks for no frames, and its events must not wait for one.
            self.motion = self.view.advance(now);
        }
        if self.prompt.tick(now) || due {
            self.redraw();
        }
        if self.finger_later.take_if(|t| *t <= now).is_some() && !self.prompt.is_open() {
            self.watch_finger();
        }
        if self.awake_until.take_if(|t| *t <= now).is_some() {
            for awake in self.screens.iter_mut().filter_map(|s| s.awake.take()) {
                awake.destroy();
            }
        }
        if self.prompt.is_open() && self.locked && self.unlock_at.is_none() {
            self.unlock_at = Some(now + self.view.open(now));
            self.redraw();
        }
        // By the clock and not after the last frame: a display that is off draws none.
        if self.unlock_at.is_some_and(|t| now >= t) {
            self.unlock();
            return;
        }
        self.view.show(&self.prompt, &self.keyboard, now);
        for i in 0..self.screens.len() {
            let s = &self.screens[i];
            let slow = self.motion == view::Motion::Slow && now >= s.drawn + SLOW_FRAME * 0.9;
            let due = s.dirty || slow || self.motion == view::Motion::Full;
            if due
                && !s.waiting
                && s.size.is_some()
                && let Err(e) = self.draw(i, qh, now)
            {
                self.error = Some(e);
            }
        }
    }

    fn draw(&mut self, i: usize, qh: &QueueHandle<Self>, now: f64) -> Result<()> {
        self.motion = self.view.advance(now);
        let s = &mut self.screens[i];
        s.drawn = now;
        s.dirty = false;
        let (w, h) = s.size.context("no size")?;
        let scale = s.scale as f32 / 120.;
        let size = (
            ((w as f32 * scale).round() as i32).max(1),
            ((h as f32 * scale).round() as i32).max(1),
        );
        let surface = s.surface.wl_surface();
        s.viewport.set_destination(w as i32, h as i32);
        if self.motion == view::Motion::Full {
            surface.frame(qh, FrameCallbackData(surface.clone()));
            s.waiting = true;
            // Another display may take the last step, and this one has to show it too.
            s.dirty = true;
        }
        let (painter, view) = (&mut self.painter, &self.view);
        let paint = |canvas: &Canvas| {
            canvas.scale((scale, scale));
            painter.draw(canvas, view, (f64::from(w), f64::from(h)), scale);
        };
        match &mut self.canvases {
            Canvases::Gpu(gpu) => {
                if s.target.is_none() {
                    s.target = Some(gpu.target(surface, size)?);
                }
                gpu.frame(s.target.as_mut().context("no target")?, size, paint)
            }
            Canvases::Memory(pool) => in_memory(pool, surface, size, paint),
        }
    }

    fn screen(&mut self, surface: &WlSurface) -> Option<&mut Screen> {
        self.screens
            .iter_mut()
            .find(|s| s.surface.wl_surface() == surface)
    }
}

fn in_memory(
    pool: &mut SlotPool,
    surface: &WlSurface,
    (w, h): (i32, i32),
    paint: impl FnOnce(&Canvas),
) -> Result<()> {
    let row = w * 4;
    let (buffer, bytes) = pool.create_buffer(w, h, row, wl_shm::Format::Xrgb8888)?;
    let info = ImageInfo::new((w, h), ColorType::BGRA8888, AlphaType::Premul, None);
    let mut canvas =
        surfaces::wrap_pixels(&info, bytes, row as usize, None).context("no surface in memory")?;
    paint(canvas.canvas());
    drop(canvas);
    buffer.attach_to(surface)?;
    surface.damage_buffer(0, 0, w, h);
    surface.commit();
    Ok(())
}

impl SessionLockHandler for Locker {
    fn locked(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: SessionLock) {
        self.locked = true;
        self.awake_until = self.keep_awake.map(|s| self.now() + s);
        self.stay_awake(qh);
        self.listen();
        let mut out = std::io::stdout();
        // Whoever started this may be gone. The screen is locked all the same.
        let _ = writeln!(out, "{LOCKED}").and_then(|()| out.flush());
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.end = Some(End::Denied);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        if let Some(s) = self.screen(surface.wl_surface()) {
            s.size = Some(configure.new_size);
            // It may have been off, and then no frame is coming.
            s.waiting = false;
            s.dirty = true;
        }
    }
}

impl OutputHandler for Locker {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: WlOutput) {
        let Some(lock) = &self.lock else { return };
        let surface = self.compositor.create_surface(qh);
        let viewport = self.viewporter.get_viewport(&surface, qh, Silent);
        let scale = ScaleOf(surface.clone());
        let fractional = self.fractional.get_fractional_scale(&surface, qh, scale);
        self.screens.push(Screen {
            surface: lock.create_lock_surface(surface, &output, qh),
            target: None,
            viewport,
            fractional,
            awake: None,
            output,
            size: None,
            scale: 120,
            waiting: false,
            dirty: true,
            drawn: 0.,
        });
        self.stay_awake(qh);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        while let Some(i) = self.screens.iter().position(|s| s.output == output) {
            let mut s = self.screens.swap_remove(i);
            if let (Some(t), Canvases::Gpu(gpu)) = (s.target.take(), &self.canvases) {
                gpu.remove(t);
            }
            if let Some(awake) = s.awake {
                awake.destroy();
            }
            s.viewport.destroy();
            s.fractional.destroy();
        }
    }
}

impl CompositorHandler for Locker {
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
        if let Some(s) = self.screen(surface) {
            s.waiting = false;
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

impl PointerHandler for Locker {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            let Some(size) = self.screen(&e.surface).and_then(|s| s.size) else {
                continue;
            };
            let size = (f64::from(size.0), f64::from(size.1));
            if let PointerEventKind::Enter { serial } = e.kind
                && let Some((_, Some(shape))) = &self.pointer
            {
                shape.set_shape(serial, Shape::Default);
            }
            let what = match e.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => Pointer::Moved,
                PointerEventKind::Press { button, .. } if button == LEFT_BUTTON => Pointer::Down,
                PointerEventKind::Release { button, .. } if button == LEFT_BUTTON => Pointer::Up,
                PointerEventKind::Leave { .. } => Pointer::Left,
                _ => continue,
            };
            let now = self.now();
            let hovered = self.view.power.hovered;
            match self.view.pointer(&what, e.position, size, now) {
                Some(Hit::Layout) => self.keyboard.next_layout(),
                Some(Hit::Media(action)) => self.act(action, now),
                Some(Hit::Reveal) => self.prompt.reveal(now),
                Some(Hit::Password) => {
                    self.view.power.disarm();
                    self.view.power.selected = None;
                    self.prompt.activate(now);
                }
                Some(Hit::Power(choice)) => {
                    if let Some(choice) = self.view.power.press(choice, now) {
                        self.power(choice);
                    }
                }
                None if self.view.power.hovered != hovered => {}
                // Only the player has something else under the pointer.
                None if self.player.media().is_none() => continue,
                None => {}
            }
            self.redraw();
        }
    }
}

impl SeatHandler for Locker {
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
        match capability {
            Capability::Pointer if self.pointer.is_none() => {
                self.pointer = self.seats.get_pointer(qh, &seat).ok().map(|p| {
                    let shape = self.cursors.as_ref().map(|c| c.get_shape_device(&p, qh));
                    (p, shape)
                });
            }
            Capability::Keyboard if self.keys.is_none() => {
                let keyboard = seat.get_keyboard(qh, Keys);
                self.keys = Some((seat, keyboard));
            }
            _ => {}
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer => {
                if let Some((p, shape)) = self.pointer.take() {
                    if let Some(s) = shape {
                        s.destroy();
                    }
                    p.release();
                }
            }
            // It may come back, as a wireless one does.
            Capability::Keyboard => {
                if let Some((_, k)) = self.keys.take_if(|(s, _)| *s == seat) {
                    k.release();
                    self.keyboard.release_all();
                }
            }
            _ => {}
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        self.keys.take_if(|(s, _)| *s == seat);
    }
}

struct Keys;

impl Dispatch2<WlKeyboard, Locker> for Keys {
    fn event(
        &self,
        locker: &mut Locker,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &Connection,
        _: &QueueHandle<Locker>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(KeymapFormat::XkbV1),
                fd,
                size,
            } => locker.keyboard.set_keymap(fd, size),
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                locker.keyboard.set_repeat(rate, delay);
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                let k = &mut locker.keyboard;
                k.set_modifiers(mods_depressed, mods_latched, mods_locked, group);
                locker.redraw();
            }
            wl_keyboard::Event::Key { key, state, .. } => match state {
                WEnum::Value(KeyState::Released) => locker.keyboard.release(key),
                // Pressed, or repeated by the compositor itself.
                _ => {
                    let held = matches!(state, WEnum::Value(KeyState::Repeated));
                    let (stroke, again) = locker.keyboard.press(key);
                    locker.repeat_after(again);
                    locker.stroke(stroke.as_ref(), held);
                }
            },
            wl_keyboard::Event::Leave { .. } => locker.keyboard.release_all(),
            _ => {}
        }
    }
}

impl ShmHandler for Locker {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

/// For objects that have no events.
struct Silent;

impl<I: Proxy> Dispatch2<I, Locker> for Silent {
    fn event(&self, _: &mut Locker, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<Locker>) {}
}

struct ScaleOf(WlSurface);

impl Dispatch2<WpFractionalScaleV1, Locker> for ScaleOf {
    fn event(
        &self,
        locker: &mut Locker,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<Locker>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(s) = locker.screen(&self.0)
        {
            s.scale = scale;
            s.dirty = true;
        }
    }
}

impl ProvidesRegistryState for Locker {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(Locker);
delegate_dispatch2!(Locker);
