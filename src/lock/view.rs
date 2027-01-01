//! What the lock screen looks like. Everything is drawn from plain data, so it can be tried without
//! locking anything. Lengths are logical pixels; rectangles have x = 0 in the middle of the display.
//!
//! What is not of the island looks as macOS draws it. Apple publishes no numbers for it, so they were measured in captures of macOS 26
//! at 1470x956 points, two pixels each (idownloadblog.com, "6 ways to customize macOS Tahoe 26 Lock
//! Screen", October 2025). Those are marked M; E is an estimate, as no capture shows it.

use super::Options;
use super::background::Background;
use super::keyboard::{Keyboard, Layout};
use super::power::{Buttons, Choice};
use super::prompt::{Notice, Prompt};
use super::secret::Secret;
use crate::config::{Config, Speed};
use crate::draw::{
    self, Painter as Shapes, Style as Text, fill, layer, mix, rect, scaled, squircle, stroke, white,
};
use crate::icons::Icon;
use crate::island::{
    self, Action, Control, Hud, HudKind, Island, Media, Rect, Sound, View as Shows,
};
use crate::spring::{Animated, Spring, ease_out};
use crate::{i18n, tr};
use skia_safe::{
    BlendMode, Canvas, Color, Color4f, ColorMatrix, Data, FilterMode, Image, ImageInfo, Matrix,
    Paint, PathBuilder, RRect, RuntimeEffect, SamplingOptions, TileMode,
    canvas::{SaveLayerRec, SrcRectConstraint},
    color_filters,
    font_style::Weight,
    image_filters,
    textlayout::TextAlign,
};
use std::{collections::HashMap, ffi::CStr, mem::MaybeUninit};

pub use crate::island::Motion;

/// How the player's panel looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Glass,
    Clear,
    Frosted,
}

impl Style {
    pub fn find(name: &str) -> Option<Self> {
        Some(match name {
            "glass" => Self::Glass,
            "clear" => Self::Clear,
            "frosted" => Self::Frosted,
            _ => return None,
        })
    }
}

// Data

#[allow(dead_code, reason = "until the weather is connected")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sky {
    Clear,
    PartlyCloudy,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
    Wind,
}

/// A pill in the row below the clock.
#[derive(Clone, Debug, PartialEq)]
pub enum Widget {
    /// Until it is full.
    Battery {
        minutes: u32,
    },
    /// Headphones that are connected.
    Device {
        icon: Icon,
        percent: Option<u8>,
    },
    Focus {
        icon: Icon,
        name: String,
    },
    /// The next one that is not all day, within 17 hours, with its time as a text.
    Event {
        start: String,
        title: String,
    },
    Weather {
        sky: Sky,
        night: bool,
        degrees: i32,
    },
    /// The next sunrise or sunset.
    Sun {
        rises: bool,
        time: String,
    },
    /// How likely rain is, in percent.
    Umbrella {
        chance: Option<u8>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    pub time: String,
    pub date: String,
}

impl Clock {
    pub fn now() -> Self {
        // SAFETY: as below.
        Self::of(unsafe { libc::time(std::ptr::null_mut()) })
    }

    /// Of these seconds since 1970, here and in the way of the user.
    pub fn of(now: libc::time_t) -> Self {
        // SAFETY: plain calls of the C library, with memory that is there.
        let (t, twelve) = unsafe {
            let mut t = MaybeUninit::<libc::tm>::zeroed();
            libc::localtime_r(&raw const now, t.as_mut_ptr());
            let format = CStr::from_ptr(libc::nl_langinfo(libc::T_FMT)).to_string_lossy();
            (
                t.assume_init(),
                ["%r", "%I", "%l", "%p"].iter().any(|f| format.contains(f)),
            )
        };
        Self::at(t.tm_hour, t.tm_min, t.tm_wday, t.tm_mon, t.tm_mday, twelve)
    }

    fn at(hour: i32, minute: i32, weekday: i32, month: i32, day: i32, twelve: bool) -> Self {
        let hour = if twelve { (hour + 11) % 12 + 1 } else { hour };
        Self {
            // As on macOS without AM or PM.
            time: if twelve {
                format!("{hour}:{minute:02}")
            } else {
                format!("{hour:02}:{minute:02}")
            },
            date: tr!("lock-date", weekday = weekday, month = month, day = day),
        }
    }
}

/// Who is locked out.
struct User {
    name: String,
    picture: Option<Image>,
}

impl User {
    fn find(pictures: bool) -> Self {
        // SAFETY: the entry is copied before the next call that could change it.
        let (login, full, home) = unsafe {
            let entry = libc::getpwuid(libc::getuid());
            if entry.is_null() {
                return Self {
                    name: String::new(),
                    picture: None,
                };
            }
            [(*entry).pw_name, (*entry).pw_gecos, (*entry).pw_dir].map(|text| {
                if text.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(text).to_string_lossy().into_owned()
                }
            })
        }
        .into();
        let full = full.split(',').next().unwrap_or_default();
        let picture = pictures
            .then(|| {
                [
                    format!("/var/lib/AccountsService/icons/{login}"),
                    format!("{home}/.face"),
                ]
                .iter()
                .find_map(|path| std::fs::read(path).ok())
            })
            .flatten()
            .and_then(|bytes| draw::shrink(&Image::from_encoded(Data::new_copy(&bytes))?));
        Self {
            name: if full.is_empty() { login } else { full.into() },
            picture,
        }
    }
}

// Motion

mod motion {
    use super::Spring;
    /// Of a live activity beside the notch.
    pub const ACTIVITY: Spring = Spring::smooth(0.4875);
    pub const ACTIVITY_AFTER: f64 = 0.2;
    /// What is beside the notch leaves before something else comes.
    pub const LEAVES: f64 = 0.35;
    pub const fn leave(duration: f64) -> Spring {
        Spring::new(duration, -0.2)
    }
    pub const SHACKLE: Spring = Spring::new(0.35, 0.3);
    /// The card.
    pub const CARD: Spring = Spring::new(0.6, 0.3);
    pub const CARD_AFTER: f64 = 0.075;
    pub const CARD_LEAVES: Spring = Spring::smooth(0.25);
    /// A pill comes or goes, and the others make room.
    pub const PILL: Spring = Spring::smooth(0.2);
    pub const PILL_CHANGES: Spring = Spring::smooth(0.25);
    /// What macOS draws. E
    pub const FIELD: Spring = Spring::smooth(0.25);
    pub const SHAKE: f64 = 0.5;
    /// A button gets brighter.
    pub const LIGHT: Spring = Spring::smooth(0.2);
    /// The line in the field is there as long as it is not. After some time it stays.
    pub const BLINK: f64 = 0.53;
    pub const BLINKS: f64 = 19. * BLINK;
    /// All but the notch and the picture goes first when it opens.
    pub const FADE: f64 = 0.15;
    /// From the right password to the open session: as long as the lock takes to open.
    pub const OPENING: f64 = 0.35;
}

/// Beside the notch, both sides together.
const LOCKED_WIDTH: f64 = 74.;
const CARD: (f64, f64) = (345., 175.);
/// The row of the volume in the card.
const VOLUME_ROW: f64 = 32.;
/// For the player: the pointer is not on it.
const AWAY: (f64, f64) = (0., -10_000.);
const RADIUS: f64 = 30.;
/// How wide the field is, and what is typed in it.
const FIELD: f64 = 250.;
const TYPED: f64 = 142.;

#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    /// The name of the keyboard layout.
    Layout,
    /// The eye in the field.
    Reveal,
    Media(Action),
    /// The user or the field.
    Password,
    Power(Choice),
}

pub enum Pointer {
    Moved,
    Down,
    Up,
    Left,
}

/// How long the padlock takes to make room: as long as what comes takes.
const fn leaves_for(c: &Config, kind: HudKind) -> f64 {
    let speed = match kind {
        HudKind::Volume => c.volume_speed,
        k if k.is_level() => c.brightness_speed,
        _ => return motion::LEAVES,
    };
    match speed {
        Speed::Smooth => 0.35,
        Speed::Fast => 0.3,
        Speed::Instant => 0.25,
    }
}

/// A pill and how much of it is there.
struct Pill {
    widget: Widget,
    /// What it showed before, while it changes.
    before: Option<Widget>,
    change: Animated,
    shown: Animated,
}

pub struct View {
    notch: (f64, f64),
    style: Style,
    now: f64,
    clock: Clock,
    user: User,
    pills: Vec<Pill>,
    /// The expanded view of the island is the player here too.
    player: Island,
    /// There is a song. Its card may be hidden.
    song: bool,
    paused_at: Option<f64>,
    /// A song that is paused this long is not shown any more.
    idle: f64,
    /// The card has the volume, and the row for it is open already.
    volume: bool,
    volume_open: bool,
    /// Upwards, as the user wants it.
    offset: f64,
    /// HUDs come out of this one, as the real island is behind the lock. Nothing else is in it.
    events: Island,
    /// One that waits until the padlock has left, and until when.
    hud: Option<(Hud, f64)>,
    hud_shown: bool,
    /// When the padlock comes back after a HUD.
    lock_at: Option<f64>,
    letters: usize,
    checks: bool,
    finger: bool,
    caps_lock: bool,
    layout: Option<Layout>,
    /// The password, while it can be read, and the number of its last change.
    revealed: Option<Secret>,
    edits: u32,
    notice: Option<Notice>,
    shakes: u32,
    shake_at: f64,
    /// The field waits for keys, since then.
    active: Option<f64>,
    pub power: Buttons,

    locked: Animated,
    shackle: Animated,
    card: Animated,
    field: Animated,
    /// Of each button, and of the name beside them, which stays while it leaves.
    lights: [Animated; 3],
    label: Animated,
    labelled: String,
    opened_at: Option<f64>,
}

