//! Microphone voice-note recording for Handover Messages.
//! Uses `pw-record` (PipeWire) with `parec` (PulseAudio) fallback to write a
//! private WAV clip that is staged through the normal attachment pipeline.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MIN_WAV_BYTES: u64 = 45;

pub(crate) struct VoiceRecorder {
    active: Option<ActiveRecording>,
}

pub(crate) struct ActiveRecording {
    child: Child,
    path: PathBuf,
}

impl Default for VoiceRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceRecorder {
    pub(crate) fn new() -> Self {
        Self { active: None }
    }

    pub(crate) fn is_recording(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn start(&mut self) -> Result<(), String> {
        if self.active.is_some() {
            return Err("Already recording a voice message.".into());
        }
        let dir = voice_notes_dir()?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let path = dir.join(format!("voice-{stamp}.wav"));
        let child = spawn_recorder(&path)?;
        self.active = Some(ActiveRecording { child, path });
        Ok(())
    }

    pub(crate) fn take_active(&mut self) -> Option<ActiveRecording> {
        self.active.take()
    }

    #[cfg(test)]
    pub(crate) fn stop(&mut self) -> Result<PathBuf, String> {
        self.take_active()
            .ok_or_else(|| "Not recording.".into())
            .and_then(ActiveRecording::finish)
    }

    pub(crate) fn cancel(&mut self) {
        if let Some(active) = self.active.take() {
            active.cancel();
        }
    }
}

impl ActiveRecording {
    pub(crate) fn finish(mut self) -> Result<PathBuf, String> {
        send_sigint(&self.child);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if size < MIN_WAV_BYTES {
            let _ = std::fs::remove_file(&self.path);
            return Err("Voice recording was empty.".into());
        }
        Ok(self.path)
    }

    pub(crate) fn cancel(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for VoiceRecorder {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn voice_notes_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("handover").join("voice-notes");
    std::fs::create_dir_all(&dir)
        .map_err(|_| "Could not create voice note directory.".to_owned())?;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    Ok(dir)
}

fn spawn_recorder(path: &std::path::Path) -> Result<Child, String> {
    let path_arg = path.as_os_str();
    let pw = Command::new("pw-record")
        .args(["--format", "s16", "--rate", "16000", "--channels", "1"])
        .arg(path_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(child) = pw {
        return Ok(child);
    }
    let parec = Command::new("parec")
        .args([
            "--file-format=wav",
            "--format=s16le",
            "--rate=16000",
            "--channels=1",
        ])
        .arg(path_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    parec.map_err(|_| "Install pipewire-utils (pw-record) or pulseaudio-utils (parec) to record voice messages.".into())
}

fn send_sigint(child: &Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: sending SIGINT to our own spawned child PID to flush the WAV header.
        unsafe {
            libc::kill(pid, libc::SIGINT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::VoiceRecorder;

    #[test]
    fn stop_without_start_returns_error() {
        let mut recorder = VoiceRecorder::new();
        assert!(!recorder.is_recording());
        assert!(recorder.stop().is_err());
    }
}
