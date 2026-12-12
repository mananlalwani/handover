use super::*;

pub(crate) fn valid_cancel_transfer_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) async fn handle_share_cancel<W>(
    device_id: DeviceId,
    transfer_id: String,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let Some(peer_id) = device_id.as_str().strip_prefix("native:") else {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::UnknownDevice,
                "only native shares can be cancelled",
            ),
        )
        .await?;
        return Ok(true);
    };
    if !valid_cancel_transfer_id(&transfer_id) {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(ErrorCode::MalformedRequest, "unknown transfer"),
        )
        .await?;
        return Ok(true);
    }
    let cancelled =
        native_backend().is_some_and(|native| native.cancel_share(peer_id, &transfer_id));
    if cancelled {
        // The daemon reports the user cancellation; the receiver never sees
        // the transfer, so no receiver acknowledgement follows.
        apply_backend_event(
            state,
            events,
            StateEvent::ShareResult(handover_core::ShareResult {
                device_id,
                transfer_id,
                status: handover_core::ShareStatus::Failed,
                reason: Some(handover_core::ShareFailure::Rejected),
            }),
        );
    }
    write_json_line(
        writer,
        &ServerMessage::new(ServerPayload::ShareCancelled { cancelled }),
    )
    .await?;
    Ok(true)
}

pub(crate) enum ShareKind {
    Url(Option<String>),
    File(Option<String>), // Optional phone viewer session required at enqueue time.
}

pub(crate) async fn handle_share_command<W>(
    device_id: DeviceId,
    value: String,
    kind: ShareKind,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let target = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_device(&device_id)
        .cloned();
    let rejected = match target {
        None => Some((ErrorCode::UnknownDevice, "device is not known")),
        Some(device) if !device.connected => {
            Some((ErrorCode::DeviceDisconnected, "device is disconnected"))
        }
        Some(device) if !device.paired => {
            Some((ErrorCode::DeviceNotPaired, "device is not paired"))
        }
        Some(device) if !device.capabilities.contains(&Capability::FileTransfer) => Some((
            ErrorCode::UnsupportedCapability,
            "device does not provide file and URL sharing",
        )),
        Some(_) => None,
    };
    if let Some((code, message)) = rejected {
        write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
        return Ok(true);
    }

    let resource = match &kind {
        ShareKind::File(_) => validate_file_url(&value).await,
        ShareKind::Url(title) => validate_outgoing_url(&value).and_then(|url| {
            if title
                .as_ref()
                .is_some_and(|title| handover_native::page_origin(&url, title).is_none())
            {
                Err(ErrorCode::InvalidResource)
            } else {
                Ok(url)
            }
        }),
    };
    let url = match resource {
        Ok(url) => url,
        Err(code) => {
            let message = match code {
                ErrorCode::ResourceNotFound => "file does not exist",
                _ => "invalid or unreadable share resource",
            };
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            return Ok(true);
        }
    };

    let Some(peer_id) = device_id.as_str().strip_prefix("native:") else {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(ErrorCode::UnknownDevice, "device is not known"),
        )
        .await?;
        return Ok(true);
    };
    let result = match native_backend() {
        None => Err(handover_native::NativeCommandError::Offline),
        Some(native) => {
            match kind {
                ShareKind::File(session) => {
                    let staged = match Url::parse(&url)
                        .ok()
                        .and_then(|url| url.to_file_path().ok())
                    {
                        Some(path) => tokio::task::spawn_blocking(move || {
                            // Copy into private staging before queueing: the
                            // backend opens the path later, and the source may
                            // live in a directory writable by another local user.
                            crate::send_staging::stage_send_file(&path)
                        })
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .ok_or(handover_native::NativeCommandError::QueueFull),
                        None => Err(handover_native::NativeCommandError::QueueFull),
                    };
                    staged.and_then(|staged| {
                        match native.share_file_for_session(
                            peer_id,
                            staged.clone(),
                            session.as_deref(),
                        ) {
                            Ok(transfer_id) => {
                                crate::send_staging::note_accepted(&transfer_id, &staged);
                                Ok(transfer_id)
                            }
                            Err(error) => {
                                // Never queued: remove the staged copy now.
                                if let Some(directory) = staged.parent() {
                                    let _ = std::fs::remove_dir_all(directory);
                                }
                                Err(error)
                            }
                        }
                    })
                }
                ShareKind::Url(title) => native.share_page(peer_id, url, title),
            }
        }
    };
    let response = native_execution_response(
        Some(result.map(|transfer_id| ServerPayload::ShareAccepted {
            device_id,
            transfer_id: Some(transfer_id),
        })),
        "share",
    );
    write_json_line(writer, &ServerMessage::new(response)).await?;
    Ok(true)
}

pub(crate) fn validate_outgoing_url(input: &str) -> Result<String, ErrorCode> {
    if input.is_empty() || input.trim() != input || input.chars().any(char::is_control) {
        return Err(ErrorCode::InvalidResource);
    }
    let url = Url::parse(input).map_err(|_| ErrorCode::InvalidResource)?;
    if matches!(url.scheme(), "file" | "javascript" | "data") {
        return Err(ErrorCode::InvalidResource);
    }
    Ok(url.into())
}

pub(crate) async fn validate_file_url(input: &str) -> Result<String, ErrorCode> {
    let url = Url::parse(input).map_err(|_| ErrorCode::InvalidResource)?;
    if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
        return Err(ErrorCode::InvalidResource);
    }
    let path = url.to_file_path().map_err(|_| ErrorCode::InvalidResource)?;
    let metadata = tokio::fs::metadata(&path).await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ErrorCode::ResourceNotFound
        } else {
            ErrorCode::InvalidResource
        }
    })?;
    if !metadata.is_file() {
        return Err(ErrorCode::InvalidResource);
    }
    tokio::fs::File::open(&path)
        .await
        .map_err(|_| ErrorCode::InvalidResource)?;
    Ok(url.into())
}
