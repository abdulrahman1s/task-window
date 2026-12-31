//! Choosing a program and killing it: Up or Down, Delete, then Enter for a normal
//! kill, which lets the program close properly, or F for a forced one.
//!
//! The choice is a program, not a row, as the rows change places every second.

use std::fs;
use std::io::{Error, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use super::helper;
use crate::load::{Kind, Program, group, is_compositor, stat};

pub const ESCAPE: u32 = 1;
const ENTER: u32 = 28;
const F: u32 = 33;
const UP: u32 = 103;
const DOWN: u32 = 108;
const DELETE: u32 = 111;

/// How long a program gets to close before the window calls it still running.
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Default)]
enum Step {
    #[default]
    Choosing,
    Asking,
    /// The descriptors stand for these processes also after their numbers are used again.
    Waiting {
        processes: Vec<OwnedFd>,
        since: Instant,
        forced: bool,
    },
    Failed(String),
}

#[derive(Default)]
pub struct Ending {
    chosen: Option<Program>,
    step: Step,
}

pub struct Note {
    pub text: String,
    pub alert: bool,
}

impl Ending {
    pub fn chosen(&self) -> Option<&Program> {
        self.chosen.as_ref()
    }

    /// Keeps up with helpers that the chosen program starts.
    pub fn refresh(&mut self, top: &[Program]) {
        if let Some(chosen) = &mut self.chosen
            && let Some(now) = top.iter().find(|program| program.is(chosen))
        {
            *chosen = now.clone();
        }
    }

    /// Returns whether the window should close.
    pub fn press(&mut self, key: u32, top: &[Program]) -> bool {
        match (key, &self.step) {
            (ESCAPE, Step::Asking) => self.step = Step::Choosing,
            (ESCAPE, _) => return true,
            (UP | DOWN, _) => self.choose(key == DOWN, top),
            (DELETE, Step::Waiting { processes, .. }) if have_ended(processes) => {}
            (DELETE, _)
                if self
                    .chosen
                    .as_ref()
                    .is_some_and(|chosen| chosen.kind != Kind::Kernel) =>
            {
                self.step = Step::Asking
            }
            (ENTER | F, Step::Asking) => {
                let force = key == F;
                if let Some(program) = &self.chosen {
                    self.step = match end(program, force) {
                        Ok(processes) => Step::Waiting {
                            processes,
                            since: Instant::now(),
                            forced: force,
                        },
                        Err(error) => Step::Failed(reason(&program.name, &error)),
                    };
                }
            }
            _ => {}
        }
        false
    }

    fn choose(&mut self, down: bool, top: &[Program]) {
        let same = |program: &Program| {
            self.chosen
                .as_ref()
                .is_some_and(|chosen| chosen.is(program))
        };
        let next = match top.iter().position(same) {
            Some(row) if down => (row + 1).min(top.len() - 1),
            Some(row) => row.saturating_sub(1),
            None if down => 0,
            None => top.len().saturating_sub(1),
        };
        self.chosen = top.get(next).cloned();
        self.step = Step::Choosing;
    }

