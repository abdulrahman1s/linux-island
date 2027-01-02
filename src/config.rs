//! The settings of the user in `config.toml`, for the island and for the settings app.

use crate::tr;
use anyhow::{Context, Result, bail};
use rustix::{fs::inotify, io::Errno};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs, io,
    mem::MaybeUninit,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, Value};

/// A kind of value that a setting can have.
pub trait Stored: Sized {
    const CHOICES: &'static [&'static str] = &[];
    fn load(value: &Value) -> Option<Self>;
    fn store(&self) -> Value;
}

impl Stored for bool {
    fn load(value: &Value) -> Option<Self> {
        value.as_bool()
    }
    fn store(&self) -> Value {
        (*self).into()
    }
}

impl Stored for f64 {
    fn load(value: &Value) -> Option<Self> {
        let number = value
            .as_float()
            .or_else(|| value.as_integer().map(|n| n as f64));
        number.filter(|n| n.is_finite())
    }
    /// Without a fraction if there is none, as people write it.
    fn store(&self) -> Value {
        if self.fract() == 0. {
            (*self as i64).into()
        } else {
            // Steps of 0.1 add up to numbers such as 0.30000000000000004.
            ((self * 1000.).round() / 1000.).into()
        }
    }
}

impl Stored for String {
    fn load(value: &Value) -> Option<Self> {
        value.as_str().map(str::to_owned)
    }
    fn store(&self) -> Value {
        self.as_str().into()
    }
}

impl<T: Stored> Stored for Vec<T> {
    fn load(value: &Value) -> Option<Self> {
        value.as_array()?.iter().map(T::load).collect()
    }
    fn store(&self) -> Value {
        self.iter().map(T::store).collect::<Array>().into()
    }
}

impl Stored for BTreeSet<String> {
    fn load(value: &Value) -> Option<Self> {
        Vec::load(value).map(|list| list.into_iter().collect())
    }
    fn store(&self) -> Value {
        self.iter().map(String::store).collect::<Array>().into()
    }
}

impl<T: Stored> Stored for BTreeMap<String, T> {
    fn load(value: &Value) -> Option<Self> {
        let table = value.as_inline_table()?;
        table
            .iter()
            .map(|(name, value)| Some((name.to_owned(), T::load(value)?)))
            .collect()
    }
    fn store(&self) -> Value {
        let pairs = self.iter().map(|(name, value)| (name, value.store()));
        pairs.collect::<InlineTable>().into()
    }
}

macro_rules! choices {
    ($($type:ident { $($case:ident = $name:literal),+ $(,)? })+) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $type { $($case),+ }

        impl Stored for $type {
            const CHOICES: &'static [&'static str] = &[$($name),+];
            fn load(value: &Value) -> Option<Self> {
                match value.as_str()? {
                    $($name => Some(Self::$case),)+
                    _ => None,
                }
            }
            fn store(&self) -> Value {
                match self { $(Self::$case => $name),+ }.into()
            }
        }
    )+};
}

choices! {
    ShowOn { BuiltIn = "built_in", Main = "main", All = "all", Specific = "specific" }
    IdleActivity { None = "none", NowPlaying = "now_playing", Calendar = "calendar", Duo = "duo" }
    HudStyle { White = "white", Accent = "accent", Stylized = "stylized" }
    Speed { Smooth = "smooth", Fast = "fast", Instant = "instant" }
    OutputDevice { Symbol = "symbol", Device = "device" }
    ProgressStyle { Mono = "mono", Color = "color", Gradient = "gradient" }
    ControlChoice { Like = "like", Shuffle = "shuffle", Repeat = "repeat", CopyLink = "copy_link" }
    WeatherStyle { Conditions = "conditions", Sun = "sun", Precipitation = "precipitation" }
    WeatherProvider { OpenMeteo = "open-meteo", Google = "google" }
    LockStyle { Glass = "glass", Clear = "clear", Frosted = "frosted" }
    Notifications { Off = "off", Mirror = "mirror", Server = "server" }
    AzanVoice {
        Medina = "medina", Azeez = "azeez", Andrewler = "andrewler", Takbir = "takbir",
        None = "none", File = "file",
    }
    AsrShadow { Standard = "standard", Hanafi = "hanafi" }
    PrayerMethod {
        Auto = "auto", MuslimWorldLeague = "muslim_world_league", NorthAmerica = "north_america",
        Egypt = "egypt", UmmAlQura = "umm_al_qura", Karachi = "karachi", Tehran = "tehran",
        Jafari = "jafari", Gulf = "gulf", Kuwait = "kuwait", Qatar = "qatar",
        Singapore = "singapore", France = "france", Turkey = "turkey", Russia = "russia",
        Moonsighting = "moonsighting", Dubai = "dubai", Malaysia = "malaysia",
        Tunisia = "tunisia", Algeria = "algeria", Indonesia = "indonesia", Morocco = "morocco",
        Portugal = "portugal", Jordan = "jordan",
    }
    CalendarShown { LiveActivity = "live_activity", Expanded = "expanded", Both = "both" }
    Widget {
        Battery = "battery", Connectivity = "connectivity", Focus = "focus",
        Calendar = "calendar", Weather = "weather",
    }
}

