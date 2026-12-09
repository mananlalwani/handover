//! One receive owner with bounded reads and publication-before-ACK for pushes.
use super::*;
use handover_core::messaging::Conversation;
use tokio::sync::{mpsc, oneshot};

pub enum LiveCommand {
    FetchMessage {
        conversation: Box<Conversation>,
        message: String,
        fetch_id: u64,
    },
    MarkRead {
        conversation: String,
        message: Option<String>,
    },
    SendingCapability,
    React {
        conversation: String,
        message: String,
        emoji: Zeroizing<String>,
        add: bool,
        result: oneshot::Sender<bool>,
    },
    DeleteMessage {
        conversation: String,
        message: String,
        result: oneshot::Sender<bool>,
    },
    ArchiveConversation {
        conversation: String,
        archived: bool,
        result: oneshot::Sender<bool>,
    },
    DeleteConversation {
        conversation: String,
        result: oneshot::Sender<bool>,
    },
    Typing {
        conversation: String,
    },
    OpenConversation {
        addresses: Vec<String>,
        result: oneshot::Sender<bool>,
    },
    Unpair {
        result: oneshot::Sender<bool>,
    },
    SendText {
        request_id: String,
        conversation: String,
        text: Zeroizing<String>,
        reply_to: Option<String>,
        accepted: oneshot::Receiver<()>,
    },
    SendMedia {
        request_id: String,
        conversation: String,
        paths: Vec<Zeroizing<String>>,
        caption: Option<Zeroizing<String>>,
        accepted: oneshot::Receiver<()>,
    },
    Conversations,
    History {
        conversation: Box<Conversation>,
        cursor: Option<Zeroizing<String>>,
        limit: u32,
        fetch_id: Option<u64>,
    },
}
pub enum LiveEvent {
    MessageLookup {
        conversation: String,
        message: Option<Box<handover_core::Message>>,
        fetch_id: u64,
    },
    Read {
        conversation: String,
        last_read_message: Option<String>,
        unread: bool,
    },
    Diagnostic(crate::contract::HelperDiagnostic),
    Typing {
        conversation: String,
        participants: Vec<String>,
    },
    HistoryUnavailable {
        fetch_id: Option<u64>,
    },
    SendResult {
        request_id: String,
        conversation: String,
        message: Option<String>,
        status: &'static str,
    },
    Online,
    Conversations(Vec<Conversation>),
    ConversationUpdates(Vec<Conversation>),
    ConversationRemoved(String),
    History {
        conversation: String,
        fetch_id: Option<u64>,
        page: crate::history::HistoryPage,
    },
    Messages {
        records: Vec<handover_core::messaging::Message>,
        statuses: Vec<(handover_core::messaging::MessageId, &'static str)>,
        correlations: Vec<(String, handover_core::messaging::MessageId)>,
    },
}
/// The consumer confirms publication before a processed push is acknowledged.
pub struct LiveOutput {
    pub event: LiveEvent,
    pub accepted: oneshot::Sender<()>,
}
impl fmt::Debug for LiveOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LiveOutput { redacted }")
    }
}
async fn publish(events: &mpsc::Sender<LiveOutput>, event: LiveEvent) -> Result<(), ProbeError> {
    let (accepted, processed) = oneshot::channel();
    events
        .try_send(LiveOutput { event, accepted })
        .map_err(|_| ProbeError::NativeError)?;
    tokio::time::timeout(Duration::from_secs(30), processed)
        .await
        .map_err(|_| ProbeError::Timeout)?
        .map_err(|_| ProbeError::NativeError)
}
fn media_failure(error: crate::media::MediaError) -> &'static str {
    use crate::media::MediaError;
    match error {
        MediaError::InvalidFile | MediaError::Empty => "failed:rejected",
        MediaError::TooLarge => "failed:too_large",
        MediaError::Authentication
        | MediaError::Randomness
        | MediaError::EncryptionKeyUnavailable => "failed:encryption",
        _ => "failed:transport",
    }
}
#[derive(Default)]
struct LiveState {
    known: Vec<Conversation>,
    online: bool,
    can_send: bool,
}

impl LiveState {
    fn apply_capabilities(&self, records: &mut [Conversation]) {
        use handover_core::messaging::{MessagingCapability as Capability, TransportKind};
        for record in records {
            for capability in [
                Capability::Text,
                Capability::Media,
                Capability::Replies,
                Capability::Reactions,
                Capability::ReadReceipts,
                Capability::TypingSend,
                Capability::MessageDeleteOwn,
                Capability::ConversationDelete,
            ] {
                record.capabilities.remove(&capability);
            }
            if self.can_send {
                record.capabilities.extend([
                    Capability::Text,
                    Capability::Media,
                    Capability::ReadReceipts,
                    Capability::MessageDeleteOwn,
                    Capability::ConversationDelete,
                ]);
                if record.transport == TransportKind::Rcs {
                    record.capabilities.extend([
                        Capability::Replies,
                        Capability::Reactions,
                        Capability::TypingSend,
                    ]);
                }
            }
        }
    }

    fn conversations(
        &mut self,
        records: &mut [Conversation],
        replace: bool,
    ) -> Result<(), ProbeError> {
        self.apply_capabilities(records);
        let mut known = if replace {
            Vec::new()
        } else {
            self.known.clone()
        };
        merge(&mut known, records)?;
        self.known = known;
        Ok(())
    }

    fn sending_capability(&mut self, allowed: bool) {
        self.can_send = allowed;
        let mut records = std::mem::take(&mut self.known);
        self.apply_capabilities(&mut records);
        self.known = records;
    }
}

