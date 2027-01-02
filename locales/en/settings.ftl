# The settings app, and what is wrong in config.toml.

settings-title = Linux Island Settings

# config.toml
config-no-home = The folder for settings is not known: neither XDG_CONFIG_HOME nor HOME is set
config-unreadable = config.toml cannot be read: { $error }
config-broken = config.toml has a mistake: { $error }
config-wrong-value = { $name } cannot be { $value }. The default is used.
config-wrong-choice = { $name } cannot be { $value }, only: { $choices }. The default is used.
config-out-of-range = { $name } = { $value } is not between { $min } and { $max }. The default is used.
config-locked-nix = These settings come from your NixOS configuration. Change them there.
config-locked-permission = { $path } cannot be changed: permission denied
config-not-saved = { $path } could not be saved

# Command line
settings-help =
    Settings of linux-island.

    Usage: linux-island-settings [OPTIONS]

      --page NAME          Open this page: { $pages }
      --place prayer|weather  Open the map for this place
      --introduction       Show the introduction
      --language CODE      Use this language
      --theme light|dark   Do not follow the system
      --screenshot FILE    Save a picture of the page as PNG and quit
      --size WIDTHxHEIGHT  Size of the window
      --version
settings-bad-option = { $word } is not an option, or its value is missing or wrong

# Groups of pages
group-notifications = Notifications
group-activities = Live Activities
group-app = Linux Island
group-apps = Apps

page-general = General
page-battery = Battery
page-connectivity = Connectivity
page-focus = Focus
page-display = Display
page-sound = Sound
page-now-playing = Now Playing
page-calendar = Calendar
page-lock-screen = Lock Screen
page-about = About
page-apps = App Notifications
page-compositor = Compositor
page-copies = Copying
page-airdrop = AirDrop
page-privacy = Privacy
page-prayer = Prayer Times
page-third-party = Third-Party Apps

# Titles of cards
section-idle-activity = When Nothing Happens
section-behaviour = Behaviour
section-gestures = Gestures
section-tuning = Size of the Notch
section-allowed-notifications = Allowed Notifications
section-source = Source
section-quick-peek = Quick Peek
section-time-to-leave = Time to Leave
section-weather = Weather
section-widgets = Widgets
section-screenshots = Screenshots
section-prayer-times = Times
section-azan = Azan
section-airdrop-needs = On This Computer
section-airdrop-setup = What You Need

