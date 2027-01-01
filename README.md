# Task Window

**A task manager on Ctrl+Alt+Delete that opens however busy your computer is.**

It shows the five programs that use the most CPU time or memory, names the one that
is really to blame, and can kill it. For Wayland on NixOS, on x86 and ARM.

![The window: cargo, started by claude in a Ghostty tab, uses 59% of the CPU](docs/window.png)

<sub>Example programs, from `make screenshot`.</sub>

## Why it always opens

A task manager is needed most when nothing else starts anymore. This one:

- **Is already running.** The key only sends it a message. No program starts.
- **Stays in memory as a whole**, about 13 MB with its font. It needs neither the disk
  nor the graphics card, and cannot be moved to swap.
- **Goes first on the CPU**, with realtime priority.
- **Measures in a second thread**, so a slow answer from the kernel never blocks the keys.

In a virtual machine at 100% CPU, 98% memory and 95% swap, it opened in 13 to 37 ms.

It cannot appear when the compositor, the graphics driver or the kernel itself hangs.

## Who is to blame

Lists of processes often point at the wrong one. This one looks further:

| | |
| --- | --- |
| **Programs in terminals** | Shows `cargo`, where it runs and who started it, not the terminal or the shell. |
| **Terminals that are busy drawing** | A program that prints a lot keeps the terminal busy. With [Ghostty](https://ghostty.org), that time counts for the program that prints. |
| **Programs with many processes** | A browser is one row, and memory that its processes share counts once. |
| **Compilers that last milliseconds** | Their time counts for the program that runs them. |

What a program costs the compositor is not known, so that stays with the compositor.

## Keys

| | |
| --- | --- |
| <kbd>↑</kbd> <kbd>↓</kbd> | Choose a program. The choice follows it when the rows change places. |
| <kbd>Delete</kbd> | Ask to kill it, then: |
| <kbd>Enter</kbd> | Normal: the program can save and close. |
| <kbd>F</kbd> | Force: it ends at once, with all of its processes. |
| <kbd>Esc</kbd> | Cancel, or close the window. |

## Install

**1. Add the module to `flake.nix`:**

```nix
{
  inputs.task-window = {
    url = "github:abdulrahman1s/task-window";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { nixpkgs, task-window, ... }: {
    nixosConfigurations.my-pc = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux"; # or "aarch64-linux"
      modules = [ task-window.nixosModules.default ./configuration.nix ];
    };
  };
}
```

**2. Turn it on:**

```nix
programs.task-window = {
  enable = true;
  compositor.service = "niri"; # protects its memory too, as it draws the window
  killHelper.user = "alice";   # may also kill system services, see below
};
```

**3. Bind a key** in your compositor:

```kdl
// niri
Ctrl+Alt+Delete allow-inhibiting=false repeat=false { spawn "task-window" "--toggle"; }
```

```
# Sway
bindsym Ctrl+Mod1+Delete exec task-window --toggle

# Hyprland
bind = CTRL ALT, Delete, exec, task-window --toggle
```

Rebuild, then log out and in again.

It needs a compositor with `wlr-layer-shell`, `fractional-scale` and `viewporter`, which
GNOME does not have. It is used with niri and tested with Sway. `graphical-session.target`
has to be started by your session, and `WAYLAND_DISPLAY` known to systemd: `niri-session`
does both, and so does [UWSM](https://github.com/Vladimir-csp/uwsm) for others.

### niri: open it without starting anything

The bindings above still start a tiny program that sends the message. With a patch, niri
sends it itself:

```nix
programs.niri.package = pkgs.niri.overrideAttrs (old: {
  patches = (old.patches or [ ]) ++ [ inputs.task-window.lib.niriPatch ];
});
```

```kdl
Ctrl+Alt+Delete allow-inhibiting=false repeat=false { spawn "socket:task-window"; }
```

Your computer then compiles niri itself, as no binary cache has it. The patch is for
niri 26.12 or newer; for 26.04, take the one of v0.1.0.

## Options

All below `programs.task-window`.

| Option | Default | |
| --- | --- | --- |
| `enable` | `false` | |
| `package` | from this flake | |
| `target` | `"graphical-session.target"` | User unit that it starts and stops with |
| `slice` | `"session.slice"` | User slice that it runs in |
| `realtime` | `true` | Go before all normal programs on the CPU |
| `compositor.service` | `null` | User service of the compositor, whose memory is protected too |
| `compositor.memory` | `512` | How much of it, in MiB |
| `killHelper.user` | `null` | Who may kill programs of other users |

## The kill helper

The window runs as you, so on its own it can only kill your programs. With
`killHelper.user`, a small service does it for the rest, such as system services.

- Its only privilege is sending signals (`CAP_KILL`). It has no network, no access to
  your files, and accepts only the normal and the forced kill.
- Only the user you name can open its socket. But **every program that runs as that user**
  outside a sandbox can, and could so stop a system service. It cannot read or change
  anything that way.

## Command line

```console
$ task-window --list      # the same rows, in the terminal
$ task-window --toggle    # open or close the window
$ task-window --help
```

The [releases](https://github.com/abdulrahman1s/task-window/releases) have the program for
other distributions, for x86_64 and ARM (aarch64), without any dependencies. There you set up the service, its limits
and the helper yourself; [module.nix](nix/module.nix) shows how.

## Development

```console
$ nix develop
$ make test lint     # quick
$ make check         # also in virtual machines, with real key presses
$ make screenshot    # docs/window.png
```

| | |
| --- | --- |
| [src/load](src/load) | Reads `/proc` and finds who is to blame |
| [src/ui](src/ui) | The window, drawn without the graphics card |
| [src/kill](src/kill) | Choosing and killing, and the helper |
| [nix/tests](nix/tests) | Tests in virtual machines |

The virtual machines are tested on x86_64 only, as GitHub has none for ARM. There the
program is built and its unit tests run.

Commits follow [Conventional Commits](https://www.conventionalcommits.org): a `feat:` or
`fix:` on `main` becomes a release once all tests pass.

## License

[MIT](LICENSE). The program contains the font
[Noto Sans](https://github.com/notofonts/latin-greek-cyrillic), under the
[SIL Open Font License 1.1](https://openfontlicense.org).