impl View {
    pub fn new(options: &Options) -> Self {
        // SAFETY: before there are other threads that read the locale.
        unsafe { libc::setlocale(libc::LC_TIME, c"".as_ptr()) };
        let mut player = Island::new(island::Options {
            real_notch: false,
            ..island::Options::default()
        });
        player.open();
        let c = &options.config;
        let mut v = Self {
            notch: options.notch,
            style: options.style,
            now: 0.,
            clock: Clock::now(),
            user: User::find(!options.safe),
            pills: Vec::new(),
            player,
            song: false,
            paused_at: None,
            idle: c.hide_idle_duration * 60.,
            volume: c.show_volume_control,
            volume_open: false,
            offset: c.now_playing_widget_offset,
            events: Island::new(island::Options {
                notch: options.notch,
                real_notch: true,
                config: c.clone(),
                ..island::Options::default()
            }),
            hud: None,
            hud_shown: false,
            lock_at: None,
            letters: 0,
            checks: false,
            finger: false,
            caps_lock: false,
            layout: None,
            revealed: None,
            edits: 0,
            notice: None,
            shakes: 0,
            shake_at: f64::MIN,
            active: None,
            power: Buttons::default(),
            locked: Animated::new(0.),
            shackle: Animated::new(0.),
            card: Animated::new(0.),
            field: Animated::new(0.),
            lights: [0.; 3].map(Animated::new),
            label: Animated::new(0.),
            labelled: String::new(),
            opened_at: None,
        };
        if c.enable_lock_screen {
            v.locked.later(1., motion::ACTIVITY, motion::ACTIVITY_AFTER);
        }
        v
    }

    pub fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    /// In this order, one of each kind.
    pub fn set_widgets(&mut self, widgets: Vec<Widget>) {
        let same = |a: &Widget, b: &Widget| std::mem::discriminant(a) == std::mem::discriminant(b);
        let mut old = std::mem::take(&mut self.pills);
        for widget in widgets {
            // Those before it that go keep their place while they do.
            let at = old.iter().position(|p| same(&p.widget, &widget));
            let mut pill = match at {
                Some(at) => {
                    let mut before: Vec<_> = old.drain(..=at).collect();
                    let pill = before.pop();
                    self.pills.extend(before.into_iter().map(Pill::leave));
                    pill
                }
                None => None,
            }
            .unwrap_or_else(|| Pill {
                widget: widget.clone(),
                before: None,
                change: Animated::new(1.),
                shown: Animated::new(0.),
            });
            if pill.widget != widget {
                pill.before = Some(std::mem::replace(&mut pill.widget, widget));
                pill.change.set(0.);
                pill.change.to(1., motion::PILL_CHANGES);
            }
            pill.shown.to(1., motion::PILL);
            self.pills.push(pill);
        }
        self.pills.extend(old.into_iter().map(Pill::leave));
    }

    pub fn set_media(&mut self, media: Option<Media>, now: f64) {
        self.player.now = self.player.now.max(now - 1. / 120.);
        self.song = media.is_some();
        if let Some(m) = media {
            if m.playing {
                self.paused_at = None;
            } else {
                self.paused_at.get_or_insert(now);
            }
            self.player.set_media(Some(m));
            if self.volume && !self.volume_open {
                self.open_volume();
            }
        }
        self.show_card(now);
    }

    /// In the player only its button opens this row, and only if there is a device.
    fn open_volume(&mut self) {
        let p = &mut self.player;
        let sound = p.sound;
        p.set_sound(Sound {
            known: true,
            ..sound
        });
        p.pointer_moved(p.control(Control::Output).middle());
        p.button_down();
        p.button_up();
        p.pointer_moved(AWAY);
        p.set_sound(sound);
        p.output.set(1.);
        self.volume_open = true;
    }

    pub fn set_sound(&mut self, sound: Sound, now: f64) {
        self.player.now = self.player.now.max(now - 1. / 120.);
        self.player.set_sound(sound);
    }

    /// The volume can be seen in the card.
    pub const fn has_slider(&self) -> bool {
        self.volume && self.card_wanted()
    }

    /// At the notch, in place of the padlock.
    pub fn show_hud(&mut self, hud: Hud, now: f64) {
        if self.opened_at.is_some() {
            return;
        }
        self.events.now = self.events.now.max(now - 1. / 120.);
        if let Some((waits, _)) = &mut self.hud {
            *waits = hud;
        } else if self.locked.target() > 0. {
            let takes = leaves_for(&self.events.options.config, hud.kind);
            self.locked.to(0., motion::leave(takes));
            self.hud = Some((hud, now + takes));
        } else {
            self.events.show_hud(hud);
        }
    }

    /// Something more is known about the HUD that is shown.
    pub fn correct_hud(&mut self, hud: Hud) {
        match &mut self.hud {
            Some((waits, _)) if waits.kind == hud.kind => *waits = hud,
            _ => self.events.correct_hud(hud),
        }
    }

    fn advance_events(&mut self, now: f64) -> Motion {
        if let Some((hud, _)) = self.hud.take_if(|(_, t)| *t <= now) {
            self.events.show_hud(hud);
        }
        let motion = self.events.advance(now);
        let shown = matches!(self.events.view(), Shows::Hud(_));
        if self.hud_shown && !shown {
            self.lock_at = Some(now + motion::LEAVES);
        }
        self.hud_shown = shown;
        // Another HUD may have come meanwhile.
        if self.lock_at.take_if(|t| *t <= now).is_some() && !shown {
            self.locked.to(1., motion::ACTIVITY);
        }
        motion
    }

    const fn card_wanted(&self) -> bool {
        self.card.target() > 0.
    }

    fn show_card(&mut self, now: f64) {
        let wanted = self.song && self.paused_at.is_none_or(|t| now < t + self.idle);
        if wanted {
            // The first time it comes after the lock screen.
            let first = now < 1.;
            let wait = if first { motion::CARD_AFTER } else { 0. };
            self.card.later(1., motion::CARD, wait);
        } else {
            self.card.to(0., motion::CARD_LEAVES);
        }
    }

    /// When something changes by itself.
    pub fn next_event(&self) -> Option<f64> {
        let idle = self.paused_at.map(|t| t + self.idle);
        [
            idle.filter(|_| self.card_wanted()),
            self.hud.map(|(_, t)| t),
            self.lock_at,
            self.events.next_event(),
            self.power.next_event(),
            self.next_blink(),
        ]
        .into_iter()
        .flatten()
        .min_by(f64::total_cmp)
    }

    /// Which part of the blinking it is in.
    fn blink(&self) -> Option<f64> {
        let t = self.now - self.active?;
        // So that the time of the next one is never in this one.
        (t < motion::BLINKS - 1e-6).then(|| ((t + 1e-6) / motion::BLINK).floor().max(0.))
    }

    fn next_blink(&self) -> Option<f64> {
        Some(self.active? + (self.blink()? + 1.) * motion::BLINK)
    }

    fn caret(&self) -> bool {
        self.active.is_some() && !self.checks && self.blink().is_none_or(|n| n % 2. == 0.)
    }

    /// Takes over what changed with the keys.
    pub fn show(&mut self, prompt: &Prompt, keyboard: &Keyboard, now: f64) {
        self.letters = prompt.letters();
        self.checks = prompt.checks();
        self.finger = prompt.finger;
        self.caps_lock = keyboard.caps_lock();
        self.layout = keyboard.layout();
        if prompt.edits != self.edits || prompt.revealed().is_some() != self.revealed.is_some() {
            self.edits = prompt.edits;
            self.revealed = prompt.revealed().map(Secret::copy);
        }
        self.notice = prompt.notice().cloned();
        if prompt.shakes != self.shakes {
            self.shakes = prompt.shakes;
            self.shake_at = now;
        }
        self.active = prompt.active().filter(|_| self.power.selected.is_none());
        let typed = self.letters > 0 || self.checks || prompt.active().is_some();
        self.field.to(f64::from(u8::from(typed)), motion::FIELD);

        let p = &self.power;
        for (light, c) in self.lights.iter_mut().zip(Choice::ALL) {
            let on = [p.hovered, p.selected, p.armed()].contains(&Some(c));
            light.to(f64::from(u8::from(on)), motion::LIGHT);
        }
        if let Some(c) = p.named() {
            self.labelled = match (p.armed().is_some(), c) {
                (_, Choice::Sleep) => tr!("lock-sleep"),
                (false, Choice::Restart) => tr!("lock-restart"),
                (false, Choice::ShutDown) => tr!("lock-shut-down"),
                (true, Choice::Restart) => tr!("lock-restart-again"),
                (true, Choice::ShutDown) => tr!("lock-shut-down-again"),
            };
        }
        let named = f64::from(u8::from(p.named().is_some()));
        self.label.to(named, motion::LIGHT);
    }

    /// The right password. Returns how long it takes until the session opens.
    pub fn open(&mut self, now: f64) -> f64 {
        self.now = self.now.max(now - 1. / 120.);
        self.shackle.to(1., motion::SHACKLE);
        self.opened_at = Some(now);
        motion::OPENING
    }

    /// Of all that leaves before the session opens.
    fn looks(&self, scale: f32) -> Looks {
        let mut numbers = vec![
            scale.into(),
            self.opacity(),
            self.shake(),
            self.locked.get(),
            self.shackle.get(),
            self.field.get(),
            self.letters as f64,
            f64::from(self.checks),
            f64::from(self.notice.is_some() || self.caps_lock),
            f64::from(self.caret()),
            f64::from(self.active.is_some()),
            f64::from(self.caps_lock),
            // Not the password itself, which would stay in memory with this.
            self.revealed.as_ref().map_or(-1., |_| self.edits.into()),
            self.label.get(),
        ];
        numbers.extend(self.lights.iter().map(Animated::get));
        let armed = self.power.armed();
        numbers.extend(Choice::ALL.map(|c| f64::from(armed == Some(c))));
        let mut widgets = Vec::new();
        for p in &self.pills {
            let before = f64::from(p.before.is_some());
            numbers.extend([p.change.get(), p.shown.get(), p.shown.target(), before]);
            widgets.extend(p.before.iter().chain([&p.widget]).cloned());
        }
        Looks {
            numbers,
            texts: [
                self.clock.time.clone(),
                self.clock.date.clone(),
                self.user.name.clone(),
                self.hint(),
                self.layout
                    .as_ref()
                    .map(|l| l.name.clone())
                    .unwrap_or_default(),
                self.labelled.clone(),
            ],
            widgets,
        }
    }

