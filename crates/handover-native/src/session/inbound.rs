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
            msg @ (Message::ShareUrl { .. }
            | Message::ShareFile { .. }
            | Message::ShareResult { .. }
            | Message::FilePreparingV2 { .. }
            | Message::FileInfoV2 { .. }
            | Message::FileChunkV2 { .. }
            | Message::FileErrorV2 { .. }
            | Message::FileRequestFailure { .. }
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

    fn handle_share_or_file(&mut self, message: Message) -> Result<bool, NativeError> {
        match message {
            Message::ShareUrl {
                protocol: WIRE_VERSION,
                transfer_id,
                url,
            } => {
                if !valid_transfer_id(&transfer_id) || !valid_share_url(&url) {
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
                    resource: SharedResource::Url { url },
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
            } => {
                let rejected = if !valid_transfer_id(&transfer_id)
                    || !safe_share_name(&name)
                    || name.len() > 255
                {
                    Some(ShareFailure::InvalidResource)
                } else if size > MAX_SHARE_SIZE {
                    Some(ShareFailure::SizeLimit)
                } else {
                    None
                };
                if let Some(reason) = rejected {
                    let download_reason = if reason == ShareFailure::SizeLimit {
                        handover_core::FileDownloadFailure::SizeLimit
                    } else {
                        handover_core::FileDownloadFailure::InvalidResource
                    };
                    if let Some(download) = self.backend.finish_download(
                        &self.id,
                        &transfer_id,
                        handover_core::FileDownloadState::Failed {
                            reason: download_reason,
                        },
                    ) {
                        (self.event)(StateEvent::FileDownload(download));
                    }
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
                let requested = match self.backend.download_started(&self.id, &transfer_id, &name) {
                    Ok(download) => download,
                    Err(error) => {
                        if let Some(download) = self.backend.finish_download(
                            &self.id,
                            &transfer_id,
                            handover_core::FileDownloadState::Failed {
                                reason: handover_core::FileDownloadFailure::InvalidResource,
                            },
                        ) {
                            (self.event)(StateEvent::FileDownload(download));
                        }
                        return Err(error);
                    }
                };
                if let Some(download) = &requested {
                    (self.event)(StateEvent::FileDownload(download.clone()));
                }
                let deadline = self
                    .backend
                    .inner
                    .lock()
                    .unwrap()
                    .pending_downloads
                    .get(&self.id)
                    .and_then(|p| p.get(&transfer_id))
                    .map_or(Instant::now() + INBOUND_TRANSFER_DEADLINE, |p| {
                        p.started + SHARE_RESULT_TIMEOUT
                    });
                let path = match self
                    .backend
                    .receive_share_file_until(self.tls, &name, size, deadline)
                {
                    Ok(path) => path,
                    Err(error) => {
                        let reason = match &error {
                            NativeError::Io(io)
                                if io.kind() == std::io::ErrorKind::UnexpectedEof =>
                            {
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
                        if let Some(download) = self.backend.finish_download(
                            &self.id,
                            &transfer_id,
                            handover_core::FileDownloadState::Failed {
                                reason: match reason {
                                    ShareFailure::Interrupted => {
                                        handover_core::FileDownloadFailure::Interrupted
                                    }
                                    ShareFailure::TimedOut => {
                                        handover_core::FileDownloadFailure::TimedOut
                                    }
                                    _ => handover_core::FileDownloadFailure::Storage,
                                },
                            },
                        ) {
                            (self.event)(StateEvent::FileDownload(download));
                        }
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
                if let Some(download) = self.backend.finish_download(
                    &self.id,
                    &transfer_id,
                    handover_core::FileDownloadState::Completed {
                        path: path.to_string_lossy().into_owned(),
                    },
                ) {
                    (self.event)(StateEvent::FileDownload(download));
                }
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
                )?;
            }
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
                    .inner
                    .lock()
                    .unwrap()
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
            Message::FileRequestFailure {
                protocol: WIRE_VERSION,
                transfer_id,
                reason,
            } => {
                if !valid_transfer_id(&transfer_id) {
                    return Err(NativeError::InvalidFrame);
                }
                if let Some(download) = self.backend.finish_download(
                    &self.id,
                    &transfer_id,
                    handover_core::FileDownloadState::Failed { reason },
                ) {
                    (self.event)(StateEvent::FileDownload(download));
                }
            }
            Message::FilesystemList {
                protocol: WIRE_VERSION,
                request_id,
                path,
                ..
            } => {
                if !valid_transfer_id(&request_id) {
                    return Err(NativeError::InvalidFrame);
                }
                let response = match list_local_directory(&self.id, &path) {
                    Ok(mut entries) => {
                        let mut response = Message::FilesystemEntries {
                            protocol: WIRE_VERSION,
                            request_id: request_id.clone(),
                            path: path.clone(),
                            entries: Vec::new(),
                            cursor_next: None,
                        };
                        while !entries.is_empty() {
                            let candidate = Message::FilesystemEntries {
                                protocol: WIRE_VERSION,
                                request_id: request_id.clone(),
                                path: path.clone(),
                                entries: entries.clone(),
                                cursor_next: None,
                            };
                            if serde_json::to_vec(&candidate)
                                .is_ok_and(|encoded| encoded.len() <= MAX_FRAME)
                            {
                                response = candidate;
                                break;
                            }
                            let next_len = (entries.len() / 2).max(entries.len() - 1);
                            entries.truncate(next_len);
                        }
                        response
                    }
                    Err(_) => Message::FilesystemFailure {
                        protocol: WIRE_VERSION,
                        request_id,
                        reason: "unavailable".into(),
                        path: Some(path),
                    },
                };
                write_frame(self.tls, &response)?;
            }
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
                    .inner
                    .lock()
                    .unwrap()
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
                    .inner
                    .lock()
                    .unwrap()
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
                let mut inner = self.backend.inner.lock().unwrap();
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
                let updated = {
                    let mut inner = self.backend.inner.lock().unwrap();
                    if !inner.peers.peers.contains_key(&self.id) {
                        return Ok(false);
                    }
                    inner.batteries.insert(self.id.clone(), battery);
                    let notifications_supported =
                        inner.notif_enabled.get(&self.id).copied().unwrap_or(false);
                    let media_supported =
                        inner.media_enabled.get(&self.id).copied().unwrap_or(false);
                    let mut updated = device(
                        &self.peer,
                        true,
                        Some(battery),
                        notifications_supported,
                        media_supported,
                    );
                    updated.connectivity = inner.connectivity.get(&self.id).copied();
                    if updated.connectivity.is_some() {
                        updated.capabilities.insert(Capability::Connectivity);
                    }
                    updated
                };
                // Emit without the lock held: callbacks may call back
                // into the backend.
                (self.event)(StateEvent::Device(DeviceEvent::Updated(updated)));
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
                let updated = {
                    let mut inner = self.backend.inner.lock().unwrap();
                    if !inner.peers.peers.contains_key(&self.id) {
                        return Ok(false);
                    }
                    inner.connectivity.insert(self.id.clone(), connectivity);
                    let mut updated = device(
                        &self.peer,
                        true,
                        inner.batteries.get(&self.id).cloned(),
                        inner.notif_enabled.get(&self.id).copied().unwrap_or(false),
                        inner.media_enabled.get(&self.id).copied().unwrap_or(false),
                    );
                    updated.connectivity = Some(connectivity);
                    updated.capabilities.insert(Capability::Connectivity);
                    updated
                };
                // Emit without the lock held: callbacks may call back
                // into the backend.
                (self.event)(StateEvent::Device(DeviceEvent::Updated(updated)));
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
                    .inner
                    .lock()
                    .unwrap()
                    .call_generations
                    .insert(self.id.clone(), generation);
                (self.event)(StateEvent::Call(CallEvent::Updated(CallState {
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
                    .inner
                    .lock()
                    .unwrap()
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
                managed,
                pause_request,
                ..
            } => {
                if pause_request
                    .as_ref()
                    .is_some_and(|request| !valid_transfer_id(request))
                {
                    return Err(NativeError::InvalidFrame);
                }
                self.backend.audio_ready(
                    &self.id,
                    realtime,
                    managed,
                    pause_request.is_some(),
                    self.event,
                );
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
