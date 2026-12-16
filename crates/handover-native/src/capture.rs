//! A capture can return only to the local folder selected for this peer.
use super::*;
use sha2::{Digest, Sha256};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const LIMIT: u64 = 16 * 1024 * 1024;
pub struct MarkupSource {
    original: PathBuf,
    snapshot: tempfile::NamedTempFile,
    digest: [u8; 32],
    size: u64,
}

fn read_source(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}
impl MarkupSource {
    pub fn open(original: PathBuf) -> std::io::Result<Self> {
        let bytes = read_source(&original)?;
        let size = bytes.len() as u64;
        if !original.is_absolute()
            || !(24..=LIMIT).contains(&size)
            || !bytes.starts_with(PNG)
            || &bytes[12..16] != b"IHDR"
        {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        if !(1..=8_000_000).contains(&width.saturating_mul(height)) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let mut snapshot = tempfile::NamedTempFile::new()?;
        snapshot.write_all(&bytes)?;
        Ok(Self {
            original,
            snapshot,
            digest: Sha256::digest(bytes).into(),
            size,
        })
    }
}

pub(crate) struct PendingCapture {
    id: String,
    folder: PathBuf,
    scan: bool,
    original: Option<(PathBuf, [u8; 32])>,
    expires: Instant,
    completed: bool,
}

impl NativeBackend {
    pub fn request_markup(
        &self,
        peer: &str,
        source: MarkupSource,
    ) -> Result<(), NativeCommandError> {
        let id = new_transfer_id().map_err(|_| NativeCommandError::QueueFull)?;
        let mut inner = self.lock_inner();
        if !inner.active.contains_key(peer) {
            return Err(NativeCommandError::Offline);
        }
        if !inner.phone_features.get(peer).is_some_and(|f| f.markup) {
            return Err(NativeCommandError::Unsupported);
        }
        if inner.outbox.entry(peer.into()).or_default().len() >= MAX_OUTBOX_PER_PEER
            || inner.pending_shares.entry(peer.into()).or_default().len()
                >= MAX_PENDING_SHARES_PER_PEER
        {
            return Err(NativeCommandError::QueueFull);
        }
        let folder = source
            .original
            .parent()
            .ok_or(NativeCommandError::QueueFull)?
            .to_owned();
        let (_, path) = source
            .snapshot
            .keep()
            .map_err(|_| NativeCommandError::QueueFull)?;
        inner
            .pending_shares
            .entry(peer.into())
            .or_default()
            .insert(id.clone(), Instant::now());
        inner
            .outbox
            .entry(peer.into())
            .or_default()
            .push(Message::ShareFile {
                protocol: WIRE_VERSION,
                transfer_id: id.clone(),
                name: "Markup.png".into(),
                size: source.size,
                clipboard: false,
                markup: true,
                mime: Some("image/png".into()),
                path,
            });
        inner.wake_peer(peer);
        inner.captures.insert(
            peer.into(),
            PendingCapture {
                id,
                folder,
                scan: false,
                original: Some((source.original, source.digest)),
                expires: Instant::now() + Duration::from_secs(900),
                completed: false,
            },
        );
        Ok(())
    }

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
        if !inner.phone_features.get(peer).is_some_and(|f| f.capture) {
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
        inner.wake_peer(peer);
        inner.captures.insert(
            peer.into(),
            PendingCapture {
                id,
                folder,
                scan,
                original: None,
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
        let (folder, scan, completed, original) = {
            let inner = self.lock_inner();
            let request = inner
                .captures
                .get(peer)
                .filter(|p| current(p))
                .ok_or(NativeError::InvalidFrame)?;
            (
                request.folder.clone(),
                request.scan,
                request.completed,
                request.original.clone(),
            )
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
                && !chunk.starts_with(if original.is_some() {
                    PNG
                } else if scan {
                    b"%PDF-"
                } else {
                    b"\xff\xd8\xff"
                })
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
        let name = if let Some((path, digest)) = original {
            let unchanged = read_source(&path)
                .is_ok_and(|bytes| <[u8; 32]>::from(Sha256::digest(bytes)) == digest);
            let prefix = if unchanged {
                "Markup"
            } else {
                "Markup-original-changed"
            };
            format!("{prefix}-{id}.png")
        } else if scan {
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
    fn markup_preserves_changed_original_and_marks_copy() {
        let root = tempfile::tempdir().unwrap();
        let backend = NativeBackend::open(root.path().join("state")).unwrap();
        let original = root.path().join("document.png");
        fs::write(&original, b"updated").unwrap();
        let id = new_transfer_id().unwrap();
        backend.lock_inner().captures.insert(
            "phone".into(),
            PendingCapture {
                id: id.clone(),
                folder: root.path().to_owned(),
                scan: false,
                original: Some((original.clone(), Sha256::digest(b"before").into())),
                expires: Instant::now() + Duration::from_secs(60),
                completed: false,
            },
        );
        let path = backend
            .receive_capture("phone", &id, 8, &mut &PNG[..])
            .unwrap()
            .unwrap();
        assert!(
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("Markup-original-changed-")
        );
        assert_eq!(fs::read(original).unwrap(), b"updated");
    }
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
                original: None,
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