impl AzanVoice {
    /// Of a recording that comes with the program, in the folder with the sounds.
    pub fn file_name(self) -> String {
        let name = self.store();
        format!("azan-{}.ogg", name.as_str().unwrap_or_default())
    }
}

/// Another program whose events the island can show.
#[derive(Debug)]
#[allow(dead_code, reason = "for the settings app")]
pub struct App {
    pub id: &'static str,
    /// Empty if it is translated.
    pub name: &'static str,
    pub icon: &'static str,
    pub color: &'static str,
    pub events: &'static [&'static str],
}

pub const PROGRESS: &str = "download-progress";
pub const DONE: &str = "download-done";
pub const RECORDING: &str = "recording";
pub const STREAMING: &str = "streaming";
pub const RECORDED: &str = "recording-saved";
pub const REPLAY: &str = "replay-saved";

#[allow(dead_code, reason = "for the settings app")]
pub const APPS: &[App] = &[
    App {
        id: "steam",
        name: "Steam",
        icon: "game",
        color: "indigo",
        events: &[PROGRESS, DONE],
    },
    App {
        id: "browsers",
        name: "",
        icon: "globe",
        color: "coral",
        events: &[PROGRESS, DONE],
    },
    App {
        id: "qbittorrent",
        name: "qBittorrent",
        icon: "download",
        color: "teal",
        events: &[PROGRESS, DONE],
    },
    App {
        id: "obs",
        name: "OBS Studio",
        icon: "record",
        color: "ink",
        events: &[RECORDING, STREAMING, RECORDED, REPLAY],
    },
];

/// The browsers of the app `browsers`, as the id in `excluded_browsers` and the name.
#[allow(dead_code, reason = "for the settings app")]
pub const BROWSERS: &[(&str, &str)] = &[
    ("brave", "Brave"),
    ("chrome", "Google Chrome"),
    ("chromium", "Chromium"),
    ("edge", "Microsoft Edge"),
    ("vivaldi", "Vivaldi"),
    ("opera", "Opera"),
    ("helium", "Helium"),
    ("firefox", "Firefox"),
    ("librewolf", "LibreWolf"),
    ("zen", "Zen"),
    ("waterfox", "Waterfox"),
    ("floorp", "Floorp"),
];

/// What is allowed for a setting.
#[derive(Debug)]
pub struct Setting {
    pub name: &'static str,
    /// Smallest, largest and step of a number.
    pub range: Option<(f64, f64, f64)>,
    /// Of a setting that is one of several words.
    pub choices: &'static [&'static str],
}

impl Setting {
    pub fn named(name: &str) -> Option<&'static Setting> {
        SETTINGS.iter().find(|s| s.name == name)
    }

    fn load<T: Stored>(&self, value: &Value) -> std::result::Result<T, String> {
        let shown = || value.clone().decorated("", "").to_string();
        if let Some((min, max, _)) = self.range
            && let Some(number) = f64::load(value)
            && !(min..=max).contains(&number)
        {
            let (min, max) = (min.store().to_string(), max.store().to_string());
            let (name, value) = (self.name, shown());
            return Err(tr!(
                "config-out-of-range",
                name = name,
                value = value,
                min = min,
                max = max
            ));
        }
        T::load(value).ok_or_else(|| {
            if self.choices.is_empty() {
                tr!("config-wrong-value", name = self.name, value = shown())
            } else {
                let choices = self.choices.join(", ");
                let (name, value) = (self.name, shown());
                tr!(
                    "config-wrong-choice",
                    name = name,
                    value = value,
                    choices = choices
                )
            }
        })
    }
}

