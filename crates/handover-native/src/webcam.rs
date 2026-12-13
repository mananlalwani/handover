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

// A legacy frame is three fixed NV21 chunks. HD frames use at most eight
// chunks of baseline JPEG and are decoded off the transport thread.
const PART: usize = 320 * 240 / 2;
#[derive(Default)]
pub(crate) struct Webcam {
    frame: Vec<u8>,
    jpeg_parts: u8,
    source: Option<Source>,
    attempted: Option<Instant>,
}

struct Source {
    process: Child,
    hd: bool,
    frames: SyncSender<Vec<u8>>,
    last: Instant,
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
fn hd_decoder(bytes: &[u8]) -> Option<jpeg_decoder::Decoder<&[u8]>> {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.set_max_decoding_buffer_size(1280 * 720 * 3);
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    (info.width == 1280
        && info.height == 720
        && info.pixel_format == jpeg_decoder::PixelFormat::RGB24
        && info.coding_process == jpeg_decoder::CodingProcess::DctSequential)
        .then_some(decoder)
}

impl Source {
    fn open(hd: bool) -> Option<Self> {
        if !available() {
            return None;
        }
        let format = if hd {
            ["format=rgb", "width=1280", "height=720", "framerate=30/1"]
        } else {
            ["format=nv21", "width=320", "height=240", "framerate=10/1"]
        };
        let mut process = Command::new("gst-launch-1.0")
            .args(["-q","fdsrc","fd=0","!","rawvideoparse"])
            .args(format)
            .args(["!","videoconvert","!","video/x-raw,format=I420","!","pipewiresink","mode=provide","sync=false"])
            .arg("stream-properties=props,media.class=Video/Source,node.name=handover_webcam,node.description=Handover-Webcam")
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
        let mut input = process.stdin.take()?;
        let (frames, reader) = mpsc::sync_channel::<Vec<u8>>(1);
        let source = Self {
            process,
            hd,
            frames,
            last: Instant::now(),
        };
        std::thread::Builder::new()
            .name("webcam".into())
            .spawn(move || {
                for frame in reader {
                    let frame = if hd {
                        let Some(rgb) = hd_decoder(&frame).and_then(|mut d| d.decode().ok()) else {
                            continue;
                        };
                        if rgb.len() != 1280 * 720 * 3 {
                            continue;
                        }
                        rgb
                    } else {
                        frame
                    };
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
    fn assemble(&mut self, part: u8, jpeg_parts: u8, data: &str) -> Option<Vec<u8>> {
        if part == 0 {
            self.frame.clear();
            self.jpeg_parts = jpeg_parts;
        }
        let total = if jpeg_parts == 0 { 3 } else { jpeg_parts };
        let last = part == total - 1;
        let offset = usize::from(part) * PART;
        if total > 8
            || part >= total
            || self.jpeg_parts != jpeg_parts
            || self.frame.len() != offset
            || data.is_empty()
            || data.len() > PART * 4 / 3
            || STANDARD.decode_vec(data, &mut self.frame).is_err()
            || ((!last || jpeg_parts == 0) && self.frame.len() != offset + PART)
        {
            self.frame.clear();
            return None;
        }
        if part == 0 && !last {
            self.frame.reserve_exact(usize::from(total - 1) * PART);
        }
        last.then(|| std::mem::take(&mut self.frame))
    }
    pub(crate) fn receive(&mut self, part: u8, jpeg_parts: u8, data: Option<&str>) {
        let Some(data) = data else {
            self.source = None;
            self.frame.clear();
            return;
        };
        let Some(frame) = self.assemble(part, jpeg_parts, data) else {
            return;
        };
        let hd = jpeg_parts != 0;
        if self.source.as_ref().is_some_and(|s| s.hd != hd) {
            return;
        }
        if self.source.is_none() && hd && hd_decoder(&frame).is_none() {
            return;
        }
        if self.source.is_none()
            && self
                .attempted
                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            self.attempted = Some(Instant::now());
            self.source = Source::open(hd);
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
            assert!(cam.assemble(i, 0, &part).is_none())
        }
        assert_eq!(cam.assemble(2, 0, &part).unwrap(), vec![5; 3 * PART]);
        assert!(cam.assemble(0, 0, "invalid").is_none());
        assert!(cam.frame.is_empty());
    }

    #[test]
    fn hd_frames_have_bounded_consistent_chunks() {
        let mut cam = Webcam::default();
        let chunk = STANDARD.encode(vec![1; PART]);
        let tail = STANDARD.encode([2; 10]);
        assert!(cam.assemble(0, 9, &chunk).is_none());
        assert!(cam.assemble(0, 2, &chunk).is_none());
        assert!(cam.assemble(1, 3, &chunk).is_none());
        assert!(cam.assemble(2, 3, &tail).is_none());
        assert!(cam.assemble(0, 2, &chunk).is_none());
        let data = cam.assemble(1, 2, &tail).unwrap();
        assert_eq!(data.len(), PART + 10);
        assert!(hd_decoder(&data).is_none());
    }
    #[test]
    #[ignore = "requires isolated PipeWire, HANDOVER_WEBCAM=1 and HANDOVER_WEBCAM_FIXTURE from WebcamInstrumentedTest"]
    fn android_hd_reaches_pipewire() {
        let jpeg = std::fs::read(std::env::var("HANDOVER_WEBCAM_FIXTURE").unwrap()).unwrap();
        let parts = jpeg
            .chunks(PART)
            .map(|c| STANDARD.encode(c))
            .collect::<Vec<_>>();
        let mut camera = Webcam::default();
        let send = |cam: &mut Webcam| {
            for (i, data) in parts.iter().enumerate() {
                cam.receive(i as u8, parts.len() as u8, Some(data));
            }
        };
        send(&mut camera);
        std::thread::sleep(Duration::from_millis(650));
        let client = std::thread::spawn(|| {
            Command::new("timeout")
                .args([
                    "6",
                    "gst-launch-1.0",
                    "-q",
                    "pipewiresrc",
                    "target-object=handover_webcam",
                    "num-buffers=30",
                    "!",
                    "video/x-raw,format=I420,width=1280,height=720,framerate=30/1",
                    "!",
                    "fdsink",
                    "fd=1",
                ])
                .output()
                .unwrap()
        });
        while !client.is_finished() {
            send(&mut camera);
            std::thread::sleep(Duration::from_millis(33));
        }
        let output = client.join().unwrap();
        assert!(
            output.status.success(),
            "{:?} {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout.len(), 30 * 1280 * 720 * 3 / 2);
        for frame in output.stdout.as_chunks::<{ 1280 * 720 * 3 / 2 }>().0 {
            assert!(frame[200] < 70 && frame[900] > 180);
        }
        camera.receive(0, 0, None);
        assert!(camera.source.is_none());
    }
}
