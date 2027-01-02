# The command linux-island. Names of commands and options are not translated.

cli-help =
    linux-island [OPTIONS]        Show the island
    linux-island msg COMMAND      Tell the running one to do something
    linux-island lock             Lock the screen. Returns when it is locked
    linux-island render FOLDER    Draw its views and animations as pictures

    Options:
      --demo           Play songs that do not exist
      --notch WxH      Size of the notch in logical pixels (default 165x33)
      --font NAME      Default: Inter
      --language CODE  en or ar. Default: that of the system
      --hover          Open when the pointer is on it
      --simulated      The display has no notch of its own
      --reverse        Turn the directions of swipes around
      --version
lock-help =
    linux-island lock [OPTIONS]   Lock the screen. Returns when it is locked

      --foreground        Stay until it is unlocked, for a service of systemd
      --style NAME        The player: glass, clear or frosted
      --wallpaper PATH    Default: that of noctalia
      --notch WxH         As for the island
      --font NAME
      --language CODE
      --safe              Draw without the GPU
cli-commands =
    Commands:
      open | close | toggle                  The expanded view
      peek                                   Title of the track, for a moment
      hud KIND PERCENT [off]                 volume, brightness, keyboard, charging,
                                             unplugged, low-battery, low-power,
                                             headphones, low-headphones, focus,
                                             copied or screenshot
      volume up|down [PERCENT] [MOST]        Change it by PERCENT (default 6.25), as keys do
      volume mute
      focus                                  Do not disturb was switched: look and show it
      brightness|keyboard up|down [PERCENT]
      play-pause | next | previous
      airdrop                                Receive with AirDrop for ten minutes, or stop it
      azan [fajr|stop]                       The call to prayer as when its time comes, or stop it
cli-needs-value = { $option } needs a value
cli-no-size = “{ $value }” is not a size such as 165x33
cli-no-language = “{ $value }” is not translated yet. There are: { $languages }
cli-no-hud = There is no HUD “{ $kind }”
cli-no-percentage = “{ $value }” is not a percentage
cli-unknown = Unknown: { $word }
cli-not-running = linux-island is not running
cli-running = linux-island is running already
lock-denied = Another program has locked the screen
lock-no-wayland = This needs a Wayland compositor

obs-server-off = OBS: turn on its WebSocket server (Tools, WebSocket Server Settings), then the island can show what it records
obs-no-connection = OBS: no connection to its WebSocket server ({ $problem })
qbittorrent-needs-key = qBittorrent: its Web UI asks for a password, so the progress comes from the disk. Let this computer in without one, or set qbittorrent_key_file
airdrop-not-installed = AirDrop needs Omdrop, and it has to be switched on in the settings
