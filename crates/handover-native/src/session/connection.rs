use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use handover_core::{
    CallAction, ContactsEvent, DeviceEvent, DeviceId, ShareFailure, ShareProgress, ShareResult,
    ShareStatus, StateEvent,
};
use openssl::ssl::SslStream;
use sha2::{Digest, Sha256};

use super::socket::{PollReady, poll_socket_or_wake};
use super::{ConnectionStream, WakeFd};
use crate::limits::*;
use crate::protocol::*;
use crate::{
    NativeBackend, NativeError, Peer, Session, clipboard_temp_path, delete_clipboard_temp, device,
    stream_file_until, take_expired_shares,
};
use std::os::fd::AsRawFd;

pub(super) struct SessionLoop<'a> {
    pub(super) backend: &'a NativeBackend,
    pub(super) tls: &'a mut SslStream<ConnectionStream>,
    pub(super) id: String,
    pub(super) peer: Peer,
    pub(super) event: &'a Arc<dyn Fn(StateEvent) + Send + Sync>,
    pub(super) frames: FrameReader,
    pub(super) recent: Vec<handover_core::CallObservation>,
    pub(super) contact_chunks: crate::contacts::ContactChunks,
    pub(super) last_received: Instant,
    pub(super) last_dev_update: Option<Instant>,
    pub(super) playback: crate::microphone::AudioPipe,
    pub(super) microphone: crate::microphone::AudioPipe,
    pub(super) webcam: crate::webcam::Webcam,
    last_ping: Instant,
    last_housekeeping: Instant,
    session_started: Instant,
    snapshot_retry_sent: bool,
    pages: bool,
    wake: Arc<WakeFd>,
}

impl NativeBackend {
    pub(crate) fn handle(
        &self,
        stream: TcpStream,
        event: &Arc<dyn Fn(StateEvent) + Send + Sync>,
    ) -> Result<(), NativeError> {
        let (mut tls, peer_fp) = self.accept_tls(stream)?;
        let hello = read_frame(&mut tls)?;
        tls.get_mut().finish_setup()?;
        let Message::Hello {
            protocol: WIRE_VERSION,
            id,
            name,
            trusted_server_id,
            pair_commit,
            files_v2,
            volume_control,
            pages,
            capture,
            photo_import: _,
            cast_audio: _,
            microphone: _,
            webcam: _,
            webcam_hd: _,
            compose_mail,
            location_review,
            launch_app,
            app_list,
            markup,
            screen_capture,
        } = hello
        else {
            return Err(NativeError::InvalidFrame);
        };
        if id != peer_fp
            || name.is_empty()
            || name.len() > 128
            || name.chars().any(char::is_control)
        {
            return Err(NativeError::InvalidFrame);
        }
        let mut nonce = [0u8; 16];
        openssl::rand::rand_bytes(&mut nonce)?;
        let nonce_hex = hex::encode(nonce);
        write_frame(
            &mut tls,
            &Message::Hello {
                protocol: WIRE_VERSION,
                id: self.id.clone(),
                name: "Linux desktop".into(),
                trusted_server_id: None,
                files_v2: true,
                volume_control: true,
                pages: true,
                capture: false,
                markup: false,
                compose_mail: false,
                location_review: false,
                launch_app: false,
                app_list: false,
                photo_import: self.downloads_directory.is_some(),
                cast_audio: crate::microphone::cast_available(),
                microphone: crate::microphone::available(),
                webcam: crate::webcam::available(),
                webcam_hd: crate::webcam::available(),
                screen_capture: crate::remote_host::available(),
                pair_commit: Some(hex::encode(Sha256::digest(nonce))),
            },
        )?;
        let mut peer = Peer {
            id: id.clone(),
            name,
            fingerprint: peer_fp.clone(),
            nickname: None,
            files_v2,
            volume_control,
            screen_capture,
        };
        if trusted_server_id.as_deref() == Some(self.id.as_str())
            && !self.lock_inner().peers.peers.contains_key(&id)
        {
            write_frame(
                &mut tls,
                &Message::Revoke {
                    protocol: WIRE_VERSION,
                },
            )?;
            return Ok(());
        }
        let known = self.register_connecting(&peer, &peer_fp, pair_commit)?;
        let mut session = Session {
            backend: self,
            peer: peer.clone(),
            event,
            published: false,
        };
        if !known {
            self.complete_pairing(&mut tls, &peer, &peer_fp, &nonce_hex, event)?;
        }
        write_frame(
            &mut tls,
            &Message::Paired {
                protocol: WIRE_VERSION,
            },
        )?;
        let added = self.publish_connected(
            &tls,
            &mut peer,
            &mut session,
            crate::PhoneFeatures {
                capture,
                markup,
                compose_mail,
                location_review,
                launch_app,
                app_list,
            },
        )?;
        event(StateEvent::Device(DeviceEvent::Added(added)));
        send_initial_syncs(&mut tls, peer.volume_control)?;
        let wake = Arc::new(WakeFd::new()?);
        self.lock_inner()
            .session_wakers
            .insert(id.clone(), Arc::clone(&wake));
        let now = Instant::now();
        let mut runner = SessionLoop {
            backend: self,
            tls: &mut tls,
            id,
            peer,
            event,
            frames: FrameReader::default(),
            recent: Vec::new(),
            contact_chunks: crate::contacts::ContactChunks::default(),
            last_received: now,
            last_dev_update: None,
            last_ping: now,
            last_housekeeping: now.checked_sub(Duration::from_secs(1)).unwrap_or(now),
            playback: crate::microphone::AudioPipe::playback(),
            microphone: Default::default(),
            webcam: Default::default(),
            session_started: now,
            pages,
            snapshot_retry_sent: false,
            wake,
        };
        runner.run()
    }

