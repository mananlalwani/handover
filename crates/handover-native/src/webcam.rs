use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    io::Write,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, SyncSender},
    time::{Duration, Instant},
};

pub(crate) fn available() -> bool {
    std::env::var_os("HANDOVER_WEBCAM").as_deref() == Some(std::ffi::OsStr::new("1"))
        && crate::remote_desktop::executable_on_path("gst-launch-1.0")
}

// Fixed NV21 keeps compressed-media parsers out of the receive path.
const PART: usize = 320 * 240 / 2;
#[derive(Default)]
pub(crate) struct Webcam {
    frame: Vec<u8>,
    source: Option<Source>,
    attempted: Option<Instant>,
}

struct Source {
    process: Child,
    frames: SyncSender<Vec<u8>>,
    last: Instant,
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
impl Source {
    fn open() -> Option<Self> {
        if !available() {
            return None;
        }
        let mut process=Command::new("gst-launch-1.0")
            .args(["-q","fdsrc","fd=0","!","rawvideoparse","format=nv21","width=320","height=240","framerate=10/1",
            "!","videoconvert","!","video/x-raw,format=I420","!","pipewiresink","mode=provide","sync=false",
            "stream-properties=props,media.class=Video/Source,node.name=handover_webcam,node.description=Handover-Webcam"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
        let mut input = process.stdin.take()?;
        let (frames, reader) = mpsc::sync_channel::<Vec<u8>>(1);
        let source = Self {
            process,
            frames,
            last: Instant::now(),
        };
        std::thread::Builder::new()
            .name("webcam".into())
            .spawn(move || {
                for frame in reader {
                    if input.write_all(&frame).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(source)
    }
}
impl Webcam {
    pub(crate) fn expire(&mut self) {
        if self
            .source
            .as_ref()
            .is_some_and(|s| s.last.elapsed() > Duration::from_secs(2))
        {
            self.source = None;
        }
    }
    fn assemble(&mut self, part: u8, data: &str) -> Option<Vec<u8>> {
        if part == 0 {
            self.frame.clear()
        }
        if part > 2
            || self.frame.len() != usize::from(part) * PART
            || data.len() != PART * 4 / 3
            || STANDARD.decode_vec(data, &mut self.frame).is_err()
            || self.frame.len() != (usize::from(part) + 1) * PART
        {
            self.frame.clear();
            return None;
        }
        (part == 2).then(|| std::mem::take(&mut self.frame))
    }
    pub(crate) fn receive(&mut self, part: u8, data: Option<&str>) {
        let Some(data) = data else {
            self.source = None;
            self.frame.clear();
            return;
        };
        let Some(frame) = self.assemble(part, data) else {
            return;
        };
        if self.source.is_none()
            && self
                .attempted
                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            self.attempted = Some(Instant::now());
            self.source = Source::open();
        }
        if let Some(source) = &mut self.source
            && source.frames.try_send(frame).is_ok()
        {
            source.last = Instant::now();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incomplete_frames_never_reach_the_camera() {
        let mut cam = Webcam::default();
        let part = STANDARD.encode(vec![5; PART]);
        for i in [0, 2, 1, 2, 0, 1] {
            assert!(cam.assemble(i, &part).is_none())
        }
        assert_eq!(cam.assemble(2, &part).unwrap(), vec![5; 3 * PART]);
        assert!(cam.assemble(0, "invalid").is_none());
        assert!(cam.frame.is_empty());
    }
}