    fn opacity(&self) -> f64 {
        self.opened_at
            .map_or(1., |t| 1. - ease_out((self.now - t) / motion::FADE))
    }

    pub fn advance(&mut self, now: f64) -> Motion {
        // After a rest the first step must not be as long as the rest.
        let dt = (now - self.now).clamp(0., 1. / 30.);
        self.now = now;
        if self.card_wanted() {
            self.show_card(now);
        }
        self.power.tick(now);
        let events = self.advance_events(now);
        let player = if self.card.get() > 0. {
            self.player.advance(now)
        } else {
            Motion::Still
        };
        let fades = self.opened_at.is_some_and(|t| now < t + motion::FADE);
        let mut moving = fades || now < self.shake_at + motion::SHAKE;
        self.pills.retain_mut(|p| {
            moving |= p.change.advance(dt) | p.shown.advance(dt);
            if !p.change.moving() {
                p.before = None;
            }
            p.shown.get() != 0. || p.shown.target() != 0.
        });
        for a in [
            &mut self.locked,
            &mut self.shackle,
            &mut self.card,
            &mut self.field,
            &mut self.label,
        ]
        .into_iter()
        .chain(&mut self.lights)
        {
            moving |= a.advance(dt);
        }
        if moving {
            Motion::Full
        } else {
            player.max(events)
        }
    }

    // Places

    fn card_at(&self, (_, h): (f64, f64)) -> Rect {
        // R 188c60: with a picture of the user, 0.21 of the height stays free below.
        let (w, tall) = CARD;
        let tall = tall + if self.volume { VOLUME_ROW } else { 0. };
        // On a low display that would reach into the picture.
        let end = (h * (1. - 0.21)).min(h - 141. - 23.5 - 12.) - self.offset;
        Rect::new(-w / 2., end - tall, w, tall)
    }

    fn layout_at(&self, (w, _): (f64, f64)) -> Rect {
        let side = if i18n::language().right_to_left {
            -w / 2. + 14.
        } else {
            w / 2. - 14. - 160.
        };
        Rect::new(side, 3., 160., 24.)
    }

    /// In the lower corner at the end of the lines. Shut down is the outermost.
    fn power_at(&self, (w, h): (f64, f64)) -> [Rect; 3] {
        let (wide, gap, edge) = (36., 12., 24.);
        [2., 1., 0.].map(|n| {
            let right = w / 2. - edge - n * (wide + gap);
            let r = Rect::new(right - wide, h - edge - wide, wide, wide);
            if i18n::language().right_to_left {
                r.mirrored()
            } else {
                r
            }
        })
    }

    /// From the picture of the user to the field.
    fn password_at(&self, (_, h): (f64, f64)) -> Rect {
        Rect::new(-FIELD / 2., h - 168., FIELD, 125.)
    }

    const fn field_at(h: f64) -> Rect {
        Rect::new(-FIELD / 2., h - 75.5, FIELD, 28.)
    }

    /// In the field: the layout where the line starts, the eye at the other end.
    fn badge_at(h: f64) -> Rect {
        at_start(Rect {
            w: 42.,
            ..Self::field_at(h)
        })
    }

    fn eye_at(h: f64) -> Rect {
        let f = Self::field_at(h);
        at_start(Rect::new(f.x + f.w - 34., f.y, 34., f.h))
    }

    pub fn pointer(
        &mut self,
        what: &Pointer,
        (x, y): (f64, f64),
        size: (f64, f64),
        now: f64,
    ) -> Option<Hit> {
        let at = (x - size.0 / 2., y);
        let field = self.field.target() > 0.;
        if matches!(what, Pointer::Down) {
            let layout = if field {
                Self::badge_at(size.1)
            } else {
                self.layout_at(size)
            };
            if self.layout.is_some() && layout.contains(at) {
                return Some(Hit::Layout);
            }
            if field && !self.checks && Self::eye_at(size.1).contains(at) {
                return Some(Hit::Reveal);
            }
        }
        let button = Choice::ALL
            .into_iter()
            .zip(self.power_at(size))
            .find_map(|(c, r)| r.contains(at).then_some(c));
        match what {
            Pointer::Moved => self.power.hovered = button,
            Pointer::Left => self.power.hovered = None,
            Pointer::Down => {
                if let Some(c) = button {
                    return Some(Hit::Power(c));
                }
                if self.password_at(size).contains(at) {
                    return Some(Hit::Password);
                }
            }
            Pointer::Up => {}
        }
        let panel = self.card_at(size);
        let inside = self.card_wanted() && panel.contains(at);
        let p = &mut self.player;
        p.now = p.now.max(now - 1. / 120.);
        let on = (at.0, at.1 - panel.y);
        // R 1000fcf24: its button for the volume does nothing here, the setting decides.
        let output = p.control(Control::Output).contains(on);
        match what {
            Pointer::Moved => p.pointer_moved(on),
            Pointer::Down if inside && !output => p.button_down(),
            Pointer::Up => p.button_up(),
            Pointer::Left => {
                // Not `pointer_left`: that closes it.
                p.button_up();
                p.pointer_moved(AWAY);
            }
            Pointer::Down => {}
        }
        p.take_actions().pop().map(Hit::Media)
    }

    /// How far everything is moved to the side after a wrong password.
    fn shake(&self) -> f64 {
        let t = (self.now - self.shake_at) / motion::SHAKE;
        if (0. ..1.).contains(&t) {
            10. * (1. - t) * (t * 4. * std::f64::consts::TAU).sin()
        } else {
            0.
        }
    }

    fn hint(&self) -> String {
        match &self.notice {
            Some(Notice::Wrong) => tr!("lock-wrong"),
            Some(Notice::Wait(seconds)) => tr!("lock-wait", seconds = *seconds),
            Some(Notice::Said(text)) => text.chars().take(90).collect(),
            Some(Notice::Broken) => tr!("lock-broken"),
            Some(Notice::FingerWrong) => tr!("lock-finger-wrong"),
            Some(Notice::FingerAgain) => tr!("lock-finger-again"),
            Some(Notice::FingerNeedsPassword) => tr!("lock-finger-needs-password"),
            Some(Notice::PowerRefused) => tr!("lock-power-refused"),
            None if self.caps_lock => tr!("lock-caps"),
            None if self.finger => tr!("lock-finger"),
            None => tr!("lock-password"),
        }
    }
}

// Drawing

/// The background for one size of display.
struct Backdrop {
    sharp: Image,
    /// A quarter as large, as nothing of it is sharp.
    blurred: Image,
    /// It is nearly white behind the card, where light texts could not be read.
    white: bool,
}

/// All that decides how the lock screen looks without the card.
#[derive(Clone, PartialEq)]
struct Looks {
    numbers: Vec<f64>,
    texts: [String; 6],
    widgets: Vec<Widget>,
}

/// Everything but the card. While music plays only the card moves, and the rest is many layers as
/// large as the display.
struct Still {
    looks: Looks,
    /// Made when the same is wanted a second time.
    image: Option<Image>,
}

pub struct Painter {
    shapes: Shapes,
    background: Background,
    backdrops: HashMap<(i32, i32), Backdrop>,
    stills: HashMap<(i32, i32), Still>,
    /// Bends what is behind the card at its edge.
    glass: Option<RuntimeEffect>,
}

/// For `clear`. It bends as much at each distance as a round edge does.
const GLASS: &str = "
uniform shader behind;
uniform float4 card; // middle and half the size
uniform float radius;
half4 main(float2 p) {
    float2 q = p - card.xy;
    float2 a = abs(q) - card.zw + radius;
    float inside = radius - length(max(a, 0)) - min(max(a.x, a.y), 0);
    float t = clamp(1 - inside / 16.53, 0, 1);
    float2 n = a.x > 0 && a.y > 0 ? normalize(a) : a.x > a.y ? float2(1, 0) : float2(0, 1);
    return behind.eval(p - n * sign(q) * 52.2 * (1 - sqrt(1 - t * t)));
}";

/// M: over a background of 99, 98, 168 the clock is 161, 160, 228, and the date 208, 208, 255: both
/// add white to what is behind them.
const CLOCK: f64 = 0.24;
const DATE: f64 = 0.43;

impl Painter {
    pub fn new(font: &str) -> Self {
        let mut shapes = Shapes::new(font);
        shapes.on_glass = true;
        let glass = RuntimeEffect::make_for_shader(GLASS, None);
        Self {
            shapes,
            glass: glass.inspect_err(|e| eprintln!("no glass: {e}")).ok(),
            background: Background::Plain(Color::from_rgb(28, 28, 32)),
            backdrops: HashMap::new(),
            stills: HashMap::new(),
        }
    }

    pub fn set_background(&mut self, background: Background) {
        self.background = background;
        self.backdrops.clear();
        self.stills.clear();
    }