# One for each setting, by its name in config.toml
set-launch-at-login = Start when you log in
set-hide-while-in-fullscreen = Hide in fullscreen
set-hide-while-in-mission-control = Hide in the overview
set-hide-while-gaming = Hide while gaming
set-force-simulated-notch = Always draw a notch
set-show-on-display = Show on
set-most-recent-activity = Most recent activity
set-idle-activity = Idle activity
set-force-enable-activity = Keep it visible
set-translucent-settings-window = See-through settings window
set-expand-notch-on-hover = Expand on hover
set-hover-duration = Hover duration
set-natural-movement = Natural movement
set-swipe-to-toggle = Swipe to open and close
set-swipe-to-cycle-activity = Swipe to change activity
set-swipe-to-dismiss = Swipe to dismiss
set-swipe-to-skip = Swipe to skip tracks
set-notch-adjusted-width = Width
set-notch-adjusted-height = Height
set-enable-battery = Battery
set-battery-duration = Duration
set-notify-on-low-power-mode = Notify about power saving
set-save-in-low-power-mode = Use less power while power saving is on
set-warn-on-low-battery = Warn when the battery is low
set-low-battery-threshold = Warn below
set-play-sound-on-low-battery = Play a sound when it is low
set-hide-battery-label = Hide the label
set-hide-battery-percentage = Hide the percentage
set-enable-connectivity = Connectivity
set-connectivity-duration = Duration
set-warn-on-low-connect-battery = Warn when a device is low
set-low-connect-battery-threshold = Warn below
set-play-sound-on-low-connect-battery = Play a sound when it is low
set-enable-focus = Focus
set-focus-duration = Duration
set-replace-waveform-during-focus = Show a moon in place of the waveform
set-hide-label = Hide the label
set-allow-battery-when-focused = Battery
set-allow-connectivity-when-focused = Connectivity
set-allow-brightness-when-focused = Display
set-allow-volume-when-focused = Sound
set-enable-brightness = Display
set-brightness-duration = Duration
set-show-brightness-percentage = Show the percentage
set-hide-brightness-label = Hide the label
set-enable-volume = Sound
set-volume-duration = Duration
set-show-volume-percentage = Show the percentage
set-hide-volume-label = Hide the label
set-enable-now-playing = Now Playing
set-idle-duration = Stay after a pause
set-use-live-waveform = Live waveform
set-disable-waveform = No waveform beside the notch
set-disable-album-art-flip = Do not flip the artwork
set-hide-while-source-is-active = Hide while its app is in front
set-hide-song-title-extras = Shorten long titles
set-automatic-music-app = Automatic
set-music-app = Player
set-enable-quick-peek = Quick peek
set-when-song-changes = When the track changes
set-peek-duration = Peek duration
set-enable-calendar = Calendar
set-time-before-event = Time before an event
set-play-sound-on-calendar-event = Play a sound when an event starts
set-play-hourly-chime = Chime every hour
set-use-calendar-color = Use the colour of the calendar
set-disable-activity-during-events = Hide once an event has started
set-show-weather-on-empty-day = Weather on a day without events
set-weather-place = Place
set-weather-provider = Weather from
set-google-weather-key-file = File with the Google key
set-bar-height = Height of your bar
set-use-event-indicators = Dots on days with events
set-always-show-month-view = Always show the month
set-notify-when-time-to-leave = Remind me to leave
set-time-to-leave-buffer = Before the event
set-time-to-leave-duration = Duration
set-play-sound-on-time-to-leave = Play a sound
set-enable-calendar-quick-peek = Quick peek
set-before-event-starts = Before an event starts
set-when-event-is-starting = When an event starts
set-calendar-peek-duration = Peek duration
set-use-colored-calendar-indicator = Coloured mark of the calendar
set-enable-lock-screen = Lock Screen
set-keep-awake = Keep the display on
set-play-sound-on-lock = Play a sound when locking
set-play-sound-on-unlock = Play a sound when unlocking
set-allow-battery-widget-when-locked = Battery
set-allow-connectivity-widget-when-locked = Connectivity
set-allow-focus-widget-when-locked = Focus
set-allow-calendar-widget-when-locked = Calendar
set-allow-weather-widget-when-locked = Weather
set-allow-now-playing-widget-when-locked = Now Playing
set-hide-idle-duration = Hide after a pause
set-show-volume-control = Volume slider
set-now-playing-widget-offset = Position
set-allow-battery-when-locked = Battery
set-allow-connectivity-when-locked = Connectivity
set-allow-focus-when-locked = Focus
set-allow-brightness-when-locked = Display
set-allow-volume-when-locked = Sound
set-notify-on-unplug = When unplugged
set-notifications = App notifications
set-notification-duration = Duration
set-allow-notifications-when-focused = Also with Focus on
set-allow-notifications-when-gaming = Also while gaming
set-enable-workspace = Another workspace
set-enable-keyboard-layout = Another keyboard language
set-compositor-duration = Duration
set-enable-screenshot = Screenshots
set-screenshot-duration = Duration
set-screenshot-editor = Edit with
set-enable-copy = Copied text and files
set-copy-duration = Duration
set-enable-airdrop = AirDrop
set-airdrop-hint = Hint first, then open
set-airdrop-nearby = Notice files nearby
set-airdrop-always = Always ready to receive
set-copy-airdrop = Copy received files
set-show-microphone-use = Microphone in use
set-show-camera-use = Camera in use
set-show-screen-recording = Screen is recorded or shared
set-enable-prayer-times = Prayer times
set-time-before-prayer = Count down before
set-play-sound-on-prayer = Play a sound
set-enable-azan = Azan
set-azan-voice = Azan of the prayers
set-azan-file = File
set-fajr-azan-voice = Azan of Fajr
set-fajr-azan-file = File for Fajr
set-azan-volume = Volume
set-pause-media-on-azan = Pause what plays
set-resume-media-after-azan = Go on afterwards
set-allow-azan-when-focused = Also while Do Not Disturb is on
set-azan-at-fajr = Play at Fajr
set-azan-at-dhuhr = Play at Dhuhr
set-azan-at-asr = Play at Asr
set-azan-at-maghrib = Play at Maghrib
set-azan-at-isha = Play at Isha
set-prayer-place = Place
set-prayer-method = Method
set-prayer-asr = Asr

