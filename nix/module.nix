{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  inherit (lib) mkOption types;
  cfg = config.programs.task-window;

  realtime = lib.optionalAttrs cfg.realtime {
    CPUSchedulingPolicy = "rr";
    CPUSchedulingPriority = 1;
  };

  ownMemory = 64;
  compositorMemory = if cfg.compositor.service == null then 0 else cfg.compositor.memory;
  # The kernel counts a guarantee only if every group above grants it too.
  protected.MemoryMin = "${toString (ownMemory + compositorMemory)}M";
in
{
  options.programs.task-window = {
    enable = lib.mkEnableOption "the window with the programs that use the most CPU time or memory";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "task-window.packages.\${system}.default";
      description = "The package to use.";
    };

    target = mkOption {
      type = types.str;
      default = "graphical-session.target";
      example = "niri.service";
      description = "User unit that it starts and stops with. The compositor has to be ready by then.";
    };

    slice = mkOption {
      type = types.str;
      default = "session.slice";
      description = "User slice that it runs in.";
    };

    realtime = mkOption {
      type = types.bool;
      default = true;
      description = ''
        Whether it goes before all normal programs on the CPU. It needs a few
        milliseconds each second while the window is open.
      '';
    };

    compositor = {
      service = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "niri";
        description = ''
          User service of the compositor, without `.service`. The compositor draws
          the window, so its memory gets protected as well. `null` leaves it alone.
        '';
      };
      memory = mkOption {
        type = types.ints.positive;
        default = 512;
        description = "How much memory the compositor always keeps, in MiB.";
      };
    };

    killHelper.user = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "alice";
      description = ''
        User who may also kill programs of other users, such as system services.
        A small service with only this privilege does it. Every program that runs
        as this user, outside a sandbox, can ask it too. `null` turns it off.
      '';
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        environment.systemPackages = [ cfg.package ];

        systemd.user.services.task-window = {
          description = "Window with the busiest programs";
          wantedBy = [ cfg.target ];
          after = [ cfg.target ];
          partOf = [ cfg.target ];
          unitConfig.StartLimitIntervalSec = 0;
          serviceConfig = realtime // {
            ExecStart = lib.getExe cfg.package;
            Restart = "always";
            RestartSec = 1;
            Slice = cfg.slice;
            LimitMEMLOCK = "64M";
            MemoryMin = "${toString ownMemory}M";
          };
          # One heap for both threads: a second one reserves 64 MB, which counts as locked.
          environment.MALLOC_ARENA_MAX = "1";
        };

        systemd.user.slices.${lib.removeSuffix ".slice" cfg.slice}.sliceConfig = protected;
        systemd.slices.user.sliceConfig = protected;
        systemd.units."user-.slice" = {
          overrideStrategy = "asDropin";
          text = ''
            [Slice]
            MemoryMin=${protected.MemoryMin}
          '';
        };
        # User services cannot get more than the user manager has.
        systemd.services."user@".serviceConfig =
          protected
          // {
            LimitMEMLOCK = "64M";
          }
          // lib.optionalAttrs cfg.realtime { LimitRTPRIO = lib.mkDefault 1; };
      }

      (lib.mkIf (cfg.compositor.service != null) {
        systemd.user.services.${cfg.compositor.service}.serviceConfig.MemoryMin =
          "${toString compositorMemory}M";
      })

      (lib.mkIf (cfg.killHelper.user != null) {
        assertions = [
          {
            assertion = config.users.users ? ${cfg.killHelper.user};
            message = "programs.task-window.killHelper.user: there is no user ${cfg.killHelper.user}";
          }
        ];

        systemd.sockets.task-window-helper = {
          description = "Kill programs of other users for task-window";
          wantedBy = [ "sockets.target" ];
          listenStreams = [ "/run/task-window.sock" ];
          socketConfig = {
            SocketUser = cfg.killHelper.user;
            SocketMode = "0600";
          };
        };
        systemd.services.task-window-helper = {
          description = "Kill programs of other users for task-window";
          # Not only when asked: starting it could take long on a busy computer.
          wantedBy = [ "multi-user.target" ];
          requires = [ "task-window-helper.socket" ];
          after = [ "task-window-helper.socket" ];
          unitConfig.StartLimitIntervalSec = 0;
          serviceConfig = realtime // {
            ExecStart = "${lib.getExe cfg.package} --helper";
            Restart = "always";
            RestartSec = 1;
            LimitMEMLOCK = "64M";
            OOMScoreAdjust = -1000;

            DynamicUser = true;
            AmbientCapabilities = "CAP_KILL";
            CapabilityBoundingSet = "CAP_KILL";
            NoNewPrivileges = true;
            ProtectSystem = "strict";
            ProtectHome = true;
            PrivateDevices = true;
            PrivateNetwork = true;
            ProtectKernelTunables = true;
            ProtectKernelModules = true;
            ProtectKernelLogs = true;
            ProtectControlGroups = true;
            ProtectClock = true;
            ProtectHostname = true;
            RestrictAddressFamilies = "AF_UNIX";
            RestrictNamespaces = true;
            LockPersonality = true;
            MemoryDenyWriteExecute = true;
            SystemCallArchitectures = "native";
            SystemCallFilter = [
              "@system-service"
              "pidfd_send_signal"
            ];
          };
        };
      })
    ]
  );
}
