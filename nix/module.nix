{ self }:
{
  config,
  lib,
  pkgs,
  utils,
  ...
}:

let
  cfg = config.services.linux-island;
  toml = pkgs.formats.toml { };
  own = self.packages.${pkgs.stdenv.hostPlatform.system};
  managed = cfg.settings != { };

  # The login screen of GDM is a session of GNOME, which has no layer shell.
  onDesktops = {
    ConditionEnvironment = [
      "WAYLAND_DISPLAY"
      "!XDG_SESSION_CLASS=greeter"
    ];
    ConditionUser = "!gdm-greeter";
  };

  # A program that the island opens must not end together with it or get its limits. So it
  # becomes a unit of its own.
  run = lib.concatStringsSep " " [
    "${config.systemd.package}/bin/systemd-run --user --quiet --collect --slice=app.slice"
    # What an editor has copied comes from a program that stays when the editor ends.
    "--property=ExitType=cgroup"
    # With it the window may come to the front.
    "\${XDG_ACTIVATION_TOKEN:+--setenv=XDG_ACTIVATION_TOKEN} --"
  ];
  outside = pkgs.writeShellScript "linux-island-open" ''
    PATH=''${PATH#"$RUNTIME_DIRECTORY:"}
    program=$(command -v "''${0##*/}") || exit 127
    exec ${run} "$program" "$@"
  '';
  settingsApp = pkgs.writeShellScript "linux-island-settings" ''
    exec ${run} ${lib.getExe cfg.settingsPackage} "$@"
  '';

  start = pkgs.writeShellScript "linux-island-start" ''
    PATH=$PATH''${PATH:+:}${
      lib.makeBinPath (
        [
          pkgs.coreutils
          pkgs.xdg-utils
        ]
        # It has the editor too.
        ++ lib.optional (cfg.settingsPackage != null) cfg.settingsPackage
      )
    }

    # The island and its settings app read only the file of the user. A link to the store tells
    # them that it cannot be changed. What was there before waits beside it.
    ours=/etc/linux-island/config.toml
    file=''${XDG_CONFIG_HOME:-$HOME/.config}/linux-island/config.toml
    link=$(readlink "$file")
    ${
      if managed then
        ''
          if [ "$link" != "$ours" ]; then
            mkdir -p "''${file%/*}"
            if [ -e "$file" ] || [ -L "$file" ]; then
              mv --backup=numbered "$file" "$file.before-nixos"
            fi
            ln -s "$ours" "$file"
          fi
        ''
      else
        ''
          if [ "$link" = "$ours" ]; then
            rm "$file"
            [ ! -e "$file.before-nixos" ] || mv "$file.before-nixos" "$file"
          fi
        ''
    }
    # Only those that are there: the island tries one calendar or editor after the other.
    for name in xdg-open gnome-calendar evolution linux-island-editor satty swappy gradia ksnip pinta krita gimp; do
      if command -v "$name" > /dev/null; then
        ln -sf ${outside} "$RUNTIME_DIRECTORY/$name"
      fi
    done
    PATH=$RUNTIME_DIRECTORY:$PATH exec "$@"
  '';
in
{
  options.services.linux-island = {
    enable = lib.mkEnableOption "linux-island, a Dynamic Island, in each graphical session";

    package = lib.mkOption {
      type = lib.types.package;
      default = own.default;
      defaultText = lib.literalExpression "linux-island.packages.\${system}.default";
      description = "The package to use.";
    };

    settingsPackage = lib.mkOption {
      type = lib.types.nullOr lib.types.package;
      default = own.settings;
      defaultText = lib.literalExpression "linux-island.packages.\${system}.settings";
      description = "The settings app and the editor of screenshots, or `null` to leave them and GTK out.";
    };

    arguments = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "--simulated" ];
      description = "Arguments of the program, see `linux-island --help`.";
    };

    settings = lib.mkOption {
      inherit (toml) type;
      default = { };
      example = {
        expand_notch_on_hover = true;
        peek_duration = 3;
      };
      description = ''
        The content of `~/.config/linux-island/config.toml`. While this is not empty, the file is
        a link to it for each user with a session, and the settings app only shows it. A file that
        was there before is kept as `config.toml.before-nixos`, and comes back when this is empty.
      '';
    };

    airDrop.enable = lib.mkEnableOption ''
      what AirDrop needs. Install Omdrop yourself: `send-to-peer` and `omdrop-discoverable` have to
      be in the `PATH`, beside the user service `airdrop-receiver`
    '';

    lockScreen = {
      enable = lib.mkEnableOption ''
        the lock screen: the PAM service `linux-island`, and the user service `linux-island-lock`,
        which has started when the screen is locked. Only one program can lock a screen, so turn
        off that of your shell
      '';

      automatic = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Lock before the computer sleeps, and when `loginctl lock-session` asks for it. Turn this
          off if another program, such as your shell, does that with `linux-island lock`.
        '';
      };
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [
      cfg.package
    ]
    ++ lib.optional (cfg.settingsPackage != null) cfg.settingsPackage;

    environment.etc."linux-island/config.toml" = lib.mkIf managed {
      source = toml.generate "linux-island.toml" cfg.settings;
    };

    security.pam.services.linux-island = lib.mkIf cfg.lockScreen.enable {
      # The locker reads fingers itself, while one types. pam_fprintd would wait for a finger
      # before it looks at the password.
      fprintAuth = false;
      allowNullPassword = false;
    };

    systemd.user.services.linux-island-lock = lib.mkIf cfg.lockScreen.enable {
      description = "Lock screen";
      partOf = [ "graphical-session.target" ];
      # It never gives up: the compositor keeps the screen locked without it.
      startLimitIntervalSec = 0;
      # noctalia in the PATH of the session knows the wallpaper.
      enableDefaultPath = false;
      restartIfChanged = false;
      # No NoNewPrivileges, and no limit that brings it: see below.
      serviceConfig = {
        Type = "notify"; # started is locked
        NotifyAccess = "main";
        ExecStart = "${lib.getExe cfg.package} lock --foreground";
        Restart = "on-failure";
        RestartSec = 0;
        RestartPreventExitStatus = 2; # another program has locked it
        Slice = "session.slice";
      };
    };

    # It holds up the sleep until the command has ended.
    systemd.user.services.linux-island-lock-automatic =
      let
        lock = "${config.systemd.package}/bin/systemctl --user start linux-island-lock.service";
      in
      lib.mkIf (cfg.lockScreen.enable && cfg.lockScreen.automatic) {
        description = "Lock the screen before sleep";
        wantedBy = [ "graphical-session.target" ];
        partOf = [ "graphical-session.target" ];
        after = [ "graphical-session.target" ];
        unitConfig = onDesktops;
        # swayidle runs its commands with sh.
        path = [ pkgs.bash ];
        serviceConfig = {
          ExecStart = utils.escapeSystemdExecArgs [
            (lib.getExe pkgs.swayidle)
            "-w"
            "-C"
            "/dev/null"
            "before-sleep"
            lock
            "lock"
            lock
          ];
          Restart = "on-failure";
          RestartSec = 1;
          Slice = "session.slice";
        };
      };

    # Without the island nobody would end it.
    systemd.user.services.airdrop-receiver = lib.mkIf cfg.airDrop.enable {
      overrideStrategy = "asDropin";
      partOf = [ "linux-island.service" ];
      # Else this would take the place of its PATH, and it needs ip and openssl.
      enableDefaultPath = false;
    };

    # The settings app knows the service by this name and target.
    systemd.user.services.linux-island = {
      description = "Dynamic Island";
      wantedBy = [ "graphical-session.target" ];
      partOf = [ "graphical-session.target" ];
      after = [ "graphical-session.target" ];
      # A switch to another configuration starts no new user services, but it starts this one again.
      # Else nothing would lock before sleep until the next login.
      wants = lib.mkIf (cfg.lockScreen.enable && cfg.lockScreen.automatic) [
        "linux-island-lock-automatic.service"
      ];
      unitConfig = onDesktops;
      # Without a usable GPU it would try for ever.
      startLimitIntervalSec = 60;
      startLimitBurst = 5;
      # The programs of the user are in the PATH of the session.
      enableDefaultPath = false;
      environment = lib.mkIf (cfg.settingsPackage != null) {
        LINUX_ISLAND_SETTINGS = "${settingsApp}";
      };
      serviceConfig = {
        ExecStart = utils.escapeSystemdExecArgs (
          [
            start
            (lib.getExe cfg.package)
          ]
          ++ cfg.arguments
        );
        Restart = "on-failure";
        RestartSec = 1;
        Slice = "session.slice";
        RuntimeDirectory = "linux-island";
        UMask = "0077";
      }
      # These all bring NoNewPrivileges. A locker that the island starts would inherit it, PAM
      # could not run its setuid helper unix_chkpwd, and nobody could unlock the screen. AirDrop
      # turns on the radio with pkexec, which is setuid too.
      // lib.optionalAttrs (!cfg.lockScreen.enable && !cfg.airDrop.enable) {
        # Nothing with a file system of its own: players leave artwork in /tmp and in the home
        # folder. No MemoryDenyWriteExecute either, as drivers compile shaders.
        NoNewPrivileges = true;
        LockPersonality = true;
        RestrictAddressFamilies = [
          "AF_UNIX"
          "AF_INET"
          "AF_INET6"
          "AF_NETLINK"
        ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        SystemCallArchitectures = "native";
        SystemCallErrorNumber = "EPERM";
        SystemCallFilter = [
          "@system-service"
          "mincore" # EGL looks at the address of the display with it
        ];
      };
    };
  };
}
