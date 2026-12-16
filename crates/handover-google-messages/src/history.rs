//! Bounded history projection from independently observed first-party fields.
use crate::{ProbeError, session::SessionError};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use handover_core::messaging::{
    Attachment, Conversation, Message as CoreMessage, MessageId, Participant, TransportKind,
    validate_message,
};
use prost::Message;
use zeroize::{Zeroize, Zeroizing};

pub struct HistoryPage {
    pub messages: Vec<CoreMessage>,
    /// False when unsupported records remain in the authenticated reply.
    /// Such a reply cannot complete history or be acknowledged.
    pub complete: bool,
    pub cursor_next: Option<String>,
    /// Private protocol references, never serialized into helper IPC.
    pub downloads: Vec<crate::media::Download>,
    /// Fixed diagnostics for the local read-only probe, never helper IPC.
    pub original_fetch_error: Option<OriginalFetchError>,
}
#[derive(Debug, Clone, Copy)]
pub enum OriginalFetchError {
    TimedOut,
    Transport,
    InvalidReply,
    Authentication,
    Receive,
}
impl std::fmt::Debug for HistoryPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HistoryPage { redacted }")
    }
}
fn invalid() -> ProbeError {
    ProbeError::SessionProtocol(SessionError::HistoryModel)
}

#[derive(Message)]
#[prost(skip_debug)]
struct OriginalRequest {
    #[prost(string, tag = "1")]
    message: String,
    #[prost(string, tag = "2")]
    part: String,
}
impl Drop for OriginalRequest {
    fn drop(&mut self) {
        self.message.zeroize();
        self.part.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct OriginalResponse {
    #[prost(bytes = "vec", tag = "1")]
    message: Vec<u8>,
}
impl Drop for OriginalResponse {
    fn drop(&mut self) {
        self.message.zeroize();
    }
}
pub(crate) fn original_request(message: &str, part: &str) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(
        OriginalRequest {
            message: message.into(),
            part: part.into(),
        }
        .encode_to_vec(),
    )
}
pub(crate) fn original_message(
    conversation: &Conversation,
    id: &str,
    bytes: &[u8],
) -> Result<Option<CoreMessage>, ProbeError> {
    if bytes.len() > 512 * 1024 {
        return Err(invalid());
    }
    let response = OriginalResponse::decode(bytes).map_err(|_| invalid())?;
    if response.message.is_empty() {
        return Ok(None);
    }
    let wire = WireMessage::decode(response.message.as_slice()).map_err(|_| invalid())?;
    if wire.message_id() != id || wire.conversation_id() != conversation.id.local_id {
        return Err(invalid());
    }
    let mut messages = decode_records(conversation, vec![response.message.clone()])?;
    if messages.len() != 1 {
        return Err(invalid());
    }
    Ok(messages.pop())
}

/// Validate the returned message against the requested thread and attachment.
/// Only the original reference may become a full attachment download.
pub(crate) fn original_download(
    conversation: &Conversation,
    message: &str,
    part: &str,
    bytes: &[u8],
) -> Result<crate::media::Download, ProbeError> {
    if bytes.len() > 64 * 1024 {
        return Err(invalid());
    }
    let response = OriginalResponse::decode(bytes).map_err(|_| invalid())?;
    let wire = WireMessage::decode(response.message.as_slice()).map_err(|_| invalid())?;
    if wire.message_id() != message {
        return Err(invalid());
    }
    let validated = decode_records(conversation, vec![response.message.clone()])?;
    if validated.len() != 1
        || !validated[0]
            .attachments
            .iter()
            .any(|item| item.local_id == part)
    {
        return Err(invalid());
    }
    let Some(part::Content::Media(media)) = wire
        .parts
        .iter()
        .find(|item| item.id == part)
        .and_then(|item| item.content.as_ref())
    else {
        return Err(invalid());
    };
    crate::media::Download::from_part(message, part, &media.blob, &media.key).ok_or_else(invalid)
}

pub(crate) fn request(
    conversation: &Conversation,
    cursor: Option<&str>,
    limit: u32,
) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    handover_core::messaging::validate_conversation(conversation).map_err(|_| invalid())?;
    if !(1..=50).contains(&limit) {
        return Err(invalid());
    }
    let cursor = cursor
        .map(|value| {
            if value.len() > 2048 {
                return Err(invalid());
            }
            let bytes = Zeroizing::new(URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid())?);
            let cursor = Cursor::decode(bytes.as_slice()).map_err(|_| invalid())?;
            cursor.validate()?;
            Ok(cursor)
        })
        .transpose()?;
    Ok(Zeroizing::new(
        Request {
            conversation: conversation.id.local_id.clone(),
            limit: limit as i32,
            cursor,
        }
        .encode_to_vec(),
    ))
}