    fn publish_connected(
        &self,
        tls: &SslStream<ConnectionStream>,
        peer: &mut Peer,
        session: &mut Session<'_>,
        features: crate::PhoneFeatures,
    ) -> Result<handover_core::Device, NativeError> {
        let mut inner = self.lock_inner();
        if !inner.peers.peers.contains_key(&peer.id) {
            return Err(NativeError::InvalidFrame);
        }
        peer.nickname = inner
            .peers
            .peers
            .get(&peer.id)
            .and_then(|p| p.nickname.clone());
        inner
            .active
            .insert(peer.id.clone(), tls.get_ref().socket().try_clone()?);
        inner.peers.peers.insert(peer.id.clone(), peer.clone());
        inner.phone_features.insert(peer.id.clone(), features);
        session.published = true;
        Ok(device(
            peer,
            true,
            inner.batteries.get(&peer.id).cloned(),
            inner.notif_enabled.get(&peer.id).copied().unwrap_or(false),
            inner.media_enabled.get(&peer.id).copied().unwrap_or(false),
        ))
    }
}

fn send_initial_syncs(
    tls: &mut SslStream<ConnectionStream>,
    volume_control: bool,
) -> Result<(), NativeError> {
    if volume_control {
        write_frame(
            tls,
            &Message::VolumeRequest {
                protocol: WIRE_VERSION,
            },
        )?;
    }
    for msg in [
        Message::NotificationsRequest {
            protocol: WIRE_VERSION,
        },
        Message::CallRequest {
            protocol: WIRE_VERSION,
        },
        Message::MediaRequest {
            protocol: WIRE_VERSION,
        },
        Message::ContactsRequest {
            protocol: WIRE_VERSION,
            chunked: true,
        },
    ] {
        let _ = write_frame(tls, &msg);
    }
    Ok(())
}