    /// `scale` is how many pixels one of the canvas has.
    pub fn draw(&mut self, canvas: &Canvas, view: &View, size: (f64, f64), scale: f32) {
        let (w, h) = size;
        let pixels = (
            (w as f32 * scale).round() as i32,
            (h as f32 * scale).round() as i32,
        );
        if let Background::Picture(image) = &self.background
            && !self.backdrops.contains_key(&pixels)
            && let Some(b) = Backdrop::new(image, pixels, view.card_at(size), size)
        {
            self.backdrops.insert(pixels, b);
        }
        let looks = view.looks(scale);
        let known = self.stills.remove(&pixels).filter(|s| s.looks == looks);
        let image = known.and_then(|still| {
            still.image.or_else(|| {
                let info = ImageInfo::new_n32_premul(pixels, None);
                let mut surface = canvas.new_surface(&info, None)?;
                surface.canvas().scale((scale, scale));
                self.all_but_card(surface.canvas(), view, size, pixels);
                Some(surface.image_snapshot())
            })
        });
        if let Some(image) = &image {
            let all = skia_safe::Rect::from_wh(w as f32, h as f32);
            canvas.draw_image_rect(image, None, all, &Paint::default());
        } else {
            self.all_but_card(canvas, view, size, pixels);
        }
        self.stills.insert(pixels, Still { looks, image });
        canvas.save();
        canvas.translate((w as f32 / 2., 0.));
        layer(canvas, view.opacity(), 0., || {
            self.card(canvas, view, size, pixels);
        });
        if view.hud_shown || view.events.hud_row.get() > 0. {
            self.shapes.draw(canvas, &view.events);
        }
        canvas.restore();
    }

    fn all_but_card(&self, canvas: &Canvas, view: &View, size: (f64, f64), pixels: (i32, i32)) {
        let (w, h) = size;
        canvas.save();
        canvas.translate((w as f32 / 2., 0.));
        canvas.clear(match self.background {
            Background::Plain(c) => c,
            Background::Picture(_) => Color::BLACK,
        });
        if let Some(b) = self.backdrops.get(&pixels) {
            let all = Rect::new(-w / 2., 0., w, h);
            canvas.draw_image_rect(&b.sharp, None, rect(all), &Paint::default());
        }
        layer(canvas, view.opacity(), 0., || {
            self.clock(canvas, view, h);
            self.widgets(canvas, view, h);
            canvas.save();
            canvas.translate((view.shake() as f32, 0.));
            self.user(canvas, view, h);
            canvas.restore();
            self.layout(canvas, view, size);
            self.power(canvas, view, size);
        });
        self.notch(canvas, view);
        canvas.restore();
    }

    fn clock(&self, canvas: &Canvas, view: &View, h: f64) {
        let style = Text {
            // M: capitals 18.5 high.
            size: 26.,
            weight: Weight::SEMI_BOLD,
            color: white(DATE),
            kerning: 0.,
            align: TextAlign::Center,
        };
        // M: the line of the date at 111.5 and that of the time at 227.5 of 956.
        plus(canvas, || {
            self.line(canvas, &view.clock.date, h * 0.1166, style);
            self.line(
                canvas,
                &view.clock.time,
                h * 0.238,
                Text {
                    // M: digits 96 high, which are 0.727 of the size in Inter.
                    size: (h * 0.1004 / 0.727) as f32,
                    weight: Weight::BOLD,
                    color: white(CLOCK),
                    ..style
                },
            );
        });
    }

    /// In the middle, standing on `y`.
    fn line(&self, canvas: &Canvas, text: &str, y: f64, style: Text) {
        let w = self.shapes.wide(text, style);
        let p = self.shapes.paragraph(text, style);
        let mut p = p.borrow_mut();
        p.layout(w as f32 + 1.);
        let top = y - f64::from(p.alphabetic_baseline());
        p.paint(canvas, ((-w / 2.) as f32, top as f32));
    }

    fn widgets(&self, canvas: &Canvas, view: &View, h: f64) {
        if view.pills.is_empty() {
            return;
        }
        let style = Text {
            size: 16.5,
            weight: Weight::SEMI_BOLD,
            // Lighter than the clock, as macOS has it in the menu bar there.
            color: white(0.85),
            kerning: 0.,
            align: TextAlign::Left,
        };
        let wide = |w: &Widget| {
            let text = self.width(&w.text(), style);
            18. + w.icon_width() + if text > 0. { 5. + text } else { 0. }
        };
        let widths: Vec<_> = view
            .pills
            .iter()
            .map(|p| {
                let now = wide(&p.widget);
                let before = p.before.as_ref().map_or(now, wide);
                mix(before, now, p.change.get()) * p.shown.get().clamp(0., 1.)
            })
            .collect();
        let rtl = i18n::language().right_to_left;
        let side = if rtl { -1. } else { 1. };
        let mut x = -widths.iter().sum::<f64>() / 2.;
        // 22 high, at 0.265 of the height while there is a clock.
        let middle = h * 0.265 + 11.;
        plus(canvas, || {
            canvas.translate((-1.5, 0.));
            for (p, w) in view.pills.iter().zip(widths) {
                let shown = p.shown.get().clamp(0., 1.);
                // From above, and away downwards.
                let from = if p.shown.target() > 0. { -22. } else { 22. };
                let at = (side * (x + w / 2.), middle + from * (1. - shown));
                layer(canvas, shown, 4. * (1. - shown), || {
                    let c = p.change.get().clamp(0., 1.);
                    for (widget, part) in [(p.before.as_ref(), 1. - c), (Some(&p.widget), c)] {
                        let Some(widget) = widget else { continue };
                        layer(canvas, part, 4. * (1. - part), || {
                            canvas.save();
                            canvas.translate((at.0 as f32, at.1 as f32));
                            self.pill(canvas, widget, wide(widget), style);
                            canvas.restore();
                        });
                    }
                });
                x += w;
            }
        });
    }

    /// Around (0, 0).
    fn pill(&self, canvas: &Canvas, widget: &Widget, wide: f64, style: Text) {
        let place = |r: Rect| {
            if i18n::language().right_to_left {
                r.mirrored()
            } else {
                r
            }
        };
        let left = -wide / 2. + 9.;
        let icon = widget.icon_width();
        canvas.save();
        let at = place(Rect::new(left, -8., icon, 16.)).middle();
        canvas.translate((at.0 as f32, 0.));
        widget.icon(canvas, style.color);
        canvas.restore();
        let text = widget.text();
        if !text.is_empty() {
            let from = left + icon + 5.;
            let at = place(Rect::new(from, -11., wide / 2. - 9. - from, 22.));
            self.shapes.text(canvas, &text, at, style);
        }
    }

    fn width(&self, text: &str, style: Text) -> f64 {
        if text.is_empty() {
            return 0.;
        }
        self.shapes.wide(text, style).ceil()
    }

    fn card(&mut self, canvas: &Canvas, view: &View, size: (f64, f64), pixels: (i32, i32)) {
        let p = view.card.get();
        if p < 0.002 {
            return;
        }
        let at = view.card_at(size);
        // It comes from a quarter of its size and leaves to 0.95.
        let small = if view.card_wanted() { 0.25 } else { 0.95 };
        let s = mix(small, 1., p);
        let light = self.backdrops.get(&pixels).is_some_and(|b| b.white);
        let light = light && view.style != Style::Frosted;
        layer(canvas, p.clamp(0., 1.), 0., || {
            scaled(canvas, at.middle(), (s, s), || {
                self.panel(canvas, view.style, at, size, pixels);
                // Its light is added to the glass. On white it is dark and taken away instead.
                let mut paint = Paint::default();
                if light {
                    paint.set_blend_mode(BlendMode::Multiply);
                    #[rustfmt::skip]
                    let inverted = [
                        -1., 0., 0., 0., 1.,
                        0., -1., 0., 0., 1.,
                        0., 0., -1., 0., 1.,
                        0., 0., 0., 1., 0.,
                    ];
                    paint.set_color_filter(color_filters::matrix_row_major(&inverted, None));
                } else {
                    paint.set_blend_mode(BlendMode::Plus);
                }
                canvas.save();
                canvas.translate((0., at.y as f32));
                let all = rect(Rect::new(at.x, 0., at.w, at.h));
                canvas.save_layer(&SaveLayerRec::default().bounds(&all).paint(&paint));
                self.shapes.now_playing(canvas, &view.player);
                canvas.restore();
                // A picture stays what it is.
                let art = view.player.artwork_at();
                let rtl = i18n::language().right_to_left;
                let art = if rtl { art.mirrored() } else { art };
                self.shapes.artwork(canvas, &view.player, art, 12.);
                canvas.restore();
            });
        });
    }

