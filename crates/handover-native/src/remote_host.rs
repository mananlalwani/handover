//! Linux sender. A local confirmation and the system capture portal precede all media.
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use crate::{
    NativeBackend, RemoteDesktopEndpoint, RemoteDesktopSignal, remote_capture::PortalCapture,
};
use handover_core::{RemoteDesktopFailure, RemoteDesktopMode};
use rtc::media_stream::MediaStreamTrack;
use rtc::peer_connection::configuration::media_engine::MediaEngine;
use rtc::rtp_transceiver::rtp_sender::{
    RTCPFeedback, RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters,
    RTCRtpEncodingParameters, RtpCodecKind,
};
use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use tokio::sync::watch;
use webrtc::media_stream::track_local::{TrackLocal, static_rtp::TrackLocalStaticRTP};
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
    RTCPeerConnectionState, RTCSessionDescription, Registry, register_default_interceptors,
};

type Error = Box<dyn std::error::Error + Send + Sync>;
pub(crate) fn available() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        && crate::remote_desktop::handover_control_path().is_some()
        && crate::remote_desktop::executable_on_path("gst-launch-1.0")
}
pub(crate) fn start(backend: NativeBackend, peer: String, endpoint: RemoteDesktopEndpoint) {
    let id = endpoint.session.session_id.clone();
    let fallback = backend.clone();
    let fallback_peer = peer.clone();
    let fallback_id = id.clone();
    if std::thread::Builder::new()
        .name("handover-screen-host".into())
        .spawn(move || {
            // Keep admission blocked until this worker's final signaling has completed.
            let _lifetime = endpoint.closed.clone();
            let result = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|_| ())
                .and_then(|runtime| {
                    runtime
                        .block_on(run(&backend, &peer, endpoint))
                        .map_err(|_| ())
                });
            let _ = backend.send_remote_desktop_signal(
                &peer,
                &id,
                RemoteDesktopSignal::Stop {
                    failure: result.err().map(|_| RemoteDesktopFailure::TransportFailed),
                },
            );
        })
        .is_err()
    {
        let _ = fallback.send_remote_desktop_signal(
            &fallback_peer,
            &fallback_id,
            RemoteDesktopSignal::Stop {
                failure: Some(RemoteDesktopFailure::TransportFailed),
            },
        );
    }
}
struct Events {
    state: watch::Sender<RTCPeerConnectionState>,
    gathered: watch::Sender<bool>,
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
}
async fn run(
    backend: &NativeBackend,
    peer: &str,
    mut endpoint: RemoteDesktopEndpoint,
) -> Result<(), Error> {
    let id = endpoint.session.session_id.clone();
    let name = backend
        .inner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .peers
        .peers
        .get(peer)
        .map(|peer| peer.display_name().to_owned())
        .ok_or("peer removed")?;
    let control_bin =
        crate::remote_desktop::handover_control_path().ok_or("handover-control unavailable")?;
    let mut consent = tokio::process::Command::new(&control_bin)
        .args(["--remote-consent", &name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let approved = tokio::select! {
        _ = endpoint.closed.changed() => { let _ = consent.kill().await; return Ok(()); }
        _ = tokio::time::sleep(Duration::from_secs(60)) => { let _ = consent.kill().await; return Err("consent timed out".into()); }
        status = consent.wait() => status?.code(),
    };
    if !matches!(approved, Some(0 | 10)) {
        backend.send_remote_desktop_signal(
            peer,
            &id,
            RemoteDesktopSignal::Stop {
                failure: Some(RemoteDesktopFailure::PermissionDenied),
            },
        )?;
        return Ok(());
    }
    let input_allowed = approved == Some(10);
    let portal = match PortalCapture::open(&mut endpoint.closed).await {
        Ok(portal) => portal,
        Err(error) => {
            if matches!(
                error.downcast_ref::<ashpd::Error>(),
                Some(ashpd::Error::Response(
                    ashpd::desktop::ResponseError::Cancelled
                ))
            ) {
                backend.send_remote_desktop_signal(
                    peer,
                    &id,
                    RemoteDesktopSignal::Stop {
                        failure: Some(RemoteDesktopFailure::PermissionDenied),
                    },
                )?;
                return Ok(());
            }
            return Err(error);
        }
    };
    let mut indicator = match tokio::process::Command::new(&control_bin)
        .args(["--remote-session", &name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            portal.close().await;
            return Err(error.into());
        }
    };
    let mut revoked = portal.revoked.clone();
    let result = if *revoked.borrow() {
        Ok(())
    } else {
        tokio::select! {
            _ = indicator.wait() => {
                let _ = backend.send_remote_desktop_signal(peer, &id, RemoteDesktopSignal::Stop { failure: None });
                Ok(())
            }
            _ = revoked.changed() => {
                let _ = backend.send_remote_desktop_signal(peer, &id, RemoteDesktopSignal::Stop { failure: None });
                Ok(())
            }
            result = stream(backend, peer, &mut endpoint, &portal, input_allowed) => result,
        }
    };
    let _ = indicator.kill().await;
    portal.close().await;
    result
}
async fn stream(
    backend: &NativeBackend,
    peer: &str,
    endpoint: &mut RemoteDesktopEndpoint,
    portal: &PortalCapture,
    input_allowed: bool,
) -> Result<(), Error> {
    let id = &endpoint.session.session_id;
    backend.send_remote_desktop_signal(
        peer,
        id,
        RemoteDesktopSignal::Permission {
            input: input_allowed,
            screen: true,
        },
    )?;
    let codec = RTCRtpCodec {
        mime_type: "video/VP8".into(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: String::new(),
        rtcp_feedback: vec![RTCPFeedback {
            typ: "nack".into(),
            parameter: "pli".into(),
        }],
    };
    let mut media = MediaEngine::default();
    media.register_codec(
        RTCRtpCodecParameters {
            rtp_codec: codec.clone(),
            payload_type: 96,
        },
        RtpCodecKind::Video,
    )?;
    let registry = register_default_interceptors(Registry::new(), &mut media)?;
    let (state, mut states) = watch::channel(RTCPeerConnectionState::New);
    let (gathered, mut gathering) = watch::channel(false);
    let pc = PeerConnectionBuilder::new()
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .with_handler(Arc::new(Events { state, gathered }))
        .with_udp_addrs(vec!["0.0.0.0:0", "[::]:0"])
        .build()
        .await?;
    let result = tokio::select! {
        _ = endpoint.closed.changed() => Ok(()),
        result = send(backend, peer, id, endpoint.session.mode, &pc, portal, codec,
            &mut endpoint.signals, &mut states, &mut gathering) => result,
    };
    let _ = pc.close().await;
    result
}
#[allow(clippy::too_many_arguments)]
async fn send(
    backend: &NativeBackend,
    peer: &str,
    id: &str,
    mode: RemoteDesktopMode,
    pc: &dyn PeerConnection,
    portal: &PortalCapture,
    codec: RTCRtpCodec,
    signals: &mut tokio::sync::mpsc::Receiver<RemoteDesktopSignal>,
    states: &mut watch::Receiver<RTCPeerConnectionState>,
    gathering: &mut watch::Receiver<bool>,
) -> Result<(), Error> {
    let mut random = [0; 4];
    openssl::rand::rand_bytes(&mut random)?;
    let ssrc = u32::from_be_bytes(random).max(1);
    let track = Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new(
        "handover".into(),
        "screen".into(),
        "screen".into(),
        RtpCodecKind::Video,
        vec![RTCRtpEncodingParameters {
            rtp_coding_parameters: RTCRtpCodingParameters {
                ssrc: Some(ssrc),
                ..Default::default()
            },
            codec,
            ..Default::default()
        }],
    )));
    let transceiver = pc
        .add_transceiver_from_track(
            track.clone() as Arc<dyn TrackLocal>,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Sendonly,
                ..Default::default()
            }),
        )
        .await?;
    let sender = transceiver.sender().await?.ok_or("missing video sender")?;
    tokio::time::timeout(Duration::from_secs(30), async {
        pc.set_local_description(pc.create_offer(None).await?)
            .await?;
        gathering.wait_for(|done| *done).await?;
        let offer = pc.local_description().await.ok_or("missing video offer")?;
        backend.send_remote_desktop_signal(
            peer,
            id,
            RemoteDesktopSignal::Offer { sdp: offer.sdp },
        )?;
        loop {
            match signals.recv().await.ok_or("session ended")? {
                RemoteDesktopSignal::Answer { sdp } => {
                    pc.set_remote_description(RTCSessionDescription::answer(sdp)?)
                        .await?;
                    break;
                }
                RemoteDesktopSignal::Stop { .. } => {
                    return Err::<(), Error>("session stopped".into());
                }
                _ => {}
            }
        }
        loop {
            let state = *states.borrow_and_update();
            match state {
                RTCPeerConnectionState::Connected => break,
                RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                    return Err("connection failed".into());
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
    let payload = sender
        .get_parameters()
        .await?
        .rtp_parameters
        .codecs
        .iter()
        .find(|codec| codec.rtp_codec.mime_type.eq_ignore_ascii_case("video/VP8"))
        .ok_or("VP8 unavailable")?
        .payload_type;
    let mut encoder = portal.encode().await?;
    let mut preview = mode == RemoteDesktopMode::Desktop;
    encoder.set_preview(preview)?;
    let result = loop {
        tokio::select! {
            feedback = track.poll() => {
                if feedback.is_none() { break Err("video sender ended".into()); }
            }
            signal = signals.recv() => match signal {
                Some(RemoteDesktopSignal::Mode { preview: enabled, .. }) => { preview = enabled; encoder.set_preview(preview)?; }
                Some(RemoteDesktopSignal::Stop { .. }) | None => break Ok(()),
                _ => {}
            },
            changed = states.changed() => {
                if changed.is_err() || matches!(*states.borrow_and_update(), RTCPeerConnectionState::Disconnected |
                    RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed) { break Err("media disconnected".into()); }
            }
            packet = encoder.packets.recv() => {
                let Some(mut packet) = packet else { break Err("screen capture ended".into()); };
                if preview {
                    packet.header.ssrc = ssrc;
                    packet.header.payload_type = payload;
                    track.write_rtp(packet).await?;
                }
            },
        }
    };
    encoder.stop().await;
    result
}
