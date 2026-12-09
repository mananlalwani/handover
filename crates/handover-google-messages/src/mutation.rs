//! Independently observed Gaia phone mutations, never inferred from HTTP acceptance.
use crate::{ProbeError, session::SessionError};
use handover_core::messaging::{MAX_EMOJI_CHARS, MAX_ID_LEN};
use prost::Message;
use zeroize::{Zeroize, Zeroizing};

fn invalid() -> ProbeError {
    ProbeError::SessionProtocol(SessionError::SendModel)
}
fn identifier(value: &str) -> Result<(), ProbeError> {
    if value.is_empty() || value.len() > MAX_ID_LEN || value.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(())
}
pub(crate) fn reaction(
    message: &str,
    emoji: &str,
    add: bool,
) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    identifier(message)?;
    if emoji.is_empty()
        || emoji.chars().count() > MAX_EMOJI_CHARS
        || emoji.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    // Unknown/custom emoji retain their string and use the observed custom enum.
    let kind = match emoji {
        "👍" => 1,
        "😍" => 2,
        "😂" => 3,
        "😮" => 4,
        "😢" => 5,
        "😠" => 6,
        "👎" => 7,
        "😡" => 10,
        "❤️" => 11,
        "😭" => 12,
        _ => 8,
    };
    Ok(Zeroizing::new(
        ReactionRequest {
            message: message.into(),
            reaction: Some(Emoji {
                value: emoji.into(),
                kind,
            }),
            action: if add { 1 } else { 2 },
        }
        .encode_to_vec(),
    ))
}
pub(crate) fn mark_read(
    conversation: &str,
    message: Option<&str>,
) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    identifier(conversation)?;
    if let Some(message) = message {
        identifier(message)?;
    }
    Ok(Zeroizing::new(
        MarkReadRequest {
            conversation: conversation.into(),
            message: message.map(str::to_owned),
        }
        .encode_to_vec(),
    ))
}
#[derive(Message)]
#[prost(skip_debug)]
struct MarkReadRequest {
    #[prost(string, tag = "2")]
    conversation: String,
    #[prost(string, optional, tag = "3")]
    message: Option<String>,
}
impl Drop for MarkReadRequest {
    fn drop(&mut self) {
        self.conversation.zeroize();
        self.message.zeroize();
    }
}

pub(crate) fn unpair(pairing: &str) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    uuid::Uuid::parse_str(pairing).map_err(|_| invalid())?;
    Ok(Zeroizing::new(
        UnpairRequest {
            pairing: pairing.into(),
        }
        .encode_to_vec(),
    ))
}
pub(crate) const UPDATE_CONVERSATION_DELETE: i32 = 1;
pub(crate) const UPDATE_CONVERSATION_UNARCHIVE: i32 = 3;
pub(crate) const UPDATE_CONVERSATION_ARCHIVE: i32 = 4;