    fn panel(
        &self,
        canvas: &Canvas,
        style: Style,
        at: Rect,
        (w, h): (f64, f64),
        pixels: (i32, i32),
    ) {
        let shape = squircle(at, RADIUS);
        let behind = self.backdrops.get(&pixels);
        if let Some(b) = behind {
            // Only the clear one is known. The blur of the other two is Apple's, so that is an
            // estimate, as is how dark they are.
            let image = if style == Style::Clear {
                &b.sharp
            } else {
                &b.blurred
            };
            let (iw, ih) = (image.width() as f32, image.height() as f32);
            let mut place = Matrix::scale((w as f32 / iw, h as f32 / ih));
            place.post_translate((-w as f32 / 2., 0.));
            let smooth = SamplingOptions::from(FilterMode::Linear);
            let shader = image.to_shader((TileMode::Clamp, TileMode::Clamp), smooth, &place);
            let mut paint = fill(Color::WHITE);
            let mut matrix = ColorMatrix::default();
            matrix.set_saturation(1.05);
            paint.set_color_filter(color_filters::matrix(&matrix, None));
            let bent = shader.as_ref().and_then(|s| {
                let effect = self.glass.as_ref().filter(|_| style != Style::Frosted)?;
                let middle = at.middle();
                let values: [f32; 5] = [
                    middle.0 as f32,
                    middle.1 as f32,
                    at.w as f32 / 2.,
                    at.h as f32 / 2.,
                    RADIUS as f32,
                ];
                let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_ne_bytes()).collect();
                effect.make_shader(Data::new_copy(&bytes), &[s.clone().into()], None)
            });
            paint.set_shader(bent.or(shader));
            canvas.draw_path(&shape, &paint);
        }
        let dark = match style {
            Style::Clear => 0.,
            _ if behind.is_some_and(|b| b.white) => 0.,
            Style::Glass => 0.22,
            Style::Frosted => 0.4,
        };
        canvas.draw_path(
            &shape,
            &fill(Color::from_argb((dark * 255.) as u8, 0, 0, 0)),
        );
        let ring = |out: f64, radius: f64, mut paint: Paint, mode: BlendMode| {
            let r = Rect::new(at.x - out, at.y - out, at.w + 2. * out, at.h + 2. * out);
            paint.set_blend_mode(mode);
            canvas.draw_path(&squircle(r, radius), &paint);
        };
        let black = |alpha: f64| stroke(Color::from_argb((alpha * 255.) as u8, 0, 0, 0), 1.);
        if style == Style::Frosted {
            ring(0.25, 30.25, black(0.25 * 0.75), BlendMode::SrcOver);
            ring(-0.5, 29.5, stroke(white(0.08 * 0.9), 1.), BlendMode::Plus);
            return;
        }
        ring(0.5, 30.5, black(0.1375), BlendMode::SrcOver);
        let mut light = stroke(Color::WHITE, 1.);
        let point = |x: f64, y: f64| ((at.x + x * at.w) as f32, (at.y + y * at.h) as f32);
        draw::shade(
            &mut light,
            point(1., 0.),
            point(-0.178_138, 0.299_679),
            &[0., 0.5, 1., 1., 1., 0.5, 0.].map(|a| white(a * 0.2)),
            Some(&[0., 0.125, 0.25, 0.5, 0.75, 0.875, 1.]),
        );
        ring(-0.5, 29.5, light, BlendMode::Plus);
    }

    fn user(&self, canvas: &Canvas, view: &View, h: f64) {
        // M: 47 wide, with its middle 141 above the lower edge.
        let y = h - 141.;
        let round = Rect::new(-23.5, y - 23.5, 47., 47.);
        if let Some(picture) = &view.user.picture {
            canvas.save();
            canvas.clip_rrect(RRect::new_oval(rect(round)), None, true);
            let smooth = SamplingOptions::from(skia_safe::CubicResampler::mitchell());
            let paint = fill(Color::WHITE);
            canvas.draw_image_rect_with_sampling_options(
                picture,
                None,
                rect(round),
                smooth,
                &paint,
            );
            canvas.restore();
        } else {
            canvas.draw_circle((0., y as f32), 23.5, &fill(white(0.25)));
            canvas.save();
            canvas.clip_rrect(RRect::new_oval(rect(round)), None, true);
            canvas.draw_circle((0., y as f32 - 5.), 8., &fill(white(0.85)));
            canvas.draw_circle((0., y as f32 + 22.), 15.5, &fill(white(0.85)));
            canvas.restore();
        }
        // M: the name stands on 87 from below, the line under it on 57.
        let name = Text {
            size: 16.,
            weight: Weight::BOLD,
            color: Color::WHITE,
            kerning: 0.,
            align: TextAlign::Center,
        };
        shaded(canvas, || self.line(canvas, &view.user.name, h - 87., name));

        let typed = view.field.get().clamp(0., 1.);
        let hint = Text {
            size: 13.,
            weight: Weight::SEMI_BOLD,
            color: white(DATE + 0.3),
            ..name
        };
        // A notice stays to be read while one types again.
        let below = view.notice.is_some() || view.caps_lock;
        layer(canvas, if below { 1. } else { 1. - typed }, 0., || {
            let y = h - 57. + if below { 30. * typed } else { 0. };
            shaded(canvas, || self.line(canvas, &view.hint(), y, hint));
        });
        if let Some(layout) = view.layout.as_ref().filter(|_| !below) {
            layer(canvas, typed, 0., || {
                shaded(canvas, || self.line(canvas, &layout.name, h - 27., hint));
            });
        }
        layer(canvas, typed, 0., || self.field(canvas, view, h));
    }

    /// A dot for each letter. E: no capture shows it while one types.
    fn field(&self, canvas: &Canvas, view: &View, h: f64) {
        let at = View::field_at(h);
        let y = at.middle().1;
        let active = view.active.is_some();
        let light = if active { 0.3 } else { 0.22 };
        canvas.draw_path(&squircle(at, 14.), &fill(white(light)));
        if active {
            let ring = Rect::new(at.x - 1., at.y - 1., at.w + 2., at.h + 2.);
            canvas.draw_path(&squircle(ring, 15.), &stroke(white(0.85), 1.5));
        }
        if let Some(layout) = &view.layout {
            let style = Text {
                size: 11.,
                weight: Weight::BOLD,
                color: Color::WHITE,
                kerning: 0.,
                align: TextAlign::Center,
            };
            let wide = (self.width(&layout.short, style) + 11.).max(26.);
            let start = at_start(Rect::new(at.x + 7., y - 9., wide, 18.));
            canvas.draw_path(&squircle(start, 9.), &fill(white(0.28)));
            self.shapes.text(canvas, &layout.short, start, style);
        }
        let end = View::eye_at(h).middle().0;
        let icon = |icon: Icon, x: f64, size: f64, color: Color| {
            canvas.save();
            canvas.translate((x as f32, y as f32));
            icon.draw(canvas, size, color);
            canvas.restore();
        };
        // It crosses out what is to be seen now, so it says what is, not what a click does.
        let (eye, light) = if view.revealed.is_some() {
            (Icon::Eye, 1.)
        } else {
            (Icon::EyeSlash, 0.65)
        };
        icon(eye, end, 16., white(light));
        if view.caps_lock {
            icon(Icon::CapsLock, end - end.signum() * 21., 14., Color::WHITE);
        }
        if view.checks {
            // It is out of sight that it was typed, so three dots say that something happens.
            for i in -1..=1 {
                canvas.draw_circle((i as f32 * 10., y as f32), 2.5, &fill(white(0.5)));
            }
            return;
        }
        let side = if i18n::language().right_to_left {
            -1.
        } else {
            1.
        };
        if let Some(password) = view.revealed.as_ref().filter(|p| !p.is_empty()) {
            let style = Text {
                size: 14.,
                weight: Weight::MEDIUM,
                color: Color::WHITE,
                kerning: 0.,
                align: TextAlign::Left,
            };
            let place = Rect::new(-TYPED / 2., at.y, TYPED, at.h);
            let (wide, left) = self.shapes.secret(canvas, password.text(), place, style);
            if view.caret() {
                let x = (wide / 2. + 3.) * if left { -1. } else { 1. };
                caret(canvas, x, y);
            }
            return;
        }
        let n = view.letters.min(13) as f64;
        for i in 0..view.letters.min(13) {
            let x = (i as f64 - (n - 1.) / 2.) * 10.5;
            canvas.draw_circle((x as f32, y as f32), 3.5, &fill(Color::WHITE));
        }
        // After the last dot, or before the text that says what belongs here.
        let end = if view.letters > 0 {
            (n - 1.) / 2. * 10.5 + 8.
        } else {
            let style = Text {
                size: 13.,
                weight: Weight::MEDIUM,
                color: white(0.6),
                kerning: 0.,
                align: TextAlign::Center,
            };
            let text = tr!("lock-password");
            self.shapes.text(canvas, &text, at, style);
            -self.width(&text, style) / 2. - 4.
        };
        if view.caret() {
            caret(canvas, side * end, y);
        }
    }

    fn power(&self, canvas: &Canvas, view: &View, size: (f64, f64)) {
        let places = view.power_at(size);
        for ((c, r), light) in Choice::ALL.into_iter().zip(places).zip(&view.lights) {
            let (x, y) = r.middle();
            let (middle, half) = ((x as f32, y as f32), (r.w / 2.) as f32);
            let light = light.get().clamp(0., 1.);
            // Dark under the light, to be seen on a bright picture.
            canvas.draw_circle(middle, half, &fill(Color::from_argb(50, 0, 0, 0)));
            let face = if view.power.armed() == Some(c) {
                Color::from_rgb(255, 69, 58)
            } else {
                white(mix(0.16, 0.36, light))
            };
            canvas.draw_circle(middle, half, &fill(face));
            if view.power.selected == Some(c) {
                canvas.draw_circle(middle, half + 1., &stroke(white(0.85), 1.5));
            }
            canvas.save();
            canvas.translate(middle);
            power_icon(canvas, c, white(mix(0.85, 1., light)));
            canvas.restore();
        }
        let rtl = i18n::language().right_to_left;
        let style = Text {
            size: 13.,
            weight: Weight::SEMI_BOLD,
            color: Color::WHITE,
            kerning: 0.,
            align: if rtl {
                TextAlign::Left
            } else {
                TextAlign::Right
            },
        };
        let first = places[0];
        let at = if rtl {
            Rect::new(first.x + first.w + 14., first.y, 260., first.h)
        } else {
            Rect::new(first.x - 14. - 260., first.y, 260., first.h)
        };
        layer(canvas, view.label.get().clamp(0., 1.), 0., || {
            shaded(canvas, || {
                self.shapes.text(canvas, &view.labelled, at, style);
            });
        });
    }

    fn layout(&self, canvas: &Canvas, view: &View, size: (f64, f64)) {
        let Some(Layout { name, .. }) = &view.layout else {
            return;
        };
        let style = Text {
            size: 13.,
            weight: Weight::MEDIUM,
            color: Color::WHITE,
            kerning: 0.,
            align: if i18n::language().right_to_left {
                TextAlign::Left
            } else {
                TextAlign::Right
            },
        };
        // The field has it too.
        layer(canvas, 1. - view.field.get().clamp(0., 1.), 0., || {
            shaded(canvas, || {
                self.shapes.text(canvas, name, view.layout_at(size), style);
            });
        });
    }

    fn notch(&self, canvas: &Canvas, view: &View) {
        let p = view.locked.get();
        let (w, h) = view.notch;
        let (w, top, bottom) = (w + LOCKED_WIDTH * p, mix(5., 8., p), mix(10., 11.5, p));
        let shape = draw::notch(w, h, top, bottom);
        canvas.draw_path(&shape, &fill(Color::BLACK));
        canvas.save();
        canvas.clip_path(&shape, None, true);
        let shown = p.clamp(0., 1.);
        layer(canvas, shown, 10. * (1. - shown), || {
            let side = if i18n::language().right_to_left {
                1.
            } else {
                -1.
            };
            // In a square of 20, 7 from the edge.
            let x = side * (w / 2. - 7. - 10.);
            canvas.save();
            canvas.translate((x as f32, (h / 2. - 0.5) as f32));
            padlock(canvas, view.shackle.get(), white(0.9));
            canvas.restore();
        });
        canvas.restore();
    }
}