# What the round "i" says
info-launch-at-login = A service of your system starts the island already.
info-hide-while-in-mission-control = For compositors with an overview, such as niri.
info-hide-while-gaming = While the window of a game is in front. Around a real notch, volume, brightness and warnings still show.
info-show-on-display = Main is the display that has the focus.
info-translucent-settings-window = What is behind this window shines through, blurred if your compositor does that.
info-expand-notch-on-hover = The island opens without a click, so a click on it while it is small does nothing.
info-natural-movement = The island follows your fingers, as the page does when you scroll.
info-swipe-to-cycle-activity = Swipe down on the open island for the next activity.
info-swipe-to-dismiss = Swipe to the side to put an activity away, and back to see it again.
info-save-in-low-power-mode = The waveform, the progress and long titles move less smoothly, and a live waveform does not listen. Nothing comes later.
info-use-live-waveform = Listens to what the computer plays. Nothing is recorded.
info-time-to-leave = The way there is not known, so the same time is used for each event with a place.
info-weather = Latitude and longitude. They are sent to the service that you choose. Without them there is no weather.
info-weather-provider = Weather data by Open-Meteo.com (CC BY 4.0). Google Maps: Includes weather data from Google.
info-google-weather-key-file = A file with the key for the Weather API of Google Maps Platform and nothing else. Only you should be able to read it.
info-bar-height = Where there is no notch, the island is as high as the bar at the top of the display.
info-widgets = Shown on the lock screen all the time.
info-notifications = “Beside another program” leaves your notification program as it is, with its history. Turn off its own popups, or you see each message twice.
info-allow-notifications-when-gaming = While the window of a game is in front. Finished downloads count too. What is urgent still comes, unless the island is hidden.
info-screenshots = Point at the island after a screenshot to edit, copy or delete it.
info-screenshot-editor = A program that gets the picture. If this is empty, the editor of the island, or else satty, swappy or another one that is installed.
info-airdrop = Drag files, pictures, links or text onto the island to send them. Needs Omdrop and a Wi-Fi card that it supports.
info-airdrop-hint = When you drag something onto the island, it first grows a little and shows the AirDrop symbol. It opens if you stay there for a moment.
info-airdrop-nearby = The island also shows the AirDrop symbol when you drag something close to it. You cannot drop anything on what is right beside or below the island then. Clicks still get there.
info-airdrop-always = Everyone near can send you files at any time, and you are not asked. After sleep it takes up to two minutes until they see this computer again. It needs a little more power.
info-copy-airdrop = What you receive is also on the clipboard, to paste it somewhere.
info-prayer-place = Latitude and longitude. They stay on this computer. Without them, those of noctalia or of the weather are used.
info-prayer-method = “Automatic” is that of the noctalia plugin for prayer times, or the Muslim World League.
info-prayer-asr = Standard is that of the Shafi, Maliki and Hanbali schools.
info-azan = Calls to prayer when its time comes. Swipe the prayer away or press play to stop it.
info-fajr-azan-voice = The azan of Fajr has the sentence “prayer is better than sleep”, which the recordings here do not have. The takbir is the same for every prayer. For a whole azan of Fajr, choose a file of your own.
info-azan-volume = Of the volume of your computer. It can be changed while the azan plays.
info-pause-media-on-azan = Music and videos in all players and browsers. With “Silent” they are paused for three minutes.

# Options with a picture
choice-none = None
choice-now-playing = Playing
choice-calendar = Calendar
choice-duo = Both
choice-white = White
choice-accent = Accent
choice-glow = Glow
choice-level = Level
choice-smooth = Smooth
choice-fast = Fast
choice-instant = Instant
choice-symbol = Symbol
choice-device = Device
choice-mono = Plain
choice-color = Coloured
choice-gradient = Gradient
choice-open-meteo = Open-Meteo
choice-google = Google
choice-like = Like
choice-shuffle = Shuffle
choice-repeat = Repeat
choice-copy-link = Copy link
choice-conditions = Conditions
choice-sun = Sun
choice-precipitation = Rain
choice-glass = Glass
choice-clear = Clear
choice-frosted = Frosted
choice-notifications-off = Off
choice-notifications-mirror = Beside another program
choice-notifications-server = Only the island
choice-asr-standard = Standard
choice-asr-hanafi = Hanafi

