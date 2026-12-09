use handover_core::{
    Conversation, ConversationId, Message, MessageId, MessagingAccount, MessagingAccountId,
    OutgoingOperation,
};

use crate::protocol::{IpcError, Method, ServerPayload};

use super::{Client, SnapshotBudget, unexpected};

impl Client {
    pub async fn messaging_accounts(&mut self) -> Result<Vec<MessagingAccount>, IpcError> {
        self.send(Method::MessagesAccounts).await?;
        match self.receive().await?.payload {
            ServerPayload::Accounts { accounts } => Ok(accounts),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn search_messages(
        &mut self,
        query: String,
        account_id: Option<MessagingAccountId>,
        offset: u32,
    ) -> Result<(Vec<handover_core::MessageSearchHit>, bool), IpcError> {
        self.send(Method::MessagesSearch {
            query,
            account_id,
            offset,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageSearch { hits, has_more } => Ok((hits, has_more)),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn search_conversation_messages(
        &mut self,
        conversation_id: ConversationId,
        query: String,
        offset: u32,
    ) -> Result<(Vec<handover_core::MessageSearchHit>, bool), IpcError> {
        let expected = conversation_id.clone();
        self.send(Method::MessagesSearchConversation {
            conversation_id,
            query,
            offset,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageSearch { hits, has_more } => {
                if hits
                    .iter()
                    .any(|hit| hit.message_id.conversation_id != expected)
                {
                    return Err(IpcError::UnexpectedResponse(
                        "conversation search returned a hit from another conversation".into(),
                    ));
                }
                Ok((hits, has_more))
            }
            payload => Err(unexpected(payload)),
        }
    }

    /// List saved messages with attachments for one conversation.
    pub async fn message_media(
        &mut self,
        conversation_id: ConversationId,
        offset: u32,
    ) -> Result<(Vec<Message>, bool), IpcError> {
        let expected_id = conversation_id.clone();
        self.send(Method::MessagesMedia {
            conversation_id,
            offset,
        })
        .await?;
        let mut has_more = false;
        let messages = self
            .collect_list(|payload| match payload {
                ServerPayload::MessageMedia {
                    conversation_id,
                    messages,
                    has_more: frame_has_more,
                    done,
                } if conversation_id == expected_id => {
                    if done {
                        has_more = frame_has_more;
                    }
                    Some((messages, done))
                }
                _ => None,
            })
            .await?;
        Ok((messages, has_more))
    }

    /// Last saved message per requested conversation. Does not contact a backend.
    pub async fn message_previews(
        &mut self,
        conversation_ids: Vec<ConversationId>,
    ) -> Result<Vec<Message>, IpcError> {
        self.send(Method::MessagesPreviews { conversation_ids })
            .await?;
        self.collect_list(|payload| match payload {
            ServerPayload::MessagePreviews { messages, done } => Some((messages, done)),
            _ => None,
        })
        .await
    }

    pub async fn message_context(
        &mut self,
        message_id: MessageId,
    ) -> Result<Vec<Message>, IpcError> {
        self.message_context_page(message_id)
            .await
            .map(|(messages, _)| messages)
    }

    pub async fn message_context_page(
        &mut self,
        message_id: MessageId,
    ) -> Result<(Vec<Message>, Option<String>), IpcError> {
        self.message_context_page_with_refresh(message_id, false)
            .await
    }

    /// Read fresh message metadata without replacing a conversation window.
    pub async fn refresh_message_context(
        &mut self,
        message_id: MessageId,
    ) -> Result<Vec<Message>, IpcError> {
        self.message_context_page_with_refresh(message_id, true)
            .await
            .map(|(messages, _)| messages)
    }

    async fn message_context_page_with_refresh(
        &mut self,
        message_id: MessageId,
        refresh: bool,
    ) -> Result<(Vec<Message>, Option<String>), IpcError> {
        let id = message_id.conversation_id.clone();
        self.send(Method::MessagesContext {
            message_id,
            refresh,
        })
        .await?;
        let mut cursor = None;
        let messages = self
            .collect_list(|payload| match payload {
                ServerPayload::MessageContext {
                    conversation_id,
                    messages,
                    done,
                    cursor_next,
                } if conversation_id == id => {
                    if done {
                        cursor = cursor_next;
                    }
                    Some((messages, done))
                }
                _ => None,
            })
            .await?;
        Ok((messages, cursor))
    }

    pub async fn messaging_workspace(
        &mut self,
    ) -> Result<handover_core::MessagingWorkspace, IpcError> {
        self.send(Method::MessagesWorkspace).await?;
        match self.receive().await?.payload {
            ServerPayload::MessagingWorkspace { workspace } => Ok(workspace),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn select_message_location(
        &mut self,
        location: Option<handover_core::MessagingLocation>,
    ) -> Result<handover_core::MessagingWorkspace, IpcError> {
        self.send(Method::MessagesSelect { location }).await?;
        match self.receive().await?.payload {
            ServerPayload::MessagingWorkspace { workspace } => Ok(workspace),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn conversation_settings(
        &mut self,
    ) -> Result<Vec<handover_core::ConversationSettings>, IpcError> {
        self.send(Method::MessagesConversationSettings).await?;
        match self.receive().await?.payload {
            ServerPayload::ConversationSettings { settings } if settings.len() <= 512 => {
                Ok(settings)
            }
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn save_conversation_settings(
        &mut self,
        settings: handover_core::ConversationSettings,
    ) -> Result<handover_core::ConversationSettings, IpcError> {
        self.send(Method::MessagesSaveConversationSettings { settings })
            .await?;
        match self.receive().await?.payload {
            ServerPayload::ConversationSettingsUpdated { settings } => Ok(settings),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn message_draft(
        &mut self,
        conversation_id: ConversationId,
    ) -> Result<handover_core::MessageDraft, IpcError> {
        self.send(Method::MessagesDraft { conversation_id }).await?;
        match self.receive().await?.payload {
            ServerPayload::MessageDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn save_message_draft(
        &mut self,
        draft: handover_core::MessageDraft,
    ) -> Result<handover_core::MessageDraft, IpcError> {
        self.send(Method::MessagesSaveDraft { draft }).await?;
        match self.receive().await?.payload {
            ServerPayload::MessageDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn attachment_draft(
        &mut self,
        conversation_id: ConversationId,
    ) -> Result<handover_core::MessageAttachmentDraft, IpcError> {
        self.send(Method::MessagesAttachmentDraft { conversation_id })
            .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageAttachmentDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn save_attachment_draft(
        &mut self,
        conversation_id: ConversationId,
        file_url: Option<String>,
        mime: Option<String>,
        revision: u64,
    ) -> Result<handover_core::MessageAttachmentDraft, IpcError> {
        self.save_attachment_queue(
            conversation_id,
            file_url
                .into_iter()
                .map(|file_url| handover_core::messaging::AttachmentDraftSource {
                    file_url,
                    mime: mime.clone(),
                })
                .collect(),
            revision,
        )
        .await
    }

    pub async fn attachment_send(
        &mut self,
        conversation_id: ConversationId,
        operation_id: String,
        caption: String,
        revision: u64,
        resolve: bool,
    ) -> Result<handover_core::MessageAttachmentDraft, IpcError> {
        self.send(Method::MessagesAttachmentSend {
            conversation_id,
            operation_id,
            caption,
            revision,
            resolve,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageAttachmentDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn save_attachment_queue(
        &mut self,
        conversation_id: ConversationId,
        mut files: Vec<handover_core::messaging::AttachmentDraftSource>,
        revision: u64,
    ) -> Result<handover_core::MessageAttachmentDraft, IpcError> {
        let expected = files.len();
        if expected > 10 {
            return Err(IpcError::UnexpectedResponse(
                "attachment queue exceeds 10 files".into(),
            ));
        }
        let first = if files.is_empty() {
            None
        } else {
            Some(files.remove(0))
        };
        let file_url = first.as_ref().map(|file| file.file_url.clone());
        let mime = first.and_then(|file| file.mime);
        self.send(Method::MessagesSaveAttachmentDraft {
            queued_files: files,
            conversation_id,
            file_url,
            mime,
            revision,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageAttachmentDraft { draft }
                if usize::from(draft.attachment.is_some()) + draft.queued_attachments.len()
                    == expected =>
            {
                Ok(draft)
            }
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn messaging_conversations(
        &mut self,
        account_id: MessagingAccountId,
    ) -> Result<Vec<Conversation>, IpcError> {
        self.send(Method::MessagesConversations { account_id })
            .await?;
        self.collect_list(|payload| match payload {
            ServerPayload::Conversations { conversations } => Some((conversations, true)),
            ServerPayload::ConversationsChunk {
                conversations,
                done,
            } => Some((conversations, done)),
            _ => None,
        })
        .await
    }

    pub async fn messaging_history(
        &mut self,
        conversation_id: ConversationId,
        limit: Option<u32>,
        cursor: Option<String>,
    ) -> Result<(Vec<Message>, Option<String>), IpcError> {
        self.send(Method::MessagesHistory {
            conversation_id,
            limit,
            cursor,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::History {
                messages,
                cursor_next,
                ..
            } => Ok((messages, cursor_next)),
            payload => Err(unexpected(payload)),
        }
    }

    /// Read the daemon's durable outgoing operation records. Large snapshots
    /// arrive as bounded chunks and are collected here.
    pub async fn messaging_outgoing(&mut self) -> Result<Vec<OutgoingOperation>, IpcError> {
        self.send(Method::MessagesOutgoing).await?;
        self.collect_list(|payload| match payload {
            ServerPayload::OutgoingOperations { operations, done } => Some((operations, done)),
            _ => None,
        })
        .await
    }

    pub(super) async fn collect_list<T>(
        &mut self,
        mut decode: impl FnMut(ServerPayload) -> Option<(Vec<T>, bool)>,
    ) -> Result<Vec<T>, IpcError> {
        let mut budget = SnapshotBudget::default();
        let mut kind = None;
        let mut all = Vec::new();
        loop {
            let message = self.receive().await?;
            budget.record(&message)?;
            let current_kind = std::mem::discriminant(&message.payload);
            if kind.is_some_and(|kind| kind != current_kind) {
                return Err(unexpected(message.payload));
            }
            kind = Some(current_kind);
            let (items, done) = decode(message.payload).ok_or_else(|| {
                IpcError::UnexpectedResponse("message type does not match the request".into())
            })?;
            all.extend(items);
            if done {
                return Ok(all);
            }
        }
    }

    async fn expect_message_accepted(&mut self) -> Result<String, IpcError> {
        match self.receive().await?.payload {
            ServerPayload::MessageAccepted { request_id } => Ok(request_id),
            payload => Err(unexpected(payload)),
        }
    }

    async fn expect_conversation_accepted(
        &mut self,
        conversation_id: ConversationId,
    ) -> Result<(), IpcError> {
        match self.receive().await?.payload {
            ServerPayload::ConversationAccepted {
                conversation_id: accepted,
            } if accepted == conversation_id => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    async fn expect_account_accepted(
        &mut self,
        account_id: MessagingAccountId,
    ) -> Result<(), IpcError> {
        match self.receive().await?.payload {
            ServerPayload::AccountAccepted {
                account_id: accepted,
            } if accepted == account_id => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    /// Submit and durably bind a text draft before forwarding it to the backend.
    pub async fn submit_message_draft(
        &mut self,
        draft: handover_core::MessageDraft,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesSubmitDraft { draft }).await?;
        self.expect_message_accepted().await
    }

    pub async fn resolve_draft_send(
        &mut self,
        draft: handover_core::MessageDraft,
    ) -> Result<handover_core::MessageDraft, IpcError> {
        self.send(Method::MessagesResolveDraftSend { draft })
            .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn send_message_text(
        &mut self,
        conversation_id: ConversationId,
        text: String,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesSend {
            conversation_id,
            text,
            reply_to: None,
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn send_message_reply(
        &mut self,
        message_id: MessageId,
        text: String,
    ) -> Result<String, IpcError> {
        let conversation_id = message_id.conversation_id.clone();
        self.send(Method::MessagesSend {
            conversation_id,
            text,
            reply_to: Some(message_id),
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn send_message_file(
        &mut self,
        conversation_id: ConversationId,
        file_url: String,
        caption: Option<String>,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesSendFile {
            conversation_id,
            file_url,
            caption,
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn send_message_files(
        &mut self,
        conversation_id: ConversationId,
        file_urls: Vec<String>,
        caption: Option<String>,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesSendFiles {
            conversation_id,
            file_urls,
            caption,
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn react_to_message(
        &mut self,
        message_id: MessageId,
        emoji: String,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesReact { message_id, emoji })
            .await?;
        self.expect_message_accepted().await
    }

    pub async fn unreact_to_message(
        &mut self,
        message_id: MessageId,
        emoji: String,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesUnreact { message_id, emoji })
            .await?;
        self.expect_message_accepted().await
    }

    pub async fn mark_conversation_read(
        &mut self,
        conversation_id: ConversationId,
        message_id: Option<MessageId>,
    ) -> Result<(), IpcError> {
        self.send(Method::MessagesRead {
            conversation_id: conversation_id.clone(),
            message_id,
        })
        .await?;
        self.expect_conversation_accepted(conversation_id).await
    }

    pub async fn start_typing(&mut self, conversation_id: ConversationId) -> Result<(), IpcError> {
        self.send(Method::MessagesTyping {
            conversation_id: conversation_id.clone(),
        })
        .await?;
        self.expect_conversation_accepted(conversation_id).await
    }

    pub async fn delete_message(&mut self, message_id: MessageId) -> Result<String, IpcError> {
        self.send(Method::MessagesDelete { message_id }).await?;
        self.expect_message_accepted().await
    }

    pub async fn open_conversation(
        &mut self,
        account_id: MessagingAccountId,
        addresses: Vec<String>,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesOpen {
            account_id,
            addresses,
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn messaging_login(
        &mut self,
        account_id: MessagingAccountId,
        bundle_b64: String,
    ) -> Result<(), IpcError> {
        self.send(Method::MessagesLogin {
            account_id: account_id.clone(),
            bundle_b64,
        })
        .await?;
        self.expect_account_accepted(account_id).await
    }

    pub async fn messaging_logout(
        &mut self,
        account_id: MessagingAccountId,
    ) -> Result<(), IpcError> {
        self.send(Method::MessagesLogout {
            account_id: account_id.clone(),
        })
        .await?;
        self.expect_account_accepted(account_id).await
    }

    pub async fn messaging_sync(&mut self, account_id: MessagingAccountId) -> Result<(), IpcError> {
        self.send(Method::MessagesSync {
            account_id: account_id.clone(),
        })
        .await?;
        self.expect_account_accepted(account_id).await
    }

    pub async fn messaging_setup_begin(&mut self) -> Result<String, IpcError> {
        self.send(Method::MessagesSetupBegin).await?;
        match self.receive().await?.payload {
            ServerPayload::MessagingSetupPaused { lease, .. } => Ok(lease),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn messaging_setup_end(&mut self, lease: String) -> Result<(), IpcError> {
        self.send(Method::MessagesSetupEnd { lease }).await?;
        match self.receive().await?.payload {
            ServerPayload::MessagingSetupResumed => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }
}
