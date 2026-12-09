use std::fs::{self, Permissions};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use handover_core::{Capability, DeviceId, MediaCommand, NotificationCommand, StateEvent};
use handover_ipc::{
    ErrorCode, IpcError, Method, PROTOCOL_VERSION, Request, ServerMessage, ServerPayload,
    read_json_line, runtime_directory, socket_path, write_json_line,
};
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncWrite, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, broadcast};
use tokio::time::{Duration, timeout};
use tracing::{debug, warn};
use url::Url;

use crate::messaging::{HistoryGap, MessagingValidationError};
use crate::messaging_backend::{HelperCallError, MessagingHub};
use crate::state::{CommandValidationError, MediaValidationError, StateSnapshot, StateStore};
use crate::{apply_backend_event, native_backend};
use handover_core::DeviceEvent;
use handover_core::{ConversationId, MessageId, MessagingAccountId, MessagingCommand};

mod calls;
mod connection;
mod devices;
mod local_messages;
mod media;
mod messaging;
mod notifications;
mod protocol;
mod transfers;

use calls::*;
use connection::*;
use devices::*;
use media::*;
use messaging::*;
use notifications::*;
use protocol::*;
use transfers::*;

pub(crate) const EVENT_CAPACITY: usize = 64;
pub(crate) const MAX_CLIENTS: usize = 64;
pub(crate) const PRE_SUBSCRIPTION_TIMEOUT: Duration = Duration::from_secs(15);
/// Preferred history-page budget. Large pages are cut newest first, with a
/// cursor to the oldest retained message. A single admitted message may use
/// the IPC hard line bound when normalization grew it past the helper limit.
pub(crate) const MAX_HISTORY_LINE_BYTES: usize = 768 * 1024;
pub(crate) const MAX_OUTGOING_CHUNK_ITEMS: usize = 256;

/// Batch at the existing line target, with bounded headroom for one record.
fn fits_collection_line(encoded_len: usize, records: usize) -> bool {
    encoded_len < handover_ipc::PREFERRED_LINE_BYTES
        || (records == 1 && encoded_len < handover_ipc::MAX_LINE_BYTES)
}

/// Cut a history page to the line budget, newest messages first. The
/// returned cursor addresses the oldest kept message, so the next
/// page overlaps the cut instead of skipping it.
pub(crate) fn fit_history_page(
    conversation_id: &ConversationId,
    mut messages: Vec<handover_core::Message>,
    mut cursor_next: Option<String>,
) -> (Vec<handover_core::Message>, Option<String>) {
    if messages.len() <= 1 {
        return (messages, cursor_next);
    }
    let item_lens: Vec<usize> = messages
        .iter()
        .map(|message| {
            serde_json::to_vec(message)
                .map(|v| v.len())
                .unwrap_or(MAX_HISTORY_LINE_BYTES + 1)
        })
        .collect();
    let envelope_len = |cursor: &Option<String>| {
        serde_json::to_vec(&ServerMessage::new(ServerPayload::History {
            conversation_id: conversation_id.clone(),
            messages: Vec::new(),
            cursor_next: cursor.clone(),
        }))
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
    };
    let total_items: usize = item_lens.iter().sum::<usize>() + messages.len().saturating_sub(1);
    if envelope_len(&cursor_next).saturating_add(total_items) <= MAX_HISTORY_LINE_BYTES {
        return (messages, cursor_next);
    }
    // Keep the newest suffix that fits within MAX_HISTORY_LINE_BYTES.
    let mut suffix_bytes = 0usize;
    let mut keep_start = messages.len() - 1;
    for index in (0..messages.len()).rev() {
        let add = item_lens[index] + usize::from(index + 1 < messages.len());
        let next_bytes = suffix_bytes.saturating_add(add);
        let candidate_cursor = if index == 0 {
            cursor_next.clone()
        } else {
            Some(messages[index].id.local_id.clone())
        };
        if envelope_len(&candidate_cursor).saturating_add(next_bytes) <= MAX_HISTORY_LINE_BYTES {
            suffix_bytes = next_bytes;
            keep_start = index;
        } else {
            break;
        }
    }
    if keep_start > 0 {
        messages.drain(..keep_start);
        cursor_next = messages.first().map(|message| message.id.local_id.clone());
    }
    (messages, cursor_next)
}

#[derive(Default)]
pub(crate) struct SubscriptionFlags {
    audio: bool,
    phone_audio: bool,
    shares: bool,
    media: bool,
    messages: bool,
}

pub(crate) struct IpcServer {
    listener: UnixListener,
    socket_path: PathBuf,
    state: Arc<RwLock<StateStore>>,
    events: broadcast::Sender<StateEvent>,
    messaging: Option<MessagingHub>,
    client_slots: Arc<Semaphore>,
}

impl IpcServer {
    pub(crate) async fn bind(
        state: Arc<RwLock<StateStore>>,
        events: broadcast::Sender<StateEvent>,
    ) -> Result<Self, ServerError> {
        let directory = runtime_directory()?;
        tokio::fs::create_dir_all(&directory)
            .await
            .map_err(|error| {
                std::io::Error::new(error.kind(), format!("creating IPC directory: {error}"))
            })?;
        tokio::fs::set_permissions(&directory, Permissions::from_mode(0o700))
            .await
            .map_err(|error| {
                std::io::Error::new(error.kind(), format!("securing IPC directory: {error}"))
            })?;
        Self::bind_at(socket_path()?, state, events, None).await
    }

