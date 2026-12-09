use std::collections::BTreeSet;

use handover_core::{
    ConversationId, MessageDraft, MessageId, MessageStatus, MessagingAccountId, MessagingLocation,
    OutgoingOperation, OutgoingOperationKind, OutgoingOutcome,
};

use crate::messaging_archive::MessageArchive;
use crate::messaging_workspace::{Workspace, WorkspaceError};

use super::*;

#[cfg(test)]
mod tests;

struct LocalContext<'a> {
    state: &'a Arc<RwLock<StateStore>>,
    messaging: &'a Option<crate::messaging_backend::MessagingHub>,
    events: &'a broadcast::Sender<StateEvent>,
    workspace: Arc<Workspace>,
    archive: Option<Arc<MessageArchive>>,
    accounts: BTreeSet<MessagingAccountId>,
}

impl LocalContext<'_> {
    fn known(&self, id: &ConversationId) -> bool {
        self.accounts.contains(&id.account_id)
            && handover_core::validate_conversation_id(id).is_ok()
    }
}

fn error(code: ErrorCode, message: &str) -> ServerMessage {
    ServerMessage::protocol_error(code, message)
}

fn resolve_outgoing_outcome(operation: Option<&OutgoingOperation>) -> Option<bool> {
    match operation.map(|op| &op.outcome) {
        Some(OutgoingOutcome::Provider(
            MessageStatus::Sent | MessageStatus::Delivered | MessageStatus::Displayed,
        )) => Some(true),
        None
        | Some(
            OutgoingOutcome::Unknown
            | OutgoingOutcome::Rejected
            | OutgoingOutcome::Provider(MessageStatus::Failed(_)),
        ) => Some(false),
        _ => None,
    }
}

pub(super) async fn handle<W: AsyncWrite + Unpin>(
    method: Method,
    writer: &mut W,
    state: &Arc<RwLock<StateStore>>,
    messaging: &Option<crate::messaging_backend::MessagingHub>,
    events: &broadcast::Sender<StateEvent>,
) -> Result<bool, IpcError> {
    let (workspace, archive, accounts) = {
        let state = state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            state.message_workspace.clone(),
            state.message_archive.clone(),
            state
                .messaging()
                .snapshot_accounts()
                .into_iter()
                .map(|account| account.id)
                .collect::<BTreeSet<_>>(),
        )
    };
    let ctx = LocalContext {
        state,
        messaging,
        events,
        workspace,
        archive,
        accounts,
    };
    let response = match method {
        Method::MessagesSearch {
            query,
            account_id,
            offset,
        } => handle_search(&ctx, query, account_id, offset).await,
        Method::MessagesSearchConversation {
            conversation_id,
            query,
            offset,
        } => handle_search_conversation(&ctx, conversation_id, query, offset).await,
        Method::MessagesMedia {
            conversation_id,
            offset,
        } => match handle_media(&ctx, writer, conversation_id, offset).await? {
            Some(msg) => msg,
            None => return Ok(true),
        },
        Method::MessagesPreviews { conversation_ids } => {
            match handle_previews(&ctx, writer, conversation_ids).await? {
                Some(msg) => msg,
                None => return Ok(true),
            }
        }
        Method::MessagesContext {
            message_id,
            refresh,
        } => match handle_context(&ctx, writer, message_id, refresh).await? {
            Some(msg) => msg,
            None => return Ok(true),
        },
        Method::MessagesConversationSettings => handle_conversation_settings(&ctx).await,
        Method::MessagesSaveConversationSettings { settings } => {
            handle_save_conversation_settings(&ctx, settings).await
        }
        Method::MessagesWorkspace => handle_workspace(&ctx, None, false).await,
        Method::MessagesSelect { location } => handle_workspace(&ctx, location, true).await,
        Method::MessagesDraft { conversation_id } => handle_draft(&ctx, conversation_id).await,
        Method::MessagesSaveDraft { draft } => handle_save_draft(&ctx, draft).await,
        Method::MessagesResolveDraftSend { draft } => handle_resolve_draft_send(&ctx, draft).await,
        Method::MessagesAttachmentDraft { conversation_id } => {
            handle_attachment_draft(&ctx, conversation_id).await
        }
        Method::MessagesAttachmentSend {
            conversation_id,
            operation_id,
            caption,
            revision,
            resolve,
        } => {
            handle_attachment_send(
                &ctx,
                conversation_id,
                operation_id,
                caption,
                revision,
                resolve,
            )
            .await
        }
        Method::MessagesSaveAttachmentDraft {
            queued_files,
            conversation_id,
            file_url,
            mime,
            revision,
        } => {
            handle_save_attachment_draft(
                &ctx,
                queued_files,
                conversation_id,
                file_url,
                mime,
                revision,
            )
            .await
        }
        _ => unreachable!("local messaging method"),
    };
    write_json_line(writer, &response).await?;
    Ok(true)
}