macro_rules! settings {
    ($(
        $(#[$doc:meta])*
        $name:ident: $type:ty = $default:expr
        $(, $min:literal to $max:literal step $step:literal)?;
    )+) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct Config { $($(#[$doc])* pub $name: $type),+ }

        impl Default for Config {
            fn default() -> Self {
                Self { $($name: $default),+ }
            }
        }

        pub const SETTINGS: &[Setting] = &[$(Setting {
            name: stringify!($name),
            range: [$(($min as f64, $max as f64, $step as f64))?].as_slice().first().copied(),
            choices: <$type as Stored>::CHOICES,
        }),+];

        impl Config {
            /// Returns the problem if the value is wrong. An unknown name is of a newer version.
            pub fn set(&mut self, name: &str, value: &Value) -> std::result::Result<(), String> {
                match name {
                    $(stringify!($name) => {
                        let setting = Setting::named(name).expect("it is in the list");
                        self.$name = setting.load(value)?;
                    })+
                    _ => {}
                }
                Ok(())
            }

            /// As it is written in the file.
            #[allow(dead_code, reason = "for the settings app")]
            pub fn value(&self, name: &str) -> Option<Value> {
                match name {
                    $(stringify!($name) => Some(self.$name.store()),)+
                    _ => None,
                }
            }
        }
    };
}

fn all_widgets() -> Vec<Widget> {
    use Widget::*;
    vec![Battery, Connectivity, Focus, Calendar, Weather]
}

settings! {
    // General
    hide_while_in_fullscreen: bool = true;
    /// The overview of niri.
    hide_while_in_mission_control: bool = true;
    hide_while_gaming: bool = false;
    force_simulated_notch: bool = false;
    show_on_display: ShowOn = ShowOn::Main;
    /// Connector of the display for `specific`, such as `DP-1`.
    display_name: String = String::new();
    most_recent_activity: bool = false;
    idle_activity: IdleActivity = IdleActivity::NowPlaying;
    force_enable_activity: bool = false;
    expand_notch_on_hover: bool = false;
    /// In seconds, as all that is called `duration`.
    hover_duration: f64 = 0., 0 to 0.6 step 0.1;
    natural_movement: bool = false;
    swipe_to_toggle: bool = true;
    swipe_to_cycle_activity: bool = true;
    swipe_to_dismiss: bool = true;
    swipe_to_skip: bool = true;
    notch_adjusted_width: f64 = 0., -2 to 2 step 1;
    notch_adjusted_height: f64 = 0., -2 to 2 step 1;
    /// Of a bar at the top edge, in logical pixels: the island is as high, where there is no notch.
    bar_height: f64 = 0., 0 to 60 step 1;
    show_remaining_time: bool = true;
    /// The settings window lets what is behind it through. The compositor makes it blurry.
    translucent_settings_window: bool = true;

    // Battery
    enable_battery: bool = true;
    battery_duration: f64 = 5., 2.5 to 6 step 0.5;
    notify_on_low_power_mode: bool = true;
    /// Draw less while the power saving of the system is on.
    save_in_low_power_mode: bool = true;
    notify_on_unplug: bool = true;
    warn_on_low_battery: bool = true;
    /// In percent.
    low_battery_threshold: f64 = 10., 10 to 30 step 10;
    play_sound_on_low_battery: bool = true;
    hide_battery_label: bool = false;
    hide_battery_percentage: bool = false;

    // Connectivity
    enable_connectivity: bool = true;
    connectivity_duration: f64 = 5., 2.5 to 6 step 0.5;
    warn_on_low_connect_battery: bool = false;
    low_connect_battery_threshold: f64 = 20., 10 to 30 step 10;
    play_sound_on_low_connect_battery: bool = false;

    // Focus
    enable_focus: bool = true;
    focus_duration: f64 = 5., 2.5 to 6 step 0.5;
    replace_waveform_during_focus: bool = false;
    hide_label: bool = false;
    allow_battery_when_focused: bool = true;
    allow_connectivity_when_focused: bool = true;
    allow_brightness_when_focused: bool = true;
    allow_volume_when_focused: bool = true;

    // Display
    enable_brightness: bool = true;
    brightness_duration: f64 = 1.5, 1 to 2 step 0.5;
    brightness_progress_style: HudStyle = HudStyle::White;
    show_brightness_percentage: bool = false;
    hide_brightness_label: bool = false;
    brightness_speed: Speed = Speed::Fast;

    // Sound
    enable_volume: bool = true;
    volume_duration: f64 = 1.5, 1 to 2 step 0.5;
    volume_progress_style: HudStyle = HudStyle::White;
    show_volume_percentage: bool = false;
    hide_volume_label: bool = false;
    volume_speed: Speed = Speed::Fast;
    volume_output_device: OutputDevice = OutputDevice::Device;

    // Now playing
    enable_now_playing: bool = true;
    idle_duration: f64 = 3., 0 to 10 step 1;
    progress_style: ProgressStyle = ProgressStyle::Mono;
    control_choice: ControlChoice = ControlChoice::Shuffle;
    use_live_waveform: bool = false;
    disable_waveform: bool = false;
    disable_album_art_flip: bool = false;
    hide_while_source_is_active: bool = false;
    hide_song_title_extras: bool = false;
    automatic_music_app: bool = true;
    /// Part of the name of a player after `org.mpris.MediaPlayer2.`, or `system`: the one that plays.
    music_app: String = "system".into();
    enable_quick_peek: bool = true;
    when_song_changes: bool = true;
    peek_duration: f64 = 2., 1 to 6 step 1;

    // Calendar
    enable_calendar: bool = false;
    /// In minutes.
    time_before_event: f64 = 15., 5 to 30 step 5;
    play_sound_on_calendar_event: bool = true;
    play_hourly_chime: bool = false;
    use_calendar_color: bool = false;
    disable_activity_during_events: bool = false;
    show_weather_on_empty_day: bool = false;
    use_event_indicators: bool = false;
    /// Latitude and longitude in degrees, such as `30.04, 31.24`. Without it there is no weather,
    /// as the place is sent to the provider.
    weather_place: String = String::new();
    weather_provider: WeatherProvider = WeatherProvider::OpenMeteo;
    /// A file that has the key for Google's Weather API and nothing else.
    google_weather_key_file: String = String::new();
    always_show_month_view: bool = false;
    notify_when_time_to_leave: bool = false;
    /// In minutes.
    time_to_leave_buffer: f64 = 10., 5 to 15 step 5;
    time_to_leave_duration: f64 = 8., 2 to 10 step 1;
    play_sound_on_time_to_leave: bool = true;
    excluded_calendars: BTreeSet<String> = BTreeSet::new();
    calendar_display_modes: BTreeMap<String, CalendarShown> = BTreeMap::new();
    enable_calendar_quick_peek: bool = true;
    before_event_starts: bool = false;
    when_event_is_starting: bool = true;
    calendar_peek_duration: f64 = 4., 1 to 6 step 1;
    use_colored_calendar_indicator: bool = true;

    // Prayer times
    enable_prayer_times: bool = true;
    /// Latitude and longitude, as `weather_place`, and never sent. Without it, that of noctalia's
    /// plugin for prayer times, or `weather_place`.
    prayer_place: String = String::new();
    /// `auto` is that of noctalia's plugin, or the Muslim World League.
    prayer_method: PrayerMethod = PrayerMethod::Auto;
    prayer_asr: AsrShadow = AsrShadow::Standard;
    /// In minutes.
    time_before_prayer: f64 = 15., 5 to 60 step 5;
    play_sound_on_prayer: bool = true;
    /// The call to prayer, in place of that sound.
    enable_azan: bool = false;
    /// `takbir` is only the beginning, `none` is silent and only pauses what plays, and `file` is
    /// `azan_file`.
    azan_voice: AzanVoice = AzanVoice::Medina;
    azan_file: String = String::new();
    /// The call to Fajr has a sentence more, which none of ours has. Its beginning is the same.
    fajr_azan_voice: AzanVoice = AzanVoice::Takbir;
    fajr_azan_file: String = String::new();
    /// In percent, of the volume of the computer.
    azan_volume: f64 = 70., 5 to 100 step 5;
    pause_media_on_azan: bool = true;
    resume_media_after_azan: bool = true;
    azan_at_fajr: bool = true;
    azan_at_dhuhr: bool = true;
    azan_at_asr: bool = true;
    azan_at_maghrib: bool = true;
    azan_at_isha: bool = true;
    allow_azan_when_focused: bool = false;

    // Notifications of apps
    /// `mirror` shows what another program gets, and `server` takes its place.
    notifications: Notifications = Notifications::Mirror;
    notification_duration: f64 = 5., 2 to 10 step 1;
    allow_notifications_when_focused: bool = false;
    /// While the window of a game has the focus.
    allow_notifications_when_gaming: bool = true;

    // Privacy
    show_microphone_use: bool = true;
    show_camera_use: bool = true;
    show_screen_recording: bool = true;

    // Copy
    enable_copy: bool = true;
    copy_duration: f64 = 1.5, 1 to 3 step 0.5;

    // AirDrop, if Omdrop is installed
    enable_airdrop: bool = true;
    /// What is dragged onto the island is first only hinted at, and it opens a little later.
    airdrop_hint: bool = true;
    /// The island also grows for what is dragged beside it.
    airdrop_nearby: bool = false;
    /// Everyone near can send something all the time, and not only when the user wants it.
    airdrop_always: bool = false;
    /// To paste what has come somewhere else.
    copy_airdrop: bool = true;

    // Compositor
    enable_workspace: bool = true;
    enable_keyboard_layout: bool = true;
    enable_screenshot: bool = true;
    /// So long the picture can be opened with the pointer.
    screenshot_duration: f64 = 5., 2 to 10 step 1;
    /// A program that gets the file. Without one the first of some known ones.
    screenshot_editor: String = String::new();
    compositor_duration: f64 = 1.5, 1 to 3 step 0.5;

    // Third-party apps
    /// Those of [`APPS`] that are left out.
    apps_off: BTreeSet<String> = BTreeSet::new();
    /// Events that are left out, such as `steam/download-done`.
    app_events_off: BTreeSet<String> = BTreeSet::new();
    /// What these do is shown only while they have the focus. The others are also shown when
    /// nothing else is.
    apps_only_in_front: BTreeSet<String> = BTreeSet::from(["steam".to_owned()]);
    /// The ids of [`BROWSERS`] that are left out.
    excluded_browsers: BTreeSet<String> = BTreeSet::new();
    /// A file with an API key of qBittorrent (5.2 or later), if it does not let this computer in.
    qbittorrent_key_file: String = String::new();

    // Lock screen
    enable_lock_screen: bool = true;
    /// In minutes.
    keep_awake: f64 = 0., 0 to 30 step 5;
    play_sound_on_lock: bool = false;
    play_sound_on_unlock: bool = true;
    lock_screen_widget_order: Vec<Widget> = all_widgets();
    allow_battery_widget_when_locked: bool = true;
    allow_connectivity_widget_when_locked: bool = true;
    allow_focus_widget_when_locked: bool = true;
    allow_calendar_widget_when_locked: bool = false;
    allow_weather_widget_when_locked: bool = false;
    weather_style: WeatherStyle = WeatherStyle::Conditions;
    allow_now_playing_widget_when_locked: bool = true;
    now_playing_style: LockStyle = LockStyle::Glass;
    /// In minutes.
    hide_idle_duration: f64 = 10., 0 to 15 step 5;
    show_volume_control: bool = false;
    now_playing_widget_offset: f64 = 0., -50 to 50 step 10;
    allow_battery_when_locked: bool = true;
    allow_connectivity_when_locked: bool = true;
    allow_focus_when_locked: bool = true;
    allow_brightness_when_locked: bool = true;
    allow_volume_when_locked: bool = true;
}

impl Config {
    /// The user wants to see this event of this one of [`APPS`].
    pub fn app_event(&self, app: &str, event: &str) -> bool {
        !self.apps_off.contains(app) && !self.app_events_off.contains(&format!("{app}/{event}"))
    }
}

/// The path that the user means, which may begin with `~/`.
pub fn at_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::home_dir().unwrap_or_default().join(rest),
        None => path.into(),
    }
}

/// A configuration, and what is wrong in its file in the language of the user.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loaded {
    pub config: Config,
    pub problems: Vec<String>,
    /// The file is no TOML at all, so nothing of it could be used.
    pub broken: bool,
}

