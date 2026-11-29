use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// Applies the same wall-clock deadline to every underlying setup read and write.
#[derive(Debug)]
pub(crate) struct ConnectionStream {
    socket: TcpStream,
    setup_deadline: Option<Instant>,
}

impl ConnectionStream {
    pub(super) fn new(socket: TcpStream, setup_deadline: Instant) -> Self {
        Self {
            socket,
            setup_deadline: Some(setup_deadline),
        }
    }

    pub(crate) fn socket(&self) -> &TcpStream {
        &self.socket
    }

    pub(super) fn finish_setup(&mut self) -> io::Result<()> {
        // OpenSSL may already have the first frame buffered. Check the
        // deadline even if it did not need to read from the socket again.
        self.remaining_setup_time()?;
        self.socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        self.socket
            .set_write_timeout(Some(Duration::from_secs(5)))?;
        self.setup_deadline = None;
        Ok(())
    }

    fn remaining_setup_time(&self) -> io::Result<Option<Duration>> {
        self.setup_deadline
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
        if let Some(remaining) = self.remaining_setup_time()? {
            self.socket.set_read_timeout(Some(remaining))?;
        }
        self.socket.read(buffer)
    }
}

impl Write for ConnectionStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if let Some(remaining) = self.remaining_setup_time()? {
            self.socket.set_write_timeout(Some(remaining))?;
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
