//! Private staging for accepted outbound files.
//!
//! Sharing queues a path that the backend opens later. A file in a
//! directory writable by another local user could be swapped between
//! validation and transmission, so accepted files are copied into
//! daemon-owned storage first and the backend streams the copy.
//! Staged directories are deleted on every terminal share result,
//! on cancellation, and (as a backstop for crashes) swept at startup.

use std::collections::HashMap;
use std::io::{self, Read};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use handover_ipc::runtime_directory;

/// Upper bound for one staged send. Mirrors the native per-file cap.
pub(crate) const MAX_STAGED_SEND_BYTES: u64 = 100 * 1024 * 1024;

fn staging_root() -> io::Result<PathBuf> {
    let directory = runtime_directory()
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "runtime directory unavailable"))?
        .join("send-staging");
    std::fs::create_dir_all(&directory)?;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    Ok(directory)
}

/// Copy an accepted file into private staging, preserving its
/// basename inside a unique subdirectory so the receiver still sees
/// the original name. Fails when the source is not a bounded regular
/// file. The source is opened once with O_NOFOLLOW and streamed from
/// that descriptor: a path re-open after validation could resolve to
/// a swapped file.
pub(crate) fn stage_send_file(source: &Path) -> io::Result<PathBuf> {
    stage_send_file_in(source, &staging_root()?)
}

fn stage_send_file_in(source: &Path, root: &Path) -> io::Result<PathBuf> {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && *name != "." && *name != ".." && !name.contains('/'))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unsafe file name"))?;
    let input = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(source)?;
    let metadata = input.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_STAGED_SEND_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file is not usable",
        ));
    }
    let directory = tempfile::Builder::new()
        .prefix("share-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?;
    let staged = directory.path().join(name);
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged)?;
    let copied = std::io::copy(&mut input.take(MAX_STAGED_SEND_BYTES + 1), &mut output)?;
    if copied != metadata.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file changed during staging",
        ));
    }
    drop(output);
    let _ = directory.keep();
    Ok(staged)
}

fn staged_dirs() -> &'static Mutex<HashMap<String, PathBuf>> {
    static DIRS: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    DIRS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Remember which staged directory belongs to an accepted transfer.
pub(crate) fn note_accepted(transfer_id: &str, staged: &Path) {
    if let Some(directory) = staged.parent().map(Path::to_path_buf)
        && let Ok(mut dirs) = staged_dirs().lock()
    {
        dirs.insert(transfer_id.to_string(), directory);
    }
}

/// Delete the staged directory for a transfer that reached a terminal
/// state (completed, failed, cancelled, disconnected).
pub(crate) fn release(transfer_id: &str) {
    let directory = staged_dirs()
        .lock()
        .map(|mut dirs| dirs.remove(transfer_id))
        .unwrap_or(None);
    if let Some(directory) = directory {
        let _ = std::fs::remove_dir_all(directory);
    }
}

/// Delete staged directories left by crashed runs. Best effort.
pub(crate) fn sweep_startup() -> usize {
    let Ok(root) = staging_root() else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && std::fs::remove_dir_all(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_shares_preserve_bytes_and_are_released_after_completion() {
        let directory = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let source = directory.path().join("original file.cc");
        std::fs::write(&source, b"int main() {}\n").unwrap();
        let staged = stage_send_file_in(&source, root.path()).unwrap();
        assert_eq!(staged.file_name(), source.file_name());
        assert_eq!(
            std::fs::read(&staged).unwrap(),
            std::fs::read(&source).unwrap()
        );
        for (path, mode) in [(staged.as_path(), 0o600), (staged.parent().unwrap(), 0o700)] {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
        note_accepted("staging-fixture", &staged);
        release("staging-fixture");
        assert!(!staged.parent().unwrap().exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn invalid_share_sources_leave_no_staged_files() {
        let directory = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let file = std::fs::File::create(&source).unwrap();
        file.set_len(MAX_STAGED_SEND_BYTES + 1).unwrap();
        let link = directory.path().join("link");
        std::os::unix::fs::symlink(&source, &link).unwrap();
        for source in [source.as_path(), link.as_path(), directory.path()] {
            assert!(stage_send_file_in(source, root.path()).is_err());
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        }
    }
}
