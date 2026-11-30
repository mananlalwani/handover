use super::*;

pub(crate) async fn handle_media_command<W>(
    command: MediaCommand,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let validation = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .validate_media_command(&command);
    if let Err(error) = validation {
        let (code, message) = match error {
            MediaValidationError::NotFound => (
                ErrorCode::MediaSessionNotFound,
                "media session is no longer available",
            ),
            MediaValidationError::DeviceUnavailable => (
                ErrorCode::DeviceDisconnected,
                "source device is unavailable",
            ),
            MediaValidationError::UnsupportedControl => (
                ErrorCode::InvalidMediaCommand,
                "media session does not support that control",
            ),
            MediaValidationError::InvalidValue => (
                ErrorCode::InvalidMediaCommand,
                "invalid media control value",
            ),
        };
        write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
        return Ok(true);
    }

    let id = command.id().clone();
    let peer_id = id
        .device_id
        .as_str()
        .strip_prefix("native:")
        .unwrap_or_default();
    let result = native_backend().map(|native| native.execute_media(peer_id, &command));
    if matches!(result, Some(Err(_))) {
        warn!(device_id = %id.device_id, player_id = %id.player_id, "native media command not accepted");
    }
    let response = native_execution_response(
        result.map(|result| result.map(|()| ServerPayload::MediaAccepted { id })),
        "command",
    );
    write_json_line(writer, &ServerMessage::new(response)).await?;
    Ok(true)
}