/// For texts that go to the left it is on the other side.
fn at_start(r: Rect) -> Rect {
    if i18n::language().right_to_left {
        r.mirrored()
    } else {
        r
    }
}

fn caret(canvas: &Canvas, x: f64, y: f64) {
    let (x, y) = (x as f32, y as f32);
    canvas.draw_line((x, y - 7.), (x, y + 7.), &stroke(Color::WHITE, 1.5));
}

/// What `draw` shows is added to what is behind it, as light.
fn plus(canvas: &Canvas, draw: impl FnOnce()) {
    let mut paint = Paint::default();
    paint.set_blend_mode(BlendMode::Plus);
    canvas.save_layer(&SaveLayerRec::default().paint(&paint));
    draw();
    canvas.restore();
}

/// With a soft shadow, to be read on a bright picture.
fn shaded(canvas: &Canvas, draw: impl FnOnce()) {
    let shadow = Color::from_argb(90, 0, 0, 0);
    let mut paint = Paint::default();
    paint.set_image_filter(image_filters::drop_shadow(
        (0., 1.),
        (4., 4.),
        shadow,
        None,
        None,
        None,
    ));
    canvas.save_layer(&SaveLayerRec::default().paint(&paint));
    draw();
    canvas.restore();
}

/// In a square of 16 around (0, 0).
fn power_icon(canvas: &Canvas, choice: Choice, color: Color) {
    let line = stroke(color, 1.8);
    let round = skia_safe::Rect::from_xywh(-6.2, -6.2, 12.4, 12.4);
    match choice {
        Choice::Sleep => Icon::Moon.draw(canvas, 18., color),
        Choice::Restart => {
            canvas.draw_arc(round, -20., -310., false, &line);
            canvas.draw_line((6.4, -6.6), (6.4, -2.2), &line);
            canvas.draw_line((6.4, -2.2), (2., -2.2), &line);
        }
        Choice::ShutDown => {
            canvas.draw_arc(round, -55., 290., false, &line);
            canvas.draw_line((0., -7.4), (0., -1.), &line);
        }
    }
}

/// In a square of 20 around (0, 0). To open, the shackle is mirrored at the right edge of the square
/// and then moved back, so that it turns over like a page.
fn padlock(canvas: &Canvas, open: f64, color: Color) {
    let body = skia_safe::Rect::from_xywh(-5.25, -1.2, 10.5, 8.2);
    canvas.save();
    canvas.translate((-1.25 * open as f32, 0.));
    canvas.draw_rrect(RRect::new_rect_xy(body, 2., 2.), &fill(color));
    canvas.restore();

    let turn = |x: f32| 10. + (x - 10.) * (1. - 2. * open as f32) - 16.25 * open as f32;
    let mut b = PathBuilder::new();
    b.move_to((turn(-3.1), -0.6));
    b.line_to((turn(-3.1), -4.));
    b.cubic_to((turn(-3.1), -8.2), (turn(3.1), -8.2), (turn(3.1), -4.));
    b.line_to((turn(3.1), -0.6));
    canvas.draw_path(&b.detach(), &stroke(color, 1.7));
}

/// Of 20x20 points most are white, and the rest is bright.
fn nearly_white(luma: &[f32]) -> bool {
    let n = luma.len().max(1) as f32;
    let white = luma.iter().filter(|l| **l >= 0.92).count() as f32;
    luma.iter().sum::<f32>() / n >= 0.88 && white / n >= 0.85
}

impl Backdrop {
    /// Covers the display as the wallpaper does: the middle of it, without bars.
    fn new(image: &Image, (w, h): (i32, i32), card: Rect, size: (f64, f64)) -> Option<Self> {
        let (iw, ih) = (image.width() as f32, image.height() as f32);
        let s = (w as f32 / iw).max(h as f32 / ih);
        let (cw, ch) = (w as f32 / s, h as f32 / s);
        let from = skia_safe::Rect::from_xywh((iw - cw) / 2., (ih - ch) / 2., cw, ch);
        let smooth =
            SamplingOptions::new(skia_safe::FilterMode::Linear, skia_safe::MipmapMode::Linear);
        let part = |size: (i32, i32), paint: &Paint| {
            let mut s = skia_safe::surfaces::raster_n32_premul(size)?;
            s.canvas().draw_image_rect_with_sampling_options(
                image,
                Some((&from, SrcRectConstraint::Fast)),
                skia_safe::Rect::from_wh(size.0 as f32, size.1 as f32),
                smooth,
                paint,
            );
            Some(s.image_snapshot())
        };
        let mut blur = Paint::default();
        let sigma = h as f32 / 4. * 0.02;
        blur.set_image_filter(image_filters::blur(
            (sigma, sigma),
            TileMode::Clamp,
            None,
            None,
        ));
        // Not larger than the file is.
        let less = s.max(1.);
        let sharp = ((w as f32 / less) as i32, (h as f32 / less) as i32);
        let blurred = part(((w / 4).max(1), (h / 4).max(1)), &blur)?;
        let mut small = skia_safe::surfaces::raster_n32_premul((20, 20))?;
        let (sx, sy) = (
            f64::from(blurred.width()) / size.0,
            f64::from(blurred.height()) / size.1,
        );
        let x = card.x + size.0 / 2.;
        let behind = rect(Rect::new(x * sx, card.y * sy, card.w * sx, card.h * sy));
        small.canvas().draw_image_rect_with_sampling_options(
            &blurred,
            Some((&behind, SrcRectConstraint::Fast)),
            skia_safe::Rect::from_wh(20., 20.),
            smooth,
            &Paint::default(),
        );
        let small = small.image_snapshot();
        let pixels = small.peek_pixels()?;
        let luma: Vec<_> = (0..400)
            .map(|i| {
                let c = Color4f::from(pixels.get_color((i % 20, i / 20)));
                0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
            })
            .collect();
        Some(Self {
            white: nearly_white(&luma),
            sharp: part((sharp.0.max(1), sharp.1.max(1)), &Paint::default())?,
            blurred,
        })
    }
}

impl Pill {
    fn leave(mut self) -> Self {
        self.shown.to(0., motion::PILL);
        self
    }
}

impl Widget {
    fn text(&self) -> String {
        match self {
            Self::Battery { minutes } => match (minutes / 60, minutes % 60) {
                (0, m) => tr!("lock-minutes", minutes = m),
                (h, 0) => tr!("lock-hours", hours = h),
                (h, m) => tr!("lock-hours-minutes", hours = h, minutes = m),
            },
            Self::Device { percent, .. } | Self::Umbrella { chance: percent } => {
                percent.map_or_else(String::new, |p| format!("{p}\u{200A}%"))
            }
            Self::Focus { name, .. } => name.clone(),
            Self::Event { start, title } => {
                if title.chars().count() > 18 {
                    let title: String = title.chars().take(15).collect();
                    format!("{start} {title}...")
                } else {
                    format!("{start} {title}")
                }
            }
            Self::Weather { degrees, .. } => format!("{degrees}°"),
            Self::Sun { time, .. } => time.clone(),
        }
    }

    const fn icon_width(&self) -> f64 {
        match self {
            Self::Battery { .. } => 11.,
            Self::Event { .. } | Self::Focus { .. } => 15.,
            Self::Device { .. } | Self::Umbrella { .. } => 16.,
            Self::Weather { .. } | Self::Sun { .. } => 19.,
        }
    }

    fn icon(&self, canvas: &Canvas, color: Color) {
        let line = stroke(color, 1.5);
        let f = fill(color);
        let bar = |x: f32, y: f32, w: f32, h: f32, r: f32| {
            RRect::new_rect_xy(skia_safe::Rect::from_xywh(x, y, w, h), r, r)
        };
        match self {
            Self::Battery { .. } => {
                let bolt = [
                    (1.6, -7.),
                    (-4.2, 1.),
                    (-0.6, 1.),
                    (-1.6, 7.),
                    (4.2, -1.),
                    (0.6, -1.),
                ];
                draw::soft(canvas, &bolt, 0.6, color);
            }
            // Phosphor leaves some room in its square.
            Self::Device { icon, .. } => icon.draw(canvas, 18., color),
            Self::Focus { icon, .. } => icon.draw(canvas, 17., color),
            Self::Event { .. } => {
                canvas.draw_rrect(bar(-6.5, -6., 13., 12.5, 2.8), &line);
                canvas.draw_rect(skia_safe::Rect::from_xywh(-6.5, -4., 13., 2.6), &f);
                for (x, y) in [(-3., 1.), (0., 1.), (3., 1.), (-3., 3.8), (0., 3.8)] {
                    canvas.draw_circle((x, y), 0.9, &f);
                }
            }
            Self::Weather { sky, night, .. } => weather(canvas, *sky, *night, color),
            Self::Sun { rises, .. } => {
                canvas.draw_arc(
                    skia_safe::Rect::from_xywh(-4., -1., 8., 8.),
                    180.,
                    180.,
                    true,
                    &f,
                );
                canvas.draw_line((-7.5, 5.6), (7.5, 5.6), &line);
                let (from, to) = if *rises { (-3.4, -7.) } else { (-7., -3.4) };
                canvas.draw_line((0., from), (0., to), &line);
                let back = to + if *rises { 1.8 } else { -1.8 };
                canvas.draw_line((-1.9, back), (0., to), &line);
                canvas.draw_line((1.9, back), (0., to), &line);
                for (a, b) in [((-6.6, 0.4), (-5.6, 1.)), ((6.6, 0.4), (5.6, 1.))] {
                    canvas.draw_line(a, b, &line);
                }
            }
            Self::Umbrella { .. } => {
                canvas.draw_arc(
                    skia_safe::Rect::from_xywh(-7.2, -6.2, 14.4, 13.),
                    180.,
                    180.,
                    true,
                    &f,
                );
                let mut b = PathBuilder::new();
                b.move_to((0., 0.));
                b.line_to((0., 5.));
                b.cubic_to((0., 7.4), (-3.2, 7.4), (-3.2, 5.));
                canvas.draw_path(&b.detach(), &line);
            }
        }
    }
}

