//! `handover-google-messages-helper`: the daemon-supervised helper process for
//! Handover's independently authored native Google Messages client.
//!
//! License boundary: this binary is MIT and first-party. It contains no
//! AGPL source, no `mautrix-gmessages` code, and no generated Google protobuf
//! definitions. It speaks the coarse normalized contract from
//! [`handover_gmessages::contract`] on stdin/stdout and keeps its own secrets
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
use base64::Engine as _;
use handover_core::messaging::check_account_id;
use handover_gmessages::contract::{
    HELPER_PROTOCOL, HelperCommand, HelperEvent, MAX_BUNDLE_BYTES, MAX_HELPER_LINE_BYTES,
    NATIVE_GOOGLE_MESSAGES_HELPER_NAME,
};
use handover_google_messages::session_store::SessionStore;
use handover_google_messages::{
    login::{ConfirmedPairing, LoginBootstrap, LoginOutcome, LoginProgress},
    registration::UnpairedRegistration,
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::{sync::mpsc, task::JoinSet};
use zeroize::{Zeroize, Zeroizing};

/// Reported in `Hello`. The daemon logs the OS process name separately; this
/// identifies the implementation, not the account.
const HELPER_NAME: &str = NATIVE_GOOGLE_MESSAGES_HELPER_NAME;

/// Label for a saved registration that has no confirmed phone pairing.
const ACCOUNT_LABEL: &str = "Google Messages (not paired)";

/// Stable reason for any command this helper cannot serve. Deliberately a
/// constant: per-command prose would leak account and message material into
/// the daemon's error path.
const UNAVAILABLE: &str = "capability not available in the native helper";

#[tokio::main]
async fn main() {
    let operation = std::env::args().nth(1);
    if matches!(
        operation.as_deref(),
        Some(
            "--probe-startup"
                | "--probe-renew-registration"
                | "--check-recovery"
                | "--probe-conversations"
                | "--probe-history"
                | "--probe-media"
                | "--probe-updates"
        )
    ) {
        let result = async {
            let store = SessionStore::default_store()
                .map_err(|_| handover_google_messages::ProbeError::SessionStoreFailed)?;
            let mut pairings = ConfirmedPairing::restore_all(&store)?;
            if pairings.len() != 1 {
                return Err(handover_google_messages::ProbeError::AmbiguousRegistration);
            }
            if operation.as_deref() == Some("--check-recovery") {
                handover_google_messages::session::RecoveredSession::check_recovery(&pairings[0])
                    .await?;
                return Ok(None);
            }
            if operation.as_deref() == Some("--probe-renew-registration") {
                handover_google_messages::session::RecoveredSession::probe_registration_renewal(
                    pairings.remove(0),
                )
                .await?;
                return Ok(Some(0));
            }
            let session =
                handover_google_messages::session::RecoveredSession::restore(pairings.remove(0))
                    .await?;
            if operation.as_deref() == Some("--probe-updates") {
                let known = session.read_conversations().await?;
                println!(
                    "Native update observer started for 60 seconds. No pushes will be acknowledged."
                );
                let mut count = 0;
                session
                    .observe_updates(known, std::time::Duration::from_secs(60), |update| {
                        use handover_google_messages::updates::Update;
                        match update {
                            Update::Conversations(records) => println!(
                                "Authenticated conversation update: {} record(s).",
                                records.len()
                            ),
                            Update::Messages { records, .. } => println!(
                                "Authenticated message update: {} record(s).",
                                records.len()
                            ),
                            Update::Active => {
                                println!("Authenticated current-session activation observed.")
                            }
                            Update::Inactive => {
                                println!("Authenticated current-session preemption observed.")
                            }
                            Update::SessionTimeout => println!("Authenticated session timeout observed."),
                            Update::InactivityTimeout => println!("Authenticated inactivity timeout observed."),
                            Update::PresenceCheck => println!(
                                "Authenticated presence check observed; no presence response sent."
                            ),
                            Update::Unsupported(kind) => {
                                println!("Authenticated unhandled update category: {kind}.")
                            }
                        }
                        count += 1;
                        Ok(())
                    })
                    .await?;
                Ok(Some(count))
            } else if operation.as_deref() == Some("--probe-media") {
                let conversation = session.read_conversations().await?.into_iter()
                    .filter(|record| !record.participants.is_empty() && record.participants.iter().all(|participant| participant.is_self))
                    .max_by_key(|record| record.last_activity_at)
                    .ok_or(handover_google_messages::ProbeError::UnexpectedResponse)?;
                let page = session.read_history(&conversation, None, 50).await?;
                println!("Native media history: {} message(s), {} attachment(s), {} download reference(s).",
                    page.messages.len(), page.messages.iter().map(|message| message.attachments.len()).sum::<usize>(), page.downloads.len());
                if let Some(category) = page.original_fetch_error {
                    println!("Native original-media enrichment failed ({category:?}).");
                }
                match session.probe_history_media(&page).await {
                    Ok((size, encrypted)) => {
                        println!("Native newest-media download complete: {size} plaintext byte(s), GCM authenticated: {encrypted}. Nothing saved.");
                        Ok(Some(page.messages.len()))
                    }
                    Err(error) => {
                        println!("Native media download failed ({error:?}). Nothing saved.");
                        Err(handover_google_messages::ProbeError::NativeError)
                    }
                }
            } else if operation.as_deref() == Some("--probe-history") {
                let conversation = session
                    .read_conversations()
                    .await?
                    .into_iter()
                    .filter(|record| {
                        record
                            .participants
                            .iter()
                            .any(|participant| participant.is_self)
                            && record
                                .participants
                                .iter()
                                .any(|participant| !participant.is_self)
                    })
                    .max_by_key(|record| record.last_activity_at)
                    .ok_or(handover_google_messages::ProbeError::UnexpectedResponse)?;
                let first = session.read_history(&conversation, None, 20).await?;
                println!(
                    "Native history first page decoded and acknowledged: {} message(s).",
                    first.messages.len()
                );
                let mut count = first.messages.len();
                if let Some(cursor) = first.cursor_next.as_deref() {
                    let second = session
                        .read_history(&conversation, Some(cursor), 20)
                        .await?;
                    count += second.messages.len();
                    println!(
                        "Native older history page decoded and acknowledged: {} message(s).",
                        second.messages.len()
                    );
                }
                Ok(Some(count))
            } else if operation.as_deref() == Some("--probe-conversations") {
                session.probe_conversations().await.map(Some)
            } else {
                session.probe_startup().await.map(|_| None)
            }
        }
        .await;
        let failed = result.is_err();
        match result {
            Ok(None) if operation.as_deref() == Some("--check-recovery") => println!(
                "Native keys and desktop authentication restored; registration token is locally valid. No network request was sent."
            ),
            Ok(Some(_)) if operation.as_deref() == Some("--probe-renew-registration") => println!(
                "Native registration renewal and read-only account re-attestation completed. No message data or credentials were printed."
            ),
            Ok(Some(count)) if operation.as_deref() == Some("--probe-updates") => println!(
                "Native update observer complete: {count} validated push(es). No contents or identifiers were printed, and no pushes were acknowledged."
            ),
            Ok(Some(count)) if operation.as_deref() == Some("--probe-history") => println!(
                "Native history decoded and acknowledged: {count} normalized message(s). No content or identifiers were printed."
            ),
            Ok(Some(_)) if operation.as_deref() == Some("--probe-media") => println!(
                "Native media probe complete. No content, identifiers, or credentials were printed."
            ),
            Ok(Some(count)) => println!(
                "Native conversations decoded and acknowledged: {count} normalized record(s). Full snapshot and ongoing messaging remain unverified."
            ),
            Ok(None) => println!(
                "Native receive opened and activation was HTTP accepted. Online messaging remains unverified."
            ),
            Err(handover_google_messages::ProbeError::SessionProtocol(category)) => println!(
                "Native startup failed (session_protocol, {category:?}). Saved pairing retained."
            ),
            Err(handover_google_messages::ProbeError::ReceiveProtocol(category)) => println!(
                "Native startup failed (receive_protocol, {category:?}). Saved pairing retained."
            ),
            Err(error) => println!(
                "Native startup failed ({}, HTTP {:?}, RPC {:?}). Saved pairing retained.",
                error.code(),
                error.http_status(),
                error.rpc_status()
            ),
        }
        if failed {
            std::process::exit(1);
        }
        return;
    }
    let mut reader = tokio::io::BufReader::new(tokio::io::stdin());
    let mut writer = tokio::io::stdout();
    let _ = serve_async(&mut NativeHelper::new(), &mut reader, &mut writer).await;
}

enum WorkOutcome {
    Login(LoginOutcome),
}

use handover_google_messages::session::{LiveCommand, LiveEvent, LiveOutput};

enum LiveSignal {
    Output(LiveOutput),
    Ended(Result<(), handover_google_messages::ProbeError>),
}
fn reconnect_delay(
    error: &handover_google_messages::ProbeError,
    attempt: u8,
) -> Option<std::time::Duration> {
    use handover_google_messages::{ProbeError, RpcStatus, credential_store::CredentialError};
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
                handover_google_messages::session::SessionError::ConversationCursor
                    | handover_google_messages::session::SessionError::InvalidUnreadCount
                    | handover_google_messages::session::SessionError::DirectParticipants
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
                handover_google_messages::receive::ReceiveError::Backpressure
                    | handover_google_messages::receive::ReceiveError::MissingStatus
                    | handover_google_messages::receive::ReceiveError::Truncated
                    | handover_google_messages::receive::ReceiveError::SessionTimeout
                    | handover_google_messages::receive::ReceiveError::InactivityTimeout
            )
            | ProbeError::SessionProtocol(
                handover_google_messages::session::SessionError::UnknownUpdateConversation
            )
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
                .ok_or(handover_google_messages::ProbeError::InvalidBootstrap)?;
            let session = handover_google_messages::session::RecoveredSession::restore(pairing).await?;
            let (events, mut outgoing) = mpsc::channel(1);
            let network = session.run_live(incoming, events);
            tokio::pin!(network);
            loop {
                tokio::select! {
                    result = &mut network => return result,
                    output = outgoing.recv() => {
                        let Some(output) = output else { return Err(handover_google_messages::ProbeError::NativeError); };
                        signals.send((generation, account.clone(), LiveSignal::Output(output))).await
                            .map_err(|_| handover_google_messages::ProbeError::NativeError)?;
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

async fn queue_send<W: AsyncWrite + Unpin>(
    helper: &NativeHelper,
    workers: &BTreeMap<String, LiveWorker>,
    sends: &mut BTreeMap<String, (String, String)>,
    writer: &mut W,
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
        writer,
        HelperEvent::CommandResult {
            request_id,
            ok: queued,
            error: (!queued).then(|| UNAVAILABLE.into()),
        },
    )
    .await?;
    // Never submit before the normalized acceptance has reached the daemon pipe.
    if queued {
        let _ = accepted.send(());
    }
    Ok(())
}

async fn queue_media<W: AsyncWrite + Unpin>(
    helper: &NativeHelper,
    workers: &BTreeMap<String, LiveWorker>,
    sends: &mut BTreeMap<String, (String, String)>,
    writer: &mut W,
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
        writer,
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
async fn abandon_send<W: AsyncWrite + Unpin>(
    writer: &mut W,
    sends: &mut BTreeMap<String, (String, String)>,
    account: &str,
) -> std::io::Result<()> {
    if let Some((request_id, conversation)) = sends.remove(account) {
        publish(
            writer,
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
/// The command reader stays responsive throughout pairing. One ceremony and
/// eight progress events are allowed; pipe closure and logout cancel its I/O.
async fn serve_async<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    helper: &mut NativeHelper,
    reader: &mut R,
    writer: &mut W,
) -> std::io::Result<()> {
    serve_with_worker(helper, reader, writer, start_live_worker).await
}

async fn serve_with_worker<R, W, F>(
    helper: &mut NativeHelper,
    reader: &mut R,
    writer: &mut W,
    mut start_worker: F,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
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
    let unlock_watch = handover_google_messages::credential_store::watch_unlocks(unlock_tx);
    tokio::pin!(unlock_watch);
    let (resume_tx, mut resume_rx) = mpsc::channel(1);
    let resume_watch = resume::watch(resume_tx);
    tokio::pin!(resume_watch);
    let mut resume_pending = BTreeSet::<String>::new();
    let mut sends = BTreeMap::<String, (String, String)>::new();
    let mut mutations = JoinSet::<(String, Option<String>, bool)>::new();
    let mut mutating = std::collections::BTreeSet::<String>::new();
    let mut line = Zeroizing::new(Vec::new());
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
                        writer,
                        HelperEvent::Error {
                            message: "native history interrupted".into(),
                            fetch_id: request.fetch_id,
                        },
                    )
                    .await?;
                }
                publish(writer, disconnected(&account)).await?;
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
                        writer,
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
                                    writer,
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
                            writer,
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
                        writer,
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
                            writer,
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
        let mut bounded = AsyncReadExt::take(
            &mut *reader,
            MAX_LINE_READ.saturating_sub(line.len() as u64),
        );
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
            read = bounded.read_until(b'\n', &mut line) => {
                if read? == 0 {
                    jobs.abort_all();
                    while jobs.join_next().await.is_some() {}
                    return Ok(());
                }
                let terminated = line.last() == Some(&b'\n');
                if terminated { line.pop(); }
                if line.len() <= MAX_HELPER_LINE_BYTES && let Ok(control) = serde_json::from_slice::<Control>(&line) {
                    // Route by metadata without allocating a second copy of
                    // login credentials, text, or media paths.
                    if matches!(control.kind.as_str(), "send_text" | "send_media" | "send_media_batch") && control.account.as_ref().is_some_and(|account| mutating.contains(account)) {
                        if let Some(request_id) = control.request_id {
                            publish(writer, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                        }
                        line.zeroize();
                        continue;
                    }
                    if matches!(control.kind.as_str(), "react" | "logout") && let Ok(command) = serde_json::from_slice::<HelperCommand>(&line) {
                        let mutation = match command {
                            HelperCommand::React { request_id, account, conversation, message, emoji, add } => {
                                let allowed = helper.online.contains(&account) && !sends.contains_key(&account)
                                    && !mutating.contains(&account) && helper.conversations.get(&(account.clone(), conversation.clone())).is_some_and(|model| model.capabilities.contains(&handover_core::messaging::MessagingCapability::Reactions));
                                let (result, completion) = tokio::sync::oneshot::channel();
                                let command = LiveCommand::React { conversation, message, emoji: Zeroizing::new(emoji), add, result };
                                Some((account, Some(request_id), allowed, command, completion))
                            }
                            HelperCommand::Logout { account } if helper.confirmed.contains_key(&account) => {
                                let allowed = helper.online.contains(&account) && !sends.contains_key(&account) && !mutating.contains(&account);
                                let (result, completion) = tokio::sync::oneshot::channel();
                                Some((account, None, allowed, LiveCommand::Unpair { result }, completion))
                            }
                            _ => None,
                        };
                        if let Some((account, request_id, allowed, command, completion)) = mutation {
                            let queued = allowed && mutations.len() < 8 && workers.get(&account).is_some_and(|worker| worker.commands.try_send(command).is_ok());
                            if queued {
                                mutating.insert(account.clone());
                                mutations.spawn(async move {
                                    let ok = tokio::time::timeout(std::time::Duration::from_secs(25), completion).await.ok().and_then(Result::ok).unwrap_or(false);
                                    (account, request_id, ok)
                                });
                            } else if let Some(request_id) = request_id {
                                publish(writer, HelperEvent::CommandResult { request_id, ok: false, error: Some(UNAVAILABLE.into()) }).await?;
                            } else {
                                publish(writer, HelperEvent::Error { message: "Unpair unavailable. Saved credentials were retained.".into(), fetch_id: None}).await?;
                            }
                            line.zeroize();
                            continue;
                        }
                    }
                }
                if line.len() <= MAX_HELPER_LINE_BYTES
                    && let Ok(control) = serde_json::from_slice::<Control>(&line) {
                        if control.kind == "logout"
                            && let Some(account) = control.account.as_deref() {
                                abandon_send(writer, &mut sends, account).await?;
                                retries.remove(account);
                                attempts.remove(account);
                                if let Some(worker) = workers.remove(account) {
                                    worker.stop().await;
                                    helper.online.remove(account);
                                    publish(writer, disconnected(account)).await?;
                                }
                            }
                        if control.kind == "logout" && active_account.is_some()
                            && control.account.as_deref() == active_account.as_deref() {
                            // Wait for cancellation before deleting credentials.
                            // A concurrently finishing task may be writing them.
                            jobs.abort_all();
                            while jobs.join_next().await.is_some() {}
                            generation = generation.wrapping_add(1);
                            active_account = None;
                            helper.login_active = None;
                            helper.pending_login = None;
                            helper.pending_sync = None;
                            let account = control.account.clone().unwrap_or_default();
                            for request in helper.take_history_for(&account) {
                                publish(
                                    writer,
                                    HelperEvent::Error {
                                        message: "native history interrupted".into(),
                                        fetch_id: request.fetch_id,
                                    },
                                )
                                .await?;
                            }
                        }
                        // Session records are removed by logout. Secret Service
                        // deletion follows a successful removal so a failed
                        // session cleanup does not drop the browser credential
                        // while the registration remains.
                    }
                if !line.is_empty() && !line.iter().all(u8::is_ascii_whitespace) {
                    if line.len() <= MAX_HELPER_LINE_BYTES && let Ok(HelperCommand::SendText { request_id, account, conversation, text, reply_to }) = serde_json::from_slice::<HelperCommand>(&line) {
                        queue_send(helper, &workers, &mut sends, writer, TextSend { request_id, account, conversation, text: Zeroizing::new(text), reply_to }).await?;
                    } else if line.len() <= MAX_HELPER_LINE_BYTES && let Ok(HelperCommand::FetchMessage { account, conversation, message, fetch_id }) = serde_json::from_slice::<HelperCommand>(&line) {
                        let model = helper.conversations.get(&(account.clone(), conversation)).cloned();
                        let queued = helper.online.contains(&account) && model.is_some_and(|conversation| workers.get(&account).is_some_and(|worker| worker.commands.try_send(LiveCommand::FetchMessage { conversation: Box::new(conversation), message, fetch_id }).is_ok()));
                        if !queued { publish(writer, HelperEvent::Error { message: "native original-message lookup unavailable".into(), fetch_id: Some(fetch_id) }).await?; }
                    } else if line.len() <= MAX_HELPER_LINE_BYTES && let Ok(HelperCommand::MarkRead { account, conversation, message }) = serde_json::from_slice::<HelperCommand>(&line) {
                        let queued = !mutating.contains(&account) && queue_mark_read(helper, &workers, &account, conversation, message);
                        if !queued { publish(writer, HelperEvent::Error { message: "native mark-read unavailable".into(), fetch_id: None }).await?; }
                    } else if line.len() <= MAX_HELPER_LINE_BYTES && let Ok(HelperCommand::SendMedia { request_id, account, conversation, path, caption }) = serde_json::from_slice::<HelperCommand>(&line) {
                        queue_media(helper, &workers, &mut sends, writer, MediaSend { request_id, account, conversation, paths: vec![Zeroizing::new(path)], caption: caption.map(Zeroizing::new) }).await?;
                    } else if line.len() <= MAX_HELPER_LINE_BYTES && let Ok(HelperCommand::SendMediaBatch { request_id, account, conversation, paths, caption }) = serde_json::from_slice::<HelperCommand>(&line) {
                        queue_media(helper, &workers, &mut sends, writer, MediaSend { request_id, account, conversation, paths: paths.into_iter().map(Zeroizing::new).collect(), caption: caption.map(Zeroizing::new) }).await?;
                    } else {
                    let logout_account = (line.len() <= MAX_HELPER_LINE_BYTES)
                        .then(|| serde_json::from_slice::<HelperCommand>(&line).ok())
                        .flatten()
                        .and_then(|command| match command {
                            HelperCommand::Logout { account } => Some(account),
                            _ => None,
                        });
                    for response in helper.handle_line(&line) {
                        writer.write_all(response.as_bytes()).await?;
                        writer.write_all(b"\n").await?;
                    }
                    writer.flush().await?;
                    if let Some(account) = logout_account.filter(|account| !helper.accounts.contains(account))
                        && helper.desktop_credentials
                        && handover_google_messages::credential_store::DesktopCredentialStore::delete(&account).await.is_err()
                    {
                        publish(writer, HelperEvent::Error { message: "desktop credentials could not be forgotten".into(), fetch_id: None }).await?;
                    }
                    }
                }
                line.zeroize();
                if helper.shutdown_requested() || !terminated {
                    jobs.abort_all();
                    while jobs.join_next().await.is_some() {}
                    return Ok(());
                }
                if let Some((account, bootstrap)) = helper.pending_login.take() {
                    abandon_send(writer, &mut sends, &account).await?;
                    retries.remove(&account);
                    attempts.remove(&account);
                    if let Some(worker) = workers.remove(&account) {
                        worker.stop().await;
                        let interrupted = helper.end_live_session(&account);
                        for request in interrupted {
                            publish(writer, HelperEvent::Error { message: "native history interrupted".into(), fetch_id: request.fetch_id }).await?;
                        }
                        publish(writer, disconnected(&account)).await?;
                    }
                    generation = generation.wrapping_add(1);
                    let expected = generation;
                    active_account = Some(account.clone());
                    let progress_tx = progress_tx.clone();
                    jobs.spawn(async move {
                        let result = bootstrap.run(|progress| {
                            progress_tx.try_send((expected, account.clone(), progress))
                                .map_err(|_| handover_google_messages::ProbeError::NativeError)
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
                    publish(writer, HelperEvent::CommandResult { request_id, ok, error: (!ok).then(|| "Reaction was not confirmed. Check the message before retrying.".into()) }).await?;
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
                    publish(writer, disconnected(&account)).await?;
                    let events = helper.logout(&account);
                    let removed = events.iter().any(|event| matches!(event, HelperEvent::AccountRemoved { .. }));
                    for event in events { publish(writer, event).await?; }
                    if removed && helper.desktop_credentials && handover_google_messages::credential_store::DesktopCredentialStore::delete(&account).await.is_err() {
                        publish(writer, HelperEvent::Error { message: "Phone unpaired, but desktop credential cleanup failed.".into(), fetch_id: None }).await?;
                    }
                } else {
                    publish(writer, HelperEvent::Error { message: "Phone unpairing was not confirmed. Saved credentials were retained; check linked devices before retrying.".into(), fetch_id: None}).await?;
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
                                publish(writer, HelperEvent::Diagnostic { code }).await?;
                            }
                            LiveEvent::Typing { conversation, participants } => {
                                publish(writer, HelperEvent::Typing { account: account.clone(), conversation, participants }).await?;
                            }
                            LiveEvent::SendResult { request_id, conversation, message, status } => {
                                if sends.get(&account).is_some_and(|pending| pending.0 == request_id && pending.1 == conversation) {
                                    publish(writer, HelperEvent::SendStatus { request_id, account: account.clone(), conversation, message, status: status.into() }).await?;
                                    sends.remove(&account);
                                } else { continue; }
                            }
                            LiveEvent::HistoryUnavailable { fetch_id } => {
                                if helper.inflight_history.as_ref().is_some_and(|request| request.account == account) {
                                    helper.inflight_history = None;
                                }
                                publish(writer, HelperEvent::Error { message: "native history content unavailable".into(), fetch_id }).await?;
                            }
                            LiveEvent::MessageLookup { conversation, message, fetch_id } => {
                                publish(writer, HelperEvent::MessageLookup { account: account.clone(), conversation, message: message.map(|message| wire_message(*message)), fetch_id }).await?;
                            }
                            LiveEvent::Read { conversation, last_read_message, unread } => {
                                publish(writer, HelperEvent::Read { account: account.clone(), conversation, last_read_message, unread }).await?;
                            }
                            LiveEvent::Online => {
                                credential_waiters.remove(&account);
                                helper.online.insert(account.clone());
                                attempts.remove(&account);
                                publish(writer, HelperEvent::Account { account: account.clone(), label: "Google Messages".into(), connected: true, authenticated: true }).await?;
                            }
                            LiveEvent::Conversations(records) => {
                                helper.conversations.retain(|(owner, _), _| owner != &account);
                                if let Some(worker) = workers.get_mut(&account) { worker.ready = true; }
                                for record in &records { helper.conversations.insert((account.clone(), record.id.local_id.clone()), record.clone()); }
                                let generation = helper.next_conversation_generation();
                                publish_page(writer, account.clone(), records, Some(generation)).await?;
                            }
                            LiveEvent::ConversationUpdates(records) => {
                                for record in &records { helper.conversations.insert((account.clone(), record.id.local_id.clone()), record.clone()); }
                                publish_page(writer, account.clone(), records, None).await?;
                            }
                            LiveEvent::History { conversation, fetch_id, page } => {
                                if helper.inflight_history.as_ref().is_some_and(|request| request.account == account) {
                                    helper.inflight_history = None;
                                }
                                helper.remember_cursor(&account, &conversation, &page);
                                if helper.save_cursor_links().is_err() {
                                    publish(writer, HelperEvent::Error { message: "native history cursor storage failed".into(), fetch_id }).await?;
                                } else {
                                    publish_history(writer, account.clone(), conversation, fetch_id, page).await?;
                                }
                            }
                            LiveEvent::Messages { records, statuses, correlations } => {
                                publish_message_updates(writer, account.clone(), records, statuses, correlations).await?;
                            },
                        }
                        let _ = output.accepted.send(());
                    }
                    LiveSignal::Ended(result) => {
                        abandon_send(writer, &mut sends, &account).await?;
                        if let Some(worker) = workers.remove(&account) { worker.stop().await; }
                        let interrupted = helper.end_live_session(&account);
                        for request in interrupted {
                            publish(writer, HelperEvent::Error { message: "native history interrupted".into(), fetch_id: request.fetch_id }).await?;
                        }
                        publish(writer, disconnected(&account)).await?;
                        if mutating.contains(&account) { continue; }
                        if matches!(result, Err(handover_google_messages::ProbeError::RegistrationRenewalDue)) {
                            // The old receive owner has stopped. Restore from
                            // disk and renew once without consuming failure backoff.
                            retries.insert(account.clone(), tokio::time::Instant::now());
                            continue;
                        }
                        if let Err(error) = result {
                            if matches!(error, handover_google_messages::ProbeError::CredentialStore(_)) {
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
                                handover_google_messages::ProbeError::CredentialStore(category) => format!("credential_store, {category:?}"),
                                handover_google_messages::ProbeError::SessionProtocol(category) => format!("session_protocol, {category:?}"),
                                handover_google_messages::ProbeError::ReceiveProtocol(category) => format!("receive_protocol, {category:?}"),
                                handover_google_messages::ProbeError::RpcErrorWithStatus(status) => format!("rpc_status, {status:?}"),
                                handover_google_messages::ProbeError::RpcErrorWithReason(_, reason) => format!("rpc_reason, {reason:?}"),
                                _ => error.code().to_owned(),
                            };
                            publish(writer, HelperEvent::Error { message: format!("native receive ended ({category})"), fetch_id: None}).await?;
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
                publish(writer, HelperEvent::Pairing { account, prompt }).await?;
            }
            Some(completed) = jobs.join_next(), if !jobs.is_empty() => {
                let (expected, account, result) = match completed {
                    Ok(completed) => completed,
                    Err(_) => {
                        helper.login_active = None;
                        active_account = None;
                        publish(writer, HelperEvent::Error { message: "native operation interrupted".into(), fetch_id: None}).await?;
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
                    publish(writer, HelperEvent::Pairing { account: account.clone(), prompt }).await?;
                }
                helper.login_active = None;
                active_account = None;
                match result {
                    Ok(WorkOutcome::Login(LoginOutcome::Ready)) => {}
                    Ok(WorkOutcome::Login(LoginOutcome::CredentialsSaved)) => {
                        helper.pending_sync = Some(account.clone());
                        publish(writer, HelperEvent::Pairing { account, prompt: "Native account verified. Google authentication saved in the desktop credential store. Messaging startup is pending.".into() }).await?;
                    }
                    Ok(WorkOutcome::Login(LoginOutcome::PhoneConfirmed { pairing, acknowledgement_accepted, credential_error })) => {
                        helper.confirmed.insert(account.clone(), *pairing);
                        if credential_error.is_none() { helper.pending_sync = Some(account.clone()); }
                        publish(writer, HelperEvent::Account {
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
                        publish(writer, HelperEvent::Pairing { account, prompt }).await?;
                    }
                    Err(error) => {
                        publish(writer, HelperEvent::Pairing {
                            account,
                            prompt: login_failure_prompt(&error),
                        }).await?;
                    }
                }
            }
        }
    }
}
