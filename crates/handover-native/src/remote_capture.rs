//! Portal-owned Linux capture, encoded by GStreamer into a private RFC 4571 RTP pipe.
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use ashpd::desktop::{
    PersistMode, Session,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use futures_util::StreamExt;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

type Error = Box<dyn std::error::Error + Send + Sync>;
const MAX_PACKET: usize = 2048;
use rtc::shared::marshal::Unmarshal;
use tokio::sync::mpsc;
pub(crate) struct PortalCapture {
    proxy: Screencast,
    session: Arc<Session<Screencast>>,
    monitor: tokio::task::JoinHandle<()>,
    pub revoked: watch::Receiver<bool>,
    node: u32,
    width: i32,
    height: i32,
}
impl PortalCapture {
    pub(crate) async fn open(closed: &mut watch::Receiver<bool>) -> Result<Self, Error> {
        let proxy = Screencast::new().await?;
        let session = Arc::new(proxy.create_session(Default::default()).await?);
        let (revoked, receiver) = watch::channel(false);
        let (ready, subscription) = tokio::sync::oneshot::channel();
        let observed = session.clone();
        let monitor = tokio::spawn(async move {
            let Ok(mut signals) = observed.receive_closed().await else {
                let _ = ready.send(false);
                let _ = revoked.send(true);
                return;
            };
            let _ = ready.send(true);
            let _ = signals.next().await;
            let _ = revoked.send(true);
        });
        if subscription.await != Ok(true) {
            monitor.abort();
            let _ = session.close().await;
            return Err("cannot observe screen permission".into());
        }
        let selected = tokio::select! {
            _ = closed.changed() => Err("session stopped".into()),
            _ = tokio::time::sleep(Duration::from_secs(90)) => Err("screen selection timed out".into()),
            result = async {
                proxy.select_sources(&session, SelectSourcesOptions::default()
                    .set_sources(Some(SourceType::Monitor.into())).set_multiple(false)
                    .set_cursor_mode(CursorMode::Embedded).set_persist_mode(PersistMode::DoNot)).await?.response()?;
                let result = proxy.start(&session, None, Default::default()).await?.response()?;
                let stream = result.streams().first().ok_or("no selected screen")?;
                let (width, height) = stream.size().ok_or("screen size unavailable")?;
                if width <= 0 || height <= 0 { return Err::<_, Error>("invalid screen size".into()); }
                Ok((stream.pipe_wire_node_id(), width, height))
            } => result,
        };
        match selected {
            Ok((node, width, height)) => Ok(Self {
                proxy,
                session,
                monitor,
                revoked: receiver,
                node,
                width,
                height,
            }),
            Err(error) => {
                monitor.abort();
                let _ = session.close().await;
                Err(error)
            }
        }
    }
    pub(crate) async fn close(&self) {
        let _ = tokio::time::timeout(Duration::from_secs(3), self.session.close()).await;
    }
    pub(crate) async fn encode(&self) -> Result<Encoder, Error> {
        let fd = self
            .proxy
            .open_pipe_wire_remote(&self.session, Default::default())
            .await?;
        let (width, height) = scaled_size(self.width, self.height);
        Encoder::spawn(fd, self.node, width, height)
    }
}
impl Drop for PortalCapture {
    fn drop(&mut self) {
        self.monitor.abort();
    }
}
fn scaled_size(width: i32, height: i32) -> (i32, i32) {
    let scale = (1280.0 / f64::from(width.max(height))).min(1.0);
    (
        ((f64::from(width) * scale) as i32 / 2 * 2).max(2),
        ((f64::from(height) * scale) as i32 / 2 * 2).max(2),
    )
}
pub(crate) struct Encoder {
    child: tokio::process::Child,
    reader: tokio::task::JoinHandle<()>,
    pub packets: mpsc::Receiver<rtc::rtp::Packet>,
    paused: bool,
}
impl Encoder {
    fn spawn(fd: OwnedFd, node: u32, width: i32, height: i32) -> Result<Self, Error> {
        // Reserve an owned high descriptor before spawning so it cannot collide
        // with the child's stdio or exec-error pipe.
        let duplicate = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 64) };
        if duplicate < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: fcntl returned a fresh descriptor, owned only by this value.
        let inherited = unsafe { OwnedFd::from_raw_fd(duplicate) };
        let raw = inherited.as_raw_fd();
        let mut command = tokio::process::Command::new("gst-launch-1.0");
        command
            .args([
                "-q",
                "pipewiresrc",
                &format!("fd={raw}"),
                &format!("path={node}"),
                "do-timestamp=true",
            ])
            .args(encoding_pipeline(width, height))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // SAFETY: only async-signal-safe descriptor operations run between fork and exec.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(raw, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        drop(inherited);
        drop(fd);
        Self::from_child(child)
    }
    fn from_child(mut child: tokio::process::Child) -> Result<Self, Error> {
        let output = child.stdout.take().ok_or("missing encoded output")?;
        let (packets, receiver) = mpsc::channel(128);
        let reader = tokio::spawn(read_packets(output, packets));
        Ok(Self {
            child,
            reader,
            packets: receiver,
            paused: false,
        })
    }
    pub(crate) fn set_preview(&mut self, enabled: bool) -> Result<(), Error> {
        if self.paused == enabled {
            let pid = self.child.id().ok_or("encoder stopped")?;
            // The unreaped owned child cannot have its PID reused.
            if unsafe {
                libc::kill(
                    pid as libc::pid_t,
                    if enabled {
                        libc::SIGCONT
                    } else {
                        libc::SIGSTOP
                    },
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            self.paused = !enabled;
        }
        Ok(())
    }
    pub(crate) async fn stop(&mut self) {
        self.reader.abort();
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}
fn encoding_pipeline(width: i32, height: i32) -> Vec<String> {
    [
        "!",
        "queue",
        "max-size-buffers=2",
        "leaky=downstream",
        "!",
        "videorate",
        "drop-only=true",
        "!",
        "video/x-raw,framerate=15/1",
        "!",
        "videoconvert",
        "!",
        "videoscale",
        "!",
        &format!("video/x-raw,width={width},height={height},framerate=15/1"),
        "!",
        "vp8enc",
        "deadline=1",
        "cpu-used=8",
        "target-bitrate=2000000",
        "keyframe-max-dist=15",
        "!",
        "rtpvp8pay",
        "pt=96",
        "mtu=1200",
        "!",
        "rtpstreampay",
        "!",
        "fdsink",
        "fd=1",
        "sync=false",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

async fn read_packets(
    output: impl tokio::io::AsyncRead + Unpin,
    packets: mpsc::Sender<rtc::rtp::Packet>,
) {
    let mut output = tokio::io::BufReader::with_capacity(64 * 1024, output);
    let mut bytes = [0u8; MAX_PACKET];
    loop {
        let Ok(size) = output.read_u16().await else {
            return;
        };
        let size = usize::from(size);
        // RFC 4571 permits empty keepalive packets.
        if size == 0 {
            continue;
        }
        if !(12..=MAX_PACKET).contains(&size) {
            return;
        }
        if output.read_exact(&mut bytes[..size]).await.is_err() {
            return;
        }
        let Ok(packet) = rtc::rtp::Packet::unmarshal(&mut &bytes[..size]) else {
            return;
        };
        if packet.header.version != 2
            || packet.header.payload_type != 96
            || packets.send(packet).await.is_err()
        {
            return;
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.reader.abort();
        let _ = self.child.start_kill();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scale_preserves_orientation_and_bounds() {
        assert_eq!(scaled_size(2880, 1800), (1280, 800));
        assert_eq!(scaled_size(1080, 2400), (576, 1280));
        assert_eq!(scaled_size(800, 600), (800, 600));
    }

    #[tokio::test]
    async fn fragmented_rtp_packets_are_preserved_and_oversized_packets_end_capture() {
        use tokio::io::AsyncWriteExt;
        let (input, mut output) = tokio::io::duplex(32);
        let (sender, mut packets) = mpsc::channel(2);
        let reader = tokio::spawn(read_packets(input, sender));
        output
            .write_all(&[0, 0, 0, 14, 0x80, 0xe0, 0, 1])
            .await
            .unwrap();
        output
            .write_all(&[0, 0, 0, 2, 0, 0, 0, 3, 10, 11])
            .await
            .unwrap();
        let packet = packets.recv().await.unwrap();
        assert_eq!(packet.header.sequence_number, 1);
        assert_eq!(packet.payload.as_ref(), &[10, 11]);
        output
            .write_all(&((MAX_PACKET + 1) as u16).to_be_bytes())
            .await
            .unwrap();
        reader.await.unwrap();
        assert!(packets.recv().await.is_none());
    }
    #[tokio::test]
    async fn truncated_or_invalid_rtp_never_publishes_a_packet() {
        for bytes in [
            vec![0, 4, 0, 0, 0, 0],
            vec![0, 14, 0x80, 0xe0],
            vec![0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ] {
            let (sender, mut packets) = mpsc::channel(1);
            read_packets(bytes.as_slice(), sender).await;
            assert!(packets.recv().await.is_none());
        }
    }
    #[tokio::test]
    #[ignore = "requires GStreamer VP8 and RTP plugins"]
    async fn synthetic_encoder_produces_rtp_and_resumes_after_hidden_preview() {
        let child = tokio::process::Command::new("gst-launch-1.0")
            .args([
                "-q",
                "videotestsrc",
                "num-buffers=120",
                "is-live=true",
                "pattern=blue",
            ])
            .args(encoding_pipeline(160, 96))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut encoder = Encoder::from_child(child).unwrap();
        let packet = tokio::time::timeout(Duration::from_secs(5), encoder.packets.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(packet.header.payload_type, 96);
        assert!(!packet.payload.is_empty());
        encoder.set_preview(false).unwrap();
        // Drain anything encoded before SIGSTOP took effect.
        while let Ok(Some(_)) =
            tokio::time::timeout(Duration::from_millis(200), encoder.packets.recv()).await
        {}
        assert!(encoder.child.try_wait().unwrap().is_none());
        encoder.set_preview(true).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(3), encoder.packets.recv())
                .await
                .unwrap()
                .is_some()
        );
        encoder.stop().await;
        assert!(encoder.child.id().is_none());
    }
}
