use super::*;

pub(crate) async fn handle_notification_command<W>(
    command: NotificationCommand,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let validation = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .validate_command(&command);
    if let Err(error) = validation {
        let (code, message) = match error {
            CommandValidationError::NotFound => (
                ErrorCode::NotificationNotFound,
                "notification is no longer available",
            ),
            CommandValidationError::NotClearable => (
                ErrorCode::InvalidNotificationCommand,
                "notification is not clearable",
            ),
            CommandValidationError::UnknownAction => (
                ErrorCode::InvalidNotificationCommand,
                "notification does not provide that action",
            ),
            CommandValidationError::ReplyUnsupported => (
                ErrorCode::InvalidNotificationCommand,
                "notification does not support replies",
            ),
            CommandValidationError::EmptyReply => (
                ErrorCode::InvalidNotificationCommand,
                "reply text must not be empty",
            ),
        };
        write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
        return Ok(true);
    }

    let notification_id = command.notification_id().clone();
    let peer_id = notification_id
        .device_id
        .as_str()
        .strip_prefix("native:")
        .unwrap_or_default();
    let result = native_backend().map(|native| native.execute_notification(peer_id, &command));
    if matches!(result, Some(Err(_))) {
        warn!(%notification_id, "native notification command not accepted");
    }
    let response = native_execution_response(
        result.map(|result| result.map(|()| ServerPayload::CommandCompleted { notification_id })),
        "command",
    );
    write_json_line(writer, &ServerMessage::new(response)).await?;
    Ok(true)
}