async fn handle_search(
    ctx: &LocalContext<'_>,
    query: String,
    account_id: Option<MessagingAccountId>,
    offset: u32,
) -> ServerMessage {
    if query.chars().count() > 256 || query.split_whitespace().count() > 16 || offset > 10_000 {
        return error(
            ErrorCode::InvalidMessagingCommand,
            "Search is limited to 256 characters, 16 terms, and 10000 results",
        );
    }
    if account_id
        .as_ref()
        .is_some_and(|id| !ctx.accounts.contains(id))
    {
        return error(ErrorCode::UnknownMessagingAccount, "Account is unavailable");
    }
    let Some(archive) = &ctx.archive else {
        return error(
            ErrorCode::HistoryUnavailable,
            "Local history storage is unavailable",
        );
    };
    match archive
        .search(query, account_id.map(|id| id.as_str().to_owned()), offset)
        .await
    {
        Ok((mut hits, has_more)) => {
            hits.retain(|hit| ctx.known(&hit.message_id.conversation_id));
            ServerMessage::new(ServerPayload::MessageSearch { hits, has_more })
        }
        Err(_) => error(
            ErrorCode::HistoryUnavailable,
            "Saved-message search is unavailable",
        ),
    }
}

async fn handle_search_conversation(
    ctx: &LocalContext<'_>,
    conversation_id: ConversationId,
    query: String,
    offset: u32,
) -> ServerMessage {
    if handover_core::validate_conversation_id(&conversation_id).is_err()
        || query.chars().count() > 256
        || query.split_whitespace().count() > 16
        || offset > 10_000
    {
        return error(
            ErrorCode::InvalidMessagingCommand,
            "Conversation search requires a valid conversation and search within the search bounds",
        );
    }
    if !ctx.known(&conversation_id) {
        return error(ErrorCode::UnknownMessagingAccount, "Account is unavailable");
    }
    let Some(archive) = &ctx.archive else {
        return error(
            ErrorCode::HistoryUnavailable,
            "Local history storage is unavailable",
        );
    };
    match archive
        .search_conversation(query, conversation_id, offset)
        .await
    {
        Ok((hits, has_more)) => ServerMessage::new(ServerPayload::MessageSearch { hits, has_more }),
        Err(_) => error(
            ErrorCode::HistoryUnavailable,
            "Saved-message search is unavailable",
        ),
    }
}

async fn handle_media<W: AsyncWrite + Unpin>(
    ctx: &LocalContext<'_>,
    writer: &mut W,
    conversation_id: ConversationId,
    offset: u32,
) -> Result<Option<ServerMessage>, IpcError> {
    if handover_core::validate_conversation_id(&conversation_id).is_err() || offset > 10_000 {
        return Ok(Some(error(
            ErrorCode::InvalidMessagingCommand,
            "Media listing requires a valid conversation and offset at most 10000",
        )));
    }
    if !ctx.known(&conversation_id) {
        return Ok(Some(error(
            ErrorCode::UnknownMessagingAccount,
            "Account is unavailable",
        )));
    }
    let Some(archive) = &ctx.archive else {
        return Ok(Some(error(
            ErrorCode::HistoryUnavailable,
            "Local history storage is unavailable",
        )));
    };
    match archive.media(conversation_id.clone(), offset).await {
        Ok((messages, has_more)) => {
            protocol::write_list_response(
                writer,
                messages,
                |messages| ServerPayload::MessageMedia {
                    conversation_id: conversation_id.clone(),
                    messages: messages.to_vec(),
                    has_more,
                    done: true,
                },
                |messages, done| ServerPayload::MessageMedia {
                    conversation_id: conversation_id.clone(),
                    messages: messages.to_vec(),
                    has_more,
                    done,
                },
            )
            .await?;
            Ok(None)
        }
        Err(_) => Ok(Some(error(
            ErrorCode::HistoryUnavailable,
            "Saved media listing is unavailable",
        ))),
    }
}

