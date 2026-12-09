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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use handover_core::{
    ConversationEvent, ConversationId, MessageEvent, MessageId, MessageStatusUpdate,
    MessagingAccountEvent, MessagingAccountId, MessagingEvent, PairingPrompt, ReadState,
    TypingState,
};
use handover_gmessages::MAX_BUNDLE_BYTES;
use handover_gmessages::contract::{HelperCommand, HelperEvent, WireMessage};
use handover_gmessages::normalize::{
    event_ids, normalize_account, normalize_conversation, normalize_message, parse_status,
    resolve_sender,
};
use handover_gmessages::staging::{
    adapter_staging_directory, default_staging_directory, import_staged_path,
    imported_staging_directory,
};
use handover_gmessages::supervisor::{
    HelperProcess, SpawnError, backoff_delay, find_helper, redact_command,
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
const DORMANT_RETRY: Duration = Duration::from_secs(30);
/// A helper session that survives this long counts as healthy and
/// resets the restart backoff. Shorter sessions keep counting up.
const STABLE_SESSION: Duration = Duration::from_secs(60);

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
            == Some(handover_gmessages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME)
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
            if handover_gmessages::contract::is_native_browser_login_bundle(bundle_b64))
        {
            // Select identity and sender from the same supervisor generation.
            // A restart after the IPC preflight must not reroute browser proof.
            let name = self.inner.helper_name.lock().await;
            let sender = self.inner.sender.lock().await;
            if name.as_deref()
                != Some(handover_gmessages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME)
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
            let Some(path) = find_helper() else {
                tokio::time::sleep(DORMANT_RETRY).await;
                continue;
            };
            {
                let setup = hub.inner.setup.lock().await;
                if setup.is_some() {
                    continue;
                }
                hub.inner.helper_running.store(true, Ordering::Release);
            }
            match HelperProcess::spawn(&path).await {
                Ok(process) => {
                    info!(helper = %process.name, "messaging helper connected");
                    let started = std::time::Instant::now();
                    run_session(&state, &events, &hub, process).await;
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
                    // Only a session that stayed up earns a reset. A
                    // helper that handshakes and then crashes repeatedly
                    // must back off progressively instead of respawning
                    // every couple of seconds forever.
                    if started.elapsed() >= STABLE_SESSION {
                        restarts = 0;
                    }
                }
                Err(error) => {
                    hub.inner.helper_running.store(false, Ordering::Release);
                    hub.inner.helper_stopped.notify_one();
                    warn!(%error, "messaging helper unavailable; retrying");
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
    mut process: HelperProcess,
) {
    hub.inner.inventory_ready.lock().await.clear();
    hub.inner.catchup.lock().await.clear();
    let (tx, mut rx) = mpsc::channel::<HelperCommand>(128);
    hub.set_connection(Some(process.name.clone()), Some(tx))
        .await;
    // Catch-up: ask the helper to re-emit authoritative state for every
    // account we know. Unknown accounts announce themselves via Account.
    let known: Vec<MessagingAccountId> = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .snapshot_accounts()
        .into_iter()
        .map(|account| account.id)
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    // Catch-up: ask the helper to re-emit authoritative state for every
    // account we know before serving new events.
    for account in &known {
        seen.insert(account.as_str().to_string());
        let _ = hub
            .fire(HelperCommand::Sync {
                account: account.as_str().into(),
            })
            .await;
    }
    // Outbound pump and inbound reader share one mutable borrow of the
    // helper process inside a single select loop.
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
                        // Login bundles are redacted; everything else is ids.
                        tracing::debug!(command = %redact_command(&command), "helper command");
                        if process.send(&command).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            event = process.next_event() => {
                match event {
                    Ok(Some(event)) => {
                        tracing::debug!(event = %event_ids(&event), "helper event");
                        ingest_event(state, events, hub, &mut seen, event).await;
                    }
                    Ok(None) => break,
                    Err(SpawnError::Io(error)) => {
                        warn!(%error, "messaging helper event stream failed; restarting helper");
                        break;
                    }
                    Err(error) => {
                        warn!(%error, "dropping malformed helper message");
                    }
                }
            }
        }
    }
    hub.set_connection(None, None).await;
    // Await exit even if EOF won the race with a setup request. The lease
    // must not acknowledge while an old child can still receive messages.
    process.shutdown().await;
}

