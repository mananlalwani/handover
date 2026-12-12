use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    time::{SystemTime, UNIX_EPOCH},
};

use futures_util::StreamExt;
use handover_core::{
    Conversation, ConversationEvent, ConversationId, ConversationSettings, MessageEvent, MessageId,
    MessagingAccount, MessagingAccountEvent, MessagingEvent, ReadState, StateEvent,
};
use tokio::{
    process::Command,
    sync::{broadcast, watch},
    time::timeout,
};
use tracing::warn;
use zbus::{Connection, Proxy, fdo::DBusProxy, zvariant::Value};

use super::host::DesktopHost;

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const LAUNCHER_PATH: &str = "/com/canonical/unity/launcherentry";
const LAUNCHER_IFACE: &str = "com.canonical.Unity.LauncherEntry";
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const SEEN: usize = 512;
const VISIBLE: usize = 128;

pub(crate) async fn run_messages(
    host: DesktopHost,
    connection: Connection,
    mut shutdown: watch::Receiver<bool>,
) {
    let launcher = launcher_path();
    while !*shutdown.borrow() {
        if session(&host, &launcher, &connection, &mut shutdown)
            .await
            .is_err()
        {
            warn!("message notification session ended; reconnecting");
        }
        if *shutdown.borrow() {
            break;
        }
        tokio::select! { _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}, changed = shutdown.changed() => if changed.is_err() || *shutdown.borrow() { break; } }
    }
}

fn launcher_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("handover-messages")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("handover-messages"))
}

async fn session(
    host: &DesktopHost,
    launcher: &Path,
    connection: &Connection,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let bus = DBusProxy::new(connection).await?;
    let mut owners = bus
        .receive_name_owner_changed_with_args(&[(0, SERVICE)])
        .await?;
    let owner = loop {
        match timeout(TIMEOUT, bus.get_name_owner(SERVICE.try_into()?)).await? {
            Ok(owner) => break owner,
            Err(zbus::fdo::Error::NameHasNoOwner(_)) => {
                tokio::select! { change = owners.next() => { change.ok_or("session bus disconnected")?; }, changed = shutdown.changed() => if changed.is_err() || *shutdown.borrow() { return Ok(()); } }
            }
            Err(error) => return Err(error.into()),
        }
    };
    let proxy = Proxy::new(connection, owner, PATH, SERVICE).await?;
    let mut signals = proxy.receive_all_signals().await?;
    let capabilities: Vec<String> = timeout(TIMEOUT, proxy.call("GetCapabilities", &())).await??;
    let markup = capabilities.iter().any(|c| c == "body-markup");
    let inline_reply = capabilities.iter().any(|c| c == "inline-reply");
    let connected_at = now_ms();
    // Subscribe before taking the initial snapshot so no live event is missed.
    let mut events = host.subscribe();
    let (initial_accounts, initial_conversations, initial_read) = host.messaging_snapshot();
    let initial_settings = timeout(TIMEOUT, host.conversation_settings()).await??;
    let mut notifier = NotificationSession {
        host,
        launcher,
        connection,
        proxy: &proxy,
        markup,
        inline_reply,
        connected_at,
        accounts: initial_accounts
            .into_iter()
            .map(|x| (x.id.clone(), x))
            .collect(),
        conversations: initial_conversations
            .into_iter()
            .map(|x| (x.id.clone(), x))
            .collect(),
        settings: HashMap::new(),
        read_states: initial_read
            .into_iter()
            .map(|x| (x.conversation_id.clone(), x))
            .collect(),
        seen: VecDeque::new(),
        visible: VecDeque::new(),
        ids: HashMap::new(),
        message_ids: HashMap::new(),
        otps: HashMap::new(),
    };
    seed_latest(&notifier.conversations, &mut notifier.seen);
    merge_settings(&mut notifier.settings, initial_settings);
    notifier.refresh_badge().await;
    let outcome: Result<(), Box<dyn std::error::Error + Send + Sync>> = async {
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(StateEvent::Messaging(event)) => notifier.handle_event(event).await?,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        events = host.subscribe();
                        notifier.resync_snapshot().await?;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err("daemon event bus closed".into());
                    }
                },
                signal = signals.next() => {
                    let signal = signal.ok_or("notification service disconnected")?;
                    notifier.handle_signal(signal).await?;
                }
                _ = owners.next() => return Err("notification service owner changed".into()),
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return Ok(());
                    }
                }
            }
        }
    }
    .await;
    for id in notifier.visible {
        let _ = timeout(TIMEOUT, proxy.call::<_, _, ()>("CloseNotification", &(id,))).await;
    }
    update_badge(connection, 0).await;
    outcome
}