async fn handle_previews<W: AsyncWrite + Unpin>(
    ctx: &LocalContext<'_>,
    writer: &mut W,
    conversation_ids: Vec<ConversationId>,
) -> Result<Option<ServerMessage>, IpcError> {
    if conversation_ids.len() > 50
        || conversation_ids
            .iter()
            .any(|id| handover_core::validate_conversation_id(id).is_err())
    {
        return Ok(Some(error(
            ErrorCode::InvalidMessagingCommand,
            "Previews require at most 50 valid conversation identities",
        )));
    }
    if conversation_ids.iter().any(|id| !ctx.known(id)) {
        return Ok(Some(error(
            ErrorCode::UnknownMessagingAccount,
            "Account is unavailable",
        )));
    }
    let Some(archive) = &ctx.archive else {
        return Ok(Some(error(
            ErrorCode::HistoryUnavailable,
            "Local history storage is unavailable",
        )));
    };
    let ids = conversation_ids
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    match archive.previews(ids).await {
        Ok(messages) => {
            protocol::write_list_response(
                writer,
                messages,
                |messages| ServerPayload::MessagePreviews {
                    messages: messages.to_vec(),
                    done: true,
                },
                |messages, done| ServerPayload::MessagePreviews {
                    messages: messages.to_vec(),
                    done,
                },
            )
            .await?;
            Ok(None)
        }
        Err(_) => Ok(Some(error(
            ErrorCode::HistoryUnavailable,
            "Saved message previews are unavailable",
        ))),
    }
}

async fn handle_context<W: AsyncWrite + Unpin>(
    ctx: &LocalContext<'_>,
    writer: &mut W,
    message_id: MessageId,
    refresh: bool,
) -> Result<Option<ServerMessage>, IpcError> {
    if handover_core::validate_messaging_location(&MessagingLocation {
        conversation_id: message_id.conversation_id.clone(),
        message_id: Some(message_id.clone()),
    })
    .is_err()
    {
        return Ok(Some(error(
            ErrorCode::InvalidMessagingCommand,
            "Invalid message identity",
        )));
    }
    if !ctx.known(&message_id.conversation_id) {
        return Ok(Some(error(
            ErrorCode::UnknownMessagingAccount,
            "Account is unavailable",
        )));
    }
    let saved = if !refresh && let Some(archive) = &ctx.archive {
        archive
            .context_page(message_id.clone())
            .await
            .map_err(|_| ())
    } else {
        Err(())
    };
    let mut unavailable = saved.is_err();
    let mut page = saved.ok().flatten();
    if page.is_none() {
        let online = ctx
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .account(&message_id.conversation_id.account_id)
            .is_some_and(|account| account.connected && account.authenticated);
        if online && let Some(messaging) = ctx.messaging {
            let source_page = if refresh && let Some(archive) = &ctx.archive {
                archive.page_cursor(message_id.clone()).await.ok().flatten()
            } else {
                None
            };
            let result = if let Some(before) = source_page {
                let fetched = messaging
                    .fetch_through_helper(
                        message_id.conversation_id.account_id.as_str(),
                        &message_id.conversation_id.local_id,
                        100,
                        before.clone(),
                    )
                    .await;
                match (fetched, &ctx.archive) {
                    (Ok(()), Some(archive)) => match archive
                        .history(message_id.conversation_id.clone(), 100, before, None)
                        .await
                    {
                        Ok(Some((records, _))) => {
                            Ok(records.into_iter().find(|message| message.id == message_id))
                        }
                        _ => Err(crate::messaging_backend::HelperCallError::Unavailable),
                    },
                    _ => Err(crate::messaging_backend::HelperCallError::Unavailable),
                }
            } else {
                messaging.fetch_message(message_id.clone()).await
            };
            match result {
                Ok(message) => {
                    page = message.map(|message| (vec![message], None));
                    unavailable = false;
                }
                Err(_) => unavailable = true,
            }
        }
    }
    if let Some((messages, cursor)) = page {
        let id = message_id.conversation_id;
        protocol::write_list_response(
            writer,
            messages,
            |messages| ServerPayload::MessageContext {
                conversation_id: id.clone(),
                messages: messages.to_vec(),
                done: true,
                cursor_next: cursor.clone(),
            },
            |messages, done| ServerPayload::MessageContext {
                conversation_id: id.clone(),
                messages: messages.to_vec(),
                done,
                cursor_next: cursor.clone(),
            },
        )
        .await?;
        return Ok(None);
    }
    Ok(Some(error(
        if unavailable {
            ErrorCode::HistoryUnavailable
        } else {
            ErrorCode::UnknownMessage
        },
        "Original message is unavailable",
    )))
}