async fn ingest_event(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    hub: &MessagingHub,
    seen: &mut HashSet<String>,
    event: HelperEvent,
) {
    match event {
        HelperEvent::Hello { .. } => {}
        HelperEvent::Account {
            account,
            label,
            connected,
            authenticated,
        } => {
            seen.insert(account.clone());
            match normalize_account(&account, &label, connected, authenticated) {
                Ok(record) => {
                    let id = record.id.clone();
                    if !connected || !authenticated {
                        clear_account_typing(state, events, &id);
                    }
                    let previous = state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .messaging()
                        .account(&id)
                        .cloned();
                    let known = previous.is_some();
                    let came_online = connected
                        && authenticated
                        && previous
                            .as_ref()
                            .is_none_or(|record| !record.connected || !record.authenticated);
                    let change = if known {
                        MessagingAccountEvent::Updated(record)
                    } else {
                        MessagingAccountEvent::Added(record)
                    };
                    apply_backend_event(
                        state,
                        events,
                        StateEvent::Messaging(MessagingEvent::Account(change)),
                    );
                    if came_online {
                        hub.schedule_catchup(id.clone()).await;
                    }
                    if !known {
                        // Fresh account (e.g. just logged in): ask the helper
                        // for its authoritative state now; session-start
                        // catch-up only covered previously known accounts.
                        let _ = hub
                            .fire(HelperCommand::Sync {
                                account: id.as_str().into(),
                            })
                            .await;
                    }
                }
                Err(error) => warn!(%error, "dropping invalid account record"),
            }
        }
        HelperEvent::AccountRemoved { account } => {
            let workspace = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_workspace
                .clone();
            if workspace.remove_account(account.clone()).await.is_err() {
                warn!("could not remove local messaging workspace data");
            }
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            if let Some(archive) = archive
                && archive.remove(account.clone(), None).await.is_err()
            {
                warn!("could not remove archived messaging data");
            }

            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Account(MessagingAccountEvent::Removed(
                    MessagingAccountId::new(account),
                ))),
            );
            if let Err(error) = crate::outgoing::persist(state).await {
                warn!(%error, "could not persist outgoing account removal");
            }
        }
        HelperEvent::Pairing { account, prompt } => {
            if prompt.len() > 512 {
                warn!("dropping oversized pairing prompt");
                return;
            }
            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Pairing(PairingPrompt {
                    account_id: MessagingAccountId::new(account),
                    prompt,
                })),
            );
        }
        HelperEvent::Conversations {
            account,
            conversations,
            full,
            generation,
        } => {
            if full && generation.is_none() {
                warn!("dropping conversation snapshot without generation");
                return;
            }
            let account_id = MessagingAccountId::new(account.clone());
            let mut announced = HashSet::new();
            for wire in conversations {
                match normalize_conversation(&account_id, wire) {
                    Ok(mut record) => {
                        let id = record.id.clone();
                        announced.insert(id.local_id.clone());
                        let previous = state
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .messaging()
                            .conversation(&id)
                            .cloned();
                        let change = if let Some(previous) = previous {
                            // Conversation metadata does not attest that an older
                            // history page is exhausted. Only page events replace
                            // the daemon's normalized history position.
                            record.cursor = previous.cursor;
                            ConversationEvent::Updated(record)
                        } else {
                            ConversationEvent::Added(record)
                        };
                        hub.note_live_conversation(&account, &id.local_id).await;
                        apply_backend_event(
                            state,
                            events,
                            StateEvent::Messaging(MessagingEvent::Conversation(change)),
                        );
                    }
                    Err(error) => warn!(%error, "dropping invalid conversation record"),
                }
            }
            // Reconcile removals only against a complete set. Intermediate
            // generation chunks merge; reconciling them would briefly
            // remove threads that arrive in later chunks and destroy
            // their cached messages, reads, and statuses.
            match (generation, full) {
                (Some(generation), false) => {
                    if !hub
                        .accumulate_conversations(&account, generation, announced.clone())
                        .await
                    {
                        reconcile_against(state, events, &account_id, &announced).await;
                    }
                }
                (Some(generation), true) => {
                    match hub
                        .close_conversations(&account, generation, announced.clone())
                        .await
                    {
                        Some(keep) => {
                            reconcile_against(state, events, &account_id, &keep).await;
                        }
                        None => {
                            reconcile_against(state, events, &account_id, &announced).await;
                        }
                    }
                }
                (None, _) => {}
            }
            {
                let id = MessagingAccountId::new(account.clone());
                let first_inventory = hub.inner.inventory_ready.lock().await.insert(id.clone());
                let online = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .account(&id)
                    .is_some_and(|record| record.connected && record.authenticated);
                if online && (first_inventory || full) {
                    hub.schedule_catchup(id).await;
                }
            }
        }
        HelperEvent::ConversationRemoved {
            account,
            conversation,
        } => {
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            if let Some(archive) = archive
                && archive
                    .remove(account.clone(), Some(conversation.clone()))
                    .await
                    .is_err()
            {
                warn!("could not remove archived messaging data");
            }

            hub.note_removed_conversation(&account, &conversation).await;
            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Conversation(ConversationEvent::Removed(
                    ConversationId::new(MessagingAccountId::new(account), conversation),
                ))),
            );
        }
        HelperEvent::MessageLookup {
            account,
            conversation,
            message,
            fetch_id,
        } => {
            let target = hub
                .inner
                .message_lookups
                .lock()
                .await
                .iter()
                .find(|(_, lookup)| lookup.fetch_id == fetch_id)
                .map(|(id, _)| id.clone());
            let Some(target) = target else {
                return;
            };
            let normalized = if target.conversation_id.account_id.as_str() != account
                || target.conversation_id.local_id != conversation
            {
                Err(())
            } else if let Some(wire) = message {
                normalize_message(&target.conversation_id, scrub_staged_paths(wire))
                    .map_err(|_| ())
                    .and_then(|mut message| {
                        if message.id != target {
                            return Err(());
                        }
                        if let Some(conversation) = state
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .messaging()
                            .conversation(&target.conversation_id)
                        {
                            resolve_sender(&mut message, conversation);
                        }
                        Ok(Some(message))
                    })
            } else {
                Ok(None)
            };
            if let Ok(Some(message)) = &normalized {
                let loaded = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .message(&message.id)
                    .is_some();
                if loaded {
                    apply_backend_event(
                        state,
                        events,
                        StateEvent::Messaging(MessagingEvent::Message(MessageEvent::Updated(
                            message.clone(),
                        ))),
                    );
                }
                let archive = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .message_archive
                    .clone();
                if let Some(archive) = archive {
                    let _ = archive.merge(vec![message.clone()]).await;
                }
            }
            let mut lookups = hub.inner.message_lookups.lock().await;
            if lookups
                .get(&target)
                .is_some_and(|lookup| lookup.fetch_id == fetch_id)
                && let Some(lookup) = lookups.remove(&target)
            {
                let _ = lookup.result.send(Some(normalized));
            }
        }
        HelperEvent::Messages {
            account,
            conversation,
            messages,
            full,
            cursor_next,
            page_complete,
            generation,
            fetch_id,
        } => {
            if full && generation.is_none() {
                warn!("dropping message snapshot without generation");
                return;
            }
            let conversation_id = ConversationId::new(
                MessagingAccountId::new(account.clone()),
                conversation.clone(),
            );
            // Helper cursors contain backend-private relay details. Public
            // paging uses the oldest normalized message id; the helper can
            // recover its private timestamp from its own cache.
            let mut normalized = Vec::with_capacity(messages.len());
            for wire in messages {
                let wire = scrub_staged_paths(wire);
                match normalize_message(&conversation_id, wire) {
                    Ok(mut message) => {
                        if let Some(conversation) = state
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .messaging()
                            .conversation(&conversation_id)
                            .cloned()
                        {
                            resolve_sender(&mut message, &conversation);
                        }
                        normalized.push(message);
                    }
                    Err(error) => warn!(%error, "dropping invalid message record"),
                }
            }
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            if let Some(archive) = &archive
                && archive.merge(normalized.clone()).await.is_err()
            {
                warn!("could not archive message updates");
            }
            // The public cursor comes from the complete accumulated page:
            // only the closing chunk carries `cursor_next`, but older
            // chunks hold older messages. Accumulation is scoped to
            // real pages: an open generation, a page boundary, or an
            // outstanding fetch whose id matches this event. Ordinary
            // live traffic must not move it, and neither may one
            // fetch's pages contaminate another's.
            let expected = hub.expected_fetch(&account, &conversation).await;
            let fetch_matches = match (expected, fetch_id) {
                (Some(expected), Some(actual)) => expected == actual,
                _ => false,
            };
            let is_page = generation.is_some()
                || cursor_next
                    .as_deref()
                    .is_some_and(|cursor| !cursor.is_empty())
                || page_complete
                || fetch_matches;
            let archive_page = if archive.is_some() && fetch_matches {
                let key = (account.clone(), conversation.clone(), fetch_id);
                let mut pages = hub.inner.archive_pages.lock().await;
                let page = pages.entry(key.clone()).or_insert_with(|| Some(Vec::new()));
                if let Some(records) = page {
                    records.extend(normalized.iter().cloned());
                    if records.len() > 100 {
                        *page = None;
                    }
                }
                if page_complete {
                    pages.remove(&key).flatten()
                } else {
                    None
                }
            } else {
                None
            };
            if is_page {
                let floor_points: Vec<(Option<i64>, String)> = normalized
                    .iter()
                    .map(|message| (message.sent_at, message.id.local_id.clone()))
                    .collect();
                let floor_key = if fetch_matches { fetch_id } else { None };
                hub.accumulate_page_floor(&account, &conversation, floor_key, &floor_points)
                    .await;
            }
            let public_cursor = match cursor_next.filter(|cursor| !cursor.is_empty()) {
                Some(_) => {
                    let floor_key = if fetch_matches { fetch_id } else { None };
                    hub.take_page_floor(&account, &conversation, floor_key)
                        .await
                }
                None => {
                    if page_complete {
                        let floor_key = if fetch_matches { fetch_id } else { None };
                        hub.take_page_floor(&account, &conversation, floor_key)
                            .await;
                    }
                    None
                }
            };
            if let (Some(archive), Some(page)) = (&archive, archive_page) {
                let before = hub
                    .inner
                    .fetches
                    .lock()
                    .await
                    .get(&(account.clone(), conversation.clone()))
                    .filter(|(id, _, _, _)| Some(*id) == fetch_id)
                    .and_then(|(_, _, cursor, _)| cursor.clone());
                if archive
                    .store_page(conversation_id.clone(), before, page, public_cursor.clone())
                    .await
                    .is_err()
                {
                    warn!("could not archive completed history page");
                }
            }
            let conversation_record = {
                state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .conversation(&conversation_id)
                    .cloned()
            };
            let refresh_inside_window = !full
                && public_cursor.as_deref().is_some_and(|cursor| {
                    state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .messaging()
                        .history_cursor_is_inside_window(&conversation_id, cursor)
                });
            if let Some(mut record) = conversation_record {
                // Only page events move the history cursor. A live
                // message carries no cursor_next and must not clear
                // the older-history position readers depend on.
                // Refreshing a newer subset does not replace the older
                // boundary of the retained window, including known exhaustion.
                if is_page && !refresh_inside_window {
                    record.cursor = public_cursor;
                    apply_backend_event(
                        state,
                        events,
                        StateEvent::Messaging(MessagingEvent::Conversation(
                            ConversationEvent::Updated(record),
                        )),
                    );
                }
            }
            // Windows reconcile removals only against a complete set, for
            // the same reason as conversation lists: reconciling an
            // intermediate chunk would drop messages that arrive later.
            match (generation, full) {
                (Some(generation), true) => {
                    let announced: HashSet<String> = normalized
                        .iter()
                        .map(|message| message.id.local_id.clone())
                        .collect();
                    merge_messages(state, events, &conversation_id, normalized);
                    for id in &announced {
                        hub.note_live_message(&account, &conversation, id).await;
                    }
                    match hub
                        .close_window(&account, &conversation, generation, announced.clone())
                        .await
                    {
                        Some(keep) => {
                            let keep: std::collections::BTreeSet<String> =
                                keep.into_iter().collect();
                            let outcome = state
                                .write()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .messaging_mut()
                                .prune_window(&conversation_id, &keep);
                            publish_outcome(state, events, outcome).await;
                            if let Err(error) = crate::messaging_cache::persist(state) {
                                warn!(%error, "could not persist messaging cache");
                            }
                        }
                        None => {
                            // No matching open generation: this chunk is
                            // the only authoritative set available.
                            let keep: std::collections::BTreeSet<String> =
                                announced.into_iter().collect();
                            let outcome = state
                                .write()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .messaging_mut()
                                .prune_window(&conversation_id, &keep);
                            publish_outcome(state, events, outcome).await;
                            if let Err(error) = crate::messaging_cache::persist(state) {
                                warn!(%error, "could not persist messaging cache");
                            }
                        }
                    }
                }
                (Some(generation), false) => {
                    let announced: HashSet<String> = normalized
                        .iter()
                        .map(|message| message.id.local_id.clone())
                        .collect();
                    merge_messages(state, events, &conversation_id, normalized);
                    if !hub
                        .accumulate_window(&account, &conversation, generation, announced)
                        .await
                    {
                        state
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .messaging_mut()
                            .sort_window(&conversation_id);
                    }
                }
                (None, _) => {
                    for message in &normalized {
                        hub.note_live_message(&account, &conversation, &message.id.local_id)
                            .await;
                    }
                    merge_messages(state, events, &conversation_id, normalized);
                    state
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .messaging_mut()
                        .sort_window(&conversation_id);
                }
            }
            if page_complete && is_page {
                let fetched_limit =
                    hub.inner
                        .fetches
                        .lock()
                        .await
                        .get(&(account.clone(), conversation.clone()))
                        .filter(|(id, _, _, _)| Some(*id) == fetch_id)
                        .map_or(100, |(_, limit, _, _)| *limit) as usize;
                state
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging_mut()
                    .mark_history_loaded(&conversation_id, fetched_limit);
                if let Err(error) = crate::messaging_cache::persist(state) {
                    warn!(%error, "could not persist completed history page");
                }
            }
            if page_complete {
                hub.complete_fetch(&account, &conversation, fetch_id).await;
            }
        }
        HelperEvent::MessageRemoved {
            account,
            conversation,
            message,
        } => {
            let archive = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_archive
                .clone();
            if let Some(archive) = archive
                && archive
                    .remove_message(MessageId::new(
                        ConversationId::new(
                            MessagingAccountId::new(account.clone()),
                            conversation.clone(),
                        ),
                        message.clone(),
                    ))
                    .await
                    .is_err()
            {
                warn!("could not remove archived messaging data");
            }

            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Message(MessageEvent::Removed(
                    MessageId::new(
                        ConversationId::new(MessagingAccountId::new(account), conversation),
                        message,
                    ),
                ))),
            );
        }
        HelperEvent::SendStatus {
            request_id,
            account,
            conversation,
            message,
            status,
        } => {
            let operation = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .messaging()
                .outgoing(&request_id)
                .cloned();
            if let Some(operation) = operation
                && operation.conversation_id.account_id.as_str() == account
                && operation.conversation_id.local_id == conversation
                && message.as_ref().is_none_or(|id| {
                    !id.is_empty()
                        && id.len() <= handover_core::messaging::MAX_ID_LEN
                        && !id.chars().any(char::is_control)
                        && operation
                            .message_id
                            .as_ref()
                            .is_none_or(|known| known.local_id == *id)
                })
            {
                if status == "unknown" {
                    crate::outgoing::update(
                        state,
                        events,
                        &request_id,
                        handover_core::OutgoingOutcome::Unknown,
                        None,
                    );
                } else if let Ok(status) = parse_status(&status) {
                    let message_id =
                        message.map(|id| MessageId::new(operation.conversation_id, id));
                    crate::outgoing::update(
                        state,
                        events,
                        &request_id,
                        handover_core::OutgoingOutcome::Provider(status),
                        message_id,
                    );
                }
            }
        }
        HelperEvent::Status {
            account,
            conversation,
            message,
            status,
        } => match parse_status(&status) {
            Ok(parsed) => {
                let message_id = MessageId::new(
                    ConversationId::new(MessagingAccountId::new(&account), &conversation),
                    &message,
                );
                let operations = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .messaging()
                    .snapshot_outgoing();
                for operation in operations {
                    if operation.message_id.as_ref() == Some(&message_id) {
                        crate::outgoing::update(
                            state,
                            events,
                            &operation.id,
                            handover_core::OutgoingOutcome::Provider(parsed.clone()),
                            Some(message_id.clone()),
                        );
                    }
                }
                apply_backend_event(
                    state,
                    events,
                    StateEvent::Messaging(MessagingEvent::Status(MessageStatusUpdate {
                        message_id: MessageId::new(
                            ConversationId::new(MessagingAccountId::new(account), conversation),
                            message,
                        ),
                        status: parsed,
                    })),
                );
            }
            Err(error) => warn!(%error, "dropping unknown message status"),
        },
        HelperEvent::Diagnostic { code } => {
            // The contract admits only fixed enum values, never helper text.
            tracing::info!(?code, "messaging helper diagnostic");
        }
        HelperEvent::Typing {
            account,
            conversation,
            participants,
        } => {
            if participants.len() > 256 {
                warn!("dropping oversized typing update");
                return;
            }
            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Typing(TypingState {
                    conversation_id: ConversationId::new(
                        MessagingAccountId::new(account),
                        conversation,
                    ),
                    participant_ids: participants,
                })),
            );
        }
        HelperEvent::Read {
            account,
            conversation,
            last_read_message,
            unread,
        } => {
            let conversation_id =
                ConversationId::new(MessagingAccountId::new(account), conversation);
            apply_backend_event(
                state,
                events,
                StateEvent::Messaging(MessagingEvent::Read(ReadState {
                    conversation_id: conversation_id.clone(),
                    last_read_message_id: last_read_message
                        .map(|local_id| MessageId::new(conversation_id, local_id)),
                    unread,
                })),
            );
        }
        HelperEvent::CommandResult {
            request_id,
            ok,
            error,
        } => {
            hub.complete_request(
                &request_id,
                ok.then_some(()).ok_or_else(|| error.unwrap_or_default()),
            )
            .await;
        }
        HelperEvent::Error { message, fetch_id } => {
            // Helper text may contain credentials or message content. Keep
            // only stable metadata in the journal.
            // Match only fixed native diagnostics; never journal arbitrary helper text.
            let category = helper_error_category(&message);
            warn!(
                category,
                error_len = message.len(),
                "messaging helper error"
            );
            if let Some(fetch_id) = fetch_id {
                hub.inner
                    .message_lookups
                    .lock()
                    .await
                    .retain(|_, lookup| lookup.fetch_id != fetch_id);
                hub.fail_fetch(fetch_id).await;
            }
        }
    }
}