struct NotificationSession<'a> {
    host: &'a DesktopHost,
    launcher: &'a Path,
    connection: &'a Connection,
    proxy: &'a Proxy<'a>,
    markup: bool,
    inline_reply: bool,
    connected_at: i64,
    accounts: HashMap<handover_core::MessagingAccountId, MessagingAccount>,
    conversations: HashMap<ConversationId, Conversation>,
    settings: HashMap<ConversationId, ConversationSettings>,
    read_states: HashMap<ConversationId, ReadState>,
    seen: VecDeque<MessageId>,
    visible: VecDeque<u32>,
    ids: HashMap<u32, (String, String)>,
    message_ids: HashMap<u32, MessageId>,
    otps: HashMap<u32, String>,
}

impl NotificationSession<'_> {
    async fn refresh_badge(&self) {
        update_badge(
            self.connection,
            badge_count(&self.conversations, &self.read_states, &self.settings),
        )
        .await;
    }

    async fn resync_snapshot(&mut self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let (accounts, conversations, read) = self.host.messaging_snapshot();
        self.accounts = accounts.into_iter().map(|x| (x.id.clone(), x)).collect();
        self.settings
            .retain(|id, _| self.accounts.contains_key(&id.account_id));
        self.conversations = conversations
            .into_iter()
            .map(|x| (x.id.clone(), x))
            .collect();
        self.read_states = read
            .into_iter()
            .map(|x| (x.conversation_id.clone(), x))
            .collect();
        seed_latest(&self.conversations, &mut self.seen);
        let values = timeout(TIMEOUT, self.host.conversation_settings()).await??;
        merge_settings(&mut self.settings, values);
        let closing: Vec<_> = self
            .ids
            .iter()
            .filter_map(|(id, (account, thread))| {
                let cid = ConversationId::new(
                    handover_core::MessagingAccountId::new(account.clone()),
                    thread.clone(),
                );
                let stale = !self.conversations.contains_key(&cid)
                    || self.settings.get(&cid).is_some_and(|s| s.muted)
                    || self.read_states.get(&cid).is_some_and(|s| !s.unread);
                stale.then_some(*id)
            })
            .collect();
        for id in closing {
            self.ids.remove(&id);
            self.visible.retain(|v| *v != id);
            let _ = timeout(
                TIMEOUT,
                self.proxy.call::<_, _, ()>("CloseNotification", &(id,)),
            )
            .await;
        }
        self.refresh_badge().await;
        Ok(())
    }

    async fn handle_event(
        &mut self,
        event: MessagingEvent,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match event {
            MessagingEvent::Account(MessagingAccountEvent::Added(account)) => {
                self.accounts.insert(account.id.clone(), account);
                let values = timeout(TIMEOUT, self.host.conversation_settings()).await??;
                merge_settings(&mut self.settings, values);
                for (id, value) in &self.settings {
                    if value.muted {
                        close_conversation(self.proxy, &mut self.visible, &mut self.ids, id).await;
                    }
                }
                self.refresh_badge().await;
            }
            MessagingEvent::Account(MessagingAccountEvent::Updated(account)) => {
                self.accounts.insert(account.id.clone(), account);
            }
            MessagingEvent::Account(MessagingAccountEvent::Removed(account_id)) => {
                self.accounts.remove(&account_id);
                let account_text = account_id.to_string();
                self.conversations
                    .retain(|id, _| id.account_id != account_id);
                self.read_states.retain(|id, _| id.account_id != account_id);
                self.settings.retain(|id, _| id.account_id != account_id);
                close_matching(
                    self.proxy,
                    &mut self.visible,
                    &mut self.ids,
                    |(account, _)| account == &account_text,
                )
                .await;
                self.refresh_badge().await;
            }
            MessagingEvent::Conversation(
                ConversationEvent::Added(conversation) | ConversationEvent::Updated(conversation),
            ) => {
                // A later explicit count supersedes earlier read evidence, as in the native app.
                if let Some(count) = conversation.unread_count {
                    self.read_states.remove(&conversation.id);
                    if count == 0 {
                        close_conversation(
                            self.proxy,
                            &mut self.visible,
                            &mut self.ids,
                            &conversation.id,
                        )
                        .await;
                    }
                }
                self.conversations
                    .insert(conversation.id.clone(), conversation);
                self.refresh_badge().await;
            }
            MessagingEvent::ConversationSettings(value) => {
                let id = value.conversation_id.clone();
                let muted = value.muted;
                merge_settings(&mut self.settings, vec![value]);
                if muted {
                    close_conversation(self.proxy, &mut self.visible, &mut self.ids, &id).await;
                }
                self.refresh_badge().await;
            }
            MessagingEvent::Read(state) => {
                let id = state.conversation_id.clone();
                let unread = state.unread;
                self.read_states.insert(id.clone(), state);
                if !unread {
                    close_conversation(self.proxy, &mut self.visible, &mut self.ids, &id).await;
                }
                self.refresh_badge().await;
            }
            MessagingEvent::Conversation(ConversationEvent::Removed(conversation_id)) => {
                self.conversations.remove(&conversation_id);
                self.read_states.remove(&conversation_id);
                let account_text = conversation_id.account_id.to_string();
                close_matching(
                    self.proxy,
                    &mut self.visible,
                    &mut self.ids,
                    |(account, thread)| {
                        account == &account_text && thread == &conversation_id.local_id
                    },
                )
                .await;
                self.refresh_badge().await;
            }
            MessagingEvent::Message(MessageEvent::Added(message)) => {
                self.notify_message(message).await?
            }
            _ => {}
        }
        Ok(())
    }

    fn remember_message(&mut self, id: MessageId) {
        self.seen.push_back(id);
        if self.seen.len() > SEEN {
            self.seen.pop_front();
        }
    }

    async fn notify_message(
        &mut self,
        message: handover_core::Message,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some(ts) = message.sent_at else {
            return Ok(());
        };
        // Normalized message timestamps are Unix microseconds.
        let sent_at_ms = ts / 1_000;
        if message.deleted
            || message.sender.is_self
            || sent_at_ms < self.connected_at
            || sent_at_ms > now_ms() + 60_000
            || self.seen.contains(&message.id)
            || self
                .settings
                .get(&message.id.conversation_id)
                .is_some_and(|s| s.muted)
        {
            return Ok(());
        }
        let Some(account) = self
            .accounts
            .get(&message.id.conversation_id.account_id)
            .filter(|a| a.connected && a.authenticated)
        else {
            return Ok(());
        };
        let title = self
            .conversations
            .get(&message.id.conversation_id)
            .and_then(|c| c.title.clone())
            .or(message.sender.display_name.clone())
            .unwrap_or_else(|| "New message".into());
        let body = message
            .text
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("New message");
        let escaped = if self.markup {
            body.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        } else {
            body.to_string()
        };
        let prefs = handover_core::DesktopSettings::load();
        if prefs.focus {
            self.remember_message(message.id);
            return Ok(());
        }
        let otp = if prefs.otp_notifications {
            super::otp::extract(&title, body)
        } else {
            None
        };
        let can_mark_read = self
            .conversations
            .get(&message.id.conversation_id)
            .is_some_and(|c| {
                c.capabilities
                    .contains(&handover_core::MessagingCapability::ReadReceipts)
            });
        let can_inline_reply = self.inline_reply
            && prefs.inline_reply_messages
            && self
                .conversations
                .get(&message.id.conversation_id)
                .is_some_and(|c| {
                    c.capabilities
                        .contains(&handover_core::MessagingCapability::Text)
                });
        let mut actions = vec![
            "default".to_string(),
            "Open conversation".to_string(),
            if can_inline_reply {
                "inline-reply".to_string()
            } else {
                "reply".to_string()
            },
            "Reply".to_string(),
        ];
        if can_mark_read {
            actions.push("mark-read".to_string());
            actions.push("Mark read".to_string());
        }
        if let Some(code) = &otp {
            actions.push(super::model::COPY_OTP.to_string());
            actions.push(format!("Copy {code}"));
        }
        let mut hints = HashMap::<&str, Value<'_>>::new();
        hints.insert("desktop-entry", "handover-messages".into());
        let id: u32 = timeout(
            TIMEOUT,
            self.proxy.call(
                "Notify",
                &(
                    format!("Handover · {}", account.label),
                    0u32,
                    "mail-message-new",
                    title,
                    escaped,
                    actions,
                    hints,
                    -1i32,
                ),
            ),
        )
        .await??;
        if id > 0 {
            self.remember_message(message.id.clone());
            self.ids.insert(
                id,
                (
                    message.id.conversation_id.account_id.to_string(),
                    message.id.conversation_id.local_id.clone(),
                ),
            );
            self.message_ids.insert(id, message.id);
            if let Some(code) = otp {
                self.otps.insert(id, code);
            }
            self.visible.push_back(id);
            while self.visible.len() > VISIBLE {
                if let Some(old) = self.visible.pop_front() {
                    self.ids.remove(&old);
                    self.message_ids.remove(&old);
                    self.otps.remove(&old);
                    self.visible.retain(|visible_id| *visible_id != old);
                    let _ = timeout(
                        TIMEOUT,
                        self.proxy.call::<_, _, ()>("CloseNotification", &(old,)),
                    )
                    .await;
                }
            }
        }
        Ok(())
    }

    async fn handle_signal(
        &mut self,
        signal: zbus::Message,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match signal
            .header()
            .member()
            .map(|m| m.as_str().to_owned())
            .as_deref()
        {
            Some("ActionInvoked") => {
                let (id, key): (u32, String) = signal.body().deserialize()?;
                if key == super::model::COPY_OTP {
                    if let Some(code) = self.otps.get(&id).cloned() {
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = crate::clipboard::apply_plain(&code);
                        })
                        .await;
                    }
                } else if key == "mark-read" {
                    if let Some(message_id) = self.message_ids.get(&id).cloned() {
                        let _ = self.host.mark_message_read(&message_id).await;
                    }
                } else if let Some((account, thread)) = action_target(id, &key, &self.ids) {
                    launch_with(self.launcher, &account, &thread, key == "reply").await;
                }
            }
            Some("NotificationReplied") => {
                let (id, text): (u32, String) = signal.body().deserialize()?;
                if let Some((account, thread)) = self.ids.get(&id).cloned() {
                    let cid = ConversationId::new(
                        handover_core::MessagingAccountId::new(account),
                        thread,
                    );
                    let _ = self.host.send_message_reply(&cid, text).await;
                }
            }
            Some("NotificationClosed") => {
                let (id, _reason): (u32, u32) = signal.body().deserialize()?;
                self.ids.remove(&id);
                self.message_ids.remove(&id);
                self.otps.remove(&id);
                self.visible.retain(|visible_id| *visible_id != id);
            }
            _ => {}
        }
        Ok(())
    }
}