async fn handle_conversation_settings(ctx: &LocalContext<'_>) -> ServerMessage {
    match ctx.workspace.conversation_settings().await {
        Ok(mut settings) => {
            settings.retain(|setting| ctx.known(&setting.conversation_id));
            ServerMessage::new(ServerPayload::ConversationSettings { settings })
        }
        Err(_) => error(
            ErrorCode::BackendUnavailable,
            "Conversation settings are unavailable",
        ),
    }
}

async fn handle_save_conversation_settings(
    ctx: &LocalContext<'_>,
    settings: handover_core::ConversationSettings,
) -> ServerMessage {
    if !ctx.known(&settings.conversation_id) {
        return error(ErrorCode::UnknownMessagingAccount, "Account is unavailable");
    }
    match ctx.workspace.save_conversation_settings(settings).await {
        Ok(settings) => {
            let _ = ctx.events.send(StateEvent::Messaging(
                handover_core::MessagingEvent::ConversationSettings(settings.clone()),
            ));
            ServerMessage::new(ServerPayload::ConversationSettingsUpdated { settings })
        }
        Err(WorkspaceError::Conflict) => error(
            ErrorCode::DraftConflict,
            "Conversation settings changed; reload before trying again",
        ),
        Err(WorkspaceError::Invalid(_)) => error(
            ErrorCode::InvalidMessagingCommand,
            "Conversation settings exceed their limits",
        ),
        Err(_) => error(
            ErrorCode::BackendUnavailable,
            "Conversation settings could not be saved",
        ),
    }
}

async fn handle_workspace(
    ctx: &LocalContext<'_>,
    location: Option<MessagingLocation>,
    select: bool,
) -> ServerMessage {
    let result = if select {
        if location
            .as_ref()
            .is_some_and(|loc| handover_core::validate_messaging_location(loc).is_err())
        {
            return error(ErrorCode::InvalidMessagingCommand, "Invalid saved location");
        }
        if location
            .as_ref()
            .is_some_and(|loc| !ctx.known(&loc.conversation_id))
        {
            return error(ErrorCode::UnknownMessagingAccount, "Account is unavailable");
        }
        ctx.workspace.select(location).await
    } else {
        ctx.workspace.get().await
    };
    match result {
        Ok(mut workspace) => {
            workspace.draft_conversations.retain(|id| ctx.known(id));
            if workspace
                .location
                .as_ref()
                .is_some_and(|loc| !ctx.known(&loc.conversation_id))
            {
                workspace.location = None;
            }
            ServerMessage::new(ServerPayload::MessagingWorkspace { workspace })
        }
        Err(_) => error(
            ErrorCode::BackendUnavailable,
            "Messaging workspace is unavailable",
        ),
    }
}

async fn handle_draft(ctx: &LocalContext<'_>, conversation_id: ConversationId) -> ServerMessage {
    if !ctx.known(&conversation_id) {
        return error(ErrorCode::UnknownMessagingAccount, "Account is unavailable");
    }
    match ctx.workspace.draft(conversation_id).await {
        Ok(draft) => ServerMessage::new(ServerPayload::MessageDraft { draft }),
        Err(_) => error(ErrorCode::BackendUnavailable, "Draft is unavailable"),
    }
}

async fn handle_save_draft(ctx: &LocalContext<'_>, draft: MessageDraft) -> ServerMessage {
    if !ctx.known(&draft.conversation_id) {
        return error(ErrorCode::UnknownMessagingAccount, "Account is unavailable");
    }
    match ctx.workspace.save(draft).await {
        Ok(draft) => ServerMessage::new(ServerPayload::MessageDraft { draft }),
        Err(WorkspaceError::Conflict) => error(
            ErrorCode::DraftConflict,
            "Draft changed in another window; reload it before replacing it",
        ),
        Err(WorkspaceError::Invalid(_)) => error(
            ErrorCode::InvalidMessagingCommand,
            "Draft exceeds its limits or has invalid scope",
        ),
        Err(_) => error(ErrorCode::BackendUnavailable, "Draft could not be saved"),
    }
}

