//! Helper-process backend for messaging.
//!
//! One optional supervisor task owns the helper child process. It is the
//! only place that touches helper I/O: it normalizes every helper record
//! before it becomes a [`StateEvent`], correlates request ids for commands
//! that need acceptance reports, and marks helper-owned accounts
//! disconnected when the helper dies. A dead helper never touches device,
//! notification, media, or share state.
//!
//! Logging rule: ids, counts, and delivery states only. Bodies, prompts,
//! and helper error text are never logged with content.

mod ingest;
use ingest::{ingest_event, mark_helper_accounts_down};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use handover_core::{
    ConversationEvent, ConversationId, MessageEvent, MessageId, MessageStatusUpdate,
    MessagingAccountEvent, MessagingAccountId, MessagingEvent, PairingPrompt, ReadState,
    TypingState,
};
use handover_google_messages::MAX_BUNDLE_BYTES;
use handover_google_messages::contract::{
    HELPER_PROTOCOL, HelperCommand, HelperEvent, WireMessage,
};
use handover_google_messages::normalize::{
    event_ids, normalize_account, normalize_conversation, normalize_message, parse_status,
    resolve_sender,
};
use handover_google_messages::staging::{
    adapter_staging_directory, default_staging_directory, import_staged_path,
    imported_staging_directory,
};
use tokio::sync::{Mutex, Notify, broadcast, mpsc, oneshot};
use tracing::{info, warn};

use crate::{apply_backend_event, publish_event, state::StateStore};

use handover_core::StateEvent;

// Google Messages relay operations can take about 60 seconds while the
// phone wakes and services a request. Keep this above the adapter's
// bounded slow-operation timeout so accepted commands are not reported
// as failures merely because the daemon stopped waiting early.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(4 * 60);
const MAX_IN_FLIGHT: usize = 64;
pub(crate) const SETUP_LEASE_SECONDS: u32 = 15 * 60;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A service session that survives this long counts as healthy and
/// resets the restart backoff. Shorter sessions keep counting up.
const STABLE_SESSION: Duration = Duration::from_secs(60);

fn backoff_delay(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(5);
    Duration::from_secs(2u64.saturating_pow(shift).min(60))
}