fn weather(canvas: &Canvas, sky: Sky, night: bool, color: Color) {
    let f = fill(color);
    let line = stroke(color, 1.5);
    let sun = |x: f32, y: f32, s: f32| {
        canvas.save();
        canvas.translate((x, y));
        canvas.scale((s, s));
        if night {
            Icon::Moon.draw(canvas, 17., color);
        } else {
            canvas.draw_circle((0., 0.), 3.4, &f);
            for i in 0..8 {
                canvas.save();
                canvas.rotate(i as f32 * 45., None);
                canvas.draw_line((0., -5.6), (0., -7.3), &line);
                canvas.restore();
            }
        }
        canvas.restore();
    };
    match sky {
        Sky::Clear => return sun(0., 0., 1.),
        Sky::PartlyCloudy => sun(3.6, -3.4, 0.62),
        Sky::Wind => {
            for (y, from, to) in [(-3.6, -7., 3.), (0., -7., 6.), (3.6, -4., 4.)] {
                let mut b = PathBuilder::new();
                b.move_to((from, y));
                b.line_to((to, y));
                b.cubic_to((to + 3., y), (to + 3., y - 3.4), (to, y - 3.));
                canvas.draw_path(&b.detach(), &line);
            }
            return;
        }
        _ => {}
    }
    let low = if matches!(sky, Sky::Cloudy | Sky::PartlyCloudy) {
        2.
    } else {
        0.
    };
    let mut b = PathBuilder::new();
    b.add_circle((-3.4, low), 3.3, None);
    b.add_circle((0.6, low - 2.4), 4.2, None);
    b.add_circle((4.4, low + 0.4), 2.9, None);
    let base = skia_safe::Rect::from_ltrb(-3.4, low - 1., 4.4, low + 3.3);
    b.add_rect(base, None, None);
    let cloud = b.detach();
    if sky == Sky::PartlyCloudy {
        // A gap between it and the sun.
        let mut gap = stroke(Color::BLACK, 2.4);
        gap.set_style(skia_safe::PaintStyle::StrokeAndFill);
        gap.set_blend_mode(BlendMode::DstOut);
        canvas.draw_path(&cloud, &gap);
    }
    canvas.draw_path(&cloud, &f);
    for x in [-3.6f32, 0., 3.6] {
        match sky {
            Sky::Rain => drop(canvas.draw_line((x + 0.6, 5.), (x - 0.4, 7.4), &line)),
            Sky::Snow => drop(canvas.draw_circle((x, 6.2), 1., &f)),
            Sky::Fog => drop(canvas.draw_line((x - 1.8, 6.), (x + 1.8, 6.), &line)),
            _ => {}
        }
    }
    if sky == Sky::Storm {
        let bolt = [(1., 4.2), (-1.6, 6.4), (0.2, 6.4), (-0.8, 8.4)];
        for pair in bolt.windows(2) {
            canvas.draw_line(pair[0], pair[1], &stroke(color, 1.3));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::auth::{Answer, Finger};
    use crate::lock::prompt::{Do, Key};

    fn view() -> View {
        View::new(&Options {
            safe: true,
            ..Options::default()
        })
    }

    fn run(v: &mut View, seconds: f64) -> Motion {
        let end = v.now + seconds;
        let mut m = Motion::Still;
        while v.now < end {
            m = v.advance(v.now + 1. / 120.);
        }
        m
    }

    #[test]
    fn comes_to_rest() {
        let mut v = view();
        assert_eq!(run(&mut v, 0.1), Motion::Full);
        assert_eq!(run(&mut v, 3.), Motion::Still);
        v.set_widgets(vec![Widget::Focus {
            icon: Icon::Moon,
            name: "x".into(),
        }]);
        assert_eq!(run(&mut v, 0.1), Motion::Full);
        assert_eq!(run(&mut v, 3.), Motion::Still);
        v.set_media(
            Some(Media {
                title: "a".into(),
                ..Media::default()
            }),
            v.now,
        );
        assert_eq!(run(&mut v, 0.2), Motion::Full);
        assert_eq!(run(&mut v, 5.), Motion::Still, "it is paused");
        v.set_media(None, v.now);
        run(&mut v, 3.);
        assert_eq!(v.card.get(), 0.);
    }

    #[test]
    fn a_wrong_password_shakes_and_says_so() {
        let (mut v, mut p, k) = (view(), Prompt::new(), Keyboard::new());
        run(&mut v, 3.);
        p.key(Key::Type, b"a", v.now);
        assert!(matches!(p.key(Key::Enter, b"", v.now), Do::Check(1, _)));
        p.answer(1, Answer::No(None), v.now);
        v.show(&p, &k, v.now);
        assert_eq!(v.hint(), tr!("lock-wrong"));
        run(&mut v, 0.05);
        assert!(v.shake() != 0.);
        assert_eq!(run(&mut v, 2.), Motion::Still);
        assert_eq!(v.shake(), 0.);
        p.finger(Finger::Yes, v.now);
        assert!(p.is_open());
        let wait = v.open(v.now);
        run(&mut v, wait);
        assert!(v.shackle.get() > 0.95, "one sees that it opens");
    }

    #[test]
    fn enter_opens_the_field_and_its_line_blinks_for_a_while() {
        let (mut v, mut p, k) = (view(), Prompt::new(), Keyboard::new());
        run(&mut v, 3.);
        assert!(!v.caret() && v.next_event().is_none());
        p.key(Key::Enter, b"", v.now);
        v.show(&p, &k, v.now);
        assert!(v.caret());
        run(&mut v, motion::BLINK + 0.02);
        assert!(!v.caret() && v.field.get() > 0.9);
        let mut steps = 0;
        while let Some(t) = v.next_event() {
            v.advance(t);
            steps += 1;
            assert!(steps < 40, "it would never sleep");
        }
        assert!(steps > 10 && v.caret(), "then it stays");
        p.key(Key::Escape, b"", v.now);
        v.show(&p, &k, v.now);
        run(&mut v, 2.);
        assert!(v.field.get() < 0.01 && !v.caret());
    }

    #[test]
    fn the_pointer_finds_the_buttons_and_the_field() {
        let size = (1344., 873.);
        let mut v = view();
        run(&mut v, 3.);
        let at = |(x, y): (f64, f64)| (x + size.0 / 2., y);
        for (c, r) in Choice::ALL.into_iter().zip(v.power_at(size)) {
            let hit = v.pointer(&Pointer::Down, at(r.middle()), size, 3.);
            assert_eq!(hit, Some(Hit::Power(c)));
            assert_eq!(v.pointer(&Pointer::Moved, at(r.middle()), size, 3.), None);
            assert_eq!(v.power.hovered, Some(c));
        }
        v.pointer(&Pointer::Left, (0., 0.), size, 3.);
        assert_eq!(v.power.hovered, None);
        let hit = v.pointer(&Pointer::Down, at((0., size.1 - 61.)), size, 3.);
        assert_eq!(hit, Some(Hit::Password));
        assert_eq!(v.pointer(&Pointer::Down, at((0., 300.)), size, 3.), None);
    }

    #[test]
    fn the_field_has_a_layout_and_an_eye() {
        let size = (1344., 873.);
        let (mut v, mut p, k) = (view(), Prompt::new(), Keyboard::new());
        run(&mut v, 3.);
        let at = |r: Rect| (r.middle().0 + size.0 / 2., r.middle().1);
        let (eye, badge) = (at(View::eye_at(size.1)), at(View::badge_at(size.1)));
        let hit = v.pointer(&Pointer::Down, eye, size, 3.);
        assert_eq!(hit, Some(Hit::Password), "there is no eye yet");
        p.key(Key::Type, "aس".as_bytes(), v.now);
        v.show(&p, &k, v.now);
        v.layout = Some(Layout {
            name: "Arabic".into(),
            short: "AR".into(),
        });
        let click = |v: &mut View, at| v.pointer(&Pointer::Down, at, size, 3.);
        assert_eq!(click(&mut v, eye), Some(Hit::Reveal));
        assert_eq!(click(&mut v, badge), Some(Hit::Layout));
        assert_eq!(click(&mut v, (size.0 / 2., eye.1)), Some(Hit::Password));
        p.reveal(v.now);
        v.show(&p, &k, v.now);
        assert_eq!(v.revealed.as_ref().unwrap().text(), "aس");
        let before = v.looks(1.);
        p.key(Key::Backspace, b"", v.now);
        p.key(Key::Type, b"b", v.now);
        v.show(&p, &k, v.now);
        assert!(v.looks(1.) != before, "as long, but another one");
        p.reveal(v.now);
        v.show(&p, &k, v.now);
        assert!(v.revealed.is_none());
    }

    #[test]
    fn pills_keep_their_order_and_leave() {
        let mut v = view();
        let battery = |minutes| Widget::Battery { minutes };
        let focus = Widget::Focus {
            icon: Icon::Moon,
            name: "x".into(),
        };
        v.set_widgets(vec![battery(65), focus.clone()]);
        run(&mut v, 2.);
        v.set_widgets(vec![battery(64), focus.clone()]);
        assert_eq!(v.pills.len(), 2);
        assert!(v.pills[0].before.is_some() && v.pills[1].before.is_none());
        run(&mut v, 2.);
        assert!(v.pills[0].before.is_none());
        v.set_widgets(vec![focus.clone()]);
        assert_eq!(v.pills.len(), 2, "it is still seen");
        v.set_widgets(vec![battery(60), focus.clone()]);
        assert_eq!(v.pills.len(), 2, "it came back before it had left");
        v.set_widgets(vec![focus]);
        assert_eq!(run(&mut v, 2.), Motion::Still);
        assert_eq!(v.pills.len(), 1);
    }

    #[test]
    fn texts_of_widgets() {
        let text = |minutes| Widget::Battery { minutes }.text();
        assert_eq!([text(45), text(120), text(65)], ["45m", "2h", "1h 5m"]);
        let event = |title: &str| {
            let (start, title) = ("9:30".into(), title.into());
            Widget::Event { start, title }.text()
        };
        assert_eq!(event("Exactly eighteen c"), "9:30 Exactly eighteen c");
        assert_eq!(event("A title with too many"), "9:30 A title with to...");
        assert_eq!(
            Widget::Device {
                icon: Icon::Headphones,
                percent: None
            }
            .text(),
            ""
        );
    }

    #[test]
    fn a_paused_song_leaves_after_ten_minutes() {
        let mut v = view();
        let song = |playing| {
            Some(Media {
                title: "a".into(),
                playing,
                ..Media::default()
            })
        };
        v.set_media(song(true), 0.);
        assert_eq!(v.next_event(), None);
        v.set_media(song(false), 5.);
        v.set_media(song(false), 50.);
        assert_eq!(v.next_event(), Some(605.));
        v.advance(604.);
        assert!(v.card_wanted());
        v.advance(606.);
        assert!(!v.card_wanted() && v.next_event().is_none());
        v.set_media(song(true), 700.);
        assert!(v.card_wanted());
    }

    fn with(change: fn(&mut Config)) -> View {
        let mut o = Options {
            safe: true,
            ..Options::default()
        };
        change(&mut o.config);
        View::new(&o)
    }

    fn song(playing: bool) -> Option<Media> {
        Some(Media {
            title: "a".into(),
            playing,
            ..Media::default()
        })
    }

    #[test]
    fn a_paused_song_leaves_as_the_user_wants_it() {
        let mut v = with(|c| c.hide_idle_duration = 5.);
        v.set_media(song(false), 1.);
        assert_eq!(v.next_event(), Some(301.));
        let mut v = with(|c| c.hide_idle_duration = 0.);
        v.set_media(song(true), 1.);
        assert!(v.card_wanted());
        v.set_media(song(false), 2.);
        assert!(!v.card_wanted() && v.next_event().is_none(), "at once");
        v.set_media(song(true), 3.);
        assert!(v.card_wanted());
    }

    #[test]
    fn the_card_goes_up_and_has_a_row_for_the_volume() {
        let size = (1344., 873.);
        let usual = view().card_at(size);
        let up = with(|c| c.now_playing_widget_offset = 30.).card_at(size);
        assert_eq!((up.y, up.h), (usual.y - 30., 175.));

        let mut v = with(|c| c.show_volume_control = true);
        v.set_sound(
            Sound {
                volume: 0.5,
                known: true,
                ..Sound::default()
            },
            0.,
        );
        assert!(!v.has_slider());
        v.set_media(song(true), 0.);
        run(&mut v, 2.);
        assert!(v.has_slider());
        let card = v.card_at(size);
        assert_eq!((card.h, card.y + card.h), (207., usual.y + usual.h));

        let now = v.now;
        let click = |v: &mut View, (x, y): (f64, f64)| {
            let at = (x + size.0 / 2., y + card.y);
            v.pointer(&Pointer::Moved, at, size, now);
            v.pointer(&Pointer::Down, at, size, now);
            v.pointer(&Pointer::Up, at, size, now)
        };
        let output = v.player.control(Control::Output).middle();
        assert_eq!(click(&mut v, output), None, "the row stays");
        v.pointer(&Pointer::Left, (0., 0.), size, now);
        run(&mut v, 1.);
        assert_eq!(v.player.output.get(), 1.);
        let [_, bar, _] = v.player.volume_at();
        let hit = click(&mut v, (bar.x + bar.w / 4., bar.middle().1));
        let Some(Hit::Media(Action::Volume(volume))) = hit else {
            panic!("{hit:?}");
        };
        assert!((volume - 0.25).abs() < 0.01);
    }

    #[test]
    fn the_output_button_does_nothing_without_the_row() {
        let mut v = view();
        let size = (1344., 873.);
        let known = true;
        v.set_sound(
            Sound {
                known,
                ..Sound::default()
            },
            0.,
        );
        v.set_media(song(true), 0.);
        run(&mut v, 2.);
        let (x, y) = v.player.control(Control::Output).middle();
        let at = (x + size.0 / 2., y + v.card_at(size).y);
        for what in [Pointer::Moved, Pointer::Down, Pointer::Up] {
            assert_eq!(v.pointer(&what, at, size, v.now), None);
        }
        run(&mut v, 1.);
        assert_eq!(v.player.output.get(), 0.);
    }

    #[test]
    fn a_hud_takes_the_place_of_the_padlock() {
        let mut v = view();
        run(&mut v, 3.);
        v.show_hud(Hud::new(HudKind::Charging, 0.5), v.now);
        v.show_hud(Hud::new(HudKind::Volume, 0.5), v.now);
        run(&mut v, 0.1);
        assert!(!v.hud_shown, "the padlock leaves first");
        run(&mut v, 1.);
        assert_eq!(v.events.view(), Shows::Hud(HudKind::Volume));
        assert!(v.locked.get() < 0.01);
        // Another one: no padlock between the two.
        v.show_hud(Hud::new(HudKind::Brightness, 0.5), v.now);
        for _ in 0..120 {
            run(&mut v, 1. / 120.);
            assert_eq!(v.locked.target(), 0.);
        }
        assert_eq!(v.events.view(), Shows::Hud(HudKind::Brightness));
        run(&mut v, 4.);
        assert!(!v.hud_shown && v.locked.get() > 0.99);
        assert_eq!(v.next_event(), None);
        assert_eq!(run(&mut v, 1.), Motion::Still);
    }

    /// A display that is off asks for no frames: then only the events move it on.
    #[test]
    fn a_hud_ends_without_frames() {
        let mut v = view();
        run(&mut v, 3.);
        v.show_hud(Hud::new(HudKind::Volume, 0.5), v.now);
        let (mut now, mut steps) = (v.now, 0);
        while let Some(t) = v.next_event() {
            now = t.max(now);
            v.advance(now);
            steps += 1;
            assert!(steps < 20, "it would never sleep");
        }
        assert!(!v.hud_shown && v.locked.target() == 1.);
    }

    #[test]
    fn the_plain_one_has_no_padlock() {
        let mut v = with(|c| c.enable_lock_screen = false);
        assert_eq!(run(&mut v, 1.), Motion::Still);
        assert_eq!(v.locked.get(), 0.);
    }

    #[test]
    fn white_pictures() {
        assert!(nearly_white(&[1.; 400]));
        assert!(!nearly_white(&[0.9; 400]), "bright but not white");
        let mut some = [1.; 400];
        some[..80].fill(0.5);
        assert!(!nearly_white(&some));
    }

    #[test]
    fn clock_of_both_kinds() {
        assert_eq!(Clock::at(0, 5, 1, 9, 20, true).time, "12:05");
        assert_eq!(Clock::at(13, 5, 1, 9, 20, true).time, "1:05");
        assert_eq!(Clock::at(7, 5, 1, 9, 20, false).time, "07:05");
        assert_eq!(Clock::at(7, 5, 1, 9, 20, false).date, "Mon Oct 20");
    }

    #[test]
    fn the_still_part_is_drawn_once_and_looks_the_same() {
        let mut v = view();
        let mut painter = Painter::new("Inter");
        let mut now = 1.;
        for _ in 0..600 {
            now += 1. / 120.;
            v.advance(now);
        }
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 700)).unwrap();
        let mut frame = |painter: &mut Painter, v: &View| {
            painter.draw(surface.canvas(), v, (800., 700.), 1.);
            let used = painter.stills[&(800, 700)].image.is_some();
            let info = surface.image_info();
            let mut bytes = vec![0; info.compute_min_byte_size()];
            assert!(surface.read_pixels(&info, &mut bytes, info.min_row_bytes(), (0, 0)));
            (used, bytes)
        };
        let first = frame(&mut painter, &v);
        let second = frame(&mut painter, &v);
        assert!(!first.0 && second.0);
        assert!(first.1 == second.1);
        v.letters += 1;
        v.notice = Some(Notice::Wrong);
        let third = frame(&mut painter, &v);
        assert!(!third.0 && third.1 != second.1);
    }

    #[test]
    fn nothing_overlaps() {
        let v = view();
        for size in [(1344., 873.), (1920., 1080.), (1280., 720.)] {
            let p = v.card_at(size);
            assert!(p.y > size.1 * 0.265 + 22., "{size:?}");
            assert!(p.y + p.h < size.1 - 141. - 23.5, "{size:?}");
            let field = v.password_at(size);
            assert!(p.y + p.h < field.y, "{size:?}");
            assert!(v.power_at(size)[0].x > field.x + field.w + 274., "{size:?}");
        }
    }
}