async fn handle_resolve_draft_send(ctx: &LocalContext<'_>, draft: MessageDraft) -> ServerMessage {
    let operation = draft.pending_operation.as_ref().and_then(|id| {
        ctx.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .outgoing(id)
            .cloned()
    });
    let valid = ctx.known(&draft.conversation_id)
        && draft.pending_operation.is_some()
        && operation.as_ref().is_none_or(|operation| {
            operation.conversation_id == draft.conversation_id
                && operation.kind == OutgoingOperationKind::Text
        });
    let Some(sent) = resolve_outgoing_outcome(operation.as_ref()).filter(|_| valid) else {
        return error(
            ErrorCode::InvalidMessagingCommand,
            "Send is still in progress",
        );
    };
    let operation = draft
        .pending_operation
        .clone()
        .expect("validated pending operation");
    match ctx.workspace.draft_send(draft, operation, Some(sent)).await {
        Ok(draft) => ServerMessage::new(ServerPayload::MessageDraft { draft }),
        Err(WorkspaceError::Conflict) => error(
            ErrorCode::DraftConflict,
            "Draft changed; reload it before continuing",
        ),
        Err(_) => error(
            ErrorCode::BackendUnavailable,
            "Unable to save send recovery",
        ),
    }
}

async fn handle_attachment_draft(
    ctx: &LocalContext<'_>,
    conversation_id: ConversationId,
) -> ServerMessage {
    if !ctx.known(&conversation_id) {
        return error(ErrorCode::UnknownMessagingAccount, "Account is unavailable");
    }
    match ctx.workspace.attachment_draft(conversation_id).await {
        Ok(draft) => ServerMessage::new(ServerPayload::MessageAttachmentDraft { draft }),
        Err(_) => error(
            ErrorCode::BackendUnavailable,
            "Attachment draft is unavailable",
        ),
    }
}

async fn handle_attachment_send(
    ctx: &LocalContext<'_>,
    conversation_id: ConversationId,
    operation_id: String,
    caption: String,
    revision: u64,
    resolve: bool,
) -> ServerMessage {
    let operation = ctx
        .state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .outgoing(&operation_id)
        .cloned();
    let valid = ctx.known(&conversation_id)
        && operation.as_ref().is_none_or(|operation| {
            operation.conversation_id == conversation_id
                && operation.kind == OutgoingOperationKind::Media
        });
    let resolution = if resolve {
        resolve_outgoing_outcome(operation.as_ref()).map(Some)
    } else {
        operation.is_some().then_some(None)
    };
    let Some(resolution) = resolution.filter(|_| valid) else {
        return error(
            ErrorCode::InvalidMessagingCommand,
            "Attachment send is not ready to resolve",
        );
    };
    match ctx
        .workspace
        .attachment_send(conversation_id, operation_id, caption, revision, resolution)
        .await
    {
        Ok(draft) => ServerMessage::new(ServerPayload::MessageAttachmentDraft { draft }),
        Err(WorkspaceError::Conflict) => error(
            ErrorCode::DraftConflict,
            "Attachment draft changed; reload it before continuing",
        ),
        Err(_) => error(
            ErrorCode::BackendUnavailable,
            "Unable to save attachment send state",
        ),
    }
}

async fn handle_save_attachment_draft(
    ctx: &LocalContext<'_>,
    queued_files: Vec<handover_core::messaging::AttachmentDraftSource>,
    conversation_id: ConversationId,
    file_url: Option<String>,
    mime: Option<String>,
    revision: u64,
) -> ServerMessage {
    if !ctx.known(&conversation_id) {
        return error(ErrorCode::UnknownMessagingAccount, "Account is unavailable");
    }
    match ctx
        .workspace
        .save_attachment_queue(conversation_id, file_url, mime, queued_files, revision)
        .await
    {
        Ok(draft) => {
            let present = ctx
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .messaging()
                .snapshot_accounts()
                .iter()
                .any(|account| account.id == draft.conversation_id.account_id);
            if present {
                ServerMessage::new(ServerPayload::MessageAttachmentDraft { draft })
            } else {
                let _ = ctx
                    .workspace
                    .remove_account(draft.conversation_id.account_id.as_str().to_owned())
                    .await;
                error(ErrorCode::UnknownMessagingAccount, "Account is unavailable")
            }
        }
        Err(WorkspaceError::Conflict) => error(
            ErrorCode::DraftConflict,
            "Attachment draft changed in another window; reload it before replacing it",
        ),
        Err(WorkspaceError::Invalid(_)) => error(
            ErrorCode::InvalidMessagingCommand,
            "Attachment draft is invalid",
        ),
        Err(_) => error(
            ErrorCode::BackendUnavailable,
            "Attachment draft could not be saved",
        ),
    }
}
