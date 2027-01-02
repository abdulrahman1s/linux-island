//! What the island shows and how it moves there. No I/O: events go in, a scene and actions come
//! out. Lengths are logical pixels, x = 0 is the middle of the display and y = 0 its top edge.

use crate::agenda::{self, Agenda};
use crate::card::{self, Card};
use crate::clipboard::Copied;
use crate::config::{Config, ControlChoice, IdleActivity, Speed};
use crate::gesture::{Direction, Swipe};
use crate::icons::Icon;
use crate::mpris::Repeat;
use crate::niri::Hidden;
use crate::pods::Pods;
use crate::spring::{Animated, Spring};
use crate::squeeze::Squeeze;
use crate::waveform::{self, Waveform};
use std::sync::Arc;

mod motion {
    use super::Spring;
    pub const OPEN: Spring = Spring::new(0.45, 0.4);
    /// While something else is shown.
    pub const OPEN_FROM_HUD: Spring = Spring::new(0.45, 0.1);
    /// From one page to another.
    pub const TURN: Spring = Spring::new(0.45, 0.25);
    pub const CLOSE: Spring = Spring::smooth(0.4);
    /// The island is round a moment after it began to open.
    pub const ROUND_AFTER: f64 = 0.02;

    pub const ACTIVITY: f64 = 0.35;
    pub const fn enter_time(duration: f64) -> f64 {
        1.25 * duration + 0.05
    }
    pub const fn enter(duration: f64) -> Spring {
        Spring::smooth(enter_time(duration))
    }
    pub const fn leave(duration: f64) -> Spring {
        Spring::new(duration, -0.2)
    }

    pub const PEEK: Spring = Spring::smooth(0.55);
    pub const PEEK_ENDS: Spring = Spring::smooth(0.4);
    pub const DISMISS: f64 = 0.4;
    /// A HUD fades quickly where the island expands over it.
    pub const HUD_COVERED: Spring = Spring::smooth(0.2);

    pub const HOVER: Spring = Spring::new(0.35, 0.45);
    pub const HOVER_ENDS: Spring = Spring::new(0.35, 0.05);
    /// While something comes or goes beside the notch.
    pub const HOVER_MEANWHILE: Spring = Spring::smooth(0.35);
    pub const PRESS: Spring = Spring::new(0.6, 0.35);

    pub const SWIPE: Spring = Spring::smooth(0.5);
    pub const SWIPE_ENDS: Spring = Spring::smooth(0.45);
    pub const SWIPE_UP_ENDS: Spring = Spring::smooth(0.35);
    /// Also after a swipe that opened or closed it.
    pub const SKIP_ENDS: Spring = Spring::new(0.45, 0.4);

    pub const PLAYING: Spring = Spring::new(0.6, 0.4);
    pub const LEVEL: Spring = Spring::smooth(0.25);
    /// Waves, slash and rays.
    pub const SYMBOL: Spring = Spring::new(0.35, 0.3);
    pub const BATTERY: Spring = Spring::smooth(0.2);
    /// A part of a symbol.
    pub const PART: Spring = Spring::new(0.4, 0.35);
    pub const LIVE: Spring = Spring::new(0.45, 0.35);
    pub const LIVE_ENDS: Spring = Spring::smooth(0.3);
    pub const DOWNLOAD: Spring = Spring::smooth(0.9);
    pub const PODS: Spring = Spring::smooth(0.45);
    pub const RING: Spring = Spring::smooth(0.3);
    /// A key is held although it cannot go further.
    pub const STRETCH: Spring = Spring::smooth(0.5);
    pub const STRETCH_ENDS: Spring = Spring::new(0.45, 0.4);
    /// How the island itself comes and goes where there is no notch.
    pub const APPEAR: Spring = Spring::new(0.3, 0.35);
    pub const SPREAD: Spring = Spring::new(0.3, 0.325);
    pub const GATHER: Spring = Spring::smooth(0.25);
    pub const DISAPPEAR: Spring = Spring::smooth(0.2);
    pub const SLIDE: Spring = Spring::smooth(0.3);
    pub const TITLE: Spring = Spring::smooth(0.4);
    pub const TITLE_BELOW: Spring = Spring::smooth(0.55);
    pub const CELL: Spring = Spring::new(0.4, 0.3);

    pub const BUTTON: Spring = Spring::new(0.35, 0.3);
    pub const BUTTON_HOVER_ENDS: Spring = Spring::smooth(0.25);
    pub const GLYPH: Spring = Spring::new(0.35, 0.4);
    pub const GLYPH_AFTER: f64 = 0.1;
    pub const GLYPH_LEAVES: Spring = Spring::smooth(0.3);
    pub const SKIP: Spring = Spring::new(0.6, 0.35);
    pub const SKIP_LEAVES: Spring = Spring::new(0.4, 0.35);
    pub const BAR: Spring = Spring::smooth(0.45);
    pub const JUMP: Spring = Spring::smooth(0.15);

    /// The row with the volume below the buttons.
    pub const OUTPUT: Spring = Spring::new(0.35, 0.3);
    pub const OUTPUT_ENDS: Spring = Spring::new(0.3, 0.3);
    /// Shuffle and repeat.
    pub const ACTION: Spring = Spring::new(0.3, 0.2);
    pub const ACTION_ENDS: Spring = Spring::new(0.3, 0.25);
    pub const REPEAT_ONE: Spring = Spring::new(0.3, 0.25);
    pub const FADE: Spring = Spring::smooth(0.2);
    pub const COPIED: Spring = Spring::new(0.3, 0.45);
}

/// After a click on the progress bar players still tell the old position for a moment.
const SEEK_HOLD: f64 = 0.35;
/// Less than this is a click.
const DRAG_FROM: f64 = 2.;
/// A swipe shorter than this is seen for as long again.
const FLICK: f64 = 0.2;
/// The pointer may be this far outside of the expanded island.
const MARGIN: f64 = 32.;
/// So far beside and below the island something dragged is near.
const NEARBY: (f64, f64) = (60., 48.);
/// For so long the area around makes room for the pointer, at first and at most.
const ASIDE: (f64, f64) = (3., 12.);
/// The edge of that area stays, so wide, to notice that the pointer leaves it.
const EDGE: f64 = 10.;
/// After that the area is there again.
const LEFT: f64 = 0.15;
/// Between the island and the symbols of what records, and from one of them to the next.
const LIVE_GAP: f64 = 5.;
pub const LIVE_ROOM: f64 = 15.;
/// For volume and brightness that are at their end already.
const LIMIT_STAYS: f64 = 1.;
const STRETCH: f64 = 2.5;
/// Of the volume, with one click.
const VOLUME_STEP: f64 = 0.1;
/// A drag tells the new volume this often.
const VOLUME_EVERY: f64 = 0.075;
/// What the volume adds to the height.
const OUTPUT_ROW: f64 = 32.;
/// Keys repeat faster than this while they are held.
const KEY_REPEATS: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(self, (x, y): (f64, f64)) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn middle(self) -> (f64, f64) {
        (self.x + self.w / 2., self.y + self.h / 2.)
    }
    pub fn right(self) -> f64 {
        self.x + self.w
    }
    /// On the other side of the notch.
    pub fn mirrored(self) -> Self {
        Self::new(-self.x - self.w, self.y, self.w, self.h)
    }
}

/// The island's settings that change how it behaves.
#[derive(Clone, Debug)]
pub struct Options {
    /// Size of the notch, real or simulated.
    pub notch: (f64, f64),
    /// The display really has one, so nothing can be seen there.
    pub real_notch: bool,
    /// An island away from the edge, for a display without a notch.
    pub pill: bool,
    pub config: Config,
}

impl Options {
    /// A pill is smaller, and so is nearly all in it.
    pub const fn or(&self, notch: f64, pill: f64) -> f64 {
        if self.pill { pill } else { notch }
    }

    /// From the edge of the display to the island.
    pub const fn top(&self) -> f64 {
        self.or(0., 2.5)
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            notch: (165., 33.),
            real_notch: true,
            pill: false,
            config: Config::default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Artwork {
    /// Another picture has another number.
    pub id: u64,
    /// An encoded picture. Without one a pattern is drawn.
    pub bytes: Option<Arc<[u8]>>,
}

impl PartialEq for Artwork {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Clone, Debug, Default)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork: Artwork,
    pub playing: bool,
    /// Seconds, at `measured`.
    pub position: f64,
    pub measured: f64,
    /// 0 if it is not known.
    pub length: f64,
    /// `None` if the player does not have it.
    pub shuffle: Option<bool>,
    pub repeat: Option<Repeat>,
    /// On the web.
    pub link: Option<String>,
    /// There is nothing to skip to, in this direction.
    pub last: bool,
    pub first: bool,
}

impl Media {
    pub fn position_at(&self, now: f64) -> f64 {
        let moved = if self.playing {
            now - self.measured
        } else {
            0.
        };
        let most = if self.length > 0. {
            self.length
        } else {
            f64::MAX
        };
        (self.position + moved).clamp(0., most)
    }

    fn part_at(&self, now: f64) -> f64 {
        if self.length > 0. {
            self.position_at(now) / self.length
        } else {
            0.
        }
    }
}

/// A change that is shown for a moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudKind {
    Volume,
    Brightness,
    Keyboard,
    Charging,
    LowBattery,
    LowPower,
    Headphones,
    LowHeadphones,
    Focus,
    /// For an event of the calendar.
    Leave,
    Unplugged,
    Copied,
    Screenshot,
    Workspace,
    /// Of the keyboard.
    Layout,
}

impl HudKind {
    /// Shows a level that keys change.
    pub const fn is_level(self) -> bool {
        matches!(self, Self::Volume | Self::Brightness | Self::Keyboard)
    }

    pub const fn is_battery(self) -> bool {
        matches!(
            self,
            Self::Charging | Self::Unplugged | Self::LowBattery | Self::LowPower
        )
    }

    /// Something that the user has just done. It does not interrupt what matters more.
    pub const fn is_small(self) -> bool {
        matches!(
            self,
            Self::Copied | Self::Screenshot | Self::Workspace | Self::Layout
        )
    }

    /// What it adds to the width of the notch.
    const fn width(self, o: &Options) -> f64 {
        if self.is_level() {
            o.or(184., 172.)
        } else if self.is_battery() {
            o.or(168., 156.)
        } else if matches!(self, Self::Workspace) {
            o.or(140., 128.)
        } else {
            o.or(74., 62.)
        }
    }
}

/// A short name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Word([char; 16]);

impl From<&str> for Word {
    fn from(text: &str) -> Self {
        let mut word = Self::default();
        let long = text.chars().nth(word.0.len()).is_some();
        let mut letters = text.chars().filter(|c| *c != '\0');
        for place in &mut word.0 {
            *place = letters.next().unwrap_or_default();
        }
        if long {
            word.0[15] = '…';
        }
        word
    }
}

impl std::fmt::Display for Word {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.0
            .iter()
            .take_while(|c| **c != '\0')
            .try_for_each(|c| write!(f, "{c}"))
    }
}

/// One of several places, such as a workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub at: u8,
    pub count: u8,
    /// A bit for each that has something in it.
    pub used: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hud {
    pub kind: HudKind,
    /// From 0 to 1; volume can be more. The seconds of the way for `Leave`.
    pub value: f64,
    /// Headphones do not always tell their level.
    pub known: bool,
    /// The sound is off, or the focus is.
    pub off: bool,
    /// `off` is what has just changed.
    pub switched: bool,
    /// The battery is at or below the level of its warning.
    pub low: bool,
    /// The computer saves power.
    pub saving: bool,
    pub icon: Option<Icon>,
    /// Shown instead of the icon.
    pub pods: Option<Pods>,
    pub color: [u8; 3],
    pub word: Word,
    pub place: Place,
    pub copied: Copied,
    /// A key tried to go further than the start (`false`) or the end (`true`).
    pub limit: Option<bool>,
}

impl Hud {
    pub const fn new(kind: HudKind, value: f64) -> Self {
        Self {
            kind,
            value,
            known: true,
            off: false,
            switched: false,
            low: false,
            saving: matches!(kind, HudKind::LowPower),
            icon: None,
            pods: None,
            color: [255; 3],
            word: Word(['\0'; 16]),
            place: Place {
                at: 0,
                count: 0,
                used: 0,
            },
            copied: Copied::Text,
            limit: None,
        }
    }

    /// How full its picture is: nothing is heard of a sound that is off.
    pub fn filled(&self) -> f64 {
        if self.kind == HudKind::Volume && self.off {
            0.
        } else {
            self.value
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Idle,
    /// Artwork and waveform beside the notch.
    Playing,
    /// The same with the title below.
    Peek,
    /// How far a download is.
    Download,
    Hud(HudKind),
    /// An event of the calendar, and the same with its name below.
    Calendar,
    CalendarPeek,
    /// Expanded, whatever the page is.
    NowPlaying,
}

/// What records the user now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Live {
    pub microphone: bool,
    pub camera: bool,
    pub screen: bool,
}

/// What is beside the notch while it is not expanded. One goes before the next comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Beside {
    Nothing,
    Playing,
    Calendar,
    Download,
    Hud(HudKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// What the user has chosen: see `ControlChoice`.
    Action,
    Previous,
    PlayPause,
    Next,
    /// Shows the volume.
    Output,
}

pub const CONTROLS: [Control; 5] = [
    Control::Action,
    Control::Previous,
    Control::PlayPause,
    Control::Next,
    Control::Output,
];

/// What the output plays.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sound {
    /// 1 is all of it, and it can be more.
    pub volume: f64,
    pub muted: bool,
    /// There is an output.
    pub known: bool,
    /// Of the device. The speakers of the computer have none.
    pub icon: Option<Icon>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Press(Control),
    /// To a part of the track, from 0 to 1.
    Seek(f64),
    /// From 0 to 1.
    Volume(f64),
    /// Show the time that is left, or the whole time.
    Remaining(bool),
    /// Show the program that plays.
    Raise,
    /// Open the window with the settings.
    Settings,
    /// A button of the card, or the card itself.
    Card(card::Sort, Option<usize>),
    /// Show the window of this process.
    Window(u32),
    /// The card of a notification left without an answer.
    CardGone(u64),
    /// The event beside the notch goes, or comes back.
    DismissEvent,
    UndoEvent,
}

