use super::*;

pub(crate) async fn handle_setup_begin<W: AsyncWrite + Unpin>(
    writer: &mut W,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError> {
    let hub = match require_messaging_hub(messaging) {
        Ok(hub) => hub,
        Err((code, message)) => {
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            return Ok(true);
        }
    };
    let response = match hub.begin_setup().await {
        Ok(lease) => ServerMessage::new(ServerPayload::MessagingSetupPaused {
            lease,
            expires_after_seconds: crate::messaging_backend::SETUP_LEASE_SECONDS,
        }),
        Err(error) => {
            let (code, message) = helper_call_error(error);
            ServerMessage::protocol_error(code, message)
        }
    };
    write_json_line(writer, &response).await?;
    Ok(true)
}

pub(crate) async fn handle_setup_end<W: AsyncWrite + Unpin>(
    lease: String,
    writer: &mut W,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError> {
    let hub = match require_messaging_hub(messaging) {
        Ok(hub) => hub,
        Err((code, message)) => {
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            return Ok(true);
        }
    };
    let response = match hub.end_setup(&lease).await {
        Ok(()) => ServerMessage::new(ServerPayload::MessagingSetupResumed),
        Err(error) => {
            let (code, message) = helper_call_error(error);
            ServerMessage::protocol_error(code, message)
        }
    };
    write_json_line(writer, &response).await?;
    Ok(true)
}

pub(crate) async fn handle_submit_draft<W: AsyncWrite + Unpin>(
    draft: handover_core::MessageDraft,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
    events: &broadcast::Sender<StateEvent>,
) -> Result<bool, IpcError> {
    let account = draft.conversation_id.account_id.as_str().to_string();
    let conversation = draft.conversation_id.local_id.clone();
    let text = draft.text.clone();
    let reply_to = draft.reply_to.clone();
    request_send(
        MessagingCommand::SendText {
            conversation_id: draft.conversation_id.clone(),
            text: text.clone(),
            reply_to: reply_to.clone(),
        },
        move |request_id| handover_gmessages::contract::HelperCommand::SendText {
            request_id,
            account,
            conversation,
            text,
            reply_to: reply_to.map(|id| id.local_id),
        },
        writer,
        state,
        messaging,
        events,
        Some(draft),
    )
    .await
}

pub(crate) async fn handle_messaging_send<W>(
    conversation_id: ConversationId,
    text: String,
    reply_to: Option<MessageId>,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
    events: &broadcast::Sender<StateEvent>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let account = conversation_id.account_id.as_str().to_string();
    let conversation = conversation_id.local_id.clone();
    request_send(
        MessagingCommand::SendText {
            conversation_id,
            text: text.clone(),
            reply_to: reply_to.clone(),
        },
        move |request_id| handover_gmessages::contract::HelperCommand::SendText {
            request_id,
            account,
            conversation,
            text,
            reply_to: reply_to.map(|id| id.local_id),
        },
        writer,
        state,
        messaging,
        events,
        None,
    )
    .await
}

pub(crate) async fn handle_send_file<W>(
    conversation_id: ConversationId,
    file_url: String,
    caption: Option<String>,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
    events: &broadcast::Sender<StateEvent>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let url = match validate_file_url(&file_url).await {
        Ok(url) => url,
        Err(code) => {
            write_json_line(writer, &ServerMessage::protocol_error(code, "invalid file")).await?;
            return Ok(true);
        }
    };
    let path = Url::parse(&url)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .and_then(|path| path.to_str().map(str::to_string));
    let Some(path) = path else {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(ErrorCode::InvalidResource, "invalid file"),
        )
        .await?;
        return Ok(true);
    };
    // Bound and copy outbound attachments into daemon-owned staging off the
    // async worker thread before the helper opens them.
    let staged = tokio::task::spawn_blocking(move || {
        let metadata = std::fs::metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() > handover_gmessages::staging::MAX_STAGED_BYTES {
            return None;
        }
        handover_gmessages::staging::stage_send_copy(&path).ok()
    })
    .await
    .ok()
    .flatten();
    let Some(staged) = staged else {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::InvalidMessagingCommand,
                "file is not usable",
            ),
        )
        .await?;
        return Ok(true);
    };
    let path = staged.to_str().map(str::to_string);
    let Some(path) = path else {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(ErrorCode::InvalidMessagingCommand, "invalid file"),
        )
        .await?;
        return Ok(true);
    };
    let account = conversation_id.account_id.as_str().to_string();
    let conversation = conversation_id.local_id.clone();
    request_send(
        MessagingCommand::SendMedia {
            conversation_id,
            file_url: url.clone(),
            caption: caption.clone(),
        },
        move |request_id| handover_gmessages::contract::HelperCommand::SendMedia {
            request_id,
            account,
            conversation,
            path,
            caption,
        },
        writer,
        state,
        messaging,
        events,
        None,
    )
    .await
}

pub(crate) async fn handle_send_files<W>(
    conversation_id: ConversationId,
    file_urls: Vec<String>,
    caption: Option<String>,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
    events: &broadcast::Sender<StateEvent>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    if file_urls.is_empty() || file_urls.len() > 10 {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::InvalidMessagingCommand,
                "attach between one and ten files",
            ),
        )
        .await?;
        return Ok(true);
    }
    let mut staged_files: Vec<PathBuf> = Vec::new();
    let mut paths = Vec::new();
    for file_url in &file_urls {
        let path = match validate_file_url(file_url)
            .await
            .ok()
            .and_then(|url| Url::parse(&url).ok())
            .and_then(|url| url.to_file_path().ok())
        {
            Some(path) => path,
            None => {
                for staged in &staged_files {
                    if let Some(dir) = staged.parent() {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                }
                write_json_line(
                    writer,
                    &ServerMessage::protocol_error(
                        ErrorCode::InvalidMessagingCommand,
                        "invalid attachment",
                    ),
                )
                .await?;
                return Ok(true);
            }
        };
        let staged = tokio::task::spawn_blocking(move || {
            path.to_str()
                .and_then(|path| handover_gmessages::staging::stage_send_copy(path).ok())
        })
        .await
        .ok()
        .flatten();
        let Some(staged_path) = staged else {
            for staged in &staged_files {
                if let Some(dir) = staged.parent() {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
            write_json_line(
                writer,
                &ServerMessage::protocol_error(
                    ErrorCode::InvalidMessagingCommand,
                    "attachment is not usable",
                ),
            )
            .await?;
            return Ok(true);
        };
        let Some(staged_str) = staged_path.to_str().map(str::to_owned) else {
            if let Some(dir) = staged_path.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
            for staged in &staged_files {
                if let Some(dir) = staged.parent() {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
            write_json_line(
                writer,
                &ServerMessage::protocol_error(
                    ErrorCode::InvalidMessagingCommand,
                    "attachment is not usable",
                ),
            )
            .await?;
            return Ok(true);
        };
        staged_files.push(staged_path);
        paths.push(staged_str);
    }
    let account = conversation_id.account_id.as_str().to_owned();
    let conversation = conversation_id.local_id.clone();
    request_send(
        MessagingCommand::SendAttachments {
            conversation_id,
            file_urls,
            caption: caption.clone(),
        },
        move |request_id| handover_gmessages::contract::HelperCommand::SendMediaBatch {
            request_id,
            account,
            conversation,
            paths,
            caption,
        },
        writer,
        state,
        messaging,
        events,
        None,
    )
    .await
}

pub(crate) async fn handle_react<W>(
    message_id: MessageId,
    emoji: String,
    add: bool,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let account = message_id.conversation_id.account_id.as_str().to_string();
    let conversation = message_id.conversation_id.local_id.clone();
    let message = message_id.local_id.clone();
    let command = if add {
        MessagingCommand::React {
            message_id: message_id.clone(),
            emoji: emoji.clone(),
        }
    } else {
        MessagingCommand::Unreact {
            message_id: message_id.clone(),
            emoji: emoji.clone(),
        }
    };
    request_messaging(
        command,
        move |request_id| handover_gmessages::contract::HelperCommand::React {
            request_id,
            account,
            conversation,
            message,
            emoji,
            add,
        },
        writer,
        state,
        messaging,
    )
    .await
}

pub(crate) async fn handle_mark_read<W>(
    conversation_id: ConversationId,
    message_id: Option<MessageId>,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    // Default to the newest stored message; the helper attests the effect.
    let resolved = message_id
        .as_ref()
        .map(|id| id.local_id.clone())
        .or_else(|| {
            state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .messaging()
                .history(&conversation_id, 1, None)
                .ok()
                .and_then(|(page, _)| page.last().map(|message| message.id.local_id.clone()))
        });
    let account = conversation_id.account_id.as_str().to_string();
    let conversation = conversation_id.local_id.clone();
    fire_messaging(
        MessagingCommand::MarkRead {
            conversation_id: conversation_id.clone(),
            message_id: message_id.clone(),
        },
        handover_gmessages::contract::HelperCommand::MarkRead {
            account,
            conversation,
            message: resolved,
        },
        conversation_id,
        writer,
        state,
        messaging,
    )
    .await
}

pub(crate) async fn handle_typing<W>(
    conversation_id: ConversationId,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let account = conversation_id.account_id.as_str().to_string();
    let conversation = conversation_id.local_id.clone();
    fire_messaging(
        MessagingCommand::TypingStart {
            conversation_id: conversation_id.clone(),
        },
        handover_gmessages::contract::HelperCommand::Typing {
            account,
            conversation,
        },
        conversation_id,
        writer,
        state,
        messaging,
    )
    .await
}

pub(crate) async fn handle_delete_message<W>(
    message_id: MessageId,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let account = message_id.conversation_id.account_id.as_str().to_string();
    let conversation = message_id.conversation_id.local_id.clone();
    let message = message_id.local_id.clone();
    request_messaging(
        MessagingCommand::DeleteMessage {
            message_id: message_id.clone(),
        },
        move |request_id| handover_gmessages::contract::HelperCommand::DeleteMessage {
            request_id,
            account,
            conversation,
            message,
        },
        writer,
        state,
        messaging,
    )
    .await
}

pub(crate) async fn handle_open_conversation<W>(
    account_id: MessagingAccountId,
    addresses: Vec<String>,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let account = account_id.as_str().to_string();
    request_messaging(
        MessagingCommand::OpenConversation {
            account_id: account_id.clone(),
            addresses: addresses.clone(),
        },
        move |request_id| handover_gmessages::contract::HelperCommand::OpenConversation {
            request_id,
            account,
            addresses,
        },
        writer,
        state,
        messaging,
    )
    .await
}

pub(crate) async fn handle_sync<W>(
    account_id: MessagingAccountId,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let known = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .account(&account_id)
        .is_some();
    if !known {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::UnknownMessagingAccount,
                "messaging account is not known",
            ),
        )
        .await?;
        return Ok(true);
    }
    let hub = match require_messaging_hub(messaging) {
        Ok(hub) => hub,
        Err((code, message)) => {
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            return Ok(true);
        }
    };
    match hub
        .fire(handover_gmessages::contract::HelperCommand::Sync {
            account: account_id.as_str().into(),
        })
        .await
    {
        Ok(()) => {
            write_json_line(
                writer,
                &ServerMessage::new(ServerPayload::AccountAccepted { account_id }),
            )
            .await?;
            Ok(true)
        }
        Err(error) => {
            let (code, message) = helper_call_error(error);
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            Ok(true)
        }
    }
}

pub(crate) async fn handle_login<W>(
    account_id: MessagingAccountId,
    bundle_b64: String,
    writer: &mut W,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    if account_id.as_str().is_empty() || account_id.as_str().len() > 128 {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::InvalidMessagingCommand,
                "invalid messaging account",
            ),
        )
        .await?;
        return Ok(true);
    }
    if crate::messaging_backend::validate_login_bundle(&bundle_b64).is_err() {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::CredentialRejected,
                "credential bundle was rejected",
            ),
        )
        .await?;
        return Ok(true);
    }
    let hub = match require_messaging_hub(messaging) {
        Ok(hub) => hub,
        Err((code, message)) => {
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            return Ok(true);
        }
    };
    if handover_gmessages::contract::is_native_browser_login_bundle(&bundle_b64)
        && !hub.accepts_native_browser_login().await
    {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::CredentialRejected,
                "native browser login requires the in-tree helper",
            ),
        )
        .await?;
        return Ok(true);
    }
    // The bundle travels the local socket and the local helper pipe only.
    // It is never logged, never stored by the daemon, and never argv.
    let account = account_id.as_str().to_string();
    match hub
        .fire(handover_gmessages::contract::HelperCommand::Login {
            account,
            bundle_b64,
        })
        .await
    {
        Ok(()) => {
            write_json_line(
                writer,
                &ServerMessage::new(ServerPayload::AccountAccepted { account_id }),
            )
            .await?;
            Ok(true)
        }
        Err(error) => {
            let (code, message) = helper_call_error(error);
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            Ok(true)
        }
    }
}

