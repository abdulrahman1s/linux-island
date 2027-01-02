# The module in a virtual machine, and what a user would notice. With Sway, as niri refuses to draw
# without a real GPU.
{ pkgs, module }:

let
  picture = pkgs.runCommand "picture.png" { nativeBuildInputs = [ pkgs.imagemagick ]; } ''
    magick -size 800x500 gradient:blue-orange png:$out
  '';
in
pkgs.testers.runNixOSTest {
  name = "linux-island-module";
  extraPythonPackages = python: [ python.pillow ];

  nodes.machine =
    {
      config,
      lib,
      pkgs,
      ...
    }:
    {
      imports = [ module ];
      services.linux-island = {
        enable = true;
        settings.peek_duration = 3;
      };
      # The locker takes the limits away, and its PAM service is there.
      specialisation = {
        lock.configuration.services.linux-island = {
          lockScreen.enable = true;
          settings = lib.mkForce { };
        };
        off.configuration.services.linux-island.enable = lib.mkForce false;
      };

      programs.sway.enable = true;
      environment.etc."sway/config".text = lib.mkForce ''
        output * bg #5c708c solid_color
        output * resolution 1280x800
        # Sway makes a window of a fixed size 1x1.
        for_window [title="^Linux Island$"] resize set 552 447, move absolute position 364 150
        exec systemctl --user import-environment WAYLAND_DISPLAY && \
          systemctl --user start sway-session.target
      '';
      systemd.user.targets.sway-session = {
        bindsTo = [ "graphical-session.target" ];
        wants = [ "graphical-session-pre.target" ];
        after = [ "graphical-session-pre.target" ];
      };
      environment.sessionVariables.WLR_RENDERER = "pixman";
      environment.systemPackages = [
        pkgs.wireplumber
        pkgs.wlrctl
        (pkgs.writeShellScriptBin "xdg-open" ''
          echo "$@" > /tmp/opened
          grep NoNewPrivs /proc/self/status >> /tmp/opened
        '')
      ];
      # What the island does, with exactly its limits.
      systemd.user.services.probe = lib.mkIf config.services.linux-island.enable {
        inherit (config.systemd.user.services.linux-island) enableDefaultPath environment;
        serviceConfig = config.systemd.user.services.linux-island.serviceConfig // {
          Type = "oneshot";
          Restart = "no";
          ExecStart = pkgs.writeShellScript "probe" ''
            set -ex
            grep 'NoNewPrivs:.*1' /proc/self/status
            # curl, which the program has in its own PATH
            ${lib.getExe pkgs.curl} --silent --fail http://127.0.0.1:8000/
            light=$(basename /sys/class/leds/*::capslock)
            ${config.systemd.package}/bin/busctl call org.freedesktop.login1 \
              /org/freedesktop/login1/session/auto org.freedesktop.login1.Session \
              SetBrightness ssu leds "$light" 1
            PATH=/run/user/1000/linux-island:$PATH RUNTIME_DIRECTORY=/run/user/1000/linux-island \
              xdg-open https://example.org
          '';
          RuntimeDirectory = "probe";
        };
      };
      services.pipewire = {
        enable = true;
        pulse.enable = true;
        # The island leaves out the dummy of a computer without sound.
        extraConfig.pipewire.sink."context.objects" = [
          {
            factory = "adapter";
            args = {
              "factory.name" = "support.null-audio-sink";
              "node.name" = "speakers";
              "node.description" = "Speakers";
              "media.class" = "Audio/Sink";
              "audio.position" = "FL,FR";
            };
          }
        ];
      };
      users.users.alice = {
        isNormalUser = true;
        uid = 1000;
        password = "alice";
      };
      services.greetd = {
        enable = true;
        settings = rec {
          initial_session = {
            command = "sway";
            user = "alice";
          };
          default_session = initial_session;
        };
      };
      virtualisation = {
        cores = 2;
        memorySize = 2048;
        qemu.options = [ "-vga none -device virtio-gpu-pci,xres=1280,yres=800" ];
      };
    };

  testScript = ''
    from datetime import timedelta

    from PIL import Image

    file = "/home/alice/.config/linux-island/config.toml"


    def alice(command):
        return machine.succeed(f"systemd-run --user --machine=alice@ --quiet --collect --pipe --wait /run/current-system/sw/bin/bash -lc '{command}'")


    def size(name):
        """Black pixels in the middle of the upper edge."""
        machine.screenshot(name)
        with Image.open(machine.out_dir / f"{name}.png") as image:
            part = image.convert("L").crop((340, 0, 940, 300))
            return sum(part.histogram()[:12])


    def grows(name, least):
        def check(_):
            found = size(name)
            machine.log(f"{name}: {found} black pixels")
            return found > least

        retry(check, timeout=timedelta(seconds=60))


    machine.wait_for_file("/run/user/1000/bus")

    with subtest("is on the screen and answers"):
        machine.wait_until_succeeds("ls /run/user/1000/linux-island.*.sock", timeout=timedelta(seconds=60))
        grows("closed", 800)
        alice("linux-island msg open")
        grows("open", 10000)
        alice("linux-island msg close")

    with subtest("the settings are those of NixOS"):
        machine.succeed(f"grep 'peek_duration = 3' {file}")

    with subtest("changes the volume"):
        alice("wpctl set-volume @DEFAULT_AUDIO_SINK@ 0.5")
        alice("linux-island msg volume down 10")
        machine.wait_until_succeeds(
            "systemd-run --user --machine=alice@ --quiet --pipe --wait "
            "/run/current-system/sw/bin/wpctl get-volume @DEFAULT_AUDIO_SINK@ | grep 0.40",
            timeout=timedelta(seconds=20),
        )

    with subtest("its limits leave what it needs, and programs start without them"):
        machine.succeed("systemd-run --unit=web ${pkgs.python3}/bin/python3 -m http.server -d /etc/sway 8000")
        machine.wait_for_open_port(8000)
        alice("systemctl --user start probe")
        machine.wait_until_succeeds("grep 'NoNewPrivs:.*0' /tmp/opened", timeout=timedelta(seconds=20))
        machine.succeed("grep https://example.org /tmp/opened")

    with subtest("shows the introduction once, and the settings for a right click"):
        settings = "pgrep -u alice -f bin/linux-island-settings"
        machine.wait_until_succeeds(settings, timeout=timedelta(seconds=30))
        machine.sleep(5)
        machine.screenshot("introduction")
        # Not in the unit of the island, so not with its limits and its end.
        machine.fail("systemctl --user --machine=alice@ status linux-island | grep linux-island-settings")
        machine.succeed("pkill -u alice -f bin/linux-island-settings")
        machine.wait_until_fails(settings, timeout=timedelta(seconds=10))
        alice("mkdir -p ~/.local/state/linux-island; touch ~/.local/state/linux-island/introduction-seen")
        alice("wlrctl pointer move -2000 -2000; wlrctl pointer move 640 8; wlrctl pointer click right")
        machine.wait_until_succeeds(settings, timeout=timedelta(seconds=20))
        machine.sleep(5)
        machine.screenshot("settings")
        machine.succeed("pkill -u alice -f bin/linux-island-settings")

    with subtest("starts again"):
        before = machine.get_unit_property("linux-island.service", "MainPID", "alice")
        machine.succeed(f"kill -KILL {before}")
        machine.wait_until_succeeds(
            f"pid=$(systemctl --user --machine=alice@ show -P MainPID linux-island); [ $pid != 0 ] && [ $pid != {before} ]",
            timeout=timedelta(seconds=30),
        )
        machine.wait_until_succeeds(
            "systemctl --user --machine=alice@ is-active linux-island", timeout=timedelta(seconds=30)
        )
        machine.wait_until_succeeds("ls /run/user/1000/linux-island.*.sock", timeout=timedelta(seconds=60))

    with subtest("the editor of screenshots is found, and is no part of the island"):
        folder = "/run/user/1000/linux-island"
        alice(f"RUNTIME_DIRECTORY={folder} {folder}/linux-island-editor ${picture}")
        editor = "pgrep -u alice -f bin/linux-island-editor"
        machine.wait_until_succeeds(editor, timeout=timedelta(seconds=30))
        machine.fail("systemctl --user --machine=alice@ status linux-island | grep linux-island-editor")
        machine.sleep(5)
        machine.screenshot("editor")
        machine.succeed("pkill -u alice -f bin/linux-island-editor")

    def switch(name):
        machine.succeed(f"/run/booted-system/specialisation/{name}/bin/switch-to-configuration test")
        machine.succeed("systemctl --user --machine=alice@ daemon-reload")

    with subtest("without settings the file is that of the user"):
        machine.succeed(f"echo '# mine' > {file}.before-nixos")
        switch("lock")
        machine.succeed("systemctl --user --machine=alice@ restart linux-island")
        machine.wait_until_succeeds(f"grep mine {file}", timeout=timedelta(seconds=10))
        pid = machine.get_unit_property("linux-island.service", "MainPID", "alice")
        machine.succeed(f"grep 'NoNewPrivs:.*0' /proc/{pid}/status")

    with subtest("locks, and opens with the right password only"):
        lock = "systemctl --user --machine=alice@ is-active linux-island-lock"
        # The island has brought it along, and it holds up the sleep.
        machine.wait_until_succeeds("systemd-inhibit --list | grep swayidle", timeout=timedelta(seconds=10))
        machine.succeed("loginctl lock-sessions")
        machine.wait_until_succeeds(lock, timeout=timedelta(seconds=30))
        machine.sleep(2)
        machine.screenshot("locked")
        machine.send_chars("wrong\n")
        machine.sleep(5)
        machine.succeed(lock)
        machine.send_chars("alice\n")
        machine.wait_until_fails(lock, timeout=timedelta(seconds=30))
        machine.succeed("systemctl --user --machine=alice@ show -P Result linux-island-lock | grep success")

    with subtest("nothing is left when it is off"):
        switch("off")
        machine.fail("ls /etc/linux-island/config.toml || ls /etc/pam.d/linux-island")
        machine.fail("ls /etc/systemd/user/linux-island.service")
        machine.fail("ls /run/current-system/sw/bin/linux-island")
  '';
}