fn redact_command(command: &HelperCommand) -> &'static str {
    match command {
        HelperCommand::Hello => "hello",
        HelperCommand::Login { .. } => "login(redacted)",
        HelperCommand::Logout { .. } => "logout",
        HelperCommand::ListConversations { .. } => "list_conversations",
        HelperCommand::Sync { .. } => "sync",
        HelperCommand::FetchHistory { .. } => "fetch_history",
        HelperCommand::FetchMessage { .. } => "fetch_message",
        HelperCommand::SendText { .. } => "send_text(redacted)",
        HelperCommand::SendMedia { .. } => "send_media(redacted)",
        HelperCommand::SendMediaBatch { .. } => "send_media_batch(redacted)",
        HelperCommand::React { .. } => "react",
        HelperCommand::MarkRead { .. } => "mark_read",
        HelperCommand::Typing { .. } => "typing",
        HelperCommand::DeleteMessage { .. } => "delete_message",
        HelperCommand::ArchiveConversation { .. } => "archive_conversation",
        HelperCommand::DeleteConversation { .. } => "delete_conversation",
        HelperCommand::OpenConversation { .. } => "open_conversation",
        HelperCommand::Shutdown => "shutdown",
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum HelperCallError {
    NotSubmitted,
    Unavailable,
    Busy,
    Timeout,
    Rejected(String),
    BadBundle,
}

pub(crate) struct CommandOutcome {
    pub(crate) request_id: String,
}

#[derive(Clone)]
pub(crate) struct MessagingHub {
    inner: Arc<HubInner>,
}

type FetchWaiters =
    HashMap<(String, String), (u64, u32, Option<String>, oneshot::Sender<Result<(), ()>>)>;

/// Open chunk generations: helper syncs split large lists and windows
/// into size-bounded chunks. Chunks that share a generation accumulate
/// here; the daemon reconciles only when the closing chunk arrives, so
/// threads and messages in later chunks are never briefly removed.
/// Ungrouped (single-chunk and live) events bypass these buffers.
type ConversationGenerations = HashMap<String, (u64, HashSet<String>)>;
type WindowGenerations = HashMap<(String, String), (u64, HashSet<String>)>;
/// One in-flight history page per account, matching the native helper
/// command queue. Completion remains correlated per conversation and fetch id.
type FetchSerializers = HashMap<(String, String), FetchSerializer>;

struct FetchSerializer {
    lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    waiters: usize,
}
/// Oldest normalized message of an in-progress page. Explicit fetches use
/// their request id; background pages use None and cannot share that state.
type PageFloorKey = (String, String, Option<u64>);
type PageFloors = HashMap<PageFloorKey, (Option<i64>, String)>;

struct MessageLookup {
    fetch_id: u64,
    result: tokio::sync::watch::Sender<Option<Result<Option<handover_core::Message>, ()>>>,
}

struct HubInner {
    setup: Mutex<Option<(String, tokio::time::Instant)>>,
    setup_changed: Notify,
    helper_stopped: Notify,
    helper_running: AtomicBool,
    sender: Mutex<Option<mpsc::Sender<HelperCommand>>>,
    helper_name: Mutex<Option<String>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<(), HelperCallError>>>>,
    fetches: Mutex<FetchWaiters>,
    message_lookups: Mutex<HashMap<MessageId, MessageLookup>>,
    /// Serialize fetches per account so their cached pages and cursors
    /// are published in request order. Waiters queue rather than share a flight.
    fetch_locks: Mutex<FetchSerializers>,
    /// Waiters queued on fetch locks. Bounds total history waiters;
    /// `fetches` alone cannot, since one key holds one flight.
    fetch_waiters: std::sync::atomic::AtomicUsize,
    counter: AtomicU64,
    shutdown: AtomicBool,
    /// Account id -> (generation, announced conversation ids).
    conversation_syncs: Mutex<ConversationGenerations>,
    /// (Account id, conversation id) -> (generation, announced message ids).
    window_syncs: Mutex<WindowGenerations>,
    /// Oldest normalized message seen since the last emitted page
    /// cursor, per conversation. History pages arrive in chunks but
    /// only the closing chunk carries `cursor_next`; the public
    /// cursor must be derived from the complete page, not that chunk
    /// alone. Interleaved live messages also fold in; the floor is a
    /// minimum, so at worst a page overlaps, never gaps.
    page_floors: Mutex<PageFloors>,
    archive_pages: Mutex<HashMap<PageFloorKey, Option<Vec<handover_core::Message>>>>,
    catchup: Mutex<std::collections::BTreeSet<MessagingAccountId>>,
    catchup_changed: Notify,
    inventory_ready: Mutex<HashSet<MessagingAccountId>>,
}

/// Upper bound for one generation's keep-set. A malicious or broken
/// helper cannot grow these buffers without limit; overflowing
/// generations are dropped with a warning and fall back to
/// per-chunk handling.
const MAX_GENERATION_IDS: usize = 8192;

impl MessagingHub {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(HubInner {
                setup: Mutex::new(None),
                setup_changed: Notify::new(),
                helper_stopped: Notify::new(),
                helper_running: AtomicBool::new(false),
                sender: Mutex::new(None),
                helper_name: Mutex::new(None),
                pending: Mutex::new(HashMap::new()),
                fetches: Mutex::new(HashMap::new()),
                message_lookups: Mutex::new(HashMap::new()),
                counter: AtomicU64::new(1),
                shutdown: AtomicBool::new(false),
                fetch_locks: Mutex::new(HashMap::new()),
                fetch_waiters: std::sync::atomic::AtomicUsize::new(0),
                page_floors: Mutex::new(HashMap::new()),
                archive_pages: Mutex::new(HashMap::new()),
                catchup: Mutex::new(std::collections::BTreeSet::new()),
                catchup_changed: Notify::new(),
                inventory_ready: Mutex::new(HashSet::new()),
                conversation_syncs: Mutex::new(HashMap::new()),
                window_syncs: Mutex::new(HashMap::new()),
            }),
        }
    }

    async fn schedule_catchup(&self, account: MessagingAccountId) {
        if !self.inner.inventory_ready.lock().await.contains(&account) {
            return;
        }
        let mut pending = self.inner.catchup.lock().await;
        if pending.len() < MAX_IN_FLIGHT {
            pending.insert(account);
        }
        self.inner.catchup_changed.notify_one();
    }

    async fn catch_up(&self, state: &Arc<std::sync::RwLock<StateStore>>) {
        loop {
            self.inner.catchup_changed.notified().await;
            loop {
                let Some(account) = self.inner.catchup.lock().await.pop_first() else {
                    break;
                };
                let conversations = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .cached_conversations(&account);
                for conversation in conversations {
                    let online = state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .messaging()
                        .account(&account)
                        .is_some_and(|record| record.connected && record.authenticated);
                    if !online {
                        break;
                    }
                    let known: HashSet<_> = state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .messaging()
                        .history(
                            &conversation,
                            crate::messaging::MAX_STORED_PER_CONVERSATION,
                            None,
                        )
                        .map(|(messages, _)| {
                            messages
                                .into_iter()
                                .map(|message| message.id.local_id)
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut cursor = None;
                    let mut fetched = 0usize;
                    while fetched < crate::messaging::MAX_STORED_PER_CONVERSATION {
                        if self
                            .fetch_through_helper(
                                account.as_str(),
                                &conversation.local_id,
                                50,
                                cursor.clone(),
                            )
                            .await
                            .is_err()
                        {
                            break;
                        }
                        let messaging = state
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let page =
                            messaging
                                .messaging()
                                .history(&conversation, 50, cursor.as_deref());
                        let Ok((messages, _)) = page else {
                            break;
                        };
                        let next = messaging
                            .messaging()
                            .conversation(&conversation)
                            .and_then(|record| record.cursor.clone());
                        if messages.is_empty()
                            || messages
                                .iter()
                                .any(|message| known.contains(&message.id.local_id))
                        {
                            break;
                        }
                        fetched += messages.len();
                        if next.is_none() || next == cursor {
                            break;
                        }
                        cursor = next;
                    }
                }
            }
        }
    }

    /// Graceful shutdown: stop the supervisor loop and ask the helper to
    /// exit. Unclean kills can still orphan the helper; the next supervisor
    /// generation replaces it.
    pub(crate) async fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::Relaxed);
        self.inner.setup_changed.notify_one();
        let _ = self.fire(HelperCommand::Shutdown).await;
    }

    pub(crate) fn is_shutdown(&self) -> bool {
        self.inner.shutdown.load(Ordering::Relaxed)
    }

    pub(crate) async fn accepts_native_browser_login(&self) -> bool {
        self.inner.helper_name.lock().await.as_deref()
            == Some(handover_google_messages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME)
    }

    /// One bounded local setup lease. Acknowledgement follows helper shutdown,
    /// not merely the request to shut down. Other continuity backends keep running.
    pub(crate) async fn begin_setup(&self) -> Result<String, HelperCallError> {
        if !self.accepts_native_browser_login().await {
            return Err(HelperCallError::Unavailable);
        }
        if !self.inner.pending.lock().await.is_empty() {
            return Err(HelperCallError::Busy);
        }
        let token = self.next_request_id();
        {
            let mut setup = self.inner.setup.lock().await;
            if setup.is_some() {
                return Err(HelperCallError::Busy);
            }
            *setup = Some((
                token.clone(),
                tokio::time::Instant::now() + Duration::from_secs(u64::from(SETUP_LEASE_SECONDS)),
            ));
        }
        self.inner.setup_changed.notify_one();
        let stopped = async {
            loop {
                let notified = self.inner.helper_stopped.notified();
                if !self.inner.helper_running.load(Ordering::Acquire) {
                    break;
                }
                notified.await;
            }
        };
        if tokio::time::timeout(Duration::from_secs(10), stopped)
            .await
            .is_err()
        {
            let _ = self.end_setup(&token).await;
            return Err(HelperCallError::Timeout);
        }
        Ok(token)
    }

    pub(crate) async fn end_setup(&self, token: &str) -> Result<(), HelperCallError> {
        let mut setup = self.inner.setup.lock().await;
        if !setup.as_ref().is_some_and(|(owner, _)| owner == token) {
            return Err(HelperCallError::Unavailable);
        }
        *setup = None;
        self.inner.setup_changed.notify_one();
        Ok(())
    }

    async fn wait_for_setup(&self) {
        loop {
            if self.is_shutdown() {
                return;
            }
            let changed = self.inner.setup_changed.notified();
            let deadline = self
                .inner
                .setup
                .lock()
                .await
                .as_ref()
                .map(|(_, deadline)| *deadline);
            let Some(deadline) = deadline else { return };
            tokio::select! {
                _ = changed => {},
                _ = tokio::time::sleep_until(deadline) => {
                    let mut setup = self.inner.setup.lock().await;
                    if setup.as_ref().is_some_and(|(_, expiry)| *expiry <= tokio::time::Instant::now()) {
                        *setup = None;
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn try_has_sender(&self) -> bool {
        self.inner
            .sender
            .try_lock()
            .map(|guard| guard.is_some())
            .unwrap_or(true)
    }

    fn next_request_id(&self) -> String {
        let id = self.inner.counter.fetch_add(1, Ordering::Relaxed);
        format!("msgreq-{id}")
    }

    async fn submit(&self, command: HelperCommand) -> Result<(), HelperCallError> {
        if self.inner.setup.lock().await.is_some() {
            return Err(HelperCallError::Unavailable);
        }
        let sender = if matches!(&command, HelperCommand::Login { bundle_b64, .. }
            if handover_google_messages::contract::is_native_browser_login_bundle(bundle_b64))
        {
            // Select identity and sender from the same supervisor generation.
            // A restart after the IPC preflight must not reroute browser proof.
            let name = self.inner.helper_name.lock().await;
            let sender = self.inner.sender.lock().await;
            if name.as_deref()
                != Some(handover_google_messages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME)
            {
                return Err(HelperCallError::BadBundle);
            }
            sender.clone()
        } else {
            self.inner.sender.lock().await.clone()
        };
        match sender {
            Some(sender) => sender
                .send(command)
                .await
                .map_err(|_| HelperCallError::Unavailable),
            None => Err(HelperCallError::Unavailable),
        }
    }

    /// Send a command that reports acceptance via `CommandResult`.
    pub(crate) async fn request(
        &self,
        build: impl FnOnce(String) -> HelperCommand,
    ) -> Result<CommandOutcome, HelperCallError> {
        let request_id = self.next_request_id();
        self.request_with_id(request_id, build).await
    }

    pub(crate) async fn request_with_id(
        &self,
        request_id: String,
        build: impl FnOnce(String) -> HelperCommand,
    ) -> Result<CommandOutcome, HelperCallError> {
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.inner.pending.lock().await;
            if pending.len() >= MAX_IN_FLIGHT {
                return Err(HelperCallError::Busy);
            }
            pending.insert(request_id.clone(), tx);
        }
        let command = build(request_id.clone());
        if let Err(error) = self.submit(command).await {
            self.inner.pending.lock().await.remove(&request_id);
            return Err(if error == HelperCallError::Unavailable {
                HelperCallError::NotSubmitted
            } else {
                error
            });
        }
        match tokio::time::timeout(COMMAND_TIMEOUT, rx).await {
            Ok(Ok(Ok(()))) => Ok(CommandOutcome { request_id }),
            Ok(Ok(Err(error))) => Err(error),
            Ok(Err(_)) => Err(HelperCallError::Unavailable),
            Err(_) => {
                self.inner.pending.lock().await.remove(&request_id);
                Err(HelperCallError::Timeout)
            }
        }
    }

    /// Fire-and-forget command (read receipts, typing pings, login/logout,
    /// list/sync). Acceptance means the daemon queued it for the helper.
    pub(crate) async fn fire(&self, command: HelperCommand) -> Result<(), HelperCallError> {
        self.submit(command).await
    }

    pub(crate) async fn fetch_message(
        &self,
        id: MessageId,
    ) -> Result<Option<handover_core::Message>, HelperCallError> {
        let (fetch_id, mut result, start) = {
            let mut lookups = self.inner.message_lookups.lock().await;
            if let Some(lookup) = lookups.get(&id) {
                if lookup.result.receiver_count() >= 8 {
                    return Err(HelperCallError::Busy);
                }
                (lookup.fetch_id, lookup.result.subscribe(), false)
            } else {
                if lookups.len() >= MAX_IN_FLIGHT {
                    return Err(HelperCallError::Busy);
                }
                let fetch_id = self.inner.counter.fetch_add(1, Ordering::Relaxed);
                let (sender, receiver) = tokio::sync::watch::channel(None);
                lookups.insert(
                    id.clone(),
                    MessageLookup {
                        fetch_id,
                        result: sender,
                    },
                );
                (fetch_id, receiver, true)
            }
        };
        let mut lookup_guard = if start {
            struct MessageLookupGuard {
                hub: MessagingHub,
                id: handover_core::MessageId,
                fetch_id: u64,
                disarmed: bool,
            }
            impl Drop for MessageLookupGuard {
                fn drop(&mut self) {
                    if self.disarmed {
                        return;
                    }
                    let hub = self.hub.clone();
                    let id = self.id.clone();
                    let fetch_id = self.fetch_id;
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            let mut lookups = hub.inner.message_lookups.lock().await;
                            if lookups
                                .get(&id)
                                .is_some_and(|lookup| lookup.fetch_id == fetch_id)
                            {
                                lookups.remove(&id);
                            }
                        });
                    }
                }
            }
            Some(MessageLookupGuard {
                hub: self.clone(),
                id: id.clone(),
                fetch_id,
                disarmed: false,
            })
        } else {
            None
        };
        if start
            && let Err(error) = self
                .fire(HelperCommand::FetchMessage {
                    account: id.conversation_id.account_id.as_str().into(),
                    conversation: id.conversation_id.local_id.clone(),
                    message: id.local_id.clone(),
                    fetch_id,
                })
                .await
        {
            if let Some(guard) = lookup_guard.as_mut() {
                guard.disarmed = true;
            }
            let mut lookups = self.inner.message_lookups.lock().await;
            if lookups
                .get(&id)
                .is_some_and(|lookup| lookup.fetch_id == fetch_id)
            {
                lookups.remove(&id);
            }
            return Err(error);
        }
        let value = tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                if let Some(value) = result.borrow().clone() {
                    return value.map_err(|_| HelperCallError::Unavailable);
                }
                result
                    .changed()
                    .await
                    .map_err(|_| HelperCallError::Unavailable)?;
            }
        })
        .await
        .unwrap_or(Err(HelperCallError::Timeout));
        if let Some(guard) = lookup_guard.as_mut() {
            guard.disarmed = true;
        }
        let mut lookups = self.inner.message_lookups.lock().await;
        if lookups
            .get(&id)
            .is_some_and(|lookup| lookup.fetch_id == fetch_id)
        {
            lookups.remove(&id);
        }
        value
    }

    /// Page history through the helper and wait for the matching window.
    /// Fetches for one conversation run one at a time to preserve cursor order.
    pub(crate) async fn fetch_through_helper(
        &self,
        account: &str,
        conversation: &str,
        limit: u32,
        cursor: Option<String>,
    ) -> Result<(), HelperCallError> {
        struct FetchWaiterGuard(MessagingHub);
        impl Drop for FetchWaiterGuard {
            fn drop(&mut self) {
                self.0.inner.fetch_waiters.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let key = (account.to_string(), conversation.to_string());
        if self.inner.fetch_waiters.fetch_add(1, Ordering::Relaxed) >= MAX_IN_FLIGHT {
            self.inner.fetch_waiters.fetch_sub(1, Ordering::Relaxed);
            return Err(HelperCallError::Busy);
        }
        let _waiter_guard = FetchWaiterGuard(self.clone());
        self.fetch_serialized(&key, account, conversation, limit, cursor)
            .await
    }

    async fn fetch_serialized(
        &self,
        key: &(String, String),
        account: &str,
        conversation: &str,
        limit: u32,
        cursor: Option<String>,
    ) -> Result<(), HelperCallError> {
        struct SerializerGuard {
            hub: MessagingHub,
            key: (String, String),
            disarmed: bool,
        }
        impl Drop for SerializerGuard {
            fn drop(&mut self) {
                if self.disarmed {
                    return;
                }
                let hub = self.hub.clone();
                let key = self.key.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        hub.release_serializer(&key).await;
                    });
                }
            }
        }
        struct ActiveFetchGuard {
            hub: MessagingHub,
            key: (String, String),
            fetch_id: u64,
            disarmed: bool,
        }
        impl Drop for ActiveFetchGuard {
            fn drop(&mut self) {
                if self.disarmed {
                    return;
                }
                let hub = self.hub.clone();
                let key = self.key.clone();
                let fetch_id = self.fetch_id;
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        hub.take_fetch(&key, fetch_id).await;
                    });
                }
            }
        }
        let serial_key = (account.to_string(), String::new());
        let serializer = {
            let mut locks = self.inner.fetch_locks.lock().await;
            let serializer = locks
                .entry(serial_key.clone())
                .or_insert_with(|| FetchSerializer {
                    lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
                    waiters: 0,
                });
            serializer.waiters += 1;
            serializer.lock.clone()
        };
        let mut serializer_guard = SerializerGuard {
            hub: self.clone(),
            key: serial_key.clone(),
            disarmed: false,
        };
        let _guard = serializer.lock().await;
        let fetch_id = self.inner.counter.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            self.inner
                .fetches
                .lock()
                .await
                .insert(key.clone(), (fetch_id, limit, cursor.clone(), tx));
        }
        let mut fetch_guard = ActiveFetchGuard {
            hub: self.clone(),
            key: key.clone(),
            fetch_id,
            disarmed: false,
        };
        if let Err(error) = self
            .submit(HelperCommand::FetchHistory {
                account: account.into(),
                conversation: conversation.into(),
                limit,
                cursor,
                fetch_id: Some(fetch_id),
            })
            .await
        {
            fetch_guard.disarmed = true;
            self.take_fetch(key, fetch_id).await;
            serializer_guard.disarmed = true;
            self.release_serializer(&serial_key).await;
            return Err(error);
        }
        let outcome = match tokio::time::timeout(COMMAND_TIMEOUT, rx).await {
            Ok(Ok(Ok(()))) => {
                fetch_guard.disarmed = true;
                Ok(())
            }
            Ok(Ok(Err(()))) | Ok(Err(_)) => {
                fetch_guard.disarmed = true;
                Err(HelperCallError::Unavailable)
            }
            Err(_) => {
                // Drop only our own waiter. Without this, the next
                // page_complete would consume a completion that
                // belongs to a later fetch.
                fetch_guard.disarmed = true;
                self.take_fetch(key, fetch_id).await;
                Err(HelperCallError::Timeout)
            }
        };
        serializer_guard.disarmed = true;
        self.release_serializer(&serial_key).await;
        outcome
    }

    /// Decrement one serializer's waiter count, removing the entry
    /// when the last waiter leaves so the map cannot grow with the
    /// number of conversations ever fetched.
    async fn release_serializer(&self, key: &(String, String)) {
        let mut locks = self.inner.fetch_locks.lock().await;
        if let Some(serializer) = locks.get_mut(key) {
            serializer.waiters = serializer.waiters.saturating_sub(1);
            if serializer.waiters == 0 {
                locks.remove(key);
            }
        }
    }

    /// Remove one fetch waiter, but only if it is still ours.
    async fn take_fetch(&self, key: &(String, String), fetch_id: u64) {
        let mut fetches = self.inner.fetches.lock().await;
        if fetches
            .get(key)
            .is_some_and(|(id, _, _, _)| *id == fetch_id)
        {
            fetches.remove(key);
            self.inner.archive_pages.lock().await.remove(&(
                key.0.clone(),
                key.1.clone(),
                Some(fetch_id),
            ));
            self.inner.page_floors.lock().await.remove(&(
                key.0.clone(),
                key.1.clone(),
                Some(fetch_id),
            ));
        }
    }

    async fn complete_request(&self, request_id: &str, result: Result<(), String>) {
        if let Some(sender) = self.inner.pending.lock().await.remove(request_id) {
            let _ = sender.send(result.map_err(HelperCallError::Rejected));
        }
    }

    async fn complete_fetch(&self, account: &str, conversation: &str, fetch_id: Option<u64>) {
        let key = (account.to_string(), conversation.to_string());
        let mut fetches = self.inner.fetches.lock().await;
        let matched = fetches
            .get(&key)
            .is_some_and(|(expected, _, _, _)| fetch_id == Some(*expected));
        if matched && let Some((_, _, _, waiter)) = fetches.remove(&key) {
            let _ = waiter.send(Ok(()));
        }
    }

    async fn fail_fetches(&self) {
        self.inner.archive_pages.lock().await.clear();
        self.inner.page_floors.lock().await.clear();
        for (_, (_, _, _, waiter)) in self.inner.fetches.lock().await.drain() {
            let _ = waiter.send(Err(()));
        }
    }

    async fn fail_fetch(&self, fetch_id: u64) {
        let key = {
            let fetches = self.inner.fetches.lock().await;
            fetches
                .iter()
                .find_map(|(key, (id, _, _, _))| (*id == fetch_id).then(|| key.clone()))
        };
        let Some(key) = key else {
            return;
        };
        let mut fetches = self.inner.fetches.lock().await;
        if fetches
            .get(&key)
            .is_some_and(|(id, _, _, _)| *id == fetch_id)
            && let Some((_, _, _, waiter)) = fetches.remove(&key)
        {
            let _ = waiter.send(Err(()));
        }
        drop(fetches);
        self.inner.archive_pages.lock().await.remove(&(
            key.0.clone(),
            key.1.clone(),
            Some(fetch_id),
        ));
        self.inner
            .page_floors
            .lock()
            .await
            .remove(&(key.0, key.1, Some(fetch_id)));
    }

    async fn fail_all(&self) {
        for (_, sender) in self.inner.pending.lock().await.drain() {
            let _ = sender.send(Err(HelperCallError::Unavailable));
        }
        self.inner.message_lookups.lock().await.clear();
        self.fail_fetches().await;
        // A dead helper never closes its open generations. Drop them so
        // the next helper generation starts from clean buffers instead
        // of reconciling against a stale partial set.
        self.inner.conversation_syncs.lock().await.clear();
        self.inner.window_syncs.lock().await.clear();
    }

    /// Accumulate one conversation chunk into its generation buffer.
    /// Returns `false` when the buffer overflowed and the caller must
    /// fall back to immediate handling for this chunk.
    async fn accumulate_conversations(
        &self,
        account: &str,
        generation: u64,
        ids: HashSet<String>,
    ) -> bool {
        let mut syncs = self.inner.conversation_syncs.lock().await;
        match syncs.get_mut(account) {
            Some((open, keep)) if *open == generation => {
                keep.extend(ids);
            }
            _ => {
                if syncs.contains_key(account) {
                    warn!("conversation generation changed mid-sync; restarting buffer");
                }
                syncs.insert(account.to_string(), (generation, ids));
            }
        }
        if syncs
            .get(account)
            .is_some_and(|(_, keep)| keep.len() > MAX_GENERATION_IDS)
        {
            warn!("conversation generation overflowed; falling back to per-chunk handling");
            syncs.remove(account);
            return false;
        }
        true
    }

    /// Close one conversation generation, returning the accumulated
    /// keep-set for a single reconcile. `None` means the generation
    /// was unknown or overflowed: reconcile against this chunk alone.
    async fn close_conversations(
        &self,
        account: &str,
        generation: u64,
        ids: HashSet<String>,
    ) -> Option<HashSet<String>> {
        let mut syncs = self.inner.conversation_syncs.lock().await;
        match syncs.remove(account) {
            Some((open, mut keep)) if open == generation => {
                keep.extend(ids);
                Some(keep)
            }
            _ => {
                warn!(
                    "conversation generation closed without matching open; reconciling chunk alone"
                );
                None
            }
        }
    }

    /// Fold a live (ungrouped) conversation into any open generation so
    /// the closing reconcile does not treat it as stale.
    async fn note_live_conversation(&self, account: &str, id: &str) {
        let mut syncs = self.inner.conversation_syncs.lock().await;
        if let Some((_, keep)) = syncs.get_mut(account) {
            keep.insert(id.to_string());
        }
    }

    /// Fold a live conversation removal into any open generation.
    async fn note_removed_conversation(&self, account: &str, id: &str) {
        let mut syncs = self.inner.conversation_syncs.lock().await;
        if let Some((_, keep)) = syncs.get_mut(account) {
            keep.remove(id);
        }
    }

    /// Accumulate one message-window chunk. Contract mirrors
    /// [`Self::accumulate_conversations`].
    async fn accumulate_window(
        &self,
        account: &str,
        conversation: &str,
        generation: u64,
        ids: HashSet<String>,
    ) -> bool {
        let key = (account.to_string(), conversation.to_string());
        let mut syncs = self.inner.window_syncs.lock().await;
        match syncs.get_mut(&key) {
            Some((open, keep)) if *open == generation => {
                keep.extend(ids);
            }
            _ => {
                if syncs.contains_key(&key) {
                    warn!("window generation changed mid-sync; restarting buffer");
                }
                syncs.insert(key.clone(), (generation, ids));
            }
        }
        if syncs
            .get(&key)
            .is_some_and(|(_, keep)| keep.len() > MAX_GENERATION_IDS)
        {
            warn!("window generation overflowed; falling back to per-chunk handling");
            syncs.remove(&key);
            return false;
        }
        true
    }

    /// Close one window generation. Contract mirrors
    /// [`Self::close_conversations`].
    async fn close_window(
        &self,
        account: &str,
        conversation: &str,
        generation: u64,
        ids: HashSet<String>,
    ) -> Option<HashSet<String>> {
        let key = (account.to_string(), conversation.to_string());
        let mut syncs = self.inner.window_syncs.lock().await;
        match syncs.remove(&key) {
            Some((open, mut keep)) if open == generation => {
                keep.extend(ids);
                Some(keep)
            }
            _ => {
                warn!("window generation closed without matching open; reconciling chunk alone");
                None
            }
        }
    }

    /// Fold a live (ungrouped) message into any open window generation.
    async fn note_live_message(&self, account: &str, conversation: &str, id: &str) {
        let key = (account.to_string(), conversation.to_string());
        let mut syncs = self.inner.window_syncs.lock().await;
        if let Some((_, keep)) = syncs.get_mut(&key) {
            keep.insert(id.to_string());
        }
    }

    /// Track the oldest normalized message of the in-progress page.
    async fn accumulate_page_floor(
        &self,
        account: &str,
        conversation: &str,
        fetch_id: Option<u64>,
        messages: &[(Option<i64>, String)],
    ) {
        let key = (account.to_string(), conversation.to_string(), fetch_id);
        let mut floors = self.inner.page_floors.lock().await;
        for (sent_at, id) in messages {
            let candidate = (*sent_at, id.clone());
            match floors.get_mut(&key) {
                Some(floor) => {
                    if candidate < *floor {
                        *floor = candidate;
                    }
                }
                None => {
                    floors.insert(key.clone(), candidate);
                }
            }
        }
    }

    /// Take the page's oldest message id and reset the floor. Called
    /// when the closing chunk's cursor arrives, or when a page ends
    /// without one.
    async fn take_page_floor(
        &self,
        account: &str,
        conversation: &str,
        fetch_id: Option<u64>,
    ) -> Option<String> {
        self.inner
            .page_floors
            .lock()
            .await
            .remove(&(account.to_string(), conversation.to_string(), fetch_id))
            .map(|(_, id)| id)
    }

    /// The fetch id an outstanding history fetch expects, if any.
    async fn expected_fetch(&self, account: &str, conversation: &str) -> Option<u64> {
        self.inner
            .fetches
            .lock()
            .await
            .get(&(account.to_string(), conversation.to_string()))
            .map(|(id, _, _, _)| *id)
    }

    async fn set_connection(
        &self,
        name: Option<String>,
        sender: Option<mpsc::Sender<HelperCommand>>,
    ) {
        let mut current_name = self.inner.helper_name.lock().await;
        let mut current_sender = self.inner.sender.lock().await;
        *current_name = name;
        *current_sender = sender;
    }

    #[cfg(test)]
    pub(crate) async fn set_sender(&self, sender: Option<mpsc::Sender<HelperCommand>>) {
        *self.inner.sender.lock().await = sender;
    }

    #[cfg(test)]
    pub(crate) async fn set_helper_name(&self, name: Option<String>) {
        *self.inner.helper_name.lock().await = name;
    }
}