# The map to choose a place
place-open = Choose on a map
place-title = Choose a Place
place-search = Search for a city
place-results = Cities that were found
place-not-found = No city with this name. Click on the map instead.
place-map = Map. Arrow keys move it, plus and minus change its size, Space chooses the middle.
place-none = No place yet
place-hint = Click on the map or search for a city
place-nowhere = Far from any city
place-nearer = Closer
place-further = Further away
place-of-weather = Same as weather
place-of-prayer = Same as prayer times
place-cancel = Cancel
place-choose = Choose

# Recordings of the call to prayer
azan-medina = Medina
azan-azeez = Aaqib Azeez
azan-andrewler = With the supplication
azan-takbir = Only the takbir
azan-none = Silent
azan-file = Your own file

# Ways to calculate prayer times
method-auto = Automatic
method-muslim-world-league = Muslim World League
method-north-america = North America (ISNA)
method-egypt = Egypt
method-umm-al-qura = Umm al-Qura
method-karachi = Karachi
method-tehran = Tehran
method-jafari = Jafari
method-gulf = Gulf
method-kuwait = Kuwait
method-qatar = Qatar
method-singapore = Singapore
method-france = France
method-turkey = Turkey
method-russia = Russia
method-moonsighting = Moonsighting Committee
method-dubai = Dubai
method-malaysia = Malaysia
method-tunisia = Tunisia
method-algeria = Algeria
method-indonesia = Indonesia
method-morocco = Morocco
method-portugal = Portugal
method-jordan = Jordan

display-main = Main display
display-built-in = Built-in display
display-all = All displays
player-system = The one that plays

unit-seconds = s
unit-minutes = min
unit-percent = %
unit-pixels = px

play-sound = Listen
stop-sound = Stop
choose-file = Choose…
sound-files = Sounds
more-information = More information

about-version = Version { $version }
about-text = A small island at the top of your screen for music, events and messages of the system.
about-website = Source Code
about-issue = Report a Problem
about-introduction = Show the Introduction
about-file = Settings File

# Introduction
intro-text = A small island at the top of your screen. It grows when there is something to see, and is out of the way when there is not.
intro-skip = Swipe sideways to skip a track
intro-open = Swipe down to open it
intro-click = Click for the whole view
intro-start = Get Started

# Third-party apps
app-browsers = Browsers
app-event-download-progress = Download progress
app-event-download-done = Download finished
app-only-in-front = Only while it is in front
app-nothing = Nothing
app-event-recording = Recording
app-event-streaming = Live stream
app-event-recording-saved = Recording saved
app-event-replay-saved = Replay saved
info-app-qbittorrent = Works without any setup. For exact numbers, turn on the Web User Interface in qBittorrent's options and let clients on localhost in without a password. Any program on this computer can then control qBittorrent.
info-app-obs = Turn on the WebSocket server in OBS once: Tools, WebSocket Server Settings. Keep its password on: the island finds it by itself.

# AirDrop
state-found = Found
state-missing = Not found
airdrop-needs-omdrop = Omdrop
airdrop-needs-interface = Network interface awdl0
airdrop-needs-receiver = Service airdrop-receiver
airdrop-setup-card = A Wi-Fi card that can do it: those of Macs with Apple chips, and some others.
airdrop-setup-omdrop = Omdrop, which does the transfers. Install it with its user service airdrop-receiver, then start the island again.
airdrop-setup-nixos = On NixOS, set services.linux-island.airDrop.enable. With Aurora Silicon, aurora.awdl.enable installs Omdrop, and aurora.awdl.createAtBoot makes awdl0.
airdrop-setup-firewall = To receive, open TCP port 8771 in the firewall, only for awdl0.
airdrop-setup-phone = To send to an iPhone, choose “Everyone for 10 Minutes” there, under AirDrop.
airdrop-setup-receive = To receive, run “linux-island msg airdrop” or give it a key. For ten minutes everyone near can send you files, and you are not asked. Or switch on “Always ready to receive”.
airdrop-website = Omdrop’s website
