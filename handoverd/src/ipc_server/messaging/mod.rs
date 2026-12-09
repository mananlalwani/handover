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
mod tests;

#[cfg(test)]
mod live_tests;

#[cfg(test)]
mod failure_tests;