/// How often it has to be drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Motion {
    Still,
    /// Only the waveform or the time moves: 30 times a second is enough.
    Slow,
    /// A long text runs or headphones turn, and no spring moves.
    Runs,
    Full,
}

/// Under the pointer, beside the notch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cell {
    Artwork,
    Waveform,
    /// The same places, for an event.
    Event,
    Time,
}

/// The fingers or the pointer on the progress bar.
#[derive(Clone, Copy, Debug)]
struct Drag {
    from: f64,
    part: f64,
    moved: bool,
}

/// The area around the island.
#[derive(Default)]
struct Around {
    wanted: bool,
    /// It is away until then.
    back_at: Option<f64>,
    /// Its edge is still there. Not if the pointer rests on it, which would not get to what is below.
    edge: bool,
    /// When it came back, and for how long it was away.
    back: f64,
    wait: f64,
}

fn edges(r: Rect) -> [Rect; 3] {
    [
        Rect::new(r.x, r.y, EDGE, r.h),
        Rect::new(r.right() - EDGE, r.y, EDGE, r.h),
        Rect::new(r.x, r.y + r.h - EDGE, r.w, EDGE),
    ]
}

/// The surface has room for the largest view, its bounce and its shadow.
pub const SURFACE: (u32, u32) = (720, 320);

#[derive(Clone, Debug)]
pub struct Button {
    pub hover: Animated,
    pub scale: Animated,
}

/// Three triangles of which two are seen: one comes as one goes.
#[derive(Clone, Debug)]
pub struct Skip {
    pub way: Animated,
    pub leaves: Animated,
}

/// The title and artist before these, while they change.
#[derive(Clone, Debug)]
pub struct Titles {
    pub before: (String, String),
    pub change: Animated,
}

pub struct Island {
    pub options: Options,
    pub agenda: Agenda,
    pub now: f64,
    pub media: Option<Media>,
    /// What the expanded island shows instead of its pages.
    pub card: Option<Card>,
    card_open: bool,
    /// When it closes by itself. Not under the pointer.
    card_until: Option<f64>,
    card_stays: f64,
    /// Waits until the island is free.
    card_next: Option<(Card, f64)>,
    /// Opens under the pointer while its HUD is shown.
    pub offer: Option<Card>,
    /// Beside the notch when there is nothing else.
    pub download: Option<Card>,
    /// It is done, and leaves.
    download_gone: bool,
    /// Its app is in front: it goes before the music.
    download_first: bool,
    pub card_progress: Animated,
    card_pressed: Option<Option<usize>>,
    pub card_hover: [Animated; card::TARGETS],
    pub card_press: [Animated; card::TARGETS],
    /// This button has done what it is for.
    pub card_done: Option<usize>,
    pub card_check: Animated,
    /// Nothing has played yet.
    first: bool,
    /// Counts songs.
    pub song: u64,
    pub hud: Hud,
    /// What is shown or waits for its turn.
    hud_wanted: Option<Hud>,
    /// What is shown after it.
    hud_later: Option<Hud>,
    hud_until: Option<f64>,
    peek_wanted: bool,
    /// Never, while the pointer is on the artwork.
    peek_until: Option<f64>,
    beside: Beside,
    /// Until what was beside the notch has left, or the expanded view has.
    free_at: f64,
    expanded: bool,
    dismissed: bool,
    /// An event was swiped away, and can come back.
    event_dismissed: bool,
    /// When something paused goes. Not while the pointer is on the island.
    paused_until: Option<f64>,
    /// It was paused for so long that it is not shown.
    rests: bool,
    /// What just left does not come back before this.
    closing: Option<(HudKind, f64)>,
    pointer: Option<(f64, f64)>,
    /// Something is dragged to the island.
    near: bool,
    /// What opens if that stays, and when.
    hold_next: Option<(f64, Card)>,
    around: Around,
    /// When to open, as the pointer rests on it.
    hover_at: Option<f64>,
    hidden: Hidden,
    /// The island is there, or comes.
    present: bool,
    /// 0 while it is not there.
    pub presence: Animated,
    /// A pill is a circle at 0.
    pub spread: Animated,
    /// The button is down on the closed island.
    down: bool,
    pressed: Option<Control>,
    /// On the time that is left.
    pressed_time: bool,
    drag: Option<Drag>,
    hold_position: f64,
    swipe: Swipe,
    swipe_began: Option<f64>,
    /// The sideways swipe springs back then.
    unskip_at: Option<f64>,

    width: Animated,
    height: Animated,
    top_radius: Animated,
    bottom_radius: Animated,
    /// 1 under the pointer or while it shows a title.
    pub raised: Animated,
    /// 1 while the button is down.
    pub press: Animated,
    /// Where the fingers are during a swipe.
    pub way: (Animated, Animated),

    /// From 0, hidden, to 1. They keep their place in the closed island.
    pub playing_row: Animated,
    pub hud_row: Animated,
    pub download_row: Animated,
    pub peek_text: Animated,
    /// 1 when it is expanded.
    pub expansion: Animated,

    pub hud_value: Animated,
    /// How far the island is stretched, to the right or left.
    stretch: Animated,
    stretch_until: Option<f64>,
    /// The same as `hud_value` for the symbol.
    pub hud_symbol: Animated,
    pub muted: Animated,
    /// Headphones come a little after their place.
    pub pods: Animated,
    /// What something small is made of comes one after the other.
    pub parts: [Animated; 2],
    /// The word before this one, and if it leaves upwards.
    pub word_before: (Word, bool),
    /// Since when a HUD is shown.
    pub hud_since: f64,
    /// Each comes as the volume reaches it.
    pub waves: [Animated; 2],

    pub artwork: Squeeze<u64>,
    pub artworks: Vec<Artwork>,
    pub titles: Titles,
    pub waveform: Waveform,
    saving: bool,
    /// 1 while it plays, for the size of the artwork.
    pub playing: Animated,
    pub play_glyph: Animated,
    pub pause_glyph: Animated,
    pub skips: [Skip; 2],
    /// 1 while the pointer is on the waveform, which then is a button.
    pub over_waveform: Animated,
    pub buttons: [Button; 5],
    /// 1 while the progress bar is dragged.
    pub bar: Animated,
    /// From where the progress is to where it is shown.
    jump: Animated,
    /// The chosen button is on.
    pub action_on: Animated,
    pub repeat_one: Animated,
    /// It can do what it is for.
    pub action_works: Animated,
    /// A link was copied: the halves of its symbol move, one after the other.
    pub copied: [Animated; 2],

    pub sound: Sound,
    output_open: bool,
    /// 1 while the row with the volume is shown.
    pub output: Animated,
    pub volume: Animated,
    volume_drag: Option<Drag>,
    volume_told: f64,
    /// 1 while it is dragged.
    pub volume_bar: Animated,
    /// The symbols at its ends.
    volume_pressed: Option<usize>,
    pub volume_ends: [Animated; 2],
    live: Live,
    /// 1 for each that is shown: microphone, camera and screen.
    pub live_marks: [Animated; 3],
    /// 1 when they have come out of the island.
    pub live_out: Animated,
    /// Larger under the pointer, smaller while it is pressed.
    pub live_touch: Animated,
    /// Who uses them. A click on the symbols opens it.
    privacy: Option<Card>,
    over_live: bool,
    live_pressed: bool,
    /// Do not disturb is on.
    pub focused: bool,
    /// Its symbol is shown where the waveform was.
    pub focus_mark: Animated,
    actions: Vec<Action>,
}

impl Island {
    pub fn new(options: Options) -> Self {
        let notch = options.notch;
        let zero = || Animated::new(0.);
        let there = if options.pill { 0. } else { 1. };
        let present = !options.pill;
        let agenda = Agenda::new(agenda_options(&options));
        Self {
            options,
            agenda,
            now: 0.,
            media: None,
            card: None,
            card_open: false,
            card_until: None,
            card_stays: 0.,
            card_next: None,
            offer: None,
            download: None,
            download_gone: false,
            download_first: false,
            card_progress: zero(),
            card_pressed: None,
            card_hover: std::array::from_fn(|_| zero()),
            card_press: std::array::from_fn(|_| Animated::new(1.)),
            card_done: None,
            card_check: zero(),
            download_row: zero(),
            first: true,
            song: 0,
            hud: Hud::new(HudKind::Volume, 0.),
            hud_wanted: None,
            hud_later: None,
            stretch: Animated::pixels(0.),
            stretch_until: None,
            hud_until: None,
            peek_wanted: false,
            peek_until: None,
            beside: Beside::Nothing,
            free_at: 0.,
            expanded: false,
            dismissed: false,
            event_dismissed: false,
            paused_until: None,
            rests: false,
            closing: None,
            pointer: None,
            near: false,
            hold_next: None,
            around: Around::default(),
            hover_at: None,
            hidden: Hidden::default(),
            present,
            presence: Animated::new(there),
            spread: Animated::new(there),
            down: false,
            pressed: None,
            pressed_time: false,
            drag: None,
            hold_position: 0.,
            swipe: Swipe::default(),
            swipe_began: None,
            unskip_at: None,
            width: Animated::pixels(notch.0),
            height: Animated::pixels(notch.1),
            top_radius: Animated::pixels(5.),
            bottom_radius: Animated::pixels(10.),
            raised: zero(),
            press: zero(),
            way: (Animated::pixels(0.), Animated::pixels(0.)),
            playing_row: zero(),
            hud_row: zero(),
            peek_text: zero(),
            expansion: zero(),
            hud_value: zero(),
            hud_symbol: zero(),
            muted: zero(),
            pods: zero(),
            parts: [zero(), zero()],
            word_before: (Word::default(), false),
            hud_since: 0.,
            waves: [zero(), zero()],
            artwork: Squeeze::new(0),
            artworks: Vec::new(),
            titles: Titles {
                before: Default::default(),
                change: Animated::new(1.),
            },
            waveform: Waveform::new(options_seed()),
            saving: false,
            playing: zero(),
            play_glyph: Animated::new(1.),
            pause_glyph: zero(),
            over_waveform: zero(),
            skips: std::array::from_fn(|_| Skip {
                way: zero(),
                leaves: zero(),
            }),
            buttons: std::array::from_fn(|_| Button {
                hover: zero(),
                scale: Animated::new(1.),
            }),
            bar: zero(),
            jump: zero(),
            action_on: zero(),
            repeat_one: zero(),
            action_works: Animated::new(1.),
            copied: [zero(), zero()],
            sound: Sound::default(),
            output_open: false,
            output: zero(),
            volume: zero(),
            volume_drag: None,
            volume_told: f64::NEG_INFINITY,
            volume_bar: zero(),
            volume_pressed: None,
            volume_ends: [zero(), zero()],
            focused: false,
            focus_mark: zero(),
            live: Live::default(),
            live_marks: [zero(), zero(), zero()],
            live_out: zero(),
            live_touch: Animated::new(1.),
            privacy: None,
            over_live: false,
            live_pressed: false,
            actions: Vec::new(),
        }
    }

    pub fn set_sound(&mut self, sound: Sound) {
        let hold = self.volume_drag.is_some() || self.now < self.volume_told + SEEK_HOLD;
        let volume = if hold {
            self.sound.volume
        } else {
            sound.volume
        };
        self.sound = Sound { volume, ..sound };
    }

    pub fn set_focus(&mut self, on: bool) {
        self.focused = on;
    }

    /// For the waveform, if it listens to the music.
    pub fn set_live(&mut self, live: Live) {
        self.live = live;
    }

    pub fn set_privacy(&mut self, card: Option<Card>) {
        if self.shows_privacy() {
            match &card {
                Some(new) => {
                    let rows = self.card.as_ref().map_or(0, |c| c.rows.len());
                    self.card = Some(new.clone());
                    if new.rows.len() != rows {
                        self.card_pressed = None;
                        self.go(motion::TURN);
                    }
                }
                None => self.close(),
            }
        }
        self.privacy = card;
    }

    fn shows_privacy(&self) -> bool {
        self.expanded
            && self.card_open
            && matches!(&self.card, Some(c) if c.sort == card::Sort::Privacy)
    }

    /// The place with the symbols of what records the user, as it is drawn.
    pub fn live_at(&self) -> Option<Rect> {
        let out = self.live_out.get();
        if out < 0.002 {
            return None;
        }
        let (w, _, x) = self.size();
        let way = if crate::i18n::language().right_to_left {
            -x
        } else {
            x
        };
        Some(self.live_beside(w / 2. * self.scale().0 + way, out))
    }

    /// Beside an island that ends there.
    fn live_beside(&self, edge: f64, out: f64) -> Rect {
        let o = &self.options;
        let high = o.or(22., 19.5_f64.min(o.notch.1));
        let marks: f64 = self.live_marks.iter().map(|m| m.get().max(0.)).sum();
        let wide = high + (marks.max(1.) - 1.) * LIVE_ROOM;
        let from = edge + LIVE_GAP * out - wide * (1. - out);
        let r = Rect::new(from, (o.notch.1 - high) / 2., wide, high);
        if crate::i18n::language().right_to_left {
            r.mirrored()
        } else {
            r
        }
    }

    /// For the pointer it is a little larger.
    fn is_over_live(&self, (x, y): (f64, f64)) -> bool {
        let can = self.privacy.is_some() && self.present && self.live != Live::default();
        can && self
            .live_at()
            .is_some_and(|r| Rect::new(r.x - 2., 0., r.w + 4., r.y + r.h + 3.).contains((x, y)))
    }

    /// Where the pointer is for the symbols: see [`Self::input`].
    pub fn live_input(&self) -> Option<Rect> {
        let now = self
            .live_at()
            .filter(|_| self.privacy.is_some() && self.present && self.live != Live::default())?;
        let next = self.live_beside(self.width.target() / 2., 1.);
        let (x, right) = (now.x.min(next.x) - 2., now.right().max(next.right()) + 2.);
        let low = self.options.top() + now.y + now.h + 3.;
        Some(Rect::new(x, 0., right - x, low))
    }

