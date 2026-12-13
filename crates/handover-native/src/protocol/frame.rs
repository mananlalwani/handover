use std::io::{Read, Write};

use crate::errors::NativeError;
use crate::limits::{MAX_FRAME, WIRE_VERSION};
use crate::protocol::messages::Message;

pub(crate) fn read_frame<R: Read>(reader: &mut R) -> Result<Message, NativeError> {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len[..1])?;
    reader
        .read_exact(&mut len[1..])
        .map_err(|_| NativeError::InvalidFrame)?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(NativeError::InvalidFrame);
    }
    let mut data = vec![0; len];
    reader
        .read_exact(&mut data)
        .map_err(|_| NativeError::InvalidFrame)?;
    let msg: Message = serde_json::from_slice(&data)?;
    if msg.version() != WIRE_VERSION {
        return Err(NativeError::InvalidFrame);
    }
    Ok(msg)
}
/// Authenticated control sessions retain bounded partial frames across socket
/// polling timeouts. Pre-authentication still uses the strict one-shot reader.
#[derive(Default)]
pub(crate) struct FrameReader {
    header: [u8; 4],
    header_read: usize,
    data: Vec<u8>,
    data_read: usize,
    length: usize,
}
impl FrameReader {
    pub(crate) fn read<R: Read>(&mut self, reader: &mut R) -> Result<Message, NativeError> {
        while self.header_read < self.header.len() {
            match reader.read(&mut self.header[self.header_read..]) {
                Ok(0) => return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into()),
                Ok(count) => self.header_read += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
        if self.length == 0 {
            let length = u32::from_be_bytes(self.header) as usize;
            if length == 0 || length > MAX_FRAME {
                return Err(NativeError::InvalidFrame);
            }
            self.length = length;
            if length > self.data.len() {
                self.data.resize(length, 0);
            }
        }
        while self.data_read < self.length {
            match reader.read(&mut self.data[self.data_read..self.length]) {
                Ok(0) => return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into()),
                Ok(count) => self.data_read += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }
        let message: Message = serde_json::from_slice(&self.data[..self.length])?;
        if message.version() != WIRE_VERSION {
            return Err(NativeError::InvalidFrame);
        }
        self.header_read = 0;
        self.data_read = 0;
        self.length = 0;
        Ok(message)
    }
}

pub(crate) fn write_frame<W: Write>(writer: &mut W, message: &Message) -> Result<(), NativeError> {
    // Keep the prefix and payload together so TLS need not emit a tiny record.
    let mut frame = Vec::with_capacity(128);
    frame.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut frame, message)?;
    let length = frame.len() - 4;
    if length == 0 || length > MAX_FRAME {
        return Err(NativeError::InvalidFrame);
    }
    frame[..4].copy_from_slice(&(length as u32).to_be_bytes());
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_frame_after_large_frame_consumes_only_its_payload() {
        let mut bytes = Vec::new();
        let mut padded = serde_json::to_vec(&Message::Ping {
            protocol: WIRE_VERSION,
        })
        .unwrap();
        padded.resize(MAX_FRAME, b' ');
        bytes.extend_from_slice(&(padded.len() as u32).to_be_bytes());
        bytes.extend(padded);
        write_frame(
            &mut bytes,
            &Message::Ping {
                protocol: WIRE_VERSION,
            },
        )
        .unwrap();
        let mut input = bytes.as_slice();
        let mut reader = FrameReader::default();
        for _ in 0..2 {
            assert!(matches!(reader.read(&mut input), Ok(Message::Ping { .. })));
        }
        assert!(input.is_empty());
    }

    #[test]
    fn authenticated_reader_still_rejects_invalid_lengths_and_versions() {
        for size in [0, MAX_FRAME as u32 + 1, u32::MAX] {
            assert!(matches!(
                FrameReader::default().read(&mut size.to_be_bytes().as_slice()),
                Err(NativeError::InvalidFrame)
            ));
        }
        let payload = br#"{"type":"ping","protocol":999}"#;
        let mut wire = (payload.len() as u32).to_be_bytes().to_vec();
        wire.extend(payload);
        assert!(matches!(
            FrameReader::default().read(&mut wire.as_slice()),
            Err(NativeError::InvalidFrame)
        ));
    }
}