fn merge(known: &mut Vec<Conversation>, records: &[Conversation]) -> Result<(), ProbeError> {
    for record in records {
        if let Some(previous) = known.iter_mut().find(|previous| previous.id == record.id) {
            *previous = record.clone();
        } else {
            if known.len() >= 10_000 {
                return Err(ProbeError::SessionProtocol(SessionError::PaginationLimit));
            }
            known.push(record.clone());
        }
    }
    let mut size = 0usize;
    for record in known {
        size += serde_json::to_vec(record)
            .map_err(|_| ProbeError::NativeError)?
            .len();
        if size > 16 * 1024 * 1024 {
            return Err(ProbeError::SessionProtocol(SessionError::PaginationLimit));
        }
    }
    Ok(())
}
impl RecoveredSession {
    async fn sending_capability(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        correlation: &std::sync::Mutex<(Zeroizing<String>, i32)>,
        replies: &mut mpsc::Receiver<crate::receive::session_reply::SessionReply>,
    ) -> Result<bool, ProbeError> {
        let id = Uuid::new_v4().to_string();
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(id.clone()), 31);
        let request = self.build_request(&id, 31, &[], 2, Some(86_400_000_000))?;
        self.post_request(http, endpoint, &request).await?;
        let reply = replies.recv().await.ok_or(ProbeError::ReceiveFailed)?;
        let plain = self
            .pairing
            .pairing
            .decrypt_payload(&reply.ciphertext)
            .map_err(|_| ProbeError::SessionProtocol(SessionError::UpdateAuthentication))?;
        let allowed = crate::send::capability(plain.as_bytes())?;
        self.acknowledge(http, endpoint, reply.message_id).await?;
        Ok(allowed)
    }
    async fn send_on_stream(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        payload: &[u8],
        correlation: &std::sync::Mutex<(Zeroizing<String>, i32)>,
        replies: &mut mpsc::Receiver<crate::receive::session_reply::SessionReply>,
    ) -> Result<(crate::send::Reply, Zeroizing<String>), ProbeError> {
        let id = Uuid::new_v4().to_string();
        *correlation.lock().map_err(|_| ProbeError::NativeError)? = (Zeroizing::new(id.clone()), 3);
        let request = self.build_request(&id, 3, payload, 2, Some(60_000_000))?;
        self.post_request(http, endpoint, &request).await?;
        let reply = replies.recv().await.ok_or(ProbeError::ReceiveFailed)?;
        let plain = self
            .pairing
            .pairing
            .decrypt_payload(&reply.ciphertext)
            .map_err(|_| ProbeError::SessionProtocol(SessionError::UpdateAuthentication))?;
        Ok((crate::send::reply(plain.as_bytes())?, reply.message_id))
    }
    async fn mutation_on_stream(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        action: i32,
        payload: &[u8],
        correlation: &std::sync::Mutex<(Zeroizing<String>, i32)>,
        replies: &mut mpsc::Receiver<crate::receive::session_reply::SessionReply>,
    ) -> Result<(bool, Zeroizing<String>), ProbeError> {
        let id = Uuid::new_v4().to_string();
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(id.clone()), action);
        let request = self.build_request(&id, action, payload, 2, Some(20_000_000))?;
        self.post_request(http, endpoint, &request).await?;
        let reply = replies.recv().await.ok_or(ProbeError::ReceiveFailed)?;
        let plain = self
            .pairing
            .pairing
            .decrypt_payload(&reply.ciphertext)
            .map_err(|_| ProbeError::SessionProtocol(SessionError::UpdateAuthentication))?;
        let result = crate::mutation::response(action, plain.as_bytes())?;
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(String::new()), 0);
        Ok((result, reply.message_id))
    }
    async fn message_on_stream(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        conversation: &Conversation,
        message: &str,
        correlation: &std::sync::Mutex<(Zeroizing<String>, i32)>,
        replies: &mut mpsc::Receiver<crate::receive::session_reply::SessionReply>,
    ) -> Result<(Option<handover_core::Message>, Zeroizing<String>), ProbeError> {
        if conversation.id.account_id.as_str() != self.account_id()
            || message.is_empty()
            || message.len() > handover_core::messaging::MAX_ID_LEN
            || message.chars().any(char::is_control)
        {
            return Err(ProbeError::UnexpectedResponse);
        }
        let id = Uuid::new_v4().to_string();
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(id.clone()), 36);
        // The observed original-message request omits its optional part field.
        let payload = crate::history::original_request(message, "");
        let request = self.build_request(&id, 36, &payload, 2, Some(20_000_000))?;
        self.post_request(http, endpoint, &request).await?;
        let reply = replies.recv().await.ok_or(ProbeError::ReceiveFailed)?;
        let mut message = if reply.ciphertext.is_empty() {
            None
        } else {
            let plain = self
                .pairing
                .pairing
                .decrypt_payload(&reply.ciphertext)
                .map_err(|_| ProbeError::SessionProtocol(SessionError::UpdateAuthentication))?;
            crate::history::original_message(conversation, message, plain.as_bytes())?
        };
        if let Some(message) = &mut message {
            self.actors
                .lock()
                .map_err(|_| ProbeError::NativeError)?
                .normalize(conversation, std::slice::from_mut(message));
        }
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(String::new()), 0);
        Ok((message, reply.message_id))
    }
    async fn mark_read_on_stream(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        conversation: &str,
        message: Option<&str>,
        correlation: &std::sync::Mutex<(Zeroizing<String>, i32)>,
        replies: &mut mpsc::Receiver<crate::receive::session_reply::SessionReply>,
    ) -> Result<(), ProbeError> {
        let id = Uuid::new_v4().to_string();
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(id.clone()), 10);
        let payload = crate::mutation::mark_read(conversation, message)?;
        let request = self.build_request(&id, 10, &payload, 2, Some(20_000_000))?;
        self.post_request(http, endpoint, &request).await?;
        let reply = replies.recv().await.ok_or(ProbeError::ReceiveFailed)?;
        if !reply.ciphertext.is_empty() {
            let plain = self
                .pairing
                .pairing
                .decrypt_payload(&reply.ciphertext)
                .map_err(|_| ProbeError::SessionProtocol(SessionError::UpdateAuthentication))?;
            if plain.as_bytes().len() > 4096 {
                return Err(ProbeError::UnexpectedResponse);
            }
        }
        // The web client awaits this response without interpreting a success
        // field. Only the subsequent inventory attests the unread state.
        self.acknowledge(http, endpoint, reply.message_id).await?;
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(String::new()), 0);
        Ok(())
    }
    async fn fetch_conversation_on_stream(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        conversation: &str,
        correlation: &std::sync::Mutex<(Zeroizing<String>, i32)>,
        replies: &mut mpsc::Receiver<crate::receive::session_reply::SessionReply>,
    ) -> Result<(Option<Conversation>, Zeroizing<String>), ProbeError> {
        let id = Uuid::new_v4().to_string();
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(id.clone()), 43);
        let payload = crate::mutation::get_conversation(conversation)?;
        let request = self.build_request(&id, 43, &payload, 2, Some(20_000_000))?;
        self.post_request(http, endpoint, &request).await?;
        let reply = replies.recv().await.ok_or(ProbeError::ReceiveFailed)?;
        let plain = self
            .pairing
            .pairing
            .decrypt_payload(&reply.ciphertext)
            .map_err(|_| ProbeError::SessionProtocol(SessionError::UpdateAuthentication))?;
        let projected =
            crate::mutation::get_conversation_response(self.account_id(), plain.as_bytes())?;
        let record = if let Some((record, actors)) = projected {
            self.actors
                .lock()
                .map_err(|_| ProbeError::NativeError)?
                .remember(record.id.clone(), actors);
            Some(record)
        } else {
            None
        };
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(String::new()), 0);
        Ok((record, reply.message_id))
    }
    async fn typing_on_stream(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        conversation: &str,
        correlation: &std::sync::Mutex<(Zeroizing<String>, i32)>,
        replies: &mut mpsc::Receiver<crate::receive::session_reply::SessionReply>,
    ) -> Result<(), ProbeError> {
        let id = Uuid::new_v4().to_string();
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(id.clone()), 12);
        let payload = crate::mutation::typing(conversation, true)?;
        let request = self.build_request(&id, 12, &payload, 2, Some(10_000_000))?;
        self.post_request(http, endpoint, &request).await?;
        let reply = replies.recv().await.ok_or(ProbeError::ReceiveFailed)?;
        self.acknowledge(http, endpoint, reply.message_id).await?;
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(String::new()), 0);
        Ok(())
    }
    async fn open_conversation_on_stream(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        addresses: &[String],
        rcs_group: bool,
        correlation: &std::sync::Mutex<(Zeroizing<String>, i32)>,
        replies: &mut mpsc::Receiver<crate::receive::session_reply::SessionReply>,
    ) -> Result<(Option<Conversation>, Zeroizing<String>), ProbeError> {
        let id = Uuid::new_v4().to_string();
        *correlation.lock().map_err(|_| ProbeError::NativeError)? = (Zeroizing::new(id.clone()), 9);
        let payload = crate::mutation::open_conversation(addresses, rcs_group)?;
        let request = self.build_request(&id, 9, &payload, 2, Some(20_000_000))?;
        self.post_request(http, endpoint, &request).await?;
        let reply = replies.recv().await.ok_or(ProbeError::ReceiveFailed)?;
        let plain = self
            .pairing
            .pairing
            .decrypt_payload(&reply.ciphertext)
            .map_err(|_| ProbeError::SessionProtocol(SessionError::UpdateAuthentication))?;
        let projected =
            crate::mutation::open_conversation_response(self.account_id(), plain.as_bytes())?;
        let record = if let Some((record, actors)) = projected {
            self.actors
                .lock()
                .map_err(|_| ProbeError::NativeError)?
                .remember(record.id.clone(), actors);
            Some(record)
        } else {
            None
        };
        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
            (Zeroizing::new(String::new()), 0);
        Ok((record, reply.message_id))
    }
    pub async fn run_live(
        &self,
        commands: mpsc::Receiver<LiveCommand>,
        events: mpsc::Sender<LiveOutput>,
    ) -> Result<(), ProbeError> {
        let main = self.run_live_at(
            &self.proof.endpoint,
            crate::client(true)?,
            crate::streaming_client()?,
            commands,
            events.clone(),
            None,
        );
        let rcs = self
            .rcs
            .run(&self.proof, self.pairing.registration.device_id(), events);
        tokio::pin!(main, rcs);
        tokio::select! {
            result = &mut main => result,
            _ = &mut rcs => main.await,
        }
    }
    pub(crate) async fn run_live_at(
        &self,
        endpoint: &str,
        short: reqwest::Client,
        stream: reqwest::Client,
        mut commands: mpsc::Receiver<LiveCommand>,
        events: mpsc::Sender<LiveOutput>,
        renewal_after: Option<Duration>,
    ) -> Result<(), ProbeError> {
        let sources = Zeroizing::new(
            crate::query_response(
                &short,
                &format!("{endpoint}{}", crate::SIGN_IN_PATH),
                self.proof.validate_pairing()?,
                &self.pairing.registration.lookup_request(),
                false,
            )
            .await?,
        );
        let sources = crate::sources::RegisteredSources::from_lookup_response(&sources)?;
        if !sources.contains_registration(&self.pairing.registration) {
            return Err(ProbeError::RegistrationAccountMismatch);
        }
        if !sources.contains_paired_phone(self.pairing.pairing.peer()) {
            return Err(ProbeError::NoEligiblePhone);
        }
        let request = self
            .pairing
            .registration
            .prepare_receive()
            .map_err(|_| ProbeError::SessionExpired)?;
        let activation = self.prepare_activation()?;
        let correlation = std::sync::Mutex::new((Zeroizing::new(String::new()), 0));
        let session_id = self.session_id.to_string();
        let (reply_tx, mut reply_rx) = mpsc::channel(1);
        // Startup needs its participant inventory before it can project pushes.
        // Allow a bounded inbox burst while that read is in flight; overflow
        // still leaves updates unacknowledged and restarts with backoff.
        let (push_tx, mut push_rx) = mpsc::channel(16);
        let (ready_tx, ready_rx) = oneshot::channel();
        let receive_url = format!("{endpoint}{}", crate::RECEIVE_MESSAGES_PATH);
        let receive = crate::receive_stream_when_ready(
            &stream,
            &receive_url,
            self.proof.validate_messaging()?,
            &request,
            |event| {
                if let crate::receive::ReceiveEvent::Record(record) = event {
                    let pending = correlation
                        .lock()
                        .map_err(|_| crate::receive::ReceiveError::TooLarge)?;
                    if let Some(reply) =
                        record.session_reply(&pending.0, pending.1, self.pairing.pairing.peer())?
                    {
                        reply_tx
                            .try_send(reply)
                            .map_err(|_| crate::receive::ReceiveError::Backpressure)?;
                    } else if let Some(push) =
                        record.session_reply(&session_id, 16, self.pairing.pairing.peer())?
                    {
                        push_tx
                            .try_send(push)
                            .map_err(|_| crate::receive::ReceiveError::Backpressure)?;
                    }
                }
                Ok(())
            },
            || {
                let _ = ready_tx.send(());
            },
        );
        tokio::pin!(receive);
        let startup = async {
            ready_rx.await.map_err(|_| ProbeError::ReceiveFailed)?;
            self.post_request(&short, endpoint, &activation).await
        };
        tokio::select! {
            result = &mut receive => { result?; return Err(ProbeError::ReceiveFailed); }
            result = tokio::time::timeout(Duration::from_secs(30), startup) => { result.map_err(|_| ProbeError::Timeout)??; }
        }
        let lifetime = self
            .pairing
            .registration
            .remaining_lifetime()
            .map_err(|_| ProbeError::SessionExpired)?;
        let expiry = tokio::time::sleep(lifetime);
        tokio::pin!(expiry);
        let renewal = tokio::time::sleep(renewal_after.unwrap_or_else(|| renewal_delay(lifetime)));
        tokio::pin!(renewal);
        let mut state = LiveState::default();
        let mut pending = Some(LiveCommand::Conversations);
        loop {
            // Let the current request and its publication finish before rotating
            // receive ownership. Never cancel or replay an active send to renew.
            if pending.is_none() && renewal.is_elapsed() {
                match commands.try_recv() {
                    Ok(command) => pending = Some(command),
                    Err(mpsc::error::TryRecvError::Empty) => {
                        return Err(ProbeError::RegistrationRenewalDue);
                    }
                    Err(mpsc::error::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if let Some(command) = pending.take() {
                if matches!(
                    &command,
                    LiveCommand::React { .. }
                        | LiveCommand::DeleteMessage { .. }
                        | LiveCommand::ArchiveConversation { .. }
                        | LiveCommand::DeleteConversation { .. }
                        | LiveCommand::Unpair { .. }
                ) {
                    let mut removed_conversation = None;
                    let (action, payload, result) = match command {
                        LiveCommand::React {
                            conversation,
                            message,
                            emoji,
                            add,
                            result,
                        } => {
                            if result.is_closed()
                                || !state.online
                                || !state.can_send
                                || !state.known.iter().any(|model| {
                                    model.id.local_id == conversation
                                        && model.transport
                                            == handover_core::messaging::TransportKind::Rcs
                                })
                            {
                                let _ = result.send(false);
                                continue;
                            }
                            (
                                38,
                                crate::mutation::reaction(&message, &emoji, add)?,
                                result,
                            )
                        }
                        LiveCommand::DeleteMessage {
                            conversation,
                            message,
                            result,
                        } => {
                            if result.is_closed()
                                || !state.online
                                || !state.can_send
                                || !state
                                    .known
                                    .iter()
                                    .any(|model| model.id.local_id == conversation)
                            {
                                let _ = result.send(false);
                                continue;
                            }
                            (23, crate::mutation::delete_message(&message)?, result)
                        }
                        LiveCommand::ArchiveConversation {
                            conversation,
                            archived,
                            result,
                        } => {
                            if result.is_closed()
                                || !state.online
                                || !state.can_send
                                || !state
                                    .known
                                    .iter()
                                    .any(|model| model.id.local_id == conversation)
                            {
                                let _ = result.send(false);
                                continue;
                            }
                            let code = if archived {
                                crate::mutation::UPDATE_CONVERSATION_ARCHIVE
                            } else {
                                crate::mutation::UPDATE_CONVERSATION_UNARCHIVE
                            };
                            (
                                15,
                                crate::mutation::update_conversation(&conversation, code)?,
                                result,
                            )
                        }
                        LiveCommand::DeleteConversation {
                            conversation,
                            result,
                        } => {
                            if result.is_closed()
                                || !state.online
                                || !state.can_send
                                || !state
                                    .known
                                    .iter()
                                    .any(|model| model.id.local_id == conversation)
                            {
                                let _ = result.send(false);
                                continue;
                            }
                            let payload = crate::mutation::update_conversation(
                                &conversation,
                                crate::mutation::UPDATE_CONVERSATION_DELETE,
                            )?;
                            removed_conversation = Some(conversation);
                            (15, payload, result)
                        }
                        LiveCommand::Unpair { result } => {
                            if result.is_closed() || !state.online {
                                let _ = result.send(false);
                                continue;
                            }
                            (
                                46,
                                crate::mutation::unpair(self.pairing.pairing.pairing_id())?,
                                result,
                            )
                        }
                        _ => unreachable!(),
                    };
                    let mutation = tokio::time::timeout(
                        Duration::from_secs(20),
                        self.mutation_on_stream(
                            &short,
                            endpoint,
                            action,
                            &payload,
                            &correlation,
                            &mut reply_rx,
                        ),
                    );
                    tokio::pin!(mutation);
                    let (confirmed, inbox_id) = loop {
                        tokio::select! {
                            receive_result = &mut receive => { receive_result?; return Err(ProbeError::ReceiveFailed); }
                            _ = &mut expiry => return Err(ProbeError::SessionExpired),
                            outcome = &mut mutation => break outcome.map_err(|_| ProbeError::Timeout)??,
                            push = push_rx.recv() => self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?,
                        }
                    };
                    if confirmed && let Some(conversation) = removed_conversation {
                        state
                            .known
                            .retain(|model| model.id.local_id != conversation);
                        self.rcs.conversations(&state.known);
                        publish(&events, LiveEvent::ConversationRemoved(conversation)).await?;
                    }
                    // A later ACK failure cannot erase an attested phone result.
                    let _ = result.send(confirmed);
                    self.acknowledge(&short, endpoint, inbox_id).await?;
                    continue;
                }
                if matches!(
                    &command,
                    LiveCommand::SendText { .. } | LiveCommand::SendMedia { .. }
                ) {
                    let (request_id, conversation, text, reply_to, media, accepted) = match command
                    {
                        LiveCommand::SendText {
                            request_id,
                            conversation,
                            text,
                            reply_to,
                            accepted,
                        } => (
                            request_id,
                            conversation,
                            Some(text),
                            reply_to,
                            None,
                            accepted,
                        ),
                        LiveCommand::SendMedia {
                            request_id,
                            conversation,
                            paths,
                            caption,
                            accepted,
                        } => (
                            request_id,
                            conversation,
                            None,
                            None,
                            Some((paths, caption)),
                            accepted,
                        ),
                        _ => unreachable!(),
                    };
                    accepted.await.map_err(|_| ProbeError::NativeError)?;
                    if !state.online
                        || !state.can_send
                        || !state
                            .known
                            .iter()
                            .any(|model| model.id.local_id == conversation)
                    {
                        publish(
                            &events,
                            LiveEvent::SendResult {
                                request_id,
                                conversation,
                                message: None,
                                status: "failed:rejected",
                            },
                        )
                        .await?;
                        continue;
                    }
                    let temporary = crate::send::temporary(&request_id).to_string();
                    let payload = if let Some(text) = text {
                        crate::send::request(&conversation, &text, &temporary, reply_to.as_deref())?
                    } else {
                        let (paths, caption) = media.ok_or(ProbeError::NativeError)?;
                        let caption = caption.as_deref().map(String::as_str);
                        if crate::send::validate_media(&conversation, caption).is_err() {
                            publish(
                                &events,
                                LiveEvent::SendResult {
                                    request_id,
                                    conversation,
                                    message: None,
                                    status: "failed:rejected",
                                },
                            )
                            .await?;
                            continue;
                        }
                        // Uploading alone cannot send a phone message. Failures
                        // here have a known outcome and are never retried.
                        let mut uploads = Vec::new();
                        let mut failure = None;
                        for path in paths {
                            let upload = tokio::time::timeout(
                                Duration::from_secs(60),
                                crate::media::upload_staged(&self.pairing.registration, path),
                            );
                            tokio::pin!(upload);
                            let uploaded = loop {
                                tokio::select! {
                                    result = &mut receive => { result?; return Err(ProbeError::ReceiveFailed); }
                                    _ = &mut expiry => return Err(ProbeError::SessionExpired),
                                    result = &mut upload => break result.unwrap_or(Err(crate::media::MediaError::Network)),
                                    push = push_rx.recv() => self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?,
                                }
                            };
                            match uploaded {
                                Ok(uploaded) => uploads.push(uploaded),
                                Err(error) => {
                                    failure = Some(error);
                                    break;
                                }
                            }
                        }
                        if let Some(error) = failure {
                            publish(
                                &events,
                                LiveEvent::SendResult {
                                    request_id,
                                    conversation,
                                    message: None,
                                    status: media_failure(error),
                                },
                            )
                            .await?;
                            continue;
                        }
                        crate::send::media_batch_request(
                            &conversation,
                            &uploads,
                            caption,
                            &temporary,
                        )?
                    };
                    let send = tokio::time::timeout(
                        Duration::from_secs(60),
                        self.send_on_stream(
                            &short,
                            endpoint,
                            &payload,
                            &correlation,
                            &mut reply_rx,
                        ),
                    );
                    tokio::pin!(send);
                    let (reply, inbox_id) = loop {
                        tokio::select! {
                            result = &mut receive => { result?; return Err(ProbeError::ReceiveFailed); }
                            _ = &mut expiry => return Err(ProbeError::SessionExpired),
                            result = &mut send => break result.map_err(|_| ProbeError::Timeout)??,
                            push = push_rx.recv() => self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?,
                        }
                    };
                    let (message, status) = match reply {
                        crate::send::Reply::Accepted(id) => (id, "accepted"),
                        crate::send::Reply::Rejected => (None, "failed:rejected"),
                    };
                    publish(
                        &events,
                        LiveEvent::SendResult {
                            request_id,
                            conversation,
                            message,
                            status,
                        },
                    )
                    .await?;
                    self.acknowledge(&short, endpoint, inbox_id).await?;
                    *correlation.lock().map_err(|_| ProbeError::NativeError)? =
                        (Zeroizing::new(String::new()), 0);
                    continue;
                }
                if let LiveCommand::FetchMessage {
                    conversation,
                    message,
                    fetch_id,
                } = command
                {
                    let result = {
                        let lookup = tokio::time::timeout(
                            Duration::from_secs(25),
                            self.message_on_stream(
                                &short,
                                endpoint,
                                &conversation,
                                &message,
                                &correlation,
                                &mut reply_rx,
                            ),
                        );
                        tokio::pin!(lookup);
                        loop {
                            tokio::select! {
                                result = &mut receive => { result?; return Err(ProbeError::ReceiveFailed); }
                                _ = &mut expiry => return Err(ProbeError::SessionExpired),
                                result = &mut lookup => break result,
                                push = push_rx.recv() => self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?,
                            }
                        }
                    };
                    match result {
                        Ok(Ok((message, inbox))) => {
                            publish(
                                &events,
                                LiveEvent::MessageLookup {
                                    conversation: conversation.id.local_id.clone(),
                                    message: message.map(Box::new),
                                    fetch_id,
                                },
                            )
                            .await?;
                            self.acknowledge(&short, endpoint, inbox).await?;
                        }
                        Ok(Err(ProbeError::SessionProtocol(
                            SessionError::UnsupportedHistoryContent,
                        )))
                        | Err(_) => {
                            publish(
                                &events,
                                LiveEvent::HistoryUnavailable {
                                    fetch_id: Some(fetch_id),
                                },
                            )
                            .await?;
                            *correlation.lock().map_err(|_| ProbeError::NativeError)? =
                                (Zeroizing::new(String::new()), 0);
                            while reply_rx.try_recv().is_ok() {}
                        }
                        Ok(Err(error)) => return Err(error),
                    }
                    continue;
                }
                if let LiveCommand::Typing { conversation } = command {
                    if state.online
                        && state.can_send
                        && state.known.iter().any(|model| {
                            model.id.local_id == conversation
                                && model.transport == handover_core::messaging::TransportKind::Rcs
                        })
                    {
                        let outcome = {
                            let typing = tokio::time::timeout(
                                Duration::from_secs(10),
                                self.typing_on_stream(
                                    &short,
                                    endpoint,
                                    &conversation,
                                    &correlation,
                                    &mut reply_rx,
                                ),
                            );
                            tokio::pin!(typing);
                            loop {
                                tokio::select! {
                                    receive_result = &mut receive => { receive_result?; return Err(ProbeError::ReceiveFailed); }
                                    _ = &mut expiry => return Err(ProbeError::SessionExpired),
                                    outcome = &mut typing => break outcome,
                                    push = push_rx.recv() => self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?,
                                }
                            }
                        };
                        if outcome.is_err() {
                            *correlation.lock().map_err(|_| ProbeError::NativeError)? =
                                (Zeroizing::new(String::new()), 0);
                            while reply_rx.try_recv().is_ok() {}
                        }
                    }
                    continue;
                }
                if let LiveCommand::OpenConversation { addresses, result } = command {
                    if result.is_closed() || !state.online || !state.can_send {
                        let _ = result.send(false);
                        continue;
                    }
                    // For group chats, try RCS first; fall back to MMS only if
                    // the phone explicitly rejects RCS group creation.
                    let attempts: &[bool] = if addresses.len() > 1 {
                        &[true, false]
                    } else {
                        &[false]
                    };
                    let mut final_outcome = None;
                    for &rcs_group in attempts {
                        let outcome = {
                            let open = tokio::time::timeout(
                                Duration::from_secs(20),
                                self.open_conversation_on_stream(
                                    &short,
                                    endpoint,
                                    &addresses,
                                    rcs_group,
                                    &correlation,
                                    &mut reply_rx,
                                ),
                            );
                            tokio::pin!(open);
                            loop {
                                tokio::select! {
                                    receive_result = &mut receive => { receive_result?; return Err(ProbeError::ReceiveFailed); }
                                    _ = &mut expiry => return Err(ProbeError::SessionExpired),
                                    outcome = &mut open => break outcome,
                                    push = push_rx.recv() => self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?,
                                }
                            }
                        };
                        match outcome {
                            Ok(Ok((None, inbox_id))) if rcs_group => {
                                self.acknowledge(&short, endpoint, inbox_id).await?;
                                continue;
                            }
                            other => {
                                final_outcome = Some(other);
                                break;
                            }
                        }
                    }
                    match final_outcome {
                        Some(Ok(Ok((Some(record), inbox_id)))) => {
                            let mut records = vec![record];
                            state.conversations(&mut records, false)?;
                            self.rcs.conversations(&state.known);
                            publish(&events, LiveEvent::ConversationUpdates(records)).await?;
                            let _ = result.send(true);
                            self.acknowledge(&short, endpoint, inbox_id).await?;
                        }
                        Some(Ok(Ok((None, inbox_id)))) => {
                            let _ = result.send(false);
                            self.acknowledge(&short, endpoint, inbox_id).await?;
                        }
                        Some(Ok(Err(error))) => return Err(error),
                        Some(Err(_)) | None => {
                            let _ = result.send(false);
                            *correlation.lock().map_err(|_| ProbeError::NativeError)? =
                                (Zeroizing::new(String::new()), 0);
                            while reply_rx.try_recv().is_ok() {}
                        }
                    }
                    continue;
                }
                if let LiveCommand::MarkRead {
                    conversation,
                    message,
                } = command
                {
                    if !state.online
                        || !state.can_send
                        || !state
                            .known
                            .iter()
                            .any(|model| model.id.local_id == conversation)
                    {
                        continue;
                    }
                    let mark_and_refresh = tokio::time::timeout(Duration::from_secs(30), async {
                        self.mark_read_on_stream(
                            &short,
                            endpoint,
                            &conversation,
                            message.as_deref(),
                            &correlation,
                            &mut reply_rx,
                        )
                        .await?;
                        self.fetch_conversation_on_stream(
                            &short,
                            endpoint,
                            &conversation,
                            &correlation,
                            &mut reply_rx,
                        )
                        .await
                    });
                    tokio::pin!(mark_and_refresh);
                    let (refreshed, inbox_id) = loop {
                        tokio::select! {
                            receive_result = &mut receive => { receive_result?; return Err(ProbeError::ReceiveFailed); }
                            _ = &mut expiry => return Err(ProbeError::SessionExpired),
                            outcome = &mut mark_and_refresh => break outcome.map_err(|_| ProbeError::Timeout)??,
                            push = push_rx.recv() => self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?,
                        }
                    };
                    if let Some(record) = refreshed {
                        let read_state = record.unread_count.map(|count| LiveEvent::Read {
                            conversation: conversation.clone(),
                            last_read_message: if count == 0 { message.clone() } else { None },
                            unread: count > 0,
                        });
                        let mut records = vec![record];
                        state.conversations(&mut records, false)?;
                        self.rcs.conversations(&state.known);
                        publish(&events, LiveEvent::ConversationUpdates(records)).await?;
                        if let Some(read_state) = read_state {
                            publish(&events, read_state).await?;
                        }
                    }
                    self.acknowledge(&short, endpoint, inbox_id).await?;
                    continue;
                }
                let (conversations, history, fetch_id) = match &command {
                    LiveCommand::React { .. }
                    | LiveCommand::DeleteMessage { .. }
                    | LiveCommand::ArchiveConversation { .. }
                    | LiveCommand::DeleteConversation { .. }
                    | LiveCommand::Typing { .. }
                    | LiveCommand::OpenConversation { .. }
                    | LiveCommand::MarkRead { .. }
                    | LiveCommand::Unpair { .. }
                    | LiveCommand::FetchMessage { .. } => unreachable!(),
                    LiveCommand::SendText { .. } => unreachable!(),
                    LiveCommand::SendMedia { .. } => unreachable!(),
                    LiveCommand::SendingCapability => (false, None, None),
                    LiveCommand::Conversations => (true, None, None),
                    LiveCommand::History {
                        conversation,
                        cursor,
                        limit,
                        fetch_id,
                    } => {
                        if conversation.id.account_id.as_str() != self.account_id() {
                            return Err(ProbeError::RegistrationAccountMismatch);
                        }
                        (
                            false,
                            Some((
                                conversation.as_ref(),
                                crate::history::request(
                                    conversation,
                                    cursor.as_deref().map(String::as_str),
                                    *limit,
                                )?,
                            )),
                            *fetch_id,
                        )
                    }
                };
                let read_started = tokio::time::Instant::now();
                let read = tokio::time::timeout(
                    Duration::from_secs(if conversations { 120 } else { 30 }),
                    async {
                        let mut result = self
                            .read_on_stream(
                                &short,
                                endpoint,
                                conversations,
                                history.map(|(conversation, payload)| {
                                    (
                                        conversation,
                                        payload,
                                        read_started + Duration::from_secs(30),
                                    )
                                }),
                                &correlation,
                                &mut reply_rx,
                            )
                            .await?;
                        if let ReadResult::History(page, _) = &mut result {
                            // Optional file enrichment must not turn a valid
                            // slow history reply into a timed-out request.
                            let budget = Duration::from_secs(30)
                                .saturating_sub(read_started.elapsed())
                                .saturating_sub(Duration::from_millis(500));
                            crate::media::hydrate_page(&self.pairing.registration, page, budget)
                                .await;
                        }
                        let allowed = if matches!(command, LiveCommand::SendingCapability) {
                            Some(
                                self.sending_capability(
                                    &short,
                                    endpoint,
                                    &correlation,
                                    &mut reply_rx,
                                )
                                .await?,
                            )
                        } else {
                            None
                        };
                        Ok::<_, ProbeError>((result, allowed))
                    },
                );
                let result = {
                    tokio::pin!(read);
                    loop {
                        tokio::select! {
                            result = &mut receive => { result?; return Err(ProbeError::ReceiveFailed); }
                            _ = &mut expiry => return Err(ProbeError::SessionExpired),
                            result = &mut read => break result.map_err(|_| ProbeError::Timeout).and_then(|result| result),
                            // The initial inventory supplies participant identities.
                            // Its bounded startup pushes remain queued until then.
                            push = push_rx.recv(), if !state.known.is_empty() => {
                                self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?;
                            }
                        }
                    }
                };
                let result = match result {
                    Ok(result) => result,
                    Err(ProbeError::SessionProtocol(SessionError::UnsupportedHistoryContent))
                        if matches!(command, LiveCommand::History { .. }) =>
                    {
                        // Reject an unprojectable page without acknowledging it or
                        // replacing the authenticated live receive connection.
                        *correlation.lock().map_err(|_| ProbeError::NativeError)? =
                            (Zeroizing::new(String::new()), 0);
                        publish(&events, LiveEvent::HistoryUnavailable { fetch_id }).await?;
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                if let Some(allowed) = result.1 {
                    state.sending_capability(allowed);
                }
                match result.0 {
                    ReadResult::Conversations(mut records) => {
                        state.conversations(&mut records, true)?;
                        self.rcs.conversations(&state.known);
                        publish(&events, LiveEvent::Conversations(records)).await?;
                        pending = Some(LiveCommand::SendingCapability);
                    }
                    ReadResult::History(mut page, reply_id) => {
                        let LiveCommand::History {
                            conversation,
                            limit,
                            ..
                        } = &command
                        else {
                            return Err(ProbeError::UnexpectedResponse);
                        };
                        let mut acknowledgements = vec![reply_id];
                        let mut hops = 0;
                        while page.complete
                            && page.messages.is_empty()
                            && page
                                .cursor_next
                                .as_ref()
                                .is_some_and(|cursor| !cursor.is_empty())
                            && hops < 8
                        {
                            hops += 1;
                            let payload = crate::history::request(
                                conversation,
                                page.cursor_next.as_deref(),
                                *limit,
                            )?;
                            let followed = tokio::select! {
                                result = &mut receive => {
                                    result?;
                                    return Err(ProbeError::ReceiveFailed);
                                }
                                _ = &mut expiry => return Err(ProbeError::SessionExpired),
                                result = self.read_on_stream(
                                    &short,
                                    endpoint,
                                    false,
                                    Some((
                                        conversation.as_ref(),
                                        payload,
                                        tokio::time::Instant::now() + Duration::from_secs(30),
                                    )),
                                    &correlation,
                                    &mut reply_rx,
                                ) => result?,
                            };
                            match followed {
                                ReadResult::History(next, reply_id) => {
                                    acknowledgements.push(reply_id);
                                    page = next;
                                }
                                _ => return Err(ProbeError::UnexpectedResponse),
                            }
                        }
                        let complete = page.complete;
                        if !complete {
                            if !page.messages.is_empty() {
                                publish(
                                    &events,
                                    LiveEvent::Messages {
                                        records: page.messages,
                                        statuses: Vec::new(),
                                        correlations: Vec::new(),
                                    },
                                )
                                .await?;
                            }
                            publish(&events, LiveEvent::HistoryUnavailable { fetch_id }).await?;
                        } else if page.messages.is_empty()
                            && page
                                .cursor_next
                                .as_ref()
                                .is_some_and(|cursor| !cursor.is_empty())
                        {
                            publish(&events, LiveEvent::HistoryUnavailable { fetch_id }).await?;
                        } else {
                            publish(
                                &events,
                                LiveEvent::History {
                                    conversation: conversation.id.local_id.clone(),
                                    fetch_id,
                                    page,
                                },
                            )
                            .await?;
                        }
                        if complete {
                            for reply_id in acknowledgements {
                                self.acknowledge(&short, endpoint, reply_id).await?;
                            }
                        }
                    }
                    ReadResult::Startup if matches!(command, LiveCommand::SendingCapability) => {
                        publish(&events, LiveEvent::ConversationUpdates(state.known.clone()))
                            .await?;
                    }
                    ReadResult::Startup => return Err(ProbeError::UnexpectedResponse),
                }
                *correlation.lock().map_err(|_| ProbeError::NativeError)? =
                    (Zeroizing::new(String::new()), 0);
            } else {
                tokio::select! {
                    biased;
                    result = &mut receive => { result?; return Err(ProbeError::ReceiveFailed); }
                    command = commands.recv() => {
                        let Some(command) = command else { return Ok(()); };
                        pending = Some(command);
                    }
                    push = push_rx.recv() => {
                        self.apply_live_push(&short, endpoint, &events, &mut state, push.ok_or(ProbeError::ReceiveFailed)?).await?;
                    }
                    _ = &mut expiry => return Err(ProbeError::SessionExpired),
                    _ = &mut renewal => return Err(ProbeError::RegistrationRenewalDue),
                }
            }
        }
    }
    async fn apply_live_push(
        &self,
        http: &reqwest::Client,
        endpoint: &str,
        events: &mpsc::Sender<LiveOutput>,
        state: &mut LiveState,
        push: crate::receive::session_reply::SessionReply,
    ) -> Result<(), ProbeError> {
        let plaintext = self
            .pairing
            .pairing
            .decrypt_payload(&push.ciphertext)
            .map_err(|_| ProbeError::SessionProtocol(SessionError::UpdateAuthentication))?;
        let update = {
            let mut actors = self.actors.lock().map_err(|_| ProbeError::NativeError)?;
            crate::updates::decode_with_actors(
                self.account_id(),
                &state.known,
                plaintext.as_bytes(),
                true,
                &mut actors,
            )?
        };
        match update {
            crate::updates::Update::Active => {
                if !state.online {
                    publish(events, LiveEvent::Online).await?;
                    state.online = true;
                }
            }
            crate::updates::Update::Inactive => {
                return Err(ProbeError::ReceiveProtocol(
                    crate::receive::ReceiveError::SessionPreempted,
                ));
            }
            crate::updates::Update::SessionTimeout => {
                return Err(ProbeError::ReceiveProtocol(
                    crate::receive::ReceiveError::SessionTimeout,
                ));
            }
            crate::updates::Update::InactivityTimeout => {
                return Err(ProbeError::ReceiveProtocol(
                    crate::receive::ReceiveError::InactivityTimeout,
                ));
            }
            crate::updates::Update::Conversations(mut records) => {
                state.conversations(&mut records, false)?;
                self.rcs.conversations(&state.known);
                publish(events, LiveEvent::ConversationUpdates(records)).await?;
            }
            crate::updates::Update::Messages {
                complete,
                records,
                statuses,
                correlations,
            } => {
                publish(
                    events,
                    LiveEvent::Messages {
                        records,
                        statuses,
                        correlations,
                    },
                )
                .await?;
                if !complete {
                    return Ok(());
                }
            }
            crate::updates::Update::PresenceCheck => {
                let request = self.build_request(
                    &Uuid::new_v4().to_string(),
                    17,
                    &[],
                    2,
                    Some(86_400_000_000),
                )?;
                self.post_request(http, endpoint, &request).await?;
            }
            // Unsupported families are left in the inbox, without pretending
            // their contents were processed or erasing them with an ACK.
            crate::updates::Update::Unsupported(5) => {
                self.rcs.settings(plaintext.as_bytes());
                return Ok(());
            }
            crate::updates::Update::Unsupported(_) => return Ok(()),
        }
        self.acknowledge(http, endpoint, push.message_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handover_core::messaging::{
        ConversationId, ConversationKind, MessagingAccountId, MessagingCapability, TransportKind,
    };

    fn conversation(id: &str) -> Conversation {
        Conversation {
            id: ConversationId::new(MessagingAccountId::new("fixture"), id),
            kind: ConversationKind::Direct,
            transport: TransportKind::Rcs,
            title: None,
            participants: Vec::new(),
            latest_message_id: None,
            last_activity_at: None,
            unread_count: None,
            cursor: None,
            capabilities: Default::default(),
        }
    }

    #[test]
    fn first_conversation_push_uses_permission_received_with_empty_inventory() {
        let mut state = LiveState::default();
        state.sending_capability(true);
        let mut records = vec![conversation("new")];
        state.conversations(&mut records, false).unwrap();
        assert!(records[0].capabilities.contains(&MessagingCapability::Text));
        assert!(
            records[0]
                .capabilities
                .contains(&MessagingCapability::ReadReceipts),
            "an authenticated native conversation must allow the observed mark-read operation"
        );
        assert!(
            records[0]
                .capabilities
                .contains(&MessagingCapability::Reactions)
        );
        assert_eq!(state.known, records);
        state.sending_capability(false);
        assert!(state.known[0].capabilities.is_empty());
        state.conversations(&mut records, false).unwrap();
        assert!(records[0].capabilities.is_empty());
    }

    #[test]
    fn refreshed_inventory_does_not_restore_missing_threads_on_permission_update() {
        let mut state = LiveState::default();
        state
            .conversations(&mut [conversation("old"), conversation("kept")], true)
            .unwrap();
        state
            .conversations(&mut [conversation("kept")], true)
            .unwrap();
        state.sending_capability(true);
        assert_eq!(state.known.len(), 1);
        assert_eq!(state.known[0].id.local_id, "kept");
        state.conversations(&mut [], true).unwrap();
        state.sending_capability(false);
        assert!(state.known.is_empty());
    }
}