    pub fn set_levels(&mut self, levels: [f64; waveform::BANDS]) {
        self.waveform.hear(levels, self.now);
    }

    /// Whether it wants to know what is heard.
    pub fn listens(&self) -> bool {
        self.options.config.use_live_waveform
            && !self.saving
            && !self.options.config.disable_waveform
            && self.media.as_ref().is_some_and(|m| m.playing)
            && matches!(self.view(), View::Playing | View::Peek | View::NowPlaying)
    }

    /// Whether the battery is to last longer: the waveform does not listen then.
    pub fn save_power(&mut self, on: bool) {
        self.saving = on;
    }

    /// They can change at any time.
    pub fn set_options(&mut self, options: Options) {
        self.agenda.set_options(agenda_options(&options));
        self.options = options;
        self.go(motion::CLOSE);
    }

    pub fn hide(&mut self, what: Hidden) {
        self.hidden = what;
    }

    /// Whether there should be an island at all.
    fn belongs(&self) -> bool {
        let c = &self.options.config;
        if self.options.real_notch {
            return true;
        }
        if self.hidden.island {
            return false;
        }
        let idles =
            c.idle_activity != IdleActivity::None && (c.enable_now_playing || c.enable_calendar);
        !self.options.pill
            || idles
            || self.live != Live::default()
            || self.expanded
            || self.beside != Beside::Nothing
            || self.wanted() != Beside::Nothing
    }

    /// It comes before what it shows, and goes after it.
    fn appear(&mut self) {
        let belongs = self.belongs();
        let empty = self.beside == Beside::Nothing && !self.expanded && self.now >= self.free_at;
        if belongs == self.present || !belongs && !empty {
            return;
        }
        self.present = belongs;
        let pill = self.options.pill;
        match (belongs, pill) {
            (true, true) => {
                self.presence.to(1., motion::APPEAR);
                self.spread.later(1., motion::SPREAD, 0.3);
            }
            (false, true) => {
                self.spread.to(0., motion::GATHER);
                self.presence.later(0., motion::DISAPPEAR, 0.275);
            }
            (true, false) => self.presence.later(1., motion::SLIDE, 0.05),
            (false, false) => self.presence.to(0., motion::SLIDE),
        }
        if belongs {
            let wait = self.options.or(0.35, 0.65);
            self.free_at = self.free_at.max(self.now + wait);
        }
    }

    /// It is on its way out, or away.
    pub const fn leaves(&self) -> bool {
        !self.present
    }

    /// How long something takes to come and go beside the notch.
    const fn takes(&self, what: Beside) -> f64 {
        let speed = match what {
            Beside::Hud(HudKind::Volume) => self.options.config.volume_speed,
            Beside::Hud(k) if k.is_level() => self.options.config.brightness_speed,
            Beside::Hud(k) if k.is_small() => Speed::Instant,
            _ => return motion::ACTIVITY,
        };
        match speed {
            Speed::Smooth => 0.35,
            Speed::Fast => 0.3,
            Speed::Instant => 0.25,
        }
    }

    /// What it shows, or is about to.
    pub fn view(&self) -> View {
        if self.expanded {
            return View::NowPlaying;
        }
        match self.beside {
            Beside::Nothing => View::Idle,
            Beside::Hud(kind) => View::Hud(kind),
            Beside::Calendar if self.peek_until.is_some() => View::CalendarPeek,
            Beside::Calendar => View::Calendar,
            Beside::Playing if self.peek_until.is_some() => View::Peek,
            Beside::Playing => View::Playing,
            Beside::Download => View::Download,
        }
    }

    /// What belongs beside the notch.
    fn wanted(&self) -> Beside {
        let shown = self.options.config.enable_now_playing
            && self.media.is_some()
            && !self.hidden.activities
            && !self.hidden.playing
            && !self.dismissed
            && !self.rests;
        let download = self.download.is_some() && !self.download_gone && !self.hidden.activities;
        if let Some(hud) = self.hud_wanted {
            Beside::Hud(hud.kind)
        } else if self.agenda.beside.live.is_some() && !self.hidden.activities {
            Beside::Calendar
        } else if shown && !(download && self.download_first) {
            Beside::Playing
        } else if download {
            Beside::Download
        } else {
            Beside::Nothing
        }
    }

    pub fn expanded_size(&self) -> (f64, f64) {
        let (w, h) = expanded_size(&self.options);
        match self.card.as_ref().filter(|_| self.card_open) {
            Some(card) => (w, card.places(&self.options, w).height),
            None => (w, h),
        }
    }

    /// Also while it closes.
    pub const fn shows_card(&self) -> bool {
        self.card_open && self.card.is_some()
    }

    /// Everything that depends on what is shown goes there.
    fn go(&mut self, spring: Spring) {
        let active = self.beside != Beside::Nothing;
        let peeking = matches!(self.view(), View::Peek | View::CalendarPeek);
        let (w, h) = self.options.notch;
        let (top, bottom) = if active { (8., 11.5) } else { (5., 10.) };
        let (size, radii, wait) = if self.expanded {
            let (w, h) = self.expanded_size();
            let row = if self.output_open { OUTPUT_ROW } else { 0. };
            ((w, h + row), (top + 12., bottom + 24.), motion::ROUND_AFTER)
        } else {
            let more = match self.beside {
                Beside::Nothing => 0.,
                // A time needs more room than a ring.
                Beside::Download if self.download.as_ref().is_some_and(Card::has_side_text) => {
                    self.options.or(104., 92.)
                }
                Beside::Playing | Beside::Calendar | Beside::Download => self.options.or(74., 62.),
                Beside::Hud(kind) => kind.width(&self.options),
            };
            let below = if peeking { 32. } else { 0. };
            let round = if peeking { 8. } else { 0. };
            ((w + more, h + below), (top, bottom + round), 0.)
        };
        self.width.to(size.0, spring);
        self.height.to(size.1, spring);
        self.top_radius.later(radii.0, spring, wait);
        self.bottom_radius.later(radii.1, spring, wait);

        let is = |b: bool| f64::from(u8::from(b));
        self.playing_row
            .to(is(self.beside == Beside::Playing), spring);
        self.hud_row
            .to(is(matches!(self.beside, Beside::Hud(_))), spring);
        self.expansion.to(is(self.expanded), spring);
        self.download_row
            .to(is(self.beside == Beside::Download), spring);
        let event = self.beside == Beside::Calendar;
        self.agenda.beside.row.to(is(event), spring);
        self.agenda.beside.peek.to(is(peeking && event), spring);
        self.peek_text.to(is(peeking && !event), spring);
    }

    // Events

    pub fn set_media(&mut self, media: Option<Media>) {
        let now = self.now;
        let Some(mut new) = media else {
            self.media = None;
            self.peek_wanted = false;
            return;
        };
        let old = self.media.take();
        let same = old.as_ref().is_some_and(|m| {
            m.title == new.title && m.artist == new.artist && m.album == new.album
        });
        if !same {
            self.song += 1;
            self.dismissed = false;
            self.hold_position = 0.;
            // Not for what was playing before the island began.
            let first = std::mem::take(&mut self.first);
            let c = &self.options.config;
            self.peek_wanted = c.enable_quick_peek
                && !self.options.pill
                && c.when_song_changes
                && new.playing
                && !self.expanded
                && !first
                && !new.title.is_empty();
            if let Some(m) = &old {
                self.titles.before = (m.title.clone(), m.artist.clone());
                self.titles.change.set(0.);
                let below = self.peek_until.is_some();
                let spring = if below {
                    motion::TITLE_BELOW
                } else {
                    motion::TITLE
                };
                self.titles.change.to(1., spring);
            }
        } else if let Some(m) = &old
            && now < self.hold_position
        {
            (new.position, new.measured) = (m.position_at(now), now);
        }
        if !self.artworks.contains(&new.artwork) {
            self.artworks.push(new.artwork.clone());
        }
        let seen = old.is_some() && self.beside == Beside::Playing || self.expanded;
        if seen && !self.options.config.disable_album_art_flip {
            self.artwork.to(new.artwork.id, now);
        } else {
            self.artwork.set(new.artwork.id);
        }
        if new.playing {
            self.rests = false;
            self.paused_until = None;
        } else if old.is_none() {
            self.rests = true;
        } else if old.is_some_and(|m| m.playing) && self.pointer.is_none() {
            self.paused_until = Some(now + self.options.config.idle_duration);
        }
        self.waveform.play(new.playing, now, self.song);
        self.media = Some(new);
    }

    pub fn show_hud(&mut self, hud: Hud) {
        if self.hidden.island && !self.options.real_notch {
            return;
        }
        if self
            .closing
            .is_some_and(|(kind, until)| kind == hud.kind && self.now < until)
        {
            return;
        }
        if hud.kind.is_small() {
            let busy = self
                .hud_wanted
                .is_some_and(|h| !h.kind.is_small() && !h.kind.is_level());
            if busy || self.expanded {
                return;
            }
        }
        if let Some(now) = self.hud_wanted {
            use HudKind::{Focus, Headphones, LowHeadphones};
            match (now.kind, hud.kind) {
                // Its content changes, and it does not start over.
                (Focus, Focus) => return self.correct_hud(hud),
                (Headphones, LowHeadphones) => {
                    self.hud_later = Some(hud);
                    return;
                }
                (LowHeadphones, Headphones) => return,
                _ => {}
            }
        }
        self.hud_wanted = Some(hud);
        if self.beside == Beside::Hud(hud.kind) {
            if hud.kind.is_small() {
                self.word_before = (self.hud.word, hud.place.at > self.hud.place.at);
                self.begin_parts(0.);
            }
            self.hud = hud;
            self.hud_until = Some(self.now + self.stays(hud));
            if let Some(end) = hud.limit {
                let to = if end { STRETCH } else { -STRETCH };
                self.stretch.to(to, motion::STRETCH);
                self.stretch_until = Some(self.now + KEY_REPEATS);
            }
        }
        if self.expanded {
            self.close();
        }
    }

    fn begin_parts(&mut self, after: f64) {
        for (part, delay) in self.parts.iter_mut().zip([0., 0.16]) {
            part.set(0.);
            part.later(1., motion::PART, after + delay);
        }
    }

    /// Something more is known about what is shown already.
    pub fn correct_hud(&mut self, hud: Hud) {
        if let Some(wanted) = self.hud_wanted.as_mut().filter(|w| w.kind == hud.kind) {
            *wanted = hud;
            if self.beside == Beside::Hud(hud.kind) {
                self.hud = hud;
            }
        }
    }

    const fn stays(&self, hud: Hud) -> f64 {
        let c = &self.options.config;
        match hud.kind {
            _ if hud.limit.is_some() => LIMIT_STAYS,
            HudKind::Volume => c.volume_duration,
            k if k.is_level() => c.brightness_duration,
            k if k.is_battery() => c.battery_duration,
            HudKind::Focus => c.focus_duration,
            HudKind::Leave => c.time_to_leave_duration,
            HudKind::Screenshot if self.offer.is_some() => c.screenshot_duration,
            HudKind::Copied | HudKind::Screenshot => c.copy_duration,
            HudKind::Workspace | HudKind::Layout => c.compositor_duration,
            _ => c.connectivity_duration,
        }
    }

    /// A card that is not asked for, for so many seconds. It does not take the island from the user.
    pub fn show_card(&mut self, card: Card, stays: f64) {
        if self.hidden.island {
            return;
        }
        let same = self.card_open && self.card.as_ref().is_some_and(|c| c.id == card.id);
        if self.expanded && !same || self.now < self.free_at {
            // Another notification does not wait for the whole time of this one.
            if self.expanded
                && self.card_open
                && let Some(until) = &mut self.card_until
            {
                *until = until.min(self.now + 1.5);
            }
            self.card_next = Some((card, stays));
            return;
        }
        self.card_stays = stays;
        if same {
            self.card = Some(card);
            self.card_until = self.pointer.is_none().then_some(self.now + stays);
            self.go(motion::TURN);
        } else {
            self.open_card(card);
            self.card_until = self.pointer.is_none().then_some(self.now + stays);
        }
    }

    pub fn shown_card(&self) -> Option<u64> {
        let shown = self
            .card
            .as_ref()
            .filter(|_| self.expanded && self.card_open);
        shown.map(|c| c.id)
    }

    /// It is shown, or will be.
    pub fn holds_card(&self, id: u64) -> bool {
        self.expanded && self.card_open && self.card.as_ref().is_some_and(|c| c.id == id)
            || self.card_next.as_ref().is_some_and(|(c, _)| c.id == id)
    }

    /// The notification was taken back.
    pub fn take_card(&mut self, id: u64) {
        self.card_next.take_if(|(c, _)| c.id == id);
        if self.expanded && self.card_open && self.card.as_ref().is_some_and(|c| c.id == id) {
            self.close();
        }
    }

    /// Its content is another one now. `first`: before the music.
    pub fn set_download(&mut self, card: Option<Card>, first: bool) {
        self.download_first = first;
        if let Some(part) = card.as_ref().and_then(|c| c.progress) {
            self.card_progress.to(part, motion::DOWNLOAD);
        }
        let shown = self.card_open
            && self.card.as_ref().map(|c| c.id) == self.download.as_ref().map(|c| c.id);
        if shown {
            match &card {
                Some(new) => {
                    let (w, _) = self.expanded_size();
                    let high = |c: &Card| c.places(&self.options, w).height;
                    let grows = self.card.as_ref().is_some_and(|c| high(c) != high(new));
                    self.card.clone_from(&card);
                    if grows && self.expanded {
                        self.go(motion::TURN);
                    }
                }
                None if self.expanded => self.close(),
                None => {}
            }
        }
        // One that is done stays as it is while it goes.
        if card.is_some() || self.beside != Beside::Download {
            self.download = card;
            self.download_gone = false;
        } else {
            self.download_gone = true;
        }
    }

    /// One that is seen.
    fn clock(&self) -> Option<card::Clock> {
        let shown = self.beside == Beside::Download || self.expanded && self.card_open;
        self.download.as_ref().filter(|_| shown)?.clock
    }

