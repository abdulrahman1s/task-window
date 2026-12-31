//! Shows the five programs that use the most CPU time or memory, also when the
//! computer is overloaded, and can kill them.
//!
//! It is always running and keeps itself in memory as a whole, so opening the
//! window starts no program and reads nothing from the disk. A message to its
//! socket opens the window: `task-window --toggle` sends one, and so does niri
//! itself with nix/niri-wake-socket.patch.

mod app;
mod error;
mod kill;
mod load;
mod ui;

use std::process::ExitCode;

use crate::error::{Error, Result};

const HELP: &str = "\
Usage: task-window [OPTION]

Without an option it waits in the background for --toggle.

  --toggle   Open or close the window
  --list     Print the programs that use the most, without a window
  --time     Wait like without an option, and print how long opening takes
  --helper   Kill programs of other users for the window (started by systemd)
  --version  Print the version
  --help     Print this";

fn main() -> ExitCode {
    match run(std::env::args().nth(1).as_deref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("task-window: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(option: Option<&str>) -> Result<()> {
    match option {
        None => app::run(false),
        Some("--time") => app::run(true),
        Some("--toggle") => app::toggle(),
        Some("--list") => app::list(),
        Some("--helper") => {
            app::stay_in_memory();
            Ok(kill::serve()?)
        }
        Some("--version") => {
            println!("task-window {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some(other) => Err(Error::Option(other.to_owned())),
    }
}