pub(crate) fn update_conversation(
    conversation: &str,
    action_code: i32,
) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    identifier(conversation)?;
    if !matches!(
        action_code,
        UPDATE_CONVERSATION_DELETE | UPDATE_CONVERSATION_UNARCHIVE | UPDATE_CONVERSATION_ARCHIVE
    ) {
        return Err(invalid());
    }
    Ok(Zeroizing::new(
        UpdateConversationRequest {
            action_code,
            conversation: conversation.into(),
            conversation_ref: Some(crate::conversation::WireConversationIdRef {
                id: conversation.into(),
            }),
        }
        .encode_to_vec(),
    ))
}
pub(crate) fn delete_message(message: &str) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    identifier(message)?;
    Ok(Zeroizing::new(
        DeleteMessageRequest {
            message: message.into(),
        }
        .encode_to_vec(),
    ))
}
pub(crate) fn typing(conversation: &str, active: bool) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    identifier(conversation)?;
    Ok(Zeroizing::new(
        TypingEnvelope {
            payload: Some(TypingPayload {
                conversation: conversation.into(),
                active,
                conversation_ref: Some(crate::conversation::WireConversationIdRef {
                    id: conversation.into(),
                }),
            }),
        }
        .encode_to_vec(),
    ))
}
pub(crate) fn get_conversation(conversation: &str) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    identifier(conversation)?;
    Ok(Zeroizing::new(
        GetConversationRequest {
            conversation: conversation.into(),
            conversation_ref: Some(crate::conversation::WireConversationIdRef {
                id: conversation.into(),
            }),
        }
        .encode_to_vec(),
    ))
}
pub(crate) fn get_conversation_response(
    account: &str,
    bytes: &[u8],
) -> Result<Option<crate::conversation::ProjectedConversation>, ProbeError> {
    if bytes.len() > 64 * 1024 {
        return Err(invalid());
    }
    let response = GetConversationResponse::decode(bytes).map_err(|_| invalid())?;
    if response.conversation.is_empty() {
        return Ok(None);
    }
    crate::conversation::project(account, &response.conversation).map(Some)
}
pub(crate) fn open_conversation(
    addresses: &[String],
    rcs_group: bool,
) -> Result<Zeroizing<Vec<u8>>, ProbeError> {
    if addresses.is_empty() || addresses.len() > handover_core::messaging::MAX_PARTICIPANTS {
        return Err(invalid());
    }
    let mut destinations = Vec::with_capacity(addresses.len());
    for address in addresses {
        let trimmed = address.trim();
        if trimmed.is_empty()
            || trimmed.len() > handover_core::messaging::MAX_ID_LEN
            || trimmed.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        destinations.push(Destination {
            kind: 1,
            address: trimmed.to_owned(),
        });
    }
    Ok(Zeroizing::new(
        CreateConversationRequest {
            rcs_group: rcs_group && destinations.len() > 1,
            destinations,
        }
        .encode_to_vec(),
    ))
}
pub(crate) fn open_conversation_response(
    account: &str,
    bytes: &[u8],
) -> Result<Option<crate::conversation::ProjectedConversation>, ProbeError> {
    if bytes.len() > 64 * 1024 {
        return Err(invalid());
    }
    let response = CreateConversationResponse::decode(bytes).map_err(|_| invalid())?;
    if response.result != Some(1) || response.conversation.is_empty() {
        return Ok(None);
    }
    crate::conversation::project(account, &response.conversation).map(Some)
}
pub(crate) fn response(action: i32, bytes: &[u8]) -> Result<bool, ProbeError> {
    if bytes.len() > 4096 {
        return Err(invalid());
    }
    if action == 15 {
        let updated = UpdateConversationResponse::decode(bytes)
            .map_err(|_| invalid())?
            .success
            .unwrap_or(false);
        return Ok(updated);
    }
    if action == 23 {
        let deleted = DeleteMessageResponse::decode(bytes)
            .map_err(|_| invalid())?
            .success
            .unwrap_or(false);
        return Ok(deleted);
    }
    let result = ResultCode::decode(bytes)
        .map_err(|_| invalid())?
        .result
        .ok_or_else(invalid)?;
    match (action, result) {
        (38, 1) | (46, 1) => Ok(true),
        (38, 2) | (46, 0) => Ok(false),
        _ => Err(invalid()),
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct ReactionRequest {
    #[prost(string, tag = "1")]
    message: String,
    #[prost(message, optional, tag = "2")]
    reaction: Option<Emoji>,
    #[prost(int32, tag = "3")]
    action: i32,
}
impl Drop for ReactionRequest {
    fn drop(&mut self) {
        self.message.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct Emoji {
    #[prost(string, tag = "1")]
    value: String,
    #[prost(int32, tag = "2")]
    kind: i32,
}
impl Drop for Emoji {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct UnpairRequest {
    #[prost(string, tag = "1")]
    pairing: String,
}
impl Drop for UnpairRequest {
    fn drop(&mut self) {
        self.pairing.zeroize();
    }
}
#[derive(Message)]
struct ResultCode {
    #[prost(int32, optional, tag = "1")]
    result: Option<i32>,
}
#[derive(Message)]
#[prost(skip_debug)]
struct UpdateConversationRequest {
    #[prost(int32, tag = "2")]
    action_code: i32,
    #[prost(string, tag = "3")]
    conversation: String,
    #[prost(message, optional, tag = "6")]
    conversation_ref: Option<crate::conversation::WireConversationIdRef>,
}
impl Drop for UpdateConversationRequest {
    fn drop(&mut self) {
        self.conversation.zeroize();
    }
}
#[derive(Message)]
struct UpdateConversationResponse {
    #[prost(bool, optional, tag = "1")]
    success: Option<bool>,
}
#[derive(Message)]
#[prost(skip_debug)]
struct DeleteMessageRequest {
    #[prost(string, tag = "2")]
    message: String,
}
impl Drop for DeleteMessageRequest {
    fn drop(&mut self) {
        self.message.zeroize();
    }
}
#[derive(Message)]
struct DeleteMessageResponse {
    #[prost(bool, optional, tag = "2")]
    success: Option<bool>,
}
#[derive(Message)]
#[prost(skip_debug)]
struct TypingEnvelope {
    #[prost(message, optional, tag = "2")]
    payload: Option<TypingPayload>,
}
#[derive(Message)]
#[prost(skip_debug)]
struct TypingPayload {
    #[prost(string, tag = "1")]
    conversation: String,
    #[prost(bool, tag = "3")]
    active: bool,
    #[prost(message, optional, tag = "4")]
    conversation_ref: Option<crate::conversation::WireConversationIdRef>,
}
impl Drop for TypingPayload {
    fn drop(&mut self) {
        self.conversation.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct GetConversationRequest {
    #[prost(string, tag = "1")]
    conversation: String,
    #[prost(message, optional, tag = "2")]
    conversation_ref: Option<crate::conversation::WireConversationIdRef>,
}
impl Drop for GetConversationRequest {
    fn drop(&mut self) {
        self.conversation.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct GetConversationResponse {
    #[prost(bytes = "vec", tag = "1")]
    conversation: Vec<u8>,
}
impl Drop for GetConversationResponse {
    fn drop(&mut self) {
        self.conversation.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct Destination {
    #[prost(int32, tag = "1")]
    kind: i32,
    #[prost(string, tag = "2")]
    address: String,
}
impl Drop for Destination {
    fn drop(&mut self) {
        self.address.zeroize();
    }
}
#[derive(Message)]
#[prost(skip_debug)]
struct CreateConversationRequest {
    #[prost(message, repeated, tag = "2")]
    destinations: Vec<Destination>,
    #[prost(bool, tag = "4")]
    rcs_group: bool,
}
#[derive(Message)]
#[prost(skip_debug)]
struct CreateConversationResponse {
    #[prost(bytes = "vec", tag = "2")]
    conversation: Vec<u8>,
    #[prost(int32, optional, tag = "3")]
    result: Option<i32>,
}
impl Drop for CreateConversationResponse {
    fn drop(&mut self) {
        self.conversation.zeroize();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mark_read_uses_observed_conversation_and_message_fields() {
        assert_eq!(
            mark_read("thread", Some("msg")).unwrap().as_slice(),
            b"\x12\x06thread\x1a\x03msg"
        );
        assert_eq!(
            mark_read("thread", None).unwrap().as_slice(),
            b"\x12\x06thread"
        );
        assert!(mark_read("", Some("msg")).is_err());
        assert!(mark_read("thread", Some("\n")).is_err());
    }
    #[test]
    fn reaction_wire_fixture_and_rejection() {
        assert_eq!(
            reaction("m", "👍", true).unwrap().as_slice(),
            b"\x0a\x01m\x12\x08\x0a\x04\xf0\x9f\x91\x8d\x10\x01\x18\x01"
        );
        let remove =
            ReactionRequest::decode(reaction("m", "👍", false).unwrap().as_slice()).unwrap();
        assert_eq!(remove.action, 2);
        assert!(reaction("", "👍", true).is_err());
        assert!(reaction("m", "\n", true).is_err());
    }
    #[test]
    fn only_explicit_phone_results_establish_effect() {
        for action in [38, 46] {
            assert!(response(action, &[8, 1]).unwrap());
            assert!(response(action, &[]).is_err());
            assert!(response(action, &[8, 3]).is_err());
            assert!(response(action, &[8]).is_err());
        }
        assert!(!response(38, &[8, 2]).unwrap());
        assert!(!response(46, &[8, 0]).unwrap());
        assert!(unpair("source-not-a-pairing-attempt").is_err());
    }
    #[test]
    fn delete_typing_get_and_open_conversation_wire_codecs() {
        let del = delete_message("msg-1").unwrap();
        assert_eq!(
            DeleteMessageRequest::decode(del.as_slice())
                .unwrap()
                .message,
            "msg-1"
        );
        assert!(delete_message("").is_err());
        assert!(response(23, &[16, 1]).unwrap());
        assert!(!response(23, &[16, 0]).unwrap());
        assert!(!response(23, &[]).unwrap());

        let typ = typing("thread-1", true).unwrap();
        let env = TypingEnvelope::decode(typ.as_slice()).unwrap();
        let payload = env.payload.unwrap();
        assert_eq!(payload.conversation, "thread-1");
        assert!(payload.active);
        assert_eq!(payload.conversation_ref.as_ref().unwrap().id, "thread-1");
        assert!(typing("", true).is_err());

        let get = get_conversation("thread-1").unwrap();
        let get_req = GetConversationRequest::decode(get.as_slice()).unwrap();
        assert_eq!(get_req.conversation, "thread-1");
        assert_eq!(get_req.conversation_ref.as_ref().unwrap().id, "thread-1");
        assert!(get_conversation_response("acct", &[]).unwrap().is_none());

        let open = open_conversation(&["+15555550100".into()], true).unwrap();
        let open_req = CreateConversationRequest::decode(open.as_slice()).unwrap();
        assert_eq!(open_req.destinations.len(), 1);
        assert_eq!(open_req.destinations[0].kind, 1);
        assert_eq!(open_req.destinations[0].address, "+15555550100");
        assert!(!open_req.rcs_group);
        let group_rcs =
            open_conversation(&["+15555550100".into(), "+15555550101".into()], true).unwrap();
        assert!(
            CreateConversationRequest::decode(group_rcs.as_slice())
                .unwrap()
                .rcs_group
        );
        let group_mms =
            open_conversation(&["+15555550100".into(), "+15555550101".into()], false).unwrap();
        assert!(
            !CreateConversationRequest::decode(group_mms.as_slice())
                .unwrap()
                .rcs_group
        );
        assert!(open_conversation(&[], false).is_err());
        assert!(open_conversation(&["\n".into()], false).is_err());
        assert!(
            open_conversation_response("acct", &[24, 2])
                .unwrap()
                .is_none()
        );

        let archive = update_conversation("thread-1", UPDATE_CONVERSATION_ARCHIVE).unwrap();
        let req = UpdateConversationRequest::decode(archive.as_slice()).unwrap();
        assert_eq!(req.action_code, 4);
        assert_eq!(req.conversation, "thread-1");
        assert_eq!(req.conversation_ref.as_ref().unwrap().id, "thread-1");
        assert!(update_conversation("thread-1", UPDATE_CONVERSATION_UNARCHIVE).is_ok());
        assert!(update_conversation("thread-1", UPDATE_CONVERSATION_DELETE).is_ok());
        // Unverified sub-action codes must be rejected fail-closed.
        assert!(update_conversation("thread-1", 5).is_err());
        assert!(update_conversation("thread-1", 6).is_err());
        assert!(update_conversation("", UPDATE_CONVERSATION_ARCHIVE).is_err());
        assert!(response(15, &[8, 1]).unwrap());
        assert!(!response(15, &[8, 0]).unwrap());
        assert!(!response(15, &[]).unwrap());
    }
}
