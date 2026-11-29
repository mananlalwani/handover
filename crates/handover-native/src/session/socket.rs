use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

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