pub(crate) fn decode(conversation: &Conversation, bytes: &[u8]) -> Result<HistoryPage, ProbeError> {
    let mut page = Page::decode(bytes).map_err(|_| invalid())?;
    if page.messages.len() > 500 {
        return Err(invalid());
    }
    let cursor_next = page
        .cursor
        .as_ref()
        .map(|cursor| {
            cursor.validate()?;
            Ok(URL_SAFE_NO_PAD.encode(cursor.encode_to_vec()))
        })
        .transpose()?;
    let mut downloads = Vec::new();
    for bytes in &page.messages {
        if bytes.len() > 64 * 1024 {
            return Err(invalid());
        }
        let wire = WireMessage::decode(bytes.as_slice()).map_err(|_| invalid())?;
        for part in &wire.parts {
            if let Some(part::Content::Media(media)) = &part.content {
                // The alternate reference is a display preview. A staged
                // attachment must use the original reference and its key.
                if media.blob.is_empty() {
                    continue;
                }
                if let Some(download) = crate::media::Download::from_part(
                    wire.message_id(),
                    &part.id,
                    &media.blob,
                    &media.key,
                ) {
                    downloads.push(download);
                }
            }
        }
    }
    let raw = Zeroizing::new(std::mem::take(&mut page.messages));
    let mut complete = true;
    let mut messages: Vec<CoreMessage> = Vec::with_capacity(raw.len());
    let mut seen_messages =
        std::collections::HashMap::<handover_core::messaging::MessageId, usize>::with_capacity(
            raw.len(),
        );
    for record in raw.iter() {
        match decode_records(conversation, vec![record.clone()]) {
            Ok(records) => {
                for record in records {
                    if let Some(&pos) = seen_messages.get(&record.id) {
                        if messages[pos] != record {
                            return Err(invalid());
                        }
                    } else {
                        seen_messages.insert(record.id.clone(), messages.len());
                        messages.push(record);
                    }
                }
            }
            Err(ProbeError::SessionProtocol(SessionError::UnsupportedHistoryContent)) => {
                complete = false;
            }
            Err(error) => return Err(error),
        }
    }
    // Only retain references that survived normalized history validation.
    downloads.retain(|download| messages.iter().any(|message| download.matches(message)));
    Ok(HistoryPage {
        messages,
        complete,
        cursor_next,
        downloads,
        original_fetch_error: None,
    })
}