async fn close_matching(
    proxy: &Proxy<'_>,
    visible: &mut VecDeque<u32>,
    ids: &mut HashMap<u32, (String, String)>,
    mut matches: impl FnMut(&(String, String)) -> bool,
) {
    let closing: Vec<_> = ids
        .iter()
        .filter_map(|(id, target)| matches(target).then_some(*id))
        .collect();
    for id in closing {
        ids.remove(&id);
        visible.retain(|visible_id| *visible_id != id);
        let _ = timeout(TIMEOUT, proxy.call::<_, _, ()>("CloseNotification", &(id,))).await;
    }
}

async fn close_conversation(
    proxy: &Proxy<'_>,
    visible: &mut VecDeque<u32>,
    ids: &mut HashMap<u32, (String, String)>,
    conversation_id: &ConversationId,
) {
    let account_id = conversation_id.account_id.to_string();
    close_matching(proxy, visible, ids, |(account, thread)| {
        account == &account_id && thread == &conversation_id.local_id
    })
    .await;
}

fn merge_settings(
    target: &mut HashMap<ConversationId, ConversationSettings>,
    incoming: Vec<ConversationSettings>,
) {
    for setting in incoming {
        let id = setting.conversation_id.clone();
        if target
            .get(&id)
            .is_none_or(|current| setting.revision >= current.revision)
        {
            target.insert(id, setting);
        }
    }
}