struct CatchupTask(tokio::task::JoinHandle<()>);
impl Drop for CatchupTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) fn spawn_supervisor(
    state: Arc<std::sync::RwLock<StateStore>>,
    events: broadcast::Sender<StateEvent>,
    hub: MessagingHub,
) -> tokio::task::JoinHandle<()> {
    spawn_supervisor_with(state, events, hub, |cmd_rx, evt_tx| {
        tokio::spawn(handover_google_messages::service::run(cmd_rx, evt_tx))
    })
}

pub(crate) fn spawn_supervisor_with<F>(
    state: Arc<std::sync::RwLock<StateStore>>,
    events: broadcast::Sender<StateEvent>,
    hub: MessagingHub,
    mut start_service: F,
) -> tokio::task::JoinHandle<()>
where
    F: FnMut(
            mpsc::Receiver<HelperCommand>,
            mpsc::Sender<HelperEvent>,
        ) -> tokio::task::JoinHandle<()>
        + Send
        + 'static,
{
    tokio::spawn(async move {
        let catchup_hub = hub.clone();
        let catchup_state = state.clone();
        let catchup_task = CatchupTask(tokio::spawn(async move {
            catchup_hub.catch_up(&catchup_state).await;
        }));
        let mut restarts: u32 = 0;
        loop {
            if hub.is_shutdown() {
                break;
            }
            hub.wait_for_setup().await;
            if hub.is_shutdown() {
                break;
            }
            {
                let setup = hub.inner.setup.lock().await;
                if setup.is_some() {
                    continue;
                }
                hub.inner.helper_running.store(true, Ordering::Release);
            }
            let (cmd_tx, cmd_rx) = mpsc::channel::<HelperCommand>(128);
            let (evt_tx, mut evt_rx) = mpsc::channel::<HelperEvent>(128);
            let service_task = start_service(cmd_rx, evt_tx);
            let handshake = async {
                cmd_tx
                    .send(HelperCommand::Hello)
                    .await
                    .map_err(|_| "messaging service closed before handshake")?;
                match tokio::time::timeout(HANDSHAKE_TIMEOUT, evt_rx.recv()).await {
                    Ok(Some(HelperEvent::Hello {
                        helper_protocol,
                        name,
                    })) if helper_protocol == HELPER_PROTOCOL => Ok(name),
                    Ok(Some(HelperEvent::Hello { .. })) => {
                        Err("messaging service protocol version mismatch")
                    }
                    Ok(Some(_)) => Err("messaging service sent unexpected handshake event"),
                    Ok(None) => Err("messaging service exited before handshake"),
                    Err(_) => Err("messaging service handshake timed out"),
                }
            }
            .await;
            match handshake {
                Ok(name) => {
                    info!(service = %name, "messaging service connected");
                    let started = std::time::Instant::now();
                    run_session(&state, &events, &hub, name, cmd_tx, evt_rx, service_task).await;
                    hub.fail_all().await;
                    crate::outgoing::mark_unknown(&state, &events);
                    if hub.is_shutdown() {
                        break;
                    }
                    mark_helper_accounts_down(&state, &events);
                    hub.inner.helper_running.store(false, Ordering::Release);
                    hub.inner.helper_stopped.notify_one();
                    if hub.inner.setup.lock().await.is_some() {
                        restarts = 0;
                        continue;
                    }
                    if started.elapsed() >= STABLE_SESSION {
                        restarts = 0;
                    }
                }
                Err(error) => {
                    drop(cmd_tx);
                    service_task.abort();
                    let _ = service_task.await;
                    hub.inner.helper_running.store(false, Ordering::Release);
                    hub.inner.helper_stopped.notify_one();
                    warn!(%error, "messaging service unavailable; retrying");
                }
            }
            restarts += 1;
            tokio::select! {
                _ = tokio::time::sleep(backoff_delay(restarts)) => {},
                _ = hub.inner.setup_changed.notified() => {},
            }
        }
        catchup_task.0.abort();
    })
}