pub(crate) async fn handle_logout<W>(
    account_id: MessagingAccountId,
    writer: &mut W,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let hub = match require_messaging_hub(messaging) {
        Ok(hub) => hub,
        Err((code, message)) => {
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            return Ok(true);
        }
    };
    // Revocation happens helper-side (remote revoke plus local secret
    // deletion); the daemon drops its copy when AccountRemoved arrives.
    // Acceptance here means the request was queued, not that access is gone.
    match hub
        .fire(handover_gmessages::contract::HelperCommand::Logout {
            account: account_id.as_str().into(),
        })
        .await
    {
        Ok(()) => {
            write_json_line(
                writer,
                &ServerMessage::new(ServerPayload::AccountAccepted { account_id }),
            )
            .await?;
            Ok(true)
        }
        Err(error) => {
            let (code, message) = helper_call_error(error);
            write_json_line(writer, &ServerMessage::protocol_error(code, message)).await?;
            Ok(true)
        }
    }
}

pub(crate) async fn handle_conversations<W>(
    account_id: MessagingAccountId,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let (known, conversations) = {
        let guard = state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            guard.messaging().account(&account_id).is_some(),
            guard
                .messaging()
                .snapshot_conversations()
                .into_iter()
                .filter(|conversation| conversation.id.account_id == account_id)
                .collect::<Vec<_>>(),
        )
    };
    if !known {
        write_json_line(
            writer,
            &ServerMessage::protocol_error(
                ErrorCode::UnknownMessagingAccount,
                "messaging account is not known",
            ),
        )
        .await?;
        return Ok(true);
    }
    let response = ServerMessage::new(ServerPayload::Conversations {
        conversations: conversations.clone(),
    });
    if serde_json::to_vec(&response).map_or(true, |encoded| {
        encoded.len() + 1 > handover_ipc::PREFERRED_LINE_BYTES
    }) {
        write_list_chunks(
            writer,
            conversations,
            |items| {
                Ok(
                    serde_json::to_vec(&ServerMessage::new(ServerPayload::ConversationsChunk {
                        conversations: items.to_vec(),
                        done: false,
                    }))?
                    .len(),
                )
            },
            |conversations, done| ServerPayload::ConversationsChunk {
                conversations,
                done,
            },
        )
        .await?;
    } else {
        write_json_line(writer, &response).await?;
    }
    Ok(true)
}

pub(crate) async fn handle_history<W>(
    conversation_id: ConversationId,
    limit: Option<u32>,
    cursor: Option<String>,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let limit = limit.unwrap_or(25).clamp(1, 100) as usize;
    let archive = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .message_archive
        .clone();
    let newest = || {
        state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .history(&conversation_id, 1, None)
            .ok()
            .and_then(|(messages, _)| messages.into_iter().last())
    };
    let mut latest = newest();
    let newer_activity = {
        let state = state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = state.messaging();
        cursor.is_none()
            && store
                .account(&conversation_id.account_id)
                .is_some_and(|account| account.connected && account.authenticated)
            && store
                .conversation(&conversation_id)
                .and_then(|conversation| conversation.last_activity_at)
                .is_some_and(|activity| {
                    latest
                        .as_ref()
                        .and_then(|message| message.sent_at)
                        .is_none_or(|cached| activity > cached)
                })
    };
    if newer_activity && let Some(hub) = messaging {
        if hub
            .fetch_through_helper(
                conversation_id.account_id.as_str(),
                &conversation_id.local_id,
                limit as u32,
                None,
            )
            .await
            .is_err()
        {
            write_json_line(
                writer,
                &ServerMessage::conversation_error(
                    ErrorCode::HistoryUnavailable,
                    "latest history is unavailable",
                    conversation_id,
                ),
            )
            .await?;
            return Ok(true);
        }
        latest = newest();
    }
    if let Some(archive) = &archive
        && let Ok(Some((messages, cursor_next))) = archive
            .history(conversation_id.clone(), limit, cursor.clone(), latest)
            .await
    {
        let (messages, cursor_next) = fit_history_page(&conversation_id, messages, cursor_next);
        write_json_line(
            writer,
            &ServerMessage::new(ServerPayload::History {
                conversation_id,
                messages,
                cursor_next,
            }),
        )
        .await?;
        return Ok(true);
    }
    // A sparse live window cannot prove that older pages are contiguous.
    // Full-history and older-page requests fill archive gaps from the helper
    // once, then reuse the exact stored provider pages on subsequent reads.
    if let (Some(archive), Some(hub)) = (&archive, messaging) {
        let known = state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .conversation(&conversation_id)
            .is_some();
        if known && (limit == 100 || cursor.is_some()) {
            let fetched = hub
                .fetch_through_helper(
                    conversation_id.account_id.as_str(),
                    &conversation_id.local_id,
                    limit as u32,
                    cursor.clone(),
                )
                .await;
            let page = if fetched.is_ok() {
                archive
                    .history(conversation_id.clone(), limit, cursor.clone(), None)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            if let Some((messages, cursor_next)) = page {
                let (messages, cursor_next) =
                    fit_history_page(&conversation_id, messages, cursor_next);
                write_json_line(
                    writer,
                    &ServerMessage::new(ServerPayload::History {
                        conversation_id,
                        messages,
                        cursor_next,
                    }),
                )
                .await?;
            } else {
                write_json_line(
                    writer,
                    &ServerMessage::conversation_error(
                        ErrorCode::HistoryUnavailable,
                        "history page is unavailable",
                        conversation_id.clone(),
                    ),
                )
                .await?;
            }
            return Ok(true);
        }
    }
    let read = || {
        state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .history(&conversation_id, limit, cursor.as_deref())
    };
    match read() {
        Ok((mut messages, mut cursor_next)) => {
            // A successful local read may still be only a bounded live-event
            // window. If the caller asks for more than we currently hold,
            // give the helper one chance to fill the newest page before
            // declaring that history is exhausted. Default-size reads need
            // this too: a live event may have created only a partial window.
            let needs_history_fetch = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .messaging()
                .needs_history_fetch(&conversation_id, limit);
            if cursor.is_none()
                && messages.len() < limit
                && needs_history_fetch
                && let Some(hub) = messaging
                && hub
                    .fetch_through_helper(
                        conversation_id.account_id.as_str(),
                        &conversation_id.local_id,
                        limit as u32,
                        None,
                    )
                    .await
                    .is_ok()
                && let Ok((fetched_messages, fetched_cursor)) = read()
            {
                messages = fetched_messages;
                cursor_next = fetched_cursor;
            }
            let (messages, cursor_next) = fit_history_page(&conversation_id, messages, cursor_next);
            write_json_line(
                writer,
                &ServerMessage::new(ServerPayload::History {
                    conversation_id,
                    messages,
                    cursor_next,
                }),
            )
            .await?;
            Ok(true)
        }
        Err(HistoryGap::UnknownConversation) => {
            write_json_line(
                writer,
                &ServerMessage::conversation_error(
                    ErrorCode::UnknownConversation,
                    "conversation is not known",
                    conversation_id.clone(),
                ),
            )
            .await?;
            Ok(true)
        }
        Err(HistoryGap::CursorOutsideWindow) => {
            // The cursor aged out of the bounded window: page older history
            // through the helper, then serve from the merged window.
            let hub = match require_messaging_hub(messaging) {
                Ok(hub) => hub,
                Err((code, message)) => {
                    write_json_line(
                        writer,
                        &ServerMessage::conversation_error(code, message, conversation_id.clone()),
                    )
                    .await?;
                    return Ok(true);
                }
            };
            let fetched = hub
                .fetch_through_helper(
                    conversation_id.account_id.as_str(),
                    &conversation_id.local_id,
                    limit as u32,
                    cursor.clone(),
                )
                .await;
            if fetched.is_err() {
                write_json_line(
                    writer,
                    &ServerMessage::conversation_error(
                        ErrorCode::HistoryUnavailable,
                        "older history is unavailable",
                        conversation_id.clone(),
                    ),
                )
                .await?;
                return Ok(true);
            }
            let archived = if let Some(archive) = &archive {
                archive
                    .history(conversation_id.clone(), limit, cursor.clone(), None)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            match archived
                .ok_or(HistoryGap::CursorOutsideWindow)
                .or_else(|_| read())
            {
                Ok((messages, cursor_next)) => {
                    let (messages, cursor_next) =
                        fit_history_page(&conversation_id, messages, cursor_next);
                    write_json_line(
                        writer,
                        &ServerMessage::new(ServerPayload::History {
                            conversation_id,
                            messages,
                            cursor_next,
                        }),
                    )
                    .await?;
                    Ok(true)
                }
                Err(_) => {
                    write_json_line(
                        writer,
                        &ServerMessage::conversation_error(
                            ErrorCode::HistoryUnavailable,
                            "older history is unavailable",
                            conversation_id,
                        ),
                    )
                    .await?;
                    Ok(true)
                }
            }
        }
    }
}

fn command_error(
    code: ErrorCode,
    message: impl Into<String>,
    conversation_id: &ConversationId,
) -> ServerMessage {
    if conversation_id.local_id.is_empty() {
        ServerMessage::protocol_error(code, message)
    } else {
        ServerMessage::conversation_error(code, message, conversation_id.clone())
    }
}

fn validated_messaging_hub<'a>(
    command: &MessagingCommand,
    state: &Arc<RwLock<StateStore>>,
    messaging: &'a Option<MessagingHub>,
) -> Result<&'a MessagingHub, (ErrorCode, String)> {
    state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .validate_messaging_command(command)
        .map_err(|error| {
            let (code, message) = messaging_validation_error(&error);
            (code, message.to_owned())
        })?;
    require_messaging_hub(messaging)
}

