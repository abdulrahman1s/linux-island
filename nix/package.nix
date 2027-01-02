{
  lib,
  callPackage,
  makeBinaryWrapper,
  pkg-config,
  curl,
  dbus,
  fontconfig,
  freetype,
  glib,
  libarchive,
  libglvnd,
  libxkbcommon,
  linux-pam,
  pipewire,
  tzdata,
  wayland,
  wireplumber,
  wl-clipboard,
  writeShellScriptBin,
  xdg-utils,
}:

callPackage ./libraries.nix { } {
  pname = "linux-island";
  inherit ((lib.importTOML ../Cargo.toml).package) version;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../assets
      ../locales
      ../src
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  env.SKIA_BINARIES_URL = "file://${callPackage ./skia.nix { }}";
  nativeBuildInputs = [
    makeBinaryWrapper
    pkg-config
  ];
  buildInputs = [
    fontconfig
    freetype
    libglvnd
    # For the lock screen.
    libxkbcommon
    linux-pam
    wayland
  ];
  # For tests with a bus and a sound server of their own. They skip themselves without.
  nativeCheckInputs = [
    curl
    # The sandbox has no /etc/dbus-1.
    (writeShellScriptBin "dbus-run-session" ''
      [[ $1 == --config-file=* ]] || set -- --config-file=${dbus}/share/dbus-1/session.conf "$@"
      exec ${dbus}/bin/dbus-run-session "$@"
    '')
    dbus
    libarchive
    pipewire
    wireplumber
  ];
  # What is dropped is kept in the cache of the user for a while.
  preCheck = ''
    export TZDIR=${tzdata}/share/zoneinfo HOME=$TMPDIR
  '';

  # It downloads artwork and the weather with curl, copies with wl-copy, and opens things
  # with the xdg-open of the system if there is one.
  postInstall = ''
    wrapProgram $out/bin/linux-island \
      --prefix PATH : ${lib.makeBinPath [ curl ]} \
      --suffix PATH : ${
        lib.makeBinPath [
          glib # gio, for the trash
          libarchive # bsdtar, for folders that are sent with AirDrop
          wl-clipboard
          xdg-utils
        ]
      }
    # The settings app plays them too.
    install -Dm644 -t $out/share/linux-island/sounds assets/sounds/*.{wav,ogg}
    install -Dm644 -t $out/share/licenses/linux-island \
      assets/sounds/AZAN-LICENSE.txt assets/Skia-LICENSE.txt assets/fonts/Inter-LICENSE.txt assets/icons/*-LICENSE.txt
  '';

  meta = {
    description = "Dynamic Island for niri and other Wayland compositors";
    homepage = "https://github.com/abdulrahman1s/linux-island";
    license = lib.licenses.agpl3Only;
    mainProgram = "linux-island";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ];
  };
}