async fn run_session(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    hub: &MessagingHub,
    name: String,
    service_cmd: mpsc::Sender<HelperCommand>,
    mut service_events: mpsc::Receiver<HelperEvent>,
    service_task: tokio::task::JoinHandle<()>,
) {
    hub.inner.inventory_ready.lock().await.clear();
    hub.inner.catchup.lock().await.clear();
    let (tx, mut rx) = mpsc::channel::<HelperCommand>(128);
    hub.set_connection(Some(name), Some(tx)).await;
    let known: Vec<MessagingAccountId> = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .snapshot_accounts()
        .into_iter()
        .map(|account| account.id)
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    for account in &known {
        seen.insert(account.as_str().to_string());
        let _ = hub
            .fire(HelperCommand::Sync {
                account: account.as_str().into(),
            })
            .await;
    }
    loop {
        if hub.inner.setup.lock().await.is_some() {
            break;
        }
        tokio::select! {
            _ = hub.inner.setup_changed.notified() => {
                continue;
            }
            command = rx.recv() => {
                match command {
                    Some(command) => {
                        tracing::debug!(command = %redact_command(&command), "messaging command");
                        if service_cmd.send(command).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            event = service_events.recv() => {
                match event {
                    Some(event) => {
                        tracing::debug!(event = %event_ids(&event), "messaging event");
                        ingest_event(state, events, hub, &mut seen, event).await;
                    }
                    None => break,
                }
            }
        }
    }
    hub.set_connection(None, None).await;
    let _ = service_cmd.try_send(HelperCommand::Shutdown);
    drop(service_cmd);
    let _ = tokio::time::timeout(Duration::from_secs(5), service_task).await;
}

pub(crate) fn validate_login_bundle(bundle_b64: &str) -> Result<(), HelperCallError> {
    if bundle_b64.is_empty() || bundle_b64.len() > MAX_BUNDLE_BYTES {
        return Err(HelperCallError::BadBundle);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
