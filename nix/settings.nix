{
  lib,
  callPackage,
  pkg-config,
  wrapGAppsHook4,
  gst_all_1,
  gtk4,
  wl-clipboard,
}:

callPackage ./libraries.nix { folder = "settings"; } {
  pname = "linux-island-settings";
  inherit ((lib.importTOML ../settings/Cargo.toml).package) version;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../settings
      # What both programs share.
      ../assets
      ../locales
      ../src/config.rs
      ../src/i18n.rs
    ];
  };
  cargoLock.lockFile = ../settings/Cargo.lock;

  nativeBuildInputs = [
    pkg-config
    wrapGAppsHook4
  ];
  buildInputs = [
    gtk4
    # To play the sounds.
    gst_all_1.gst-plugins-base
    gst_all_1.gst-plugins-good
    gst_all_1.gstreamer
  ];

  # For the editor of screenshots.
  preFixup = ''
    gappsWrapperArgs+=(--suffix PATH : ${lib.makeBinPath [ wl-clipboard ]})
  '';

  postInstall = ''
    install -Dm644 -t $out/share/linux-island/sounds ../assets/sounds/*.{wav,ogg}
    install -Dm644 data/*.desktop -t $out/share/applications
    install -Dm644 data/*.svg -t $out/share/icons/hicolor/scalable/apps
    install -Dm644 -t $out/share/licenses/linux-island-settings \
      ../assets/sounds/AZAN-LICENSE.txt ../assets/map/MAP-LICENSE.txt ../assets/fonts/Inter-LICENSE.txt ../assets/icons/*-LICENSE.txt
  '';

  meta = {
    description = "Settings of linux-island, and its editor of screenshots";
    homepage = "https://github.com/abdulrahman1s/linux-island";
    license = lib.licenses.agpl3Only;
    mainProgram = "linux-island-settings";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ];
  };
}
