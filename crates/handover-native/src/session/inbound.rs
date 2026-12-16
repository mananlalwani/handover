use std::time::{Duration, Instant};

use handover_core::{
    BatteryState, CallCommandResult, CallEvent, CallState, Capability, ClipboardFile,
    ClipboardText, ConnectivityState, Contact, ContactsEvent, DeviceCommandAction,
    DeviceCommandResult, DeviceEvent, DeviceId, FilesystemEntry, FilesystemResult,
    PresentationCommand, ReceivedShare, RemoteInputAction, RemoteInputCommand, ShareFailure,
    ShareResult, ShareStatus, SharedResource, StateEvent, VolumeCommand,
};

use super::connection::SessionLoop;
use crate::limits::*;
use crate::protocol::*;
use crate::{
    NativeError, device, list_local_directory, native_custom_commands, run_native_custom_command,
    safe_command_name,
};

impl SessionLoop<'_> {
    pub(super) fn handle_inbound(&mut self, message: Message) -> Result<bool, NativeError> {
        match message {
            Message::AppList {
                protocol: WIRE_VERSION,
                request_id,
                enabled,
                truncated,
                apps,
            } => {
                self.last_received = Instant::now();
                let mut inner = self.backend.lock_inner();
                if inner
                    .app_queries
                    .get(&self.id)
                    .is_some_and(|query| query.id == request_id)
                    && let Some(query) = inner.app_queries.remove(&self.id)
                {
                    let result = if !enabled {
                        handover_core::DeviceApps::Disabled
                    } else {
                        if apps.len() > 512
                            || apps.iter().any(|app| {
                                !crate::valid_launcher_id(&app.id)
                                    || app.name.trim().is_empty()
                                    || app.name.len() > 256
                                    || app.name.chars().any(char::is_control)
                            })
                        {
                            return Err(NativeError::InvalidFrame);
                        }
                        handover_core::DeviceApps::Available { apps, truncated }
                    };
                    let _ = query.reply.send(result);
                }
                Ok(true)
            }
            Message::Webcam {
                protocol: WIRE_VERSION,
                part,
                jpeg_parts,
                data,
            } => {
                self.last_received = Instant::now();
                self.webcam.receive(part, jpeg_parts, data.as_deref());
                Ok(true)
            }
            Message::CastAudio {
                protocol: WIRE_VERSION,
                session_id,
                pcm,
            } => {
                if self.backend.phone_view_connected(&self.id, &session_id) {
                    self.last_received = Instant::now();
                    self.playback.receive(pcm.as_deref());
                }
                Ok(true)
            }
            Message::Microphone {
                protocol: WIRE_VERSION,
                pcm,
            } => {
                self.last_received = Instant::now();
                self.microphone.receive(pcm.as_deref());
                Ok(true)
            }
            Message::Ping {
                protocol: WIRE_VERSION,
            } => {
                self.last_received = Instant::now();
                write_frame(
                    self.tls,
                    &Message::Pong {
                        protocol: WIRE_VERSION,
                    },
                )?;
                Ok(true)
            }
            Message::Pong {
                protocol: WIRE_VERSION,
            } => {
                self.last_received = Instant::now();
                Ok(true)
            }
            Message::Revoke {
                protocol: WIRE_VERSION,
            } => {
                self.backend.unpair(&self.id)?;
                Ok(false)
            }
            msg @ (Message::PhotoImport { .. }
            | Message::CaptureReturn { .. }
            | Message::ShareUrl { .. }
            | Message::ShareFile { .. }
            | Message::ShareResult { .. }
            | Message::FilePreparingV2 { .. }
            | Message::FileInfoV2 { .. }
            | Message::FileChunkV2 { .. }
            | Message::FileErrorV2 { .. }
            | Message::FilesystemList { .. }
            | Message::FilesystemEntries { .. }
            | Message::FilesystemFailure { .. }) => {
                self.last_received = Instant::now();
                self.handle_share_or_file(msg)
            }
            msg @ (Message::VolumeState { .. }
            | Message::VolumeResult { .. }
            | Message::CustomCommandListRequest { .. }
            | Message::CustomCommandRequest { .. }
            | Message::DeviceCommandResult { .. }
            | Message::ScreensaverControl { .. }
            | Message::Battery { .. }
            | Message::Connectivity { .. }
            | Message::CallState { .. }
            | Message::CallResult { .. }) => {
                self.last_received = Instant::now();
                self.handle_device_or_call(msg)
            }
            msg @ (Message::PresentationControl { .. }
            | Message::VolumeControl { .. }
            | Message::RemoteInputControl { .. }
            | Message::ClipboardPost { .. }
            | Message::ClipboardFile { .. }) => {
                self.last_received = Instant::now();
                self.handle_input_or_clipboard(msg)
            }
            msg @ (Message::ContactsSync { .. }
            | Message::ContactsChunk { .. }
            | Message::ContactsError { .. }
            | Message::NotificationPost { .. }
            | Message::NotificationRemoved { .. }
            | Message::NotificationsSync { .. }
            | Message::MediaPost { .. }
            | Message::MediaRemoved { .. }
            | Message::MediaSync { .. }) => {
                self.last_received = Instant::now();
                self.handle_sync_or_media(msg)
            }
            msg @ (Message::AudioReady { .. }
            | Message::AudioControlsRequest { .. }
            | Message::DevUpdateRequest { .. }
            | Message::RemoteDesktopRequest { .. }
            | Message::RemoteDesktopSignal { .. }
            | Message::AudioRtcAnswer { .. }
            | Message::AudioProfileSet { .. }
            | Message::AudioReceiverState { .. }
            | Message::AudioDiagnostics { .. }
            | Message::AudioStreamSet { .. }
            | Message::AudioPlaybackToggle { .. }
            | Message::AudioPlaying { .. }
            | Message::AudioStop { .. }) => {
                self.last_received = Instant::now();
                self.handle_audio_or_remote(msg)
            }
            _ => Ok(false),
        }
    }

    fn handle_share_file(
        &mut self,
        transfer_id: String,
        name: String,
        size: u64,
    ) -> Result<(), NativeError> {
        let rejected =
            if !valid_transfer_id(&transfer_id) || !safe_share_name(&name) || name.len() > 255 {
                Some(ShareFailure::InvalidResource)
            } else if size > MAX_SHARE_SIZE {
                Some(ShareFailure::SizeLimit)
            } else {
                None
            };
        if let Some(reason) = rejected {
            let _ = write_frame(
                self.tls,
                &Message::ShareResult {
                    protocol: WIRE_VERSION,
                    transfer_id,
                    status: ShareStatus::Failed,
                    reason: Some(reason),
                },
            );
            return Err(NativeError::InvalidFrame);
        }
        let deadline = Instant::now() + INBOUND_TRANSFER_DEADLINE;
        let path = match self
            .backend
            .receive_share_file_until(self.tls, &name, size, deadline)
        {
            Ok(path) => path,
            Err(error) => {
                let reason = match &error {
                    NativeError::Io(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
                        ShareFailure::Interrupted
                    }
                    NativeError::Io(io)
                        if matches!(
                            io.kind(),
                            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                        ) =>
                    {
                        ShareFailure::TimedOut
                    }
                    _ => ShareFailure::Storage,
                };
                let _ = write_frame(
                    self.tls,
                    &Message::ShareResult {
                        protocol: WIRE_VERSION,
                        transfer_id,
                        status: ShareStatus::Failed,
                        reason: Some(reason),
                    },
                );
                return Err(error);
            }
        };
        (self.event)(StateEvent::ShareReceived(ReceivedShare {
            device_id: DeviceId::new(format!("native:{}", self.id)),
            resource: SharedResource::File {
                path: path.to_string_lossy().into_owned(),
            },
        }));
        write_frame(
            self.tls,
            &Message::ShareResult {
                protocol: WIRE_VERSION,
                transfer_id,
                status: ShareStatus::Completed,
                reason: None,
            },
        )
    }

    fn handle_filesystem_list(
        &mut self,
        request_id: String,
        path: String,
    ) -> Result<(), NativeError> {
        if !valid_transfer_id(&request_id) {
            return Err(NativeError::InvalidFrame);
        }
        let response = match list_local_directory(&self.id, &path) {
            Ok(mut entries) => {
                struct CountingWriter(usize);
                impl std::io::Write for CountingWriter {
                    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                        self.0 += buf.len();
                        Ok(buf.len())
                    }
                    fn flush(&mut self) -> std::io::Result<()> {
                        Ok(())
                    }
                }
                let fits = |slice: &[WireFileEntry]| -> bool {
                    #[derive(serde::Serialize)]
                    struct Candidate<'a> {
                        #[serde(rename = "type")]
                        kind: &'static str,
                        protocol: u32,
                        request_id: &'a str,
                        path: &'a str,
                        entries: &'a [WireFileEntry],
                        #[serde(skip_serializing_if = "Option::is_none")]
                        cursor_next: Option<&'a str>,
                    }
                    let mut counter = CountingWriter(0);
                    serde_json::to_writer(
                        &mut counter,
                        &Candidate {
                            kind: "filesystem_entries",
                            protocol: WIRE_VERSION,
                            request_id: &request_id,
                            path: &path,
                            entries: slice,
                            cursor_next: None,
                        },
                    )
                    .is_ok()
                        && counter.0 <= MAX_FRAME
                };
                if !entries.is_empty() && !fits(&entries) {
                    let mut lo = 0usize;
                    let mut hi = entries.len();
                    while lo < hi {
                        let mid = lo + (hi - lo).div_ceil(2);
                        if fits(&entries[..mid]) {
                            lo = mid;
                        } else {
                            hi = mid - 1;
                        }
                    }
                    entries.truncate(lo);
                }
                Message::FilesystemEntries {
                    protocol: WIRE_VERSION,
                    request_id: request_id.clone(),
                    path: path.clone(),
                    entries,
                    cursor_next: None,
                }
            }
            Err(_) => Message::FilesystemFailure {
                protocol: WIRE_VERSION,
                request_id,
                reason: "unavailable".into(),
                path: Some(path),
            },
        };
        write_frame(self.tls, &response)
    }

    fn finish_incoming(
        &mut self,
        transfer_id: String,
        result: Result<Option<std::path::PathBuf>, NativeError>,
    ) -> Result<(), NativeError> {
        let path = match result {
            Ok(path) => path,
            Err(error) => {
                let reason = match error {
                    NativeError::InvalidFrame => ShareFailure::InvalidResource,
                    NativeError::Io(ref e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                        ShareFailure::Interrupted
                    }
                    _ => ShareFailure::Storage,
                };
                let _ = write_frame(
                    self.tls,
                    &Message::ShareResult {
                        protocol: WIRE_VERSION,
                        transfer_id,
                        status: ShareStatus::Failed,
                        reason: Some(reason),
                    },
                );
                return Err(error);
            }
        };
        if let Some(path) = path {
            (self.event)(StateEvent::ShareReceived(ReceivedShare {
                device_id: DeviceId::new(format!("native:{}", self.id)),
                resource: SharedResource::File {
                    path: path.to_string_lossy().into_owned(),
                },
            }));
        }
        write_frame(
            self.tls,
            &Message::ShareResult {
                protocol: WIRE_VERSION,
                transfer_id,
                status: ShareStatus::Completed,
                reason: None,
            },
        )
    }

    fn handle_share_or_file(&mut self, message: Message) -> Result<bool, NativeError> {
        match message {
            Message::PhotoImport {
                protocol: WIRE_VERSION,
                transfer_id,
                size,
                mime,
            } => {
                if !valid_transfer_id(&transfer_id) {
                    return Err(NativeError::InvalidFrame);
                }
                let result = self.backend.receive_photo(self.tls, &mime, size);
                self.finish_incoming(transfer_id, result)?;
            }
            Message::CaptureReturn {
                protocol: WIRE_VERSION,
                transfer_id,
                size,
            } => {
                let result = self
                    .backend
                    .receive_capture(&self.id, &transfer_id, size, self.tls);
                self.finish_incoming(transfer_id, result)?;
            }
            Message::ShareUrl {
                protocol: WIRE_VERSION,
                transfer_id,
                url,
                page_title,
            } => {
                let origin = page_title
                    .as_deref()
                    .and_then(|t| crate::page_origin(&url, t));
                if !valid_transfer_id(&transfer_id)
                    || !valid_share_url(&url)
                    || page_title.is_some() != origin.is_some()
                {
                    write_frame(
                        self.tls,
                        &Message::ShareResult {
                            protocol: WIRE_VERSION,
                            transfer_id,
                            status: ShareStatus::Failed,
                            reason: Some(ShareFailure::InvalidResource),
                        },
                    )?;
                    return Ok(true);
                }
                (self.event)(StateEvent::ShareReceived(ReceivedShare {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    resource: match page_title.zip(origin) {
                        Some((title, origin)) => SharedResource::Page {
                            id: crate::new_transfer_id()?,
                            url,
                            title,
                            origin,
                        },
                        None => SharedResource::Url { url },
                    },
                }));
                write_frame(
                    self.tls,
                    &Message::ShareResult {
                        protocol: WIRE_VERSION,
                        transfer_id,
                        status: ShareStatus::Completed,
                        reason: None,
                    },
                )?;
            }
            Message::ShareFile {
                protocol: WIRE_VERSION,
                transfer_id,
                name,
                size,
                ..
            } => self.handle_share_file(transfer_id, name, size)?,
            Message::ShareResult {
                protocol: WIRE_VERSION,
                transfer_id,
                status,
                reason,
            } => {
                if !valid_transfer_id(&transfer_id)
                    || (status == ShareStatus::Completed && reason.is_some())
                    || (status == ShareStatus::Failed && reason.is_none())
                {
                    return Err(NativeError::InvalidFrame);
                }
                let was_pending = self
                    .backend
                    .lock_inner()
                    .pending_shares
                    .entry(self.id.clone())
                    .or_default()
                    .remove(&transfer_id)
                    .is_some();
                if was_pending {
                    (self.event)(StateEvent::ShareResult(ShareResult {
                        device_id: DeviceId::new(format!("native:{}", self.id)),
                        transfer_id,
                        status,
                        reason,
                    }));
                }
            }
            message @ (Message::FilePreparingV2 { .. }
            | Message::FileInfoV2 { .. }
            | Message::FileChunkV2 { .. }
            | Message::FileErrorV2 { .. }) => {
                self.backend
                    .handle_download_v2(&self.id, message, self.event)?;
            }
            Message::FilesystemList {
                protocol: WIRE_VERSION,
                request_id,
                path,
                ..
            } => self.handle_filesystem_list(request_id, path)?,
            Message::FilesystemEntries {
                protocol: WIRE_VERSION,
                request_id,
                path,
                entries,
                cursor_next,
            } => {
                if !valid_transfer_id(&request_id)
                    || !safe_browse_path(&path)
                    || entries.len() > 512
                {
                    return Err(NativeError::InvalidFrame);
                }
                let entries = entries
                    .into_iter()
                    .filter(|entry| safe_share_name(&entry.name))
                    .map(|entry| FilesystemEntry {
                        name: entry.name,
                        directory: entry.directory,
                        size: entry.size,
                    })
                    .collect();
                if self.backend.owns_download_listing(&self.id, &request_id) {
                    self.backend.download_listing(
                        &self.id,
                        &request_id,
                        &path,
                        crate::downloads_v2::DownloadListing {
                            entries,
                            cursor: cursor_next,
                            failure: None,
                        },
                        self.event,
                    )?;
                    return Ok(true);
                }
                (self.event)(StateEvent::Filesystem(FilesystemResult {
                    cursor_next,
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    request_id,
                    path,
                    entries,
                    failure: None,
                }));
            }
            Message::FilesystemFailure {
                protocol: WIRE_VERSION,
                request_id,
                path,
                reason,
            } => {
                if !valid_transfer_id(&request_id)
                    || reason.len() > 128
                    || path.as_ref().is_some_and(|p| !safe_browse_path(p))
                {
                    return Err(NativeError::InvalidFrame);
                }
                if self.backend.owns_download_listing(&self.id, &request_id) {
                    let reason = if reason == "permission_required" {
                        handover_core::FileDownloadFailure::PermissionRequired
                    } else {
                        handover_core::FileDownloadFailure::Unavailable
                    };
                    self.backend.download_listing(
                        &self.id,
                        &request_id,
                        path.as_deref().unwrap_or("."),
                        crate::downloads_v2::DownloadListing {
                            entries: Vec::new(),
                            cursor: None,
                            failure: Some(reason),
                        },
                        self.event,
                    )?;
                    return Ok(true);
                }
                (self.event)(StateEvent::Filesystem(FilesystemResult {
                    cursor_next: None,
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    request_id,
                    path: path.unwrap_or_else(|| ".".into()),
                    entries: Vec::new(),
                    failure: Some(reason),
                }));
            }

            _ => return Ok(false),
        }
        Ok(true)
    }

    fn emit_device_telemetry(
        &mut self,
        battery: Option<BatteryState>,
        connectivity: Option<ConnectivityState>,
    ) -> bool {
        let updated = {
            let mut inner = self.backend.lock_inner();
            if !inner.peers.peers.contains_key(&self.id) {
                return false;
            }
            if let Some(battery) = battery {
                inner.batteries.insert(self.id.clone(), battery);
            }
            if let Some(connectivity) = connectivity {
                inner.connectivity.insert(self.id.clone(), connectivity);
            }
            let mut updated = device(
                &self.peer,
                true,
                inner.batteries.get(&self.id).cloned(),
                inner.notif_enabled.get(&self.id).copied().unwrap_or(false),
                inner.media_enabled.get(&self.id).copied().unwrap_or(false),
            );
            updated.connectivity = inner.connectivity.get(&self.id).copied();
            if updated.connectivity.is_some() {
                updated.capabilities.insert(Capability::Connectivity);
            }
            updated
        };
        // Emit without the lock held: callbacks may call back into the backend.
        (self.event)(StateEvent::Device(DeviceEvent::Updated(updated)));
        true
    }

    fn handle_device_or_call(&mut self, message: Message) -> Result<bool, NativeError> {
        match message {
            Message::VolumeState {
                protocol: WIRE_VERSION,
                streams,
            } => {
                let kinds: std::collections::BTreeSet<_> = streams.iter().map(|s| s.kind).collect();
                if !self.peer.volume_control
                    || streams.len() > 4
                    || kinds.len() != streams.len()
                    || streams.iter().any(|s| {
                        s.max_level > 10_000 || s.min_level > s.level || s.level > s.max_level
                    })
                {
                    return Err(NativeError::InvalidFrame);
                }
                let state = handover_core::DeviceVolumeState {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    streams,
                };
                self.backend
                    .lock_inner()
                    .volume_states
                    .insert(self.id.clone(), state.clone());
                (self.event)(StateEvent::DeviceVolume(state));
            }
            Message::VolumeResult {
                protocol: WIRE_VERSION,
                request_id,
                accepted,
                failure,
            } => {
                if !valid_transfer_id(&request_id) || accepted == failure.is_some() {
                    return Err(NativeError::InvalidFrame);
                }
                if self
                    .backend
                    .lock_inner()
                    .volume_requests
                    .entry(self.id.clone())
                    .or_default()
                    .remove(&request_id)
                    .is_some()
                {
                    (self.event)(StateEvent::DeviceVolumeResult(
                        handover_core::DeviceVolumeResult {
                            device_id: DeviceId::new(format!("native:{}", self.id)),
                            request_id,
                            accepted,
                            failure,
                        },
                    ));
                }
            }
            Message::CustomCommandListRequest {
                protocol: WIRE_VERSION,
                request_id,
            } => {
                if !valid_transfer_id(&request_id) {
                    return Err(NativeError::InvalidFrame);
                }
                let names = native_custom_commands()
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect();
                write_frame(
                    self.tls,
                    &Message::CustomCommandList {
                        protocol: WIRE_VERSION,
                        request_id,
                        names,
                    },
                )?;
            }
            Message::CustomCommandRequest {
                protocol: WIRE_VERSION,
                request_id,
                name,
            } => {
                if !valid_transfer_id(&request_id) {
                    return Err(NativeError::InvalidFrame);
                }
                let result = if safe_command_name(&name) {
                    run_native_custom_command(&name)
                } else {
                    (false, None, Some("unknown_command".into()))
                };
                write_frame(
                    self.tls,
                    &Message::CustomCommandResult {
                        protocol: WIRE_VERSION,
                        request_id,
                        name,
                        accepted: result.0,
                        exit_code: result.1,
                        failure: result.2,
                    },
                )?;
            }
            Message::DeviceCommandResult {
                protocol: WIRE_VERSION,
                request_id,
                action,
                accepted,
                failure,
            } => {
                if !valid_transfer_id(&request_id)
                    || (accepted && failure.is_some())
                    || (!accepted && failure.is_none())
                {
                    return Err(NativeError::InvalidFrame);
                }
                (self.event)(StateEvent::DeviceCommandResult(DeviceCommandResult {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    request_id,
                    action,
                    accepted,
                    failure,
                }));
            }
            Message::ScreensaverControl {
                protocol: WIRE_VERSION,
                request_id,
                inhibit,
            } => {
                if !valid_transfer_id(&request_id) {
                    return Err(NativeError::InvalidFrame);
                }
                // The phone only requests; the daemon owns the inhibitor.
                // A release from a peer that never requested is still
                // accepted so both sides converge on awake policy.
                let mut inner = self.backend.lock_inner();
                if inhibit {
                    inner.screensaver_requests.insert(self.id.clone());
                } else {
                    inner.screensaver_requests.remove(&self.id);
                }
                drop(inner);
                (self.event)(StateEvent::DeviceCommandResult(DeviceCommandResult {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    request_id,
                    action: DeviceCommandAction::Screensaver,
                    accepted: true,
                    failure: None,
                }));
            }
            Message::Battery {
                protocol: WIRE_VERSION,
                percentage,
                charging,
            } => {
                let battery = BatteryState::new(percentage, charging)
                    .map_err(|_| NativeError::InvalidFrame)?;
                if !self.emit_device_telemetry(Some(battery), None) {
                    return Ok(false);
                }
            }
            Message::Connectivity {
                protocol: WIRE_VERSION,
                transport,
                validated,
                metered,
            } => {
                let connectivity = ConnectivityState {
                    transport,
                    validated,
                    metered,
                };
                if !self.emit_device_telemetry(None, Some(connectivity)) {
                    return Ok(false);
                }
            }
            Message::CallState {
                protocol: WIRE_VERSION,
                phase,
                controls,
                generation,
            } => {
                // The generation is the phone's own counter, not a daemon
                // guess: storing the received value keeps stamps and the
                // phone's execution check in one sequence.
                self.backend
                    .lock_inner()
                    .call_generations
                    .insert(self.id.clone(), generation);
                use handover_core::{CallObservation, CallPhase};
                if phase != CallPhase::Unknown
                    && self.recent.last().is_none_or(|last| last.phase != phase)
                    && (phase != CallPhase::Idle || !self.recent.is_empty())
                    && let Ok(now) =
                        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                {
                    if self.recent.len() >= 20 {
                        self.recent.remove(0);
                    }
                    self.recent.push(CallObservation {
                        phase,
                        observed_at_secs: now.as_secs(),
                    });
                }
                (self.event)(StateEvent::Call(CallEvent::Updated(CallState {
                    recent: self.recent.clone(),
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    phase,
                    controls,
                    generation,
                })));
            }
            Message::CallResult {
                protocol: WIRE_VERSION,
                request_id,
                action,
                accepted,
                failure,
            } => {
                let pending_action = self
                    .backend
                    .lock_inner()
                    .pending_call_results
                    .entry(self.id.clone())
                    .or_default()
                    .remove(&request_id);
                if !valid_transfer_id(&request_id)
                    || pending_action != Some(action)
                    || (accepted && failure.is_some())
                    || (!accepted && failure.is_none())
                {
                    return Err(NativeError::InvalidFrame);
                }
                (self.event)(StateEvent::CallCommandResult(CallCommandResult {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    request_id,
                    action,
                    accepted,
                    failure,
                }));
            }

            _ => return Ok(false),
        }
        Ok(true)
    }

    fn handle_input_or_clipboard(&mut self, message: Message) -> Result<bool, NativeError> {
        match message {
            Message::PresentationControl {
                protocol: WIRE_VERSION,
                session_id,
                action,
                delta_x,
                delta_y,
            } => {
                if delta_x.abs_diff(0) > 2000 || delta_y.abs_diff(0) > 2000 {
                    return Err(NativeError::InvalidFrame);
                }
                let command = PresentationCommand {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    action,
                    delta_x,
                    delta_y,
                };
                if let Some(session_id) = session_id
                    && self
                        .backend
                        .remote_desktop_input_allowed(&self.id, &session_id)
                {
                    (self.event)(StateEvent::RemoteDesktopControl {
                        session_id,
                        action: handover_core::RemoteDesktopAction::Presentation(command),
                    });
                }
            }
            Message::VolumeControl {
                protocol: WIRE_VERSION,
                action,
            } => {
                (self.event)(StateEvent::Volume(VolumeCommand {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    action,
                }));
            }
            Message::RemoteInputControl {
                protocol: WIRE_VERSION,
                session_id,
                action,
                delta_x,
                delta_y,
                button,
                text,
            } => {
                let valid = valid_remote_input(action, delta_x, delta_y, button, text.as_ref());
                if !valid {
                    return Err(NativeError::InvalidFrame);
                }
                let command = RemoteInputCommand {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    action,
                    delta_x,
                    delta_y,
                    button,
                    text,
                };
                if let Some(session_id) = session_id
                    && self
                        .backend
                        .remote_desktop_input_allowed(&self.id, &session_id)
                {
                    (self.event)(StateEvent::RemoteDesktopControl {
                        session_id,
                        action: handover_core::RemoteDesktopAction::Input(command),
                    });
                }
            }
            Message::ClipboardPost {
                protocol: WIRE_VERSION,
                text,
                html,
                uri,
            } => {
                let rich_size = text.len()
                    + html.as_ref().map_or(0, String::len)
                    + uri.as_ref().map_or(0, String::len);
                if text.len() <= 32 * 1024
                    && html.as_ref().is_none_or(|value| value.len() <= 32 * 1024)
                    && uri.as_ref().is_none_or(|value| value.len() <= 32 * 1024)
                    && rich_size <= 48 * 1024
                {
                    (self.event)(StateEvent::Clipboard(ClipboardText {
                        device_id: DeviceId::new(format!("native:{}", self.id)),
                        text,
                        html,
                        uri,
                    }));
                }
            }
            Message::ClipboardFile {
                protocol: WIRE_VERSION,
                transfer_id,
                name,
                size,
                mime,
            } => {
                if !valid_transfer_id(&transfer_id)
                    || size > 10 * 1024 * 1024
                    || !safe_share_name(&name)
                    || name.len() > 255
                    || mime.is_empty()
                    || mime.len() > 128
                {
                    let _ = write_frame(
                        self.tls,
                        &Message::ClipboardResult {
                            protocol: WIRE_VERSION,
                            transfer_id,
                            status: ShareStatus::Failed,
                            reason: Some(ShareFailure::InvalidResource),
                        },
                    );
                    return Err(NativeError::InvalidFrame);
                }
                let path = match self.backend.receive_share_file(self.tls, &name, size) {
                    Ok(path) => path,
                    Err(error) => {
                        let reason = match &error {
                            NativeError::Io(io)
                                if io.kind() == std::io::ErrorKind::UnexpectedEof =>
                            {
                                ShareFailure::Interrupted
                            }
                            _ => ShareFailure::Storage,
                        };
                        let _ = write_frame(
                            self.tls,
                            &Message::ClipboardResult {
                                protocol: WIRE_VERSION,
                                transfer_id,
                                status: ShareStatus::Failed,
                                reason: Some(reason),
                            },
                        );
                        return Err(error);
                    }
                };
                (self.event)(StateEvent::ClipboardFile(ClipboardFile {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    path: path.to_string_lossy().into_owned(),
                    mime,
                }));
                write_frame(
                    self.tls,
                    &Message::ClipboardResult {
                        protocol: WIRE_VERSION,
                        transfer_id,
                        status: ShareStatus::Completed,
                        reason: None,
                    },
                )?;
            }

            _ => return Ok(false),
        }
        Ok(true)
    }

    fn handle_sync_or_media(&mut self, message: Message) -> Result<bool, NativeError> {
        match message {
            Message::ContactsSync {
                protocol: WIRE_VERSION,
                contacts,
                complete,
            } => {
                self.contact_chunks = crate::contacts::ContactChunks::default();
                let device_id = DeviceId::new(format!("native:{}", self.id));
                if !complete {
                    (self.event)(StateEvent::Contacts(ContactsEvent::SyncFailed {
                        device_id,
                        failure: handover_core::ContactsSyncFailure::TooLarge,
                    }));
                    return Ok(true);
                }
                let contacts = contacts
                    .into_iter()
                    .map(|contact| Contact {
                        device_id: device_id.clone(),
                        local_id: contact.local_id,
                        display_name: contact.display_name,
                        phones: contact.phones,
                        emails: contact.emails,
                        photo: contact.photo,
                    })
                    .collect();
                (self.event)(StateEvent::Contacts(ContactsEvent::Synced {
                    device_id,
                    contacts,
                }));
            }
            Message::ContactsChunk {
                protocol: WIRE_VERSION,
                generation,
                index,
                done,
                contacts,
            } => {
                let device_id = DeviceId::new(format!("native:{}", self.id));
                match self
                    .contact_chunks
                    .push(generation, index, done, contacts, Instant::now())
                {
                    Ok(Some(contacts)) => {
                        let contacts = contacts
                            .into_iter()
                            .map(|contact| Contact {
                                device_id: device_id.clone(),
                                local_id: contact.local_id,
                                display_name: contact.display_name,
                                phones: contact.phones,
                                emails: contact.emails,
                                photo: contact.photo,
                            })
                            .collect();
                        (self.event)(StateEvent::Contacts(ContactsEvent::Synced {
                            device_id,
                            contacts,
                        }));
                    }
                    Ok(None) => {}
                    Err(failure) => (self.event)(StateEvent::Contacts(ContactsEvent::SyncFailed {
                        device_id,
                        failure,
                    })),
                }
            }
            Message::ContactsError {
                protocol: WIRE_VERSION,
                generation,
                failure,
            } => {
                self.contact_chunks.abort(&generation);
                (self.event)(StateEvent::Contacts(ContactsEvent::SyncFailed {
                    device_id: DeviceId::new(format!("native:{}", self.id)),
                    failure,
                }));
            }
            Message::NotificationPost {
                protocol: WIRE_VERSION,
                key,
                app,
                title,
                body,
                clearable,
                actions,
                reply_supported,
                progress,
            } => {
                self.backend.handle_notification_post(
                    &self.peer,
                    WireNotification {
                        key,
                        app,
                        title,
                        body,
                        clearable,
                        actions,
                        reply_supported,
                        progress,
                    },
                    self.event,
                )?;
            }
            Message::NotificationRemoved {
                protocol: WIRE_VERSION,
                key,
            } => {
                self.backend
                    .handle_notification_removed(&self.peer, &key, self.event)?;
            }
            Message::NotificationsSync {
                protocol: WIRE_VERSION,
                enabled,
                notifications,
            } => {
                self.backend.handle_notifications_sync(
                    &self.peer,
                    enabled,
                    notifications,
                    self.event,
                )?;
            }
            Message::MediaPost {
                protocol: WIRE_VERSION,
                player,
                application,
                title,
                artist,
                album,
                playback,
                position_ms,
                duration_ms,
                controls,
            } => {
                self.backend.handle_media_post(
                    &self.peer,
                    WireMediaSession {
                        player,
                        application,
                        title,
                        artist,
                        album,
                        playback,
                        position_ms,
                        duration_ms,
                        controls,
                    },
                    self.event,
                )?;
            }
            Message::MediaRemoved {
                protocol: WIRE_VERSION,
                player,
            } => {
                self.backend
                    .handle_media_removed(&self.peer, &player, self.event)?;
            }
            Message::MediaSync {
                protocol: WIRE_VERSION,
                sessions,
            } => {
                self.backend
                    .handle_media_sync(&self.peer, sessions, self.event)?;
            }

            _ => return Ok(false),
        }
        Ok(true)
    }

    fn handle_audio_or_remote(&mut self, message: Message) -> Result<bool, NativeError> {
        match message {
            Message::AudioReady {
                silence_standby,
                realtime,
                pause_request,
                ..
            } => {
                if pause_request
                    .as_ref()
                    .is_some_and(|request| !valid_transfer_id(request))
                {
                    return Err(NativeError::InvalidFrame);
                }
                if !realtime {
                    return Ok(false);
                }
                self.backend
                    .audio_ready(&self.id, pause_request.is_some(), self.event);
                self.backend
                    .set_silence_standby_support(&self.id, silence_standby);
                if let Some(request_id) = pause_request {
                    self.backend.audio_stream_result(&self.id, request_id, true);
                }
            }
            Message::AudioControlsRequest {
                protocol: WIRE_VERSION,
                request_id,
                change,
            } => {
                if !valid_transfer_id(&request_id) {
                    return Err(NativeError::InvalidFrame);
                }
                (self.event)(StateEvent::AudioControlRequest {
                    device_id: handover_core::DeviceId::new(format!("native:{}", self.id)),
                    request_id,
                    change,
                });
            }
            Message::DevUpdateRequest {
                protocol: WIRE_VERSION,
                request_id,
                installed_version,
            } => {
                if handover_core::channel::is_dev() && valid_transfer_id(&request_id) {
                    if self
                        .last_dev_update
                        .is_some_and(|last| last.elapsed() < Duration::from_secs(5))
                    {
                        let _ = self.backend.queue_simple(
                            &self.id,
                            Message::DevUpdateResult {
                                protocol: WIRE_VERSION,
                                request_id,
                                status: "busy".into(),
                                version_code: 0,
                                commit: String::new(),
                                built_at: String::new(),
                            },
                        );
                    } else {
                        self.last_dev_update = Some(Instant::now());
                        self.backend
                            .dev_update(&self.id, request_id, installed_version);
                    }
                }
            }
            Message::RemoteDesktopRequest {
                protocol: WIRE_VERSION,
                session_id,
                target,
                mode,
            } => {
                self.backend
                    .receive_remote_desktop_request(&self.id, session_id, target, mode);
            }
            Message::RemoteDesktopSignal {
                protocol: WIRE_VERSION,
                session_id,
                signal,
            } => {
                self.backend
                    .receive_remote_desktop_signal(&self.id, &session_id, signal);
            }
            Message::AudioRtcAnswer { stream_id, sdp, .. } => {
                self.backend.audio_rtc_answer(&self.id, &stream_id, sdp);
            }
            Message::AudioProfileSet {
                protocol: WIRE_VERSION,
                profile,
                request_id,
            } => {
                if request_id
                    .as_ref()
                    .is_some_and(|request| !valid_transfer_id(request))
                {
                    return Err(NativeError::InvalidFrame);
                }
                let result = self
                    .backend
                    .set_audio_profile(&self.id, profile, self.event.clone());
                if let Some(request_id) = request_id {
                    self.backend
                        .audio_stream_result(&self.id, request_id, result.is_ok());
                }
            }
            Message::AudioReceiverState {
                protocol: WIRE_VERSION,
                stream_id,
                state,
            } => {
                self.backend
                    .audio_receiver_state(&self.id, &stream_id, state, self.event);
            }
            Message::AudioDiagnostics {
                protocol: WIRE_VERSION,
                stream_id,
                diagnostics,
            } => {
                self.backend.audio_receiver_diagnostics(
                    &self.id,
                    &stream_id,
                    diagnostics,
                    self.event,
                );
            }
            Message::AudioStreamSet {
                protocol: WIRE_VERSION,
                enabled,
                request_id,
            } => {
                if request_id
                    .as_ref()
                    .is_some_and(|request| !valid_transfer_id(request))
                {
                    return Err(NativeError::InvalidFrame);
                }
                // The authenticated control session chooses its own receiver only.
                let result =
                    self.backend
                        .set_audio_from_phone(&self.id, enabled, self.event.clone());
                if let Some(request_id) = request_id {
                    self.backend
                        .audio_stream_result(&self.id, request_id, result.is_ok());
                }
            }
            Message::AudioPlaybackToggle {
                protocol: WIRE_VERSION,
                request_id,
                stream_id,
            } => {
                if request_id
                    .as_ref()
                    .is_some_and(|request| !valid_transfer_id(request))
                {
                    return Err(NativeError::InvalidFrame);
                }
                self.backend
                    .audio_playback_request(&self.id, &stream_id, request_id, self.event);
            }
            Message::AudioPlaying { stream_id, .. } => {
                self.backend.audio_playing(&self.id, &stream_id, self.event);
            }
            Message::AudioStop { stream_id, .. } => {
                self.backend.finish_audio(
                    &self.id,
                    &stream_id,
                    handover_core::AudioStreamPhase::Idle,
                    self.event,
                );
            }

            _ => return Ok(false),
        }
        Ok(true)
    }
}

