use super::*;

pub(super) fn wire_transport(
    transport: handover_core::messaging::TransportKind,
) -> handover_gmessages::contract::WireTransport {
    use handover_core::messaging::TransportKind;
    use handover_gmessages::contract::WireTransport;
    match transport {
        TransportKind::Rcs => WireTransport::Rcs,
        TransportKind::Sms => WireTransport::Sms,
        TransportKind::Mms => WireTransport::Mms,
        TransportKind::Unknown => WireTransport::Unknown,
    }
}

pub(super) fn wire_conversation(
    conversation: handover_core::messaging::Conversation,
) -> handover_gmessages::contract::WireConversation {
    use handover_core::messaging::ConversationKind;
    use handover_gmessages::contract::{WireConversation, WireConversationKind, WireParticipant};
    WireConversation {
        local_id: conversation.id.local_id,
        kind: match conversation.kind {
            ConversationKind::Direct => WireConversationKind::Direct,
            ConversationKind::Group => WireConversationKind::Group,
        },
        transport: wire_transport(conversation.transport),
        title: conversation.title,
        participants: conversation
            .participants
            .into_iter()
            .map(|participant| WireParticipant {
                local_id: participant.local_id,
                display_name: participant.display_name,
                address: participant.address,
                is_self: participant.is_self,
            })
            .collect(),
        latest_message: None,
        last_activity_at: conversation.last_activity_at,
        unread_count: conversation.unread_count,
        cursor: None,
        capabilities: conversation
            .capabilities
            .into_iter()
            .filter_map(|capability| match capability {
                handover_core::messaging::MessagingCapability::Text => Some("text".to_owned()),
                handover_core::messaging::MessagingCapability::Media => Some("media".to_owned()),
                handover_core::messaging::MessagingCapability::Replies => {
                    Some("replies".to_owned())
                }
                handover_core::messaging::MessagingCapability::Reactions => {
                    Some("reactions".to_owned())
                }
                handover_core::messaging::MessagingCapability::ReadReceipts => {
                    Some("read_receipts".to_owned())
                }
                _ => None,
            })
            .collect(),
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CursorLink {
    pub(super) account: String,
    pub(super) conversation: String,
    pub(super) message: String,
    pub(super) native: String,
}
impl Drop for CursorLink {
    fn drop(&mut self) {
        self.account.zeroize();
        self.conversation.zeroize();
        self.message.zeroize();
        self.native.zeroize();
    }
}
pub(super) const MAX_CURSOR_LINKS: usize = 128;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedCursorLinks {
    pub(super) version: u32,
    pub(super) links: VecDeque<CursorLink>,
}
pub(super) const MAX_CURSOR_BYTES: usize = 512 * 1024;

pub(super) struct HistoryRequest {
    pub(super) account: String,
    pub(super) conversation: String,
    pub(super) limit: u32,
    pub(super) cursor: Option<String>,
    pub(super) fetch_id: Option<u64>,
}

pub(super) async fn publish_history<W: AsyncWrite + Unpin>(
    writer: &mut W,
    account: String,
    conversation: String,
    fetch_id: Option<u64>,
    page: handover_google_messages::history::HistoryPage,
) -> std::io::Result<()> {
    publish_messages(writer, account, conversation, fetch_id, page, true).await
}

pub(super) fn wire_message(
    message: handover_core::Message,
) -> handover_gmessages::contract::WireMessage {
    use handover_gmessages::contract::{WireAttachment, WireMessage};
    WireMessage {
        local_id: message.id.local_id,
        sender: message.sender.local_id,
        transport: message.transport.map(wire_transport),
        sent_at: message.sent_at,
        text: message.text,
        attachments: message
            .attachments
            .into_iter()
            .map(|item| WireAttachment {
                local_id: item.local_id,
                mime: item.mime,
                name: item.name,
                size_bytes: item.size_bytes,
                staged_path: item.staged_path,
            })
            .collect(),
        reply_preview: message.reply_preview,
        reply_to: message.reply_to.map(|id| id.local_id),
        reactions: message
            .reactions
            .into_iter()
            .map(|reaction| handover_gmessages::contract::WireReaction {
                emoji: reaction.emoji,
                participant_ids: reaction.participant_ids,
            })
            .collect(),
        deleted: message.deleted,
    }
}

pub(super) async fn publish_messages<W: AsyncWrite + Unpin>(
    writer: &mut W,
    account: String,
    conversation: String,
    fetch_id: Option<u64>,
    page: handover_google_messages::history::HistoryPage,
    history: bool,
) -> std::io::Result<()> {
    let mut event = HelperEvent::Messages {
        account,
        conversation,
        messages: Vec::new(),
        cursor_next: None,
        page_complete: false,
        full: false,
        generation: None,
        fetch_id,
    };
    for message in page.messages {
        let wire = wire_message(message);
        let HelperEvent::Messages { messages, .. } = &mut event else {
            unreachable!()
        };
        messages.push(wire);
        if encode(&event).len() > MAX_HELPER_LINE_BYTES {
            let HelperEvent::Messages { messages, .. } = &mut event else {
                unreachable!()
            };
            let last = messages.pop().expect("just added");
            if messages.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "native message exceeds helper contract bound",
                ));
            }
            publish(writer, event.clone()).await?;
            let HelperEvent::Messages { messages, .. } = &mut event else {
                unreachable!()
            };
            messages.clear();
            messages.push(last);
        }
    }
    let HelperEvent::Messages {
        page_complete,
        cursor_next,
        ..
    } = &mut event
    else {
        unreachable!()
    };
    *page_complete = history;
    *cursor_next = page.cursor_next;
    if encode(&event).len() > MAX_HELPER_LINE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "native message page exceeds helper contract bound",
        ));
    }
    publish(writer, event).await
}