fn seed_latest(
    conversations: &HashMap<ConversationId, Conversation>,
    seen: &mut VecDeque<MessageId>,
) {
    for conversation in conversations.values() {
        if let Some(id) = &conversation.latest_message_id
            && !seen.contains(id)
        {
            seen.push_back(id.clone());
        }
    }
    while seen.len() > SEEN {
        seen.pop_front();
    }
}

fn badge_count(
    conversations: &HashMap<ConversationId, Conversation>,
    read_states: &HashMap<ConversationId, ReadState>,
    settings: &HashMap<ConversationId, ConversationSettings>,
) -> i64 {
    let mut unread = HashSet::new();
    for (id, conversation) in conversations {
        let backend_unread = read_states
            .get(id)
            .map(|state| state.unread)
            .unwrap_or_else(|| conversation.unread_count.is_some_and(|count| count > 0));
        let reminder = settings
            .get(id)
            .is_some_and(|setting| setting.unread_reminder);
        if backend_unread || reminder {
            unread.insert(id);
        }
    }
    for (id, state) in read_states {
        if state.unread
            || settings
                .get(id)
                .is_some_and(|setting| setting.unread_reminder)
        {
            unread.insert(id);
        }
    }
    i64::try_from(unread.len()).unwrap_or(i64::MAX)
}