    fn open_card(&mut self, card: Card) {
        self.card = Some(card);
        self.card_open = true;
        self.card_done = None;
        self.card_check.set(0.);
        self.card_pressed = None;
        for press in &mut self.card_press {
            press.set(1.);
        }
        self.expand(None);
    }

    /// Something is held over the island. This has to be what `set_download` has got.
    /// It opens after `delay` if that stays there.
    pub fn hold(&mut self, card: Card, delay: f64) {
        self.near = true;
        self.around.back_at = None;
        if delay > 0. {
            self.hold_next = Some((self.now + delay, card));
        } else {
            self.open_held(card);
        }
    }

    /// Something is held beside the island.
    pub fn come_near(&mut self) {
        self.near = true;
        self.around.back_at = None;
        self.hold_next = None;
    }

    /// It was taken away, or dropped.
    pub fn let_go(&mut self) {
        self.near = false;
        self.hold_next = None;
    }

    /// Whether to notice what is dragged beside the island.
    pub const fn look_around(&mut self, wanted: bool) {
        self.around.wanted = wanted;
    }

    /// Where something dragged is near. The compositor says nothing of it before it is on the
    /// surface, so this takes input too.
    pub fn around(&self) -> Option<Rect> {
        self.area().filter(|_| self.around.back_at.is_none())
    }

    fn area(&self) -> Option<Rect> {
        if !self.around.wanted || self.expanded || !self.present {
            return None;
        }
        let r = self.input();
        let (x, y) = NEARBY;
        Some(Rect::new(r.x - x, 0., r.w + 2. * x, r.h + y))
    }

    /// The left, right and lower edge of the area while it makes room.
    pub fn edges(&self) -> Option<[Rect; 3]> {
        let away = self.around.back_at.is_some() && self.around.edge;
        self.area().filter(|_| away).map(edges)
    }

    /// Whether this is the island, and not only near it.
    pub fn is_on(&self, at: (f64, f64)) -> bool {
        // The region has whole pixels.
        let on = |r: Rect| Rect::new(r.x - 1., r.y, r.w + 2., r.h + 1.).contains(at);
        on(self.input()) || self.live_input().is_some_and(on)
    }

    /// The pointer is there without anything. What is below gets it, as the area goes away for a
    /// moment. If the pointer stays, that moment is longer each time. Returns whether it was so.
    pub fn steps_aside(&mut self, at: (f64, f64)) -> bool {
        let pressed = self.down || self.live_pressed;
        if !self.around.wanted || self.expanded || pressed || self.is_on(at) {
            return false;
        }
        if self.pointer.is_some() {
            self.pointer_left();
        }
        // A button that went down just before it was away still brings the pointer here.
        let Some(area) = self.around() else {
            let leaves = self
                .edges()
                .is_some_and(|e| e.iter().any(|r| r.contains(at)));
            let a = &mut self.around;
            if leaves {
                a.edge = false;
                a.wait = 0.;
                a.back_at = a.back_at.map(|t| t.min(self.now + LEFT));
            }
            return true;
        };
        let a = &mut self.around;
        a.edge = !edges(area).iter().any(|r| r.contains(at));
        a.wait = if self.now - a.back < 0.5 {
            (2. * a.wait).clamp(ASIDE.0, ASIDE.1)
        } else {
            ASIDE.0
        };
        a.back_at = Some(self.now + a.wait);
        true
    }

    fn open_held(&mut self, card: Card) {
        if self.hidden.island && !self.options.real_notch || self.shown_card() == Some(card.id) {
            return;
        }
        self.close();
        self.open_card(card);
        self.card_until = None;
    }

    /// The button did it: a sign for that, and then the card goes.
    pub fn card_did(&mut self, button: usize) {
        self.card_done = Some(button);
        self.card_check.to(1., motion::PART);
        self.card_until = Some(self.now + 0.9);
    }

    pub fn open(&mut self) {
        if !self.expanded {
            let offer = match self.beside {
                Beside::Hud(HudKind::Screenshot) => self.offer.clone(),
                Beside::Download => self.download.clone(),
                _ => None,
            };
            if let Some(card) = offer {
                self.open_card(card);
                return;
            }
        }
        let Some(page) = self.choices().opens().filter(|_| !self.expanded) else {
            return;
        };
        self.card_open = false;
        self.expand(Some(page));
    }

    fn expand(&mut self, page: Option<agenda::Page>) {
        let spring = if matches!(self.beside, Beside::Hud(_)) {
            motion::OPEN_FROM_HUD
        } else {
            motion::OPEN
        };
        self.expanded = true;
        if let Some(page) = page {
            self.agenda.open(page);
        }
        self.hud_row.to(0., motion::HUD_COVERED);
        self.hud_wanted = None;
        self.hud_until = None;
        self.peek_wanted = false;
        self.peek_until = None;
        self.hover_at = None;
        self.down = false;
        self.beside = self.wanted();
        self.go(spring);
    }

    pub fn close(&mut self) {
        if !self.expanded {
            return;
        }
        self.expanded = false;
        self.agenda.close();
        self.card_until = None;
        self.card_pressed = None;
        if let Some(card) = self
            .card
            .as_ref()
            .filter(|c| self.card_open && c.sort == card::Sort::Note)
        {
            self.actions.push(Action::CardGone(card.id));
        }
        self.hover_at = None;
        self.drag = None;
        self.pressed = None;
        self.pressed_time = false;
        self.volume_drag = None;
        self.volume_pressed = None;
        self.output_open = false;
        if self.hud_wanted.is_none() {
            self.beside = self.wanted();
        }
        self.free_at = self.now + 0.4;
        self.go(motion::CLOSE);
    }

    /// There is music that was not swiped away.
    pub const fn plays(&self) -> bool {
        self.media.is_some() && !self.dismissed && !self.rests
    }

    /// Which pages there are, and which one opens.
    fn choices(&self) -> agenda::Choice {
        let c = &self.options.config;
        agenda::Choice {
            player: c.enable_now_playing,
            calendar: c.enable_calendar,
            playing: self.plays(),
            event: self.agenda.beside.live.is_some(),
            idle: match c.idle_activity {
                IdleActivity::None => None,
                IdleActivity::NowPlaying => Some(agenda::Page::Player),
                IdleActivity::Calendar => Some(agenda::Page::Calendar),
                IdleActivity::Duo => Some(agenda::Page::Duo),
            },
            force: c.force_enable_activity,
            most_recent: c.most_recent_activity,
        }
    }

    /// Where a swipe downwards leads from here.
    fn next_page(&self) -> Option<agenda::Page> {
        self.options
            .config
            .swipe_to_cycle_activity
            .then(|| self.choices().after(self.agenda.page()))
            .flatten()
    }

    pub const fn is_open(&self) -> bool {
        self.expanded
    }

    pub fn peek(&mut self) {
        self.dismissed = false;
        let any = self.media.is_some() || self.agenda.beside.live.is_some();
        self.peek_wanted = any && !self.expanded && !self.options.pill;
    }

    pub fn pointer_moved(&mut self, at: (f64, f64)) {
        let at = (at.0, at.1 - self.options.top());
        let over_live = self.is_over_live(at);
        if over_live && !self.expanded {
            // That is not the island.
            if self.pointer.is_some() {
                self.pointer_left();
            }
            self.over_live = true;
            return;
        }
        self.over_live = over_live;
        if self.pointer.is_none() && !self.expanded && self.options.config.expand_notch_on_hover {
            self.hover_at = Some(self.now + self.options.config.hover_duration);
        }
        self.pointer = Some(at);
        if self.card_open && self.expanded {
            if self.card_done.is_none() {
                self.card_until = None;
            }
            return;
        }
        // A screenshot opens at once, as it is there only for a moment.
        if self.beside == Beside::Hud(HudKind::Screenshot) && self.offer.is_some() && !self.expanded
        {
            self.hover_at.get_or_insert(self.now + 0.12);
        }
        self.agenda.pointer_moved(at);
        self.paused_until = None;
        let track = self.track();
        if let Some(d) = &mut self.volume_drag {
            d.moved |= (at.0 - d.from).abs() >= DRAG_FROM;
            let (d, bar) = (*d, self.volume_at()[1]);
            if d.moved {
                self.sound.volume = (d.part + (at.0 - d.from) / bar.w).clamp(0., 1.);
                self.volume.set(self.sound.volume);
                if self.now >= self.volume_told + VOLUME_EVERY {
                    self.tell_volume();
                }
            }
        }
        if let (Some(d), Some(m)) = (&mut self.drag, &mut self.media) {
            d.moved |= (at.0 - d.from).abs() >= DRAG_FROM;
            if d.moved {
                m.position = (d.part + (at.0 - d.from) / track.w).clamp(0., 1.) * m.length;
                m.measured = self.now;
                // It is where it was dragged to, whatever the player says meanwhile.
                self.hold_position = f64::MAX;
            }
        }
    }

    pub fn pointer_left(&mut self) {
        self.pointer = None;
        self.over_live = false;
        self.live_pressed = false;
        self.agenda.pointer_left();
        self.hover_at = None;
        self.down = false;
        self.swipe = Swipe::default();
        self.swipe_began = None;
        self.unskip_at = None;
        self.way.0.to(0., motion::SWIPE_ENDS);
        self.way.1.to(0., motion::SWIPE_ENDS);
        if self.media.as_ref().is_some_and(|m| !m.playing) && !self.rests {
            self.paused_until = Some(self.now + self.options.config.idle_duration);
        }
        self.close();
    }

    pub fn button_down(&mut self) {
        if self.over_live {
            self.live_pressed = true;
            return;
        }
        let Some(at) = self.pointer else { return };
        if !self.expanded {
            self.down = true;
            return;
        }
        if self.card_open {
            self.card_pressed = self.card_target(at);
            return;
        }
        if self.output_open && self.sound.known {
            let [low, bar, high] = self.volume_at();
            let hit = Rect::new(bar.x, bar.middle().1 - 9., bar.w, 18.);
            if hit.contains(at) {
                self.volume_drag = Some(Drag {
                    from: at.0,
                    part: self.sound.volume.min(1.),
                    moved: false,
                });
                return;
            }
            self.volume_pressed = [low, high].iter().position(|r| r.contains(at));
            if self.volume_pressed.is_some() {
                return;
            }
        }
        if self.agenda.button_down() {
            return;
        }
        if self.agenda.page() != agenda::Page::Player {
            self.pressed = self.control_at(at);
            return;
        }
        let Some(m) = &self.media else { return };
        let track = self.track();
        let all = self.progress_at();
        let time = Rect::new(
            track.right() + 2.,
            all.y - 3.,
            all.right() - track.right(),
            18.,
        );
        self.pressed_time = time.contains(at);
        let hit = Rect::new(track.x, track.middle().1 - 9., track.w, 18.);
        if hit.contains(at) && m.length > 0. {
            self.drag = Some(Drag {
                from: at.0,
                part: m.part_at(self.now),
                moved: false,
            });
        } else {
            self.pressed = self.control_at(at);
        }
    }

    /// The other button.
    pub fn menu(&mut self) {
        let (w, h, _) = self.size();
        let on_it = |at| Rect::new(-w / 2., 0., w, h).contains(at);
        if self.pointer.is_some_and(on_it) {
            self.down = false;
            self.close();
            self.actions.push(Action::Settings);
        }
    }

    pub fn button_up(&mut self) {
        if std::mem::take(&mut self.live_pressed) {
            if self.over_live {
                self.toggle_privacy();
            }
            return;
        }
        if std::mem::take(&mut self.down) {
            match self.cell() {
                Some(Cell::Artwork) => self.actions.push(Action::Raise),
                Some(Cell::Waveform) => self.act(Control::PlayPause),
                Some(Cell::Event) => self.agenda.open_live(),
                Some(Cell::Time) if self.agenda.join_live() => {}
                Some(Cell::Time) | None => self.open(),
            }
            return;
        }
        let Some(at) = self.pointer else { return };
        if self.card_open && self.expanded {
            let down = self.card_pressed.take();
            if let (Some(target), Some(card)) = (down, &self.card)
                && self.card_target(at) == Some(target)
            {
                if card.sort == card::Sort::Privacy {
                    let row = target.and_then(|i| card.rows.get(i));
                    let process = row.and_then(|r| r.process);
                    self.actions.extend(process.map(Action::Window));
                } else {
                    self.actions.push(Action::Card(card.sort, target));
                }
            }
            return;
        }
        self.agenda.button_up(false);
        let now = self.now;
        let track = self.track();
        if let (Some(d), Some(m)) = (self.drag.take(), &mut self.media) {
            let part = if d.moved {
                m.part_at(now)
            } else {
                let part = ((at.0 - track.x) / track.w).clamp(0., 1.);
                self.jump.set(m.part_at(now) + self.jump.get() - part);
                self.jump.to(0., motion::JUMP);
                (m.position, m.measured) = (part * m.length, now);
                part
            };
            self.hold_position = now + SEEK_HOLD;
            self.actions.push(Action::Seek(part));
        }
        if let Some(c) = self.pressed.take()
            && self.control(c).contains(at)
        {
            self.act(c);
        }
        if std::mem::take(&mut self.pressed_time) && self.progress_at().contains(at) {
            let remaining = &mut self.options.config.show_remaining_time;
            *remaining = !*remaining;
            self.actions.push(Action::Remaining(*remaining));
        }
        let [low, bar, high] = self.volume_at();
        if let Some(d) = self.volume_drag.take() {
            if !d.moved {
                self.sound.volume = ((at.0 - bar.x) / bar.w).clamp(0., 1.);
            }
            self.tell_volume();
        }
        if let Some(i) = self.volume_pressed.take()
            && [low, high][i].contains(at)
        {
            let step = if i == 0 { -VOLUME_STEP } else { VOLUME_STEP };
            let most = self.sound.volume.max(1.);
            self.sound.volume = (self.sound.volume + step).clamp(0., most);
            self.tell_volume();
        }
    }

    fn toggle_privacy(&mut self) {
        if self.shows_privacy() {
            self.close();
        } else if let Some(card) = self.privacy.clone() {
            if self.expanded {
                self.close();
            }
            self.open_card(card);
            self.card_until = None;
        }
    }