pub(crate) fn decode_records(
    conversation: &Conversation,
    records: Vec<Vec<u8>>,
) -> Result<Vec<CoreMessage>, ProbeError> {
    // Own the raw records through a wiping container even on partial failure.
    let mut records = Zeroizing::new(records);
    if records.len() > 500 {
        return Err(invalid());
    }
    let mut messages: Vec<CoreMessage> = Vec::new();
    for bytes in records.iter_mut() {
        if bytes.len() > 64 * 1024 {
            return Err(invalid());
        }
        let mut wire = WireMessage::decode(bytes.as_slice()).map_err(|_| invalid())?;
        if wire.conversation_id() != conversation.id.local_id {
            return Err(invalid());
        }
        // First-party Q2a treats these as non-content system entries. Keep
        // them out of ordinary message windows, without claiming a full window.
        if wire.notice
            || wire
                .status
                .as_ref()
                .is_some_and(|status| matches!(status.code, 200..=211 | 217))
        {
            continue;
        }
        // Observed on the paired phone as an incoming deleted-message record.
        // An empty body or an unknown status alone never attests deletion.
        let deleted = wire
            .status
            .as_ref()
            .is_some_and(|status| status.code == 117);
        if (wire.parts.is_empty() && !deleted)
            || wire
                .status
                .as_ref()
                .is_some_and(|status| status.code <= 0 || status.code >= 200)
        {
            return Err(ProbeError::SessionProtocol(
                SessionError::UnsupportedHistoryContent,
            ));
        }
        let outgoing = wire
            .status
            .as_ref()
            .is_some_and(|status| (1..100).contains(&status.code));
        let sender = if outgoing {
            conversation
                .participants
                .iter()
                .find(|item| item.is_self)
                .cloned()
                .ok_or_else(invalid)?
        } else {
            if wire.sender.is_empty() {
                return Err(invalid());
            }
            let id = format!("peer:{}", wire.sender);
            let known = conversation
                .participants
                .iter()
                .find(|item| item.local_id == id && !item.is_self)
                .cloned();
            if wire.status.is_none() && known.is_none() {
                return Err(invalid());
            }
            known.unwrap_or(Participant {
                local_id: id,
                display_name: None,
                address: None,
                is_self: false,
            })
        };
        if deleted {
            wire.parts.clear();
            wire.reply = None;
            wire.reactions.clear();
        }
        let mut texts = Vec::new();
        let mut attachments = Vec::new();
        for part in &mut wire.parts {
            match part.content.as_mut() {
                Some(part::Content::Text(text)) => texts.push(std::mem::take(&mut text.text)),
                Some(part::Content::Media(media)) => {
                    if part.id.is_empty() {
                        return Err(invalid());
                    }
                    attachments.push(Attachment {
                        local_id: std::mem::take(&mut part.id),
                        mime: (!media.mime.is_empty()).then(|| std::mem::take(&mut media.mime)),
                        name: (!media.name.is_empty()).then(|| std::mem::take(&mut media.name)),
                        size_bytes: media
                            .size
                            .map(u64::try_from)
                            .transpose()
                            .map_err(|_| invalid())?,
                        staged_path: None,
                    });
                }
                None => {
                    return Err(ProbeError::SessionProtocol(
                        SessionError::UnsupportedHistoryContent,
                    ));
                }
            }
        }
        let text = (!texts.is_empty()).then(|| texts.join("\n"));
        texts.iter_mut().for_each(Zeroize::zeroize);
        let record = CoreMessage {
            id: MessageId::new(conversation.id.clone(), wire.message_id().to_owned()),
            sender,
            transport: match wire.kind {
                1 => Some(TransportKind::Sms),
                2 => Some(TransportKind::Mms),
                4 => Some(TransportKind::Rcs),
                _ => None,
            },
            sent_at: wire.timestamp.filter(|value| *value > 0),
            text,
            attachments,
            reply_preview: wire
                .reply
                .as_ref()
                .and_then(|reply| reply.preview.as_ref())
                .and_then(|preview| preview.body.as_ref())
                .and_then(|body| body.text.as_ref())
                .filter(|text| !text.is_empty())
                .cloned(),
            reply_to: wire
                .reply
                .as_ref()
                .and_then(|reply| {
                    reply
                        .mapping
                        .as_ref()
                        .and_then(|mapping| {
                            // Message.id stays the phone ID used by history,
                            // actions, and paging. The first-party identity
                            // mapping's second field is a transport ID, not
                            // the ID of a different original message.
                            if !mapping.original.is_empty() {
                                Some(mapping.original.as_str())
                            } else if !mapping.assigned.is_empty() {
                                Some(mapping.assigned.as_str())
                            } else {
                                None
                            }
                        })
                        .or_else(|| (!reply.original.is_empty()).then_some(reply.original.as_str()))
                })
                .map(|target| MessageId::new(conversation.id.clone(), target)),
            reactions: wire
                .reactions
                .iter()
                .map(|reaction| {
                    let emoji = reaction.emoji.as_ref().ok_or_else(invalid)?;
                    if reaction.actors.is_empty() {
                        return Err(invalid());
                    }
                    let mut ids: Vec<String> = reaction
                        .actors
                        .iter()
                        .map(|actor| format!("peer:{actor}"))
                        .collect();
                    ids.sort();
                    ids.dedup();
                    if reaction.actors.iter().any(|actor| {
                        actor.is_empty()
                            || actor.len() > handover_core::messaging::MAX_ID_LEN - 5
                            || actor.chars().any(char::is_control)
                    }) {
                        return Err(invalid());
                    }
                    Ok(handover_core::messaging::Reaction {
                        emoji: emoji.value.clone(),
                        count: ids.len() as u64,
                        participant_ids: ids,
                    })
                })
                .collect::<Result<Vec<_>, ProbeError>>()?,
            deleted,
        };
        validate_message(&record).map_err(|_| invalid())?;
        if let Some(previous) = messages.iter().find(|previous| previous.id == record.id) {
            if previous != &record {
                return Err(invalid());
            }
        } else {
            messages.push(record);
        }
    }
    Ok(messages)
}