fn valid_remote_input(
    action: RemoteInputAction,
    delta_x: i32,
    delta_y: i32,
    button: u8,
    text: Option<&String>,
) -> bool {
    match action {
        RemoteInputAction::Move => delta_x.unsigned_abs() <= 2000 && delta_y.unsigned_abs() <= 2000,
        RemoteInputAction::Click => (1..=5).contains(&button),
        RemoteInputAction::Scroll => delta_y.unsigned_abs() <= 20,
        RemoteInputAction::Type => text.is_some_and(|value| value.len() <= 512),
    }
}

#[cfg(test)]
mod remote_input_validation_tests {
    use super::valid_remote_input;
    use handover_core::RemoteInputAction;

    #[test]
    fn move_rejects_i32_min_and_accepts_inclusive_boundary() {
        assert!(!valid_remote_input(
            RemoteInputAction::Move,
            i32::MIN,
            0,
            0,
            None
        ));
        assert!(!valid_remote_input(
            RemoteInputAction::Move,
            0,
            i32::MIN,
            0,
            None
        ));
        assert!(valid_remote_input(
            RemoteInputAction::Move,
            -2000,
            2000,
            0,
            None
        ));
        assert!(!valid_remote_input(
            RemoteInputAction::Move,
            2001,
            0,
            0,
            None
        ));
    }
}