    /// A button or a row of the card, or `Some(None)` for the rest of it.
    fn card_target(&self, at: (f64, f64)) -> Option<Option<usize>> {
        let card = self.card.as_ref()?;
        let (w, h) = self.expanded_size();
        let at = if crate::i18n::language().right_to_left {
            (-at.0, at.1)
        } else {
            at
        };
        let places = card.places(&self.options, w);
        let row = |i: &usize| card.rows[*i].process.is_some();
        let button = places.buttons.iter().position(|r| r.contains(at));
        let button = button.or_else(|| {
            let found = places.rows.iter().position(|r| r.contains(at));
            found.filter(row)
        });
        (button.is_some() || Rect::new(-w / 2., 0., w, h).contains(at)).then_some(button)
    }

    fn tell_volume(&mut self) {
        self.volume_told = self.now;
        self.sound.muted = false;
        self.actions.push(Action::Volume(self.sound.volume));
    }

    /// Where the pointer is, while something plays beside the notch.
    fn cell(&self) -> Option<Cell> {
        let (left, right) = match self.beside {
            Beside::Playing => (Cell::Artwork, Cell::Waveform),
            Beside::Calendar => (Cell::Event, Cell::Time),
            _ => return None,
        };
        let (x, _) = self.pointer.filter(|_| !self.expanded)?;
        let x = if crate::i18n::language().right_to_left {
            -x
        } else {
            x
        };
        let inner = self.width.target() / 2. - 35.;
        if x < -inner {
            Some(left)
        } else if x > inner {
            Some(right)
        } else {
            None
        }
    }

    /// Whether the player can do that now.
    pub fn works(&self, c: Control) -> bool {
        self.media.as_ref().is_some_and(|m| match c {
            Control::Next => !m.last,
            Control::Previous => !m.first,
            Control::PlayPause => true,
            Control::Output => self.sound.known,
            Control::Action => match self.options.config.control_choice {
                // No player on Linux tells others what the user likes.
                ControlChoice::Like => false,
                ControlChoice::Shuffle => m.shuffle.is_some(),
                ControlChoice::Repeat => m.repeat.is_some(),
                ControlChoice::CopyLink => m.link.is_some(),
            },
        })
    }

    fn act(&mut self, c: Control) {
        if !self.works(c) {
            return;
        }
        if c == Control::Output {
            self.output_open = !self.output_open;
            self.go(if self.output_open {
                motion::OUTPUT
            } else {
                motion::OUTPUT_ENDS
            });
            return;
        }
        if c == Control::Action && self.options.config.control_choice == ControlChoice::CopyLink {
            for (half, wait) in self.copied.iter_mut().zip([0., 0.05]) {
                half.set(0.);
                half.later(1., motion::COPIED, wait);
            }
        }
        if let Some(s) = match c {
            Control::Previous => self.skips.get_mut(0),
            Control::Next => self.skips.get_mut(1),
            _ => None,
        } {
            s.way.set(0.);
            s.leaves.set(0.);
            s.way.to(1., motion::SKIP);
            s.leaves.to(1., motion::SKIP_LEAVES);
        }
        self.actions.push(Action::Press(c));
    }

    /// Two fingers moved by this on the touchpad.
    pub fn swiped(&mut self, dx: f64, dy: f64) {
        let c = &self.options.config;
        let sign = if c.natural_movement { -1. } else { 1. };
        if matches!(self.beside, Beside::Hud(_)) && !self.expanded {
            return;
        }
        self.hover_at = None;
        self.swipe_began.get_or_insert(self.now);
        let (toggle, dismiss, skip) = (c.swipe_to_toggle, c.swipe_to_dismiss, c.swipe_to_skip);
        let dx = if skip { dx } else { 0. };
        let works = match (self.expanded, dy > 0.) {
            (true, true) => self.options.config.swipe_to_cycle_activity,
            (true, false) => toggle,
            (false, true) => toggle || self.dismissed || self.event_dismissed,
            (false, false) => dismiss,
        };
        // The artwork has the ways up and down for itself.
        let artwork = self.cell() == Some(Cell::Artwork) && !self.options.pill;
        let dy = if artwork || !works { 0. } else { dy };
        let acted = self.swipe.moved(dx * sign, dy, self.expanded);
        let ends = match acted {
            Some(Direction::Up) if self.expanded => {
                self.close();
                motion::SKIP_ENDS
            }
            Some(Direction::Up) if self.peek_until.is_some() => {
                self.end_peek(motion::SWIPE_UP_ENDS);
                motion::SWIPE_UP_ENDS
            }
            Some(Direction::Up) => {
                self.dismissed |= self.beside == Beside::Playing;
                if self.beside == Beside::Calendar {
                    self.event_dismissed = true;
                    self.actions.push(Action::DismissEvent);
                }
                motion::SWIPE_UP_ENDS
            }
            Some(Direction::Down) if self.dismissed && !self.expanded => {
                self.dismissed = false;
                motion::SWIPE_UP_ENDS
            }
            Some(Direction::Down) if self.event_dismissed && !self.expanded => {
                self.event_dismissed = false;
                self.actions.push(Action::UndoEvent);
                motion::SWIPE_UP_ENDS
            }
            Some(Direction::Down) if self.expanded => {
                if let Some(page) = self.next_page() {
                    self.agenda.turn(page);
                    self.go(motion::TURN);
                }
                motion::SKIP_ENDS
            }
            Some(Direction::Down) => {
                self.open();
                motion::SKIP_ENDS
            }
            _ => motion::SWIPE,
        };
        let (x, y) = self.swipe.way();
        let x = if self.can_skip(x > 0.) { x } else { 0. };
        // There is nothing to swipe away or down from here.
        let nothing = (y < 0. && self.beside == Beside::Nothing && !self.expanded)
            || (y > 0. && self.expanded && self.next_page().is_none());
        self.unskip_at = None;
        self.way.0.to(x, motion::SWIPE);
        self.way.1.to(if nothing { 0. } else { y }, ends);
    }

    pub fn swipe_ended(&mut self) {
        let up = self.way.1.target() < 0. && !self.expanded;
        self.way.1.to(
            0.,
            if up {
                motion::SWIPE_UP_ENDS
            } else {
                motion::SWIPE_ENDS
            },
        );
        let began = self.swipe_began.take();
        let skip = match self.swipe.end() {
            Some(Direction::Right) => Some(Control::Next),
            Some(Direction::Left) => Some(Control::Previous),
            _ => None,
        };
        if let Some(c) = skip.filter(|c| self.can_skip(*c == Control::Next)) {
            self.act(c);
            if began.is_some_and(|t| self.now - t <= FLICK) {
                self.unskip_at = Some(self.now + FLICK);
                return;
            }
        }
        self.way.0.to(0., motion::SKIP_ENDS);
    }

    /// To the next track, or to the one before.
    fn can_skip(&self, next: bool) -> bool {
        let has = |m: &Media| if next { !m.last } else { !m.first };
        self.media.as_ref().is_some_and(has) && (self.expanded || self.beside == Beside::Playing)
    }