impl Loaded {
    fn of(document: &DocumentMut) -> Self {
        let mut loaded = Self::default();
        for (name, item) in document.iter() {
            // `[calendar_display_modes]` is the same as `calendar_display_modes = {}`.
            let Ok(value) = item.clone().into_value() else {
                continue;
            };
            if let Err(problem) = loaded.config.set(name, &value) {
                loaded.problems.push(problem);
            }
        }
        loaded
    }

    fn parse(text: &str) -> Self {
        match text.parse() {
            Ok(document) => Self::of(&document),
            Err(error) => Self::unusable(tr!("config-broken", error = error_line(&error))),
        }
    }

    fn unusable(problem: String) -> Self {
        Self {
            problems: vec![problem],
            broken: true,
            ..Self::default()
        }
    }
}

/// Its full text has several lines with a drawing of the place.
fn error_line(error: &toml_edit::TomlError) -> String {
    let text = error.to_string();
    let place = text.lines().next().unwrap_or_default();
    format!("{place}: {}", error.message())
}

/// `$XDG_CONFIG_HOME/linux-island/config.toml`
pub fn path() -> Result<PathBuf> {
    let absolute = |name| {
        let folder = PathBuf::from(std::env::var_os(name)?);
        folder.is_absolute().then_some(folder)
    };
    let folder = absolute("XDG_CONFIG_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".config")))
        .with_context(|| tr!("config-no-home"))?;
    Ok(folder.join("linux-island/config.toml"))
}

/// Exists since the introduction was seen. Not a setting: `config.toml` can be read-only.
pub fn introduction_seen() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    let folder = state
        .filter(|f| f.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(folder.join("linux-island/introduction-seen"))
}

/// Nothing if there is no file yet, which is no mistake.
fn read(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        text => text,
    }
}

