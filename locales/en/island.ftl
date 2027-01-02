# The island itself. There is little room: keep texts short.

nothing-playing = Nothing is playing

# Changes that are shown beside the notch for a moment.
sound = Sound
display = Display
keyboard = Keyboard
charging = Charging
on-battery = On Battery
low-battery = Low Battery
low-power = Low Power
on = On
off = Off

# Calendar
no-events-today = No events today
now = Now
in-minutes = in { $count } min

# Prayer times
prayer-fajr = Fajr
prayer-sunrise = Sunrise
prayer-dhuhr = Dhuhr
prayer-jumuah = Jumu'ah
prayer-asr = Asr
prayer-maghrib = Maghrib
prayer-isha = Isha

# Lengths of time, as short as possible
duration-days = { $count }d
duration-hours = { $count }h
duration-minutes = { $count }m
duration-seconds = { $count }s
duration-hours-minutes = { $count }h { $minutes }m

# Weather
weather-sunny = Sunny
weather-mostly-sunny = Mostly Sunny
weather-clear = Clear
weather-mostly-clear = Mostly Clear
weather-partly-cloudy = Partly Cloudy
weather-cloudy = Cloudy
weather-foggy = Foggy
weather-drizzle = Drizzle
weather-rain = Rain
weather-heavy-rain = Heavy Rain
weather-sleet = Sleet
weather-snow = Snow
weather-thunderstorms = Thunderstorms
weather-unknown = Unknown
weather-problem-key-file = The Google weather key file is missing or has no valid key
weather-problem-key-is-open = Other users can read the Google weather key file
weather-problem-key-refused = Google refused the weather key
weather-problem-not-enabled = Turn on the Weather API and billing for the Google key
weather-problem-quota = The Google weather quota is used up

# The lock screen
lock-date =
    { $weekday ->
        [0] Sun
        [1] Mon
        [2] Tue
        [3] Wed
        [4] Thu
        [5] Fri
       *[6] Sat
    } { $month ->
        [0] Jan
        [1] Feb
        [2] Mar
        [3] Apr
        [4] May
        [5] Jun
        [6] Jul
        [7] Aug
        [8] Sep
        [9] Oct
        [10] Nov
       *[11] Dec
    } { $day }
lock-focus = Focus
lock-password = Enter Password
lock-finger = Fingerprint or Enter Password
lock-wrong = Wrong password
lock-wait = Try again in { $seconds } seconds
lock-broken = The password could not be checked
lock-caps = Caps Lock is on
lock-finger-wrong = Fingerprint not recognised
lock-finger-again = Touch the sensor again
lock-finger-needs-password = Enter your password to use fingerprints
lock-sleep = Sleep
lock-restart = Restart
lock-shut-down = Shut Down
# After the first click or key
lock-restart-again = Press again to restart
lock-shut-down-again = Press again to shut down
# Another program prevents it, or others are logged in
lock-power-refused = This is not possible right now
lock-minutes = { $minutes }m
lock-hours = { $hours }h
lock-hours-minutes = { $hours }h { $minutes }m

# Downloads of Steam
steam-preparing = Preparing
steam-downloading = Downloading
steam-installing = Installing
steam-verifying = Verifying
steam-finishing = Finishing
steam-speed = { $phase } · { $speed }/s
steam-of = { $done } of { $total }
steam-seconds-left = { $count } s left
steam-minutes-left = { $count } min left
steam-hours-left = { $hours } h { $minutes } min left
steam-done = Ready to play
steam-play = Play

# A download of a browser or qBittorrent
download-done = Download complete
download-open = Open
download-show = Show in folder
download-unnamed = New download
# $app is a name such as Firefox.
download-count = { $app } · { $count } downloads
# Nobody sends anything right now.
torrent-stalled = Waiting for others

obs-recording = Recording
obs-paused = Recording paused
# A stream, which others see now.
obs-live = Live
obs-also-recording = Also recording
obs-reconnecting = Reconnecting…
# Of the last frames, because the network is too slow.
obs-dropped = { $part } % of frames lost
obs-pause = Pause
obs-resume = Resume
obs-stop = Stop
obs-save-replay = Save replay
obs-recorded = Recording saved
obs-replay-saved = Replay saved

# Who uses the microphone, the camera or the screen
privacy-now = In use now
# More than fit.
privacy-now-more = In use now · { $shown } of { $count }
privacy-recent = Used recently
privacy-microphone = Microphone
privacy-camera = Camera
privacy-screen = Screen
privacy-display = Whole screen
privacy-window = One window
# $what is one of those above, and $time a time of the day.
privacy-since = { $what } · since { $time }
# It was already in use when the island started.
privacy-since-early = { $what } · since { $time } or earlier
privacy-past = { $what } · { $from } – { $until }
privacy-past-short = { $what } · { $time }
privacy-unknown = Unknown app

# AirDrop. $name is that of a device.
airdrop-drop = Drop it here to send it
airdrop-preparing = Getting ready…
# This can take so long once after the computer has started.
airdrop-starting = Turning on… up to 2 minutes
airdrop-searching = Looking for devices…
airdrop-nobody-yet = Nobody yet. Open Share on the iPhone
airdrop-choose = Send to
airdrop-asking = Waiting for { $name }
airdrop-sending = Sending to { $name }
airdrop-sent = Sent to { $name }
airdrop-from = From { $name }
airdrop-copied = Copied · From { $name }
airdrop-items = { $count } items
airdrop-unnamed = Unnamed device
airdrop-unnamed-number = Unnamed device { $number }
airdrop-visible = Ready to receive
airdrop-everyone = Everyone near can send for 10 minutes
airdrop-everyone-always = Everyone near can send you files
airdrop-cancel = Cancel
airdrop-close = Close
airdrop-again = Try again
airdrop-stop = Stop
airdrop-no-radio = AirDrop could not be turned on
airdrop-nobody = No device found
airdrop-silent = It did not answer. Is AirDrop open there?
airdrop-declined = Declined
airdrop-broken = The transfer failed
airdrop-too-large = Larger than 2 GB
airdrop-unreadable = This could not be read