    /// How far the fingers are towards skipping, from -1 to 1.
    pub fn skipping(&self) -> f64 {
        (self.way.0.get() / if self.expanded { 16. } else { 30. }).clamp(-1., 1.)
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    // Time

    /// Move everything to `now`. Call it after events too, as some only say what is wanted.
    pub fn advance(&mut self, now: f64) -> Motion {
        // After a pause the first frame must not jump.
        let dt = (now - self.now).clamp(0., 1. / 30.);
        self.now = now;
        self.change();
        self.aim();
        if !self.listens() {
            self.waveform.deaf();
        }

        if !self.expanded && self.expansion.get() < 0.002 {
            self.agenda.closed();
        }
        let mut moving = self.agenda.advance(now, dt);
        moving |= self.artwork.advance(now) | self.waveform.settling(now);
        for a in [
            &mut self.width,
            &mut self.height,
            &mut self.top_radius,
            &mut self.bottom_radius,
            &mut self.raised,
            &mut self.press,
            &mut self.way.0,
            &mut self.way.1,
            &mut self.playing_row,
            &mut self.hud_row,
            &mut self.download_row,
            &mut self.card_progress,
            &mut self.card_check,
            &mut self.peek_text,
            &mut self.expansion,
            &mut self.hud_value,
            &mut self.hud_symbol,
            &mut self.stretch,
            &mut self.muted,
            &mut self.pods,
            &mut self.titles.change,
            &mut self.playing,
            &mut self.play_glyph,
            &mut self.pause_glyph,
            &mut self.over_waveform,
            &mut self.bar,
            &mut self.jump,
            &mut self.action_on,
            &mut self.repeat_one,
            &mut self.action_works,
            &mut self.output,
            &mut self.volume,
            &mut self.volume_bar,
            &mut self.focus_mark,
            &mut self.live_out,
            &mut self.live_touch,
            &mut self.presence,
            &mut self.spread,
        ]
        .into_iter()
        .chain(&mut self.waves)
        .chain(&mut self.parts)
        .chain(&mut self.copied)
        .chain(&mut self.live_marks)
        .chain(&mut self.card_hover)
        .chain(&mut self.card_press)
        .chain(&mut self.volume_ends)
        .chain(
            self.skips
                .iter_mut()
                .flat_map(|s| [&mut s.way, &mut s.leaves]),
        )
        .chain(
            self.buttons
                .iter_mut()
                .flat_map(|b| [&mut b.hover, &mut b.scale]),
        ) {
            moving |= a.advance(dt);
        }
        for s in &mut self.skips {
            // Both ends look the same.
            if s.way.get() == 1. && s.leaves.get() == 1. {
                s.way.set(0.);
                s.leaves.set(0.);
            }
        }
        if !self.artwork.moving(now)
            && let Some(m) = &self.media
        {
            self.artworks.retain(|a| *a == m.artwork);
        }

        let turning = self.hud.pods.is_some() && self.hud_row.get() > 0.;
        if moving {
            Motion::Full
        } else if turning || self.mark_moves() {
            Motion::Runs
        } else if self.shows_playing() {
            Motion::Slow
        } else {
            Motion::Still
        }
    }

    /// The symbol of a card that is seen moves by itself.
    fn mark_moves(&self) -> bool {
        let card = if self.expanded {
            self.card.as_ref().filter(|_| self.card_open)
        } else {
            let beside = self.beside == Beside::Download;
            self.download.as_ref().filter(|_| beside)
        };
        card.is_some_and(|c| c.mark.moves())
    }

    /// Whether something that the music moves is seen: the waveform or the progress.
    fn shows_playing(&self) -> bool {
        self.media.as_ref().is_some_and(|m| m.playing)
            && match self.view() {
                // A moon can be in its place.
                View::Playing | View::Peek => {
                    !self.options.config.disable_waveform && self.focus_mark.get() < 0.5
                }
                View::NowPlaying => {
                    !self.shows_card() && self.agenda.page() == agenda::Page::Player
                }
                _ => false,
            }
    }

    /// The next moment at which something happens by itself.
    pub fn next_event(&self) -> Option<f64> {
        let wanted = self.wanted();
        let waits = !self.expanded
            && (self.beside != wanted || self.peek_wanted || self.belongs() != self.present);
        [
            self.agenda.next_event(),
            self.hud_until,
            self.card_until,
            self.clock().and_then(|c| c.next(self.now)),
            self.privacy_changes(),
            self.peek_until.filter(|t| t.is_finite()),
            self.hover_at,
            self.around.back_at,
            self.hold_next.as_ref().map(|(at, _)| *at),
            waits.then_some(self.free_at).filter(|t| *t > self.now),
            self.paused_until,
            self.unskip_at,
            self.stretch_until,
        ]
        .into_iter()
        .flatten()
        .min_by(f64::total_cmp)
    }

    /// When the next length in the list is another one.
    fn privacy_changes(&self) -> Option<f64> {
        let card = self.card.as_ref().filter(|_| self.shows_privacy())?;
        let time = self.agenda.time();
        let all = card.rows.iter().filter_map(|r| r.changes_in(time));
        all.min_by(f64::total_cmp).map(|wait| self.now + wait)
    }

    fn end_peek(&mut self, spring: Spring) {
        self.peek_wanted = false;
        if self.peek_until.take().is_some() {
            self.go(spring);
        }
    }

    /// Start what is due.
    fn change(&mut self) {
        let now = self.now;
        let due = |at: &mut Option<f64>| at.take_if(|t| *t <= now).is_some();
        if due(&mut self.hud_until) {
            self.hud_wanted = self.hud_later.take();
        }
        if self.peek_until.is_some_and(|t| t <= now) {
            self.end_peek(motion::PEEK_ENDS);
        }
        if due(&mut self.paused_until) {
            self.rests = true;
        }
        if due(&mut self.unskip_at) {
            self.way.0.to(0., motion::SKIP_ENDS);
        }
        if due(&mut self.stretch_until) {
            self.stretch.to(0., motion::STRETCH_ENDS);
        }
        if due(&mut self.hover_at) {
            self.open();
        }
        if due(&mut self.around.back_at) {
            self.around.back = now;
        }
        if let Some((_, card)) = self.hold_next.take_if(|(at, _)| *at <= now) {
            self.open_held(card);
        }
        if due(&mut self.card_until) {
            self.close();
        }
        if !self.expanded && self.expansion.get() < 0.01 {
            self.card_open = false;
            if now >= self.free_at
                && !matches!(self.beside, Beside::Hud(_))
                && let Some((card, stays)) = self.card_next.take()
            {
                self.show_card(card, stays);
            }
        }
        if self.beside != Beside::Hud(HudKind::Screenshot)
            && !matches!(self.hud_wanted, Some(h) if h.kind == HudKind::Screenshot)
            && self.hud_row.get() < 0.01
        {
            self.offer = None;
        }
        self.appear();
        if self.expanded {
            let wanted = self.wanted();
            if self.beside != wanted {
                self.beside = wanted;
                self.go(motion::CLOSE);
            }
            return;
        }
        if now < self.free_at {
            return;
        }
        let wanted = self.wanted();
        if self.beside == wanted {
            let c = &self.options.config;
            let titled = self.media.as_ref().is_some_and(|m| !m.title.is_empty());
            let peeks = match self.cell() {
                Some(Cell::Artwork) => titled && c.enable_quick_peek,
                Some(Cell::Event) => c.enable_calendar_quick_peek,
                _ => false,
            };
            if peeks && !self.options.pill {
                self.peek_wanted = false;
                if self.peek_until.replace(f64::INFINITY).is_none() {
                    self.go(motion::PEEK);
                }
            } else if self.peek_until == Some(f64::INFINITY) {
                self.end_peek(motion::PEEK_ENDS);
            }
            if std::mem::take(&mut self.peek_wanted)
                && matches!(wanted, Beside::Playing | Beside::Calendar)
            {
                let stays = if wanted == Beside::Calendar {
                    self.options.config.calendar_peek_duration
                } else {
                    self.options.config.peek_duration
                };
                self.peek_until = Some(now + stays);
                self.go(motion::PEEK);
            }
        } else if self.beside == Beside::Nothing {
            self.beside = wanted;
            let takes = self.takes(wanted);
            self.free_at = now + motion::enter_time(takes);
            if let Some(hud) = self.hud_wanted {
                self.hud = hud;
                self.hud_since = now;
                self.pods.set(0.);
                self.pods.to(1., motion::PODS);
                self.word_before = (Word::default(), false);
                self.begin_parts(takes / 2.);
                // A bar that just appears does not fill from zero.
                self.hud_value.set(hud.filled());
                self.hud_symbol.set(hud.value);
                let off = |off: bool| f64::from(u8::from(off));
                self.muted.set(off(hud.off));
                if hud.switched {
                    // One sees it change, once there is room.
                    let old = Hud {
                        off: !hud.off,
                        ..hud
                    };
                    self.hud_value.set(old.filled());
                    self.muted.set(off(old.off));
                    self.hud_value
                        .later(hud.filled(), motion::LEVEL, takes * 0.5);
                    self.muted.later(off(hud.off), motion::SYMBOL, takes * 0.5);
                }
                for (wave, on) in self.waves.iter_mut().zip(Self::waves(hud)) {
                    wave.set(f64::from(u8::from(on)));
                }
                self.hud_until = Some(self.free_at + self.stays(hud));
            }
            self.go(motion::enter(takes));
        } else {
            // It goes as fast as what comes after it.
            let d = match (self.beside, wanted) {
                (_, Beside::Hud(_)) => self.takes(wanted),
                (Beside::Playing, _) if self.dismissed => motion::DISMISS,
                _ => motion::ACTIVITY,
            };
            if let Beside::Hud(kind) = self.beside {
                self.closing = Some((kind, now + d));
            }
            self.peek_until = None;
            self.beside = Beside::Nothing;
            self.free_at = now + d;
            self.go(motion::leave(d));
        }
    }

    fn waves(hud: Hud) -> [bool; 2] {
        [hud.value > 0.25, hud.value >= 0.75]
    }

    /// What follows the pointer, the HUD and the player.
    fn aim(&mut self) {
        let is = |b: bool| f64::from(u8::from(b));
        let peeking = matches!(self.view(), View::Peek | View::CalendarPeek);
        let raised = !self.expanded && (self.pointer.is_some() || self.near || peeking);
        self.raised.to(
            is(raised),
            if self.now < self.free_at && !self.expanded {
                motion::HOVER_MEANWHILE
            } else if raised {
                motion::HOVER
            } else {
                motion::HOVER_ENDS
            },
        );
        self.press.to(is(self.down), motion::PRESS);

        self.over_waveform
            .to(is(self.cell() == Some(Cell::Waveform)), motion::CELL);

        let hud = self.hud;
        let spring = match hud.kind {
            k if k.is_level() => motion::LEVEL,
            k if k.is_battery() => motion::BATTERY,
            _ => motion::RING,
        };
        self.hud_value.to(hud.filled(), spring);
        self.hud_symbol.to(hud.value, motion::SYMBOL);
        self.muted.to(is(hud.off), motion::SYMBOL);
        for (wave, on) in self.waves.iter_mut().zip(Self::waves(hud)) {
            wave.to(is(on), motion::SYMBOL);
        }

        let playing = self.media.as_ref().is_some_and(|m| m.playing);
        self.playing.to(is(playing), motion::PLAYING);
        for (glyph, shown) in [
            (&mut self.pause_glyph, playing),
            (&mut self.play_glyph, !playing),
        ] {
            if shown {
                glyph.later(1., motion::GLYPH, motion::GLYPH_AFTER);
            } else {
                glyph.to(0., motion::GLYPH_LEAVES);
            }
        }

        let choice = self.options.config.control_choice;
        let (on, one) = self
            .media
            .as_ref()
            .map_or((false, false), |m| match choice {
                ControlChoice::Shuffle => (m.shuffle == Some(true), false),
                ControlChoice::Repeat => (
                    m.repeat.is_some_and(|r| r != Repeat::Off),
                    m.repeat == Some(Repeat::One),
                ),
                ControlChoice::Like | ControlChoice::CopyLink => (false, false),
            });
        let turns = if on {
            motion::ACTION
        } else {
            motion::ACTION_ENDS
        };
        self.action_on.to(is(on), turns);
        self.repeat_one.to(is(one), motion::REPEAT_ONE);
        self.action_works
            .to(is(self.works(Control::Action)), motion::FADE);

        let row = if self.output_open {
            motion::OUTPUT
        } else {
            motion::OUTPUT_ENDS
        };
        self.output.to(is(self.output_open), row);
        self.volume
            .to(self.sound.volume.clamp(0., 1.), motion::JUMP);
        self.volume_bar
            .to(is(self.volume_drag.is_some_and(|d| d.moved)), motion::BAR);
        for (i, end) in self.volume_ends.iter_mut().enumerate() {
            end.to(is(self.volume_pressed == Some(i)), motion::FADE);
        }
        let marks = self.focused && self.options.config.replace_waveform_during_focus;
        self.focus_mark.to(is(marks), motion::FADE);

        let over = self
            .pointer
            .filter(|_| self.card_open && self.expanded)
            .and_then(|at| self.card_target(at))
            .flatten();
        for i in 0..card::TARGETS {
            self.card_hover[i].to(is(over == Some(i)), motion::BUTTON_HOVER_ENDS);
            let down = over == Some(i) && self.card_pressed == Some(Some(i));
            self.card_press[i].to(if down { 0.93 } else { 1. }, motion::BUTTON);
        }

        let Live {
            microphone,
            camera,
            screen,
        } = self.live;
        let shown = [microphone, camera, screen];
        let any = shown.contains(&true) && self.present;
        self.live_out
            .to(is(any), if any { motion::LIVE } else { motion::LIVE_ENDS });
        let touch = match (self.over_live, self.live_pressed) {
            (true, true) => 0.93,
            (true, false) => 1.08,
            _ => 1.,
        };
        self.live_touch.to(touch, motion::BUTTON);
        for (mark, on) in self.live_marks.iter_mut().zip(shown) {
            // The last ones leave together with their place.
            if any {
                mark.to(is(on), motion::LIVE);
            } else if self.live_out.get() < 0.01 {
                mark.set(0.);
            }
        }

        self.bar
            .to(is(self.drag.is_some_and(|d| d.moved)), motion::BAR);
        let over = self
            .pointer
            .filter(|_| self.expanded && self.media.is_some() && self.drag.is_none())
            .and_then(|at| self.control_at(at));
        for c in CONTROLS {
            let b = &mut self.buttons[c as usize];
            if over == Some(c) {
                b.hover.set(1.);
            } else {
                b.hover.to(0., motion::BUTTON_HOVER_ENDS);
            }
            let down = self.pressed == Some(c) && over == Some(c);
            b.scale.to(if down { 0.85 } else { 1. }, motion::BUTTON);
        }
    }

    // Places

    /// How much of a sideways swipe the edge follows.
    pub const fn follows(&self) -> f64 {
        self.options.or(0.9333, 0.75)
    }

    /// Size without the hover, and how far its middle is to the right.
    pub fn size(&self) -> (f64, f64, f64) {
        let (mut w, mut h) = (self.width.get(), self.height.get());
        let (x, y) = (self.way.0.get(), self.way.1.get());
        if self.expanded {
            let side = x.abs() * self.follows();
            return (w + side, h, side / 2. * x.signum());
        }
        if y < 0. && matches!(self.view(), View::Peek | View::CalendarPeek) {
            h -= 32. * 0.35 * (-y / 12.).min(1.);
        } else {
            w += if y > 0. {
                y * self.options.or(1., 0.9)
            } else {
                y
            };
            h += y.max(0.) * self.options.or(0.75, 0.65);
        }
        let e = self.stretch.get();
        if x.abs() < e.abs() {
            let side = e.abs() * 0.96 * (1. + (e.abs() / STRETCH).min(1.));
            return (w + side, h, side / 2. * e.signum());
        }
        let side = x.abs() * self.follows();
        (w + side, h, side / 2. * x.signum())
    }

    /// How much wider the left and the right side of a HUD are while a key cannot go further.
    pub fn stretched(&self) -> [f64; 2] {
        let e = self.stretch.get() / STRETCH;
        [-e, e].map(|e| 1. + 0.015 * e.clamp(0., 1.))
    }

    /// The island is larger under the pointer, and a little smaller while it is pressed.
    pub fn scale(&self) -> (f64, f64) {
        let (up, down) = (self.raised.get(), self.press.get());
        let y = self.way.1.get();
        let pull = match y {
            _ if !self.expanded => 1.,
            ..0. => 1. + 0.15 * y / 40.,
            _ => 1. + 0.04 * y / 30.,
        };
        (
            (1. + 0.075 * up) * (1. - 0.04 * down),
            (1. + 0.15 * up) * (1. - 0.1 * down) * pull,
        )
    }

    /// Top and bottom corners. A swipe downwards makes them rounder.
    pub fn radii(&self) -> (f64, f64) {
        let p = if self.expanded {
            0.
        } else {
            (self.way.1.get() / 12.).clamp(0., 1.)
        };
        (
            self.top_radius.get() + 2. * p,
            self.bottom_radius.get() + 3. * p,
        )
    }

    /// Where the pointer is for the island: what it covers now and what it is about to cover,
    /// without what it grows under the pointer.
    pub fn input(&self) -> Rect {
        if !self.present {
            return Rect::new(0., 0., 0., 0.);
        }
        let (w, h, _) = self.size();
        let around = if self.expanded { MARGIN } else { 0. };
        let w = self.width.target().max(w) + 2. * around;
        let h = self.height.target().max(h) + around + self.options.top();
        Rect::new(-w / 2., 0., w, h)
    }

    /// How large the expanded view is, compared to its place.
    pub fn zoom(&self) -> f64 {
        self.width.get() / self.expanded_size().0
    }

    fn left(&self) -> f64 {
        -self.expanded_size().0 / 2.
    }

    pub fn artwork_at(&self) -> Rect {
        Rect::new(self.left() + 18., 18., 56., 56.)
    }

    /// Title and artist, beside the artwork.
    pub fn titles_at(&self) -> [Rect; 2] {
        let art = self.artwork_at();
        let x = art.right() + 11.5;
        let y = art.y + if self.options.real_notch { 23. } else { 11. };
        let w = self.waveform_at().x - 4. - x;
        [Rect::new(x, y, w, 16.), Rect::new(x, y + 16.2, w, 15.5)]
    }

    pub fn waveform_at(&self) -> Rect {
        let y = 18. + if self.options.real_notch { 16. } else { 8. };
        let x = -self.left() - 18. - 6. - 24. - self.options.or(0., 0.5);
        Rect::new(x, y, 24., 24.)
    }

    /// The time, the bar and the time that is left.
    pub fn progress_at(&self) -> Rect {
        Rect::new(self.left() + 21., 88., self.expanded_size().0 - 42., 12.)
    }

    /// The texts beside the progress bar, and the part that is done.
    pub fn progress(&self) -> ([String; 2], f64) {
        let Some(m) = &self.media else {
            return (["-:--".into(), "-:--".into()], 0.);
        };
        let remaining = self.options.config.show_remaining_time;
        let at = m.position_at(self.now);
        if m.length <= 0. {
            let unknown = if remaining { "--:--" } else { "-:--" };
            return ([time(at), unknown.into()], 0.);
        }
        let part = (m.part_at(self.now) + self.jump.get()).clamp(0., 1.);
        let after = if remaining {
            format!("-{}", time(m.length - at))
        } else {
            time(m.length)
        };
        ([time(at), after], part)
    }

    /// The bar between the texts, 6 high.
    pub fn track(&self) -> Rect {
        let all = self.progress_at();
        let [before, after] = self.progress().0.map(|t| time_width(&t) + 9.);
        Rect::new(all.x + before, all.y + 3., all.w - before - after - 1.4, 6.)
    }

    /// The volume: less, how much it is, and more.
    pub fn volume_at(&self) -> [Rect; 3] {
        let w = self.expanded_size().0 - 36. - 18.;
        let (x, y) = (-w / 2., 170.2);
        let (low, high, gap) = (20., 26., 5.);
        let bar = w - low - high - 2. * gap;
        [
            Rect::new(x, y - 3., low, 18.),
            Rect::new(x + low + gap, y + 3., bar, 6.),
            Rect::new(x + w - high, y - 3., high, 18.),
        ]
    }

    pub fn control(&self, c: Control) -> Rect {
        match self.agenda.page() {
            agenda::Page::Player => {}
            agenda::Page::Calendar => return Rect::new(0., 0., 0., 0.),
            agenda::Page::Duo => {
                let places = agenda::Player::new(&self.agenda);
                return places.control(c).unwrap_or(Rect::new(0., 0., 0., 0.));
            }
        }
        // Five equal cells with equal gaps.
        let pad = self.options.or(0., 6.);
        let step = (self.expanded_size().0 - 36. - pad - 5. * 48.) / 4. + 48.;
        let x = step
            * match c {
                Control::Action => -2.,
                Control::Previous => -1.,
                Control::PlayPause => 0.,
                Control::Next => 1.,
                Control::Output => 2.,
            };
        Rect::new(x - 24., 112.2, 48., 46.)
    }

    fn control_at(&self, at: (f64, f64)) -> Option<Control> {
        CONTROLS.into_iter().find(|&c| self.control(c).contains(at))
    }
}

/// What the calendar needs of them.
fn agenda_options(o: &Options) -> agenda::Options {
    let c = &o.config;
    agenda::Options {
        size: expanded_size(o),
        housing: match (o.pill, o.real_notch) {
            (true, _) => agenda::Housing::Pill,
            (_, true) => agenda::Housing::Notch,
            _ => agenda::Housing::Simulated,
        },
        right_to_left: crate::i18n::language().right_to_left,
        customs: agenda::Customs::here(),
        zone: jiff::tz::TimeZone::system(),
        before: jiff::SignedDuration::from_secs_f64(c.time_before_event * 60.),
        always_month: c.always_show_month_view,
        indicators: c.use_event_indicators,
        weather: c.show_weather_on_empty_day,
        calendar_color: c.use_calendar_color,
        colored_bar: c.use_colored_calendar_indicator,
    }
}

fn expanded_size(o: &Options) -> (f64, f64) {
    let (w, h) = o.notch;
    if o.real_notch {
        ((w + 160.).max(345.), (h + 142.).max(175.))
    } else {
        (o.or(345., 321.), 175.)
    }
}

/// The pattern of the waveform is another one each time the program starts.
fn options_seed() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    RandomState::new().hash_one(0)
}