fn helper_error_category(message: &str) -> &'static str {
    match message {
        "native receive ended (session_protocol)" => "session_protocol",
        "native receive ended (session_expired)" => "session_expired",
        "native receive ended (invalid_origin)" => "invalid_origin",
        "native receive ended (invalid_frame)" => "invalid_frame",
        "native receive ended (invalid_bootstrap)" => "invalid_bootstrap",
        "native receive ended (invalid_endpoint)" => "invalid_endpoint",
        "native receive ended (no_pending_registration)" => "no_pending_registration",
        "native receive ended (registration_account_mismatch)" => "registration_account_mismatch",
        "native receive ended (session_store_failed)" => "session_store_failed",
        "native receive ended (ambiguous_registration)" => "ambiguous_registration",
        "native receive ended (daemon_unavailable)" => "daemon_unavailable",
        "native receive ended (registration_renewal_due)" => "registration_renewal_due",
        "native receive ended (receive_failed)" => "receive_failed",
        "native receive ended (no_eligible_phone)" => "no_eligible_phone",
        "native receive ended (ambiguous_phone)" => "ambiguous_phone",
        "native receive ended (pairing_failed)" => "pairing_failed",
        "native receive ended (network)" => "network",
        "native receive ended (http_error)" => "http_error",
        "native receive ended (response_too_large)" => "response_too_large",
        "native receive ended (rpc_error)" => "rpc_error",
        "native receive ended (rpc_reason, ApiKeyInvalid)" => "rpc_api_key_invalid",
        "native receive ended (rpc_reason, ApiKeyServiceBlocked)" => "rpc_api_key_service_blocked",
        "native receive ended (rpc_reason, ApiKeyHttpReferrerBlocked)" => {
            "rpc_api_key_http_referrer_blocked"
        }
        "native receive ended (rpc_reason, ApiKeyIpAddressBlocked)" => {
            "rpc_api_key_ip_address_blocked"
        }
        "native receive ended (rpc_reason, ApiKeyAndroidAppBlocked)" => {
            "rpc_api_key_android_app_blocked"
        }
        "native receive ended (rpc_reason, ApiKeyIosAppBlocked)" => "rpc_api_key_ios_app_blocked",
        "native receive ended (rpc_reason, ConsumerInvalid)" => "rpc_consumer_invalid",
        "native receive ended (rpc_reason, ServiceDisabled)" => "rpc_service_disabled",
        "native receive ended (rpc_status, Cancelled)" => "rpc_cancelled",
        "native receive ended (rpc_status, Unknown)" => "rpc_unknown",
        "native receive ended (rpc_status, InvalidArgument)" => "rpc_invalid_argument",
        "native receive ended (rpc_status, DeadlineExceeded)" => "rpc_deadline_exceeded",
        "native receive ended (rpc_status, NotFound)" => "rpc_not_found",
        "native receive ended (rpc_status, AlreadyExists)" => "rpc_already_exists",
        "native receive ended (rpc_status, PermissionDenied)" => "rpc_permission_denied",
        "native receive ended (rpc_status, Unauthenticated)" => "rpc_unauthenticated",
        "native receive ended (rpc_status, ResourceExhausted)" => "rpc_resource_exhausted",
        "native receive ended (rpc_status, FailedPrecondition)" => "rpc_failed_precondition",
        "native receive ended (rpc_status, Aborted)" => "rpc_aborted",
        "native receive ended (rpc_status, OutOfRange)" => "rpc_out_of_range",
        "native receive ended (rpc_status, Unimplemented)" => "rpc_unimplemented",
        "native receive ended (rpc_status, Internal)" => "rpc_internal",
        "native receive ended (rpc_status, Unavailable)" => "rpc_unavailable",
        "native receive ended (rpc_status, DataLoss)" => "rpc_data_loss",
        "native receive ended (native_error)" => "native_error",
        "native receive ended (registration_failed)" => "registration_failed",
        "native receive ended (registration_not_submitted)" => "registration_not_submitted",
        "native receive ended (unexpected_response)" => "unexpected_response",
        "native receive ended (invalid_credentials)" => "invalid_credentials",
        "native receive ended (credential_store_failed)" => "credential_store_failed",
        "native receive ended (credential_store, Missing)" => "credentials_missing",
        "native receive ended (credential_store, Locked)" => "credentials_locked",
        "native receive ended (credential_store, Unavailable)" => "credentials_unavailable",
        "native receive ended (credential_store, Timeout)" => "credentials_timeout",
        "native receive ended (credential_store, Invalid)" => "credentials_invalid",
        "native receive ended (credential_store, Ambiguous)" => "credentials_ambiguous",
        "native receive ended (receive_protocol, Malformed)" => "receive_malformed",
        "native receive ended (receive_protocol, TooLarge)" => "receive_payload_limit",
        "native receive ended (receive_protocol, Backpressure)" => "receive_backpressure",
        "native receive ended (receive_protocol, MissingStatus)" => "receive_eof_without_status",
        "native receive ended (receive_protocol, Truncated)" => "receive_eof_truncated",
        "native receive ended (receive_protocol, SessionTimeout)" => "receive_session_timeout",
        "native receive ended (receive_protocol, InactivityTimeout)" => {
            "receive_inactivity_timeout"
        }
        "native receive ended (receive_protocol, InvalidEvents)" => "receive_event_shape_invalid",
        "native receive ended (receive_protocol, InvalidEnvelope)" => "receive_invalid_envelope",
        "native receive ended (receive_protocol, InvalidPairingPayload)" => {
            "receive_invalid_pairing_payload"
        }
        "native receive ended (receive_protocol, MissingPairingBody)" => {
            "receive_missing_pairing_body"
        }
        "native receive ended (receive_protocol, EncryptedPairingBody)" => {
            "receive_encrypted_pairing_body"
        }
        "native receive ended (receive_protocol, AuxiliaryPairingBody)" => {
            "receive_auxiliary_pairing_body"
        }
        "native receive ended (receive_protocol, PairingBodyTooLarge)" => {
            "receive_pairing_body_too_large"
        }
        "native receive ended (receive_protocol, InvalidIdentifiers)" => {
            "receive_invalid_identifiers"
        }
        "native receive ended (receive_protocol, TooDeep)" => "receive_too_deep",
        "native receive ended (receive_protocol, Failed)" => "receive_failed",
        "native history content unavailable" => "history_page_unavailable",
        "native receive ended (timeout)" => "receive_timeout",

        "native receive ended (session_protocol, SendModel)" => "session_protocol_send_model",
        "native receive ended (session_protocol, SendReplyEncoding)" => {
            "session_protocol_send_reply_encoding"
        }
        "native receive ended (session_protocol, SendReplyIdentity)" => {
            "session_protocol_send_reply_identity"
        }
        "native receive ended (session_protocol, MissingSendResult)" => {
            "session_protocol_missing_send_result"
        }
        "native receive ended (session_protocol, UnknownSendResult)" => {
            "session_protocol_unknown_send_result"
        }
        "native receive ended (session_protocol, ActivationTransport)" => {
            "session_protocol_activation_transport"
        }
        "native receive ended (session_protocol, UpdateModel)" => "session_protocol_update_model",
        "native receive ended (session_protocol, UpdateAuthentication)" => {
            "session_protocol_update_authentication"
        }
        "native receive ended (session_protocol, UpdateStreamEnded)" => {
            "session_protocol_update_stream_ended"
        }
        "native receive ended (session_protocol, UnknownUpdateConversation)" => {
            "stale_conversation_inventory"
        }
        "native receive ended (session_protocol, ConversationTransport)" => {
            "session_protocol_conversation_transport"
        }
        "native receive ended (session_protocol, ConversationEncoding)" => {
            "session_protocol_conversation_encoding"
        }
        "native receive ended (session_protocol, ConversationCount)" => {
            "session_protocol_conversation_count"
        }
        "native receive ended (session_protocol, EmptyConversation)" => {
            "session_protocol_empty_conversation"
        }
        "native receive ended (session_protocol, OversizedConversation)" => {
            "session_protocol_oversized_conversation"
        }
        "native receive ended (session_protocol, ConversationCursor)" => {
            "session_protocol_conversation_cursor"
        }
        "native receive ended (session_protocol, PaginationLimit)" => {
            "session_protocol_pagination_limit"
        }
        "native receive ended (session_protocol, HistoryModel)" => "session_protocol_history_model",
        "native receive ended (session_protocol, UnsupportedHistoryContent)" => {
            "unsupported_history_content"
        }
        "native receive ended (session_protocol, ConversationModel)" => {
            "session_protocol_conversation_model"
        }
        "native receive ended (session_protocol, ParticipantIdentity)" => {
            "session_protocol_participant_identity"
        }
        "native receive ended (session_protocol, ParticipantAddressConflict)" => {
            "session_protocol_participant_address_conflict"
        }
        "native receive ended (session_protocol, InvalidUnreadCount)" => {
            "session_protocol_invalid_unread_count"
        }
        "native receive ended (session_protocol, ConversationText)" => {
            "session_protocol_conversation_text"
        }
        "native receive ended (session_protocol, ConversationIdentifier)" => {
            "session_protocol_conversation_identifier"
        }
        "native receive ended (session_protocol, TooManyParticipants)" => {
            "session_protocol_too_many_participants"
        }
        "native receive ended (session_protocol, MissingParticipants)" => {
            "session_protocol_missing_participants"
        }
        "native receive ended (session_protocol, DuplicateParticipants)" => {
            "session_protocol_duplicate_participants"
        }
        "native receive ended (session_protocol, DuplicateConversations)" => {
            "session_protocol_duplicate_conversations"
        }
        "native receive ended (session_protocol, ParticipantRoleConflict)" => {
            "session_protocol_participant_role_conflict"
        }
        "native receive ended (session_protocol, ParticipantNameConflict)" => {
            "session_protocol_participant_name_conflict"
        }
        "native receive ended (session_protocol, DirectParticipants)" => {
            "session_protocol_direct_participants"
        }
        "native receive ended (receive_protocol, SessionPreempted)" => "session_preempted",
        _ => "unclassified",
    }
}