impl SessionLoop<'_> {
    fn run(&mut self) -> Result<(), NativeError> {
        let mut outbox_dirty = true;
        loop {
            if self.last_housekeeping.elapsed() >= Duration::from_secs(1) {
                self.last_housekeeping = Instant::now();
                self.playback.expire();
                self.microphone.expire();
                self.webcam.expire();
                if !self.tick_housekeeping() {
                    break;
                }
            }
            if outbox_dirty || self.wake.take_signaled() {
                self.wake.drain();
                self.drain_outbox()?;
                outbox_dirty = false;
            }
            if self.tls.ssl().pending() == 0 {
                match poll_socket_or_wake(
                    self.tls.get_ref().socket().as_raw_fd(),
                    self.wake.as_raw_fd(),
                    1000,
                ) {
                    PollReady::Wake => {
                        self.wake.drain();
                        outbox_dirty = true;
                        continue;
                    }
                    PollReady::Timeout => {
                        outbox_dirty = true;
                        if self.last_ping.elapsed() >= SESSION_PING_INTERVAL {
                            write_frame(
                                self.tls,
                                &Message::Ping {
                                    protocol: WIRE_VERSION,
                                },
                            )?;
                            self.last_ping = Instant::now();
                        }
                        continue;
                    }
                    PollReady::Socket => {}
                }
            }
            match self.frames.read(self.tls) {
                Ok(message) => {
                    if !self.handle_inbound(message)? {
                        break;
                    }
                }
                Err(NativeError::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    if self.last_ping.elapsed() >= SESSION_PING_INTERVAL {
                        write_frame(
                            self.tls,
                            &Message::Ping {
                                protocol: WIRE_VERSION,
                            },
                        )?;
                        self.last_ping = Instant::now();
                    }
                }
                Err(_) => break,
            }
        }
        if self.contact_chunks.interrupt() {
            (self.event)(StateEvent::Contacts(ContactsEvent::SyncFailed {
                device_id: DeviceId::new(format!("native:{}", self.id)),
                failure: handover_core::ContactsSyncFailure::Interrupted,
            }));
        }
        Ok(())
    }

    fn tick_housekeeping(&mut self) -> bool {
        if self.contact_chunks.expire(Instant::now()) {
            (self.event)(StateEvent::Contacts(ContactsEvent::SyncFailed {
                device_id: DeviceId::new(format!("native:{}", self.id)),
                failure: handover_core::ContactsSyncFailure::Interrupted,
            }));
        }
        if self.last_received.elapsed() > SESSION_IDLE_TIMEOUT {
            return false;
        }
        if !self
            .backend
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .peers
            .peers
            .contains_key(&self.id)
        {
            return false;
        }
        if !self.snapshot_retry_sent && self.session_started.elapsed() >= Duration::from_secs(5) {
            let answered = self
                .backend
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .notif_enabled
                .contains_key(&self.id);
            if !answered {
                let _ = write_frame(
                    self.tls,
                    &Message::NotificationsRequest {
                        protocol: WIRE_VERSION,
                    },
                );
            }
            self.snapshot_retry_sent = true;
        }
        self.backend.expire_volume_requests(&self.id, self.event);
        self.backend.expire_downloads_v2(&self.id, self.event);
        let expired = self.expire_pending_shares();
        for transfer_id in expired {
            (self.event)(StateEvent::ShareResult(ShareResult {
                device_id: DeviceId::new(format!("native:{}", self.id)),
                transfer_id,
                status: ShareStatus::Failed,
                reason: Some(ShareFailure::TimedOut),
            }));
        }
        true
    }

    fn expire_pending_shares(&self) -> Vec<String> {
        let mut inner = self.backend.lock_inner();
        let pending = inner.pending_shares.entry(self.id.clone()).or_default();
        let expired = take_expired_shares(pending, Instant::now());
        if let Some(queue) = inner.outbox.get_mut(&self.id) {
            let mut temps = Vec::new();
            queue.retain(|message| {
                let drop_it = match message {
                    Message::ShareUrl { transfer_id, .. }
                    | Message::ShareFile { transfer_id, .. } => expired.contains(transfer_id),
                    _ => false,
                };
                if drop_it {
                    temps.extend(clipboard_temp_path(message).cloned());
                }
                !drop_it
            });
            drop(inner);
            for temp in temps {
                let _ = fs::remove_file(temp);
            }
        }
        expired
    }

    fn drain_outbox(&mut self) -> Result<(), NativeError> {
        let (outbound, latest_generation) = {
            let mut inner = self.backend.lock_inner();
            let mut outbound = inner.outbox.remove(&self.id).unwrap_or_default();
            if !self.pages {
                for message in &mut outbound {
                    if let Message::ShareUrl { page_title, .. } = message {
                        *page_title = None;
                    }
                }
            }
            let generation = inner.call_generations.get(&self.id).copied();
            (outbound, generation)
        };
        let outbound: Vec<_> = outbound
            .into_iter()
            .filter(|message| match message {
                Message::CallControl {
                    generation: Some(stamped),
                    ..
                } => latest_generation == Some(*stamped),
                _ => true,
            })
            .collect();
        for (index, message) in outbound.iter().enumerate() {
            let share_id = match message {
                Message::ShareUrl { transfer_id, .. } | Message::ShareFile { transfer_id, .. } => {
                    Some(transfer_id)
                }
                _ => None,
            };
            let started = share_id.and_then(|transfer_id| {
                self.backend
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pending_shares
                    .get(&self.id)
                    .and_then(|pending| pending.get(transfer_id))
                    .copied()
            });
            if share_id.is_some() && started.is_none() {
                continue;
            }
            if let (Some(transfer_id), Some(started)) = (share_id, started)
                && started.elapsed() >= SHARE_RESULT_TIMEOUT
            {
                self.backend
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pending_shares
                    .entry(self.id.clone())
                    .or_default()
                    .remove(transfer_id);
                delete_clipboard_temp(message);
                (self.event)(StateEvent::ShareResult(ShareResult {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    transfer_id: transfer_id.clone(),
                    status: ShareStatus::Failed,
                    reason: Some(ShareFailure::TimedOut),
                }));
                continue;
            }
            if let Err(error) = write_frame(self.tls, message) {
                tracing::debug!(peer = %self.id, %error, "native notification command write failed");
                for remaining in outbound.iter().skip(index) {
                    delete_clipboard_temp(remaining);
                }
                return Err(error);
            }
            if let Message::CallControl {
                request_id, action, ..
            } = message
                && let Some(action) = match action.as_str() {
                    "place" => Some(CallAction::Place),
                    "answer" => Some(CallAction::Answer),
                    "decline" => Some(CallAction::Decline),
                    "hangup" => Some(CallAction::Hangup),
                    _ => None,
                }
            {
                self.backend
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pending_call_results
                    .entry(self.id.clone())
                    .or_default()
                    .insert(request_id.clone(), action);
            }
            if let Message::ShareFile {
                path,
                size,
                transfer_id,
                clipboard,
                markup,
                ..
            } = message
            {
                self.send_share_file(path, *size, transfer_id, *clipboard || *markup, started)?;
            }
        }
        Ok(())
    }

    fn send_share_file(
        &mut self,
        path: &PathBuf,
        size: u64,
        transfer_id: &str,
        clipboard: bool,
        started: Option<Instant>,
    ) -> Result<(), NativeError> {
        let temp = clipboard.then(|| path.clone());
        let cleanup = |temp: &Option<PathBuf>| {
            if let Some(path) = temp {
                let _ = fs::remove_file(path);
            }
        };
        let file = File::open(path).inspect_err(|_| cleanup(&temp))?;
        let metadata = file.metadata().inspect_err(|_| cleanup(&temp))?;
        if !metadata.is_file() || metadata.len() != size {
            cleanup(&temp);
            return Err(NativeError::InvalidFrame);
        }
        let started = started
            .ok_or(NativeError::InvalidFrame)
            .inspect_err(|_| cleanup(&temp))?;
        let device_id = DeviceId::new(format!("native:{}", self.id));
        let mut report_progress = |bytes_sent| {
            (self.event)(StateEvent::ShareProgress(ShareProgress {
                device_id: device_id.clone(),
                transfer_id: transfer_id.to_owned(),
                bytes_sent,
                total_bytes: size,
            }));
        };
        if let Err(error) = stream_file_until(
            &mut file.take(size),
            self.tls,
            size,
            started,
            &mut report_progress,
        ) {
            if error.kind() == std::io::ErrorKind::TimedOut {
                self.backend
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pending_shares
                    .entry(self.id.clone())
                    .or_default()
                    .remove(transfer_id);
                (self.event)(StateEvent::ShareResult(ShareResult {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    transfer_id: transfer_id.to_owned(),
                    status: ShareStatus::Failed,
                    reason: Some(ShareFailure::TimedOut),
                }));
            }
            cleanup(&temp);
            return Err(NativeError::Io(error));
        }
        if let Err(error) = self.tls.flush() {
            cleanup(&temp);
            return Err(NativeError::Io(error));
        }
        if clipboard {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }
}