fn load_text(text: io::Result<String>) -> Loaded {
    match text {
        Ok(text) => Loaded::parse(&text),
        Err(error) => Loaded::unusable(tr!("config-unreadable", error = error.to_string())),
    }
}

/// Reads the file once.
pub fn load(path: &Path) -> Loaded {
    load_text(read(path))
}

/// Why the file cannot be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locked {
    /// It comes from the configuration of NixOS or Home Manager.
    Nix,
    Permission,
}

pub fn locked(path: &Path) -> Option<Locked> {
    // The folder decides, as the file is replaced. It may not be there yet.
    let real = resolve(path);
    if real.starts_with("/nix/store") {
        return Some(Locked::Nix);
    }
    let folder = real.ancestors().skip(1).find(|f| f.exists())?;
    let access = rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK;
    match rustix::fs::access(folder, access) {
        Ok(()) => None,
        Err(_) => Some(Locked::Permission),
    }
}

/// The file behind all links, also if it or its folder is not there.
fn resolve(path: &Path) -> PathBuf {
    let mut path = path.to_owned();
    // As many as the kernel follows.
    for _ in 0..40 {
        let Ok(target) = fs::read_link(&path) else {
            break;
        };
        path.pop();
        path.push(target);
    }
    match (path.parent().map(fs::canonicalize), path.file_name()) {
        (Some(Ok(folder)), Some(name)) => folder.join(name),
        _ => path,
    }
}