/// One number and the first letter of its unit.
pub fn short_time(seconds: f64) -> String {
    let s = seconds.max(0.).round() as u64;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

fn time(seconds: f64) -> String {
    let s = seconds.max(0.).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// All digits are as wide as each other, so it does not have to be measured.
fn time_width(text: &str) -> f64 {
    text.chars()
        .map(|c| if c.is_ascii_digit() { 6.5 } else { 3.6 })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(title: &str, id: u64) -> Option<Media> {
        Some(Media {
            title: title.into(),
            artwork: Artwork { id, bytes: None },
            playing: true,
            length: 200.,
            ..Media::default()
        })
    }

    fn volume(value: f64) -> Hud {
        Hud::new(HudKind::Volume, value)
    }

    /// Run until `seconds` later, at 120 Hz.
    fn run(i: &mut Island, seconds: f64) -> Motion {
        let end = i.now + seconds;
        let mut m = Motion::Still;
        while i.now < end {
            m = i.advance(i.now + 1. / 120.);
        }
        m
    }

    fn recorded(rows: usize, pill: bool) -> Island {
        let mut i = Island::new(Options {
            pill,
            real_notch: !pill,
            config: Config {
                expand_notch_on_hover: true,
                ..Config::default()
            },
            ..Options::default()
        });
        i.set_live(Live {
            microphone: true,
            camera: true,
            screen: false,
        });
        i.set_privacy(Some(list(rows)));
        run(&mut i, 2.);
        i
    }

    fn list(rows: usize) -> Card {
        let row = |n| card::Row {
            sensor: crate::privacy::Sensor::Microphone,
            name: format!("{n}"),
            text: String::new(),
            since: jiff::Timestamp::UNIX_EPOCH,
            until: None,
            process: (n == 0).then_some(42),
            customs: agenda::Customs::of("en_US"),
        };
        Card {
            rows: (0..rows).map(row).collect(),
            ..Card::empty(card::Sort::Privacy, 0)
        }
    }

    #[test]
    fn the_symbols_open_who_records() {
        for pill in [false, true] {
            let mut i = recorded(2, pill);
            let top = i.options.top();
            let at = i.live_at().unwrap();
            let middle = (at.middle().0, at.middle().1 + top);
            assert!(!i.input().contains(middle), "beside it");
            assert!(i.live_input().unwrap().contains(middle));
            // The island does not open by itself there, as it does under the pointer.
            i.pointer_moved(middle);
            run(&mut i, 3.);
            assert!(!i.is_open());
            i.button_down();
            i.button_up();
            assert!(i.is_open() && i.shows_card());
            assert!(i.take_actions().is_empty());
            // It is under the pointer from the first moment on.
            let reaches =
                |i: &Island| i.input().contains(middle) || i.live_input().unwrap().contains(middle);
            for _ in 0..120 {
                assert!(reaches(&i));
                i.advance(i.now + 1. / 120.);
            }

            // Another one, and one less.
            let high = i.height.target();
            i.set_privacy(Some(list(3)));
            assert!(i.is_open() && i.height.target() > high);
            i.set_privacy(Some(list(1)));
            assert!(i.is_open() && i.height.target() < high);
            run(&mut i, 1.);
            let places = i
                .card
                .as_ref()
                .unwrap()
                .places(&i.options, i.expanded_size().0);
            let row = places.rows[0].middle();
            i.pointer_moved((row.0, row.1 + top));
            i.button_down();
            i.button_up();
            assert_eq!(i.take_actions(), [Action::Window(42)]);

            // It counts, and not more often than that.
            let next = i.next_event().unwrap();
            assert!(next > i.now && next < i.now + 1.1);
            i.pointer_left();
            assert!(!i.is_open());
            run(&mut i, 2.);
            assert_eq!(i.next_event(), None);
        }
    }

    #[test]
    fn a_second_click_on_the_symbols_closes_it() {
        let mut i = recorded(2, false);
        for open in [true, false, true] {
            let at = i.live_at().unwrap().middle();
            i.pointer_moved(at);
            i.button_down();
            i.button_up();
            assert_eq!(i.is_open(), open);
            run(&mut i, 2.);
        }
        // Released somewhere else.
        i.pointer_moved(i.live_at().unwrap().middle());
        i.button_down();
        i.pointer_moved((0., 60.));
        i.button_up();
        assert!(i.is_open());
        i.pointer_left();
        // Nothing records any more.
        run(&mut i, 1.);
        i.set_live(Live::default());
        run(&mut i, 2.);
        assert_eq!(i.live_input(), None);
    }

    #[test]
    fn the_cells_are_buttons() {
        let mut i = playing();
        i.pointer_moved((-105., 10.));
        run(&mut i, 3.);
        assert_eq!(i.view(), View::Peek, "as long as it is there");
        i.button_down();
        i.button_up();
        assert_eq!(i.take_actions(), [Action::Raise]);
        i.pointer_moved((105., 10.));
        run(&mut i, 0.5);
        assert_eq!(i.view(), View::Playing);
        i.button_down();
        i.button_up();
        assert_eq!(i.take_actions(), [Action::Press(Control::PlayPause)]);
        assert!(!i.is_open());
    }

    fn playing() -> Island {
        let mut i = Island::new(Options::default());
        i.set_media(song("a", 1));
        run(&mut i, 5.);
        i
    }

    #[test]
    fn the_time_to_an_event_comes_beside_the_notch_while_music_plays() {
        let mut i = playing();
        i.agenda.set_live(
            Some(agenda::Live {
                item: std::sync::Arc::new(agenda::Item {
                    id: "a".into(),
                    calendar: "a".into(),
                    color: [1, 2, 3],
                    kind: crate::calendar::Kind::Prayer,
                    title: "Fajr".into(),
                    start: jiff::Timestamp::UNIX_EPOCH,
                    end: jiff::Timestamp::UNIX_EPOCH,
                    all_day: false,
                    place: String::new(),
                    meeting: None,
                }),
                running: false,
                left: 360.,
                progress: 0.6,
            }),
            true,
        );
        // As for each picture on a display: the clock is set first.
        let mut motion = Motion::Full;
        for _ in 0..360 {
            let now = i.now + 1. / 120.;
            i.agenda.set_clock(now, jiff::Timestamp::UNIX_EPOCH);
            motion = i.advance(now);
        }
        assert_eq!(i.view(), View::Calendar);
        assert!(i.agenda.beside.row.get() > 0.99, "it can be seen");
        assert_ne!(motion, Motion::Full, "it comes to rest");
        assert!(i.playing_row.get() < 0.01);
    }

    #[test]
    fn shows_a_new_track_and_then_only_the_artwork() {
        let mut i = Island::new(Options::default());
        i.set_media(song("z", 1));
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Playing, "it has played before");
        i.set_media(song("a", 1));
        run(&mut i, 0.1);
        assert_eq!(i.view(), View::Peek);
        assert_eq!(run(&mut i, 4.), Motion::Slow);
        assert_eq!(i.view(), View::Playing);
        i.set_media(song("a", 1));
        run(&mut i, 0.5);
        assert_eq!(i.view(), View::Playing, "the same track does not peek");
    }

    #[test]
    fn rests_where_the_music_moves_nothing() {
        let with = |config| {
            let mut i = Island::new(Options {
                config,
                ..Options::default()
            });
            i.set_media(song("a", 1));
            i
        };
        let mut i = with(Config {
            disable_waveform: true,
            ..Config::default()
        });
        assert_eq!(run(&mut i, 5.), Motion::Still);
        // The player has a progress bar all the same.
        i.open();
        assert_eq!(run(&mut i, 3.), Motion::Slow);
        // A swipe leads to the calendar.
        let mut i = with(Config {
            enable_calendar: true,
            ..Config::default()
        });
        run(&mut i, 5.);
        i.open();
        assert_eq!(run(&mut i, 3.), Motion::Slow);
        for page in [agenda::Page::Calendar, agenda::Page::Duo] {
            i.agenda.turn(page);
            run(&mut i, 3.);
            assert_eq!(i.agenda.page(), page);
            assert_eq!(run(&mut i, 1.), Motion::Still, "{page:?}");
        }
        i.agenda.turn(agenda::Page::Player);
        assert_eq!(run(&mut i, 3.), Motion::Slow);
    }

    #[test]
    fn does_not_listen_while_it_saves_power() {
        let mut i = Island::new(Options {
            config: Config {
                use_live_waveform: true,
                ..Config::default()
            },
            ..Options::default()
        });
        i.set_media(song("a", 1));
        run(&mut i, 5.);
        for saving in [false, true, false] {
            i.save_power(saving);
            assert_eq!(i.listens(), !saving);
        }
        // Headphones that turn can do with fewer pictures, but not as they come.
        i.show_hud(Hud {
            pods: Some(Pods::Pro),
            ..Hud::new(HudKind::Headphones, 0.5)
        });
        assert_eq!(run(&mut i, 0.5), Motion::Full);
        assert_eq!(run(&mut i, 2.), Motion::Runs);
    }

    #[test]
    fn one_leaves_before_the_next_comes() {
        let mut i = playing();
        i.show_hud(volume(0.5));
        run(&mut i, 0.1);
        assert_eq!(i.view(), View::Idle);
        run(&mut i, 0.5);
        assert_eq!(i.view(), View::Hud(HudKind::Volume));
        i.show_hud(volume(0.6));
        run(&mut i, 1.3);
        assert_eq!(i.view(), View::Hud(HudKind::Volume), "it starts over");
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Playing);
    }

    #[test]
    fn a_hud_closes_the_expanded_view() {
        let mut i = playing();
        i.open();
        run(&mut i, 1.);
        i.show_hud(volume(0.5));
        assert!(!i.is_open());
        run(&mut i, 1.2);
        assert_eq!(i.view(), View::Hud(HudKind::Volume));
        i.open();
        run(&mut i, 2.);
        assert_eq!(i.view(), View::NowPlaying, "opening ends the HUD");
    }

    #[test]
    fn a_click_opens_and_leaving_closes() {
        let mut i = playing();
        i.pointer_moved((0., 5.));
        run(&mut i, 0.5);
        assert!(!i.is_open());
        assert!((i.scale().1 - 1.15).abs() < 0.02);
        i.button_down();
        run(&mut i, 0.1);
        assert!(!i.is_open(), "only when it is let go");
        i.button_up();
        assert!(i.is_open());
        run(&mut i, 0.5);
        i.pointer_left();
        assert!(!i.is_open());
    }

    #[test]
    fn something_paused_stays_under_the_pointer() {
        let mut i = playing();
        i.pointer_moved((0., 5.));
        let mut paused = song("a", 1).unwrap();
        paused.playing = false;
        i.set_media(Some(paused));
        run(&mut i, 5.);
        assert_eq!(i.view(), View::Playing);
        i.pointer_left();
        run(&mut i, 2.5);
        assert_eq!(i.view(), View::Playing);
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Idle);
    }

    #[test]
    fn muting_drains_the_bar_and_unmuting_fills_it() {
        for off in [true, false] {
            let mut i = Island::new(Options::default());
            let (old, new) = if off { (0.6, 0.) } else { (0., 0.6) };
            i.show_hud(Hud {
                off,
                switched: true,
                ..Hud::new(HudKind::Volume, 0.6)
            });
            run(&mut i, 0.1);
            assert_eq!(i.hud_value.get(), old, "first as it was");
            assert_eq!(i.muted.get(), f64::from(u8::from(!off)));
            run(&mut i, 1.);
            assert!((i.hud_value.get() - new).abs() < 0.01);
            assert!((i.muted.get() - f64::from(u8::from(off))).abs() < 0.01);
            // Again while it is shown.
            i.show_hud(Hud {
                off: !off,
                switched: true,
                ..Hud::new(HudKind::Volume, 0.6)
            });
            run(&mut i, 0.05);
            assert!((0.01..0.59).contains(&i.hud_value.get()), "on the way");
        }
    }

    #[test]
    fn a_hud_that_leaves_does_not_turn_back() {
        let mut i = Island::new(Options::default());
        i.show_hud(volume(0.5));
        run(&mut i, 0.425 + 1.5 + 0.1);
        assert_eq!(i.view(), View::Idle);
        i.show_hud(volume(0.6));
        run(&mut i, 0.1);
        assert_eq!(i.view(), View::Idle);
        run(&mut i, 0.3);
        i.show_hud(volume(0.6));
        run(&mut i, 0.1);
        assert_eq!(i.view(), View::Hud(HudKind::Volume));
    }

    #[test]
    fn the_end_of_the_volume_stretches_it() {
        let mut i = Island::new(Options::default());
        let end = Hud {
            limit: Some(true),
            ..volume(1.)
        };
        i.show_hud(end);
        run(&mut i, 0.6);
        assert_eq!(i.size().2, 0., "not as it comes");
        for _ in 0..10 {
            i.show_hud(end);
            run(&mut i, 0.05);
        }
        let (w, _, x) = i.size();
        assert!(w > 165. + 184. + 4. && x > 2.);
        run(&mut i, 0.9);
        assert!(i.size().2.abs() < 0.1);
        run(&mut i, 0.3);
        assert_eq!(i.view(), View::Idle);
    }

    #[test]
    fn what_leaves_keeps_its_content() {
        let mut i = Island::new(Options::default());
        i.show_hud(volume(0.5));
        run(&mut i, 0.6);
        i.show_hud(Hud::new(HudKind::Charging, 0.8));
        run(&mut i, 0.1);
        assert_eq!(i.hud.kind, HudKind::Volume);
        run(&mut i, 1.);
        assert_eq!(i.hud.kind, HudKind::Charging);
        assert!((i.size().0 - 165. - 168.).abs() < 1.);
        run(&mut i, 3.);
        assert_eq!(i.view(), View::Hud(HudKind::Charging), "it stays for 5 s");
    }

    fn dropped() -> Card {
        crate::airdrop::samples().remove(0)
    }

    #[test]
    fn a_hint_comes_before_the_card() {
        let mut i = Island::new(Options::default());
        i.set_download(Some(dropped()), true);
        i.hold(dropped(), 0.45);
        run(&mut i, 0.3);
        assert!(!i.is_open() && i.raised.get() > 0.5);
        run(&mut i, 0.3);
        assert!(i.is_open());
        i.let_go();
        i.close();
        run(&mut i, 1.);
        // It only comes past.
        i.hold(dropped(), 0.45);
        run(&mut i, 0.3);
        i.let_go();
        run(&mut i, 1.);
        assert!(!i.is_open() && i.raised.get() < 0.01);
        i.hold(dropped(), 0.);
        assert!(i.is_open());
    }

    #[test]
    fn the_area_around_makes_room_for_the_pointer() {
        let mut i = Island::new(Options::default());
        run(&mut i, 1.);
        let beside = (i.input().right() + 20., 10.);
        assert!(i.around().is_none() && !i.steps_aside(beside));
        i.look_around(true);
        assert!(i.around().unwrap().contains(beside) && !i.is_on(beside));
        assert!(!i.steps_aside((0., 10.)), "on the island");
        assert!(i.steps_aside(beside));
        assert!(i.around().is_none() && i.next_event().is_some());
        assert!(i.steps_aside(beside), "it is not on the island");
        run(&mut i, 3.1);
        assert!(i.around().is_some());
        // It is still there.
        assert!(i.steps_aside(beside));
        run(&mut i, 5.);
        assert!(i.around().is_none());
        run(&mut i, 2.);
        assert!(i.steps_aside(beside));
        run(&mut i, 3.1);
        assert!(i.around().is_some(), "it was away for long");
        assert!(i.steps_aside(beside));
        // It comes back when the pointer leaves it, and lets a click on its edge through.
        let area = i.area().unwrap();
        let edge = (area.x + 5., 10.);
        assert!(i.edges().unwrap()[0].contains(edge) && i.steps_aside(edge));
        assert!(i.edges().is_none() && i.around().is_none());
        run(&mut i, 0.3);
        assert!(i.around().is_some());
        assert!(i.steps_aside(edge) && i.edges().is_none());
        run(&mut i, 1.);
        assert!(i.around().is_none(), "the pointer rests there");
        // Something is dragged here.
        i.come_near();
        assert!(i.around().is_some());
        i.hold(dropped(), 0.);
        assert!(i.around().is_none());
    }

    #[test]
    fn hover_opens_if_wanted() {
        let mut i = Island::new(Options {
            config: Config {
                expand_notch_on_hover: true,
                hover_duration: 0.2,
                ..Config::default()
            },
            ..Options::default()
        });
        i.pointer_moved((0., 5.));
        run(&mut i, 0.1);
        assert!(!i.is_open());
        run(&mut i, 0.2);
        assert!(i.is_open());
    }

    #[test]
    fn the_other_button_opens_the_settings() {
        let mut i = playing();
        i.open();
        run(&mut i, 1.);
        i.pointer_moved((0., 190.));
        i.menu();
        assert!(i.take_actions().is_empty(), "beside it");
        i.pointer_moved((0., 90.));
        i.menu();
        assert_eq!(i.take_actions(), [Action::Settings]);
        assert!(!i.is_open());
    }

    #[test]
    fn what_is_switched_off_does_nothing() {
        let mut i = playing();
        let config = Config {
            swipe_to_toggle: false,
            swipe_to_skip: false,
            ..Config::default()
        };
        i.set_options(Options {
            config,
            ..Options::default()
        });
        i.pointer_moved((0., 5.));
        swipe(&mut i, 0., 3.);
        i.swipe_ended();
        swipe(&mut i, 4., 0.);
        i.swipe_ended();
        assert!(!i.is_open() && i.take_actions().is_empty());
        let config = Config {
            enable_now_playing: false,
            ..Config::default()
        };
        i.set_options(Options {
            config,
            ..Options::default()
        });
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Idle);
    }

    fn swipe(i: &mut Island, dx: f64, dy: f64) {
        for _ in 0..40 {
            i.swiped(dx, dy);
            run(i, 1. / 120.);
        }
    }

    #[test]
    fn swipes() {
        let mut i = playing();
        i.pointer_moved((0., 5.));
        swipe(&mut i, 0., 3.);
        assert!(i.is_open());
        i.swipe_ended();
        swipe(&mut i, 0., -3.);
        assert!(!i.is_open());
        i.swipe_ended();
        run(&mut i, 1.);
        swipe(&mut i, 4., 0.);
        assert!(i.take_actions().is_empty(), "not before the fingers leave");
        let (w, _, x) = i.size();
        assert!(w > 260. && x > 10., "it follows to the right: {w} {x}");
        i.swipe_ended();
        assert_eq!(i.take_actions(), [Action::Press(Control::Next)]);
        run(&mut i, 1.);
        swipe(&mut i, 0., -3.);
        i.swipe_ended();
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Idle, "dismissed");
        swipe(&mut i, 0., 3.);
        i.swipe_ended();
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Playing);
        assert!(!i.is_open());
    }

    #[test]
    fn something_paused_leaves_after_a_while() {
        let mut i = playing();
        let mut m = song("a", 1);
        m.as_mut().unwrap().playing = false;
        i.set_media(m);
        run(&mut i, 2.);
        assert_eq!(i.view(), View::Playing);
        assert!(i.next_event().is_some());
        run(&mut i, 2.);
        assert_eq!(i.view(), View::Idle);
        i.set_media(song("a", 1));
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Playing);
    }

    #[test]
    fn controls() {
        let mut i = playing();
        i.open();
        i.pointer_moved(i.control(Control::PlayPause).middle());
        i.button_down();
        i.button_up();
        assert_eq!(i.take_actions(), [Action::Press(Control::PlayPause)]);
        i.pointer_moved(i.control(Control::Next).middle());
        i.button_down();
        i.pointer_moved((0., 60.));
        i.button_up();
        assert!(i.take_actions().is_empty(), "let go elsewhere");
    }

    fn pill(config: Config) -> Island {
        Island::new(Options {
            notch: (74., 24.5),
            real_notch: false,
            pill: true,
            config,
        })
    }

    #[test]
    fn the_calendar_opens_if_nothing_plays_and_has_no_progress_bar() {
        let mut i = Island::new(Options {
            config: Config {
                enable_calendar: true,
                idle_activity: IdleActivity::Calendar,
                ..Config::default()
            },
            ..Options::default()
        });
        i.open();
        assert_eq!(i.agenda.page(), agenda::Page::Calendar);
        i.set_media(crate::player::Player::demo().media());
        i.pointer_moved(i.track().middle());
        i.button_down();
        i.button_up();
        assert_eq!(i.take_actions(), []);
    }

    #[test]
    fn a_pill_comes_with_what_it_shows() {
        let mut i = pill(Config {
            idle_activity: IdleActivity::None,
            ..Config::default()
        });
        assert_eq!(run(&mut i, 1.), Motion::Still);
        assert_eq!(i.input().w, 0.);
        i.show_hud(volume(0.5));
        run(&mut i, 0.5);
        assert!(i.presence.get() > 0.9 && i.view() == View::Idle);
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Hud(HudKind::Volume));
        assert!((i.size().0 - 246.).abs() < 0.5);
        run(&mut i, 3.);
        assert_eq!(i.presence.get(), 0.);
        assert!(i.next_event().is_none());
        i.set_media(song("a", 1));
        run(&mut i, 2.);
        assert!((i.size().0 - 136.).abs() < 0.5);
        i.peek();
        run(&mut i, 0.5);
        assert_eq!(i.view(), View::Playing, "a pill has no room for a title");
        i.open();
        run(&mut i, 2.);
        assert_eq!(i.input().h, 175. + 32. + 2.5);
    }

    #[test]
    fn hides_what_must_not_be_seen() {
        let mut i = playing();
        i.hide(Hidden {
            activities: true,
            island: true,
            ..Hidden::default()
        });
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Idle);
        assert_eq!(i.presence.get(), 1., "a real notch cannot go");
        i.show_hud(volume(0.5));
        run(&mut i, 1.);
        assert_eq!(i.view(), View::Hud(HudKind::Volume));

        let mut i = pill(Config::default());
        i.set_media(song("a", 1));
        run(&mut i, 3.);
        i.hide(Hidden {
            activities: true,
            island: true,
            ..Hidden::default()
        });
        run(&mut i, 2.);
        assert_eq!(i.presence.get(), 0.);
        i.hide(Hidden::default());
        run(&mut i, 2.);
        assert_eq!((i.presence.get(), i.view()), (1., View::Playing));
    }

    #[test]
    fn the_volume_has_a_row_of_its_own() {
        let mut i = playing();
        i.set_sound(Sound {
            volume: 0.5,
            known: true,
            ..Sound::default()
        });
        i.open();
        run(&mut i, 1.);
        let click = |i: &mut Island, at| {
            i.pointer_moved(at);
            i.button_down();
            i.button_up();
            run(i, 1.);
        };
        let output = i.control(Control::Output).middle();
        click(&mut i, output);
        assert!(i.take_actions().is_empty());
        assert!((i.size().1 - 207.).abs() < 0.1);
        let [low, bar, high] = i.volume_at();
        assert!(bar.y + 6. < 207. && high.right() < i.expanded_size().0 / 2.);
        click(&mut i, high.middle());
        click(&mut i, low.middle());
        click(&mut i, (bar.x + bar.w / 4., bar.middle().1));
        let told: Vec<_> = i.take_actions();
        let [Action::Volume(a), Action::Volume(b), Action::Volume(c)] = told[..] else {
            panic!("{told:?}");
        };
        assert!((a - 0.6).abs() < 1e-9 && (b - 0.5).abs() < 1e-9 && (c - 0.25).abs() < 0.01);
        click(&mut i, output);
        assert!((i.size().1 - 175.).abs() < 0.1);
    }

    #[test]
    fn the_time_at_the_end_has_two_meanings() {
        let mut i = playing();
        i.open();
        run(&mut i, 1.);
        let all = i.progress_at();
        i.pointer_moved((all.right() - 5., all.middle().1));
        i.button_down();
        i.button_up();
        assert_eq!(i.take_actions(), [Action::Remaining(false)]);
        assert_eq!(i.progress().0[1], "3:20");
    }

    #[test]
    fn a_click_seeks_and_a_drag_is_relative() {
        let mut i = playing();
        i.open();
        run(&mut i, 1.);
        let track = i.track();
        i.pointer_moved(track.middle());
        i.button_down();
        i.button_up();
        let [Action::Seek(part)] = i.take_actions()[..] else {
            panic!("no seek");
        };
        assert!((part - 0.5).abs() < 0.01, "{part}");
        assert!(i.progress().1 < 0.1, "it moves there");
        run(&mut i, 0.3);
        assert!((i.progress().1 - 0.5).abs() < 0.01);
        // What the player still says is not believed yet.
        i.set_media(song("a", 1));
        assert!((i.progress().1 - 0.5).abs() < 0.01);

        i.pointer_moved((track.x + 20., track.middle().1));
        i.button_down();
        i.pointer_moved((track.x + 20. + track.w / 4., 300.));
        i.button_up();
        let [Action::Seek(part)] = i.take_actions()[..] else {
            panic!("no seek");
        };
        assert!((part - 0.75).abs() < 0.02, "{part}");
    }

    #[test]
    fn everything_comes_to_rest_and_stays_on_the_surface() {
        let mut i = Island::new(Options::default());
        i.open();
        let mut largest: f64 = 0.;
        for _ in 0..600 {
            i.advance(i.now + 1. / 120.);
            largest = largest.max(i.height.get());
        }
        assert!(largest > 180., "it bounces: {largest}");
        assert!(largest + 66. < f64::from(SURFACE.1), "{largest}");
        assert_eq!(i.advance(i.now), Motion::Still);
        assert!(i.next_event().is_none());
        i.close();
        assert_eq!(run(&mut i, 3.), Motion::Still);
        assert_eq!(i.size(), (165., 33., 0.));
        assert!(i.next_event().is_none());
    }

    #[test]
    fn nothing_overlaps_in_the_expanded_view() {
        for real_notch in [true, false] {
            let i = Island::new(Options {
                real_notch,
                ..Options::default()
            });
            let (w, h) = i.expanded_size();
            let [title, artist] = i.titles_at();
            assert!(title.right() < i.waveform_at().x);
            assert!(artist.y + artist.h <= i.artwork_at().y + i.artwork_at().h);
            assert!(i.progress_at().y > i.artwork_at().y + i.artwork_at().h);
            for (n, c) in CONTROLS.into_iter().enumerate() {
                let r = i.control(c);
                assert!(r.y > i.progress_at().y + i.progress_at().h && r.y + r.h < h);
                assert!(r.x >= -w / 2. && r.right() <= w / 2.);
                assert_eq!(c as usize, n);
            }
        }
    }
}
