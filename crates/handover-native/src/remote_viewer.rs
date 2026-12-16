//! Phone video receiver. RTP goes to a decoder through a private stdin pipe,
//! never through a plaintext listening socket or a recording file.
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use handover_core::{RemoteDesktopFailure, RemoteDesktopMode, RemoteDesktopTarget};
use rtc::peer_connection::configuration::media_engine::MediaEngine;
use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use rtc::rtp_transceiver::rtp_sender::{
    RTCPFeedback, RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind,
};
use rtc::shared::marshal::Marshal;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
    RTCPeerConnectionState, RTCSessionDescription, Registry, register_default_interceptors,
};

use crate::{NativeBackend, NativeCommandError, RemoteDesktopEndpoint, RemoteDesktopSignal};

type Error = Box<dyn std::error::Error + Send + Sync>;
struct Events {
    state: watch::Sender<RTCPeerConnectionState>,
    gathered: watch::Sender<bool>,
    track: mpsc::Sender<Arc<dyn TrackRemote>>,
}
#[async_trait::async_trait]
impl PeerConnectionEventHandler for Events {
    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.state.send(state);
    }
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gathered.send(true);
        }
    }
    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        if track.kind().await == RtpCodecKind::Video {
            let _ = self.track.try_send(track);
        }
    }
}
impl NativeBackend {
    pub fn view_phone_screen(
        &self,
        peer: &str,
    ) -> Result<handover_core::RemoteDesktopSession, NativeCommandError> {
        let compatible = {
            let inner = self.lock_inner();
            if !inner.active.contains_key(peer) {
                return Err(NativeCommandError::Offline);
            }
            inner
                .peers
                .peers
                .get(peer)
                .is_some_and(|peer| peer.screen_capture)
        };
        if !compatible
            || (std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none())
            || crate::remote_desktop::handover_control_path().is_none()
            || !crate::remote_desktop::executable_on_path("gst-launch-1.0")
        {
            return Err(NativeCommandError::RemoteDesktopUnavailable);
        }
        let endpoint = self.begin_remote_desktop(
            peer,
            RemoteDesktopTarget::Phone,
            RemoteDesktopMode::Desktop,
        )?;
        let session = endpoint.session.clone();
        let backend = self.clone();
        let worker_peer = peer.to_owned();
        std::thread::Builder::new()
            .name("handover-screen-view".into())
            .spawn(move || {
                let _lifetime = endpoint.closed.clone();
                let id = endpoint.session.session_id.clone();
                let result = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .map_err(|_| ())
                    .and_then(|runtime| {
                        runtime
                            .block_on(run(&backend, &worker_peer, endpoint))
                            .map_err(|_| ())
                    });
                let _ = backend.send_remote_desktop_signal(
                    &worker_peer,
                    &id,
                    RemoteDesktopSignal::Stop {
                        failure: result.err().map(|_| RemoteDesktopFailure::TransportFailed),
                    },
                );
            })
            .map_err(|_| {
                let _ = self.send_remote_desktop_signal(
                    peer,
                    &session.session_id,
                    RemoteDesktopSignal::Stop {
                        failure: Some(RemoteDesktopFailure::TransportFailed),
                    },
                );
                NativeCommandError::RemoteDesktopUnavailable
            })?;
        Ok(session)
    }
}
async fn run(
    backend: &NativeBackend,
    peer: &str,
    mut endpoint: RemoteDesktopEndpoint,
) -> Result<(), Error> {
    let mut media = MediaEngine::default();
    media.register_codec(
        RTCRtpCodecParameters {
            rtp_codec: RTCRtpCodec {
                mime_type: "video/VP8".into(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line: String::new(),
                rtcp_feedback: vec![
                    RTCPFeedback {
                        typ: "nack".into(),
                        parameter: "pli".into(),
                    },
                    RTCPFeedback {
                        typ: "nack".into(),
                        parameter: String::new(),
                    },
                ],
            },
            payload_type: 96,
        },
        RtpCodecKind::Video,
    )?;
    let registry = register_default_interceptors(Registry::new(), &mut media)?;
    let (state, mut states) = watch::channel(RTCPeerConnectionState::New);
    let (gathered, mut gathering) = watch::channel(false);
    let (track, mut tracks) = mpsc::channel(1);
    let pc = PeerConnectionBuilder::new()
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .with_handler(Arc::new(Events {
            state,
            gathered,
            track,
        }))
        .with_udp_addrs(vec!["0.0.0.0:0", "[::]:0"])
        .build()
        .await?;
    let id = endpoint.session.session_id.clone();
    let result = tokio::select! {
        _ = endpoint.closed.changed() => Ok(()),
        result = receive(backend, peer, &id, &pc, &mut endpoint.signals, &mut states, &mut gathering, &mut tracks) => result,
    };
    let _ = pc.close().await;
    result
}
// Ignore late duplicates and wraparound. A gap requests recovery on the
// next half-second tick, bounding feedback even on a lossy link.
#[derive(Default)]
struct VideoContinuity {
    started: bool,
    latest: Option<u16>,
    gap: bool,
    quiet_ticks: u8,
}

impl VideoContinuity {
    fn observe(&mut self, sequence: u16) {
        if let Some(last) = self.latest {
            let distance = sequence.wrapping_sub(last);
            if distance == 0 || distance >= 0x8000 {
                return;
            }
            self.gap |= distance > 1;
        }
        self.latest = Some(sequence);
    }

    fn request_frame(&mut self) -> bool {
        self.quiet_ticks += 1;
        if !self.started || self.latest.is_none() || self.gap || self.quiet_ticks >= 20 {
            self.started = true;
            self.gap = false;
            self.quiet_ticks = 0;
            return true;
        }
        false
    }
}

#[allow(clippy::too_many_arguments)]
async fn receive(
    backend: &NativeBackend,
    peer: &str,
    id: &str,
    pc: &dyn PeerConnection,
    signals: &mut mpsc::Receiver<RemoteDesktopSignal>,
    states: &mut watch::Receiver<RTCPeerConnectionState>,
    gathering: &mut watch::Receiver<bool>,
    tracks: &mut mpsc::Receiver<Arc<dyn TrackRemote>>,
) -> Result<(), Error> {
    tokio::time::timeout(Duration::from_secs(90), async {
        let offer = loop {
            match signals.recv().await.ok_or("signaling ended")? {
                RemoteDesktopSignal::Offer { sdp } => break sdp,
                RemoteDesktopSignal::Stop { .. } => {
                    return Err::<(), Error>("session stopped".into());
                }
                _ => {}
            }
        };
        pc.set_remote_description(RTCSessionDescription::offer(offer)?)
            .await?;
        pc.set_local_description(pc.create_answer(None).await?)
            .await?;
        gathering.wait_for(|done| *done).await?;
        let answer = pc.local_description().await.ok_or("missing answer")?;
        backend.send_remote_desktop_signal(
            peer,
            id,
            RemoteDesktopSignal::Answer { sdp: answer.sdp },
        )?;
        loop {
            let state = *states.borrow_and_update();
            match state {
                RTCPeerConnectionState::Connected => break,
                RTCPeerConnectionState::Closed | RTCPeerConnectionState::Failed => {
                    return Err("media connection failed".into());
                }
                _ => states.changed().await?,
            }
        }
        if !backend.remote_desktop_connected(peer, id) {
            return Err("session ended".into());
        }
        Ok(())
    })
    .await??;
    let track = tokio::time::timeout(Duration::from_secs(15), tracks.recv())
        .await?
        .ok_or("missing video track")?;
    let mut child = tokio::process::Command::new("gst-launch-1.0")
        .args(viewer_decoder_arguments())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().ok_or("missing decoder input")?;
    let decoded = child
        .stdout
        .take()
        .ok_or("missing decoded video")?
        .into_owned_fd()?;
    let control = backend.remote_desktop_sessions().iter().any(|session| {
        session.session_id == id
            && session.device_id.as_str() == format!("native:{peer}")
            && session.input_allowed
    });
    let control_bin =
        crate::remote_desktop::handover_control_path().ok_or("handover-control unavailable")?;
    let mut viewer = tokio::process::Command::new(control_bin)
        .args([
            "--phone-viewer",
            if control { "control" } else { "view" },
            id,
        ])
        .stdin(Stdio::from(decoded))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let commands = viewer.stdout.take().ok_or("missing viewer commands")?;
    let mut workers = tokio::task::JoinSet::<Result<(), Error>>::new();
    let backend = backend.clone();
    let (owner, session) = (peer.to_owned(), id.to_owned());
    workers.spawn(async move {
        use tokio::io::AsyncBufReadExt;
        let mut reader = tokio::io::BufReader::new(commands);
        let mut line = Vec::with_capacity(256);
        loop {
            line.clear();
            let mut limited = (&mut reader).take(4097);
            let read = match limited.read_until(b'\n', &mut line).await {
                Ok(0) | Err(_) => return Ok(()),
                Ok(n) => n,
            };
            if line.last() == Some(&b'\n') {
                line.pop();
            } else if read > 4096 {
                return Err("oversized viewer command".into());
            } else {
                return Ok(());
            }
            if line.len() > 4096 {
                return Err("oversized viewer command".into());
            }
            let command = serde_json::from_slice::<crate::remote_desktop::PhoneInput>(&line)?;
            // The authoritative broker checks the peer, session, phase and permission again.
            backend.send_remote_desktop_signal(
                &owner,
                &session,
                RemoteDesktopSignal::Input { command },
            )?;
        }
    });
    let mut continuity = VideoContinuity::default();
    let mut keyframes = tokio::time::interval(Duration::from_millis(500));
    keyframes.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let ssrc = track
        .ssrcs()
        .await
        .first()
        .copied()
        .ok_or("missing video SSRC")?;
    let mut packet = vec![0u8; 2 + 65535];
    let result = loop {
        tokio::select! {
            _ = viewer.wait() => break Ok(()),
            _ = workers.join_next() => break Err("viewer pipe ended".into()),
            status = child.wait() => break match status {
                Ok(status) if status.success() => Ok(()),
                _ => Err("decoder ended".into()),
            },
            _ = keyframes.tick() => {
                if !continuity.request_frame() { continue; }
                track.write_rtcp(vec![Box::new(PictureLossIndication { sender_ssrc: 0, media_ssrc: ssrc })]).await?;
            }
            changed = states.changed() => {
                if changed.is_err() || matches!(*states.borrow_and_update(), RTCPeerConnectionState::Disconnected |
                    RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed) { break Err("media disconnected".into()); }
            }
            event = track.poll() => match event {
                Some(TrackRemoteEvent::OnRtpPacket(mut rtp)) => {
                    continuity.observe(rtp.header.sequence_number);
                    rtp.header.payload_type = 96;
                    let size = rtp.marshal_to(&mut packet[2..])?;
                    packet[..2].copy_from_slice(&(size as u16).to_be_bytes());
                    // RFC 4571 framing over a private pipe, bounded by one RTP packet.
                    tokio::time::timeout(Duration::from_secs(3), input.write_all(&packet[..2 + size]))
                        .await??;
                }
                Some(TrackRemoteEvent::OnEnded | TrackRemoteEvent::OnError) | None => break Err("video ended".into()),
                _ => {}
            },
        }
    };
    workers.abort_all();
    let _ = viewer.kill().await;
    let _ = viewer.wait().await;
    let _ = child.kill().await;
    let _ = child.wait().await;
    result
}

fn viewer_decoder_arguments() -> Vec<&'static str> {
    let mut args = decoder_arguments("fdsink");
    // Release stale *decoded* frames if PNG encoding or the viewer falls behind.
    // Dropping RTP fragments instead breaks VP8 reference frames.
    let convert = args.iter().position(|arg| *arg == "videoconvert").unwrap();
    args.splice(
        convert..convert,
        ["queue", "max-size-buffers=1", "leaky=downstream", "!"],
    );
    let sink = args.iter().position(|arg| *arg == "fdsink").unwrap();
    args.splice(sink..sink, ["pngenc", "compression-level=1", "!"]);
    args.push("fd=1");
    args
}