/// Changes one setting. The rest of the file stays as it is, with its comments.
pub fn save(path: &Path, name: &str, value: Value) -> Result<()> {
    match locked(path) {
        Some(Locked::Nix) => bail!(tr!("config-locked-nix")),
        Some(Locked::Permission) => bail!(tr!(
            "config-locked-permission",
            path = path.display().to_string()
        )),
        None => {}
    }
    // Read again: an editor can have changed it since.
    let text = read(path).with_context(|| path.display().to_string())?;
    let mut document: DocumentMut = match text.parse() {
        Ok(document) => document,
        Err(error) => bail!(tr!("config-broken", error = error_line(&error))),
    };
    put(document.as_table_mut(), name, value);
    write(&resolve(path), &document.to_string())
        .with_context(|| tr!("config-not-saved", path = path.display().to_string()))
}

fn put(table: &mut Table, name: &str, mut value: Value) {
    if let Some(old) = table.get(name).and_then(Item::as_value) {
        // With the comment behind it.
        *value.decor_mut() = old.decor().clone();
    }
    // Into the old place. A name with a table of its own becomes a line.
    match table.get_mut(name) {
        Some(item) if item.is_value() => *item = value.into(),
        _ => {
            table.remove(name);
            table.insert(name, value.into());
        }
    }
}

