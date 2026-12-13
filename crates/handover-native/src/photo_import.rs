//! One-way, content-addressed import. Sender receipts can be lost on disconnect.
use super::*;
use sha2::{Digest, Sha256};

impl NativeBackend {
    pub(crate) fn receive_photo(
        &self,
        input: &mut impl Read,
        mime: &str,
        size: u64,
    ) -> Result<Option<PathBuf>, NativeError> {
        let extension = match mime {
            "image/jpeg" => "jpg",
            "image/png" => "png",
            "image/webp" => "webp",
            "image/heic" => "heic",
            "image/heif" => "heif",
            _ => return Err(NativeError::InvalidFrame),
        };
        if !(1..=MAX_SHARE_SIZE).contains(&size) {
            return Err(NativeError::InvalidFrame);
        }
        let root = self
            .downloads_directory
            .as_ref()
            .ok_or(NativeError::InvalidFrame)?;
        let folder = root.join("Photos");
        fs::create_dir_all(&folder)?;
        if fs::symlink_metadata(&folder)?.is_symlink() {
            return Err(NativeError::InvalidFrame);
        }
        let _reservation = self.reserve_received_quota(&folder, size)?;
        let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
        let mut digest = Sha256::new();
        let mut remaining = size;
        let deadline = Instant::now() + INBOUND_TRANSFER_DEADLINE;
        let mut buffer = [0; SHARE_BUFFER];
        while remaining > 0 {
            let part = &mut buffer[..remaining.min(SHARE_BUFFER as u64) as usize];
            read_exact_until(input, part, deadline)?;
            digest.update(&*part);
            temp.write_all(part)?;
            remaining -= part.len() as u64;
        }
        let hash = digest.finalize();
        let path = folder.join(format!("{}.{extension}", hex::encode(hash)));
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(&path) {
            Ok(_) => Ok(Some(path)),
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
                // Never overwrite a user's edits, or acknowledge an unrelated collision.
                let metadata = fs::symlink_metadata(&path)?;
                if !metadata.is_file() || metadata.len() != size {
                    return Err(err.error.into());
                }
                let mut actual = Sha256::new();
                std::io::copy(&mut File::open(&path)?.take(size + 1), &mut actual)?;
                if actual.finalize() != hash {
                    return Err(err.error.into());
                }
                Ok(None)
            }
            Err(err) => Err(err.error.into()),
        }
    }
}

#[test]
fn three_offline_photos_reconcile_twice_across_restart_without_deleting_edits() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("Downloads");
    let photos = folder.join("Photos");
    for attempt in 0..3 {
        let mut backend = NativeBackend::open(root.path().join("state")).unwrap();
        backend.downloads_directory = Some(folder.clone());
        for body in [b"one", b"two", b"tri"] {
            let saved = backend
                .receive_photo(&mut body.as_slice(), "image/jpeg", 3)
                .unwrap();
            assert_eq!(saved.is_some(), attempt == 0);
        }
        assert_eq!(photos.read_dir().unwrap().count(), 3);
        assert!(
            backend
                .receive_photo(&mut &b"cut"[..], "image/png", 10)
                .is_err()
        );
        assert_eq!(photos.read_dir().unwrap().count(), 3);
    }
    let mut backend = NativeBackend::open(root.path().join("state")).unwrap();
    backend.downloads_directory = Some(folder);
    let path = backend
        .receive_photo(&mut &b"edit"[..], "image/png", 4)
        .unwrap()
        .unwrap();
    fs::write(&path, b"user").unwrap();
    assert!(
        backend
            .receive_photo(&mut &b"edit"[..], "image/png", 4)
            .is_err()
    );
    assert_eq!(fs::read(path).unwrap(), b"user");
}

#[test]
fn partial_photo_and_unavailable_destination_retry_without_duplicates() {
    let root = tempfile::tempdir().unwrap();
    let downloads = root.path().join("Downloads");
    let photos = downloads.join("Photos");
    let mut backend = NativeBackend::open(root.path().join("state")).unwrap();
    backend.downloads_directory = Some(downloads.clone());
    let bytes = vec![42u8; SHARE_BUFFER * 3];
    let receive =
        |mut input: &[u8]| backend.receive_photo(&mut input, "image/jpeg", bytes.len() as u64);
    assert!(receive(&bytes[..SHARE_BUFFER + 3]).is_err());
    assert_eq!(photos.read_dir().unwrap().count(), 0);
    let offline = root.path().join("offline");
    fs::rename(&downloads, &offline).unwrap();
    fs::write(&downloads, b"unavailable").unwrap();
    assert!(receive(&bytes).is_err());
    assert_eq!(fs::read(&downloads).unwrap(), b"unavailable");
    fs::remove_file(&downloads).unwrap();
    fs::rename(offline, downloads).unwrap();
    let path = receive(&bytes).unwrap().unwrap();
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert!(receive(&bytes).unwrap().is_none());
    assert_eq!(photos.read_dir().unwrap().count(), 1);
}