    pub fn note(&self) -> Note {
        let note = |text: String, alert| Note { text, alert };
        let Some(Program {
            name,
            pid,
            kind,
            members,
            ..
        }) = &self.chosen
        else {
            return note(
                "Up or Down to choose a program · Esc to close".into(),
                false,
            );
        };
        match &self.step {
            Step::Choosing | Step::Asking if *kind == Kind::Kernel => note(
                format!("{name} is part of the kernel and cannot be killed"),
                false,
            ),
            Step::Choosing => note(format!("Delete to kill {name} · Esc to close"), false),
            Step::Asking if is_compositor(name) => note(
                format!(
                    "Kill {name} and the whole desktop? Enter: normal · F: force · Esc: cancel"
                ),
                true,
            ),
            Step::Asking => {
                let what = match (members.len(), kind) {
                    (_, Kind::System) => "a system service".into(),
                    (0 | 1, _) => pid.to_string(),
                    (count, _) => format!("{count} processes"),
                };
                note(
                    format!("Kill {name} ({what})? Enter: normal · F: force · Esc: cancel"),
                    true,
                )
            }
            Step::Waiting { processes, .. } if have_ended(processes) => {
                note(format!("{name} has ended"), false)
            }
            Step::Waiting { since, .. } if since.elapsed() < PATIENCE => {
                note(format!("Killing {name}…"), false)
            }
            Step::Waiting { forced: false, .. } => note(
                format!("{name} is still running · Delete, then F to force it"),
                true,
            ),
            // It waits for a disk or a driver; the kernel ends it afterwards.
            Step::Waiting { forced: true, .. } => {
                note(format!("{name} is stuck in the kernel"), true)
            }
            Step::Failed(reason) => note(reason.clone(), true),
        }
    }
}

fn reason(name: &str, error: &Error) -> String {
    match error.kind() {
        ErrorKind::PermissionDenied => {
            format!("{name} belongs to another user, and the kill helper is not running")
        }
        ErrorKind::NotFound => format!("{name} has already ended"),
        ErrorKind::ResourceBusy => {
            format!("{name} is paused and cannot close itself · Delete, then F to force it")
        }
        _ => format!("{name} could not be killed: {error}"),
    }
}

/// A descriptor for the process that has this number now.
#[allow(unsafe_code)]
pub fn open(pid: u32) -> Result<OwnedFd, Error> {
    // SAFETY: only numbers are passed, and the descriptor is new and checked.
    unsafe {
        let opened = libc::syscall(libc::SYS_pidfd_open, pid, 0);
        if opened < 0 {
            Err(gone(Error::last_os_error()))
        } else {
            Ok(OwnedFd::from_raw_fd(opened as i32))
        }
    }
}

fn gone(error: Error) -> Error {
    if error.raw_os_error() == Some(libc::ESRCH) {
        ErrorKind::NotFound.into()
    } else {
        error
    }
}

