use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    io::{ErrorKind, Write},
    os::fd::AsRawFd,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) fn available() -> bool {
    std::env::var_os("HANDOVER_PHONE_MIC").as_deref() == Some(std::ffi::OsStr::new("1"))
        && crate::remote_desktop::executable_on_path("pw-cat")
}

#[derive(Default)]
pub(crate) struct AudioPipe {
    playback: bool,
    source: Option<Source>,
    attempted: Option<Instant>,
}
struct Source {
    child: Child,
    last: Instant,
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// One 20 ms mono frame at 48 kHz, small enough for atomic Linux pipe writes.
fn decode(pcm: &str) -> Option<[u8; 1920]> {
    let mut frame = [0; 1920];
    if pcm.len() != 2560 || STANDARD.decode_slice(pcm, &mut frame).ok()? != frame.len() {
        return None;
    }
    Some(frame)
}

pub(crate) fn cast_available() -> bool {
    std::env::var_os("HANDOVER_CAST_AUDIO").as_deref() == Some(std::ffi::OsStr::new("1"))
        && crate::remote_desktop::executable_on_path("pw-cat")
}

impl AudioPipe {
    pub(crate) fn playback() -> Self {
        Self {
            playback: true,
            ..Default::default()
        }
    }

    pub(crate) fn expire(&mut self) {
        if self
            .source
            .as_ref()
            .is_some_and(|s| s.last.elapsed() >= Duration::from_secs(2))
        {
            self.source = None;
        }
    }

    pub(crate) fn receive(&mut self, pcm: Option<&str>) {
        let Some(frame) = pcm.and_then(decode) else {
            self.source = None;
            return;
        };
        if self.source.is_none() {
            if self
                .attempted
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            {
                return;
            }
            self.attempted = Some(Instant::now());
            let mut command = Command::new("pw-cat");
            command.args([
                "--raw",
                "--playback",
                "--rate",
                "48000",
                "--channels",
                "1",
                "--channel-map",
                "mono",
                "--format",
                "s16",
            ]);
            if self.playback {
                if !cast_available() {
                    return;
                }
                command.args(["--media-role", "Movie"]);
            } else {
                if !available() {
                    return;
                }
                command.args(["--target","0","-P",r#"{ media.class = "Audio/Source" node.name = "handover_phone_mic" node.description = "Handover Phone Microphone" node.virtual = true node.always-process = true }"#]);
            }
            let Ok(child) = command
                .arg("-")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                return;
            };
            let source = Source {
                child,
                last: Instant::now(),
            };
            let fd = source.child.stdin.as_ref().unwrap().as_raw_fd();
            // SAFETY: the newly created pipe remains owned by source throughout.
            if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
                return;
            }
            self.source = Some(source);
        }
        let source = self.source.as_mut().unwrap();
        match source.child.stdin.as_mut().unwrap().write_all(&frame) {
            Ok(()) => source.last = Instant::now(),
            Err(e) if e.kind() == ErrorKind::WouldBlock => (),
            Err(_) => self.source = None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_accept_complete_pcm_frames() {
        assert_eq!(decode(&STANDARD.encode([42; 1920])), Some([42; 1920]));
        for len in [0, 1919, 1921] {
            assert!(decode(&STANDARD.encode(vec![0; len])).is_none());
        }
        assert!(decode(&"!".repeat(2560)).is_none());
    }

    #[test]
    #[ignore = "requires HANDOVER_PHONE_MIC=1 and an isolated PipeWire server with WirePlumber"]
    fn pipewire_receives_samples_and_expires() {
        let mut mic = AudioPipe::default();
        let pcm = STANDARD.encode([42; 1920]);
        mic.receive(Some(&pcm));
        std::thread::sleep(Duration::from_millis(400));
        let reader = Command::new("timeout")
            .args([
                "1",
                "pw-cat",
                "--raw",
                "--record",
                "--target",
                "handover_phone_mic",
                "--rate",
                "48000",
                "--channels",
                "1",
                "--format",
                "s16",
                "-",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = std::thread::spawn(move || reader.wait_with_output().unwrap());
        for _ in 0..55 {
            mic.receive(Some(&pcm));
            std::thread::sleep(Duration::from_millis(20));
        }
        let samples = output.join().unwrap().stdout;
        assert!(samples.windows(256).any(|chunk| chunk == [42; 256]));
        mic.source.as_mut().unwrap().last -= Duration::from_secs(3);
        mic.expire();
        assert!(mic.source.is_none());
    }
}