    pub(crate) fn with_messaging(mut self, hub: MessagingHub) -> Self {
        self.messaging = Some(hub);
        self
    }

    async fn bind_at(
        path: PathBuf,
        state: Arc<RwLock<StateStore>>,
        events: broadcast::Sender<StateEvent>,
        messaging: Option<MessagingHub>,
    ) -> Result<Self, ServerError> {
        remove_stale_socket(&path).await?;
        let listener = UnixListener::bind(&path).map_err(|error| {
            std::io::Error::new(error.kind(), format!("binding IPC socket: {error}"))
        })?;
        tokio::fs::set_permissions(&path, Permissions::from_mode(0o600))
            .await
            .map_err(|error| {
                std::io::Error::new(error.kind(), format!("securing IPC socket: {error}"))
            })?;
        Ok(Self {
            listener,
            socket_path: path,
            state,
            events,
            messaging,
            client_slots: Arc::new(Semaphore::new(MAX_CLIENTS)),
        })
    }

    pub(crate) async fn run(&self) -> Result<(), ServerError> {
        let mut retry_delay = Duration::from_millis(50);
        loop {
            let (stream, _address) = match self.listener.accept().await {
                Ok(connection) => {
                    retry_delay = Duration::from_millis(50);
                    connection
                }
                Err(error) => {
                    warn!(%error, "IPC accept failed; retrying");
                    tokio::time::sleep(retry_delay).await;
                    retry_delay = (retry_delay * 2).min(Duration::from_secs(1));
                    continue;
                }
            };
            let state = Arc::clone(&self.state);
            let events = self.events.clone();
            let messaging = self.messaging.clone();
            let client_slots = Arc::clone(&self.client_slots);
            let Ok(client_slot) = client_slots.try_acquire_owned() else {
                debug!("IPC client limit reached; rejecting connection");
                continue;
            };
            tokio::spawn(async move {
                let _client_slot = client_slot;
                if let Err(error) = handle_client(stream, state, events, messaging).await {
                    debug!(%error, "IPC client disconnected");
                }
            });
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.socket_path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            warn!(%error, path = %self.socket_path.display(), "failed to remove IPC socket");
        }
    }
}

#[derive(Debug, Error)]
pub(crate) enum ServerError {
    #[error(transparent)]
    Ipc(#[from] IpcError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("another handoverd is already listening at {0}")]
    AlreadyRunning(PathBuf),
    #[error("refusing to remove non-socket path {0}")]
    UnsafeSocketPath(PathBuf),
}

async fn handle_request_result<W>(
    request: Result<Option<Request>, IpcError>,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    messaging: &Option<MessagingHub>,
    subscription: &mut Option<broadcast::Receiver<StateEvent>>,
    flags: &mut SubscriptionFlags,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let request = match request {
        Ok(Some(request)) => request,
        Ok(None) => return Ok(false),
        Err(IpcError::Json(error)) => {
            write_json_line(
                writer,
                &ServerMessage::protocol_error(ErrorCode::MalformedRequest, error.to_string()),
            )
            .await?;
            return Ok(true);
        }
        Err(error @ IpcError::LineTooLong) => {
            write_json_line(
                writer,
                &ServerMessage::protocol_error(ErrorCode::MalformedRequest, error.to_string()),
            )
            .await?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    };

    if request.protocol != PROTOCOL_VERSION {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::UnsupportedProtocol,
                format!("supported protocol is {PROTOCOL_VERSION}"),
            ),
        )
        .await?;
        return Ok(true);
    }

