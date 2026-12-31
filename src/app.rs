//! The event loop. The figures come from a second thread, so that a slow answer
//! from the kernel delays only them.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use wayland_client::{Connection, backend::WaylandError};

use crate::error::{Error, Result};
use crate::kill::Ending;
use crate::load::{Sample, Sampler};
use crate::ui::Window;

/// While the window is open, and while it is not. The latter is what the first
/// picture shows the load of.
const OPEN: Duration = Duration::from_secs(1);
const CLOSED: Duration = Duration::from_secs(10);
/// After opening: long enough for a meaningful CPU load.
const FIRST: Duration = Duration::from_millis(300);
/// Figures older than this are marked as such.
const LATE: Duration = Duration::from_secs(3);

fn socket_path() -> Result<PathBuf> {
    let directory = std::env::var_os("XDG_RUNTIME_DIR").ok_or(Error::NoRuntimeDirectory)?;
    Ok(PathBuf::from(directory).join("task-window.sock"))
}

/// Opens or closes the window of the running program.
pub fn toggle() -> Result<()> {
    UnixDatagram::unbound()?.send_to(b"toggle", socket_path()?)?;
    Ok(())
}

/// Prints the rows of the window, after watching for two seconds.
pub fn list() -> Result<()> {
    let mut sampler = Sampler::default();
    sampler.sample();
    thread::sleep(Duration::from_secs(2));
    let begun = Instant::now();
    let sample = sampler.sample().ok_or(Error::NoFigures)?;
    let took = begun.elapsed();
    for program in &sample.top {
        let (cpu, memory) = (program.cpu * 100.0, program.memory >> 20);
        println!(
            "{cpu:5.1}% {memory:6} MB  {} ({}) {} {:?}, {} processes",
            program.name,
            program.place,
            program.pid,
            program.kind,
            program.members.len()
        );
    }
    println!("measured in {:.1} ms", took.as_secs_f64() * 1000.0);
    Ok(())
}

/// With `timed` it prints how long the window took to appear.
pub fn run(timed: bool) -> Result<()> {
    let connection = Connection::connect_to_env()?;
    let (mut window, mut queue) = Window::new(&connection)?;
    let path = socket_path()?;
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let socket = UnixDatagram::bind(&path)?;
    socket.set_nonblocking(true)?;

    let mut sampler = Sampler::default();
    let mut sample = sampler.sample();
    window.rehearse(sample.as_ref());
    let (states, state) = channel();
    let (samples, fresh) = channel();
    let (mut woken, waker) = UnixStream::pair()?;
    woken.set_nonblocking(true)?;
    // A small stack, as all of it is kept in memory.
    thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || keep_sampling(sampler, &state, &samples, waker))?;
    stay_in_memory();

    let mut asked = Instant::now();
    // What the thread knows.
    let mut told = false;
    let mut ending = Ending::default();
    loop {
        queue.dispatch_pending(&mut window)?;
        for key in std::mem::take(&mut window.keys) {
            let top = sample.as_ref().map_or(&[][..], |sample| &sample.top);
            if ending.press(key, top) {
                window.close();
                break;
            }
            window.stale = true;
        }
        if told != window.is_open() {
            told = window.is_open();
            states.send(told).map_err(|_| Error::NoFigures)?;
            ending = Ending::default();
        }
        let age = sample
            .as_ref()
            .map(|sample| sample.taken.elapsed())
            .filter(|age| *age > LATE);
        window.stale |= age.is_some() && window.is_open() && asked.elapsed() > LATE;
        window.draw(
            sample.as_ref(),
            &ending,
            age.filter(|_| asked.elapsed() > LATE),
        );
        if std::mem::take(&mut window.presented) && timed {
            println!("{:.1} ms", asked.elapsed().as_secs_f64() * 1000.0);
        }

        match queue.flush() {
            // The compositor does not read at the moment; try again after the next event.
            Err(WaylandError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {}
            result => result?,
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let wait = if window.is_open() {
            OPEN
        } else {
            Duration::MAX
        };
        let ready = poll(
            [
                guard.connection_fd().as_raw_fd(),
                socket.as_raw_fd(),
                woken.as_raw_fd(),
            ],
            wait,
        )?;
        if ready[0] {
            match guard.read() {
                Err(WaylandError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {}
                result => drop(result?),
            }
        } else {
            drop(guard);
        }

        queue.dispatch_pending(&mut window)?;
        if ready[1] {
            let mut message = [0; 16];
            while socket.recv(&mut message).is_ok() {
                if window.is_open() {
                    window.close();
                } else {
                    asked = Instant::now();
                    window.open();
                }
            }
        }
        if ready[2] {
            while woken.read(&mut [0; 16]).is_ok_and(|length| length > 0) {}
            for new in fresh.try_iter() {
                ending.refresh(&new.top);
                sample = Some(new);
                window.stale = true;
            }
        }
    }
}

/// Sends samples, more of them while the window is open.
fn keep_sampling(
    mut sampler: Sampler,
    open: &Receiver<bool>,
    samples: &Sender<Sample>,
    mut waker: UnixStream,
) {
    let mut wait = CLOSED;
    let mut is_open = false;
    loop {
        match open.recv_timeout(wait) {
            Ok(now) => {
                is_open = now;
                wait = if now { FIRST } else { CLOSED };
                continue;
            }
            Err(RecvTimeoutError::Timeout) => wait = if is_open { OPEN } else { CLOSED },
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if let Some(sample) = sampler.sample()
            && (samples.send(sample).is_err() || waker.write_all(&[0]).is_err())
        {
            return;
        }
    }
}

/// The program, its libraries, its data and everything it asks for later.
#[allow(unsafe_code)]
pub fn stay_in_memory() {
    // SAFETY: takes no pointers.
    if unsafe { libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE) } != 0 {
        let error = std::io::Error::last_os_error();
        eprintln!("Parts of the program may be moved out of memory: {error}");
    }
}

/// Waits until one of them can be read.
#[allow(unsafe_code)]
fn poll(descriptors: [i32; 3], wait: Duration) -> std::io::Result<[bool; 3]> {
    let mut polled = descriptors.map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let wait = i32::try_from(wait.as_millis()).unwrap_or(-1);
    // SAFETY: the pointer and the length describe `polled`, which outlives the call.
    let result = unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, wait) };
    if result < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(polled.map(|one| result > 0 && one.revents != 0))
}
