use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub(crate) struct WakeFd {
    fd: OwnedFd,
    signaled: AtomicBool,
}

impl WakeFd {
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC) returns a valid fd or -1.
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd was just created and is owned exclusively by this struct.
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            signaled: AtomicBool::new(false),
        })
    }

    pub(crate) fn wake(&self) {
        self.signaled.store(true, Ordering::Release);
        let value: u64 = 1;
        // SAFETY: valid eventfd and 8-byte buffer.
        let _ = unsafe {
            libc::write(
                self.fd.as_raw_fd(),
                (&value as *const u64).cast(),
                std::mem::size_of::<u64>(),
            )
        };
    }

    pub(crate) fn take_signaled(&self) -> bool {
        self.signaled.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn drain(&self) {
        self.signaled.store(false, Ordering::Release);
        let mut value: u64 = 0;
        // SAFETY: valid non-blocking eventfd and 8-byte buffer.
        let _ = unsafe {
            libc::read(
                self.fd.as_raw_fd(),
                (&mut value as *mut u64).cast(),
                std::mem::size_of::<u64>(),
            )
        };
    }

    pub(crate) fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

pub(crate) enum PollReady {
    Socket,
    Wake,
    Timeout,
}

pub(crate) fn poll_socket_or_wake(socket_fd: RawFd, wake_fd: RawFd, timeout_ms: i32) -> PollReady {
    let mut fds = [
        libc::pollfd {
            fd: socket_fd,
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: wake_fd,
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    loop {
        // SAFETY: fds points to a valid 2-element pollfd array.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return PollReady::Socket;
        }
        if ready == 0 {
            return PollReady::Timeout;
        }
        if fds[1].revents != 0 {
            return PollReady::Wake;
        }
        if fds[0].revents != 0 {
            return PollReady::Socket;
        }
        return PollReady::Timeout;
    }
}

/// Applies the same wall-clock deadline to every underlying setup read and write.
#[derive(Debug)]
pub(crate) struct ConnectionStream {
    socket: TcpStream,
    deadline: Option<Instant>,
    read_poll: Option<Duration>,
}

impl ConnectionStream {
    pub(super) fn new(socket: TcpStream, setup_deadline: Instant) -> Self {
        Self {
            socket,
            deadline: Some(setup_deadline),
            read_poll: None,
        }
    }

    pub(crate) fn socket(&self) -> &TcpStream {
        &self.socket
    }

    pub(super) fn start_pairing(&mut self, deadline: Instant) {
        self.deadline = Some(deadline);
        // The loop still needs to check local approval when the peer is quiet.
        self.read_poll = Some(Duration::from_secs(2));
    }

    pub(super) fn finish_setup(&mut self) -> io::Result<()> {
        // OpenSSL may already have the first frame buffered. Check the
        // deadline even if it did not need to read from the socket again.
        self.remaining_time()?;
        self.socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        self.socket
            .set_write_timeout(Some(Duration::from_secs(5)))?;
        self.deadline = None;
        self.read_poll = None;
        Ok(())
    }

    pub(super) fn remaining_time(&self) -> io::Result<Option<Duration>> {
        self.deadline
            .map(|deadline| {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    Err(io::ErrorKind::TimedOut.into())
                } else {
                    Ok(remaining)
                }
            })
            .transpose()
    }
}

impl Read for ConnectionStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Some(remaining) = self.remaining_time()? {
            self.socket.set_read_timeout(Some(
                self.read_poll.map_or(remaining, |poll| poll.min(remaining)),
            ))?;
        }
        self.socket.read(buffer)
    }
}

impl Write for ConnectionStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if let Some(remaining) = self.remaining_time()? {
            self.socket
                .set_write_timeout(Some(remaining.min(Duration::from_secs(5))))?;
        }
        self.socket.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_reads_stop_at_the_absolute_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let deadline = Instant::now() + Duration::from_millis(50);
        let mut stream = ConnectionStream::new(client, deadline);
        stream.start_pairing(deadline);
        let started = Instant::now();
        assert!(stream.read(&mut [0; 1]).is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(
            stream.remaining_time().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn expired_setup_cannot_finish_or_use_a_ready_socket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.write_all(b"hello").unwrap();

        let mut stream = ConnectionStream::new(client, Instant::now());
        assert_eq!(
            stream.read(&mut [0; 5]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            stream.write(b"hello").unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            stream.finish_setup().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
}