/// All or nothing: a reader never sees half a file, also if the computer stops now.
fn write(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    let folder = path.parent().context("no folder")?;
    fs::create_dir_all(folder)?;
    let new = folder.join(format!(".config.toml.{}", std::process::id()));
    let result = (|| -> Result<()> {
        let mut file = fs::File::create(&new)?;
        if let Ok(old) = fs::metadata(path) {
            file.set_permissions(old.permissions())?;
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&new, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

/// Reads the file, and then calls `changed` on a thread of its own each time something in it is
/// different, until that returns false. While the file is no TOML, as in the middle of an edit,
/// the last good configuration stays. The thread sleeps in between.
pub fn start(path: PathBuf, changed: impl Fn(Loaded) -> bool + Send + 'static) -> Result<Loaded> {
    let mut watch = Watch::new(path)?;
    // Only now, so that no change is missed.
    let text = read(&watch.path);
    let mut known = text.as_ref().ok().cloned();
    let first = load_text(text);
    let mut last = first.clone();
    std::thread::Builder::new()
        .name("config".into())
        .spawn(move || {
            while watch.wait().is_ok() {
                // An editor can empty the file before it writes the new text.
                std::thread::sleep(std::time::Duration::from_millis(30));
                let text = read(&watch.path);
                let new = text.as_ref().ok().cloned();
                if new == known {
                    continue;
                }
                known = new;
                let mut loaded = load_text(text);
                if loaded.broken {
                    loaded.config = last.config.clone();
                }
                if loaded == last {
                    continue;
                }
                last = loaded.clone();
                if !changed(loaded) {
                    break;
                }
            }
        })?;
    Ok(first)
}

/// Waits for changes of a file, also if it or its folder is not there yet, and behind links: on
/// NixOS the file is a link that changes its target.
struct Watch {
    path: PathBuf,
    inotify: OwnedFd,
    /// The names that matter in each folder.
    folders: BTreeMap<i32, BTreeSet<OsString>>,
}

impl Watch {
    fn new(path: PathBuf) -> Result<Self> {
        let inotify = inotify::init(inotify::CreateFlags::CLOEXEC)?;
        let mut watch = Self {
            path,
            inotify,
            folders: BTreeMap::new(),
        };
        watch.look();
        Ok(watch)
    }

    /// Folders are watched, not the file: it is replaced by most programs that write it.
    fn look(&mut self) {
        let old = std::mem::take(&mut self.folders);
        let mut path = self.path.clone();
        for _ in 0..40 {
            self.add(&path);
            // A folder that is a link itself can get another target.
            if let Some(folder) = path.parent().filter(|f| f.is_symlink()) {
                self.add(folder);
            }
            let Ok(target) = fs::read_link(&path) else {
                break;
            };
            path.pop();
            path.push(target);
        }
        for id in old.keys().filter(|id| !self.folders.contains_key(id)) {
            // It is gone already if the folder is.
            let _ = inotify::remove_watch(&self.inotify, *id);
        }
    }

    /// Watches for a name in its folder, or for the first part of the way that is missing.
    fn add(&mut self, path: &Path) {
        use inotify::WatchFlags as On;
        let on = On::CLOSE_WRITE
            | On::CREATE
            | On::DELETE
            | On::MOVE
            | On::DELETE_SELF
            | On::MOVE_SELF
            | On::ONLYDIR;
        for path in path.ancestors() {
            let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
                return;
            };
            // Nothing changes there, and everything that is installed is beside it.
            if folder == Path::new("/nix/store") {
                return;
            }
            match inotify::add_watch(&self.inotify, folder, on) {
                Ok(id) => {
                    self.folders.entry(id).or_default().insert(name.to_owned());
                    return;
                }
                Err(Errno::NOENT | Errno::NOTDIR) => {}
                Err(_) => return,
            }
        }
    }

    /// Until something happened to one of the names.
    fn wait(&mut self) -> Result<()> {
        use inotify::ReadFlags as Was;
        loop {
            let mut buffer = [MaybeUninit::uninit(); 4096];
            let mut events = inotify::Reader::new(&self.inotify, &mut buffer);
            let mut ours = false;
            loop {
                let event = match events.next() {
                    Err(Errno::INTR) => continue,
                    event => event?,
                };
                let name = event.file_name().map(|n| n.to_bytes());
                let lost = Was::DELETE_SELF | Was::MOVE_SELF | Was::IGNORED | Was::QUEUE_OVERFLOW;
                ours |= event.events().intersects(lost) && self.folders.contains_key(&event.wd());
                ours |= event.events().contains(Was::QUEUE_OVERFLOW);
                ours |= self
                    .folders
                    .get(&event.wd())
                    .is_some_and(|names| names.iter().any(|n| Some(n.as_encoded_bytes()) == name));
                if events.is_buffer_empty() {
                    break;
                }
            }
            if ours {
                self.look();
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::symlink,
        sync::mpsc::{Receiver, channel},
        time::Duration,
    };

    /// A new folder, which is removed at the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            let folder = std::env::temp_dir().join(format!("linux-island-{name}-{id}"));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
        fn file(&self) -> PathBuf {
            self.0.join("linux-island/config.toml")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn defaults_are_allowed_and_survive_a_round_trip() {
        let config = Config::default();
        let mut document = DocumentMut::new();
        for setting in SETTINGS {
            let value = config.value(setting.name).unwrap();
            put(document.as_table_mut(), setting.name, value);
        }
        let loaded = Loaded::parse(&document.to_string());
        assert_eq!(loaded.problems, Vec::<String>::new());
        assert_eq!(loaded.config, config);
    }

    #[test]
    fn wrong_values_fall_back_and_are_named() {
        let loaded = Loaded::parse(
            "battery_duration = 60\nbrightness_speed = \"warp\"\nenable_focus = 1\n\
             peek_duration = 3\nhover_duration = nan\nof_the_future = 5\n[other]\nx = 1\n",
        );
        let expected = Config {
            peek_duration: 3.,
            ..Config::default()
        };
        assert_eq!(loaded.config, expected);
        assert_eq!(loaded.problems.len(), 4, "{:?}", loaded.problems);
        for (problem, name) in loaded.problems.iter().zip([
            "battery_duration",
            "brightness_speed",
            "enable_focus",
            "hover_duration",
        ]) {
            assert!(problem.contains(name), "{problem}");
        }
    }

    #[test]
    fn limits_are_included() {
        for (text, good) in [("2.5", true), ("6", true), ("2.4", false), ("6.1", false)] {
            let loaded = Loaded::parse(&format!("battery_duration = {text}"));
            assert_eq!(loaded.problems.is_empty(), good, "{text}");
        }
    }

    #[test]
    fn both_forms_of_a_table() {
        let a = Loaded::parse("calendar_display_modes = { Work = \"both\" }");
        let b = Loaded::parse("[calendar_display_modes]\nWork = \"both\"");
        assert_eq!(a.config.calendar_display_modes["Work"], CalendarShown::Both);
        assert_eq!(a, b);
    }

    #[test]
    fn saving_keeps_comments_and_unknown_names() {
        let folder = Folder::new("save");
        let text =
            "# mine\nfuture = [1, 2]\n\n# long\npeek_duration = 3 # seconds\n\n[later]\na = 1\n";
        fs::create_dir(folder.0.join("linux-island")).unwrap();
        fs::write(folder.file(), text).unwrap();
        save(&folder.file(), "peek_duration", 4.0.store()).unwrap();
        let now = fs::read_to_string(folder.file()).unwrap();
        assert_eq!(now, text.replace("= 3", "= 4"));

        save(&folder.file(), "hover_duration", (0.1 + 0.2).store()).unwrap();
        let now = fs::read_to_string(folder.file()).unwrap();
        assert!(now.contains("hover_duration = 0.3\n"), "{now}");
        let loaded = load(&folder.file());
        assert_eq!(loaded.config.hover_duration, 0.3);
        assert!(loaded.problems.is_empty());
        let names: Vec<_> = fs::read_dir(folder.0.join("linux-island"))
            .unwrap()
            .collect();
        assert_eq!(names.len(), 1, "nothing is left beside it");
    }

    #[test]
    fn a_broken_file_is_not_overwritten() {
        let folder = Folder::new("broken");
        fs::create_dir(folder.0.join("linux-island")).unwrap();
        fs::write(folder.file(), "a = = 1").unwrap();
        assert!(load(&folder.file()).broken);
        assert!(save(&folder.file(), "enable_focus", false.store()).is_err());
        assert_eq!(fs::read_to_string(folder.file()).unwrap(), "a = = 1");
    }

    #[test]
    fn a_link_stays_a_link() {
        let folder = Folder::new("link");
        fs::create_dir(folder.0.join("linux-island")).unwrap();
        fs::create_dir(folder.0.join("dotfiles")).unwrap();
        symlink("../dotfiles/island.toml", folder.file()).unwrap();
        save(&folder.file(), "enable_focus", false.store()).unwrap();
        assert!(folder.file().is_symlink());
        assert!(
            !load(&folder.0.join("dotfiles/island.toml"))
                .config
                .enable_focus
        );
    }

    #[test]
    fn files_of_nix_are_locked() {
        let folder = Folder::new("nix");
        fs::create_dir(folder.0.join("linux-island")).unwrap();
        // It does not have to exist: the way there says enough.
        symlink("/nix/store/x-config.toml", folder.file()).unwrap();
        assert_eq!(locked(&folder.file()), Some(Locked::Nix));
        let error = save(&folder.file(), "enable_focus", false.store()).unwrap_err();
        assert_eq!(error.to_string(), tr!("config-locked-nix"));
        assert_eq!(locked(&folder.0.join("new/config.toml")), None);
    }

    fn watched(file: PathBuf) -> (Loaded, Receiver<Loaded>) {
        let (sender, receiver) = channel();
        let first = start(file, move |loaded| sender.send(loaded).is_ok()).unwrap();
        (first, receiver)
    }

    fn next(changes: &Receiver<Loaded>) -> Loaded {
        changes
            .recv_timeout(Duration::from_secs(5))
            .expect("a change")
    }

    #[test]
    fn follows_the_file_from_before_it_exists() {
        let folder = Folder::new("watch");
        let (first, changes) = watched(folder.file());
        assert_eq!(first, Loaded::default());

        save(&folder.file(), "enable_focus", false.store()).unwrap();
        assert!(!next(&changes).config.enable_focus);

        // Written in place, as some editors do, and broken for a moment.
        fs::write(folder.file(), "enable_focus = ").unwrap();
        let broken = next(&changes);
        assert!(broken.broken && !broken.config.enable_focus);

        fs::remove_file(folder.file()).unwrap();
        assert_eq!(next(&changes), Loaded::default());
        // Another file beside it is nobody's business.
        fs::write(folder.0.join("linux-island/other"), "x").unwrap();
        let silence = changes.recv_timeout(Duration::from_millis(200));
        assert!(silence.is_err(), "{silence:?}");
    }

    #[test]
    fn follows_a_link_to_another_target() {
        let folder = Folder::new("relink");
        for (name, seconds) in [("old", 3), ("new", 4)] {
            fs::create_dir(folder.0.join(name)).unwrap();
            let text = format!("peek_duration = {seconds}");
            fs::write(folder.0.join(name).join("config.toml"), text).unwrap();
        }
        // The whole folder is the link, as Home Manager can do it.
        let link = folder.0.join("linux-island");
        symlink("old", &link).unwrap();
        let (first, changes) = watched(folder.file());
        assert_eq!(first.config.peek_duration, 3.);
        symlink("new", folder.0.join("next")).unwrap();
        fs::rename(folder.0.join("next"), &link).unwrap();
        assert_eq!(next(&changes).config.peek_duration, 4.);
        // And the new target is watched from now on.
        fs::write(folder.0.join("new/config.toml"), "peek_duration = 5").unwrap();
        assert_eq!(next(&changes).config.peek_duration, 5.);
    }
}