/// Returns the processes that got the signal.
fn end(program: &Program, force: bool) -> Result<Vec<OwnedFd>, Error> {
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    // The signal would wait, and close the program when it is next opened.
    if !force && is_paused(program.pid) {
        return Err(ErrorKind::ResourceBusy.into());
    }
    let mut processes = Vec::new();
    let mut failure = None;
    for member in program
        .members
        .iter()
        .filter(|member| force || member.closes)
    {
        match end_process(member.pid, member.started, signal) {
            Ok(process) => processes.push(process),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    match failure {
        Some(error) => Err(error),
        None if processes.is_empty() => Err(ErrorKind::NotFound.into()),
        None => Ok(processes),
    }
}

/// Whether its control group is frozen, as some setups do to browsers without a window.
fn is_paused(pid: u32) -> bool {
    let state = fs::read_to_string(format!("/proc/{pid}/cgroup")).and_then(|text| {
        fs::read_to_string(format!("/sys/fs/cgroup{}/cgroup.events", group(&text)))
    });
    state.is_ok_and(|state| state.lines().any(|line| line == "frozen 1"))
}

fn end_process(pid: u32, started: u64, signal: i32) -> Result<OwnedFd, Error> {
    let process = open(pid)?;
    // Its number may have gone to another process since the sample. Checked after
    // opening, so that the descriptor is certain to be the right one.
    let text = fs::read(format!("/proc/{pid}/stat")).map_err(gone)?;
    if stat(&String::from_utf8_lossy(&text)).is_none_or(|stat| stat.started != started) {
        return Err(ErrorKind::NotFound.into());
    }
    let sent = match helper::signal_process(&process, signal) {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            helper::send(helper::SOCKET, &process, signal)
        }
        result => result,
    };
    sent.map_err(gone)?;
    Ok(process)
}

/// The descriptor of a process can be read once it has ended.
#[allow(unsafe_code)]
fn have_ended(processes: &[OwnedFd]) -> bool {
    processes.iter().all(|process| {
        let mut polled = libc::pollfd {
            fd: process.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one structure, which outlives the call.
        unsafe { libc::poll(&raw mut polled, 1, 0) > 0 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::Member;
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Child, Command, Stdio};
    use std::thread::sleep;

    fn program(child: &Child) -> Program {
        let text = fs::read_to_string(format!("/proc/{}/stat", child.id())).unwrap();
        let started = stat(&text).unwrap().started;
        let members = vec![Member {
            pid: child.id(),
            started,
            closes: true,
        }];
        Program {
            pid: child.id(),
            started,
            name: "sleep".into(),
            members,
            ..Program::default()
        }
    }

    fn child() -> (Child, Program) {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let program = program(&child);
        (child, program)
    }

    #[test]
    fn follows_the_program() {
        let row = |pid| Program {
            pid,
            ..Program::default()
        };
        let mut ending = Ending::default();
        assert!(!ending.press(DELETE, &[row(1)]) && matches!(ending.step, Step::Choosing));
        ending.press(DOWN, &[row(1), row(2), row(3)]);
        ending.press(DOWN, &[row(1), row(2), row(3)]);
        assert_eq!(ending.chosen().unwrap().pid, 2);
        ending.press(DOWN, &[row(2), row(3), row(1)]);
        assert_eq!(ending.chosen().unwrap().pid, 3);
        ending.press(UP, &[]);
        assert!(ending.chosen().is_none());
        assert!(ending.press(ESCAPE, &[]));
    }

    #[test]
    fn asks_first() {
        let (mut child, program) = child();
        let top = [program];
        let mut ending = Ending::default();
        ending.press(DOWN, &top);
        ending.press(ENTER, &top);
        ending.press(DELETE, &top);
        assert!(!ending.press(ESCAPE, &top));
        ending.press(ENTER, &top);
        sleep(Duration::from_millis(50));
        assert!(
            child.try_wait().unwrap().is_none(),
            "ended without a confirmation"
        );
        ending.press(DELETE, &top);
        ending.press(ENTER, &top);
        assert!(!child.wait().unwrap().success());
        assert_eq!(ending.note().text, "sleep has ended");
    }

    #[test]
    fn forces() {
        let mut command = Command::new("sh");
        command.args(["-c", "trap '' TERM; echo; while :; do sleep 1; done"]);
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        // Until it ignores the normal signal.
        child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
        let top = [program(&child)];
        let mut ending = Ending::default();
        for key in [DOWN, F, DELETE, ENTER] {
            ending.press(key, &top);
        }
        sleep(Duration::from_millis(50));
        assert!(child.try_wait().unwrap().is_none());
        ending.press(DELETE, &top);
        ending.press(F, &top);
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn spares_a_reused_number() {
        let (mut child, mut program) = child();
        program.members[0].started += 1;
        assert_eq!(end(&program, true).unwrap_err().kind(), ErrorKind::NotFound);
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn ends_helpers_only_by_force() {
        let ((mut main, mut program), (mut helper, other)) = (child(), child());
        program.members.push(Member {
            closes: false,
            ..other.members[0].clone()
        });
        assert_eq!(end(&program, false).unwrap().len(), 1);
        main.wait().unwrap();
        assert!(helper.try_wait().unwrap().is_none());
        assert_eq!(end(&program, true).unwrap().len(), 1);
        assert_eq!(helper.wait().unwrap().signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn spares_the_kernel() {
        let mut ending = Ending::default();
        let top = [Program {
            kind: Kind::Kernel,
            name: "kswapd0".into(),
            ..Program::default()
        }];
        ending.press(DOWN, &top);
        ending.press(DELETE, &top);
        assert!(matches!(ending.step, Step::Choosing));
        assert_eq!(
            ending.note().text,
            "kswapd0 is part of the kernel and cannot be killed"
        );
    }
}
