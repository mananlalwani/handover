//! `handover-google-messages-helper`: the daemon-supervised helper process for
//! Handover's independently authored native Google Messages client.
//!
//! License boundary: this binary is MIT and first-party. It contains no
//! AGPL source, no `mautrix-gmessages` code, and no generated Google protobuf
//! definitions. It speaks the coarse normalized contract from
//! [`crate::contract`] on stdin/stdout and keeps its own secrets
//! below that boundary. See `docs/gmessages-helper.md`.
//!
//! Scope: this is the process seam, not a finished client. It owns the
//! restricted session store, restores pending unpaired registrations, and
//! runs explicit bounded phone-pairing attempts, and gates messaging until a
//! usable session exists. Verified authentication stays in desktop Secret Service.
//!
//! It never logs bundles, tokens, keys, account email, message bodies, or
//! media bytes.

mod resume;
mod state;
#[cfg(test)]
mod tests;
mod wire;

use state::*;
use wire::*;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[cfg(test)]
use crate::contract::MAX_HELPER_LINE_BYTES;
use crate::contract::{
    HELPER_PROTOCOL, HelperCommand, HelperEvent, MAX_BUNDLE_BYTES,
    NATIVE_GOOGLE_MESSAGES_HELPER_NAME,
};
use crate::session_store::SessionStore;
use crate::{
    login::{ConfirmedPairing, LoginBootstrap, LoginOutcome, LoginProgress},
    registration::UnpairedRegistration,
};
#[cfg(test)]
use base64::Engine as _;
use handover_core::messaging::check_account_id;
#[cfg(test)]
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::{sync::mpsc, task::JoinSet};
use zeroize::{Zeroize, Zeroizing};

/// Reported in `Hello`. The daemon logs the OS process name separately; this
/// identifies the implementation, not the account.
const HELPER_NAME: &str = NATIVE_GOOGLE_MESSAGES_HELPER_NAME;

/// Label for a saved registration that has no confirmed phone pairing.
const ACCOUNT_LABEL: &str = "Google Messages (not paired)";

/// Stable reason for any command this service cannot serve. Deliberately a
/// constant: per-command prose would leak account and message material into
/// the daemon's error path.
const UNAVAILABLE: &str = "capability not available in the native helper";

/// Run the native Google Messages service in-process over typed channels.
///
/// The service emits `HelperEvent::Hello` after receiving `HelperCommand::Hello`,
/// then streams account, conversation, message, and pairing events until
/// `commands` closes or `HelperCommand::Shutdown` is received.
pub async fn run(mut commands: mpsc::Receiver<HelperCommand>, events: mpsc::Sender<HelperEvent>) {
    let mut helper = NativeHelper::new();
    #[cfg(not(test))]
    let _ = serve_channel(&mut helper, &mut commands, &events, start_live_worker).await;
    #[cfg(test)]
    {
        let (tx, mut rx) = mpsc::channel(64);
        let forward = tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                if tx.send(CommandInput::Command(command)).await.is_err() {
                    break;
                }
            }
        });
        let _ = serve_channel(&mut helper, &mut rx, &events, start_live_worker).await;
        forward.abort();
    }
}