pub(super) async fn publish_message_updates<W: AsyncWrite + Unpin>(
    writer: &mut W,
    account: String,
    records: Vec<handover_core::messaging::Message>,
    statuses: Vec<(handover_core::messaging::MessageId, &'static str)>,
    correlations: Vec<(String, handover_core::messaging::MessageId)>,
) -> std::io::Result<()> {
    publish_push_messages(writer, account.clone(), records).await?;
    for (request_id, id) in correlations {
        let Some((_, status)) = statuses.iter().find(|(message, _)| *message == id) else {
            continue;
        };
        publish(
            writer,
            HelperEvent::SendStatus {
                request_id,
                account: account.clone(),
                conversation: id.conversation_id.local_id,
                message: Some(id.local_id),
                status: (*status).into(),
            },
        )
        .await?;
    }
    for (id, status) in statuses {
        publish(
            writer,
            HelperEvent::Status {
                account: account.clone(),
                conversation: id.conversation_id.local_id,
                message: id.local_id,
                status: status.into(),
            },
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn publish_push_messages<W: AsyncWrite + Unpin>(
    writer: &mut W,
    account: String,
    records: Vec<handover_core::messaging::Message>,
) -> std::io::Result<()> {
    let mut threads = BTreeMap::<String, Vec<_>>::new();
    for record in records {
        threads
            .entry(record.id.conversation_id.local_id.clone())
            .or_default()
            .push(record);
    }
    for (conversation, messages) in threads {
        publish_messages(
            writer,
            account.clone(),
            conversation,
            None,
            handover_google_messages::history::HistoryPage {
                messages,
                cursor_next: None,
                downloads: Vec::new(),
                original_fetch_error: None,
                complete: true,
            },
            false,
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn publish_page<W: AsyncWrite + Unpin>(
    writer: &mut W,
    account: String,
    page: Vec<handover_core::messaging::Conversation>,
    generation: Option<u64>,
) -> std::io::Result<()> {
    let mut chunks: Vec<Vec<handover_gmessages::contract::WireConversation>> = Vec::new();
    let mut current = Vec::new();
    for conversation in page {
        current.push(wire_conversation(conversation));
        let event = HelperEvent::Conversations {
            account: account.clone(),
            conversations: current.clone(),
            full: false,
            generation,
        };
        if encode(&event).len() > MAX_HELPER_LINE_BYTES {
            let overflow = current.pop().expect("just added");
            if current.is_empty() {
                publish(
                    writer,
                    HelperEvent::Error {
                        message: "native conversation exceeds helper contract bound".into(),
                        fetch_id: None,
                    },
                )
                .await?;
                continue;
            }
            chunks.push(std::mem::take(&mut current));
            current.push(overflow);
            let event = HelperEvent::Conversations {
                account: account.clone(),
                conversations: current.clone(),
                full: false,
                generation,
            };
            if encode(&event).len() > MAX_HELPER_LINE_BYTES {
                current.clear();
                publish(
                    writer,
                    HelperEvent::Error {
                        message: "native conversation exceeds helper contract bound".into(),
                        fetch_id: None,
                    },
                )
                .await?;
            }
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.is_empty() {
        if generation.is_some() {
            publish(
                writer,
                HelperEvent::Conversations {
                    account,
                    conversations: Vec::new(),
                    full: true,
                    generation,
                },
            )
            .await?;
        }
        return Ok(());
    }
    let last = chunks.len() - 1;
    for (index, conversations) in chunks.into_iter().enumerate() {
        publish(
            writer,
            HelperEvent::Conversations {
                account: account.clone(),
                conversations,
                full: generation.is_some() && index == last,
                generation,
            },
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn publish<W: AsyncWrite + Unpin>(
    writer: &mut W,
    event: HelperEvent,
) -> std::io::Result<()> {
    writer.write_all(encode(&event).as_bytes()).await?;
    writer.write_all(b"\n").await?;
    writer.flush().await
}