/// Validate helper-reported staged paths before they enter daemon
/// state. Unverifiable paths are dropped; attachment metadata stays so the
/// client still sees that an attachment exists.
fn scrub_staged_paths(mut wire: WireMessage) -> WireMessage {
    let roots = [default_staging_directory(), adapter_staging_directory()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let import_directory = imported_staging_directory().ok();
    for attachment in &mut wire.attachments {
        if let Some(path) = attachment.staged_path.take() {
            let imported = import_directory
                .as_deref()
                .and_then(|directory| import_staged_path(&path, &roots, directory).ok());
            match imported {
                Some(valid) => attachment.staged_path = valid.to_str().map(str::to_string),
                None => warn!("dropping unverifiable staged attachment path"),
            }
        }
    }
    wire
}

/// Merge normalized messages without reconciling removals: upsert
/// each record as added or updated. Used for live events and for
/// generation chunks whose removals wait for the closing chunk.
fn merge_messages(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    conversation_id: &ConversationId,
    messages: Vec<handover_core::Message>,
) {
    for message in messages {
        let known = state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messaging()
            .message(&message.id)
            .is_some();
        let change = if known {
            MessageEvent::Updated(message)
        } else {
            MessageEvent::Added(message)
        };
        apply_backend_event(
            state,
            events,
            StateEvent::Messaging(MessagingEvent::Message(change)),
        );
    }
    state
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging_mut()
        .sort_window(conversation_id);
}

/// Remove stored conversations for one account that are absent from a
/// complete keep-set (one full list or one closed generation).
async fn reconcile_against(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    account_id: &MessagingAccountId,
    keep: &HashSet<String>,
) {
    let stale: Vec<ConversationId> = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .snapshot_conversations()
        .into_iter()
        .map(|conversation| conversation.id)
        .filter(|id| &id.account_id == account_id && !keep.contains(&id.local_id))
        .collect();
    let archive = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .message_archive
        .clone();
    for id in stale {
        if let Some(archive) = &archive
            && archive
                .remove(id.account_id.as_str().to_owned(), Some(id.local_id.clone()))
                .await
                .is_err()
        {
            warn!("could not remove archived messaging data");
        }
        apply_backend_event(
            state,
            events,
            StateEvent::Messaging(MessagingEvent::Conversation(ConversationEvent::Removed(id))),
        );
    }
}

/// Publish an already-applied reconcile outcome: translate each stored
/// change back into its event form so subscribers observe the same
/// authoritative window the daemon now holds.
async fn publish_outcome(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    outcome: crate::messaging::MessagingOutcome,
) {
    use crate::messaging::MessagingChange;
    let archive = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .message_archive
        .clone();
    for change in outcome.changes {
        crate::log_messaging_change(change.clone());
        let event = match &change {
            MessagingChange::MessageAdded(id) | MessagingChange::MessageUpdated(id) => {
                let guard = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match guard.messaging().message(id) {
                    Some(message) => {
                        let event = if matches!(change, MessagingChange::MessageAdded(_)) {
                            MessageEvent::Added(message.clone())
                        } else {
                            MessageEvent::Updated(message.clone())
                        };
                        Some(StateEvent::Messaging(MessagingEvent::Message(event)))
                    }
                    None => None,
                }
            }
            MessagingChange::MessageRemoved(id) => {
                if let Some(archive) = &archive
                    && archive.remove_message(id.clone()).await.is_err()
                {
                    warn!("could not remove archived messaging data");
                }
                Some(StateEvent::Messaging(MessagingEvent::Message(
                    MessageEvent::Removed(id.clone()),
                )))
            }
            _ => None,
        };
        if let Some(event) = event {
            publish_event(events, event);
        }
    }
}

fn clear_account_typing(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    account: &MessagingAccountId,
) {
    let typing = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .snapshot_typing();
    for typing in typing
        .into_iter()
        .filter(|typing| &typing.conversation_id.account_id == account)
    {
        apply_backend_event(
            state,
            events,
            StateEvent::Messaging(MessagingEvent::Typing(TypingState {
                conversation_id: typing.conversation_id,
                participant_ids: Vec::new(),
            })),
        );
    }
}

fn mark_helper_accounts_down(
    state: &Arc<std::sync::RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
) {
    let accounts: Vec<handover_core::MessagingAccount> = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .messaging()
        .snapshot_accounts();
    for mut account in accounts {
        clear_account_typing(state, events, &account.id);
        if !account.connected {
            continue;
        }
        account.connected = false;
        apply_backend_event(
            state,
            events,
            StateEvent::Messaging(MessagingEvent::Account(MessagingAccountEvent::Updated(
                account,
            ))),
        );
    }
    info!("messaging helper disconnected; accounts marked offline");
}

pub(crate) fn validate_login_bundle(bundle_b64: &str) -> Result<(), HelperCallError> {
    if bundle_b64.is_empty() || bundle_b64.len() > MAX_BUNDLE_BYTES {
        return Err(HelperCallError::BadBundle);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn setup_waits_for_stopped_helper_and_rejects_wrong_lease() {
        let hub = MessagingHub::new();
        let (sender, _receiver) = mpsc::channel(1);
        hub.set_connection(
            Some(handover_gmessages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME.into()),
            Some(sender),
        )
        .await;
        hub.inner.helper_running.store(true, Ordering::Release);
        let started = hub.inner.setup_changed.notified();
        let clone = hub.clone();
        let task = tokio::spawn(async move { clone.begin_setup().await });
        started.await;
        assert!(!task.is_finished());
        assert!(hub.end_setup("not-the-owner").await.is_err());
        assert!(matches!(
            hub.fire(HelperCommand::Sync {
                account: "test".into()
            })
            .await,
            Err(HelperCallError::Unavailable)
        ));
        hub.inner.helper_running.store(false, Ordering::Release);
        hub.inner.helper_stopped.notify_one();
        let lease = task.await.unwrap().unwrap();
        assert!(matches!(
            hub.begin_setup().await,
            Err(HelperCallError::Busy)
        ));
        hub.end_setup(&lease).await.unwrap();
        hub.fire(HelperCommand::Sync {
            account: "test".into(),
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn expired_setup_lease_restores_supervision_without_a_client() {
        let hub = MessagingHub::new();
        *hub.inner.setup.lock().await = Some(("expired".into(), tokio::time::Instant::now()));
        hub.wait_for_setup().await;
        assert!(hub.inner.setup.lock().await.is_none());
    }

    #[tokio::test]
    async fn helper_replacement_after_preflight_never_reroutes_browser_proof() {
        let hub = MessagingHub::new();
        let (native, mut native_rx) = mpsc::channel(1);
        hub.set_connection(
            Some(handover_gmessages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME.into()),
            Some(native),
        )
        .await;
        assert!(hub.accepts_native_browser_login().await);
        let (production, mut production_rx) = mpsc::channel(1);
        hub.set_connection(
            Some("handover-gmessages/production".into()),
            Some(production),
        )
        .await;
        let command = HelperCommand::Login {
            account: "gmessages-test".into(),
            bundle_b64: format!(
                "{}eA==",
                handover_gmessages::contract::NATIVE_BROWSER_LOGIN_BUNDLE_PREFIX
            ),
        };
        assert_eq!(hub.fire(command).await, Err(HelperCallError::BadBundle));
        assert!(native_rx.try_recv().is_err());
        assert!(production_rx.try_recv().is_err());
        hub.fire(HelperCommand::Hello).await.unwrap();
        assert!(matches!(
            production_rx.recv().await,
            Some(HelperCommand::Hello)
        ));
    }

    #[tokio::test]
    async fn native_browser_login_is_routed_only_to_the_in_tree_helper() {
        let hub = super::MessagingHub::new();
        assert!(!hub.accepts_native_browser_login().await);
        hub.set_helper_name(Some("handover-gmessages/production".into()))
            .await;
        assert!(!hub.accepts_native_browser_login().await);
        hub.set_helper_name(Some(
            handover_gmessages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME.into(),
        ))
        .await;
        assert!(hub.accepts_native_browser_login().await);
        hub.set_helper_name(None).await;
        assert!(!hub.accepts_native_browser_login().await);
    }

    #[tokio::test]
    async fn helper_exit_after_submission_does_not_claim_rejection() {
        let hub = super::MessagingHub::new();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        hub.set_sender(Some(sender)).await;
        let request_hub = hub.clone();
        let request = tokio::spawn(async move {
            request_hub
                .request_with_id("durable-send".into(), |request_id| {
                    handover_gmessages::contract::HelperCommand::SendText {
                        request_id,
                        account: "gmessages:test".into(),
                        conversation: "thread".into(),
                        text: "test".into(),
                        reply_to: None,
                    }
                })
                .await
        });
        receiver.recv().await.expect("send was submitted");
        hub.fail_all().await;
        assert!(matches!(
            request.await.unwrap(),
            Err(super::HelperCallError::Unavailable)
        ));
    }

    #[tokio::test]
    async fn missing_helper_is_known_not_to_have_received_send() {
        let hub = super::MessagingHub::new();
        let result = hub
            .request_with_id("durable-send".into(), |request_id| {
                handover_gmessages::contract::HelperCommand::SendText {
                    request_id,
                    account: "gmessages:test".into(),
                    conversation: "thread".into(),
                    text: "test".into(),
                    reply_to: None,
                }
            })
            .await;
        assert!(matches!(result, Err(super::HelperCallError::NotSubmitted)));
    }

    #[test]
    fn helper_diagnostics_distinguish_recovery_failures_without_echoing_payloads() {
        for (message, expected) in [
            (
                "native receive ended (registration_failed)",
                "registration_failed",
            ),
            (
                "native receive ended (registration_not_submitted)",
                "registration_not_submitted",
            ),
            (
                "native receive ended (unexpected_response)",
                "unexpected_response",
            ),
            (
                "native receive ended (invalid_credentials)",
                "invalid_credentials",
            ),
            (
                "native receive ended (credential_store_failed)",
                "credential_store_failed",
            ),
            (
                "native receive ended (credential_store, Missing)",
                "credentials_missing",
            ),
            (
                "native receive ended (credential_store, Locked)",
                "credentials_locked",
            ),
            (
                "native receive ended (credential_store, Unavailable)",
                "credentials_unavailable",
            ),
            (
                "native receive ended (credential_store, Timeout)",
                "credentials_timeout",
            ),
            (
                "native receive ended (credential_store, Invalid)",
                "credentials_invalid",
            ),
            (
                "native receive ended (credential_store, Ambiguous)",
                "credentials_ambiguous",
            ),
            ("private arbitrary helper text", "unclassified"),
            (
                "native receive ended (unexpected_response) private suffix",
                "unclassified",
            ),
        ] {
            assert_eq!(helper_error_category(message), expected);
        }
    }

    #[test]
    fn native_error_fixtures_are_complete_and_payloads_stay_unclassified() {
        let families: &[(&str, &[&str])] = &[
            (
                "rpc_reason",
                &[
                    "ApiKeyInvalid",
                    "ApiKeyServiceBlocked",
                    "ApiKeyHttpReferrerBlocked",
                    "ApiKeyIpAddressBlocked",
                    "ApiKeyAndroidAppBlocked",
                    "ApiKeyIosAppBlocked",
                    "ConsumerInvalid",
                    "ServiceDisabled",
                ],
            ),
            (
                "rpc_status",
                &[
                    "Cancelled",
                    "Unknown",
                    "InvalidArgument",
                    "DeadlineExceeded",
                    "NotFound",
                    "AlreadyExists",
                    "PermissionDenied",
                    "Unauthenticated",
                    "ResourceExhausted",
                    "FailedPrecondition",
                    "Aborted",
                    "OutOfRange",
                    "Unimplemented",
                    "Internal",
                    "Unavailable",
                    "DataLoss",
                ],
            ),
            (
                "session_protocol",
                &[
                    "SendModel",
                    "SendReplyEncoding",
                    "SendReplyIdentity",
                    "MissingSendResult",
                    "UnknownSendResult",
                    "ActivationTransport",
                    "UpdateModel",
                    "UpdateAuthentication",
                    "UpdateStreamEnded",
                    "UnknownUpdateConversation",
                    "ConversationTransport",
                    "ConversationEncoding",
                    "ConversationCount",
                    "EmptyConversation",
                    "OversizedConversation",
                    "ConversationCursor",
                    "PaginationLimit",
                    "HistoryModel",
                    "UnsupportedHistoryContent",
                    "ConversationModel",
                    "ParticipantIdentity",
                    "ParticipantAddressConflict",
                    "InvalidUnreadCount",
                    "ConversationText",
                    "ConversationIdentifier",
                    "TooManyParticipants",
                    "MissingParticipants",
                    "DuplicateParticipants",
                    "DuplicateConversations",
                    "ParticipantRoleConflict",
                    "ParticipantNameConflict",
                    "DirectParticipants",
                ],
            ),
            (
                "receive_protocol",
                &[
                    "Malformed",
                    "InvalidEvents",
                    "InvalidEnvelope",
                    "InvalidPairingPayload",
                    "MissingPairingBody",
                    "EncryptedPairingBody",
                    "AuxiliaryPairingBody",
                    "PairingBodyTooLarge",
                    "InvalidIdentifiers",
                    "TooLarge",
                    "TooDeep",
                    "Truncated",
                    "MissingStatus",
                    "Failed",
                    "SessionPreempted",
                    "SessionTimeout",
                    "InactivityTimeout",
                    "Backpressure",
                ],
            ),
        ];
        for (family, variants) in families {
            for variant in *variants {
                let message = format!("native receive ended ({family}, {variant})");
                assert_ne!(helper_error_category(&message), "unclassified", "{message}");
            }
        }
        for code in [
            "invalid_origin",
            "invalid_frame",
            "invalid_bootstrap",
            "invalid_endpoint",
            "invalid_credentials",
            "registration_failed",
            "registration_not_submitted",
            "no_pending_registration",
            "registration_account_mismatch",
            "session_store_failed",
            "credential_store_failed",
            "session_protocol",
            "ambiguous_registration",
            "daemon_unavailable",
            "session_expired",
            "registration_renewal_due",
            "receive_failed",
            "no_eligible_phone",
            "ambiguous_phone",
            "pairing_failed",
            "network",
            "http_error",
            "unexpected_response",
            "response_too_large",
            "timeout",
            "rpc_error",
            "native_error",
        ] {
            let message = format!("native receive ended ({code})");
            assert_ne!(helper_error_category(&message), "unclassified", "{message}");
        }
        for message in [
            "native receive ended (session_protocol, SECRET_TOKEN)",
            "native receive ended (session_protocol, ConversationCursor) secret payload",
            "native receive ended (receive_protocol, InvalidIdentifiers) person@example.test",
            "native receive ended (session_protocol, ConversationCursor\nSECRET_TOKEN)",
            "native receive ended (credential_store, UNKNOWN_SECRET)",
            "native receive ended (rpc_status, Unknown) private payload",
            "native receive ended (rpc_status, PRIVATE_TOKEN)",
            "native receive ended (SECRET_TOKEN)",
        ] {
            assert_eq!(helper_error_category(message), "unclassified");
        }
    }

    use super::*;
    use handover_gmessages::contract::{
        WireConversation, WireConversationKind, WireMessage, WireParticipant, WireTransport,
    };

    #[tokio::test]
    async fn typing_is_cleared_and_published_on_account_or_helper_disconnect() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
        )
        .await;
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: "personal".into(),
                conversations: vec![wire_conversation("thread")],
                full: false,
                generation: None,
            },
        )
        .await;
        for helper_exit in [false, true] {
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::Account {
                    account: "personal".into(),
                    label: "Messages".into(),
                    connected: true,
                    authenticated: true,
                },
            )
            .await;
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::Typing {
                    account: "personal".into(),
                    conversation: "thread".into(),
                    participants: vec!["peer".into()],
                },
            )
            .await;
            assert_eq!(state.read().unwrap().messaging().snapshot_typing().len(), 1);
            let mut received = events.subscribe();
            if helper_exit {
                mark_helper_accounts_down(&state, &events);
            } else {
                ingest_event(
                    &state,
                    &events,
                    &hub,
                    &mut seen,
                    HelperEvent::Account {
                        account: "personal".into(),
                        label: "Messages".into(),
                        connected: false,
                        authenticated: true,
                    },
                )
                .await;
            }
            assert!(
                state
                    .read()
                    .unwrap()
                    .messaging()
                    .snapshot_typing()
                    .is_empty()
            );
            assert!(
                matches!(received.try_recv().unwrap(), StateEvent::Messaging(MessagingEvent::Typing(state)) if state.participant_ids.is_empty())
            );
        }
    }

    #[tokio::test]
    async fn reconnect_catches_up_cached_messages_without_dropping_older_records() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        let account = MessagingAccountId::new("personal");
        let conversation = ConversationId::new(account.clone(), "thread");
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: false,
                authenticated: true,
            },
        )
        .await;
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: "personal".into(),
                conversations: vec![wire_conversation("thread")],
                full: false,
                generation: None,
            },
        )
        .await;
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Messages {
                account: "personal".into(),
                conversation: "thread".into(),
                messages: vec![wire_message("old")],
                full: false,
                cursor_next: None,
                page_complete: false,
                generation: None,
                fetch_id: None,
            },
        )
        .await;
        let (sender, mut commands) = mpsc::channel(8);
        hub.set_sender(Some(sender)).await;
        let worker_hub = hub.clone();
        let worker_state = state.clone();
        let worker = CatchupTask(tokio::spawn(async move {
            worker_hub.catch_up(&worker_state).await;
        }));
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
        )
        .await;
        let command = tokio::time::timeout(Duration::from_secs(1), commands.recv())
            .await
            .unwrap()
            .unwrap();
        let HelperCommand::FetchHistory {
            account,
            conversation: thread,
            cursor,
            fetch_id,
            ..
        } = command
        else {
            panic!("expected catch-up history");
        };
        assert!(cursor.is_none());
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Messages {
                account,
                conversation: thread,
                messages: vec![wire_message("new")],
                full: false,
                cursor_next: None,
                page_complete: true,
                generation: None,
                fetch_id,
            },
        )
        .await;
        assert_eq!(window_ids(&state, &conversation), vec!["new", "old"]);
        assert!(
            state
                .read()
                .unwrap()
                .messaging()
                .history_loaded(&conversation)
        );
        worker.0.abort();
    }

    #[tokio::test]
    async fn targeted_lookup_coalesces_and_never_replaces_the_message_window() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: "a".into(),
                label: "Test".into(),
                connected: true,
                authenticated: true,
            },
        )
        .await;
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: "a".into(),
                conversations: vec![wire_conversation("thread")],
                full: false,
                generation: None,
            },
        )
        .await;
        let (sender, mut commands) = mpsc::channel(8);
        hub.set_connection(Some("test".into()), Some(sender)).await;
        let target = MessageId::new(
            ConversationId::new(MessagingAccountId::new("a"), "thread"),
            "original",
        );
        let first = tokio::spawn({
            let hub = hub.clone();
            let target = target.clone();
            async move { hub.fetch_message(target).await }
        });
        let Some(HelperCommand::FetchMessage { fetch_id, .. }) = commands.recv().await else {
            panic!("targeted command");
        };
        let second = tokio::spawn({
            let hub = hub.clone();
            let target = target.clone();
            async move { hub.fetch_message(target).await }
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if hub
                    .inner
                    .message_lookups
                    .lock()
                    .await
                    .get(&target)
                    .unwrap()
                    .result
                    .receiver_count()
                    == 2
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            commands.try_recv().is_err(),
            "identical lookups share one helper command"
        );
        let mut updates = events.subscribe();
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::MessageLookup {
                account: "a".into(),
                conversation: "thread".into(),
                message: Some(wire_message("original")),
                fetch_id,
            },
        )
        .await;
        assert_eq!(first.await.unwrap().unwrap().unwrap().id, target);
        assert_eq!(second.await.unwrap().unwrap().unwrap().id, target);
        assert!(
            updates.try_recv().is_err(),
            "background quote resolution cannot publish message-window changes"
        );
        assert!(hub.inner.message_lookups.lock().await.is_empty());
        let wrong = tokio::spawn({
            let hub = hub.clone();
            let target = target.clone();
            async move { hub.fetch_message(target).await }
        });
        let Some(HelperCommand::FetchMessage { fetch_id, .. }) = commands.recv().await else {
            panic!("targeted command");
        };
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::MessageLookup {
                account: "other".into(),
                conversation: "thread".into(),
                message: Some(wire_message("original")),
                fetch_id,
            },
        )
        .await;
        assert!(
            wrong.await.unwrap().is_err(),
            "foreign-account replies must not resolve a lookup"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn targeted_lookup_timeout_releases_its_slot() {
        let hub = MessagingHub::new();
        let (sender, mut commands) = mpsc::channel(1);
        hub.set_connection(Some("test".into()), Some(sender)).await;
        let id = MessageId::new(
            ConversationId::new(MessagingAccountId::new("a"), "thread"),
            "m",
        );
        let task = tokio::spawn({
            let hub = hub.clone();
            async move { hub.fetch_message(id).await }
        });
        commands.recv().await.unwrap();
        tokio::time::advance(Duration::from_secs(41)).await;
        assert!(matches!(task.await.unwrap(), Err(HelperCallError::Timeout)));
        assert!(hub.inner.message_lookups.lock().await.is_empty());
    }

    fn wire_conversation(id: &str) -> WireConversation {
        WireConversation {
            local_id: id.into(),
            kind: WireConversationKind::Direct,
            transport: WireTransport::Rcs,
            title: None,
            participants: vec![WireParticipant {
                local_id: "other".into(),
                display_name: None,
                address: Some("+15550000000".into()),
                is_self: false,
            }],
            latest_message: None,
            last_activity_at: None,
            unread_count: None,
            cursor: None,
            capabilities: vec!["text".into()],
        }
    }

    fn wire_message(id: &str) -> WireMessage {
        WireMessage {
            local_id: id.into(),
            sender: "other".into(),
            transport: Some(WireTransport::Rcs),
            sent_at: Some(1),
            text: Some("message".into()),
            attachments: Vec::new(),
            reply_preview: None,
            reply_to: None,
            reactions: Vec::new(),
            deleted: false,
        }
    }

    fn conversation_ids(state: &Arc<std::sync::RwLock<StateStore>>) -> Vec<String> {
        let guard = state.read().unwrap();
        let mut ids: Vec<String> = guard
            .messaging()
            .snapshot_conversations()
            .into_iter()
            .map(|conversation| conversation.id.local_id)
            .collect();
        ids.sort();
        ids
    }

    fn window_ids(
        state: &Arc<std::sync::RwLock<StateStore>>,
        conversation: &ConversationId,
    ) -> Vec<String> {
        let guard = state.read().unwrap();
        let mut ids: Vec<String> = guard
            .messaging()
            .snapshot_messages()
            .into_iter()
            .filter(|message| message.id.conversation_id == *conversation)
            .map(|message| message.id.local_id)
            .collect();
        ids.sort();
        ids
    }

    #[tokio::test]
    async fn conversation_generation_reconciles_once_on_close() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        let account = "personal".to_string();
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: account.clone(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
        )
        .await;

        // Seed one thread with a complete conversation list.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: account.clone(),
                conversations: vec![wire_conversation("seeded")],
                full: true,
                generation: Some(1),
            },
        )
        .await;
        assert_eq!(conversation_ids(&state), vec!["seeded"]);

        // Intermediate chunk merges: nothing is removed yet, even
        // though "seeded" is absent from this chunk.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: account.clone(),
                conversations: vec![wire_conversation("t1")],
                full: false,
                generation: Some(9),
            },
        )
        .await;
        assert_eq!(conversation_ids(&state), vec!["seeded", "t1"]);

        // A live merge during the open generation joins the keep-set.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: account.clone(),
                conversations: vec![wire_conversation("live")],
                full: false,
                generation: None,
            },
        )
        .await;

        // Closing chunk reconciles once against the whole generation:
        // "seeded" drops (absent everywhere), the rest stay.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: account.clone(),
                conversations: vec![wire_conversation("t2")],
                full: true,
                generation: Some(9),
            },
        )
        .await;
        assert_eq!(conversation_ids(&state), vec!["live", "t1", "t2"]);
    }

    #[tokio::test]
    async fn window_generation_prunes_once_on_close() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        let conversation =
            ConversationId::new(MessagingAccountId::new("personal"), "thread".to_string());
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
        )
        .await;

        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: "personal".into(),
                conversations: vec![wire_conversation("thread")],
                full: true,
                generation: Some(1),
            },
        )
        .await;
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Messages {
                account: "personal".into(),
                conversation: "thread".into(),
                messages: vec![wire_message("m1"), wire_message("m2")],
                cursor_next: None,
                page_complete: false,
                full: true,
                fetch_id: None,
                generation: Some(1),
            },
        )
        .await;
        assert_eq!(window_ids(&state, &conversation), vec!["m1", "m2"]);

        // Intermediate chunk merges without pruning the stored window.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Messages {
                account: "personal".into(),
                conversation: "thread".into(),
                messages: vec![wire_message("m3")],
                cursor_next: None,
                page_complete: false,
                full: false,
                fetch_id: None,
                generation: Some(4),
            },
        )
        .await;
        assert_eq!(window_ids(&state, &conversation), vec!["m1", "m2", "m3"]);

        // Closing chunk prunes once against the whole generation.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Messages {
                account: "personal".into(),
                conversation: "thread".into(),
                messages: vec![wire_message("m4")],
                cursor_next: None,
                page_complete: true,
                full: true,
                fetch_id: None,
                generation: Some(4),
            },
        )
        .await;
        assert_eq!(window_ids(&state, &conversation), vec!["m3", "m4"]);
    }

    #[tokio::test]
    async fn authoritative_snapshots_require_generation() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
        )
        .await;
        for generation in [None, Some(1)] {
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::Conversations {
                    account: "personal".into(),
                    conversations: vec![wire_conversation("thread")],
                    full: true,
                    generation,
                },
            )
            .await;
            assert_eq!(
                conversation_ids(&state).len(),
                usize::from(generation.is_some())
            );
        }
        let conversation =
            ConversationId::new(MessagingAccountId::new("personal"), "thread".to_string());
        for generation in [None, Some(2)] {
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::Messages {
                    account: "personal".into(),
                    conversation: "thread".into(),
                    messages: vec![wire_message("m1")],
                    full: true,
                    generation,
                    fetch_id: None,
                    cursor_next: None,
                    page_complete: true,
                },
            )
            .await;
            assert_eq!(
                window_ids(&state, &conversation).len(),
                usize::from(generation.is_some())
            );
        }
    }

    #[tokio::test]
    async fn fetch_completion_reaches_only_its_waiter() {
        let hub = MessagingHub::new();
        let key = ("a".to_string(), "c".to_string());
        let (tx, rx) = oneshot::channel();
        hub.inner
            .fetches
            .lock()
            .await
            .insert(key.clone(), (7, 20, None, tx));
        // A stale timeout must not consume a newer waiter's completion.
        hub.take_fetch(&key, 6).await;
        assert!(hub.inner.fetches.lock().await.contains_key(&key));
        hub.complete_fetch("a", "c", Some(7)).await;
        assert!(rx.await.expect("waiter completes").is_ok());
        assert!(!hub.inner.fetches.lock().await.contains_key(&key));
    }

    #[tokio::test]
    async fn timed_out_fetch_removes_its_partial_page_floor() {
        let hub = MessagingHub::new();
        let key = ("a".to_string(), "c".to_string());
        let (tx, _rx) = oneshot::channel();
        hub.inner
            .fetches
            .lock()
            .await
            .insert(key.clone(), (7, 20, None, tx));
        hub.accumulate_page_floor("a", "c", Some(7), &[(Some(1), "m1".into())])
            .await;

        hub.take_fetch(&key, 7).await;

        assert!(!hub.inner.page_floors.lock().await.contains_key(&(
            "a".into(),
            "c".into(),
            Some(7)
        )));
    }

    #[tokio::test]
    async fn helper_fetch_failure_clears_partial_page_floors() {
        let hub = MessagingHub::new();
        let key = ("a".to_string(), "c".to_string());
        let (tx, rx) = oneshot::channel();
        hub.inner
            .fetches
            .lock()
            .await
            .insert(key, (7, 20, None, tx));
        hub.accumulate_page_floor("a", "c", Some(7), &[(Some(1), "m1".into())])
            .await;

        hub.fail_fetches().await;

        assert!(hub.inner.page_floors.lock().await.is_empty());
        assert!(rx.await.expect("failed waiter completes").is_err());
    }

    #[tokio::test]
    async fn helper_error_fails_only_the_named_history_fetch() {
        let hub = MessagingHub::new();
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(8);
        let mut seen = HashSet::new();
        let (first_tx, mut first_rx) = oneshot::channel();
        let (second_tx, second_rx) = oneshot::channel();
        hub.inner
            .fetches
            .lock()
            .await
            .insert(("a".into(), "kept".into()), (1, 20, None, first_tx));
        hub.inner
            .fetches
            .lock()
            .await
            .insert(("a".into(), "failed".into()), (2, 20, None, second_tx));
        hub.accumulate_page_floor("a", "failed", Some(2), &[(Some(1), "m1".into())])
            .await;
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Error {
                message: "desktop credentials could not be forgotten".into(),
                fetch_id: None,
            },
        )
        .await;
        assert!(hub.inner.fetches.lock().await.len() == 2);
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Error {
                message: "native history content unavailable".into(),
                fetch_id: Some(2),
            },
        )
        .await;
        assert!(second_rx.await.expect("named fetch fails").is_err());
        assert!(
            hub.inner
                .fetches
                .lock()
                .await
                .contains_key(&("a".into(), "kept".into()))
        );
        assert!(first_rx.try_recv().is_err());
        assert!(!hub.inner.page_floors.lock().await.contains_key(&(
            "a".into(),
            "failed".into(),
            Some(2)
        )));
    }

    #[tokio::test]
    async fn mismatched_fetch_id_never_completes_a_waiter() {
        let hub = MessagingHub::new();
        let key = ("a".to_string(), "c".to_string());
        let (tx, rx) = oneshot::channel();
        hub.inner
            .fetches
            .lock()
            .await
            .insert(key.clone(), (7, 20, None, tx));
        // A background window (no id) must not complete the waiter
        // without a matching request id.
        hub.complete_fetch("a", "c", None).await;
        assert!(hub.inner.fetches.lock().await.contains_key(&key));
        // Neither may a different fetch's page.
        hub.complete_fetch("a", "c", Some(8)).await;
        assert!(hub.inner.fetches.lock().await.contains_key(&key));
        hub.complete_fetch("a", "c", Some(7)).await;
        assert!(rx.await.expect("waiter completes").is_ok());
    }

    #[tokio::test]
    async fn page_cursor_comes_from_the_whole_page() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        let conversation =
            ConversationId::new(MessagingAccountId::new("personal"), "thread".to_string());
        let rate = |id: &str, sent_at: i64| WireMessage {
            local_id: id.into(),
            sender: "other".into(),
            transport: Some(WireTransport::Rcs),
            sent_at: Some(sent_at),
            text: Some("message".into()),
            attachments: Vec::new(),
            reply_preview: None,
            reply_to: None,
            reactions: Vec::new(),
            deleted: false,
        };
        for event in [
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
            HelperEvent::Conversations {
                account: "personal".into(),
                conversations: vec![wire_conversation("thread")],
                full: true,
                generation: Some(1),
            },
            // Newer chunk first: the cursor must still come from the
            // older chunk that arrives last.
            HelperEvent::Messages {
                account: "personal".into(),
                conversation: "thread".into(),
                messages: vec![rate("m5", 5)],
                cursor_next: None,
                page_complete: false,
                full: false,
                fetch_id: None,
                generation: None,
            },
            HelperEvent::Messages {
                account: "personal".into(),
                conversation: "thread".into(),
                messages: vec![rate("m3", 3)],
                cursor_next: Some("relay:9".into()),
                page_complete: true,
                full: false,
                fetch_id: None,
                generation: None,
            },
        ] {
            ingest_event(&state, &events, &hub, &mut seen, event).await;
        }
        let cursor = state
            .read()
            .unwrap()
            .messaging()
            .conversation(&conversation)
            .and_then(|conversation| conversation.cursor.clone());
        assert_eq!(cursor.as_deref(), Some("m3"));
    }

    #[tokio::test]
    async fn newest_page_refresh_preserves_older_history_boundary() {
        for exhausted in [false, true] {
            let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
            let (events, _) = broadcast::channel(64);
            let hub = MessagingHub::new();
            let mut seen = HashSet::new();
            let id = ConversationId::new(MessagingAccountId::new("personal"), "thread");
            for event in [
                HelperEvent::Account {
                    account: "personal".into(),
                    label: "Messages".into(),
                    connected: true,
                    authenticated: true,
                },
                HelperEvent::Conversations {
                    account: "personal".into(),
                    conversations: vec![wire_conversation("thread")],
                    full: true,
                    generation: Some(1),
                },
            ] {
                ingest_event(&state, &events, &hub, &mut seen, event).await;
            }
            for (start, cursor_next) in [
                (1, (!exhausted).then(|| "private-oldest".into())),
                (4, Some("private-newest".into())),
            ] {
                let messages = (start..=6)
                    .map(|n| {
                        let mut message = wire_message(&format!("m{n}"));
                        message.sent_at = Some(n);
                        message
                    })
                    .collect();
                ingest_event(
                    &state,
                    &events,
                    &hub,
                    &mut seen,
                    HelperEvent::Messages {
                        account: "personal".into(),
                        conversation: "thread".into(),
                        messages,
                        cursor_next,
                        page_complete: true,
                        full: false,
                        generation: None,
                        fetch_id: None,
                    },
                )
                .await;
            }
            let guard = state.read().unwrap();
            let store = guard.messaging();
            let (newest, cursor) = store.history(&id, 3, None).unwrap();
            assert_eq!(
                newest
                    .iter()
                    .map(|m| m.id.local_id.as_str())
                    .collect::<Vec<_>>(),
                ["m4", "m5", "m6"]
            );
            let (older, cursor) = store.history(&id, 3, cursor.as_deref()).unwrap();
            assert_eq!(
                older
                    .iter()
                    .map(|m| m.id.local_id.as_str())
                    .collect::<Vec<_>>(),
                ["m1", "m2", "m3"]
            );
            assert_eq!(cursor.as_deref(), (!exhausted).then_some("m1"));
            if !exhausted {
                assert!(store.history(&id, 3, cursor.as_deref()).is_err());
            }
        }
    }

    #[tokio::test]
    async fn conversation_refresh_preserves_history_until_a_page_changes_it() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        let id = ConversationId::new(MessagingAccountId::new("personal"), "thread");
        for event in [
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
            HelperEvent::Conversations {
                account: "personal".into(),
                conversations: vec![wire_conversation("thread")],
                full: true,
                generation: Some(1),
            },
            HelperEvent::Messages {
                account: "personal".into(),
                conversation: "thread".into(),
                messages: vec![wire_message("oldest")],
                cursor_next: Some("relay:9".into()),
                page_complete: true,
                full: false,
                fetch_id: None,
                generation: None,
            },
        ] {
            ingest_event(&state, &events, &hub, &mut seen, event).await;
        }
        for generation in [None, Some(2)] {
            let mut metadata = wire_conversation("thread");
            metadata.title = Some("Updated title".into());
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::Conversations {
                    account: "personal".into(),
                    conversations: vec![metadata],
                    full: generation.is_some(),
                    generation,
                },
            )
            .await;
            let guard = state.read().unwrap();
            let (messages, cursor) = guard.messaging().history(&id, 1, None).unwrap();
            assert_eq!(messages.len(), 1);
            assert_eq!(cursor.as_deref(), Some("oldest"));
            assert_eq!(
                guard
                    .messaging()
                    .conversation(&id)
                    .unwrap()
                    .title
                    .as_deref(),
                Some("Updated title")
            );
        }
        // A completed page, unlike metadata, can establish exhaustion.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Messages {
                account: "personal".into(),
                conversation: "thread".into(),
                messages: vec![wire_message("oldest")],
                cursor_next: None,
                page_complete: true,
                full: false,
                fetch_id: None,
                generation: None,
            },
        )
        .await;
        assert!(
            state
                .read()
                .unwrap()
                .messaging()
                .history(&id, 1, None)
                .unwrap()
                .1
                .is_none()
        );
    }

    #[tokio::test]
    async fn correlated_send_status_recovers_unknown_without_rebinding_identity() {
        use handover_core::{
            MessageStatus, OutgoingOperation, OutgoingOperationKind, OutgoingOutcome,
        };
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(16);
        let hub = MessagingHub::new();
        let (commands, mut command_rx) = tokio::sync::mpsc::channel(1);
        hub.set_sender(Some(commands)).await;
        let mut seen = HashSet::new();
        let conversation_id = ConversationId::new(MessagingAccountId::new("personal"), "thread");
        crate::apply_backend_event(
            &state,
            &events,
            StateEvent::Messaging(MessagingEvent::Outgoing(OutgoingOperation {
                id: "send-test".into(),
                conversation_id: conversation_id.clone(),
                kind: OutgoingOperationKind::Text,
                created_at: 1,
                updated_at: 1,
                outcome: OutgoingOutcome::Unknown,
                message_id: None,
            })),
        );
        for (account, conversation) in [("other", "thread"), ("personal", "other")] {
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::SendStatus {
                    request_id: "send-test".into(),
                    account: account.into(),
                    conversation: conversation.into(),
                    message: Some("assigned".into()),
                    status: "delivered".into(),
                },
            )
            .await;
            assert_eq!(
                state
                    .read()
                    .unwrap()
                    .messaging()
                    .outgoing("send-test")
                    .unwrap()
                    .outcome,
                OutgoingOutcome::Unknown
            );
        }
        for (message, status, expected) in [
            (Some("assigned"), "delivered", MessageStatus::Delivered),
            (None, "accepted", MessageStatus::Delivered),
            (Some("different"), "displayed", MessageStatus::Delivered),
            (Some("assigned"), "displayed", MessageStatus::Displayed),
        ] {
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::SendStatus {
                    request_id: "send-test".into(),
                    account: "personal".into(),
                    conversation: "thread".into(),
                    message: message.map(str::to_owned),
                    status: status.into(),
                },
            )
            .await;
            let locked = state.read().unwrap();
            let operation = locked.messaging().outgoing("send-test").unwrap();
            assert_eq!(operation.outcome, OutgoingOutcome::Provider(expected));
            assert_eq!(
                operation.message_id,
                Some(MessageId::new(conversation_id.clone(), "assigned"))
            );
        }
        assert!(
            command_rx.try_recv().is_err(),
            "late recovery must not issue a helper command"
        );
    }
    #[tokio::test]
    async fn unknown_send_outcome_requires_matching_operation_scope() {
        use handover_core::{OutgoingOperation, OutgoingOperationKind, OutgoingOutcome};
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(16);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        crate::apply_backend_event(
            &state,
            &events,
            StateEvent::Messaging(MessagingEvent::Outgoing(OutgoingOperation {
                id: "send-test".into(),
                conversation_id: ConversationId::new(MessagingAccountId::new("personal"), "thread"),
                kind: OutgoingOperationKind::Text,
                created_at: 1,
                updated_at: 1,
                outcome: OutgoingOutcome::Provider(handover_core::MessageStatus::Accepted),
                message_id: None,
            })),
        );
        for (account, conversation, expected) in [
            ("other", "thread", false),
            ("personal", "other", false),
            ("personal", "thread", true),
        ] {
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::SendStatus {
                    request_id: "send-test".into(),
                    account: account.into(),
                    conversation: conversation.into(),
                    message: None,
                    status: "unknown".into(),
                },
            )
            .await;
            assert_eq!(
                state
                    .read()
                    .unwrap()
                    .messaging()
                    .outgoing("send-test")
                    .unwrap()
                    .outcome,
                if expected {
                    OutgoingOutcome::Unknown
                } else {
                    OutgoingOutcome::Provider(handover_core::MessageStatus::Accepted)
                }
            );
        }
    }

    #[tokio::test]
    async fn failed_send_for_accepted_transaction_surfaces() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, mut receiver) = broadcast::channel(64);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
        )
        .await;
        // Drain the account announcement; only status broadcasts matter below.
        while receiver.try_recv().is_ok() {}
        let transaction = MessageId::new(
            ConversationId::new(MessagingAccountId::new("personal"), "thread".to_string()),
            "txn-1".to_string(),
        );

        // Acceptance for an unknown transaction opens correlation
        // without broadcasting.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Status {
                account: "personal".into(),
                conversation: "thread".into(),
                message: "txn-1".into(),
                status: "accepted".into(),
            },
        )
        .await;
        assert!(receiver.try_recv().is_err());

        // The later transport failure is broadcast once instead of
        // vanishing with the unknown message.
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Status {
                account: "personal".into(),
                conversation: "thread".into(),
                message: "txn-1".into(),
                status: "failed:transport".into(),
            },
        )
        .await;
        match receiver.try_recv() {
            Ok(StateEvent::Messaging(MessagingEvent::Status(update))) => {
                assert_eq!(update.message_id, transaction);
            }
            other => panic!("expected a status broadcast, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn message_page_cursor_update_does_not_hold_state_read_lock() {
        let state = Arc::new(std::sync::RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(8);
        let hub = MessagingHub::new();
        let mut seen = HashSet::new();

        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Account {
                account: "personal".into(),
                label: "Messages".into(),
                connected: true,
                authenticated: true,
            },
        )
        .await;
        ingest_event(
            &state,
            &events,
            &hub,
            &mut seen,
            HelperEvent::Conversations {
                account: "personal".into(),
                conversations: vec![WireConversation {
                    local_id: "thread".into(),
                    kind: WireConversationKind::Direct,
                    transport: WireTransport::Rcs,
                    title: None,
                    participants: vec![WireParticipant {
                        local_id: "other".into(),
                        display_name: None,
                        address: Some("+15550000000".into()),
                        is_self: false,
                    }],
                    latest_message: None,
                    last_activity_at: None,
                    unread_count: None,
                    cursor: None,
                    capabilities: vec!["text".into()],
                }],
                full: true,
                generation: Some(1),
            },
        )
        .await;

        tokio::time::timeout(
            Duration::from_secs(1),
            ingest_event(
                &state,
                &events,
                &hub,
                &mut seen,
                HelperEvent::Messages {
                    account: "personal".into(),
                    conversation: "thread".into(),
                    messages: vec![WireMessage {
                        local_id: "oldest".into(),
                        sender: "other".into(),
                        transport: Some(WireTransport::Rcs),
                        sent_at: Some(1),
                        text: Some("message".into()),
                        attachments: Vec::new(),
                        reply_preview: None,
                        reply_to: None,
                        reactions: Vec::new(),
                        deleted: false,
                    }],
                    cursor_next: Some("older:123".into()),
                    page_complete: true,
                    full: false,
                    fetch_id: None,
                    generation: None,
                },
            ),
        )
        .await
        .expect("cursor update must not deadlock");

        let id = ConversationId::new(MessagingAccountId::new("personal"), "thread");
        let cursor = state
            .read()
            .unwrap()
            .messaging()
            .conversation(&id)
            .and_then(|conversation| conversation.cursor.as_deref())
            .map(str::to_owned);
        assert_eq!(cursor.as_deref(), Some("oldest"));
    }
}
