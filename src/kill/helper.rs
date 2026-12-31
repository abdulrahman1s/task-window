//! Kills processes of other users, such as system services.
//!
//! The window runs as the desktop user, who may not do that. So a second copy of
//! this program (`--helper`) runs as a system service that has this one privilege.
//! It gets a process as a descriptor, never as a number, so it cannot hit another
//! one by mistake. systemd makes the socket, which only the desktop user may open.

use std::io::{Error, ErrorKind, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

pub const SOCKET: &str = "/run/task-window.sock";
/// Neither side may keep the other waiting.
const TIMEOUT: Duration = Duration::from_millis(500);
// The lengths in it are `as _`, since C libraries disagree on their type.
/// Room for the header and one descriptor, aligned like the header.
type Extra = [u64; 4];

/// Asks the helper to send the signal.
pub fn send(socket: &str, process: &OwnedFd, signal: i32) -> Result<(), Error> {
    // Without the helper it is what it was before: not permitted.
    let stream = UnixStream::connect(socket).map_err(|_| ErrorKind::PermissionDenied)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    pass(&stream, process, signal as u8)?;
    let mut answer = [0; 4];
    (&stream).read_exact(&mut answer)?;
    match i32::from_ne_bytes(answer) {
        0 => Ok(()),
        error => Err(Error::from_raw_os_error(error)),
    }
}

/// Runs forever, with the socket that systemd passes as the first descriptor.
#[allow(unsafe_code)]
pub fn serve() -> Result<(), Error> {
    if std::env::var("LISTEN_FDS").as_deref() != Ok("1") {
        return Err(Error::other(
            "Only systemd can start the helper, with a socket",
        ));
    }
    // SAFETY: by the protocol of systemd this descriptor is open and ours.
    let listener = unsafe { UnixListener::from_raw_fd(3) };
    loop {
        let (stream, _) = listener.accept()?;
        if let Err(error) = answer(&stream) {
            eprintln!("{error}");
        }
    }
}

fn answer(mut stream: &UnixStream) -> Result<(), Error> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let (process, signal) = receive(stream)?;
    let signal = i32::from(signal);
    let result = if [libc::SIGTERM, libc::SIGKILL].contains(&signal) {
        signal_process(&process, signal)
    } else {
        Err(Error::from_raw_os_error(libc::EINVAL))
    };
    let code = result
        .err()
        .map_or(0, |error| error.raw_os_error().unwrap_or(libc::EIO));
    stream.write_all(&code.to_ne_bytes())
}

#[allow(unsafe_code)]
pub fn signal_process(process: &OwnedFd, signal: i32) -> Result<(), Error> {
    // SAFETY: the descriptor is open, and the kernel accepts no details (null).
    let sent = unsafe {
        let nothing = std::ptr::null::<libc::siginfo_t>();
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            process.as_raw_fd(),
            signal,
            nothing,
            0,
        )
    };
    if sent < 0 {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}

#[allow(unsafe_code)]
fn pass(stream: &UnixStream, process: &OwnedFd, mut byte: u8) -> Result<(), Error> {
    let mut extra: Extra = [0; 4];
    let mut part = libc::iovec {
        iov_base: (&raw mut byte).cast(),
        iov_len: 1,
    };
    // SAFETY: the message points to locals that outlive the call, and `Extra` has
    // room for one header with one descriptor.
    let sent = unsafe {
        let mut message: libc::msghdr = zeroed();
        message.msg_iov = &raw mut part;
        message.msg_iovlen = 1;
        message.msg_control = extra.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(size_of::<i32>() as u32) as _;
        let header = libc::CMSG_FIRSTHDR(&raw const message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(size_of::<i32>() as u32) as _;
        libc::CMSG_DATA(header)
            .cast::<i32>()
            .write_unaligned(process.as_raw_fd());
        libc::sendmsg(stream.as_raw_fd(), &raw const message, libc::MSG_NOSIGNAL)
    };
    if sent < 0 {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}

#[allow(unsafe_code)]
fn receive(stream: &UnixStream) -> Result<(OwnedFd, u8), Error> {
    let mut extra: Extra = [0; 4];
    let mut byte = 0_u8;
    let mut part = libc::iovec {
        iov_base: (&raw mut byte).cast(),
        iov_len: 1,
    };
    // SAFETY: as above. The kernel closes descriptors that do not fit, and one
    // that it did pass on is new and belongs to nobody else.
    unsafe {
        let mut message: libc::msghdr = zeroed();
        message.msg_iov = &raw mut part;
        message.msg_iovlen = 1;
        message.msg_control = extra.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_LEN(size_of::<i32>() as u32) as _;
        let length = libc::recvmsg(stream.as_raw_fd(), &raw mut message, libc::MSG_CMSG_CLOEXEC);
        if length < 0 {
            return Err(Error::last_os_error());
        }
        let header = libc::CMSG_FIRSTHDR(&raw const message);
        if length != 1
            || header.is_null()
            || (*header).cmsg_level != libc::SOL_SOCKET
            || (*header).cmsg_type != libc::SCM_RIGHTS
            || (*header).cmsg_len != libc::CMSG_LEN(size_of::<i32>() as u32) as _
        {
            return Err(Error::other("A request without a process"));
        }
        let descriptor = libc::CMSG_DATA(header).cast::<i32>().read_unaligned();
        Ok((OwnedFd::from_raw_fd(descriptor), byte))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    #[test]
    fn kills_what_it_is_given() {
        let path = std::env::temp_dir().join(format!("task-window-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                answer(&listener.accept().unwrap().0).unwrap();
            }
            // One without a descriptor.
            assert!(answer(&listener.accept().unwrap().0).is_err());
        });
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let process = crate::kill::ending::open(child.id()).unwrap();
        let socket = path.to_str().unwrap();
        assert_eq!(
            send(socket, &process, libc::SIGSTOP)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EINVAL)
        );
        send(socket, &process, libc::SIGKILL).unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
        UnixStream::connect(&path).unwrap().write_all(&[9]).unwrap();
        server.join().unwrap();
        std::fs::remove_file(&path).unwrap();
        let error = send(socket, &process, libc::SIGKILL).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    }
}