#[derive(Message)]
#[prost(skip_debug)]
struct Request {
    #[prost(string, tag = "2")]
    conversation: String,
    #[prost(int32, tag = "3")]
    limit: i32,
    #[prost(message, optional, tag = "5")]
    cursor: Option<Cursor>,
}
impl Drop for Request {
    fn drop(&mut self) {
        self.conversation.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct Cursor {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(int64, tag = "2")]
    timestamp: i64,
}
impl Cursor {
    fn validate(&self) -> Result<(), ProbeError> {
        if self.id.is_empty()
            || self.id.len() > 1024
            || self.id.chars().any(char::is_control)
            || self.timestamp < 0
        {
            return Err(invalid());
        }
        Ok(())
    }
}
impl Drop for Cursor {
    fn drop(&mut self) {
        self.id.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct Page {
    #[prost(bytes = "vec", repeated, tag = "2")]
    messages: Vec<Vec<u8>>,
    #[prost(message, optional, tag = "5")]
    cursor: Option<Cursor>,
}
impl Drop for Page {
    fn drop(&mut self) {
        self.messages.iter_mut().for_each(Zeroize::zeroize);
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct WireMessage {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(message, optional, tag = "4")]
    status: Option<Status>,
    #[prost(int64, optional, tag = "5")]
    timestamp: Option<i64>,
    #[prost(int32, tag = "11")]
    kind: i32,
    #[prost(string, tag = "7")]
    conversation: String,
    #[prost(string, tag = "9")]
    sender: String,
    #[prost(message, repeated, tag = "10")]
    parts: Vec<Part>,
    #[prost(bool, tag = "16")]
    notice: bool,
    #[prost(message, repeated, tag = "19")]
    reactions: Vec<WireReaction>,
    #[prost(message, optional, tag = "21")]
    reply: Option<ReplyReference>,
    #[prost(message, optional, tag = "23")]
    conversation_ref: Option<crate::conversation::WireConversationIdRef>,
    #[prost(message, optional, tag = "24")]
    id_ref: Option<crate::conversation::WireConversationIdRef>,
}
impl WireMessage {
    fn message_id(&self) -> &str {
        if !self.id.is_empty() {
            &self.id
        } else {
            self.id_ref
                .as_ref()
                .map(|reference| reference.id.as_str())
                .unwrap_or("")
        }
    }
    fn conversation_id(&self) -> &str {
        if !self.conversation.is_empty() {
            &self.conversation
        } else {
            self.conversation_ref
                .as_ref()
                .map(|reference| reference.id.as_str())
                .unwrap_or("")
        }
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct WireReaction {
    #[prost(message, optional, tag = "1")]
    emoji: Option<WireEmoji>,
    #[prost(string, repeated, tag = "2")]
    actors: Vec<String>,
}
impl Drop for WireReaction {
    fn drop(&mut self) {
        self.actors.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct WireEmoji {
    #[prost(string, tag = "1")]
    value: String,
}
impl Drop for WireEmoji {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct ReplyReference {
    #[prost(message, optional, tag = "3")]
    preview: Option<ReplyExcerpt>,
    #[prost(string, tag = "1")]
    original: String,
    #[prost(message, optional, tag = "6")]
    mapping: Option<ReplyMapping>,
}
impl Drop for ReplyReference {
    fn drop(&mut self) {
        self.original.zeroize();
    }
}
// First-party r8a reads reply field 3, then body field 2 and its text union.
#[derive(Message)]
#[prost(skip_debug)]
struct ReplyExcerpt {
    #[prost(message, optional, tag = "2")]
    body: Option<ReplyExcerptBody>,
}
#[derive(Message)]
#[prost(skip_debug)]
struct ReplyExcerptBody {
    #[prost(string, optional, tag = "1")]
    text: Option<String>,
}
impl Drop for ReplyExcerptBody {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct ReplyMapping {
    #[prost(string, tag = "1")]
    original: String,
    #[prost(string, tag = "2")]
    assigned: String,
}
impl Drop for ReplyMapping {
    fn drop(&mut self) {
        self.original.zeroize();
        self.assigned.zeroize();
    }
}
impl Drop for WireMessage {
    fn drop(&mut self) {
        self.id.zeroize();
        self.conversation.zeroize();
        self.sender.zeroize();
    }
}
#[derive(Message)]
struct Status {
    #[prost(int32, tag = "2")]
    code: i32,
}
#[derive(Message)]
#[prost(skip_debug)]
struct Part {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(oneof = "part::Content", tags = "2,3")]
    content: Option<part::Content>,
}
impl Drop for Part {
    fn drop(&mut self) {
        self.id.zeroize();
    }
}
mod part {
    #[derive(prost::Oneof)]
    #[prost(skip_debug)]
    pub enum Content {
        #[prost(message, tag = "2")]
        Text(super::Text),
        #[prost(message, tag = "3")]
        Media(super::Media),
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct Text {
    #[prost(string, tag = "1")]
    text: String,
}
impl Drop for Text {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct Media {
    #[prost(int32, tag = "1")]
    kind: i32,
    #[prost(string, tag = "2")]
    blob: String,
    #[prost(string, tag = "4")]
    name: String,
    #[prost(int64, optional, tag = "5")]
    size: Option<i64>,
    #[prost(string, tag = "9")]
    alternate_blob: String,
    #[prost(bytes = "vec", tag = "11")]
    key: Vec<u8>,
    #[prost(bytes = "vec", tag = "12")]
    alternate_key: Vec<u8>,
    #[prost(string, tag = "14")]
    mime: String,
}
impl Drop for Media {
    fn drop(&mut self) {
        self.blob.zeroize();
        self.key.zeroize();
        self.alternate_blob.zeroize();
        self.alternate_key.zeroize();
        self.name.zeroize();
        self.mime.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handover_core::messaging::{
        ConversationId, ConversationKind, MessagingAccountId, TransportKind,
    };
    fn conversation() -> Conversation {
        Conversation {
            id: ConversationId::new(MessagingAccountId::new("fixture"), "thread"),
            kind: ConversationKind::Direct,
            transport: TransportKind::Unknown,
            title: None,
            participants: vec![
                Participant {
                    local_id: "self:fixture".into(),
                    display_name: None,
                    address: None,
                    is_self: true,
                },
                Participant {
                    local_id: "peer:person".into(),
                    display_name: Some("Fixture".into()),
                    address: None,
                    is_self: false,
                },
            ],
            latest_message_id: None,
            last_activity_at: None,
            unread_count: None,
            cursor: None,
            capabilities: Default::default(),
        }
    }
    fn record() -> WireMessage {
        WireMessage {
            id: "message".into(),
            status: Some(Status { code: 100 }),
            timestamp: Some(1234000),
            kind: 0,
            conversation: "thread".into(),
            sender: "person".into(),
            parts: vec![Part {
                id: "part".into(),
                content: Some(part::Content::Text(Text {
                    text: "Synthetic content".into(),
                })),
            }],
            notice: false,
            reply: None,
            reactions: Vec::new(),
            conversation_ref: None,
            id_ref: None,
        }
    }
    #[test]
    fn accepts_field_23_conversation_id_ref_when_field_7_is_empty() {
        let mut msg = record();
        msg.id.clear();
        msg.id_ref = Some(crate::conversation::WireConversationIdRef {
            id: "msg-24".into(),
        });
        msg.conversation.clear();
        msg.conversation_ref = Some(crate::conversation::WireConversationIdRef {
            id: "thread".into(),
        });
        let decoded = decode(&conversation(), &page(msg)).unwrap();
        assert_eq!(decoded.messages.len(), 1);
        assert_eq!(decoded.messages[0].id.local_id, "msg-24");
        assert_eq!(decoded.messages[0].id.conversation_id.local_id, "thread");
    }
    fn page(record: WireMessage) -> Vec<u8> {
        Page {
            messages: vec![record.encode_to_vec()],
            cursor: None,
        }
        .encode_to_vec()
    }
    #[test]
    fn reply_excerpt_survives_without_the_original_message() {
        let mut wire = record();
        wire.reply = Some(ReplyReference {
            original: "not-downloaded".into(),
            mapping: None,
            preview: Some(ReplyExcerpt {
                body: Some(ReplyExcerptBody {
                    text: Some("Original quoted text".into()),
                }),
            }),
        });
        let messages = decode_records(&conversation(), vec![wire.encode_to_vec()]).unwrap();
        assert_eq!(
            messages[0].reply_preview.as_deref(),
            Some("Original quoted text")
        );
        assert_eq!(
            messages[0].reply_to.as_ref().unwrap().local_id,
            "not-downloaded"
        );
    }
    #[test]
    fn original_lookup_validates_message_and_conversation_before_exposing_text() {
        let response = OriginalResponse {
            message: record().encode_to_vec(),
        }
        .encode_to_vec();
        assert_eq!(
            original_message(&conversation(), "message", &response)
                .unwrap()
                .unwrap()
                .id
                .local_id,
            "message"
        );
        assert!(original_message(&conversation(), "another", &response).is_err());
        let mut foreign = conversation();
        foreign.id.local_id = "foreign".into();
        assert!(original_message(&foreign, "message", &response).is_err());
        assert!(
            original_message(&conversation(), "message", &[])
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn clicking_a_reply_resolves_the_loaded_original_in_the_same_page() {
        let mut original = record();
        original.id = "phone-message-id".into();
        let mut reply = record();
        reply.id = "reply-id".into();
        reply.reply = Some(ReplyReference {
            original: "transport-message-id".into(),
            mapping: Some(ReplyMapping {
                original: "phone-message-id".into(),
                assigned: "transport-message-id".into(),
            }),
            preview: None,
        });
        let messages = decode_records(
            &conversation(),
            vec![original.encode_to_vec(), reply.encode_to_vec()],
        )
        .unwrap();
        let target = messages[1].reply_to.as_ref().unwrap();
        assert_eq!(
            target, &messages[0].id,
            "a reply to the preceding loaded message must resolve to that message's normalized identity"
        );
    }
    #[test]
    fn projects_attested_reply_target_and_reaction_actors() {
        let mut wire = record();
        // Field 19, reaction field 1 contains the emoji; repeated field 2 actors.
        let mut bytes = wire.encode_to_vec();
        bytes.extend_from_slice(b"\x9a\x01\x0b\x0a\x06\x0a\x04\xf0\x9f\x91\x8d\x12\x01p");
        // Field 21, reference field 1 is the original message ID.
        bytes.extend_from_slice(b"\xaa\x01\x05\x0a\x03old");
        let messages = decode_records(&conversation(), vec![bytes]).unwrap();
        assert_eq!(messages[0].reply_to.as_ref().unwrap().local_id, "old");
        assert_eq!(messages[0].reactions[0].emoji, "👍");
        assert_eq!(messages[0].reactions[0].participant_ids, ["peer:p"]);
        assert_eq!(messages[0].reactions[0].count, 1);
        wire.reply = Some(ReplyReference {
            preview: None,
            original: "old".into(),
            mapping: Some(ReplyMapping {
                original: "temporary".into(),
                assigned: "assigned".into(),
            }),
        });
        let messages = decode_records(&conversation(), vec![wire.encode_to_vec()]).unwrap();
        assert_eq!(messages[0].reply_to.as_ref().unwrap().local_id, "temporary");
        wire.reactions.push(WireReaction {
            emoji: Some(WireEmoji {
                value: "👍".into()
            }),
            actors: vec![String::new()],
        });
        assert!(decode_records(&conversation(), vec![wire.encode_to_vec()]).is_err());
    }
    #[test]
    fn preserves_each_messages_attested_transport_in_a_mixed_thread() {
        for (kind, expected) in [
            (1, Some(TransportKind::Sms)),
            (2, Some(TransportKind::Mms)),
            (4, Some(TransportKind::Rcs)),
            (99, None),
        ] {
            let mut encoded = record().encode_to_vec();
            // First-party sw.getType reads field 11; Q2a preserves its enum.
            encoded.extend_from_slice(&[11 << 3, kind]);
            let bytes = Page {
                messages: vec![encoded],
                cursor: None,
            }
            .encode_to_vec();
            assert_eq!(
                decode(&conversation(), &bytes).unwrap().messages[0].transport,
                expected
            );
        }
    }
    #[test]
    fn projects_text_and_sender_without_inventing_transport_or_status() {
        let decoded = decode(&conversation(), &page(record())).unwrap();
        assert_eq!(
            decoded.messages[0].text.as_deref(),
            Some("Synthetic content")
        );
        assert_eq!(decoded.messages[0].sender, conversation().participants[1]);
        assert_eq!(decoded.messages[0].sent_at, Some(1234000));
        assert_eq!(decoded.messages[0].transport, None);
        assert_eq!(format!("{decoded:?}"), "HistoryPage { redacted }");
        let mut sent = record();
        sent.status = Some(Status { code: 1 });
        assert!(
            decode(&conversation(), &page(sent)).unwrap().messages[0]
                .sender
                .is_self
        );
    }
    #[test]
    fn confirmed_incoming_deletion_preserves_identity_without_old_content() {
        for retained_body in [false, true] {
            let mut deleted = record();
            deleted.id = "deleted".into();
            deleted.status = Some(Status { code: 117 });
            deleted.kind = 4;
            if !retained_body {
                deleted.parts.clear();
            }
            deleted.reply = Some(ReplyReference {
                preview: None,
                original: "earlier".into(),
                mapping: None,
            });
            deleted.reactions.push(WireReaction {
                emoji: Some(WireEmoji {
                    value: "👍".into()
                }),
                actors: vec!["person".into()],
            });
            let page = Page {
                messages: vec![deleted.encode_to_vec(), record().encode_to_vec()],
                cursor: None,
            };
            let decoded = decode(&conversation(), &page.encode_to_vec()).unwrap();
            assert!(decoded.complete);
            assert_eq!(decoded.messages.len(), 2);
            let deleted = decoded
                .messages
                .iter()
                .find(|item| item.id.local_id == "deleted")
                .unwrap();
            assert!(deleted.deleted);
            assert_eq!(deleted.sender.local_id, "peer:person");
            assert_eq!(deleted.sent_at, Some(1234000));
            assert_eq!(deleted.transport, Some(TransportKind::Rcs));
            assert!(deleted.text.is_none());
            assert!(deleted.attachments.is_empty());
            assert!(deleted.reply_to.is_none());
            assert!(deleted.reactions.is_empty());
        }
        let mut unknown = record();
        unknown.parts.clear();
        unknown.status = Some(Status { code: 118 });
        let unknown = decode(&conversation(), &page(unknown)).unwrap();
        assert!(!unknown.complete);
        assert!(
            unknown.messages.is_empty(),
            "empty content alone does not attest deletion"
        );
    }
    #[test]
    fn binds_records_to_the_requested_thread_and_rejects_unsupported_content() {
        let mut wrong = record();
        wrong.conversation = "another".into();
        assert!(decode(&conversation(), &page(wrong)).is_err());
        let mut unsupported = record();
        unsupported.parts[0].content = None;
        let unsupported = decode(&conversation(), &page(unsupported)).unwrap();
        assert!(!unsupported.complete);
        assert!(unsupported.messages.is_empty());
    }
    #[test]
    fn preserves_media_metadata_without_download_or_staged_path() {
        let mut media = record();
        media.parts[0].content = Some(part::Content::Media(Media {
            kind: 3,
            name: "fixture.png".into(),
            mime: "image/png".into(),
            size: Some(321),
            blob: String::new(),
            key: Vec::new(),
            alternate_blob: String::new(),
            alternate_key: Vec::new(),
        }));
        let decoded = decode(&conversation(), &page(media)).unwrap();
        assert!(decoded.downloads.is_empty());
        assert_eq!(
            decoded.messages[0].attachments[0].mime.as_deref(),
            Some("image/png")
        );
        assert_eq!(decoded.messages[0].attachments[0].size_bytes, Some(321));
        assert_eq!(decoded.messages[0].attachments[0].staged_path, None);
    }

    #[test]
    fn keeps_native_download_reference_out_of_normalized_history() {
        let mut media = record();
        media.parts[0].content = Some(part::Content::Media(Media {
            kind: 3,
            name: "fixture.png".into(),
            mime: "image/png".into(),
            size: Some(321),
            blob: "private-blob-fixture".into(),
            key: vec![7; 32],
            alternate_blob: String::new(),
            alternate_key: Vec::new(),
        }));
        let decoded = decode(&conversation(), &page(media)).unwrap();
        assert_eq!(decoded.downloads.len(), 1);
        let normalized = serde_json::to_string(&decoded.messages).unwrap();
        assert!(!normalized.contains("private-blob-fixture"));
        assert!(!normalized.contains("key"));
        assert_eq!(decoded.messages[0].attachments[0].staged_path, None);
        assert_eq!(format!("{decoded:?}"), "HistoryPage { redacted }");
    }

    #[test]
    fn alternate_preview_never_becomes_full_attachment() {
        for (kind, alternate_key, expected) in [
            (3, vec![8; 31], 0),
            (3, vec![8; 32], 0),
            (8, vec![8; 32], 0),
        ] {
            let mut wire = record();
            wire.parts[0].content = Some(part::Content::Media(Media {
                kind,
                name: "fixture".into(),
                mime: String::new(),
                size: Some(321),
                blob: String::new(),
                key: vec![7; 32],
                alternate_blob: "alternate-blob".into(),
                alternate_key,
            }));
            let decoded = decode(&conversation(), &page(wire)).unwrap();
            assert_eq!(decoded.downloads.len(), expected);
            assert_eq!(decoded.messages[0].attachments[0].staged_path, None);
        }
    }

    #[test]
    fn original_reply_requires_exact_thread_message_and_part_without_preview_fallback() {
        let mut original = record();
        original.parts[0].content = Some(part::Content::Media(Media {
            kind: 3,
            blob: "original-reference".into(),
            name: "fixture.png".into(),
            size: Some(321),
            alternate_blob: "preview-reference".into(),
            key: vec![1; 32],
            alternate_key: vec![2; 32],
            mime: "image/png".into(),
        }));
        let encode = |wire: &WireMessage| {
            OriginalResponse {
                message: wire.encode_to_vec(),
            }
            .encode_to_vec()
        };
        let bytes = encode(&original);
        let download = original_download(&conversation(), "message", "part", &bytes).unwrap();
        assert!(download.matches_attachment("message", "part"));
        assert!(download.encrypted());
        for (message, part) in [("wrong", "part"), ("message", "wrong")] {
            assert!(original_download(&conversation(), message, part, &bytes).is_err());
        }
        original.conversation = "another-thread".into();
        assert!(original_download(&conversation(), "message", "part", &encode(&original)).is_err());
        original.conversation = "thread".into();
        if let Some(part::Content::Media(media)) = &mut original.parts[0].content {
            media.blob.clear();
        }
        assert!(original_download(&conversation(), "message", "part", &encode(&original)).is_err());
        assert!(original_download(&conversation(), "message", "part", &[]).is_err());
        assert!(
            original_download(&conversation(), "message", "part", &vec![0; 64 * 1024 + 1]).is_err()
        );
        let request =
            OriginalRequest::decode(original_request("message", "part").as_slice()).unwrap();
        assert_eq!(request.message, "message");
        assert_eq!(request.part, "part");
    }
    #[test]
    fn opaque_cursor_roundtrips_through_the_next_request_and_bounds_input() {
        let bytes = Page {
            messages: Vec::new(),
            cursor: Some(Cursor {
                id: "older".into(),
                timestamp: 7,
            }),
        }
        .encode_to_vec();
        let decoded = decode(&conversation(), &bytes).unwrap();
        let encoded = request(&conversation(), decoded.cursor_next.as_deref(), 25).unwrap();
        let next = Request::decode(encoded.as_slice()).unwrap();
        assert_eq!(next.cursor.as_ref().unwrap().id, "older");
        assert!(request(&conversation(), Some(&"A".repeat(2049)), 25).is_err());
        assert!(request(&conversation(), None, 0).is_err());
        assert!(request(&conversation(), None, 51).is_err());
    }
}