fn decoder_arguments(sink: &str) -> Vec<&str> {
    vec![
        "-q",
        "fdsrc",
        "fd=0",
        "!",
        "application/x-rtp-stream,media=video,encoding-name=VP8,clock-rate=90000,payload=96",
        "!",
        "rtpstreamdepay",
        "!",
        "rtpjitterbuffer",
        "latency=60",
        "do-lost=true",
        "!",
        "rtpvp8depay",
        "wait-for-keyframe=true",
        "!",
        "vp8dec",
        "discard-corrupted-frames=true",
        "!",
        "videoconvert",
        "!",
        "video/x-raw,format=RGB",
        "!",
        sink,
        "sync=false",
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn keyframe_feedback_handles_loss_wrap_duplicates_and_fallback() {
        let mut video = super::VideoContinuity::default();
        assert!(video.request_frame());
        for seq in [65534, 65535, 0, 0, 65535, 1] {
            video.observe(seq);
        }
        assert!(!video.request_frame());
        video.observe(4);
        assert!(video.request_frame());
        for _ in 0..19 {
            assert!(!video.request_frame());
        }
        assert!(video.request_frame());
    }

    use super::*;
    #[tokio::test]
    #[ignore = "requires ffmpeg with libvpx and GStreamer RTP/VP8 plugins"]
    async fn private_pipe_decodes_real_synthetic_vp8_frame() {
        let directory = tempfile::tempdir().unwrap();
        let encoded = directory.path().join("synthetic.ivf");
        let decoded = directory.path().join("synthetic.rgb");
        let generated = tokio::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=128x96:r=1",
                "-frames:v",
                "1",
                "-c:v",
                "libvpx",
                "-deadline",
                "realtime",
                "-f",
                "ivf",
            ])
            .arg(&encoded)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status()
            .await
            .unwrap();
        assert!(generated.success());
        let ivf = std::fs::read(encoded).unwrap();
        assert_eq!(&ivf[..4], b"DKIF");
        let size = u32::from_le_bytes(ivf[32..36].try_into().unwrap()) as usize;
        let mut packet = vec![0x80, 0xe0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 42, 0x10];
        packet.extend_from_slice(&ivf[44..44 + size]);
        assert!(packet.len() < u16::MAX as usize);
        let mut child = tokio::process::Command::new("gst-launch-1.0")
            .args(decoder_arguments("filesink"))
            .arg(format!("location={}", decoded.display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input
            .write_all(&(packet.len() as u16).to_be_bytes())
            .await
            .unwrap();
        input.write_all(&packet).await.unwrap();
        input.shutdown().await.unwrap();
        drop(input);
        let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success());
        let mut viewer_decoder = tokio::process::Command::new("gst-launch-1.0")
            .args(viewer_decoder_arguments())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = viewer_decoder.stdin.take().unwrap();
        input
            .write_all(&(packet.len() as u16).to_be_bytes())
            .await
            .unwrap();
        input.write_all(&packet).await.unwrap();
        input.shutdown().await.unwrap();
        drop(input);
        let output =
            tokio::time::timeout(Duration::from_secs(10), viewer_decoder.wait_with_output())
                .await
                .unwrap()
                .unwrap();
        assert!(output.status.success());
        assert_eq!(&output.stdout[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(
            u32::from_be_bytes(output.stdout[16..20].try_into().unwrap()),
            128
        );
        assert_eq!(
            u32::from_be_bytes(output.stdout[20..24].try_into().unwrap()),
            96
        );
        let rgb = std::fs::read(decoded).unwrap();
        assert_eq!(rgb.len(), 128 * 96 * 3);
        assert!(
            rgb.as_chunks::<3>()
                .0
                .iter()
                .all(|pixel| pixel[0] < 30 && pixel[1] < 30 && pixel[2] > 200)
        );
    }
    #[test]
    #[ignore = "requires ffmpeg with libvpx and GStreamer RTP/VP8 plugins"]
    fn fragmented_video_survives_bursts_and_resumes_only_at_a_keyframe() {
        use std::io::Write;
        use std::process::Command;
        let video = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=160x240:r=15",
                "-frames:v",
                "12",
                "-c:v",
                "libvpx",
                "-deadline",
                "realtime",
                "-g",
                "6",
                "-f",
                "ivf",
                "-",
            ])
            .output()
            .unwrap();
        assert!(video.status.success());
        let mut data = &video.stdout[32..];
        let mut packets = Vec::new();
        let mut sequence = 65532u16;
        for frame in 0..12u32 {
            let size = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
            let encoded = &data[12..12 + size];
            assert_eq!(encoded[0] & 1 == 0, frame % 6 == 0);
            let chunks = encoded.chunks(160);
            let count = chunks.len();
            assert!(count > 2);
            for (index, bytes) in chunks.enumerate() {
                let mut packet = Vec::new();
                packet.extend_from_slice(&((bytes.len() + 13) as u16).to_be_bytes());
                packet.extend_from_slice(&[0x80, if index + 1 == count { 0xe0 } else { 96 }]);
                packet.extend_from_slice(&sequence.to_be_bytes());
                packet.extend_from_slice(&(frame * 6000).to_be_bytes());
                packet.extend_from_slice(&42u32.to_be_bytes());
                packet.push(if index == 0 { 0x10 } else { 0 });
                packet.extend_from_slice(bytes);
                packets.push((frame, index, packet));
                sequence = sequence.wrapping_add(1);
            }
            data = &data[12 + size..];
        }
        // Reorder two fragments inside the jitter window and optionally lose
        // the middle of frame two. Frames two through five must then be withheld.
        packets.swap(1, 2);
        let dir = tempfile::tempdir().unwrap();
        for (loss, expected) in [(false, 12), (true, 8)] {
            let file = dir.path().join("frames.rgb");
            let mut child = Command::new("gst-launch-1.0")
                .args(decoder_arguments("filesink"))
                .arg(format!("location={}", file.display()))
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            for (frame, index, packet) in &packets {
                if !loss || (*frame, *index) != (2, 1) {
                    input.write_all(packet).unwrap();
                }
            }
            drop(input);
            assert!(child.wait().unwrap().success());
            assert_eq!(file.metadata().unwrap().len(), expected * 160 * 240 * 3);
        }
    }
}
