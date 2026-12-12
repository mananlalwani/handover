//! A capture can return only to the local folder selected for this peer.
use super::*;

pub(crate) struct PendingCapture {
    id: String,
    folder: PathBuf,
    scan: bool,
    expires: Instant,
    completed: bool,
}

impl NativeBackend {
    pub fn request_capture(
        &self,
        peer: &str,
        folder: PathBuf,
        scan: bool,
    ) -> Result<(), NativeCommandError> {
        let id = new_transfer_id().map_err(|_| NativeCommandError::QueueFull)?;
        let mut inner = self.lock_inner();
        if !inner.active.contains_key(peer) {
            return Err(NativeCommandError::Offline);
        }
        if !inner.capture_peers.contains(peer) {
            return Err(NativeCommandError::Unsupported);
        }
        let queue = inner.outbox.entry(peer.into()).or_default();
        if queue.len() >= MAX_OUTBOX_PER_PEER {
            return Err(NativeCommandError::QueueFull);
        }
        queue.push(Message::CaptureRequest {
            protocol: WIRE_VERSION,
            request_id: id.clone(),
            scan,
        });
        inner.captures.insert(
            peer.into(),
            PendingCapture {
                id,
                folder,
                scan,
                expires: Instant::now() + Duration::from_secs(900),
                completed: false,
            },
        );
        Ok(())
    }

    pub(crate) fn receive_capture(
        &self,
        peer: &str,
        id: &str,
        size: u64,
        input: &mut impl Read,
    ) -> Result<Option<PathBuf>, NativeError> {
        let current = |p: &PendingCapture| p.id == id && p.expires > Instant::now();
        let (folder, scan, completed) = {
            let inner = self.lock_inner();
            let request = inner
                .captures
                .get(peer)
                .filter(|p| current(p))
                .ok_or(NativeError::InvalidFrame)?;
            (request.folder.clone(), request.scan, request.completed)
        };
        if !(5..=MAX_SHARE_SIZE).contains(&size) {
            return Err(NativeError::InvalidFrame);
        }
        let mut temp = if completed {
            None
        } else {
            Some(tempfile::NamedTempFile::new_in(&folder)?)
        };
        let mut buffer = [0u8; SHARE_BUFFER];
        let deadline = Instant::now() + INBOUND_TRANSFER_DEADLINE;
        let mut remaining = size;
        while remaining > 0 {
            let chunk = &mut buffer[..remaining.min(SHARE_BUFFER as u64) as usize];
            read_exact_until(input, chunk, deadline)?;
            if remaining == size
                && !chunk.starts_with(if scan { b"%PDF-" } else { b"\xff\xd8\xff" })
            {
                return Err(NativeError::InvalidFrame);
            }
            if let Some(temp) = &mut temp {
                temp.write_all(chunk)?;
            }
            remaining -= chunk.len() as u64;
        }
        let Some(temp) = temp else { return Ok(None) };
        temp.as_file().sync_all()?;
        let name = if scan {
            format!("Scan-{id}.pdf")
        } else {
            format!("Photo-{id}.jpg")
        };
        let path = folder.join(name);
        let mut inner = self.lock_inner();
        let request = inner
            .captures
            .get_mut(peer)
            .filter(|r| current(r))
            .ok_or(NativeError::InvalidFrame)?;
        temp.persist_noclobber(&path).map_err(|e| e.error)?;
        request.completed = true;
        Ok(Some(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captures_bind_to_peer_and_folder_and_retry_without_duplicate_files() {
        let root = tempfile::tempdir().unwrap();
        let backend = NativeBackend::open(root.path().join("state")).unwrap();
        let dir = root.path().join("target");
        fs::create_dir(&dir).unwrap();
        let id = new_transfer_id().unwrap();
        backend.lock_inner().captures.insert(
            "phone".into(),
            PendingCapture {
                id: id.clone(),
                scan: true,
                folder: dir.clone(),
                expires: Instant::now() + Duration::from_secs(60),
                completed: false,
            },
        );
        let bytes = b"%PDF-1.4\n";
        let send = |peer: &str, key: &str, input: &[u8]| {
            backend.receive_capture(peer, key, bytes.len() as u64, &mut &input[..])
        };
        assert!(send("other", &id, bytes).is_err());
        assert!(send("phone", "wrong", bytes).is_err());
        assert!(send("phone", &id, &bytes[..5]).is_err());
        assert!(send("phone", &id, b"bad bytes").is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let path = send("phone", &id, bytes).unwrap().unwrap();
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(send("phone", &id, bytes).unwrap().is_none());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        backend
            .lock_inner()
            .captures
            .get_mut("phone")
            .unwrap()
            .expires = Instant::now();
        assert!(send("phone", &id, bytes).is_err());
        backend.unpair("phone").unwrap();
        assert!(backend.lock_inner().captures.is_empty());
    }
}