async fn update_badge(connection: &Connection, count: i64) {
    let mut properties = HashMap::<&str, Value<'_>>::new();
    properties.insert("count", Value::from(count));
    properties.insert("count-visible", Value::from(count > 0));
    if let Err(error) = connection
        .emit_signal(
            None::<&str>,
            LAUNCHER_PATH,
            LAUNCHER_IFACE,
            "Update",
            &("application://handover-messages.desktop", properties),
        )
        .await
    {
        tracing::debug!(%error, "could not update Unity launcher badge");
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn action_target(
    id: u32,
    key: &str,
    ids: &HashMap<u32, (String, String)>,
) -> Option<(String, String)> {
    matches!(key, "default" | "reply")
        .then(|| ids.get(&id).cloned())
        .flatten()
}

async fn launch_with(exe: &std::path::Path, account: &str, thread: &str, reply: bool) {
    let mut command = Command::new(exe);
    command.args([
        format!("--account={account}"),
        format!("--conversation={thread}"),
    ]);
    if reply {
        command.arg("--reply");
    }
    let _ = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::host::TestHooks;
    use crate::state::StateStore;
    use handover_core::{
        ConversationId, ConversationKind, Message, MessagingAccountId, Participant, TransportKind,
    };
    use std::sync::{
        Arc, RwLock,
        atomic::{AtomicU32, Ordering},
    };
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        process::{Child, Command as TokioCommand},
        sync::mpsc,
    };
    use zbus::{interface, object_server::SignalEmitter, zvariant::OwnedValue};

    const LIMIT: std::time::Duration = std::time::Duration::from_secs(3);
    #[derive(Debug)]
    enum Event {
        Posted(u32, String, String),
        Closed(u32),
    }
    struct NotifyService {
        next: AtomicU32,
        tx: mpsc::Sender<Event>,
    }
    #[interface(name = "org.freedesktop.Notifications")]
    impl NotifyService {
        fn get_capabilities(&self) -> Vec<&str> {
            vec!["body", "actions"]
        }
        #[allow(clippy::too_many_arguments)]
        async fn notify(
            &self,
            _app: &str,
            _replace: u32,
            _icon: &str,
            title: &str,
            body: &str,
            _actions: Vec<String>,
            _hints: HashMap<String, OwnedValue>,
            _timeout: i32,
        ) -> u32 {
            let id = self.next.fetch_add(1, Ordering::SeqCst);
            self.tx
                .send(Event::Posted(id, title.into(), body.into()))
                .await
                .unwrap();
            id
        }
        async fn close_notification(
            &self,
            id: u32,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) {
            let _ = self.tx.send(Event::Closed(id)).await;
            Self::notification_closed(&emitter, id, 3).await.unwrap();
        }
        #[zbus(signal)]
        async fn action_invoked(
            emitter: &SignalEmitter<'_>,
            id: u32,
            key: &str,
        ) -> zbus::Result<()>;
        #[zbus(signal)]
        async fn notification_closed(
            emitter: &SignalEmitter<'_>,
            id: u32,
            reason: u32,
        ) -> zbus::Result<()>;
    }
    struct PrivateBus(Child);
    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.0.start_kill();
        }
    }
    async fn private_bus() -> (PrivateBus, String) {
        let mut child = TokioCommand::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address"])
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut addr = String::new();
        timeout(LIMIT, reader.read_line(&mut addr))
            .await
            .unwrap()
            .unwrap();
        (PrivateBus(child), addr.trim().to_owned())
    }
    fn test_host(
        accounts: Vec<MessagingAccount>,
        conversations: Vec<Conversation>,
    ) -> (
        DesktopHost,
        Arc<RwLock<StateStore>>,
        broadcast::Sender<StateEvent>,
    ) {
        let mut store = StateStore::default();
        for account in accounts {
            store.apply(StateEvent::Messaging(MessagingEvent::Account(
                MessagingAccountEvent::Added(account),
            )));
        }
        for conversation in conversations {
            store.apply(StateEvent::Messaging(MessagingEvent::Conversation(
                ConversationEvent::Added(conversation),
            )));
        }
        let state = Arc::new(RwLock::new(store));
        let (events, _) = broadcast::channel(64);
        let host = DesktopHost::with_hooks(
            Arc::clone(&state),
            events.clone(),
            TestHooks {
                settings: Some(Arc::new(|| Box::pin(async { Ok(vec![]) }))),
                ..Default::default()
            },
        );
        (host, state, events)
    }

    fn emit(
        state: &Arc<RwLock<StateStore>>,
        events: &broadcast::Sender<StateEvent>,
        event: MessagingEvent,
    ) {
        let wrapped = StateEvent::Messaging(event);
        state.write().unwrap().apply(wrapped.clone());
        let _ = events.send(wrapped);
    }

    async fn wait_for_subscriber(events: &broadcast::Sender<StateEvent>) {
        timeout(LIMIT, async {
            while events.receiver_count() == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
    fn account() -> MessagingAccount {
        MessagingAccount {
            id: MessagingAccountId::new("fixture"),
            label: "Fixture".into(),
            connected: true,
            authenticated: true,
        }
    }
    fn conversation() -> Conversation {
        Conversation {
            id: ConversationId::new(MessagingAccountId::new("fixture"), "thread"),
            kind: ConversationKind::Direct,
            transport: TransportKind::Sms,
            title: Some("Known thread".into()),
            participants: vec![Participant {
                local_id: "sender".into(),
                display_name: Some("Sender".into()),
                address: None,
                is_self: false,
            }],
            latest_message_id: None,
            last_activity_at: None,
            unread_count: None,
            cursor: None,
            capabilities: Default::default(),
        }
    }
    fn settings(muted: bool) -> ConversationSettings {
        ConversationSettings {
            conversation_id: conversation().id,
            revision: 1,
            pinned: false,
            archived: false,
            muted,
            unread_reminder: false,
        }
    }
    fn message(id: &str, ts: i64, self_sender: bool) -> Message {
        Message {
            id: handover_core::MessageId::new(conversation().id, id),
            sender: Participant {
                local_id: "sender".into(),
                display_name: Some("Sender".into()),
                address: None,
                is_self: self_sender,
            },
            transport: None,
            sent_at: Some(ts),
            text: Some(format!("body-{id}")),
            attachments: vec![],
            reply_preview: None,
            reply_to: None,
            reactions: vec![],
            deleted: false,
        }
    }
    async fn next(rx: &mut mpsc::Receiver<Event>) -> Event {
        timeout(LIMIT, rx.recv()).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn launcher_badge_uses_unique_unread_conversations_and_emits_clearing_state() {
        let mut first = conversation();
        first.unread_count = Some(4);
        let mut second = conversation();
        second.id = ConversationId::new(MessagingAccountId::new("fixture"), "second");
        second.unread_count = Some(2);
        let mut third = conversation();
        third.id = ConversationId::new(MessagingAccountId::new("fixture"), "third");
        let first_id = first.id.clone();
        let second_id = second.id.clone();
        let third_id = third.id.clone();
        let conversations = HashMap::from([
            (first_id.clone(), first),
            (second_id.clone(), second),
            (third_id.clone(), third),
        ]);
        let read_states = HashMap::from([
            (
                first_id.clone(),
                ReadState {
                    conversation_id: first_id.clone(),
                    last_read_message_id: None,
                    unread: true,
                },
            ),
            (
                second_id.clone(),
                ReadState {
                    conversation_id: second_id.clone(),
                    last_read_message_id: None,
                    unread: false,
                },
            ),
        ]);
        let mut reminder = ConversationSettings::new(third_id.clone());
        reminder.unread_reminder = true;
        let settings = HashMap::from([(third_id.clone(), reminder)]);
        assert_eq!(badge_count(&conversations, &read_states, &settings), 2);

        let (_bus, address) = private_bus().await;
        let launcher = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .name(SERVICE)
            .unwrap()
            .build()
            .await
            .unwrap();
        let observer = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let proxy = Proxy::new(&observer, SERVICE, LAUNCHER_PATH, LAUNCHER_IFACE)
            .await
            .unwrap();
        let mut updates = proxy.receive_signal("Update").await.unwrap();
        update_badge(
            &launcher,
            badge_count(&conversations, &read_states, &settings),
        )
        .await;
        let signal = timeout(LIMIT, updates.next()).await.unwrap().unwrap();
        let (app_uri, properties): (String, HashMap<String, OwnedValue>) =
            signal.body().deserialize().unwrap();
        assert_eq!(app_uri, "application://handover-messages.desktop");
        assert_eq!(i64::try_from(&properties["count"]).unwrap(), 2);
        assert!(bool::try_from(&properties["count-visible"]).unwrap());

        update_badge(&launcher, 0).await;
        let signal = timeout(LIMIT, updates.next()).await.unwrap().unwrap();
        let (_, properties): (String, HashMap<String, OwnedValue>) =
            signal.body().deserialize().unwrap();
        assert_eq!(i64::try_from(&properties["count"]).unwrap(), 0);
        assert!(!bool::try_from(&properties["count-visible"]).unwrap());
    }

    #[tokio::test]
    async fn reconnect_rebuilds_badge_and_does_not_replay_snapshot_latest_message() {
        let (_bus, address) = private_bus().await;
        let (tx, mut events) = mpsc::channel(16);
        let _service = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .name(SERVICE)
            .unwrap()
            .serve_at(
                PATH,
                NotifyService {
                    next: AtomicU32::new(1),
                    tx,
                },
            )
            .unwrap()
            .build()
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-handover-messages");
        tokio::fs::write(&script, "#!/bin/sh\nexit 0\n")
            .await
            .unwrap();
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .await
            .unwrap();
        let mut baseline = conversation();
        baseline.unread_count = Some(1);
        baseline.latest_message_id = Some(MessageId::new(baseline.id.clone(), "history"));

        let make_connection = || async {
            zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap()
        };
        let connection = make_connection().await;
        let observer = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let own_name = connection.unique_name().unwrap().as_str().to_owned();
        let badge_proxy = Proxy::new(&observer, own_name, LAUNCHER_PATH, LAUNCHER_IFACE)
            .await
            .unwrap();
        let mut badges = badge_proxy.receive_signal("Update").await.unwrap();
        let (host, state, bus_events) = test_host(vec![account()], vec![baseline.clone()]);
        let (stop, mut shutdown) = watch::channel(false);
        let worker = tokio::spawn({
            let connection = connection.clone();
            let launcher = script.clone();
            async move { session(&host, &launcher, &connection, &mut shutdown).await }
        });
        let signal = timeout(LIMIT, badges.next()).await.unwrap().unwrap();
        let (_, values): (String, HashMap<String, OwnedValue>) =
            signal.body().deserialize().unwrap();
        assert_eq!(i64::try_from(&values["count"]).unwrap(), 1);
        emit(
            &state,
            &bus_events,
            MessagingEvent::Read(ReadState {
                conversation_id: baseline.id.clone(),
                last_read_message_id: None,
                unread: false,
            }),
        );
        let signal = timeout(LIMIT, badges.next()).await.unwrap().unwrap();
        let (_, values): (String, HashMap<String, OwnedValue>) =
            signal.body().deserialize().unwrap();
        assert_eq!(i64::try_from(&values["count"]).unwrap(), 0);
        let mut updated = baseline.clone();
        updated.unread_count = None;
        emit(
            &state,
            &bus_events,
            MessagingEvent::Conversation(ConversationEvent::Updated(updated.clone())),
        );
        let signal = timeout(LIMIT, badges.next()).await.unwrap().unwrap();
        let (_, values): (String, HashMap<String, OwnedValue>) =
            signal.body().deserialize().unwrap();
        assert_eq!(i64::try_from(&values["count"]).unwrap(), 0);
        updated.unread_count = Some(2);
        emit(
            &state,
            &bus_events,
            MessagingEvent::Conversation(ConversationEvent::Updated(updated)),
        );
        let signal = timeout(LIMIT, badges.next()).await.unwrap().unwrap();
        let (_, values): (String, HashMap<String, OwnedValue>) =
            signal.body().deserialize().unwrap();
        assert_eq!(i64::try_from(&values["count"]).unwrap(), 1);
        stop.send(true).unwrap();
        timeout(LIMIT, worker).await.unwrap().unwrap().unwrap();
        loop {
            let signal = timeout(LIMIT, badges.next()).await.unwrap().unwrap();
            let (_, values): (String, HashMap<String, OwnedValue>) =
                signal.body().deserialize().unwrap();
            if i64::try_from(&values["count"]).unwrap() == 0 {
                break;
            }
        }

        let connection = make_connection().await;
        let own_name = connection.unique_name().unwrap().as_str().to_owned();
        let badge_proxy = Proxy::new(&observer, own_name, LAUNCHER_PATH, LAUNCHER_IFACE)
            .await
            .unwrap();
        let mut badges = badge_proxy.receive_signal("Update").await.unwrap();
        let (host, state, bus_events) = test_host(vec![account()], vec![baseline]);
        let (stop, mut shutdown) = watch::channel(false);
        let worker = tokio::spawn({
            let connection = connection.clone();
            let launcher = script.clone();
            async move { session(&host, &launcher, &connection, &mut shutdown).await }
        });
        let signal = timeout(LIMIT, badges.next()).await.unwrap().unwrap();
        let (_, values): (String, HashMap<String, OwnedValue>) =
            signal.body().deserialize().unwrap();
        assert_eq!(i64::try_from(&values["count"]).unwrap(), 1);
        emit(
            &state,
            &bus_events,
            MessagingEvent::Message(MessageEvent::Added(message(
                "history",
                now_ms() * 1_000,
                false,
            ))),
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(150), events.recv())
                .await
                .is_err()
        );
        stop.send(true).unwrap();
        timeout(LIMIT, worker).await.unwrap().unwrap().unwrap();
        loop {
            let signal = timeout(LIMIT, badges.next()).await.unwrap().unwrap();
            let (_, values): (String, HashMap<String, OwnedValue>) =
                signal.body().deserialize().unwrap();
            if i64::try_from(&values["count"]).unwrap() == 0 {
                break;
            }
        }
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn only_live_incoming_attested_messages_notify_and_default_action_targets_thread() {
        let (_bus, address) = private_bus().await;
        let (tx, mut rx) = mpsc::channel(16);
        let service = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .name(SERVICE)
            .unwrap()
            .serve_at(
                PATH,
                NotifyService {
                    next: AtomicU32::new(1),
                    tx,
                },
            )
            .unwrap()
            .build()
            .await
            .unwrap();
        let connection = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (stop, mut shutdown) = watch::channel(false);
        let bin = dir.path().join("bin");
        tokio::fs::create_dir(&bin).await.unwrap();
        let capture = dir.path().join("argv");
        let script = bin.join("handover-messages");
        tokio::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                capture.display()
            ),
        )
        .await
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .await
            .unwrap();
        let (host, state, bus_events) = test_host(vec![account()], vec![conversation()]);
        let worker = tokio::spawn({
            let connection = connection.clone();
            let launcher = script.clone();
            async move { session(&host, &launcher, &connection, &mut shutdown).await }
        });
        wait_for_subscriber(&bus_events).await;
        let emitter = service
            .object_server()
            .interface::<_, NotifyService>(PATH)
            .await
            .unwrap();
        let recent = now_ms() * 1_000;
        for rejected in [
            message("self", recent, true),
            message("unknown-time", -1, false),
            message("history", (recent / 1_000 - 120_000) * 1_000, false),
        ] {
            emit(
                &state,
                &bus_events,
                MessagingEvent::Message(MessageEvent::Added(rejected)),
            );
        }
        emit(
            &state,
            &bus_events,
            MessagingEvent::ConversationSettings(settings(true)),
        );
        // Workspace organization remains attached to a temporarily removed chat.
        emit(
            &state,
            &bus_events,
            MessagingEvent::Conversation(ConversationEvent::Removed(conversation().id)),
        );
        emit(
            &state,
            &bus_events,
            MessagingEvent::Conversation(ConversationEvent::Added(conversation())),
        );
        emit(
            &state,
            &bus_events,
            MessagingEvent::Message(MessageEvent::Added(message("muted", recent, false))),
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), rx.recv())
                .await
                .is_err()
        );
        emit(
            &state,
            &bus_events,
            MessagingEvent::ConversationSettings(settings(false)),
        );
        emit(
            &state,
            &bus_events,
            MessagingEvent::Message(MessageEvent::Added(message("incoming", recent, false))),
        );
        let (id, title, body) = match next(&mut rx).await {
            Event::Posted(id, title, body) => (id, title, body),
            other => panic!("{other:?}"),
        };
        assert_eq!(title, "Known thread");
        assert_eq!(body, "body-incoming");
        assert_eq!(
            action_target(
                id,
                "default",
                &HashMap::from([(id, ("fixture".into(), "thread".into()))])
            ),
            Some(("fixture".into(), "thread".into()))
        );
        assert_eq!(
            action_target(
                id,
                "reply",
                &HashMap::from([(id, ("fixture".into(), "thread".into()))])
            ),
            Some(("fixture".into(), "thread".into()))
        );
        NotifyService::action_invoked(emitter.signal_emitter(), id, "default")
            .await
            .unwrap();
        timeout(LIMIT, async {
            while !capture.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            tokio::fs::read_to_string(&capture).await.unwrap(),
            "--account=fixture\n--conversation=thread\n"
        );
        NotifyService::action_invoked(emitter.signal_emitter(), id, "reply")
            .await
            .unwrap();
        timeout(LIMIT, async {
            loop {
                if tokio::fs::read_to_string(&capture)
                    .await
                    .unwrap_or_default()
                    .ends_with("--reply\n")
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        emit(
            &state,
            &bus_events,
            MessagingEvent::ConversationSettings(settings(true)),
        );
        assert!(matches!(next(&mut rx).await, Event::Closed(closed) if closed==id));
        emit(
            &state,
            &bus_events,
            MessagingEvent::ConversationSettings(settings(false)),
        );
        emit(
            &state,
            &bus_events,
            MessagingEvent::Message(MessageEvent::Added(message("incoming2", recent, false))),
        );
        let second_id = match next(&mut rx).await {
            Event::Posted(id, _, _) => id,
            other => panic!("{other:?}"),
        };
        emit(
            &state,
            &bus_events,
            MessagingEvent::Read(ReadState {
                conversation_id: conversation().id,
                last_read_message_id: None,
                unread: false,
            }),
        );
        assert!(matches!(next(&mut rx).await, Event::Closed(closed) if closed==second_id));
        stop.send(true).unwrap();
        timeout(LIMIT, worker).await.unwrap().unwrap().unwrap();
    }
}
