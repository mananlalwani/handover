use super::*;

pub(crate) async fn remove_stale_socket(path: &Path) -> Result<(), ServerError> {
    let metadata = match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_socket() {
        return Err(ServerError::UnsafeSocketPath(path.to_owned()));
    }
    if UnixStream::connect(path).await.is_ok() {
        return Err(ServerError::AlreadyRunning(path.to_owned()));
    }
    tokio::fs::remove_file(path).await?;
    Ok(())
}

pub(crate) async fn handle_client(
    stream: UnixStream,
    state: Arc<RwLock<StateStore>>,
    events: broadcast::Sender<StateEvent>,
    messaging: Option<MessagingHub>,
) -> Result<(), IpcError> {
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut subscription: Option<broadcast::Receiver<StateEvent>> = None;
    let mut flags = SubscriptionFlags::default();

    loop {
        let request = if let Some(receiver) = subscription.as_mut() {
            // A read can consume a partial frame before awaiting more bytes.
            // Keep that future alive across outbound events instead of dropping
            // its accumulated prefix whenever another select branch wins.
            let request = read_json_line::<_, Request>(&mut reader);
            tokio::pin!(request);
            loop {
                tokio::select! {
                    result = &mut request => break result,
                    event = receiver.recv() => {
                        match event {
                            Ok(event) if matches!(event, StateEvent::ShareReceived(_) | StateEvent::ShareProgress(_) | StateEvent::ShareResult(_) | StateEvent::FileDownload(_)) && !flags.shares => {}
                            Ok(event) if matches!(event, StateEvent::AudioStream(_) | StateEvent::AudioControlsUpdated(_)) && !flags.audio => {}
                            Ok(event) if matches!(event, StateEvent::DeviceVolume(_) | StateEvent::DeviceVolumeResult(_) | StateEvent::CallAudioControls(_)) && !flags.phone_audio => {}
                            Ok(event) if matches!(event, StateEvent::Media(_)) && !flags.media => {}
                            Ok(event) if matches!(event, StateEvent::Messaging(_)) && !flags.messages => {}
                            Ok(event) => write_json_line(&mut writer, &message_from_event(event)).await?,
                            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                debug!(skipped, "IPC client lagged; sending current snapshot");
                                // Subscribe at the current tail before taking state. Retained
                                // events precede the replacement snapshot and must not replay
                                // older values over it. Events arriving during the snapshot
                                // remain queued on the new receiver.
                                *receiver = receiver.resubscribe();
                                write_state_response(
                                    &mut writer,
                                    snapshot_payload(&state, flags.media, flags.messages),
                                )
                                .await?;
                                if flags.audio {
                                    write_json_line(&mut writer, &ServerMessage::new(ServerPayload::AudioStreams {
                                        streams: native_backend().map_or_else(Vec::new, |native| native.audio_streams()),
                                    })).await?;
                                    if let Some(snapshot) = native_backend().and_then(|native| native.cached_audio_controls()) {
                                        write_json_line(&mut writer, &ServerMessage::new(ServerPayload::AudioControlsUpdated { snapshot })).await?;
                                    }
                                }
                                if flags.phone_audio {
                                    let (states, controls) = {
                                        let store = state.read().unwrap_or_else(std::sync::PoisonError::into_inner);
                                        (store.volumes.values().cloned().collect(), store.call_audio_controls.clone().unwrap_or_default())
                                    };
                                    write_json_line(&mut writer, &ServerMessage::new(ServerPayload::DeviceVolumes { states })).await?;
                                    write_json_line(&mut writer, &ServerMessage::new(ServerPayload::CallAudioControls { controls })).await?;
                                }
                                if flags.messages {
                                    let operations = state.read().unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .messaging().snapshot_outgoing();
                                    if !operations.is_empty() {
                                        write_outgoing_operations(&mut writer, operations).await?;
                                    }
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => return Ok(()),
                        }
                    }
                }
            }
        } else {
            let Some(request) =
                read_pre_subscription_request(&mut reader, PRE_SUBSCRIPTION_TIMEOUT).await
            else {
                return Ok(());
            };
            request
        };
        if !handle_request_result(
            request,
            &mut writer,
            &state,
            &events,
            &messaging,
            &mut subscription,
            &mut flags,
        )
        .await?
        {
            return Ok(());
        }
    }
}

pub(crate) async fn read_pre_subscription_request<R>(
    reader: &mut R,
    wait: Duration,
) -> Option<Result<Option<Request>, IpcError>>
where
    R: AsyncBufRead + Unpin,
{
    timeout(wait, read_json_line::<_, Request>(reader))
        .await
        .ok()
}

pub(crate) async fn write_state_response<W>(
    writer: &mut W,
    payload: ServerPayload,
) -> Result<(), IpcError>
where
    W: AsyncWrite + Unpin,
{
    let kind = match &payload {
        ServerPayload::Snapshot { .. } => SnapshotChunkKind::Snapshot,
        ServerPayload::Subscribed { .. } => SnapshotChunkKind::Subscribed,
        _ => return Err(IpcError::UnexpectedResponse("not a state snapshot".into())),
    };
    let full = ServerMessage::new(payload);
    if serde_json::to_vec(&full)
        .is_ok_and(|encoded| encoded.len() < handover_ipc::PREFERRED_LINE_BYTES)
    {
        return write_json_line(writer, &full).await;
    }
    let (ServerPayload::Snapshot {
        devices,
        notifications,
        media_sessions,
        calls,
        messaging_accounts,
        conversations,
        typing_states,
        read_states,
    }
    | ServerPayload::Subscribed {
        devices,
        notifications,
        media_sessions,
        calls,
        messaging_accounts,
        conversations,
        typing_states,
        read_states,
    }) = full.payload
    else {
        unreachable!("validated state snapshot");
    };
    write_state_chunks(
        writer,
        kind,
        devices,
        notifications,
        media_sessions,
        calls,
        messaging_accounts,
        conversations,
        typing_states,
        read_states,
    )
    .await
}

#[derive(Clone, Copy, Default)]
pub(crate) enum SnapshotChunkKind {
    #[default]
    Snapshot,
    Subscribed,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_state_chunks<W>(
    writer: &mut W,
    kind: SnapshotChunkKind,
    devices: Vec<handover_core::Device>,
    notifications: Vec<handover_core::Notification>,
    media_sessions: Vec<handover_core::MediaSession>,
    calls: Vec<handover_core::CallState>,
    messaging_accounts: Vec<handover_core::MessagingAccount>,
    conversations: Vec<handover_core::Conversation>,
    typing_states: Vec<handover_core::TypingState>,
    read_states: Vec<handover_core::ReadState>,
) -> Result<(), IpcError>
where
    W: AsyncWrite + Unpin,
{
    let mut chunk = SnapshotChunkData::new(kind);
    for item in devices {
        chunk.push_device(writer, item).await?;
    }
    for item in notifications {
        chunk.push_notification(writer, item).await?;
    }
    for item in media_sessions {
        chunk.push_media_session(writer, item).await?;
    }
    for item in calls {
        chunk.push_call(writer, item).await?;
    }
    for item in messaging_accounts {
        chunk.push_account(writer, item).await?;
    }
    for item in conversations {
        chunk.push_conversation(writer, item).await?;
    }
    for item in typing_states {
        chunk.push_typing(writer, item).await?;
    }
    for item in read_states {
        chunk.push_read(writer, item).await?;
    }
    write_json_line(writer, &chunk.message(true)).await
}

pub(crate) struct SnapshotChunkData {
    kind: SnapshotChunkKind,
    encoded_bytes: usize,
    record_count: usize,
    devices: Vec<handover_core::Device>,
    notifications: Vec<handover_core::Notification>,
    media_sessions: Vec<handover_core::MediaSession>,
    calls: Vec<handover_core::CallState>,
    messaging_accounts: Vec<handover_core::MessagingAccount>,
    conversations: Vec<handover_core::Conversation>,
    typing_states: Vec<handover_core::TypingState>,
    read_states: Vec<handover_core::ReadState>,
}

impl SnapshotChunkData {
    fn new(kind: SnapshotChunkKind) -> Self {
        let mut chunk = Self {
            kind,
            encoded_bytes: 0,
            record_count: 0,
            devices: Vec::new(),
            notifications: Vec::new(),
            media_sessions: Vec::new(),
            calls: Vec::new(),
            messaging_accounts: Vec::new(),
            conversations: Vec::new(),
            typing_states: Vec::new(),
            read_states: Vec::new(),
        };
        chunk.encoded_bytes = serde_json::to_vec(&chunk.message(false))
            .map(|encoded| encoded.len())
            .unwrap_or(0);
        chunk
    }

    fn message(&self, done: bool) -> ServerMessage {
        let payload = match self.kind {
            SnapshotChunkKind::Snapshot => ServerPayload::SnapshotChunk {
                devices: self.devices.clone(),
                notifications: self.notifications.clone(),
                media_sessions: self.media_sessions.clone(),
                calls: self.calls.clone(),
                messaging_accounts: self.messaging_accounts.clone(),
                conversations: self.conversations.clone(),
                typing_states: self.typing_states.clone(),
                read_states: self.read_states.clone(),
                done,
            },
            SnapshotChunkKind::Subscribed => ServerPayload::SubscribedChunk {
                devices: self.devices.clone(),
                notifications: self.notifications.clone(),
                media_sessions: self.media_sessions.clone(),
                calls: self.calls.clone(),
                messaging_accounts: self.messaging_accounts.clone(),
                conversations: self.conversations.clone(),
                typing_states: self.typing_states.clone(),
                read_states: self.read_states.clone(),
                done,
            },
        };
        ServerMessage::new(payload)
    }
}

macro_rules! snapshot_push {
    ($name:ident, $field:ident, $ty:ty) => {
        async fn $name<W: AsyncWrite + Unpin>(
            &mut self,
            writer: &mut W,
            item: $ty,
        ) -> Result<(), IpcError> {
            let item_bytes = serde_json::to_vec(&item)?.len();
            let separator = usize::from(!self.$field.is_empty());
            if !fits_collection_line(
                self.encoded_bytes + item_bytes + separator,
                self.record_count + 1,
            ) {
                if self.record_count == 0 {
                    return Err(IpcError::LineTooLong);
                }
                flush_snapshot_chunk(writer, self).await?;
                if !fits_collection_line(self.encoded_bytes + item_bytes, 1) {
                    return Err(IpcError::LineTooLong);
                }
            }
            let separator = usize::from(!self.$field.is_empty());
            self.$field.push(item);
            self.encoded_bytes += item_bytes + separator;
            self.record_count += 1;
            Ok(())
        }
    };
}
impl SnapshotChunkData {
    snapshot_push!(push_device, devices, handover_core::Device);
    snapshot_push!(
        push_notification,
        notifications,
        handover_core::Notification
    );
    snapshot_push!(
        push_media_session,
        media_sessions,
        handover_core::MediaSession
    );
    snapshot_push!(push_call, calls, handover_core::CallState);
    snapshot_push!(
        push_account,
        messaging_accounts,
        handover_core::MessagingAccount
    );
    snapshot_push!(
        push_conversation,
        conversations,
        handover_core::Conversation
    );
    snapshot_push!(push_typing, typing_states, handover_core::TypingState);
    snapshot_push!(push_read, read_states, handover_core::ReadState);
}

pub(crate) async fn flush_snapshot_chunk<W>(
    writer: &mut W,
    chunk: &mut SnapshotChunkData,
) -> Result<(), IpcError>
where
    W: AsyncWrite + Unpin,
{
    write_json_line(writer, &chunk.message(false)).await?;
    let kind = chunk.kind;
    *chunk = SnapshotChunkData::new(kind);
    Ok(())
}

pub(crate) enum WaylandClipboard {
    Text {
        text: String,
        html: Option<String>,
        uri: Option<String>,
    },
    File {
        path: PathBuf,
        mime: String,
    },
}

pub(crate) async fn read_wayland_clipboard() -> Result<WaylandClipboard, ()> {
    let offered = crate::clipboard::offered_types().await.ok_or(())?;
    let selected = offered.iter().find(|mime| mime.starts_with("image/"));
    if let Some(mime) = selected {
        let extension = mime
            .strip_prefix("image/")
            .unwrap_or("bin")
            .replace('/', "_");
        // Clipboard temps live in the runtime directory (0700), not the
        // world-writable temp dir: another local user must not be able
        // to swap the file between capture and streaming.
        let directory = runtime_directory().map_err(|_| ())?;
        let path = directory.join(format!(
            "handover-clipboard-{}-{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| ())?
                .as_nanos(),
            extension
        ));
        let mime_owned = mime.to_owned();
        let bytes = tokio::task::spawn_blocking(move || {
            let mut command = std::process::Command::new("wl-paste");
            command.args(["--no-newline", "--type", &mime_owned]);
            let output =
                crate::local_cmd::output_bounded(&mut command, 10 * 1024 * 1024).map_err(|_| ())?;
            if !output.status.success() || output.stdout.len() > 10 * 1024 * 1024 {
                return Err(());
            }
            Ok(output.stdout)
        })
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
        tokio::fs::write(&path, bytes).await.map_err(|_| ())?;
        // Restrict the temp before the backend streams it.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .await
                .is_err()
            {
                let _ = tokio::fs::remove_file(&path).await;
                return Err(());
            }
        }
        return Ok(WaylandClipboard::File {
            path,
            mime: mime.to_owned(),
        });
    }
    let offered = offered.iter().map(String::as_str).collect::<Vec<_>>();
    let html = if offered.contains(&"text/html") {
        Some(
            crate::clipboard::read_text_mime("text/html")
                .await
                .ok_or(())?,
        )
    } else {
        None
    };
    let uri = if offered.contains(&"text/uri-list") {
        Some(
            crate::clipboard::read_text_mime("text/uri-list")
                .await
                .ok_or(())?,
        )
    } else {
        None
    };
    if let Some(uri) = &uri
        && let Some(path) = uri.lines().map(str::trim).find_map(|line| {
            Url::parse(line)
                .ok()
                .and_then(|url| url.to_file_path().ok())
        })
    {
        let staged =
            tokio::task::spawn_blocking(move || -> Result<Option<(PathBuf, String)>, ()> {
                use std::io::Read;
                use std::os::unix::fs::OpenOptionsExt;
                const MAX_CLIPBOARD_FILE: u64 = 10 * 1024 * 1024;
                let metadata = fs::metadata(&path).map_err(|_| ())?;
                if !metadata.is_file() || metadata.len() > MAX_CLIPBOARD_FILE {
                    return Ok(None);
                }
                let name = path.file_name().and_then(|name| name.to_str()).ok_or(())?;
                let extension = Path::new(name)
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .unwrap_or("octet-stream");
                let mime = match extension.to_ascii_lowercase().as_str() {
                    "png" => "image/png",
                    "jpg" | "jpeg" => "image/jpeg",
                    "gif" => "image/gif",
                    "webp" => "image/webp",
                    "pdf" => "application/pdf",
                    _ => "application/octet-stream",
                };
                let copy = runtime_directory().map_err(|_| ())?.join(format!(
                    "handover-clipboard-{}-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_err(|_| ())?
                        .as_nanos(),
                    name
                ));
                // Private runtime temp, created exclusively as 0600:
                // clipboard-selected files must never pass through
                // the shared temp directory.
                let result = (|| -> Result<(), ()> {
                    let mut staged = std::fs::OpenOptions::new();
                    staged.write(true).create_new(true).mode(0o600);
                    let mut staged = staged.open(&copy).map_err(|_| ())?;
                    let source = std::fs::File::open(&path).map_err(|_| ())?;
                    let copied =
                        std::io::copy(&mut source.take(MAX_CLIPBOARD_FILE + 1), &mut staged)
                            .map_err(|_| ())?;
                    if copied > MAX_CLIPBOARD_FILE {
                        return Err(());
                    }
                    Ok(())
                })();
                if result.is_err() {
                    let _ = fs::remove_file(&copy);
                    return Err(());
                }
                Ok(Some((copy, mime.to_owned())))
            })
            .await
            .map_err(|_| ())??;
        if let Some((copy, mime)) = staged {
            return Ok(WaylandClipboard::File { path: copy, mime });
        }
    }
    let plain_mime = offered
        .iter()
        .copied()
        .find(|mime| *mime == "text/plain;charset=utf-8")
        .or_else(|| offered.iter().copied().find(|mime| *mime == "text/plain"));
    let text = if let Some(mime) = plain_mime {
        crate::clipboard::read_text_mime(mime).await.ok_or(())?
    } else if let Some(html) = &html {
        strip_html_text(html)
    } else if let Some(uri) = &uri {
        uri.clone()
    } else {
        return Err(());
    };
    if text.len() + html.as_ref().map_or(0, String::len) + uri.as_ref().map_or(0, String::len)
        > 60 * 1024
    {
        return Err(());
    }
    Ok(WaylandClipboard::Text { text, html, uri })
}

pub(crate) fn strip_html_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    for character in html.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(character),
            _ => {}
        }
    }
    text
}