/// Validate a command, forward it for a `CommandResult` acceptance report,
/// and reply with the acceptance. Acceptance is never delivery.
async fn request_send<W>(
    command: MessagingCommand,
    build: impl FnOnce(String) -> handover_gmessages::contract::HelperCommand,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
    events: &broadcast::Sender<StateEvent>,
    draft: Option<handover_core::MessageDraft>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    use handover_core::{MessageStatus, OutgoingOperationKind, OutgoingOutcome};
    let conversation_id = command.conversation_id();
    let hub = match validated_messaging_hub(&command, state, messaging) {
        Ok(hub) => hub,
        Err((code, message)) => {
            write_json_line(writer, &command_error(code, message, &conversation_id)).await?;
            return Ok(true);
        }
    };
    let kind = if matches!(
        command,
        MessagingCommand::SendMedia { .. } | MessagingCommand::SendAttachments { .. }
    ) {
        OutgoingOperationKind::Media
    } else {
        OutgoingOperationKind::Text
    };
    let id = match crate::outgoing::begin(state, events, command.conversation_id(), kind).await {
        Ok(id) => id,
        Err(_) => {
            write_json_line(
                writer,
                &command_error(
                    ErrorCode::BackendRejected,
                    "outgoing operation could not be recorded; send was not submitted",
                    &conversation_id,
                ),
            )
            .await?;
            return Ok(true);
        }
    };
    if let Some(draft) = draft {
        let workspace = state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .message_workspace
            .clone();
        if let Err(error) = workspace.draft_send(draft, id.clone(), None).await {
            let (code, message) = match error {
                crate::messaging_workspace::WorkspaceError::Conflict => (
                    ErrorCode::DraftConflict,
                    "Draft changed or is already submitted; reload it before continuing",
                ),
                crate::messaging_workspace::WorkspaceError::Invalid(_) => (
                    ErrorCode::InvalidMessagingCommand,
                    "Draft exceeds its limits or has invalid scope",
                ),
                _ => (
                    ErrorCode::BackendUnavailable,
                    "Draft could not be retained; send was not submitted",
                ),
            };
            crate::outgoing::update(state, events, &id, OutgoingOutcome::Rejected, None);
            let _ = crate::outgoing::persist(state).await;
            write_json_line(writer, &command_error(code, message, &conversation_id)).await?;
            return Ok(true);
        }
    }
    match hub.request_with_id(id.clone(), build).await {
        Ok(_) => {
            crate::outgoing::update(
                state,
                events,
                &id,
                OutgoingOutcome::Provider(MessageStatus::Accepted),
                None,
            );
            // Journal the acknowledgement before replying. If this fails, the
            // pre-submit entry still makes a restart truthful as Unknown.
            if let Err(error) = crate::outgoing::persist(state).await {
                tracing::warn!(%error, "could not persist outgoing acknowledgement");
            }
            write_json_line(
                writer,
                &ServerMessage::new(ServerPayload::MessageAccepted { request_id: id }),
            )
            .await?;
        }
        Err(error) => {
            let definitive = matches!(
                error,
                HelperCallError::NotSubmitted
                    | HelperCallError::Busy
                    | HelperCallError::Rejected(_)
                    | HelperCallError::BadBundle
            );
            crate::outgoing::update(
                state,
                events,
                &id,
                if definitive {
                    OutgoingOutcome::Rejected
                } else {
                    OutgoingOutcome::Unknown
                },
                None,
            );
            if let Err(error) = crate::outgoing::persist(state).await {
                tracing::warn!(%error, "could not persist outgoing outcome");
            }
            let (code, message) = if definitive {
                helper_call_error(error)
            } else {
                (
                    ErrorCode::SendOutcomeUnknown,
                    format!("send outcome unknown; operation {id}; do not automatically resend"),
                )
            };
            write_json_line(writer, &command_error(code, message, &conversation_id)).await?;
        }
    }
    Ok(true)
}

pub(crate) async fn request_messaging<W>(
    command: MessagingCommand,
    build: impl FnOnce(String) -> handover_gmessages::contract::HelperCommand,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let conversation_id = command.conversation_id();
    let hub = match validated_messaging_hub(&command, state, messaging) {
        Ok(hub) => hub,
        Err((code, message)) => {
            write_json_line(writer, &command_error(code, message, &conversation_id)).await?;
            return Ok(true);
        }
    };
    match hub.request(build).await {
        Ok(outcome) => {
            write_json_line(
                writer,
                &ServerMessage::new(ServerPayload::MessageAccepted {
                    request_id: outcome.request_id,
                }),
            )
            .await?;
            Ok(true)
        }
        Err(error) => {
            let (code, message) = helper_call_error(error);
            write_json_line(writer, &command_error(code, message, &conversation_id)).await?;
            Ok(true)
        }
    }
}

