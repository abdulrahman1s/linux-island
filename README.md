<div align="center">

# Linux Island

**A small island at the top of your screen that comes alive when something happens.**

Music, volume, notifications, downloads, recordings and more, for niri and other Wayland compositors.<br>
With a notch or without one. In English and Arabic.

[![A tour of the island](media/tour.webp)](media/tour.mp4)

[Install](#install) · [Use](#use) · [Settings](#settings) · [Questions](#questions)

</div>

## What it shows

| | |
| --- | --- |
| **Music** | Cover and waveform beside the notch, the title of each new song, and a full player when you open it. Works with every player that has MPRIS, browsers too |
| **Volume and brightness** | Of the sound, the screen and the keyboard |
| **Battery and devices** | Charger in and out, low battery, headphones with their battery |
| **Notifications** | With their buttons, beside those of your desktop or in place of them |
| **Downloads** | Live progress from browsers, Steam and qBittorrent, then *Open* and *Show in folder* |
| **OBS Studio** | Time of a recording or a stream, with *Pause*, *Stop* and *Save replay* |
| **Screenshots** | Look at a new one, [edit](#screenshots), copy or delete it |
| **AirDrop** | Drag files, pictures, links or text onto the island and choose a device. See it go, and see what others send you. [Needs Omdrop](#airdrop) |
| **Calendar and weather** | The next event with a button to join the meeting, a week or month view |
| **Prayer times** | Calculated on your computer, for the place you choose. With the azan if you want it: several recordings or your own file, its volume, and music and videos pause meanwhile |
| **Privacy** | A sign while the microphone, the camera or a screen recording is on. Click it to see which apps use them, since when and for how long |
| **Desktop** | Workspaces, keyboard language, and a tick when you copy something |
| **Lock screen** | The island as your lock screen, with the player and small widgets. Off until you want it |

Everything can be switched off on its own.

<p align="center"><img src="media/settings.png" width="640" alt="The settings app"></p>

## Install

You need Linux on x86 or ARM and a Wayland compositor with the layer shell: niri, Sway, Hyprland or KDE, for example, but
not GNOME. Only niri and Sway were tried. Workspaces, keyboard language, screenshots and hiding for fullscreen windows need niri for now.

### NixOS

```nix
{
  inputs.linux-island.url = "github:abdulrahman1s/linux-island";

  outputs = { nixpkgs, linux-island, ... }: {
    nixosConfigurations.my-computer = nixpkgs.lib.nixosSystem {
      modules = [
        ./configuration.nix
        linux-island.nixosModules.default
        { services.linux-island.enable = true; }
      ];
    };
  };
}
```

It then starts with each graphical session that has `graphical-session.target`, as that of niri has.
`systemctl --user status linux-island` shows how it is, and `journalctl --user -u linux-island` why not.

| `services.linux-island.` | |
| --- | --- |
| `settings` | The content of `config.toml`, see [Settings](#settings) |
| `arguments` | Such as `[ "--language" "ar" ]` |
| `settingsPackage` | `null` leaves the settings app, the editor of screenshots and GTK out |
| `airDrop.enable` | See [AirDrop](#airdrop). Off by default |
| `lockScreen.enable` | See [Lock screen](#lock-screen). Off by default |

To only look at it, with songs that do not exist: `nix run github:abdulrahman1s/linux-island -- --demo`

### Other distributions

[Releases](https://github.com/abdulrahman1s/linux-island/releases) have both packages with checksums. They are built
on Ubuntu, and need the libraries of a distribution at least as new:

| | Built on | Needs |
| --- | --- | --- |
| `linux-island` | Ubuntu 24.04 | EGL, Wayland, fontconfig, FreeType, xkbcommon, PAM, and the programs `curl` for artwork and `wl-copy` for links |
| `linux-island-settings` | Ubuntu 26.04 | GTK 4.20, and the good plugins of GStreamer to play sounds. It has `linux-island-editor` too, which copies with `wl-copy` |

```console
$ sha256sum --check linux-island*.sha256
$ for file in linux-island*.tar.gz; do tar -xzf $file --strip-components=1 -C ~/.local; done
```

The settings app has a switch to start the island with the session.

## Use

| | |
| --- | --- |
| Click, or swipe down | Open it |
| Swipe to the side | Next or previous song |
| Right click | Settings |
| Drag something onto it | Send it with [AirDrop](#airdrop) |
| Hover | Opens it too, if you switch that on in the settings |

### Keys

Your keys can do it as well. In the configuration of niri:

```kdl
binds {
    XF86AudioRaiseVolume  allow-when-locked=true { spawn "linux-island" "msg" "volume" "up"; }
    XF86AudioLowerVolume  allow-when-locked=true { spawn "linux-island" "msg" "volume" "down"; }
    XF86AudioMute         allow-when-locked=true { spawn "linux-island" "msg" "volume" "mute"; }
    XF86MonBrightnessUp   allow-when-locked=true { spawn "linux-island" "msg" "brightness" "up"; }
    XF86MonBrightnessDown allow-when-locked=true { spawn "linux-island" "msg" "brightness" "down"; }
    XF86KbdBrightnessUp   allow-when-locked=true { spawn "linux-island" "msg" "keyboard" "up"; }
    XF86KbdBrightnessDown allow-when-locked=true { spawn "linux-island" "msg" "keyboard" "down"; }
    XF86AudioPlay         allow-when-locked=true { spawn "linux-island" "msg" "play-pause"; }
    XF86AudioNext         allow-when-locked=true { spawn "linux-island" "msg" "next"; }
    XF86AudioPrev         allow-when-locked=true { spawn "linux-island" "msg" "previous"; }
    Mod+I { spawn "linux-island" "msg" "toggle"; }
}
```

They change the volume and the brightness themselves, so these replace the binds with `wpctl` and `brightnessctl`. Steps are
6.25 %; `volume up 5 150` goes up by 5 % and to at most 150 %. `linux-island --help` has all commands.

### Screenshots

The pencil beside a new screenshot opens it in `linux-island-editor`, which also takes a file: `linux-island-editor picture.png`.
Crop, resize, turn and flip it, hide parts, and draw and write on it. All of it can be changed until you save, and the file is
only replaced then. Each tool has a key, which its tooltip says; Shift makes squares, circles and straight lines.

*Blur* and *Pixelate* leave only coarse blocks in the file, but for passwords take *Cover*, which leaves nothing.
Another editor can be set as *Edit with* in the settings (`screenshot_editor`).

## Settings

Open them with a right click on the island, or start `linux-island-settings`. Changes show at once.

For games, *Hide while gaming* is under General, and *Also while gaming* under Notifications. Games are found by themselves: those of
Steam, Lutris and others, and what runs in gamescope or GameMode.

### Other programs

Steam and browsers need no setup: Brave, Chrome, Chromium, Edge, Vivaldi, Opera, Helium, Firefox, LibreWolf, Zen, Waterfox and Floorp.

- **qBittorrent** works without setup too. For exact numbers, turn on its Web UI and let programs on this computer in without a
  password. Any program on your computer can then control it.
- **OBS Studio** needs its WebSocket server: *Tools → WebSocket Server Settings → Enable*. Leave the password on, the
  island finds it by itself.
- **Calendars** come from Evolution Data Server, where GNOME Calendar and Evolution keep them.

### AirDrop

The island sends and receives with [Omdrop](https://github.com/netmojo-systems/omdrop-awdl), which you install yourself. The page
*AirDrop* of the settings says what is missing. It is
experimental, and few Wi-Fi cards can do it: those of Macs with Apple chips, and some others. Without it nothing can be dropped.

- **Send:** drag something onto the island, drop it and click a device. iPhones have to be on *Everyone for 10 Minutes*, and many
  are shown without a name. A folder is sent as a zip file, and the limit is 2 GB.
- **Dragging:** the island first shows the AirDrop symbol, and opens if you stay on it (`airdrop_hint`). It can also show it for files that come near
  it (`airdrop_nearby`, off at first).
- **Receive:** `linux-island msg airdrop` lets everyone near send you files for ten minutes, **without asking you again**. They come to
  your downloads, and to the clipboard unless `copy_airdrop` is off. The same command, or *Stop*, ends it. While you send, others
  can see your computer too, but not send to it.
- **Always:** with `airdrop_always` (off at first) everyone near can send you files all the time. The island only says so when you run
  that command. It starts again after sleep, which takes up to two minutes.

On NixOS also set `services.linux-island.airDrop.enable`.

### The file

The settings are in `~/.config/linux-island/config.toml`. On NixOS they can come from your configuration instead:

```nix
services.linux-island.settings = {
  expand_notch_on_hover = true;
  peek_duration = 3;
  enable_calendar = true;
};
```

The file is then a link that the settings app shows but does not change. What you had before waits beside it as
`config.toml.before-nixos`, and comes back when `settings` is empty again. All names, limits and defaults are in
[src/config.rs](src/config.rs).

## Lock screen

`linux-island lock` locks the screen and returns when it is locked, so `linux-island lock && systemctl suspend` is safe.
It takes the password, or a finger if `services.fprintd` is on. Enter or a click opens the password field. It shows the
keyboard layout (a click or Ctrl+Space takes the next one), whether Caps Lock is on, and an eye to read what you type.
Sleep, restart and shut down are in the corner, also with the Tab key; the last two ask you to press again. On NixOS:

```nix
services.linux-island.lockScreen.enable = true;
```

That adds its PAM service, and locks before sleep and when `loginctl lock-session` asks for it. Only one program can hold the
lock: turn off that of your shell, or leave the timing to it with `lockScreen.automatic = false` and the command
`linux-island lock`. Elsewhere it uses the PAM service `linux-island`, or `login` if there is none.

It is new: keep a second way in, such as SSH, until you trust it. If all of it was killed, the compositor keeps the
screen locked. Then log in on another console and run `WAYLAND_DISPLAY=wayland-1 linux-island lock` to get a new one.

## Questions

**I see each notification twice.** Your desktop shows them as well. Switch its popups off, or let the island be the
notification server in *Settings → App Notifications*.

**Does it send anything anywhere?** Only what you switch on: the weather asks Open-Meteo or Google for the place you enter,
and covers of songs come from the address that the player gives. There is no telemetry.

**Where do I see what is wrong?** `journalctl --user -u linux-island` on NixOS, or start `linux-island` in a terminal.

## Tested, and not

| Platform | |
| --- | --- |
| Linux, x86 | Tested in CI, with the NixOS module in a virtual machine with Sway |
| Linux, ARM | Tested in CI without the module, as the machines of GitHub have no KVM for it |

Not tested in CI: niri, as it does not draw without a real GPU, displays with a notch, touchpads, Bluetooth devices,
batteries and fingerprints.

By hand it ran on a MacBook with a notch, NixOS and niri. These were only tried with simulated data so far: real downloads of
Steam, Google Weather, and the microphone and camera signs. The battery of headphones comes from AirPods (with
[librepods](https://github.com/kavishdevar/librepods)) and devices that tell BlueZ.

## Development

```console
$ nix develop   # all tools, or install them yourself
$ cargo run -- --demo
$ cargo run -- render out   # pictures of all views
$ cargo fmt --check
$ cargo clippy --locked --all-targets -- --deny warnings
$ cargo test --locked
$ nix flake check
```

The settings app is a package of its own: run the same in `settings/`.

Commits follow [Conventional Commits](https://www.conventionalcommits.org): a `feat:` or
`fix:` on `main` becomes a release once all checks pass.

## License

Copyright © 2027 Abdulrahman. [GNU Affero General Public License, version 3](LICENSE): you may
use, change and share it. Whoever shares a changed version, or lets others use one over a
network, has to offer them its source under the same license.

The programs contain work of others, whose licenses come with them:

- [Inter](https://rsms.me/inter/), SIL Open Font License 1.1
- the map of the settings: [Natural Earth and GeoNames](assets/map/MAP-LICENSE.txt), public domain and CC BY 4.0
- recordings of the azan, [Creative Commons and public domain](assets/sounds/AZAN-LICENSE.txt)
- [Phosphor](https://phosphoricons.com) and [Tabler](https://tabler.io/icons) icons, MIT
- [Skia](https://skia.org), BSD 3-Clause