#[cfg(test)]
enum CommandInput {
    Command(HelperCommand),
    Error(&'static str),
}

#[cfg(not(test))]
type ChannelCommand = HelperCommand;
#[cfg(test)]
type ChannelCommand = CommandInput;

enum WorkOutcome {
    Login(LoginOutcome),
}

use crate::session::{LiveCommand, LiveEvent, LiveOutput};

enum LiveSignal {
    Output(LiveOutput),
    Ended(Result<(), crate::ProbeError>),
}
fn reconnect_delay(error: &crate::ProbeError, attempt: u8) -> Option<std::time::Duration> {
    use crate::{ProbeError, RpcStatus, credential_store::CredentialError};
    // Explicit authentication/request failures take precedence over an HTTP
    // envelope that would otherwise be considered temporary.
    if matches!(error.http_status(), Some(400 | 401 | 403))
        || error.rpc_reason().is_some()
        || matches!(
            error.rpc_status(),
            Some(
                RpcStatus::Unauthenticated
                    | RpcStatus::PermissionDenied
                    | RpcStatus::InvalidArgument
            )
        )
    {
        return None;
    }
    // Keep slow recovery for unclassified responses. A bad conversation update
    // can also be repaired by a fresh inventory without invalidating pairing.
    // Authentication and receive-frame validation failures remain terminal.
    // Workers restore receive ownership only and never replay sends or mutations.
    if matches!(
        error,
        ProbeError::UnexpectedResponse
            | ProbeError::RpcError
            | ProbeError::RpcErrorWithStatus(RpcStatus::Unknown)
            | ProbeError::SessionProtocol(
                crate::session::SessionError::ConversationCursor
                    | crate::session::SessionError::InvalidUnreadCount
                    | crate::session::SessionError::DirectParticipants
            )
    ) {
        return Some(std::time::Duration::from_secs(60));
    }
    let transient = matches!(
        error,
        ProbeError::Network
            | ProbeError::Timeout
            | ProbeError::RegistrationNotSubmitted
            | ProbeError::ReceiveFailed
            | ProbeError::SessionExpired
            | ProbeError::ReceiveProtocol(
                crate::receive::ReceiveError::Backpressure
                    | crate::receive::ReceiveError::MissingStatus
                    | crate::receive::ReceiveError::Truncated
                    | crate::receive::ReceiveError::SessionTimeout
                    | crate::receive::ReceiveError::InactivityTimeout
            )
            | ProbeError::SessionProtocol(crate::session::SessionError::UnknownUpdateConversation)
            | ProbeError::CredentialStore(
                CredentialError::Missing
                    | CredentialError::Locked
                    | CredentialError::Unavailable
                    | CredentialError::Timeout
            )
    ) || matches!(
        error.rpc_status(),
        Some(
            RpcStatus::Cancelled
                | RpcStatus::Aborted
                | RpcStatus::DeadlineExceeded
                | RpcStatus::ResourceExhausted
                | RpcStatus::Internal
                | RpcStatus::Unavailable
        )
    ) || error
        .http_status()
        .is_some_and(|status| matches!(status, 408 | 429) || (500..=599).contains(&status));
    transient.then(|| std::time::Duration::from_secs((1_u64 << attempt.min(6)).min(60)))
}

fn expedite_credential_retries(
    retries: &mut BTreeMap<String, tokio::time::Instant>,
    waiters: &std::collections::BTreeSet<String>,
) {
    let now = tokio::time::Instant::now();
    for (account, deadline) in retries.iter_mut() {
        if waiters.contains(account) {
            *deadline = now;
        }
    }
}

struct LiveWorker {
    generation: u64,
    ready: bool,
    commands: mpsc::Sender<LiveCommand>,
    task: Option<tokio::task::JoinHandle<()>>,
}
impl Drop for LiveWorker {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
impl LiveWorker {
    async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}
fn start_live_worker(
    account: String,
    generation: u64,
    store: SessionStore,
    signals: mpsc::Sender<(u64, String, LiveSignal)>,
) -> LiveWorker {
    let (commands, incoming) = mpsc::channel(1);
    let task = tokio::spawn(async move {
        let result = async {
            let pairing = ConfirmedPairing::restore_all(&store)?.into_iter()
                .find(|pairing| pairing.account_id() == account)
                .ok_or(crate::ProbeError::InvalidBootstrap)?;
            let session = crate::session::RecoveredSession::restore(pairing).await?;
            let (events, mut outgoing) = mpsc::channel(1);
            let network = session.run_live(incoming, events);
            tokio::pin!(network);
            loop {
                tokio::select! {
                    result = &mut network => return result,
                    output = outgoing.recv() => {
                        let Some(output) = output else { return Err(crate::ProbeError::NativeError); };
                        signals.send((generation, account.clone(), LiveSignal::Output(output))).await
                            .map_err(|_| crate::ProbeError::NativeError)?;
                    }
                }
            }
        }.await;
        let _ = signals
            .send((generation, account, LiveSignal::Ended(result)))
            .await;
    });
    LiveWorker {
        generation,
        ready: false,
        commands,
        task: Some(task),
    }
}

struct TextSend {
    request_id: String,
    account: String,
    conversation: String,
    text: Zeroizing<String>,
    reply_to: Option<String>,
}
struct MediaSend {
    request_id: String,
    account: String,
    conversation: String,
    paths: Vec<Zeroizing<String>>,
    caption: Option<Zeroizing<String>>,
}
fn queue_mark_read(
    helper: &NativeHelper,
    workers: &BTreeMap<String, LiveWorker>,
    account: &str,
    conversation: String,
    message: Option<String>,
) -> bool {
    // Online can be published just before the capability update reaches this
    // copy of inventory. The worker checks its current authenticated permission.
    helper.online.contains(account)
        && helper
            .conversations
            .contains_key(&(account.to_owned(), conversation.clone()))
        && workers.get(account).is_some_and(|worker| {
            worker
                .commands
                .try_send(LiveCommand::MarkRead {
                    conversation,
                    message,
                })
                .is_ok()
        })
}

async fn queue_send(
    helper: &NativeHelper,
    workers: &BTreeMap<String, LiveWorker>,
    sends: &mut BTreeMap<String, (String, String)>,
    events: &mpsc::Sender<HelperEvent>,
    send: TextSend,
) -> std::io::Result<()> {
    use handover_core::messaging::{MAX_ID_LEN, MAX_TEXT_CHARS, MessagingCapability};
    let TextSend {
        request_id,
        account,
        conversation,
        text,
        reply_to,
    } = send;
    let allowed = helper.online.contains(&account)
        && !sends.contains_key(&account)
        && reply_to.as_ref().is_none_or(|id| {
            !id.is_empty() && id.len() <= MAX_ID_LEN && !id.chars().any(char::is_control)
        })
        && !request_id.is_empty()
        && request_id.len() <= MAX_ID_LEN
        && !request_id.chars().any(char::is_control)
        && !text.trim().is_empty()
        && !text.contains('\0')
        && text.chars().count() <= MAX_TEXT_CHARS
        && helper
            .conversations
            .get(&(account.clone(), conversation.clone()))
            .is_some_and(|model| {
                model.capabilities.contains(&MessagingCapability::Text)
                    && (reply_to.is_none()
                        || model.capabilities.contains(&MessagingCapability::Replies))
            });
    let (accepted, gate) = tokio::sync::oneshot::channel();
    let queued = allowed
        && workers.get(&account).is_some_and(|worker| {
            worker
                .commands
                .try_send(LiveCommand::SendText {
                    request_id: request_id.clone(),
                    conversation: conversation.clone(),
                    text,
                    reply_to,
                    accepted: gate,
                })
                .is_ok()
        });
    if queued {
        sends.insert(account.clone(), (request_id.clone(), conversation));
    }
    publish(
        events,
        HelperEvent::CommandResult {
            request_id,
            ok: queued,
            error: (!queued).then(|| UNAVAILABLE.into()),
        },
    )
    .await?;
    // Never submit before the normalized acceptance has reached the daemon channel.
    if queued {
        let _ = accepted.send(());
    }
    Ok(())
}

async fn queue_media(
    helper: &NativeHelper,
    workers: &BTreeMap<String, LiveWorker>,
    sends: &mut BTreeMap<String, (String, String)>,
    events: &mpsc::Sender<HelperEvent>,
    send: MediaSend,
) -> std::io::Result<()> {
    use handover_core::messaging::{MAX_ID_LEN, MAX_TEXT_CHARS, MessagingCapability};
    let MediaSend {
        request_id,
        account,
        conversation,
        paths,
        caption,
    } = send;
    let allowed = helper.online.contains(&account)
        && !sends.contains_key(&account)
        && !request_id.is_empty()
        && request_id.len() <= MAX_ID_LEN
        && !request_id.chars().any(char::is_control)
        && !paths.is_empty()
        && paths.len() <= 10
        && paths.iter().all(|path| {
            !path.is_empty() && path.len() <= 4096 && !path.chars().any(char::is_control)
        })
        && caption
            .as_ref()
            .is_none_or(|value| value.chars().count() <= MAX_TEXT_CHARS && !value.contains('\0'))
        && helper
            .conversations
            .get(&(account.clone(), conversation.clone()))
            .is_some_and(|model| model.capabilities.contains(&MessagingCapability::Media));
    let (accepted, gate) = tokio::sync::oneshot::channel();
    let queued = allowed
        && workers.get(&account).is_some_and(|worker| {
            worker
                .commands
                .try_send(LiveCommand::SendMedia {
                    request_id: request_id.clone(),
                    conversation: conversation.clone(),
                    paths,
                    caption,
                    accepted: gate,
                })
                .is_ok()
        });
    if queued {
        sends.insert(account.clone(), (request_id.clone(), conversation));
    }
    publish(
        events,
        HelperEvent::CommandResult {
            request_id,
            ok: queued,
            error: (!queued).then(|| UNAVAILABLE.into()),
        },
    )
    .await?;
    if queued {
        let _ = accepted.send(());
    }
    Ok(())
}
async fn abandon_send(
    events: &mpsc::Sender<HelperEvent>,
    sends: &mut BTreeMap<String, (String, String)>,
    account: &str,
) -> std::io::Result<()> {
    if let Some((request_id, conversation)) = sends.remove(account) {
        publish(
            events,
            HelperEvent::SendStatus {
                request_id,
                account: account.into(),
                conversation,
                message: None,
                status: "unknown".into(),
            },
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
async fn serve_async<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    helper: &mut NativeHelper,
    reader: &mut R,
    writer: &mut W,
) -> std::io::Result<()> {
    serve_with_worker(helper, reader, writer, start_live_worker).await
}

#[cfg(test)]
async fn serve_with_worker<R, W, F>(
    helper: &mut NativeHelper,
    reader: &mut R,
    writer: &mut W,
    start_worker: F,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
    F: FnMut(String, u64, SessionStore, mpsc::Sender<(u64, String, LiveSignal)>) -> LiveWorker,
{
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<CommandInput>(64);
    let (evt_tx, mut evt_rx) = mpsc::channel::<HelperEvent>(64);
    let mut line = Zeroizing::new(Vec::new());
    let service = serve_channel(helper, &mut cmd_rx, &evt_tx, start_worker);
    tokio::pin!(service);
    let mut service_done = false;

    loop {
        if service_done {
            while let Ok(event) = evt_rx.try_recv() {
                writer.write_all(encode(&event).as_bytes()).await?;
                writer.write_all(b"\n").await?;
            }
            writer.flush().await?;
            return Ok(());
        }
        let mut bounded = AsyncReadExt::take(
            &mut *reader,
            MAX_LINE_READ.saturating_sub(line.len() as u64),
        );
        tokio::select! {
            result = &mut service => {
                result?;
                service_done = true;
            }
            Some(event) = evt_rx.recv() => {
                writer.write_all(encode(&event).as_bytes()).await?;
                writer.write_all(b"\n").await?;
                writer.flush().await?;
            }
            read = bounded.read_until(b'\n', &mut line) => {
                if read? == 0 {
                    drop(cmd_tx);
                    let result = (&mut service).await;
                    while let Ok(event) = evt_rx.try_recv() {
                        writer.write_all(encode(&event).as_bytes()).await?;
                        writer.write_all(b"\n").await?;
                    }
                    writer.flush().await?;
                    return result;
                }
                let terminated = line.last() == Some(&b'\n');
                if terminated { line.pop(); }
                if !line.is_empty() && !line.iter().all(u8::is_ascii_whitespace) {
                    let item = if line.len() > MAX_HELPER_LINE_BYTES {
                        CommandInput::Error("helper line too large")
                    } else {
                        match serde_json::from_slice::<HelperCommand>(&line) {
                            Ok(command) => CommandInput::Command(command),
                            Err(_) => CommandInput::Error("malformed command"),
                        }
                    };
                    if cmd_tx.send(item).await.is_err() {
                        service_done = true;
                    }
                }
                line.zeroize();
                if !terminated {
                    drop(cmd_tx);
                    let result = (&mut service).await;
                    while let Ok(event) = evt_rx.try_recv() {
                        writer.write_all(encode(&event).as_bytes()).await?;
                        writer.write_all(b"\n").await?;
                    }
                    writer.flush().await?;
                    return result;
                }
            }
        }
    }
}

async fn serve_channel<F>(
    helper: &mut NativeHelper,
    commands: &mut mpsc::Receiver<ChannelCommand>,
    events: &mpsc::Sender<HelperEvent>,
    mut start_worker: F,
) -> std::io::Result<()>
where
    F: FnMut(String, u64, SessionStore, mpsc::Sender<(u64, String, LiveSignal)>) -> LiveWorker,
{
    let (progress_tx, mut progress_rx) = mpsc::channel(8);
    let mut jobs = JoinSet::new();
    let mut generation = 0_u64;
    let mut active_account: Option<String> = None;
    let (live_tx, mut live_rx) = mpsc::channel(8);
    let mut workers = BTreeMap::<String, LiveWorker>::new();
    let mut retries = BTreeMap::<String, tokio::time::Instant>::new();
    let mut attempts = BTreeMap::<String, u8>::new();
    let mut credential_waiters = std::collections::BTreeSet::<String>::new();
    let (unlock_tx, mut unlock_rx) = mpsc::channel(1);
    let unlock_watch = crate::credential_store::watch_unlocks(unlock_tx);
    tokio::pin!(unlock_watch);
    let (resume_tx, mut resume_rx) = mpsc::channel(1);
    let resume_watch = resume::watch(resume_tx);
    tokio::pin!(resume_watch);
    let mut resume_pending = BTreeSet::<String>::new();
    let mut sends = BTreeMap::<String, (String, String)>::new();
    let mut mutations = JoinSet::<(String, Option<String>, bool)>::new();
    let mut mutating = std::collections::BTreeSet::<String>::new();
    loop {
        // Let accepted sends and mutations finish before replacing their worker.
        // Reads are disposable; neither sends nor mutations are replayed.
        let restart: Vec<_> = resume_pending
            .iter()
            .filter(|account| !sends.contains_key(*account) && !mutating.contains(*account))
            .cloned()
            .collect();
        for account in restart {
            resume_pending.remove(&account);
            if let Some(worker) = workers.remove(&account) {
                worker.stop().await;
                let interrupted = helper.end_live_session(&account);
                for request in interrupted {
                    publish(
                        events,
                        HelperEvent::Error {
                            message: "native history interrupted".into(),
                            fetch_id: request.fetch_id,
                        },
                    )
                    .await?;
                }
                publish(events, disconnected(&account)).await?;
                retries.insert(account, tokio::time::Instant::now());
            }
        }
        if jobs.is_empty() {
            let requested = helper
                .pending_history
                .as_ref()
                .map(|request| request.account.clone())
                .or_else(|| helper.pending_sync.clone());
            if let Some(account) = requested
                && !workers.contains_key(&account)
                && !mutating.contains(&account)
            {
                retries.remove(&account);
                attempts.remove(&account);
                if workers.len() >= 8 {
                    let request = helper.pending_history.take();
                    helper.pending_sync = None;
                    publish(
                        events,
                        HelperEvent::Error {
                            message: "native live account limit reached".into(),
                            fetch_id: request.and_then(|request| request.fetch_id),
                        },
                    )
                    .await?;
                } else if let Some(store) = helper.store.clone() {
                    generation = generation.wrapping_add(1);
                    workers.insert(
                        account.clone(),
                        start_worker(account.clone(), generation, store, live_tx.clone()),
                    );
                    // Every worker begins with its own bounded inventory read.
                    if helper.pending_sync.as_deref() == Some(&account) {
                        helper.pending_sync = None;
                    }
                }
            }
            if let Some(request) = helper.pending_history.take() {
                if let Some(worker) = workers.get(&request.account) {
                    if let Some(model) = helper
                        .conversations
                        .get(&(request.account.clone(), request.conversation.clone()))
                        .cloned()
                    {
                        let command = LiveCommand::History {
                            conversation: Box::new(model),
                            cursor: request
                                .cursor
                                .as_ref()
                                .map(|value| Zeroizing::new(value.clone())),
                            limit: request.limit,
                            fetch_id: request.fetch_id,
                        };
                        match worker.commands.try_send(command) {
                            Ok(()) => helper.inflight_history = Some(request),
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                helper.pending_history = Some(request)
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => {
                                publish(
                                    events,
                                    HelperEvent::Error {
                                        message: "native receive session unavailable".into(),
                                        fetch_id: request.fetch_id,
                                    },
                                )
                                .await?
                            }
                        }
                    } else if worker.ready {
                        publish(
                            events,
                            HelperEvent::Error {
                                message: "native history conversation unavailable".into(),
                                fetch_id: request.fetch_id,
                            },
                        )
                        .await?;
                    } else {
                        helper.pending_history = Some(request);
                    }
                } else {
                    publish(
                        events,
                        HelperEvent::Error {
                            message: "native receive session unavailable".into(),
                            fetch_id: request.fetch_id,
                        },
                    )
                    .await?;
                }
            }
            if let Some(account) = helper.pending_sync.take()
                && let Some(worker) = workers.get(&account)
            {
                match worker.commands.try_send(LiveCommand::Conversations) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => helper.pending_sync = Some(account),
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        publish(
                            events,
                            HelperEvent::Error {
                                message: "native receive session unavailable".into(),
                                fetch_id: None,
                            },
                        )
                        .await?
                    }
                }
            }
        }
        let retry_deadline = retries.values().copied().min().unwrap_or_else(|| {
            tokio::time::Instant::now() + std::time::Duration::from_secs(86_400)
        });
        tokio::select! {
            _ = &mut unlock_watch => {},
            _ = &mut resume_watch => {},
            Some(()) = resume_rx.recv() => {
                resume_pending.extend(workers.keys().cloned());
                for deadline in retries.values_mut() {
                    *deadline = tokio::time::Instant::now();
                }
            }
            Some(()) = unlock_rx.recv() => {
                credential_waiters.retain(|account| retries.contains_key(account));
                expedite_credential_retries(&mut retries, &credential_waiters);
            }
            command = commands.recv() => {
                let Some(command) = command else {
                    jobs.abort_all();
                    while jobs.join_next().await.is_some() {}
                    return Ok(());
                };
                #[cfg(test)]
                let command = match command {
                    CommandInput::Command(command) => command,
                    CommandInput::Error(message) => {
                        publish(events, HelperEvent::Error { message: message.into(), fetch_id: None }).await?;
                        continue;
                    }
                };
                match command {
                    HelperCommand::SendText { request_id, account, conversation, text, reply_to } => {
                        if mutating.contains(&account) {
                            publish(events, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        } else {
                            queue_send(helper, &workers, &mut sends, events, TextSend { request_id, account, conversation, text: Zeroizing::new(text), reply_to }).await?;
                        }
                    }
                    HelperCommand::SendMedia { request_id, account, conversation, path, caption } => {
                        if mutating.contains(&account) {
                            publish(events, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        } else {
                            queue_media(helper, &workers, &mut sends, events, MediaSend { request_id, account, conversation, paths: vec![Zeroizing::new(path)], caption: caption.map(Zeroizing::new) }).await?;
                        }
                    }
                    HelperCommand::SendMediaBatch { request_id, account, conversation, paths, caption } => {
                        if mutating.contains(&account) {
                            publish(events, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        } else {
                            queue_media(helper, &workers, &mut sends, events, MediaSend { request_id, account, conversation, paths: paths.into_iter().map(Zeroizing::new).collect(), caption: caption.map(Zeroizing::new) }).await?;
                        }
                    }
                    HelperCommand::React { request_id, account, conversation, message, emoji, add } => {
                        let allowed = helper.online.contains(&account) && !sends.contains_key(&account)
                            && !mutating.contains(&account) && helper.conversations.get(&(account.clone(), conversation.clone())).is_some_and(|model| model.capabilities.contains(&handover_core::messaging::MessagingCapability::Reactions));
                        let (result, completion) = tokio::sync::oneshot::channel();
                        let command = LiveCommand::React { conversation, message, emoji: Zeroizing::new(emoji), add, result };
                        let queued = allowed && mutations.len() < 8 && workers.get(&account).is_some_and(|worker| worker.commands.try_send(command).is_ok());
                        if queued {
                            mutating.insert(account.clone());
                            mutations.spawn(async move {
                                let ok = tokio::time::timeout(std::time::Duration::from_secs(25), completion).await.ok().and_then(Result::ok).unwrap_or(false);
                                (account, Some(request_id), ok)
                            });
                        } else {
                            publish(events, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        }
                    }
                    HelperCommand::DeleteMessage { request_id, account, conversation, message } => {
                        let allowed = helper.online.contains(&account) && !sends.contains_key(&account)
                            && !mutating.contains(&account) && helper.conversations.get(&(account.clone(), conversation.clone())).is_some_and(|model| model.capabilities.contains(&handover_core::messaging::MessagingCapability::MessageDeleteOwn));
                        let (result, completion) = tokio::sync::oneshot::channel();
                        let command = LiveCommand::DeleteMessage { conversation, message, result };
                        let queued = allowed && mutations.len() < 8 && workers.get(&account).is_some_and(|worker| worker.commands.try_send(command).is_ok());
                        if queued {
                            mutating.insert(account.clone());
                            mutations.spawn(async move {
                                let ok = tokio::time::timeout(std::time::Duration::from_secs(25), completion).await.ok().and_then(Result::ok).unwrap_or(false);
                                (account, Some(request_id), ok)
                            });
                        } else {
                            publish(events, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        }
                    }
                    HelperCommand::ArchiveConversation { request_id, account, conversation, archived } => {
                        let allowed = helper.online.contains(&account)
                            && !sends.contains_key(&account)
                            && !mutating.contains(&account)
                            && helper.conversations.contains_key(&(account.clone(), conversation.clone()));
                        let (result, completion) = tokio::sync::oneshot::channel();
                        let command = LiveCommand::ArchiveConversation { conversation, archived, result };
                        let queued = allowed && mutations.len() < 8 && workers.get(&account).is_some_and(|worker| worker.commands.try_send(command).is_ok());
                        if queued {
                            mutating.insert(account.clone());
                            mutations.spawn(async move {
                                let ok = tokio::time::timeout(std::time::Duration::from_secs(25), completion).await.ok().and_then(Result::ok).unwrap_or(false);
                                (account, Some(request_id), ok)
                            });
                        } else {
                            publish(events, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        }
                    }
                    HelperCommand::DeleteConversation { request_id, account, conversation } => {
                        let allowed = helper.online.contains(&account)
                            && !sends.contains_key(&account)
                            && !mutating.contains(&account)
                            && helper.conversations.get(&(account.clone(), conversation.clone())).is_some_and(|model| model.capabilities.contains(&handover_core::messaging::MessagingCapability::ConversationDelete));
                        let (result, completion) = tokio::sync::oneshot::channel();
                        let command = LiveCommand::DeleteConversation { conversation, result };
                        let queued = allowed && mutations.len() < 8 && workers.get(&account).is_some_and(|worker| worker.commands.try_send(command).is_ok());
                        if queued {
                            mutating.insert(account.clone());
                            mutations.spawn(async move {
                                let ok = tokio::time::timeout(std::time::Duration::from_secs(25), completion).await.ok().and_then(Result::ok).unwrap_or(false);
                                (account, Some(request_id), ok)
                            });
                        } else {
                            publish(events, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        }
                    }
                    HelperCommand::Typing { account, conversation } => {
                        let allowed = helper.online.contains(&account)
                            && !mutating.contains(&account)
                            && helper.conversations.get(&(account.clone(), conversation.clone())).is_some_and(|model| model.capabilities.contains(&handover_core::messaging::MessagingCapability::TypingSend));
                        if allowed && let Some(worker) = workers.get(&account) {
                            let _ = worker.commands.try_send(LiveCommand::Typing { conversation });
                        }
                    }
                    HelperCommand::OpenConversation { request_id, account, addresses } => {
                        let allowed = helper.online.contains(&account)
                            && !sends.contains_key(&account)
                            && !mutating.contains(&account)
                            && !addresses.is_empty();
                        let (result, completion) = tokio::sync::oneshot::channel();
                        let command = LiveCommand::OpenConversation { addresses, result };
                        let queued = allowed && mutations.len() < 8 && workers.get(&account).is_some_and(|worker| worker.commands.try_send(command).is_ok());
                        if queued {
                            mutating.insert(account.clone());
                            mutations.spawn(async move {
                                let ok = tokio::time::timeout(std::time::Duration::from_secs(25), completion).await.ok().and_then(Result::ok).unwrap_or(false);
                                (account, Some(request_id), ok)
                            });
                        } else {
                            publish(events, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        }
                    }
                    HelperCommand::Logout { account } if helper.confirmed.contains_key(&account) => {
                        let allowed = helper.online.contains(&account) && !sends.contains_key(&account) && !mutating.contains(&account);
                        let (result, completion) = tokio::sync::oneshot::channel();
                        let queued = allowed && mutations.len() < 8 && workers.get(&account).is_some_and(|worker| worker.commands.try_send(LiveCommand::Unpair { result }).is_ok());
                        if queued {
                            mutating.insert(account.clone());
                            mutations.spawn(async move {
                                let ok = tokio::time::timeout(std::time::Duration::from_secs(25), completion).await.ok().and_then(Result::ok).unwrap_or(false);
                                (account, None, ok)
                            });
                        } else {
                            publish(events, HelperEvent::Error { message: "Unpair unavailable. Saved credentials were retained.".into(), fetch_id: None }).await?;
                        }
                    }
                    HelperCommand::FetchMessage { account, conversation, message, fetch_id } => {
                        let model = helper.conversations.get(&(account.clone(), conversation)).cloned();
                        let queued = helper.online.contains(&account) && model.is_some_and(|conversation| workers.get(&account).is_some_and(|worker| worker.commands.try_send(LiveCommand::FetchMessage { conversation: Box::new(conversation), message, fetch_id }).is_ok()));
                        if !queued { publish(events, HelperEvent::Error { message: "native original-message lookup unavailable".into(), fetch_id: Some(fetch_id) }).await?; }
                    }
                    HelperCommand::MarkRead { account, conversation, message } => {
                        let queued = !mutating.contains(&account) && queue_mark_read(helper, &workers, &account, conversation, message);
                        if !queued { publish(events, HelperEvent::Error { message: "native mark-read unavailable".into(), fetch_id: None }).await?; }
                    }
                    other => {
                        let logout_account = match &other {
                            HelperCommand::Logout { account } => Some(account.clone()),
                            _ => None,
                        };
                        if let Some(account) = logout_account.as_deref() {
                            abandon_send(events, &mut sends, account).await?;
                            retries.remove(account);
                            attempts.remove(account);
                            if let Some(worker) = workers.remove(account) {
                                worker.stop().await;
                                helper.online.remove(account);
                                publish(events, disconnected(account)).await?;
                            }
                            if active_account.as_deref() == Some(account) {
                                jobs.abort_all();
                                while jobs.join_next().await.is_some() {}
                                generation = generation.wrapping_add(1);
                                active_account = None;
                                helper.login_active = None;
                                helper.pending_login = None;
                                helper.pending_sync = None;
                                for request in helper.take_history_for(account) {
                                    publish(
                                        events,
                                        HelperEvent::Error {
                                            message: "native history interrupted".into(),
                                            fetch_id: request.fetch_id,
                                        },
                                    )
                                    .await?;
                                }
                            }
                        }
                        let responses = if let HelperCommand::Login { bundle_b64, .. } = &other
                            && bundle_b64.len() > MAX_BUNDLE_BYTES
                        {
                            vec![HelperEvent::Error {
                                message: "credential bundle too large".into(),
                                fetch_id: None,
                            }]
                        } else {
                            helper.dispatch(other)
                        };
                        for response in responses {
                            publish(events, response).await?;
                        }
                        if let Some(account) = logout_account.filter(|account| !helper.accounts.contains(account))
                            && helper.desktop_credentials
                            && crate::credential_store::DesktopCredentialStore::delete(&account).await.is_err()
                        {
                            publish(events, HelperEvent::Error { message: "desktop credentials could not be forgotten".into(), fetch_id: None }).await?;
                        }
                    }
                }
                if helper.shutdown_requested() {
                    jobs.abort_all();
                    while jobs.join_next().await.is_some() {}
                    return Ok(());
                }
                if let Some((account, bootstrap)) = helper.pending_login.take() {
                    abandon_send(events, &mut sends, &account).await?;
                    retries.remove(&account);
                    attempts.remove(&account);
                    if let Some(worker) = workers.remove(&account) {
                        worker.stop().await;
                        let interrupted = helper.end_live_session(&account);
                        for request in interrupted {
                            publish(events, HelperEvent::Error { message: "native history interrupted".into(), fetch_id: request.fetch_id }).await?;
                        }
                        publish(events, disconnected(&account)).await?;
                    }
                    generation = generation.wrapping_add(1);
                    let expected = generation;
                    active_account = Some(account.clone());
                    let progress_tx = progress_tx.clone();
                    jobs.spawn(async move {
                        let result = bootstrap.run(|progress| {
                            progress_tx.try_send((expected, account.clone(), progress))
                                .map_err(|_| crate::ProbeError::NativeError)
                        }).await;
                        (expected, account, result.map(WorkOutcome::Login))
                    });
                }
            }
            _ = tokio::time::sleep_until(retry_deadline), if !retries.is_empty() && jobs.is_empty() => {
                let due: Vec<_> = retries.iter().filter(|(_, deadline)| **deadline <= tokio::time::Instant::now()).map(|(account, _)| account.clone()).collect();
                for account in due {
                    retries.remove(&account);
                    if helper.confirmed.contains_key(&account) && !workers.contains_key(&account) && !mutating.contains(&account) && workers.len() < 8
                        && let Some(store) = helper.store.clone() {
                            generation = generation.wrapping_add(1);
                            workers.insert(account.clone(), start_worker(account, generation, store, live_tx.clone()));
                        }
                }
            }
            Some(result) = mutations.join_next(), if !mutations.is_empty() => {
                let (account, request_id, ok) = result.map_err(std::io::Error::other)?;
                mutating.remove(&account);
                if let Some(request_id) = request_id {
                    publish(events, HelperEvent::CommandResult { request_id, ok, error: (!ok).then(|| "Action was not confirmed. Check the conversation before retrying.".into()) }).await?;
                    if !workers.contains_key(&account) && helper.confirmed.contains_key(&account) {
                        // Restore receive ownership without replaying the mutation.
                        helper.pending_sync = Some(account);
                    }
                } else if ok {
                    // Forget only after the phone positively confirms action 46.
                    retries.remove(&account);
                    attempts.remove(&account);
                    if let Some(worker) = workers.remove(&account) { worker.stop().await; }
                    helper.online.remove(&account);
                    publish(events, disconnected(&account)).await?;
                    let logout_events = helper.logout(&account);
                    let removed = logout_events.iter().any(|event| matches!(event, HelperEvent::AccountRemoved { .. }));
                    for event in logout_events { publish(events, event).await?; }
                    if removed && helper.desktop_credentials && crate::credential_store::DesktopCredentialStore::delete(&account).await.is_err() {
                        publish(events, HelperEvent::Error { message: "Phone unpaired, but desktop credential cleanup failed.".into(), fetch_id: None }).await?;
                    }
                } else {
                    publish(events, HelperEvent::Error { message: "Phone unpairing was not confirmed. Saved credentials were retained; check linked devices before retrying.".into(), fetch_id: None}).await?;
                    if !workers.contains_key(&account) && helper.confirmed.contains_key(&account) {
                        // Recover receive only; never replay an uncertain unpair.
                        helper.pending_sync = Some(account);
                    }
                }
            }
            Some((expected, account, signal)) = live_rx.recv() => {
                if workers.get(&account).is_none_or(|worker| worker.generation != expected) { continue; }
                match signal {
                    LiveSignal::Output(output) => {
                        match output.event {
                            LiveEvent::Diagnostic(code) => {
                                publish(events, HelperEvent::Diagnostic { code }).await?;
                            }
                            LiveEvent::Typing { conversation, participants } => {
                                publish(events, HelperEvent::Typing { account: account.clone(), conversation, participants }).await?;
                            }
                            LiveEvent::SendResult { request_id, conversation, message, status } => {
                                if sends.get(&account).is_some_and(|pending| pending.0 == request_id && pending.1 == conversation) {
                                    publish(events, HelperEvent::SendStatus { request_id, account: account.clone(), conversation, message, status: status.into() }).await?;
                                    sends.remove(&account);
                                } else { continue; }
                            }
                            LiveEvent::HistoryUnavailable { fetch_id } => {
                                if helper.inflight_history.as_ref().is_some_and(|request| request.account == account) {
                                    helper.inflight_history = None;
                                }
                                publish(events, HelperEvent::Error { message: "native history content unavailable".into(), fetch_id }).await?;
                            }
                            LiveEvent::MessageLookup { conversation, message, fetch_id } => {
                                publish(events, HelperEvent::MessageLookup { account: account.clone(), conversation, message: message.map(|message| wire_message(*message)), fetch_id }).await?;
                            }
                            LiveEvent::Read { conversation, last_read_message, unread } => {
                                publish(events, HelperEvent::Read { account: account.clone(), conversation, last_read_message, unread }).await?;
                            }
                            LiveEvent::Online => {
                                credential_waiters.remove(&account);
                                helper.online.insert(account.clone());
                                attempts.remove(&account);
                                publish(events, HelperEvent::Account { account: account.clone(), label: "Google Messages".into(), connected: true, authenticated: true }).await?;
                            }
                            LiveEvent::Conversations(records) => {
                                helper.conversations.retain(|(owner, _), _| owner != &account);
                                if let Some(worker) = workers.get_mut(&account) { worker.ready = true; }
                                for record in &records { helper.conversations.insert((account.clone(), record.id.local_id.clone()), record.clone()); }
                                let generation = helper.next_conversation_generation();
                                publish_page(events, account.clone(), records, Some(generation)).await?;
                            }
                            LiveEvent::ConversationUpdates(records) => {
                                for record in &records { helper.conversations.insert((account.clone(), record.id.local_id.clone()), record.clone()); }
                                publish_page(events, account.clone(), records, None).await?;
                            }
                            LiveEvent::ConversationRemoved(conversation) => {
                                helper.conversations.remove(&(account.clone(), conversation.clone()));
                                publish(events, HelperEvent::ConversationRemoved { account: account.clone(), conversation }).await?;
                            }
                            LiveEvent::History { conversation, fetch_id, page } => {
                                if helper.inflight_history.as_ref().is_some_and(|request| request.account == account) {
                                    helper.inflight_history = None;
                                }
                                helper.remember_cursor(&account, &conversation, &page);
                                if helper.save_cursor_links().is_err() {
                                    publish(events, HelperEvent::Error { message: "native history cursor storage failed".into(), fetch_id }).await?;
                                } else {
                                    publish_history(events, account.clone(), conversation, fetch_id, page).await?;
                                }
                            }
                            LiveEvent::Messages { records, statuses, correlations } => {
                                publish_message_updates(events, account.clone(), records, statuses, correlations).await?;
                            },
                        }
                        let _ = output.accepted.send(());
                    }
                    LiveSignal::Ended(result) => {
                        abandon_send(events, &mut sends, &account).await?;
                        if let Some(worker) = workers.remove(&account) { worker.stop().await; }
                        let interrupted = helper.end_live_session(&account);
                        for request in interrupted {
                            publish(events, HelperEvent::Error { message: "native history interrupted".into(), fetch_id: request.fetch_id }).await?;
                        }
                        publish(events, disconnected(&account)).await?;
                        if mutating.contains(&account) { continue; }
                        if matches!(result, Err(crate::ProbeError::RegistrationRenewalDue)) {
                            // The old receive owner has stopped. Restore from
                            // disk and renew once without consuming failure backoff.
                            retries.insert(account.clone(), tokio::time::Instant::now());
                            continue;
                        }
                        if let Err(error) = result {
                            if matches!(error, crate::ProbeError::CredentialStore(_)) {
                                credential_waiters.insert(account.clone());
                            } else {
                                credential_waiters.remove(&account);
                            }
                            let attempt = *attempts.get(&account).unwrap_or(&0);
                            if let Some(delay) = reconnect_delay(&error, attempt) {
                                attempts.insert(account.clone(), attempt.saturating_add(1));
                                retries.insert(account.clone(), tokio::time::Instant::now() + delay);
                            }
                            let category = match error {
                                crate::ProbeError::CredentialStore(category) => format!("credential_store, {category:?}"),
                                crate::ProbeError::SessionProtocol(category) => format!("session_protocol, {category:?}"),
                                crate::ProbeError::ReceiveProtocol(category) => format!("receive_protocol, {category:?}"),
                                crate::ProbeError::RpcErrorWithStatus(status) => format!("rpc_status, {status:?}"),
                                crate::ProbeError::RpcErrorWithReason(_, reason) => format!("rpc_reason, {reason:?}"),
                                _ => error.code().to_owned(),
                            };
                            publish(events, HelperEvent::Error { message: format!("native receive ended ({category})"), fetch_id: None}).await?;
                        }
                    }
                }
            }
            Some((expected, account, progress)) = progress_rx.recv() => {
                if expected != generation || active_account.as_deref() != Some(&account) { continue; }
                let prompt = match progress {
                    LoginProgress::Ready => "Native registration matches the signed-in account.".to_owned(),
                    LoginProgress::RegistrationVerified => "Native registration matches the signed-in account. Opening pairing channel.".to_owned(),
                    LoginProgress::InitialSendAccepted => "Initial pairing request received HTTP acceptance. Waiting for the phone response.".to_owned(),
                    LoginProgress::InitialAcknowledgementAccepted => "Initial pairing reply acknowledged. Sending the final pairing request.".to_owned(),
                    LoginProgress::FinalSendAccepted => "Final pairing request received HTTP acceptance. Waiting for phone confirmation.".to_owned(),
                    LoginProgress::Verification(symbol) => format!("Confirm {symbol} on your phone."),
                };
                publish(events, HelperEvent::Pairing { account, prompt }).await?;
            }
            Some(completed) = jobs.join_next(), if !jobs.is_empty() => {
                let (expected, account, result) = match completed {
                    Ok(completed) => completed,
                    Err(_) => {
                        helper.login_active = None;
                        active_account = None;
                        publish(events, HelperEvent::Error { message: "native operation interrupted".into(), fetch_id: None}).await?;
                        continue;
                    }
                };
                if expected != generation || active_account.as_deref() != Some(&account) { continue; }
                // Drain progress before completing, so a fast mock peer cannot
                // cause the verification prompt to be lost behind completion.
                while let Ok((event_generation, event_account, progress)) = progress_rx.try_recv() {
                    if event_generation != generation || event_account != account { continue; }
                    let prompt = match progress {
                        LoginProgress::Ready => "Native registration matches the signed-in account.".to_owned(),
                        LoginProgress::RegistrationVerified => "Native registration matches the signed-in account. Opening pairing channel.".to_owned(),
                        LoginProgress::InitialSendAccepted => "Initial pairing request received HTTP acceptance. Waiting for the phone response.".to_owned(),
                        LoginProgress::InitialAcknowledgementAccepted => "Initial pairing reply acknowledged. Sending the final pairing request.".to_owned(),
                    LoginProgress::FinalSendAccepted => "Final pairing request received HTTP acceptance. Waiting for phone confirmation.".to_owned(),
                    LoginProgress::Verification(symbol) => format!("Confirm {symbol} on your phone."),
                    };
                    publish(events, HelperEvent::Pairing { account: account.clone(), prompt }).await?;
                }
                helper.login_active = None;
                active_account = None;
                match result {
                    Ok(WorkOutcome::Login(LoginOutcome::Ready)) => {}
                    Ok(WorkOutcome::Login(LoginOutcome::CredentialsSaved)) => {
                        helper.pending_sync = Some(account.clone());
                        publish(events, HelperEvent::Pairing { account, prompt: "Native account verified. Google authentication saved in the desktop credential store. Messaging startup is pending.".into() }).await?;
                    }
                    Ok(WorkOutcome::Login(LoginOutcome::PhoneConfirmed { pairing, acknowledgement_accepted, credential_error })) => {
                        helper.confirmed.insert(account.clone(), *pairing);
                        if credential_error.is_none() { helper.pending_sync = Some(account.clone()); }
                        publish(events, HelperEvent::Account {
                            account: account.clone(), label: "Google Messages (offline)".into(),
                            connected: false, authenticated: false,
                        }).await?;
                        let prompt = if acknowledgement_accepted {
                            "Phone confirmed native pairing and its keys were saved. Messaging startup is pending."
                        } else {
                            "Phone confirmed native pairing and its keys were saved. Acknowledgement failed; do not pair again."
                        };
                        let prompt = if let Some(error) = credential_error {
                            format!("{prompt} Google authentication was not saved ({error:?}); sign in again, do not pair again.")
                        } else { prompt.into() };
                        publish(events, HelperEvent::Pairing { account, prompt }).await?;
                    }
                    Err(error) => {
                        publish(events, HelperEvent::Pairing {
                            account,
                            prompt: login_failure_prompt(&error),
                        }).await?;
                    }
                }
            }
        }
    }
}