/// Validate a fire-and-forget command (read receipts, typing pings) and
/// queue it for the helper. The reply confirms daemon acceptance only.
pub(crate) async fn fire_messaging<W>(
    command: MessagingCommand,
    helper: handover_gmessages::contract::HelperCommand,
    conversation_id: ConversationId,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<MessagingHub>,
) -> Result<bool, IpcError>
where
    W: AsyncWrite + Unpin,
{
    let hub = match validated_messaging_hub(&command, state, messaging) {
        Ok(hub) => hub,
        Err((code, message)) => {
            write_json_line(writer, &command_error(code, message, &conversation_id)).await?;
            return Ok(true);
        }
    };
    match hub.fire(helper).await {
        Ok(()) => {
            write_json_line(
                writer,
                &ServerMessage::new(ServerPayload::ConversationAccepted { conversation_id }),
            )
            .await?;
            Ok(true)
        }
        Err(error) => {
            let (code, message) = helper_call_error(error);
            write_json_line(writer, &command_error(code, message, &conversation_id)).await?;
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use handover_core::{
        BatteryState, Capability, Device, DeviceEvent, DeviceId, MediaCommand, MediaControl,
        MediaEvent, MediaSession, MediaSessionId, Message, MessageId, MessagingAccountId,
        Notification, NotificationEvent, NotificationId, PlaybackState,
    };
    use handover_ipc::{Client, ServerPayload};
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};

    use super::*;

    #[test]
    fn oversized_history_page_is_cut_newest_first() {
        use handover_core::{ConversationId, Participant};
        let conversation = ConversationId::new(MessagingAccountId::new("a"), "c");
        // 100 legal messages at maximum text size would exceed the
        // 1 MiB line limit several times over.
        let messages: Vec<Message> = (0..100)
            .map(|index| Message {
                id: MessageId::new(conversation.clone(), format!("m{index:03}")),
                sender: Participant {
                    local_id: "peer".into(),
                    display_name: None,
                    address: None,
                    is_self: false,
                },
                transport: None,
                sent_at: Some(index),
                text: Some("x".repeat(8000)),
                attachments: vec![],
                reply_preview: None,
                reply_to: None,
                reactions: vec![],
                deleted: false,
            })
            .collect();
        let (kept, cursor) = fit_history_page(&conversation, messages, None);
        assert!(!kept.is_empty());
        assert!(kept.len() < 100);
        let encoded = serde_json::to_vec(&ServerMessage::new(ServerPayload::History {
            conversation_id: conversation,
            messages: kept.clone(),
            cursor_next: cursor.clone(),
        }))
        .expect("serializes");
        assert!(encoded.len() <= MAX_HISTORY_LINE_BYTES);
        // The cursor addresses the oldest kept message, so the next
        // page overlaps the cut instead of skipping it.
        assert_eq!(
            cursor.as_deref(),
            kept.first().map(|message| message.id.local_id.as_str())
        );
        assert_eq!(kept.last().map(|m| m.id.local_id.as_str()), Some("m099"));
    }

    #[tokio::test]
    async fn oversized_snapshot_chunks_every_collection() {
        let notifications = (0..2)
            .map(|index| Notification {
                id: NotificationId::new(DeviceId::new("phone"), index.to_string()),
                app_name: "Messages".into(),
                title: "Large".into(),
                body: "x".repeat(700 * 1024),
                icon_path: None,
                clearable: true,
                actions: vec![],
                reply_supported: false,
            })
            .collect();
        let (mut reader, mut writer) = tokio::io::duplex(4 * 1024 * 1024);
        write_state_chunks(
            &mut writer,
            SnapshotChunkKind::Snapshot,
            vec![],
            notifications,
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
        )
        .await
        .expect("snapshot chunks fit");
        drop(writer);

        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.expect("read chunks");
        let lines = bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty());
        let mut total_notifications = 0;
        for line in lines {
            assert!(line.len() < handover_ipc::PREFERRED_LINE_BYTES);
            let message: ServerMessage = serde_json::from_slice(line).expect("valid chunk");
            if let ServerPayload::SnapshotChunk { notifications, .. } = message.payload {
                total_notifications += notifications.len();
            }
        }
        assert_eq!(total_notifications, 2);
    }

    fn device(name: &str, percentage: u8) -> Device {
        Device {
            id: DeviceId::new(name.to_lowercase()),
            name: name.into(),
            connected: true,
            paired: true,
            battery: Some(BatteryState::new(percentage, false).expect("valid battery")),
            connectivity: None,
            capabilities: BTreeSet::from([Capability::Battery]),
        }
    }

    #[tokio::test]
    async fn pre_subscription_reads_have_a_bounded_idle_timeout() {
        let (_client, server) = tokio::io::duplex(64);
        let mut reader = BufReader::new(server);
        assert!(
            read_pre_subscription_request(&mut reader, Duration::from_millis(1))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn calls_snapshot_and_rejections_use_isolated_ipc() {
        use handover_core::{CallAction, CallEvent, CallPhase, CallState};
        let (_directory, path, state, _events, task) = server_with_device().await;
        // No native backend or real phone exists in this fixture.
        let call = CallState {
            device_id: DeviceId::new("phone"),
            phase: CallPhase::Idle,
            controls: BTreeSet::from([CallAction::Place]),
            generation: 1,
        };
        state
            .write()
            .unwrap()
            .apply(StateEvent::Call(CallEvent::Updated(call.clone())));
        let mut client = Client::connect_to(path.clone()).await.unwrap();
        assert_eq!(client.calls().await.unwrap(), vec![call.clone()]);
        assert!(
            client
                .call_control(call.device_id.clone(), CallAction::Answer, None)
                .await
                .is_err()
        );
        assert!(
            client
                .call_control(
                    call.device_id.clone(),
                    CallAction::Place,
                    Some("*#06#".into())
                )
                .await
                .is_err()
        );
        let subscription = client.subscribe().await.unwrap();
        assert_eq!(subscription.calls, vec![call]);
        task.abort();
    }

    fn notification() -> Notification {
        Notification {
            id: NotificationId::new(DeviceId::new("phone"), "1"),
            app_name: "Messages".into(),
            title: "Alice".into(),
            body: "Hello".into(),
            icon_path: None,
            clearable: true,
            actions: Vec::new(),
            reply_supported: true,
        }
    }

    fn media_session() -> MediaSession {
        MediaSession {
            id: MediaSessionId::new(DeviceId::new("phone"), "Player"),
            application: "Player".into(),
            title: Some("Test song".into()),
            artist: None,
            album: None,
            playback: PlaybackState::Paused,
            position_ms: Some(0),
            duration_ms: None,
            volume_percent: None,
            controls: BTreeSet::from([MediaControl::Play]),
        }
    }

    #[tokio::test]
    async fn media_snapshot_subscription_and_events_are_consistent() {
        let (_directory, path, state, events, task) = server_with_device().await;
        let session = media_session();
        state
            .write()
            .unwrap()
            .apply(StateEvent::Media(MediaEvent::Added(session.clone())));
        let mut client = Client::connect_to(path.clone()).await.expect("connect");
        assert_eq!(
            client.media_sessions().await.expect("list"),
            vec![session.clone()]
        );
        let client = Client::connect_to(path).await.expect("connect");
        let mut subscription = client.subscribe().await.expect("subscribe");
        assert_eq!(subscription.media_sessions, vec![session.clone()]);
        let mut updated = session;
        updated.playback = PlaybackState::Playing;
        state
            .write()
            .unwrap()
            .apply(StateEvent::Media(MediaEvent::Updated(updated.clone())));
        events
            .send(StateEvent::Media(MediaEvent::Updated(updated.clone())))
            .expect("subscriber");
        assert_eq!(
            subscription.next_message().await.expect("event").payload,
            ServerPayload::MediaUpdated {
                media_session: updated
            }
        );
        task.abort();
    }

    #[tokio::test]
    async fn media_preflight_rejects_unknown_and_unsupported_controls() {
        let (_directory, path, state, _events, task) = server_with_device().await;
        let mut client = Client::connect_to(path).await.expect("connect");
        let id = media_session().id;
        assert!(matches!(
            client
                .media_command(MediaCommand::Play { id: id.clone() })
                .await,
            Err(IpcError::Server {
                code: ErrorCode::MediaSessionNotFound,
                ..
            })
        ));
        state
            .write()
            .unwrap()
            .apply(StateEvent::Media(MediaEvent::Added(media_session())));
        assert!(matches!(
            client.media_command(MediaCommand::Pause { id }).await,
            Err(IpcError::Server {
                code: ErrorCode::InvalidMediaCommand,
                ..
            })
        ));
        task.abort();
    }

    async fn server_with_device() -> (
        TempDir,
        PathBuf,
        Arc<RwLock<StateStore>>,
        broadcast::Sender<StateEvent>,
        tokio::task::JoinHandle<()>,
    ) {
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("handoverd.sock");
        let mut store = StateStore::default();
        store.apply(StateEvent::Device(DeviceEvent::Added(device("Phone", 72))));
        let state = Arc::new(RwLock::new(store));
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let server = IpcServer::bind_at(path.clone(), Arc::clone(&state), events.clone(), None)
            .await
            .expect("server binds");
        let task = tokio::spawn(async move {
            server.run().await.expect("server runs");
        });
        (directory, path, state, events, task)
    }

    #[tokio::test]
    async fn serves_device_snapshot() {
        let (_directory, path, _state, _events, task) = server_with_device().await;
        let mut client = Client::connect_to(path).await.expect("client connects");

        let devices = client.devices().await.expect("snapshot succeeds");

        assert_eq!(devices, vec![device("Phone", 72)]);
        task.abort();
    }

    #[tokio::test]
    async fn subscription_receives_device_event() {
        let (_directory, path, state, events, task) = server_with_device().await;
        let client = Client::connect_to(path).await.expect("client connects");
        let mut subscription = client.subscribe().await.expect("subscription succeeds");
        let updated = device("Phone", 71);
        state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .apply(StateEvent::Device(DeviceEvent::Updated(updated.clone())));

        events
            .send(StateEvent::Device(DeviceEvent::Updated(updated.clone())))
            .expect("subscriber exists");
        let message = subscription.next_message().await.expect("event arrives");

        assert_eq!(
            message.payload,
            ServerPayload::DeviceUpdated { device: updated }
        );
        task.abort();
    }

    #[tokio::test]
    async fn serves_multiple_clients_after_disconnect() {
        let (_directory, path, _state, _events, task) = server_with_device().await;
        let first = Client::connect_to(path.clone())
            .await
            .expect("first client connects");
        let mut second = Client::connect_to(path)
            .await
            .expect("second client connects");
        drop(first);

        assert_eq!(
            second.devices().await.expect("second client works"),
            vec![device("Phone", 72)]
        );
        task.abort();
    }

    #[tokio::test]
    async fn native_notification_commands_fail_when_the_backend_is_absent() {
        use handover_core::{Notification, NotificationId};
        let (_directory, path, state, _events, task) = server_with_device().await;
        let native = Notification {
            id: NotificationId::new(handover_core::DeviceId::new("native:cert"), "key-1"),
            app_name: "Example".into(),
            title: "Hello".into(),
            body: "World".into(),
            icon_path: None,
            clearable: true,
            actions: vec![],
            reply_supported: false,
        };
        state
            .write()
            .unwrap()
            .apply(StateEvent::Notification(NotificationEvent::Added(
                native.clone(),
            )));
        let mut client = Client::connect_to(path).await.expect("connect");
        // No native backend is running in this test, so routing must report
        // an unavailable native path for a `native:` device.
        let error = client
            .dismiss_notification(native.id)
            .await
            .expect_err("native backend absent");
        assert!(matches!(
            error,
            IpcError::Server {
                code: ErrorCode::BackendUnavailable,
                ..
            }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn native_media_commands_fail_when_the_backend_is_absent() {
        use handover_core::{MediaSession, MediaSessionId, PlaybackState};
        let (_directory, path, state, _events, task) = server_with_device().await;
        // The fixture device lacks the media capability, so add a capable
        // native device first: routing is checked after validation passes.
        let device = Device {
            id: DeviceId::new("native:cert"),
            name: "Native Phone".into(),
            connected: true,
            paired: true,
            battery: None,
            connectivity: None,
            capabilities: BTreeSet::from([
                handover_core::Capability::Battery,
                handover_core::Capability::Media,
            ]),
        };
        state
            .write()
            .unwrap()
            .apply(StateEvent::Device(DeviceEvent::Added(device.clone())));
        let session = MediaSession {
            id: MediaSessionId::new(device.id.clone(), "com.example.music"),
            application: "Example Music".into(),
            title: Some("Test track".into()),
            artist: None,
            album: None,
            playback: PlaybackState::Playing,
            position_ms: None,
            duration_ms: None,
            volume_percent: None,
            controls: BTreeSet::from([handover_core::MediaControl::Pause]),
        };
        state
            .write()
            .unwrap()
            .apply(StateEvent::Media(MediaEvent::Added(session.clone())));
        let mut client = Client::connect_to(path).await.expect("connect");
        // No native backend is running in this test, so routing must report
        // an unavailable native path for a `native:` session.
        let error = client
            .media_command(MediaCommand::Pause { id: session.id })
            .await
            .expect_err("native backend absent");
        assert!(matches!(
            error,
            IpcError::Server {
                code: ErrorCode::BackendUnavailable,
                ..
            }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn notification_snapshot_and_subscription_are_consistent() {
        let (_directory, path, state, events, task) = server_with_device().await;
        let current = notification();
        state
            .write()
            .unwrap()
            .apply(StateEvent::Notification(NotificationEvent::Added(
                current.clone(),
            )));
        let mut client = Client::connect_to(path.clone()).await.expect("connect");
        assert_eq!(
            client.notifications().await.expect("list"),
            vec![current.clone()]
        );

        let client = Client::connect_to(path).await.expect("connect");
        let mut subscription = client.subscribe().await.expect("subscribe");
        assert_eq!(subscription.notifications, vec![current.clone()]);

        let mut updated = current.clone();
        updated.title = "Alice again".into();
        state
            .write()
            .unwrap()
            .apply(StateEvent::Notification(NotificationEvent::Updated(
                updated.clone(),
            )));
        events
            .send(StateEvent::Notification(NotificationEvent::Updated(
                updated.clone(),
            )))
            .expect("subscriber");
        assert_eq!(
            subscription.next_message().await.expect("event").payload,
            ServerPayload::NotificationUpdated {
                notification: updated
            }
        );
        task.abort();
    }

    #[tokio::test]
    async fn rejects_unknown_notification_and_action_without_dbus() {
        let (_directory, path, state, _events, task) = server_with_device().await;
        let mut client = Client::connect_to(path).await.expect("connect");
        let error = client
            .dismiss_notification(notification().id.clone())
            .await
            .expect_err("unknown notification");
        assert!(matches!(
            error,
            IpcError::Server {
                code: ErrorCode::NotificationNotFound,
                ..
            }
        ));

        let current = notification();
        state
            .write()
            .unwrap()
            .apply(StateEvent::Notification(NotificationEvent::Added(
                current.clone(),
            )));
        let error = client
            .invoke_notification_action(current.id, "unknown".into())
            .await
            .expect_err("unknown action");
        assert!(matches!(
            error,
            IpcError::Server {
                code: ErrorCode::InvalidNotificationCommand,
                ..
            }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn lag_recovery_snapshot_contains_both_state_maps() {
        let (_directory, _path, state, _events, task) = server_with_device().await;
        let current = notification();
        state
            .write()
            .unwrap()
            .apply(StateEvent::Notification(NotificationEvent::Added(
                current.clone(),
            )));

        let media = media_session();
        state
            .write()
            .unwrap()
            .apply(StateEvent::Media(MediaEvent::Added(media.clone())));

        assert_eq!(
            snapshot_payload(&state, true, false),
            ServerPayload::Snapshot {
                devices: vec![device("Phone", 72)],
                notifications: vec![current],
                media_sessions: vec![media],
                calls: vec![],
                messaging_accounts: vec![],
                conversations: vec![],
                typing_states: vec![],
                read_states: vec![],
            }
        );
        task.abort();
    }

    #[tokio::test]
    async fn malformed_input_gets_controlled_error() {
        let (_directory, path, _state, _events, task) = server_with_device().await;
        let mut stream = UnixStream::connect(path)
            .await
            .expect("raw client connects");
        stream
            .write_all(b"this is not json\n")
            .await
            .expect("write succeeds");
        let (reader, _writer) = stream.into_split();
        let mut reader = BufReader::new(reader);

        let response: ServerMessage = read_json_line(&mut reader)
            .await
            .expect("read succeeds")
            .expect("response exists");

        assert!(matches!(
            response.payload,
            ServerPayload::Error {
                code: ErrorCode::MalformedRequest,
                ..
            }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn unsupported_protocol_gets_controlled_error() {
        let (_directory, path, _state, _events, task) = server_with_device().await;
        let mut stream = UnixStream::connect(path)
            .await
            .expect("raw client connects");
        stream
            .write_all(b"{\"protocol\":2,\"method\":\"hello\"}\n")
            .await
            .expect("write succeeds");
        let (reader, _writer) = stream.into_split();
        let mut reader = BufReader::new(reader);

        let response: ServerMessage = read_json_line(&mut reader)
            .await
            .expect("read succeeds")
            .expect("response exists");

        assert!(matches!(
            response.payload,
            ServerPayload::Error {
                code: ErrorCode::UnsupportedProtocol,
                ..
            }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn bounded_event_channel_reports_lag() {
        let (events, mut receiver) = broadcast::channel(2);
        for percentage in [70, 69, 68] {
            events
                .send(StateEvent::Device(DeviceEvent::Updated(device(
                    "Phone", percentage,
                ))))
                .expect("receiver exists");
        }

        assert!(matches!(
            receiver.recv().await,
            Err(broadcast::error::RecvError::Lagged(1))
        ));
    }

    #[test]
    fn outgoing_url_validation_accepts_real_urls_and_rejects_unsafe_values() {
        assert_eq!(
            validate_outgoing_url("https://example.com/a?q=1"),
            Ok("https://example.com/a?q=1".into())
        );
        assert!(validate_outgoing_url("mailto:someone@example.com").is_ok());
        for input in [
            "",
            "example.com",
            " https://example.com",
            "javascript:alert(1)",
            "file:///tmp/x",
            "https://example.com\n",
        ] {
            assert_eq!(
                validate_outgoing_url(input),
                Err(ErrorCode::InvalidResource)
            );
        }
    }

    #[tokio::test]
    async fn file_validation_accepts_regular_unicode_file_and_rejects_other_paths() {
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("handover ✓ test.txt");
        tokio::fs::write(&path, b"harmless test content")
            .await
            .expect("test file");
        let file_url = Url::from_file_path(&path).expect("file URL").to_string();
        assert_eq!(validate_file_url(&file_url).await, Ok(file_url.clone()));
        let link = directory.path().join("linked file.txt");
        std::os::unix::fs::symlink(&path, &link).expect("create test symlink");
        let link_url = Url::from_file_path(&link).expect("file URL").to_string();
        assert_eq!(validate_file_url(&link_url).await, Ok(link_url));
        let missing = Url::from_file_path(directory.path().join("missing.txt"))
            .expect("file URL")
            .to_string();
        assert_eq!(
            validate_file_url(&missing).await,
            Err(ErrorCode::ResourceNotFound)
        );
        assert_eq!(
            validate_file_url(Url::from_file_path(directory.path()).unwrap().as_ref()).await,
            Err(ErrorCode::InvalidResource)
        );
        assert_eq!(
            validate_file_url(&format!("{file_url}?unexpected=1")).await,
            Err(ErrorCode::InvalidResource)
        );
    }

    #[tokio::test]
    async fn share_preflight_rejects_unknown_device_and_unsupported_plugin() {
        let (_directory, path, _state, _events, task) = server_with_device().await;
        let mut client = Client::connect_to(path).await.expect("client connects");
        let unknown = client
            .send_url(DeviceId::new("unknown"), "https://example.com".into())
            .await
            .expect_err("unknown target");
        assert!(matches!(
            unknown,
            IpcError::Server {
                code: ErrorCode::UnknownDevice,
                ..
            }
        ));
        let unsupported = client
            .send_url(DeviceId::new("phone"), "https://example.com".into())
            .await
            .expect_err("unsupported plugin");
        assert!(matches!(
            unsupported,
            IpcError::Server {
                code: ErrorCode::UnsupportedCapability,
                ..
            }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn share_preflight_rejects_missing_file_before_dbus() {
        let (_directory, path, state, _events, task) = server_with_device().await;
        let mut capable = device("Phone", 72);
        capable.capabilities.insert(Capability::FileTransfer);
        state
            .write()
            .unwrap()
            .apply(StateEvent::Device(DeviceEvent::Updated(capable)));
        let mut client = Client::connect_to(path).await.expect("client connects");
        let missing =
            Url::from_file_path("/tmp/handover-definitely-missing-test.txt").expect("file URL");
        let error = client
            .send_file_url(DeviceId::new("phone"), missing.into())
            .await
            .expect_err("missing file");
        assert!(matches!(
            error,
            IpcError::Server {
                code: ErrorCode::ResourceNotFound,
                ..
            }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn share_preflight_rejects_disconnected_unpaired_and_invalid_url() {
        let (_directory, path, state, _events, task) = server_with_device().await;
        let mut client = Client::connect_to(path).await.expect("client connects");
        let mut target = device("Phone", 72);
        target.capabilities.insert(Capability::FileTransfer);
        target.connected = false;
        state
            .write()
            .unwrap()
            .apply(StateEvent::Device(DeviceEvent::Updated(target.clone())));
        assert!(matches!(
            client
                .send_url(target.id.clone(), "https://example.com".into())
                .await,
            Err(IpcError::Server {
                code: ErrorCode::DeviceDisconnected,
                ..
            })
        ));

        target.connected = true;
        target.paired = false;
        state
            .write()
            .unwrap()
            .apply(StateEvent::Device(DeviceEvent::Updated(target.clone())));
        assert!(matches!(
            client
                .send_url(target.id.clone(), "https://example.com".into())
                .await,
            Err(IpcError::Server {
                code: ErrorCode::DeviceNotPaired,
                ..
            })
        ));

        target.paired = true;
        state
            .write()
            .unwrap()
            .apply(StateEvent::Device(DeviceEvent::Updated(target.clone())));
        assert!(matches!(
            client.send_url(target.id, "not a URL".into()).await,
            Err(IpcError::Server {
                code: ErrorCode::InvalidResource,
                ..
            })
        ));
        assert!(matches!(
            client
                .send_url(DeviceId::new("phone"), "not a URL".into())
                .await,
            Err(IpcError::Server {
                code: ErrorCode::InvalidResource,
                ..
            })
        ));
        assert_eq!(
            client
                .devices()
                .await
                .expect("connection stays usable")
                .len(),
            1
        );
        task.abort();
    }

    #[tokio::test]
    async fn incoming_share_reaches_subscriber_without_entering_snapshot() {
        let (_directory, path, state, events, task) = server_with_device().await;
        let client = Client::connect_to(path).await.expect("client connects");
        let mut subscription = client.subscribe().await.expect("subscription succeeds");
        let share = handover_core::ReceivedShare {
            device_id: DeviceId::new("phone"),
            resource: handover_core::SharedResource::Url {
                url: "https://example.com".into(),
            },
        };
        let event = StateEvent::ShareReceived(share.clone());
        state.write().unwrap().apply(event.clone());
        events.send(event).expect("subscriber exists");
        assert_eq!(
            subscription
                .next_message()
                .await
                .expect("share event")
                .payload,
            ServerPayload::ShareReceived { share }
        );
        assert!(state.read().unwrap().snapshot().notifications.is_empty());
        task.abort();
    }

    #[tokio::test]
    async fn opt_out_subscriber_does_not_receive_new_share_event() {
        let (_directory, path, _state, events, task) = server_with_device().await;
        let mut stream = UnixStream::connect(path).await.expect("connect");
        stream
            .write_all(b"{\"protocol\":1,\"method\":\"subscribe\",\"shares\":false,\"media\":false,\"messages\":false}\n")
            .await
            .expect("subscribe");
        let (reader, _writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let initial: ServerMessage = read_json_line(&mut reader)
            .await
            .expect("read")
            .expect("response");
        assert!(matches!(initial.payload, ServerPayload::Subscribed { .. }));
        events
            .send(StateEvent::ShareReceived(handover_core::ReceivedShare {
                device_id: DeviceId::new("phone"),
                resource: handover_core::SharedResource::Url {
                    url: "https://example.com".into(),
                },
            }))
            .expect("subscriber");
        events
            .send(StateEvent::Device(DeviceEvent::Updated(device(
                "Phone", 71,
            ))))
            .expect("subscriber");
        let next: ServerMessage = read_json_line(&mut reader)
            .await
            .expect("read")
            .expect("event");
        assert!(matches!(next.payload, ServerPayload::DeviceUpdated { .. }));
        task.abort();
    }

    #[tokio::test]
    async fn opt_out_subscriber_does_not_receive_media_events() {
        let (_directory, path, _state, events, task) = server_with_device().await;
        let mut stream = UnixStream::connect(path).await.expect("connect");
        stream
            .write_all(b"{\"protocol\":1,\"method\":\"subscribe\",\"shares\":false,\"media\":false,\"messages\":false}\n")
            .await
            .expect("subscribe");
        let (reader, _writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let initial: ServerMessage = read_json_line(&mut reader)
            .await
            .expect("read")
            .expect("response");
        assert!(matches!(initial.payload, ServerPayload::Subscribed { .. }));
        events
            .send(StateEvent::Media(MediaEvent::Added(media_session())))
            .expect("subscriber");
        events
            .send(StateEvent::Device(DeviceEvent::Updated(device(
                "Phone", 70,
            ))))
            .expect("subscriber");
        let next: ServerMessage = read_json_line(&mut reader)
            .await
            .expect("read")
            .expect("event");
        assert!(matches!(next.payload, ServerPayload::DeviceUpdated { .. }));
        task.abort();
    }
}

#[cfg(test)]
mod messaging_live_tests {
    use std::path::PathBuf;
    use std::sync::{Arc, RwLock};
    use std::time::{Duration, Instant};

    use handover_core::{ConversationId, MessagingAccountId};
    use handover_ipc::{Client, ErrorCode, IpcError, ServerPayload};
    use tokio::time::sleep;

    use super::*;
    use crate::messaging_backend::{MessagingHub, spawn_supervisor};

    fn live_device(name: &str, percentage: u8) -> handover_core::Device {
        handover_core::Device {
            id: handover_core::DeviceId::new(name.to_lowercase()),
            name: name.into(),
            connected: true,
            paired: true,
            battery: Some(
                handover_core::BatteryState::new(percentage, false).expect("valid battery"),
            ),
            connectivity: None,
            capabilities: std::collections::BTreeSet::from([handover_core::Capability::Battery]),
        }
    }

    fn helper_binary() -> Option<PathBuf> {
        for candidate in [
            PathBuf::from("../target/debug/handover-gmessages-helper"),
            PathBuf::from("target/debug/handover-gmessages-helper"),
        ] {
            if candidate.is_file() {
                return candidate.canonicalize().ok();
            }
        }
        None
    }

    async fn wait_until(mut condition: impl FnMut() -> bool, timeout: Duration, what: &str) {
        let start = Instant::now();
        while !condition() {
            if start.elapsed() > timeout {
                panic!("timed out waiting for {what}");
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    /// Full live walkthrough against the in-memory loopback helper: login,
    /// seeded SMS/RCS/group conversations, paged history, send, attachment,
    /// reply, reactions, typing, read state, delivery progression, open,
    /// delete, restart recovery, isolation, and logout.
    #[tokio::test]
    async fn messaging_end_to_end_through_loopback_helper() {
        let Some(helper) = helper_binary() else {
            eprintln!("skipping live messaging test: helper binary not built");
            return;
        };
        let state_home = tempfile::tempdir().expect("state home");
        // Test-only env mutation. No other test in this binary reads these
        // variables, and the helper child inherits them for secret storage.
        unsafe {
            std::env::set_var("HANDOVER_GMESSAGES_HELPER", &helper);
            std::env::set_var("XDG_STATE_HOME", state_home.path());
        }

        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("handoverd.sock");
        let mut store = StateStore::default();
        store.apply(StateEvent::Device(DeviceEvent::Added(live_device(
            "Phone", 72,
        ))));
        let state = Arc::new(RwLock::new(store));
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let hub = MessagingHub::new();
        let supervisor = spawn_supervisor(Arc::clone(&state), events.clone(), hub.clone());
        let server = IpcServer::bind_at(
            path.clone(),
            Arc::clone(&state),
            events.clone(),
            Some(hub.clone()),
        )
        .await
        .expect("server binds");
        let task = tokio::spawn(async move {
            server.run().await.expect("server runs");
        });

        let mut client = Client::connect_to(path.clone()).await.expect("connect");
        let subscriber = Client::connect_to(path.clone()).await.expect("connect");
        let mut subscription = subscriber.subscribe().await.expect("subscribe");

        // The supervisor spawns asynchronously; wait for the helper link.
        wait_until(
            || hub.try_has_sender(),
            Duration::from_secs(10),
            "helper link",
        )
        .await;

        // Empty bundles are rejected before touching the helper.
        let login_error = client
            .messaging_login(MessagingAccountId::new("gmessages:test"), String::new())
            .await
            .expect_err("empty bundle");
        assert!(matches!(
            login_error,
            IpcError::Server {
                code: ErrorCode::CredentialRejected,
                ..
            }
        ));

        // Login queues the bundle with the helper; pairing completes on sync.
        client
            .messaging_login(MessagingAccountId::new("gmessages:test"), "dGVzdA==".into())
            .await
            .expect("login accepted");
        wait_until(
            || {
                state
                    .read()
                    .unwrap()
                    .messaging()
                    .account(&MessagingAccountId::new("gmessages:test"))
                    .is_some_and(|account| account.authenticated)
            },
            Duration::from_secs(15),
            "authenticated account",
        )
        .await;

        // Seeded SMS, RCS, and group conversations load.
        let conversations = client
            .messaging_conversations(MessagingAccountId::new("gmessages:test"))
            .await
            .expect("conversations");
        assert_eq!(conversations.len(), 3);
        let rcs = conversations
            .iter()
            .find(|conversation| conversation.id.local_id == "thread-rcs")
            .expect("rcs thread");
        assert_eq!(rcs.transport, handover_core::TransportKind::Rcs);
        assert!(
            rcs.capabilities
                .contains(&handover_core::MessagingCapability::Text)
        );
        let group = conversations
            .iter()
            .find(|conversation| conversation.id.local_id == "thread-group")
            .expect("group thread");
        assert_eq!(group.kind, handover_core::ConversationKind::Group);
        assert_eq!(group.participants.len(), 3);

        // Missing archived originals use a scoped helper read without replacing
        // the current message window or marking the conversation read.
        wait_until(
            || state.read().unwrap().messaging().history_loaded(&rcs.id),
            Duration::from_secs(15),
            "initial helper window",
        )
        .await;
        let before_lookup = state
            .read()
            .unwrap()
            .messaging()
            .history(&rcs.id, 100, None)
            .ok();
        let original = client
            .message_context(MessageId::new(rcs.id.clone(), "m1"))
            .await
            .expect("uncached original fetched through helper");
        assert_eq!(original.len(), 1);
        assert_eq!(original[0].id.local_id, "m1");
        assert_eq!(
            state
                .read()
                .unwrap()
                .messaging()
                .history(&rcs.id, 100, None)
                .ok(),
            before_lookup
        );

        let archive = crate::messaging_archive::MessageArchive::open(
            &directory.path().join("refresh.sqlite"),
        )
        .unwrap();
        let mut stale_original = original[0].clone();
        stale_original.text = Some("Stale archived metadata".into());
        archive
            .store_page(rcs.id.clone(), None, vec![stale_original], None)
            .await
            .unwrap();
        state.write().unwrap().message_archive = Some(archive);
        let fresh = client
            .refresh_message_context(MessageId::new(rcs.id.clone(), "m1"))
            .await
            .expect("refresh saved source page through helper");
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].id.local_id, "m1");
        assert_eq!(
            fresh[0].text, original[0].text,
            "explicit refresh must bypass the stale archive page"
        );
        state.write().unwrap().message_archive = None;

        // Paged history: newest page plus an older cursor page.
        let (page, next) = client
            .messaging_history(rcs.id.clone(), Some(2), None)
            .await
            .expect("history");
        assert_eq!(page.len(), 2);
        let next = next.expect("older page exists");
        let (older, end) = client
            .messaging_history(rcs.id.clone(), Some(10), Some(next))
            .await
            .expect("older history");
        assert!(!older.is_empty());
        assert!(end.is_none());

        // A live event can create a short cache before history has been
        // fetched. Default-size reads must fill it from the provider too.
        {
            let mut store = state.write().unwrap();
            for message in &older {
                store.apply(StateEvent::Messaging(
                    handover_core::MessagingEvent::Message(handover_core::MessageEvent::Removed(
                        message.id.clone(),
                    )),
                ));
            }
        }
        let (refilled, _) = client
            .messaging_history(rcs.id.clone(), None, None)
            .await
            .expect("default history fills short cache");
        assert_eq!(refilled.len(), page.len() + older.len());

        // Unknown conversations stay unknown; bogus cursors report a gap.
        let missing = ConversationId::new(MessagingAccountId::new("gmessages:test"), "missing");
        let unknown = client
            .messaging_history(missing.clone(), None, None)
            .await
            .expect_err("unknown conversation");
        assert!(matches!(
            unknown,
            IpcError::Server {
                code: ErrorCode::UnknownConversation,
                conversation_id: Some(id),
                ..
            } if id == missing
        ));
        let gap = client
            .messaging_history(rcs.id.clone(), None, Some("missing-cursor".into()))
            .await
            .expect_err("cursor gap");
        assert!(matches!(
            gap,
            IpcError::Server {
                code: ErrorCode::HistoryUnavailable,
                conversation_id: Some(id),
                ..
            } if id == rcs.id
        ));

        // Reactions need an attested capability: the SMS thread has none.
        let sms = conversations
            .iter()
            .find(|conversation| conversation.id.local_id == "thread-sms")
            .expect("sms thread");
        let (sms_history, _) = client
            .messaging_history(sms.id.clone(), Some(1), None)
            .await
            .expect("sms history");
        let sms_message = sms_history.first().expect("sms message").id.clone();
        let react_error = client
            .react_to_message(sms_message, "❤".into())
            .await
            .expect_err("sms reactions unattested");
        assert!(matches!(
            react_error,
            IpcError::Server {
                code: ErrorCode::UnsupportedMessagingCapability,
                ..
            }
        ));

        // Send text: accepted now, displayed later, never assumed.
        let submit = handover_core::MessageDraft {
            conversation_id: rcs.id.clone(),
            text: "hello from the live test".into(),
            reply_to: None,
            revision: 0,
            pending_operation: None,
        };
        let request_id = client
            .submit_message_draft(submit.clone())
            .await
            .expect("send accepted");
        let bound_text = client.message_draft(rcs.id.clone()).await.unwrap();
        assert_eq!(
            bound_text.pending_operation.as_deref(),
            Some(request_id.as_str())
        );
        assert_eq!(bound_text.text, submit.text);
        assert!(
            client.resolve_draft_send(bound_text.clone()).await.is_err(),
            "acceptance alone cannot clear a text draft"
        );
        assert!(
            client.submit_message_draft(submit).await.is_err(),
            "a bound draft cannot be submitted twice"
        );
        assert!(request_id.starts_with("send-"));
        // Drain the attested pipeline one stage per sync.
        for _ in 0..3 {
            client
                .messaging_sync(MessagingAccountId::new("gmessages:test"))
                .await
                .expect("sync");
        }
        let displayed = wait_for_status(&mut subscription, "displayed").await;
        let cleared = client.resolve_draft_send(bound_text).await.unwrap();
        assert!(cleared.text.is_empty());
        assert!(cleared.pending_operation.is_none());
        assert!(displayed.starts_with("gmessages:test:thread-rcs:out-"));
        let operations = client
            .messaging_outgoing()
            .await
            .expect("outgoing snapshot");
        let operation = operations
            .iter()
            .find(|operation| operation.id == request_id)
            .expect("send retained");
        assert_eq!(
            operation.outcome,
            handover_core::OutgoingOutcome::Provider(handover_core::MessageStatus::Displayed)
        );
        assert_eq!(
            operation
                .message_id
                .as_ref()
                .map(ToString::to_string)
                .as_deref(),
            Some(displayed.as_str())
        );

        // The sent message is visible with self attribution.
        let replacement = Client::connect_to(path.clone())
            .await
            .expect("replacement client");
        let mut replacement = replacement
            .subscribe()
            .await
            .expect("replacement subscribes");
        let snapshot = replacement.next_message().await.expect("outgoing snapshot");
        assert!(
            matches!(snapshot.payload, ServerPayload::OutgoingOperations { operations, done: true }
            if operations.iter().any(|operation| operation.id == request_id))
        );

        let (fresh, _) = client
            .messaging_history(rcs.id.clone(), Some(10), None)
            .await
            .expect("fresh history");
        let own = fresh
            .iter()
            .find(|message| {
                message.sender.is_self
                    && message.text.as_deref() == Some("hello from the live test")
            })
            .expect("own message stored")
            .id
            .clone();

        // Reply sends into the same thread (validated by the daemon).
        client
            .send_message_text(rcs.id.clone(), "a reply in the same thread".into())
            .await
            .expect("reply accepted");

        // Attachment round trip with a real staged file.
        let attachment_dir = tempfile::tempdir().expect("attachment dir");
        let attachment_path = attachment_dir.path().join("live ✓.bin");
        tokio::fs::write(&attachment_path, b"live attachment bytes")
            .await
            .expect("write attachment");
        let file_url = url::Url::from_file_path(&attachment_path)
            .expect("file url")
            .to_string();
        client
            .send_message_file(rcs.id.clone(), file_url, Some("caption".into()))
            .await
            .expect("attachment accepted");
        wait_for_attachment(&mut subscription, "live ✓.bin").await;
        let (with_file, _) = client
            .messaging_history(rcs.id.clone(), Some(10), None)
            .await
            .expect("history with file");
        let staged = with_file
            .iter()
            .find(|message| {
                message
                    .attachments
                    .iter()
                    .any(|attachment| attachment.name.as_deref() == Some("live ✓.bin"))
            })
            .expect("attachment stored");
        let staged_path = staged.attachments[0]
            .staged_path
            .as_deref()
            .expect("helper returned a confined staged path");
        assert!(staged_path.contains("/handover/gmessages/imported/"));
        assert_ne!(staged_path, attachment_path.to_str().unwrap());

        let group_a = attachment_dir.path().join("group-a.png");
        let group_b = attachment_dir.path().join("program.cc");
        tokio::fs::write(&group_a, b"original first file")
            .await
            .unwrap();
        tokio::fs::write(&group_b, b"int main() { return 0; }\n")
            .await
            .unwrap();
        let urls = [&group_a, &group_b]
            .iter()
            .map(|path| url::Url::from_file_path(path).unwrap().to_string())
            .collect::<Vec<_>>();
        let group_operation = client
            .send_message_files(
                rcs.id.clone(),
                urls.clone(),
                Some("one grouped caption".into()),
            )
            .await
            .expect("one multi-file submission");
        wait_for_attachment(&mut subscription, "group-a.png").await;
        let (grouped_history, _) = client
            .messaging_history(rcs.id.clone(), Some(10), None)
            .await
            .unwrap();
        let grouped = grouped_history
            .iter()
            .filter(|message| message.text.as_deref() == Some("one grouped caption"))
            .collect::<Vec<_>>();
        assert_eq!(grouped.len(), 1, "one message holds the whole group");
        let combined = grouped[0];
        assert_eq!(combined.attachments.len(), 2);
        assert_eq!(combined.attachments[0].name.as_deref(), Some("group-a.png"));
        assert_eq!(combined.attachments[1].name.as_deref(), Some("program.cc"));
        for (attachment, original) in combined.attachments.iter().zip([&group_a, &group_b]) {
            assert_eq!(
                tokio::fs::read(attachment.staged_path.as_ref().unwrap())
                    .await
                    .unwrap(),
                tokio::fs::read(original).await.unwrap()
            );
        }
        let operations = client.messaging_outgoing().await.unwrap();
        let operation = operations
            .iter()
            .find(|operation| operation.id == group_operation)
            .unwrap();
        assert_eq!(operation.kind, handover_core::OutgoingOperationKind::Media);
        assert_eq!(operation.message_id.as_ref(), Some(&combined.id));
        let sources = urls
            .iter()
            .map(|file_url| handover_core::AttachmentDraftSource {
                file_url: file_url.clone(),
                mime: None,
            })
            .collect();
        let saved = client
            .save_attachment_queue(rcs.id.clone(), sources, 0)
            .await
            .unwrap();
        assert!(
            client
                .attachment_send(
                    rcs.id.clone(),
                    request_id.clone(),
                    "caption".into(),
                    saved.revision,
                    false
                )
                .await
                .is_err(),
            "a text operation cannot bind a media draft"
        );
        let bound = client
            .attachment_send(
                rcs.id.clone(),
                group_operation.clone(),
                "one grouped caption".into(),
                saved.revision,
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            bound.pending_operation.as_deref(),
            Some(group_operation.as_str())
        );
        assert!(
            client
                .attachment_send(
                    rcs.id.clone(),
                    group_operation.clone(),
                    String::new(),
                    bound.revision,
                    true
                )
                .await
                .is_err(),
            "command acceptance is not evidence of a sent message"
        );
        let mut send_events = events.subscribe();
        for _ in 0..10 {
            client
                .messaging_sync(rcs.id.account_id.clone())
                .await
                .unwrap();
        }
        // Sync acceptance can precede publication of the helper's status events.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let confirmed = state
                    .read()
                    .unwrap()
                    .messaging()
                    .outgoing(&group_operation)
                    .is_some_and(|operation| {
                        matches!(
                            operation.outcome,
                            handover_core::OutgoingOutcome::Provider(
                                handover_core::MessageStatus::Sent
                                    | handover_core::MessageStatus::Delivered
                                    | handover_core::MessageStatus::Displayed
                            )
                        )
                    });
                if confirmed {
                    break;
                }
                match send_events.recv().await {
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => panic!("send event channel closed"),
                }
            }
        })
        .await
        .expect("grouped attachment send status reaches the daemon");
        let cleared = client
            .attachment_send(
                rcs.id.clone(),
                group_operation.clone(),
                String::new(),
                bound.revision,
                true,
            )
            .await
            .unwrap();
        assert!(cleared.attachment.is_none());
        assert!(cleared.pending_operation.is_none());
        let count_before = operations.len();
        let missing_url = url::Url::from_file_path(attachment_dir.path().join("missing"))
            .unwrap()
            .to_string();
        assert!(
            client
                .send_message_files(
                    rcs.id.clone(),
                    vec![urls[0].clone(), missing_url],
                    Some("must not submit".into())
                )
                .await
                .is_err()
        );
        assert_eq!(
            client.messaging_outgoing().await.unwrap().len(),
            count_before,
            "invalid group creates no send operation"
        );

        // Reactions add and remove.
        client
            .react_to_message(own.clone(), "👍".into())
            .await
            .expect("react accepted");
        wait_for_reaction(&mut subscription, &own, "👍", true).await;
        let (reacted, _) = client
            .messaging_history(rcs.id.clone(), Some(10), None)
            .await
            .expect("reacted history");
        let entry = reacted
            .iter()
            .find(|message| message.id == own)
            .expect("own message");
        assert!(
            entry
                .reactions
                .iter()
                .any(|reaction| reaction.emoji == "👍")
        );
        client
            .unreact_to_message(own.clone(), "👍".into())
            .await
            .expect("unreact accepted");
        wait_for_reaction(&mut subscription, &own, "👍", false).await;
        let (unreacted, _) = client
            .messaging_history(rcs.id.clone(), Some(10), None)
            .await
            .expect("unreacted history");
        let entry = unreacted
            .iter()
            .find(|message| message.id == own)
            .expect("own message");
        assert!(entry.reactions.is_empty());

        // Only own messages can be deleted; peer messages are rejected.
        let peer = fresh
            .iter()
            .find(|message| !message.sender.is_self)
            .expect("peer message")
            .id
            .clone();
        let delete_error = client
            .delete_message(peer)
            .await
            .expect_err("peer delete rejected");
        assert!(matches!(
            delete_error,
            IpcError::Server {
                code: ErrorCode::InvalidMessagingCommand,
                ..
            }
        ));
        client
            .delete_message(own.clone())
            .await
            .expect("delete accepted");
        wait_for_message_removed(&mut subscription, &own).await;
        let (after_delete, _) = client
            .messaging_history(rcs.id.clone(), Some(20), None)
            .await
            .expect("history after delete");
        assert!(!after_delete.iter().any(|message| message.id == own));

        // Typing-start queues; the helper reports inbound typing.
        client
            .start_typing(rcs.id.clone())
            .await
            .expect("typing accepted");
        wait_for_typing(&mut subscription, &rcs.id).await;

        // Mark read clears the unread flag.
        client
            .mark_conversation_read(rcs.id.clone(), None)
            .await
            .expect("read accepted");
        wait_until(
            || {
                state
                    .read()
                    .unwrap()
                    .messaging()
                    .snapshot_read()
                    .iter()
                    .any(|read| read.conversation_id == rcs.id && !read.unread)
            },
            Duration::from_secs(10),
            "read state",
        )
        .await;

        // Open a new conversation by address.
        client
            .open_conversation(
                MessagingAccountId::new("gmessages:test"),
                vec!["+15559999".into()],
            )
            .await
            .expect("open accepted");
        wait_until(
            || {
                state
                    .read()
                    .unwrap()
                    .messaging()
                    .snapshot_conversations()
                    .len()
                    == 4
            },
            Duration::from_secs(10),
            "opened conversation",
        )
        .await;

        // Helper traffic never disturbs device state.
        assert_eq!(client.devices().await.expect("devices").len(), 1);

        // Logout revokes access: the account and its state disappear.
        client
            .messaging_logout(MessagingAccountId::new("gmessages:test"))
            .await
            .expect("logout accepted");
        wait_until(
            || {
                state
                    .read()
                    .unwrap()
                    .messaging()
                    .snapshot_accounts()
                    .is_empty()
            },
            Duration::from_secs(10),
            "account removal",
        )
        .await;
        assert!(
            state
                .read()
                .unwrap()
                .messaging()
                .snapshot_conversations()
                .is_empty()
        );

        // Shut the helper down so no orphan process outlives the test:
        // aborting the supervisor drops the child (kill-on-drop).
        supervisor.abort();
        task.abort();
        unsafe {
            std::env::remove_var("HANDOVER_GMESSAGES_HELPER");
            std::env::remove_var("XDG_STATE_HOME");
        }
    }

    async fn wait_for_status(
        subscription: &mut handover_ipc::Subscription,
        status: &str,
    ) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if Instant::now() > deadline {
                panic!("timed out waiting for status {status}");
            }
            let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
                .await
                .expect("event in time")
                .expect("event decodes");
            if let ServerPayload::MessageStatus { update } = message.payload {
                let rendered = format!("{:?}", update.status).to_lowercase();
                if rendered.contains(status) {
                    return update.message_id.to_string();
                }
            }
        }
    }

    async fn wait_for_reaction(
        subscription: &mut handover_ipc::Subscription,
        message_id: &MessageId,
        emoji: &str,
        present: bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if Instant::now() > deadline {
                panic!("timed out waiting for reaction state");
            }
            let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
                .await
                .expect("event in time")
                .expect("event decodes");
            let matches = match message.payload {
                ServerPayload::MessageAdded { message }
                | ServerPayload::MessageUpdated { message }
                    if message.id == *message_id =>
                {
                    message
                        .reactions
                        .iter()
                        .any(|reaction| reaction.emoji == emoji)
                }
                _ => continue,
            };
            if matches == present {
                return;
            }
        }
    }

    async fn wait_for_attachment(subscription: &mut handover_ipc::Subscription, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if Instant::now() > deadline {
                panic!("timed out waiting for attachment state");
            }
            let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
                .await
                .expect("event in time")
                .expect("event decodes");
            match message.payload {
                ServerPayload::MessageAdded { message }
                | ServerPayload::MessageUpdated { message }
                    if message
                        .attachments
                        .iter()
                        .any(|attachment| attachment.name.as_deref() == Some(name)) =>
                {
                    return;
                }
                _ => {}
            }
        }
    }

    async fn wait_for_message_removed(
        subscription: &mut handover_ipc::Subscription,
        message_id: &MessageId,
    ) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if Instant::now() > deadline {
                panic!("timed out waiting for message removal");
            }
            let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
                .await
                .expect("event in time")
                .expect("event decodes");
            if let ServerPayload::MessageRemoved {
                message_id: removed,
            } = message.payload
                && removed == *message_id
            {
                return;
            }
        }
    }

    async fn wait_for_typing(
        subscription: &mut handover_ipc::Subscription,
        conversation: &ConversationId,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if Instant::now() > deadline {
                panic!("timed out waiting for typing");
            }
            let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
                .await
                .expect("event in time")
                .expect("event decodes");
            if let ServerPayload::Typing { state } = message.payload
                && &state.conversation_id == conversation
                && !state.participant_ids.is_empty()
            {
                return;
            }
        }
    }
}

#[cfg(test)]
mod messaging_failure_tests {
    use std::sync::{Arc, RwLock};

    use handover_core::{
        BatteryState, Capability, Conversation, ConversationEvent, ConversationId,
        ConversationKind, Device, DeviceId, Message, MessageId, MessagingAccount,
        MessagingAccountEvent, MessagingAccountId, MessagingEvent as CoreEvent, Participant,
        TransportKind,
    };
    use handover_ipc::{Client, ErrorCode, IpcError, ServerMessage, ServerPayload};
    use std::collections::BTreeSet;

    use super::*;

    fn seeded_state() -> Arc<RwLock<StateStore>> {
        let account_id = MessagingAccountId::new("gmessages:test");
        let conversation_id = ConversationId::new(account_id.clone(), "thread-1");
        let mut store = StateStore::default();
        store.apply(StateEvent::Messaging(CoreEvent::Account(
            MessagingAccountEvent::Added(MessagingAccount {
                id: account_id.clone(),
                label: "Test".into(),
                connected: true,
                authenticated: true,
            }),
        )));
        store.apply(StateEvent::Messaging(CoreEvent::Conversation(
            ConversationEvent::Added(Conversation {
                id: conversation_id.clone(),
                kind: ConversationKind::Direct,
                transport: TransportKind::Rcs,
                title: None,
                participants: vec![
                    Participant {
                        local_id: "self".into(),
                        display_name: None,
                        address: None,
                        is_self: true,
                    },
                    Participant {
                        local_id: "peer".into(),
                        display_name: None,
                        address: None,
                        is_self: false,
                    },
                ],
                latest_message_id: Some(MessageId::new(conversation_id.clone(), "m1")),
                last_activity_at: None,
                unread_count: None,
                cursor: None,
                capabilities: BTreeSet::from([handover_core::MessagingCapability::Text]),
            }),
        )));
        store.apply(StateEvent::Messaging(CoreEvent::Message(
            handover_core::MessageEvent::Added(Message {
                id: MessageId::new(conversation_id, "m1"),
                sender: Participant {
                    local_id: "peer".into(),
                    display_name: None,
                    address: None,
                    is_self: false,
                },
                transport: None,
                sent_at: Some(10),
                text: Some("hello".into()),
                attachments: vec![],
                reply_preview: None,
                reply_to: None,
                reactions: vec![],
                deleted: false,
            }),
        )));
        Arc::new(RwLock::new(store))
    }

    #[tokio::test]
    async fn large_conversation_lists_keep_order_and_terminal_chunk() {
        let state = seeded_state();
        let account = MessagingAccountId::new("gmessages:test");
        let expected = {
            let mut store = state.write().unwrap();
            let mut template = store.messaging().snapshot_conversations().remove(0);
            template.kind = ConversationKind::Group;
            template.latest_message_id = None;
            template.participants = (0..16)
                .map(|index| Participant {
                    local_id: format!("participant-{index}"),
                    display_name: Some("x".repeat(128)),
                    address: None,
                    is_self: index == 0,
                })
                .collect();
            for index in 0..400 {
                let mut conversation = template.clone();
                conversation.id = ConversationId::new(account.clone(), format!("group-{index}"));
                store.apply(StateEvent::Messaging(CoreEvent::Conversation(
                    ConversationEvent::Added(conversation),
                )));
            }
            store.messaging().snapshot_conversations()
        };
        assert_eq!(expected.len(), 401);
        let mut bytes = Vec::new();
        handle_conversations(account, &mut bytes, &state)
            .await
            .unwrap();
        let lines: Vec<_> = bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .collect();
        assert!(lines.len() > 1);
        let mut actual = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            assert!(line.len() < handover_ipc::PREFERRED_LINE_BYTES);
            let response: ServerMessage = serde_json::from_slice(line).unwrap();
            let ServerPayload::ConversationsChunk {
                conversations,
                done,
            } = response.payload
            else {
                panic!("expected conversation chunk");
            };
            assert_eq!(done, index + 1 == lines.len());
            actual.extend(conversations);
        }
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn native_browser_login_bundle_is_rejected_for_the_production_helper() {
        let hub = crate::messaging_backend::MessagingHub::new();
        hub.set_helper_name(Some("handover-gmessages/production".into()))
            .await;
        let mut writer = Vec::new();
        let bundle = format!(
            "{}eA==",
            handover_gmessages::contract::NATIVE_BROWSER_LOGIN_BUNDLE_PREFIX
        );
        let handled = super::handle_login(
            MessagingAccountId::new("gmessages-test"),
            bundle,
            &mut writer,
            &Some(hub.clone()),
        )
        .await
        .unwrap();
        assert!(handled);
        let response: ServerMessage = serde_json::from_slice(&writer[..writer.len() - 1]).unwrap();
        assert!(matches!(
            response.payload,
            ServerPayload::Error {
                code: ErrorCode::CredentialRejected,
                ..
            }
        ));
        assert!(!hub.try_has_sender());
    }

    #[tokio::test]
    async fn native_browser_login_bundle_reaches_only_the_in_tree_helper() {
        let hub = crate::messaging_backend::MessagingHub::new();
        hub.set_helper_name(Some(
            handover_gmessages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME.into(),
        ))
        .await;
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        hub.set_sender(Some(sender)).await;
        let account_id = MessagingAccountId::new("gmessages-test");
        let bundle = format!(
            "{}eA==",
            handover_gmessages::contract::NATIVE_BROWSER_LOGIN_BUNDLE_PREFIX
        );
        let mut writer = Vec::new();
        super::handle_login(account_id.clone(), bundle.clone(), &mut writer, &Some(hub))
            .await
            .unwrap();

        let accepted: ServerMessage = serde_json::from_slice(&writer[..writer.len() - 1]).unwrap();
        assert_eq!(
            accepted.payload,
            ServerPayload::AccountAccepted { account_id }
        );
        assert!(matches!(
            receiver.recv().await,
            Some(handover_gmessages::contract::HelperCommand::Login {
                account,
                bundle_b64,
            }) if account == "gmessages-test" && bundle_b64 == bundle
        ));
    }

    async fn server_without_helper(
        state: Arc<RwLock<StateStore>>,
    ) -> (tempfile::TempDir, PathBuf, tokio::task::JoinHandle<()>) {
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("handoverd.sock");
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let server = IpcServer::bind_at(path.clone(), Arc::clone(&state), events, None)
            .await
            .expect("server binds");
        let task = tokio::spawn(async move {
            server.run().await.expect("server runs");
        });
        (directory, path, task)
    }

    #[tokio::test]
    async fn helper_down_reports_unavailable_without_touching_devices() {
        let state = seeded_state();
        state
            .write()
            .unwrap()
            .apply(StateEvent::Device(DeviceEvent::Added(Device {
                id: DeviceId::new("phone"),
                name: "Phone".into(),
                connected: true,
                paired: true,
                battery: Some(BatteryState::new(72, false).expect("valid")),
                connectivity: None,
                capabilities: BTreeSet::from([Capability::Battery]),
            })));
        let (_directory, path, task) = server_without_helper(state).await;
        let mut client = Client::connect_to(path).await.expect("connect");

        // Devices keep working with no helper configured.
        assert_eq!(client.devices().await.expect("devices").len(), 1);

        // Validation still runs first: unknown targets report as unknown.
        let missing = ConversationId::new(MessagingAccountId::new("gmessages:test"), "missing");
        let unknown = client
            .send_message_text(missing.clone(), "hi".into())
            .await
            .expect_err("unknown conversation");
        assert!(matches!(
            unknown,
            IpcError::Server {
                code: ErrorCode::UnknownConversation,
                conversation_id: Some(id),
                ..
            } if id == missing
        ));

        // Known targets fail closed with MessagingUnavailable, never with a
        // guessed acceptance.
        let thread = ConversationId::new(MessagingAccountId::new("gmessages:test"), "thread-1");
        let down = client
            .send_message_text(thread.clone(), "hi".into())
            .await
            .expect_err("helper down");
        assert!(matches!(
            down,
            IpcError::Server {
                code: ErrorCode::MessagingUnavailable,
                conversation_id: Some(id),
                ..
            } if id == thread
        ));
        task.abort();
    }

    #[tokio::test]
    async fn login_rejects_bad_bundles_before_helper_contact() {
        let (_directory, path, task) = server_without_helper(seeded_state()).await;
        let mut client = Client::connect_to(path).await.expect("connect");
        let error = client
            .messaging_login(MessagingAccountId::new("gmessages:test"), String::new())
            .await
            .expect_err("empty bundle");
        assert!(matches!(
            error,
            IpcError::Server {
                code: ErrorCode::CredentialRejected,
                ..
            }
        ));
        // An oversized bundle cannot even cross the 64 KiB IPC line limit:
        // it fails closed at the transport (line-too-long, a closed
        // connection, or a broken pipe on the racing write), never reaching
        // the helper.
        let error = client
            .messaging_login(
                MessagingAccountId::new("gmessages:test"),
                "x".repeat(256 * 1024 + 1),
            )
            .await
            .expect_err("oversized bundle");
        assert!(
            matches!(
                error,
                IpcError::LineTooLong
                    | IpcError::ConnectionClosed
                    | IpcError::Server { .. }
                    | IpcError::Io(_)
            ),
            "oversized bundle must fail closed, got {error:?}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn older_archived_history_is_served_without_a_provider_request() {
        let directory = tempfile::tempdir().unwrap();
        let archive = crate::messaging_archive::MessageArchive::open(
            &directory.path().join("history.sqlite"),
        )
        .unwrap();
        let state = seeded_state();
        let template = state.read().unwrap().messaging().snapshot_messages()[0].clone();
        let id = template.id.conversation_id.clone();
        let mut messages = Vec::new();
        for number in 1..=100 {
            let mut message = template.clone();
            message.id.local_id = format!("archived-{number}");
            message.sent_at = Some(number);
            messages.push(message);
        }
        archive
            .store_page(
                id.clone(),
                Some("outside-live-window".into()),
                messages.clone(),
                None,
            )
            .await
            .unwrap();
        state.write().unwrap().message_archive = Some(archive);
        let hub = MessagingHub::new();
        let (sender, mut commands) = tokio::sync::mpsc::channel(8);
        hub.set_sender(Some(sender)).await;
        let mut output = Vec::new();
        handle_history(
            id,
            Some(100),
            Some("outside-live-window".into()),
            &mut output,
            &state,
            &Some(hub),
        )
        .await
        .unwrap();
        let result: ServerMessage = serde_json::from_slice(&output).unwrap();
        let ServerPayload::History {
            messages: restored,
            cursor_next,
            ..
        } = result.payload
        else {
            panic!("expected archived history");
        };
        assert_eq!(restored, messages);
        assert!(cursor_next.is_none());
        assert!(commands.try_recv().is_err());
    }

    #[tokio::test]
    async fn stale_newest_archive_requires_refresh_and_reports_scoped_failure() {
        for (empty, cached_timestamp) in [
            (false, Some(4 * 60 + 5)),
            (false, None),
            (true, Some(4 * 60 + 5)),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let archive = crate::messaging_archive::MessageArchive::open(
                &directory.path().join("history.sqlite"),
            )
            .unwrap();
            let state = seeded_state();
            let mut template = state.read().unwrap().messaging().snapshot_messages()[0].clone();
            let id = template.id.conversation_id.clone();
            template.sent_at = cached_timestamp;
            state
                .write()
                .unwrap()
                .apply(StateEvent::Messaging(CoreEvent::Message(
                    handover_core::MessageEvent::Updated(template.clone()),
                )));
            state.write().unwrap().messaging_mut().prune_window(
                &id,
                &std::collections::BTreeSet::from([template.id.local_id.clone()]),
            );
            archive
                .store_page(id.clone(), None, vec![template.clone()], None)
                .await
                .unwrap();
            let mut conversation = state
                .read()
                .unwrap()
                .messaging()
                .conversation(&id)
                .unwrap()
                .clone();
            // The thread says it changed at 06:10, while its newest cached message
            // and archived page stop at 04:05.
            conversation.last_activity_at = Some(6 * 60 + 10);
            state
                .write()
                .unwrap()
                .apply(StateEvent::Messaging(CoreEvent::Conversation(
                    ConversationEvent::Updated(conversation),
                )));
            state.write().unwrap().message_archive = Some(archive);
            if empty {
                state
                    .write()
                    .unwrap()
                    .messaging_mut()
                    .prune_window(&id, &std::collections::BTreeSet::new());
            }

            let hub = MessagingHub::new();
            let mut output = Vec::new();
            handle_history(id.clone(), None, None, &mut output, &state, &Some(hub))
                .await
                .unwrap();
            let response: ServerMessage = serde_json::from_slice(&output).unwrap();
            assert!(matches!(
                response.payload,
                ServerPayload::Error {
                    code: ErrorCode::HistoryUnavailable,
                    conversation_id: Some(response_id),
                    ..
                } if response_id == id
            ));
        }
    }

    #[tokio::test]
    async fn switching_short_or_empty_cached_threads_never_refetches_history() {
        for empty in [false, true] {
            let state = seeded_state();
            let id = ConversationId::new(MessagingAccountId::new("gmessages:test"), "thread-1");
            if empty {
                state
                    .write()
                    .unwrap()
                    .messaging_mut()
                    .prune_window(&id, &std::collections::BTreeSet::new());
            }
            state
                .write()
                .unwrap()
                .messaging_mut()
                .mark_history_loaded(&id, 20);
            let hub = MessagingHub::new();
            let (sender, mut commands) = tokio::sync::mpsc::channel(8);
            hub.set_sender(Some(sender)).await;
            for _ in 0..2 {
                tokio::time::timeout(
                    std::time::Duration::from_millis(100),
                    handle_history(
                        id.clone(),
                        Some(20),
                        None,
                        &mut tokio::io::sink(),
                        &state,
                        &Some(hub.clone()),
                    ),
                )
                .await
                .expect("cached history must respond without helper I/O")
                .unwrap();
            }
            assert!(commands.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn short_cached_history_remains_readable_without_helper() {
        let (_directory, path, task) = server_without_helper(seeded_state()).await;
        let mut client = Client::connect_to(path).await.expect("connect");
        let (messages, cursor) = client
            .messaging_history(
                ConversationId::new(MessagingAccountId::new("gmessages:test"), "thread-1"),
                None,
                None,
            )
            .await
            .expect("cached history remains available");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id.local_id, "m1");
        assert!(cursor.is_none());
        task.abort();
    }

    #[tokio::test]
    async fn history_gap_without_helper_is_unavailable() {
        let (_directory, path, task) = server_without_helper(seeded_state()).await;
        let mut client = Client::connect_to(path).await.expect("connect");
        // No helper is configured, so an aged-out cursor cannot be paged:
        // the subsystem reports itself unavailable rather than guessing.
        let error = client
            .messaging_history(
                ConversationId::new(MessagingAccountId::new("gmessages:test"), "thread-1"),
                None,
                Some("aged-out".into()),
            )
            .await
            .expect_err("cursor gap");
        assert!(matches!(
            error,
            IpcError::Server {
                code: ErrorCode::MessagingUnavailable,
                ..
            }
        ));
        task.abort();
    }

    #[tokio::test]
    async fn unknown_account_stays_unknown() {
        let (_directory, path, task) = server_without_helper(seeded_state()).await;
        let mut client = Client::connect_to(path).await.expect("connect");
        let error = client
            .messaging_conversations(MessagingAccountId::new("gmessages:ghost"))
            .await
            .expect_err("unknown account");
        assert!(matches!(
            error,
            IpcError::Server {
                code: ErrorCode::UnknownMessagingAccount,
                ..
            }
        ));
        task.abort();
    }
}
