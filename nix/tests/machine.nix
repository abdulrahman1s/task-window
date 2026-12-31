# A desktop with Sway for one user, started the way its manual recommends.
{ lib, pkgs, ... }:

let
  config = pkgs.writeText "sway.conf" ''
    bindsym Ctrl+Mod1+Delete exec task-window --toggle
    output * scale 2
    output * bg #4c566a solid_color
    seat * hide_cursor 100
    xwayland disable
    exec systemctl --user import-environment WAYLAND_DISPLAY && systemctl --user start sway-session.target
  '';
in
{
  programs.task-window = {
    enable = true;
    compositor.service = "sway";
    killHelper.user = "alice";
  };

  virtualisation = {
    cores = 2;
    memorySize = 2048;
    qemu.options = [ "-vga none -device virtio-gpu-pci" ];
  };
  hardware.graphics.enable = true;
  programs.sway.enable = true;

  users.users.alice = {
    isNormalUser = true;
    uid = 1000;
  };
  services.getty.autologinUser = "alice";
  programs.bash.loginShellInit = ''
    [ "$(tty)" != /dev/tty1 ] || systemctl --user start sway
  '';

  systemd.user.services.sway = {
    path = lib.mkForce [ "/run/current-system/sw" ];
    environment.WLR_RENDERER = "pixman";
    serviceConfig.ExecStart = "${lib.getExe pkgs.sway-unwrapped} -c ${config}";
    serviceConfig.Slice = "session.slice";
  };
  systemd.user.targets.sway-session = {
    bindsTo = [ "graphical-session.target" ];
    wants = [ "graphical-session-pre.target" ];
    after = [ "graphical-session-pre.target" ];
  };
}