    let audio_enable = matches!(request.method, Method::AudioStart { .. });
    let response = match request.method {
        Method::PhoneAudioSubscribe => {
            flags.phone_audio = true;
            if subscription.is_none() {
                *subscription = Some(events.subscribe());
            }
            ServerPayload::CallAudioControls {
                controls: state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .call_audio_controls
                    .clone()
                    .unwrap_or_default(),
            }
        }
        Method::AudioSubscribe => {
            flags.audio = true;
            if subscription.is_none() {
                *subscription = Some(events.subscribe());
            }
            ServerPayload::AudioStreams {
                streams: native_backend().map_or_else(Vec::new, |native| native.audio_streams()),
            }
        }
        Method::AudioList => ServerPayload::AudioStreams {
            streams: native_backend().map_or_else(Vec::new, |native| native.audio_streams()),
        },
        Method::AudioControls => audio_controls_response(None, events).await,
        Method::AudioConfigure { change } => audio_controls_response(Some(change), events).await,
        Method::AudioProfile { device_id, profile } => {
            let audio_state = state.clone();
            let audio_events = events.clone();
            let callback = std::sync::Arc::new(move |event| {
                apply_backend_event(&audio_state, &audio_events, event)
            });
            native_command_response(
                native_backend().map(|native| {
                    device_id
                        .as_str()
                        .strip_prefix("native:")
                        .ok_or(handover_native::NativeCommandError::Offline)
                        .and_then(|peer| native.set_audio_profile(peer, profile, callback))
                }),
                "audio profile",
            )
        }
        Method::AudioStart { device_id } | Method::AudioStop { device_id } => {
            let enable = audio_enable;
            let Some(peer) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(
                        ErrorCode::UnknownDevice,
                        "audio receiver unavailable",
                    ),
                )
                .await?;
                return Ok(true);
            };
            let audio_state = state.clone();
            let audio_events = events.clone();
            let callback = std::sync::Arc::new(move |event| {
                apply_backend_event(&audio_state, &audio_events, event)
            });
            native_command_response(
                native_backend().map(|native| {
                    if enable {
                        native.start_audio(peer, callback)
                    } else {
                        native.stop_audio(peer, callback)
                    }
                }),
                "audio stream",
            )
        }
        Method::Hello => ServerPayload::Hello {
            supported_protocols: vec![PROTOCOL_VERSION],
        },
        Method::TransfersList => {
            let activities = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .transfer_activity
                .snapshot();
            protocol::write_list_response(
                writer,
                activities,
                |activities| ServerPayload::TransferActivity {
                    activities: activities.to_vec(),
                },
                |activities, done| ServerPayload::TransferActivityChunk {
                    activities: activities.to_vec(),
                    done,
                },
            )
            .await?;
            return Ok(true);
        }
        Method::FileDownload {
            device_id,
            path,
            kind,
        } => {
            if let Some(peer_id) = device_id.as_str().strip_prefix("native:") {
                let target = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_device(&device_id)
                    .cloned();
                match target {
                    None => ServerPayload::Error {
                        code: ErrorCode::UnknownDevice,
                        message: "phone is not known".into(),
                        conversation_id: None,
                    },
                    Some(device) if !device.connected || !device.paired => ServerPayload::Error {
                        code: ErrorCode::DeviceDisconnected,
                        message: "phone is disconnected".into(),
                        conversation_id: None,
                    },
                    Some(device) if !device.capabilities.contains(&Capability::FileDownload) => {
                        ServerPayload::Error {
                            code: ErrorCode::BackendRejected,
                            message: "phone does not support downloads; update the phone app"
                                .into(),
                            conversation_id: None,
                        }
                    }
                    Some(_) => {
                        match native_backend().map(|native| {
                            if kind == handover_core::FileDownloadKind::File {
                                native.request_file(peer_id, path)
                            } else {
                                native.request_download(peer_id, path, kind)
                            }
                        }) {
                            Some(Ok(download)) => {
                                apply_backend_event(
                                    state,
                                    events,
                                    StateEvent::FileDownload(download.clone()),
                                );
                                ServerPayload::FileDownload { download }
                            }
                            Some(Err(error)) => ServerPayload::Error {
                                code: match error {
                                    handover_native::NativeCommandError::Offline => {
                                        ErrorCode::DeviceDisconnected
                                    }
                                    handover_native::NativeCommandError::QueueFull
                                    | handover_native::NativeCommandError::RemoteDesktopUnavailable | handover_native::NativeCommandError::Unsupported => {
                                        ErrorCode::BackendRejected
                                    }
                                    handover_native::NativeCommandError::InvalidResource => {
                                        ErrorCode::MalformedRequest
                                    }
                                },
                                message: error.to_string(),
                                conversation_id: None,
                            },
                            None => ServerPayload::Error {
                                code: ErrorCode::BackendUnavailable,
                                message: "native backend unavailable".into(),
                                conversation_id: None,
                            },
                        }
                    }
                }
            } else {
                ServerPayload::Error {
                    code: ErrorCode::UnknownDevice,
                    message: "file downloads require a native phone".into(),
                    conversation_id: None,
                }
            }
        }
        Method::FileList {
            device_id,
            path,
            cursor,
        } => {
            let Some(peer) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            match native_backend().map(|n| n.filesystem_list_page(peer, path, cursor)) {
                Some(Ok(request_id)) => ServerPayload::FilesystemQueued { request_id },
                Some(Err(error)) => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: error.to_string(),
                    conversation_id: None,
                },
                None => ServerPayload::Error {
                    code: ErrorCode::BackendUnavailable,
                    message: "File browsing is unavailable".into(),
                    conversation_id: None,
                },
            }
        }
        Method::FileDownloadControl {
            device_id,
            transfer_id,
            control,
        } => {
            match device_id.as_str().strip_prefix("native:").and_then(|peer| {
                native_backend().map(|n| n.control_download(peer, &transfer_id, control))
            }) {
                Some(Ok(download)) => {
                    apply_backend_event(state, events, StateEvent::FileDownload(download.clone()));
                    ServerPayload::FileDownload { download }
                }
                Some(Err(error)) => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: error.to_string(),
                    conversation_id: None,
                },
                None => ServerPayload::Error {
                    code: ErrorCode::BackendUnavailable,
                    message: "Download controls are unavailable".into(),
                    conversation_id: None,
                },
            }
        }
        Method::RemoteDesktopSessions => ServerPayload::RemoteDesktopSessions {
            sessions: native_backend()
                .map(|native| native.remote_desktop_sessions())
                .unwrap_or_default(),
        },
        Method::RemoteDesktopViewPhone { device_id } => {
            let result = device_id
                .as_str()
                .strip_prefix("native:")
                .and_then(|peer| native_backend().map(|native| native.view_phone_screen(peer)));
            match result {
                Some(Ok(session)) => ServerPayload::RemoteDesktopSession { session },
                Some(Err(error)) => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: error.to_string(),
                    conversation_id: None,
                },
                None => ServerPayload::Error {
                    code: ErrorCode::BackendUnavailable,
                    message: "Screen sharing is unavailable".into(),
                    conversation_id: None,
                },
            }
        }
        Method::RemoteDesktopStop {
            device_id,
            session_id,
        } => native_command_response(
            device_id.as_str().strip_prefix("native:").and_then(|peer| {
                native_backend().map(|native| {
                    native.send_remote_desktop_signal(
                        peer,
                        &session_id,
                        handover_native::RemoteDesktopSignal::Stop { failure: None },
                    )
                })
            }),
            "screen sharing stop",
        ),
        Method::DeviceVolumes => ServerPayload::DeviceVolumes {
            states: state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .volumes
                .values()
                .cloned()
                .collect(),
        },
        Method::DeviceVolumeRefresh { device_id } => native_command_response(
            device_id
                .as_str()
                .strip_prefix("native:")
                .and_then(|peer| native_backend().map(|n| n.request_volume(peer))),
            "phone volume refresh",
        ),
        Method::DeviceVolumeSet {
            device_id,
            kind,
            level,
        } => {
            match device_id
                .as_str()
                .strip_prefix("native:")
                .and_then(|peer| native_backend().map(|n| n.set_volume(peer, kind, level)))
            {
                Some(Ok(request_id)) => ServerPayload::DeviceVolumeQueued { request_id },
                Some(Err(error)) => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: error.to_string(),
                    conversation_id: None,
                },
                None => ServerPayload::Error {
                    code: ErrorCode::BackendUnavailable,
                    message: "Phone volume controls are unavailable".into(),
                    conversation_id: None,
                },
            }
        }
        Method::CallAudioControls => match crate::call_audio::controls().await {
            Ok(controls) => ServerPayload::CallAudioControls { controls },
            Err(message) => ServerPayload::Error {
                code: ErrorCode::BackendUnavailable,
                message,
                conversation_id: None,
            },
        },
        Method::CallAudioConfigure {
            expected_revision,
            selection,
        } => match crate::call_audio::configure(expected_revision, selection).await {
            Ok(controls) => ServerPayload::CallAudioControls { controls },
            Err(message) => ServerPayload::Error {
                code: ErrorCode::BackendRejected,
                message,
                conversation_id: None,
            },
        },
        Method::DeviceRename { device_id, name } => {
            let current = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_device(&device_id)
                .cloned();
            match current.filter(|d| d.paired).zip(
                device_id
                    .as_str()
                    .strip_prefix("native:")
                    .and_then(|id| native_backend().map(|n| (n, id))),
            ) {
                Some((_, (native, id))) => match native.rename_peer(id, &name) {
                    Ok(_) => {
                        // Update only the current name after persistence. A battery or
                        // connection report may have arrived while the file was saved.
                        let renamed = {
                            let mut store = state
                                .write()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            store
                                .get_device(&device_id)
                                .filter(|d| d.paired)
                                .cloned()
                                .zip(native.device_name(id))
                                .map(|(mut device, name)| {
                                    device.name = name;
                                    let outcome = store.apply(StateEvent::Device(
                                        DeviceEvent::Updated(device.clone()),
                                    ));
                                    (device, outcome)
                                })
                        };
                        if let Some((device, outcome)) = renamed {
                            for change in outcome.changes {
                                crate::log_change(change);
                            }
                            if outcome.changed {
                                let _ = events
                                    .send(StateEvent::Device(DeviceEvent::Updated(device.clone())));
                            }
                            ServerPayload::DeviceUpdated { device }
                        } else {
                            ServerPayload::Error {
                                code: ErrorCode::BackendRejected,
                                message: "The device was removed before its name could be updated"
                                    .into(),
                                conversation_id: None,
                            }
                        }
                    }
                    Err(handover_native::NativeError::InvalidDeviceName) => ServerPayload::Error {
                        code: ErrorCode::MalformedRequest,
                        message:
                            "Use up to 80 characters without control characters for the device name"
                                .into(),
                        conversation_id: None,
                    },
                    Err(_) => ServerPayload::Error {
                        code: ErrorCode::BackendRejected,
                        message: "Could not save the device name".into(),
                        conversation_id: None,
                    },
                },
                None => ServerPayload::Error {
                    code: ErrorCode::BackendUnavailable,
                    message: "This paired device cannot be renamed".into(),
                    conversation_id: None,
                },
            }
        }
        Method::DevicesList => ServerPayload::Devices {
            devices: snapshot(state).devices,
        },
        Method::NativePairingInfo => ServerPayload::NativePairingInfo {
            info: native_backend().map(|native| handover_ipc::NativePairingInfo {
                fingerprint: native.identity().to_owned(),
                endpoints: native.pairing_endpoints(),
                channel: if handover_core::channel::is_dev() {
                    "dev"
                } else {
                    "stable"
                }
                .into(),
            }),
        },
        Method::NativePeers => ServerPayload::NativePeers {
            peers: native_backend().map_or_else(Vec::new, |native| {
                native
                    .peers()
                    .into_iter()
                    .map(|peer| {
                        let name = peer.display_name().to_owned();
                        handover_ipc::NativePeer {
                            id: peer.id,
                            name,
                            fingerprint: peer.fingerprint,
                        }
                    })
                    .collect()
            }),
        },
        Method::NativePending => ServerPayload::NativePending {
            pending: native_backend().map_or_else(Vec::new, |native| {
                native
                    .pending()
                    .into_iter()
                    .map(|peer| handover_ipc::NativePendingPeer {
                        id: peer.id,
                        name: peer.name,
                        code: peer.code,
                    })
                    .collect()
            }),
        },
        Method::NativePair { id, code } => {
            match native_backend().map(|native| native.approve(&id, &code)) {
                Some(Ok(())) => ServerPayload::NativeAccepted,
                Some(Err(_)) => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: "unknown pending peer or comparison code".into(),
                    conversation_id: None,
                },
                None => ServerPayload::Error {
                    code: ErrorCode::BackendUnavailable,
                    message: "native backend unavailable".into(),
                    conversation_id: None,
                },
            }
        }
        Method::NativeUnpair { id } => match native_backend().map(|native| native.unpair(&id)) {
            Some(Ok(true)) => {
                apply_backend_event(
                    state,
                    events,
                    StateEvent::Device(DeviceEvent::Removed(DeviceId::new(format!("native:{id}")))),
                );
                ServerPayload::NativeAccepted
            }
            Some(Ok(false)) => ServerPayload::Error {
                code: ErrorCode::UnknownDevice,
                message: "unknown native peer".into(),
                conversation_id: None,
            },
            Some(Err(_)) => ServerPayload::Error {
                code: ErrorCode::BackendRejected,
                message: "native unpair failed".into(),
                conversation_id: None,
            },
            None => ServerPayload::Error {
                code: ErrorCode::BackendUnavailable,
                message: "native backend unavailable".into(),
                conversation_id: None,
            },
        },
        Method::DevicePing { device_id } => {
            let Some(id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            native_command_response(
                native_backend().map(|native| native.ping(id)),
                "device ping",
            )
        }
        Method::DeviceRing { device_id } => {
            let Some(id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            native_command_response(
                native_backend().map(|native| native.ring(id)),
                "device ring",
            )
        }
        Method::DeviceLock { device_id } => {
            let Some(id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            native_command_response(
                native_backend().map(|native| native.lock_device(id)),
                "device lock",
            )
        }
        Method::DeviceKeepAwake { device_id, inhibit } => {
            let Some(id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            native_command_response(
                native_backend().map(|native| native.keep_awake(id, inhibit)),
                "device keep-awake",
            )
        }
        Method::DeviceTethering { device_id } => {
            let Some(id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            native_command_response(
                native_backend().map(|native| native.tethering_settings(id)),
                "device tethering",
            )
        }
        Method::NativePing { id } => native_command_response(
            native_backend().map(|native| native.ping(&id)),
            "native ping",
        ),
        Method::NativeRing { id } => native_command_response(
            native_backend().map(|native| native.ring(&id)),
            "native ring",
        ),
        Method::NativeLock { id } => native_command_response(
            native_backend().map(|native| native.lock_device(&id)),
            "native lock",
        ),
        Method::NativeKeepAwake { id, inhibit } => native_command_response(
            native_backend().map(|native| native.keep_awake(&id, inhibit)),
            "native keep-awake",
        ),
        Method::NativeTethering { id } => native_command_response(
            native_backend().map(|native| native.tethering_settings(&id)),
            "native tethering",
        ),
        Method::NativeFilesystemList { id, path } => native_command_response(
            native_backend().map(|native| native.filesystem_list(&id, path).map(|_| ())),
            "native filesystem listing",
        ),
        Method::ScreensaverInhibit => {
            crate::set_manual_screensaver(Some(true));
            crate::refresh_screensaver(state);
            ServerPayload::NativeAccepted
        }
        Method::ScreensaverRelease => {
            crate::set_manual_screensaver(Some(false));
            crate::refresh_screensaver(state);
            ServerPayload::NativeAccepted
        }
        Method::ScreensaverFollow => {
            crate::set_manual_screensaver(None);
            crate::refresh_screensaver(state);
            ServerPayload::NativeAccepted
        }
        Method::RemoteInputSend {
            device_id,
            action,
            delta_x,
            delta_y,
            button,
            text,
        } => {
            let Some(peer_id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            native_command_response(
                native_backend().map(|native| {
                    native.remote_input(
                        peer_id,
                        &handover_core::RemoteInputCommand {
                            device_id: device_id.clone(),
                            action,
                            delta_x,
                            delta_y,
                            button,
                            text,
                        },
                    )
                }),
                "remote input",
            )
        }
        Method::NativeCall {
            id,
            action,
            address,
        } => {
            let action = match action.as_str() {
                "place" => Some(handover_core::CallAction::Place),
                "answer" => Some(handover_core::CallAction::Answer),
                "decline" => Some(handover_core::CallAction::Decline),
                "hangup" => Some(handover_core::CallAction::Hangup),
                _ => None,
            };
            match action {
                Some(action) => route_call(
                    state,
                    DeviceId::new(format!("native:{id}")),
                    action,
                    address,
                    None,
                ),
                None => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: "unknown call action".into(),
                    conversation_id: None,
                },
            }
        }
        Method::CallsControl {
            device_id,
            action,
            address,
            expected_generation,
        } => route_call(state, device_id, action, address, expected_generation),
        Method::NotificationsList => {
            write_notifications_response(writer, snapshot(state).notifications).await?;
            return Ok(true);
        }
        Method::NotificationSend {
            device_id,
            app,
            title,
            body,
        } => {
            let Some(peer_id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            native_send_response(
                native_backend().map(|native| native.send_notification(peer_id, app, title, body)),
                "notification",
            )
        }
        Method::ClipboardSend {
            device_id,
            text,
            html,
            uri,
        } => {
            let Some(peer_id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            native_send_response(
                native_backend().map(|native| native.clipboard_set(peer_id, &text, html, uri)),
                "clipboard",
            )
        }
        Method::ClipboardMirror { enable } => match crate::mirror() {
            Some(mirror) => {
                mirror.set_enabled(enable);
                ServerPayload::NativeAccepted
            }
            None => ServerPayload::Error {
                code: ErrorCode::BackendUnavailable,
                message: "clipboard mirroring is unavailable".into(),
                conversation_id: None,
            },
        },
        Method::ClipboardMirrorStatus => ServerPayload::ClipboardMirror {
            enabled: crate::mirror().is_some_and(|mirror| mirror.enabled()),
        },
        Method::ClipboardHistoryList => ServerPayload::ClipboardHistory {
            entries: crate::clipboard_history().entries(),
        },
        Method::ClipboardHistoryPin { id, pinned } => {
            match crate::clipboard_history().set_pinned(id, pinned) {
                Ok(true) => ServerPayload::NativeAccepted,
                Ok(false) => ServerPayload::Error {
                    code: ErrorCode::ResourceNotFound,
                    message: "clipboard history entry was not found".into(),
                    conversation_id: None,
                },
                Err(_) => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: "clipboard history could not be saved".into(),
                    conversation_id: None,
                },
            }
        }
        Method::ClipboardHistorySave { text } => {
            match crate::clipboard_history().save_pinned(&text) {
                Ok(()) => ServerPayload::NativeAccepted,
                Err(error) => ServerPayload::Error {
                    code: if error.kind() == std::io::ErrorKind::InvalidInput {
                        ErrorCode::InvalidResource
                    } else {
                        ErrorCode::BackendRejected
                    },
                    message: error.to_string(),
                    conversation_id: None,
                },
            }
        }
        Method::ClipboardHistoryCopy { id } => match crate::clipboard_history().text(id) {
            Some(text) => match crate::clipboard::apply_plain(&text) {
                Ok(()) => ServerPayload::NativeAccepted,
                Err(_) => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: "clipboard history entry could not be copied".into(),
                    conversation_id: None,
                },
            },
            None => ServerPayload::Error {
                code: ErrorCode::ResourceNotFound,
                message: "clipboard history entry was not found".into(),
                conversation_id: None,
            },
        },
        Method::ClipboardHistoryClear { include_pinned } => {
            match crate::clipboard_history().clear(include_pinned) {
                Ok(()) => ServerPayload::NativeAccepted,
                Err(_) => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: "clipboard history could not be cleared".into(),
                    conversation_id: None,
                },
            }
        }
        Method::ClipboardSendCurrent { device_id } => {
            let Some(peer_id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            match read_wayland_clipboard().await {
                Ok(WaylandClipboard::Text { text, html, uri }) => {
                    match native_backend()
                        .map(|native| native.clipboard_set(peer_id, &text, html, uri))
                    {
                        Some(Ok(())) => ServerPayload::NativeAccepted,
                        Some(Err(_)) => ServerPayload::Error {
                            code: ErrorCode::BackendRejected,
                            message: "clipboard was not accepted".into(),
                            conversation_id: None,
                        },
                        None => ServerPayload::Error {
                            code: ErrorCode::BackendUnavailable,
                            message: "native backend unavailable".into(),
                            conversation_id: None,
                        },
                    }
                }
                Ok(WaylandClipboard::File { path, mime }) => {
                    // clipboard_file takes ownership of the temp on every
                    // outcome, but a missing backend never sees it.
                    match native_backend() {
                        None => {
                            let _ = std::fs::remove_file(&path);
                            ServerPayload::Error {
                                code: ErrorCode::BackendUnavailable,
                                message: "native backend unavailable".into(),
                                conversation_id: None,
                            }
                        }
                        Some(native) => match native.clipboard_file(peer_id, path, mime) {
                            Ok(_) => ServerPayload::NativeAccepted,
                            Err(_) => ServerPayload::Error {
                                code: ErrorCode::BackendRejected,
                                message: "clipboard file was not accepted".into(),
                                conversation_id: None,
                            },
                        },
                    }
                }
                _ => ServerPayload::Error {
                    code: ErrorCode::BackendRejected,
                    message: "could not read the Wayland clipboard".into(),
                    conversation_id: None,
                },
            }
        }
        Method::ContactsList => {
            write_contacts_response(writer, snapshot(state).contacts).await?;
            return Ok(true);
        }
        Method::ContactsSync { device_id } => {
            let Some(peer_id) = device_id.as_str().strip_prefix("native:") else {
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
                )
                .await?;
                return Ok(true);
            };
            match native_backend().map(|native| native.request_contacts_sync(peer_id)) {
                Some(true) => ServerPayload::NativeAccepted,
                Some(false) => ServerPayload::Error {
                    code: ErrorCode::DeviceDisconnected,
                    message: "contacts sync was not accepted".into(),
                    conversation_id: None,
                },
                None => ServerPayload::Error {
                    code: ErrorCode::BackendUnavailable,
                    message: "native backend unavailable".into(),
                    conversation_id: None,
                },
            }
        }
        Method::CallsAudio => ServerPayload::CallAudio {
            status: crate::call_audio::inspect().await,
        },
        Method::CallsList => ServerPayload::Calls {
            calls: snapshot(state).calls,
        },
        Method::MediaList => {
            write_media_response(writer, snapshot(state).media_sessions).await?;
            return Ok(true);
        }
        Method::Subscribe {
            shares,
            media,
            messages,
        } => {
            *subscription = Some(events.subscribe());
            flags.shares = shares;
            flags.media = media;
            flags.messages = messages;
            let snapshot = snapshot(state);
            let messaging = messaging_snapshot(state);
            ServerPayload::Subscribed {
                devices: snapshot.devices,
                calls: snapshot.calls,
                notifications: snapshot.notifications,
                media_sessions: if media {
                    snapshot.media_sessions
                } else {
                    Vec::new()
                },
                messaging_accounts: if messages {
                    messaging.accounts
                } else {
                    Vec::new()
                },
                conversations: if messages {
                    messaging.conversations
                } else {
                    Vec::new()
                },
                typing_states: if messages {
                    messaging.typing
                } else {
                    Vec::new()
                },
                read_states: if messages { messaging.read } else { Vec::new() },
            }
        }
        Method::MediaControl { command } => {
            return handle_media_command(command, writer, state).await;
        }
        Method::NotificationDismiss { notification_id } => {
            return handle_notification_command(
                NotificationCommand::Dismiss { notification_id },
                writer,
                state,
            )
            .await;
        }
        Method::NotificationInvokeAction {
            notification_id,
            action_id,
        } => {
            return handle_notification_command(
                NotificationCommand::InvokeAction {
                    notification_id,
                    action_id,
                },
                writer,
                state,
            )
            .await;
        }
        Method::NotificationReply {
            notification_id,
            text,
        } => {
            return handle_notification_command(
                NotificationCommand::Reply {
                    notification_id,
                    text,
                },
                writer,
                state,
            )
            .await;
        }
        Method::ShareUrl { device_id, url } => {
            return handle_share_command(device_id, url, false, writer, state).await;
        }
        Method::ShareFile {
            device_id,
            file_url,
        } => {
            return handle_share_command(device_id, file_url, true, writer, state).await;
        }
        Method::ShareCancel {
            device_id,
            transfer_id,
        } => {
            return handle_share_cancel(device_id, transfer_id, writer, state, events).await;
        }
        Method::CustomCommands => ServerPayload::CustomCommands {
            commands: crate::custom_commands::entries(),
        },
        Method::CustomRun { name } => {
            let result = crate::custom_commands::run(&name).await;
            ServerPayload::CustomResult { result }
        }
        Method::MessagesAccounts => ServerPayload::Accounts {
            accounts: messaging_snapshot(state).accounts,
        },
        method @ (Method::MessagesSearch { .. }
        | Method::MessagesSearchConversation { .. }
        | Method::MessagesMedia { .. }
        | Method::MessagesPreviews { .. }
        | Method::MessagesContext { .. }
        | Method::MessagesWorkspace
        | Method::MessagesConversationSettings
        | Method::MessagesSaveConversationSettings { .. }
        | Method::MessagesSelect { .. }
        | Method::MessagesDraft { .. }
        | Method::MessagesSaveDraft { .. }
        | Method::MessagesResolveDraftSend { .. }
        | Method::MessagesAttachmentSend { .. }
        | Method::MessagesAttachmentDraft { .. }
        | Method::MessagesSaveAttachmentDraft { .. }) => {
            return local_messages::handle(method, writer, state, messaging, events).await;
        }
        Method::MessagesConversations { account_id } => {
            return handle_conversations(account_id, writer, state).await;
        }
        Method::MessagesArchiveSettings { limit_mib } => {
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            let response = match archive {
                Some(archive) => match archive.settings(limit_mib).await {
                    Ok((limit_mib, used_bytes)) => {
                        ServerMessage::new(ServerPayload::ArchiveSettings {
                            limit_mib,
                            used_bytes,
                        })
                    }
                    Err(error) => ServerMessage::protocol_error(
                        ErrorCode::InvalidMessagingCommand,
                        error.to_string(),
                    ),
                },
                None => ServerMessage::protocol_error(
                    ErrorCode::HistoryUnavailable,
                    "Message archive unavailable",
                ),
            };
            write_json_line(writer, &response).await?;
            return Ok(true);
        }
        Method::MessagesHistory {
            conversation_id,
            limit,
            cursor,
        } => {
            return handle_history(conversation_id, limit, cursor, writer, state, messaging).await;
        }
        Method::MessagesOutgoing => {
            let operations = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .messaging()
                .snapshot_outgoing();
            write_outgoing_operations(writer, operations).await?;
            return Ok(true);
        }
        Method::MessagesTypingStates => ServerPayload::TypingStates {
            states: messaging_snapshot(state).typing,
        },
        Method::MessagesReadStates => ServerPayload::ReadStates {
            states: messaging_snapshot(state).read,
        },
        Method::MessagesSubmitDraft { draft } => {
            return messaging::handle_submit_draft(draft, writer, state, messaging, events).await;
        }
        Method::MessagesSend {
            conversation_id,
            text,
            reply_to,
        } => {
            return handle_messaging_send(
                conversation_id,
                text,
                reply_to,
                writer,
                state,
                messaging,
                events,
            )
            .await;
        }
        Method::MessagesSendFiles {
            conversation_id,
            file_urls,
            caption,
        } => {
            return handle_send_files(
                conversation_id,
                file_urls,
                caption,
                writer,
                state,
                messaging,
                events,
            )
            .await;
        }
        Method::MessagesSendFile {
            conversation_id,
            file_url,
            caption,
        } => {
            return handle_send_file(
                conversation_id,
                file_url,
                caption,
                writer,
                state,
                messaging,
                events,
            )
            .await;
        }
        Method::MessagesReact { message_id, emoji } => {
            return handle_react(message_id, emoji, true, writer, state, messaging).await;
        }
        Method::MessagesUnreact { message_id, emoji } => {
            return handle_react(message_id, emoji, false, writer, state, messaging).await;
        }
        Method::MessagesRead {
            conversation_id,
            message_id,
        } => {
            return handle_mark_read(conversation_id, message_id, writer, state, messaging).await;
        }
        Method::MessagesTyping { conversation_id } => {
            return handle_typing(conversation_id, writer, state, messaging).await;
        }
        Method::MessagesDelete { message_id } => {
            return handle_delete_message(message_id, writer, state, messaging).await;
        }
        Method::MessagesOpen {
            account_id,
            addresses,
        } => {
            return handle_open_conversation(account_id, addresses, writer, state, messaging).await;
        }
        Method::MessagesLogin {
            account_id,
            bundle_b64,
        } => {
            return handle_login(account_id, bundle_b64, writer, messaging).await;
        }
        Method::MessagesLogout { account_id } => {
            return handle_logout(account_id, writer, messaging).await;
        }
        Method::MessagesSync { account_id } => {
            return handle_sync(account_id, writer, state, messaging).await;
        }
        Method::MessagesSetupBegin => {
            return handle_setup_begin(writer, messaging).await;
        }
        Method::MessagesSetupEnd { lease } => {
            return handle_setup_end(lease, writer, messaging).await;
        }
    };
    if let ServerPayload::Subscribed {
        devices,
        notifications,
        media_sessions,
        calls,
        messaging_accounts,
        conversations,
        typing_states,
        read_states,
    } = response
    {
        write_state_response(
            writer,
            ServerPayload::Subscribed {
                devices,
                notifications,
                media_sessions,
                calls,
                messaging_accounts,
                conversations,
                typing_states,
                read_states,
            },
        )
        .await?;
        if flags.audio {
            write_json_line(
                writer,
                &ServerMessage::new(ServerPayload::AudioStreams {
                    streams: native_backend()
                        .map_or_else(Vec::new, |native| native.audio_streams()),
                }),
            )
            .await?;
        }
        if flags.messages {
            let operations = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .messaging()
                .snapshot_outgoing();
            if !operations.is_empty() {
                write_outgoing_operations(writer, operations).await?;
            }
        }
    } else {
        write_json_line(writer, &ServerMessage::new(response)).await?;
    }
    Ok(true)
}

async fn audio_controls_response(
    change: Option<handover_core::AudioRoutingChange>,
    events: &broadcast::Sender<StateEvent>,
) -> ServerPayload {
    let (response, result) = tokio::sync::oneshot::channel();
    let effect = crate::local_cmd::Effect::AudioControls {
        change,
        response,
        events: events.clone(),
    };
    if !crate::local_cmd::submit_request(effect) {
        return ServerPayload::Error {
            code: ErrorCode::BackendUnavailable,
            message: "desktop audio controls are busy".into(),
            conversation_id: None,
        };
    }
    match tokio::time::timeout(Duration::from_secs(10), result).await {
        Ok(Ok(Ok(snapshot))) => ServerPayload::AudioControls { snapshot },
        Ok(Ok(Err(handover_core::AudioControlFailure::Unavailable))) | Ok(Err(_)) | Err(_) => {
            ServerPayload::Error {
                code: ErrorCode::BackendUnavailable,
                message: "desktop audio controls are unavailable".into(),
                conversation_id: None,
            }
        }
        Ok(Ok(Err(_))) => ServerPayload::Error {
            code: ErrorCode::BackendRejected,
            message: "desktop audio routing change was rejected".into(),
            conversation_id: None,
        },
    }
}

#[cfg(test)]
mod framing_tests;

#[cfg(test)]
mod size_tests;

#[cfg(test)]
mod collection_size_tests;
