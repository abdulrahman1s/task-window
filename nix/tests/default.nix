# Real key presses in a virtual machine with Sway. Every part has a machine of its
# own, so that they can run at the same time.
{ pkgs, module }:

let
  python = pkgs.lib.getExe pkgs.python3;

  # Keeps memory in use. With `stubborn` it ignores the normal signal.
  hog = pkgs.writeText "hog.py" ''
    import signal, sys, time

    if sys.argv[1] == "stubborn":
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
    memory = bytearray(int(sys.argv[2]) << 20)
    memory[::4096] = b"x" * len(memory[::4096])
    time.sleep(999)
  '';

  connect = pkgs.writeText "connect.py" ''
    import socket

    socket.socket(socket.AF_UNIX).connect("/run/task-window.sock")
  '';

  # Each worker is gone in milliseconds, far quicker than the samples.
  builder = pkgs.writeShellScript "builder" ''
    worker() { while :; do seq 300000 > /dev/null; done; }
    worker & worker & wait
  '';

  test =
    name:
    {
      script,
      config ? { },
    }:
    pkgs.testers.runNixOSTest {
      name = "task-window-${name}";
      nodes.machine = {
        imports = [
          module
          ./machine.nix
          config
        ];
      };
      testScript = ''
        import time


        def alive(unit):
            return machine.execute(f"systemctl is-active {unit}")[0] == 0


        def ended(unit):
            machine.wait_until_fails(f"systemctl is-active {unit}", timeout=15)


        def key(name, wait=0.4):
            machine.send_key(name)
            time.sleep(wait)


        def hog(unit, kind, size, user):
            machine.succeed(f"systemd-run --unit={unit} --uid={user} ${python} ${hog} {kind} {size}")
            time.sleep(2)


        def open_window():
            key("ctrl-alt-delete", 2)


        machine.wait_for_unit("multi-user.target")
        machine.wait_until_succeeds("pgrep -u alice -x task-window", timeout=60)
        time.sleep(3)
      ''
      + script;
    };

  # The load is in the first row, so the program in question is in the second.
  busy = ''
    machine.succeed("systemd-run --unit=load ${pkgs.lib.getExe pkgs.stress-ng} --cpu 4")


    def choose():
        key("down")
        key("down")


  '';
in
{
  protection = test "protection" {
    script = ''
      pid = machine.succeed("pgrep -u alice -x task-window").strip()
      status = machine.succeed(f"cat /proc/{pid}/status; chrt -p {pid}")
      print(status)
      figures = dict(line.split(":", 1) for line in status.splitlines() if ":" in line)
      size, locked = (int(figures[name].split()[0]) for name in ("VmSize", "VmLck"))
      assert locked > size * 0.95, "not all of it is locked in memory"
      assert "SCHED_RR" in status

      user = "/sys/fs/cgroup/user.slice"
      manager = f"{user}/user-1000.slice/user@1000.service"
      for group in [user, f"{user}/user-1000.slice", manager, f"{manager}/session.slice"]:
          assert machine.succeed(f"cat {group}/memory.min").strip() == str(576 << 20), group
      sway = machine.succeed(f"cat {manager}/*/sway.service/memory.min").strip()
      assert sway == str(512 << 20)
    '';
  };

  own = test "own" {
    script = busy + ''
      hog("polite", "polite", 400, "alice")
      open_window()
      choose()
      key("delete")
      key("esc", 1)
      assert alive("polite"), "killed without a confirmation"
      key("delete")
      key("ret")
      ended("polite")
      key("esc")

      hog("stubborn", "stubborn", 400, "alice")
      open_window()
      choose()
      key("delete")
      key("ret", 4)
      machine.screenshot("still-running")
      assert alive("stubborn")
      key("delete")
      key("f")
      ended("stubborn")
    '';
  };

  others = test "others" {
    script = busy + ''
      hog("rootish", "polite", 400, "root")
      open_window()
      choose()
      key("delete")
      machine.screenshot("system-service")
      key("ret")
      ended("rootish")
      key("esc")

      # A normal signal would wait in a frozen program until somebody opens it.
      hog("frozen", "polite", 400, "nobody")
      machine.succeed("systemctl freeze frozen")
      open_window()
      choose()
      key("delete")
      key("ret", 1)
      machine.screenshot("paused")
      machine.succeed("systemctl thaw frozen")
      time.sleep(2)
      assert alive("frozen"), "a signal was left behind"
      machine.succeed("systemctl freeze frozen")
      key("delete")
      key("f")
      ended("frozen")

      helper = machine.succeed("cat /proc/$(systemctl show -P MainPID task-window-helper)/status")
      assert "CapEff:\t0000000000000020" in helper, "more than CAP_KILL"
      connect = "systemd-run --quiet --uid=nobody --pipe --wait ${python} ${connect} 2>&1"
      assert "PermissionError" in machine.fail(connect)
      assert machine.succeed("systemctl show -P NRestarts task-window-helper").strip() == "0"
    '';
  };

  blame = test "blame" {
    script = ''
      machine.succeed("systemd-run --unit=builder --uid=alice -p Environment=PATH=/run/current-system/sw/bin ${builder}")
      time.sleep(4)
      rows = machine.succeed("task-window --list")
      print(rows)
      first = rows.splitlines()[0]
      assert "(builder)" in first
      assert float(first.split("%")[0]) > 25
    '';
  };

  # Example programs for docs/window.png: `nix build .#screenshot`.
  screenshot = test "screenshot" {
    config = {
      virtualisation = {
        cores = pkgs.lib.mkForce 8;
        memorySize = pkgs.lib.mkForce 4096;
      };
    };
    script = ''
      machine.succeed("mkdir -p /tmp/bin; for name in ghostty claude cargo rustc firefox blender; do ln -s ${pkgs.python3}/bin/python3 /tmp/bin/$name; done")
      machine.copy_from_host("${./scene.py}", "/tmp/scene.py")
      user = "systemd-run --machine=alice@ --user --quiet"
      machine.succeed("install -d -o alice /home/alice/my-project")
      machine.succeed(f"{user} --unit=app-ghostty-surface-1 --working-directory=/home/alice/my-project /tmp/bin/claude /tmp/scene.py claude")
      machine.succeed(f"{user} --unit=firefox /tmp/bin/firefox /tmp/scene.py firefox")
      machine.succeed(f"{user} --unit=blender /tmp/bin/blender /tmp/scene.py blender")
      machine.succeed(f"{user} --unit=ghostty /tmp/bin/ghostty /tmp/scene.py ghostty")
      machine.succeed("systemd-run --unit=nightly-backup ${pkgs.python3}/bin/python3 /tmp/scene.py backup")
      time.sleep(12)
      machine.send_key("ctrl-alt-delete")
      time.sleep(4)
      for name in ["down", "delete"]:
          key(name, 1.5)
      machine.succeed("XDG_RUNTIME_DIR=/run/user/1000 WAYLAND_DISPLAY=wayland-1 ${pkgs.lib.getExe pkgs.grim} /tmp/window.png")
      machine.copy_from_machine("/tmp/window.png")
    '';
  };
}
