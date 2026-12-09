use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use handover_core::{ConversationId, MessagingAccountId};
use handover_ipc::{Client, ErrorCode, IpcError, ServerPayload};
use tokio::time::sleep;

use super::*;
use crate::messaging_backend::{MessagingHub, spawn_supervisor};

fn live_device(name: &str, percentage: u8) -> handover_core::Device {
    handover_core::Device {
        id: handover_core::DeviceId::new(name.to_lowercase()),
        name: name.into(),
        connected: true,
        paired: true,
        battery: Some(handover_core::BatteryState::new(percentage, false).expect("valid battery")),
        connectivity: None,
        capabilities: std::collections::BTreeSet::from([handover_core::Capability::Battery]),
    }
}

fn helper_binary() -> Option<PathBuf> {
    for candidate in [
        PathBuf::from("../target/debug/handover-gmessages-helper"),
        PathBuf::from("target/debug/handover-gmessages-helper"),
    ] {
        if candidate.is_file() {
            return candidate.canonicalize().ok();
        }
    }
    None
}

async fn wait_until(mut condition: impl FnMut() -> bool, timeout: Duration, what: &str) {
    let start = Instant::now();
    while !condition() {
        if start.elapsed() > timeout {
            panic!("timed out waiting for {what}");
        }
        sleep(Duration::from_millis(50)).await;
    }
}

/// Full live walkthrough against the in-memory loopback helper: login,
/// seeded SMS/RCS/group conversations, paged history, send, attachment,
/// reply, reactions, typing, read state, delivery progression, open,
/// delete, restart recovery, isolation, and logout.
#[tokio::test]
async fn messaging_end_to_end_through_loopback_helper() {
    let Some(helper) = helper_binary() else {
        eprintln!("skipping live messaging test: helper binary not built");
        return;
    };
    let state_home = tempfile::tempdir().expect("state home");
    // Test-only env mutation. No other test in this binary reads these
    // variables, and the helper child inherits them for secret storage.
    unsafe {
        std::env::set_var("HANDOVER_GMESSAGES_HELPER", &helper);
        std::env::set_var("XDG_STATE_HOME", state_home.path());
    }

    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("handoverd.sock");
    let mut store = StateStore::default();
    store.apply(StateEvent::Device(DeviceEvent::Added(live_device(
        "Phone", 72,
    ))));
    let state = Arc::new(RwLock::new(store));
    let (events, _) = broadcast::channel(EVENT_CAPACITY);
    let hub = MessagingHub::new();
    let supervisor = spawn_supervisor(Arc::clone(&state), events.clone(), hub.clone());
    let server = IpcServer::bind_at(
        path.clone(),
        Arc::clone(&state),
        events.clone(),
        Some(hub.clone()),
    )
    .await
    .expect("server binds");
    let task = tokio::spawn(async move {
        server.run().await.expect("server runs");
    });

    let mut client = Client::connect_to(path.clone()).await.expect("connect");
    let subscriber = Client::connect_to(path.clone()).await.expect("connect");
    let mut subscription = subscriber.subscribe().await.expect("subscribe");

    // The supervisor spawns asynchronously; wait for the helper link.
    wait_until(
        || hub.try_has_sender(),
        Duration::from_secs(10),
        "helper link",
    )
    .await;

    // Empty bundles are rejected before touching the helper.
    let login_error = client
        .messaging_login(MessagingAccountId::new("gmessages:test"), String::new())
        .await
        .expect_err("empty bundle");
    assert!(matches!(
        login_error,
        IpcError::Server {
            code: ErrorCode::CredentialRejected,
            ..
        }
    ));

    // Login queues the bundle with the helper; pairing completes on sync.
    client
        .messaging_login(MessagingAccountId::new("gmessages:test"), "dGVzdA==".into())
        .await
        .expect("login accepted");
    wait_until(
        || {
            state
                .read()
                .unwrap()
                .messaging()
                .account(&MessagingAccountId::new("gmessages:test"))
                .is_some_and(|account| account.authenticated)
        },
        Duration::from_secs(15),
        "authenticated account",
    )
    .await;

    // Seeded SMS, RCS, and group conversations load.
    let conversations = client
        .messaging_conversations(MessagingAccountId::new("gmessages:test"))
        .await
        .expect("conversations");
    assert_eq!(conversations.len(), 3);
    let rcs = conversations
        .iter()
        .find(|conversation| conversation.id.local_id == "thread-rcs")
        .expect("rcs thread");
    assert_eq!(rcs.transport, handover_core::TransportKind::Rcs);
    assert!(
        rcs.capabilities
            .contains(&handover_core::MessagingCapability::Text)
    );
    let group = conversations
        .iter()
        .find(|conversation| conversation.id.local_id == "thread-group")
        .expect("group thread");
    assert_eq!(group.kind, handover_core::ConversationKind::Group);
    assert_eq!(group.participants.len(), 3);

    // Missing archived originals use a scoped helper read without replacing
    // the current message window or marking the conversation read.
    wait_until(
        || state.read().unwrap().messaging().history_loaded(&rcs.id),
        Duration::from_secs(15),
        "initial helper window",
    )
    .await;
    let before_lookup = state
        .read()
        .unwrap()
        .messaging()
        .history(&rcs.id, 100, None)
        .ok();
    let original = client
        .message_context(MessageId::new(rcs.id.clone(), "m1"))
        .await
        .expect("uncached original fetched through helper");
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].id.local_id, "m1");
    assert_eq!(
        state
            .read()
            .unwrap()
            .messaging()
            .history(&rcs.id, 100, None)
            .ok(),
        before_lookup
    );

    let archive =
        crate::messaging_archive::MessageArchive::open(&directory.path().join("refresh.sqlite"))
            .unwrap();
    let mut stale_original = original[0].clone();
    stale_original.text = Some("Stale archived metadata".into());
    archive
        .store_page(rcs.id.clone(), None, vec![stale_original], None)
        .await
        .unwrap();
    state.write().unwrap().message_archive = Some(archive);
    let fresh = client
        .refresh_message_context(MessageId::new(rcs.id.clone(), "m1"))
        .await
        .expect("refresh saved source page through helper");
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].id.local_id, "m1");
    assert_eq!(
        fresh[0].text, original[0].text,
        "explicit refresh must bypass the stale archive page"
    );
    state.write().unwrap().message_archive = None;

    // Paged history: newest page plus an older cursor page.
    let (page, next) = client
        .messaging_history(rcs.id.clone(), Some(2), None)
        .await
        .expect("history");
    assert_eq!(page.len(), 2);
    let next = next.expect("older page exists");
    let (older, end) = client
        .messaging_history(rcs.id.clone(), Some(10), Some(next))
        .await
        .expect("older history");
    assert!(!older.is_empty());
    assert!(end.is_none());

    // A live event can create a short cache before history has been
    // fetched. Default-size reads must fill it from the provider too.
    {
        let mut store = state.write().unwrap();
        for message in &older {
            store.apply(StateEvent::Messaging(
                handover_core::MessagingEvent::Message(handover_core::MessageEvent::Removed(
                    message.id.clone(),
                )),
            ));
        }
    }
    let (refilled, _) = client
        .messaging_history(rcs.id.clone(), None, None)
        .await
        .expect("default history fills short cache");
    assert_eq!(refilled.len(), page.len() + older.len());

    // Unknown conversations stay unknown; bogus cursors report a gap.
    let missing = ConversationId::new(MessagingAccountId::new("gmessages:test"), "missing");
    let unknown = client
        .messaging_history(missing.clone(), None, None)
        .await
        .expect_err("unknown conversation");
    assert!(matches!(
        unknown,
        IpcError::Server {
            code: ErrorCode::UnknownConversation,
            conversation_id: Some(id),
            ..
        } if id == missing
    ));
    let gap = client
        .messaging_history(rcs.id.clone(), None, Some("missing-cursor".into()))
        .await
        .expect_err("cursor gap");
    assert!(matches!(
        gap,
        IpcError::Server {
            code: ErrorCode::HistoryUnavailable,
            conversation_id: Some(id),
            ..
        } if id == rcs.id
    ));

    // Reactions need an attested capability: the SMS thread has none.
    let sms = conversations
        .iter()
        .find(|conversation| conversation.id.local_id == "thread-sms")
        .expect("sms thread");
    let (sms_history, _) = client
        .messaging_history(sms.id.clone(), Some(1), None)
        .await
        .expect("sms history");
    let sms_message = sms_history.first().expect("sms message").id.clone();
    let react_error = client
        .react_to_message(sms_message, "❤".into())
        .await
        .expect_err("sms reactions unattested");
    assert!(matches!(
        react_error,
        IpcError::Server {
            code: ErrorCode::UnsupportedMessagingCapability,
            ..
        }
    ));

    // Send text: accepted now, displayed later, never assumed.
    let submit = handover_core::MessageDraft {
        conversation_id: rcs.id.clone(),
        text: "hello from the live test".into(),
        reply_to: None,
        revision: 0,
        pending_operation: None,
    };
    let request_id = client
        .submit_message_draft(submit.clone())
        .await
        .expect("send accepted");
    let bound_text = client.message_draft(rcs.id.clone()).await.unwrap();
    assert_eq!(
        bound_text.pending_operation.as_deref(),
        Some(request_id.as_str())
    );
    assert_eq!(bound_text.text, submit.text);
    assert!(
        client.resolve_draft_send(bound_text.clone()).await.is_err(),
        "acceptance alone cannot clear a text draft"
    );
    assert!(
        client.submit_message_draft(submit).await.is_err(),
        "a bound draft cannot be submitted twice"
    );
    assert!(request_id.starts_with("send-"));
    // Drain the attested pipeline one stage per sync.
    for _ in 0..3 {
        client
            .messaging_sync(MessagingAccountId::new("gmessages:test"))
            .await
            .expect("sync");
    }
    let displayed = wait_for_status(&mut subscription, "displayed").await;
    let cleared = client.resolve_draft_send(bound_text).await.unwrap();
    assert!(cleared.text.is_empty());
    assert!(cleared.pending_operation.is_none());
    assert!(displayed.starts_with("gmessages:test:thread-rcs:out-"));
    let operations = client
        .messaging_outgoing()
        .await
        .expect("outgoing snapshot");
    let operation = operations
        .iter()
        .find(|operation| operation.id == request_id)
        .expect("send retained");
    assert_eq!(
        operation.outcome,
        handover_core::OutgoingOutcome::Provider(handover_core::MessageStatus::Displayed)
    );
    assert_eq!(
        operation
            .message_id
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some(displayed.as_str())
    );

    // The sent message is visible with self attribution.
    let replacement = Client::connect_to(path.clone())
        .await
        .expect("replacement client");
    let mut replacement = replacement
        .subscribe()
        .await
        .expect("replacement subscribes");
    let snapshot = replacement.next_message().await.expect("outgoing snapshot");
    assert!(
        matches!(snapshot.payload, ServerPayload::OutgoingOperations { operations, done: true }
        if operations.iter().any(|operation| operation.id == request_id))
    );

    let (fresh, _) = client
        .messaging_history(rcs.id.clone(), Some(10), None)
        .await
        .expect("fresh history");
    let own = fresh
        .iter()
        .find(|message| {
            message.sender.is_self && message.text.as_deref() == Some("hello from the live test")
        })
        .expect("own message stored")
        .id
        .clone();

    // Reply sends into the same thread (validated by the daemon).
    client
        .send_message_text(rcs.id.clone(), "a reply in the same thread".into())
        .await
        .expect("reply accepted");

    // Attachment round trip with a real staged file.
    let attachment_dir = tempfile::tempdir().expect("attachment dir");
    let attachment_path = attachment_dir.path().join("live ✓.bin");
    tokio::fs::write(&attachment_path, b"live attachment bytes")
        .await
        .expect("write attachment");
    let file_url = url::Url::from_file_path(&attachment_path)
        .expect("file url")
        .to_string();
    client
        .send_message_file(rcs.id.clone(), file_url, Some("caption".into()))
        .await
        .expect("attachment accepted");
    wait_for_attachment(&mut subscription, "live ✓.bin").await;
    let (with_file, _) = client
        .messaging_history(rcs.id.clone(), Some(10), None)
        .await
        .expect("history with file");
    let staged = with_file
        .iter()
        .find(|message| {
            message
                .attachments
                .iter()
                .any(|attachment| attachment.name.as_deref() == Some("live ✓.bin"))
        })
        .expect("attachment stored");
    let staged_path = staged.attachments[0]
        .staged_path
        .as_deref()
        .expect("helper returned a confined staged path");
    assert!(staged_path.contains("/handover/gmessages/imported/"));
    assert_ne!(staged_path, attachment_path.to_str().unwrap());

    let group_a = attachment_dir.path().join("group-a.png");
    let group_b = attachment_dir.path().join("program.cc");
    tokio::fs::write(&group_a, b"original first file")
        .await
        .unwrap();
    tokio::fs::write(&group_b, b"int main() { return 0; }\n")
        .await
        .unwrap();
    let urls = [&group_a, &group_b]
        .iter()
        .map(|path| url::Url::from_file_path(path).unwrap().to_string())
        .collect::<Vec<_>>();
    let group_operation = client
        .send_message_files(
            rcs.id.clone(),
            urls.clone(),
            Some("one grouped caption".into()),
        )
        .await
        .expect("one multi-file submission");
    wait_for_attachment(&mut subscription, "group-a.png").await;
    let (grouped_history, _) = client
        .messaging_history(rcs.id.clone(), Some(10), None)
        .await
        .unwrap();
    let grouped = grouped_history
        .iter()
        .filter(|message| message.text.as_deref() == Some("one grouped caption"))
        .collect::<Vec<_>>();
    assert_eq!(grouped.len(), 1, "one message holds the whole group");
    let combined = grouped[0];
    assert_eq!(combined.attachments.len(), 2);
    assert_eq!(combined.attachments[0].name.as_deref(), Some("group-a.png"));
    assert_eq!(combined.attachments[1].name.as_deref(), Some("program.cc"));
    for (attachment, original) in combined.attachments.iter().zip([&group_a, &group_b]) {
        assert_eq!(
            tokio::fs::read(attachment.staged_path.as_ref().unwrap())
                .await
                .unwrap(),
            tokio::fs::read(original).await.unwrap()
        );
    }
    let operations = client.messaging_outgoing().await.unwrap();
    let operation = operations
        .iter()
        .find(|operation| operation.id == group_operation)
        .unwrap();
    assert_eq!(operation.kind, handover_core::OutgoingOperationKind::Media);
    assert_eq!(operation.message_id.as_ref(), Some(&combined.id));
    let sources = urls
        .iter()
        .map(|file_url| handover_core::AttachmentDraftSource {
            file_url: file_url.clone(),
            mime: None,
        })
        .collect();
    let saved = client
        .save_attachment_queue(rcs.id.clone(), sources, 0)
        .await
        .unwrap();
    assert!(
        client
            .attachment_send(
                rcs.id.clone(),
                request_id.clone(),
                "caption".into(),
                saved.revision,
                false
            )
            .await
            .is_err(),
        "a text operation cannot bind a media draft"
    );
    let bound = client
        .attachment_send(
            rcs.id.clone(),
            group_operation.clone(),
            "one grouped caption".into(),
            saved.revision,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        bound.pending_operation.as_deref(),
        Some(group_operation.as_str())
    );
    assert!(
        client
            .attachment_send(
                rcs.id.clone(),
                group_operation.clone(),
                String::new(),
                bound.revision,
                true
            )
            .await
            .is_err(),
        "command acceptance is not evidence of a sent message"
    );
    let mut send_events = events.subscribe();
    for _ in 0..10 {
        client
            .messaging_sync(rcs.id.account_id.clone())
            .await
            .unwrap();
    }
    // Sync acceptance can precede publication of the helper's status events.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let confirmed = state
                .read()
                .unwrap()
                .messaging()
                .outgoing(&group_operation)
                .is_some_and(|operation| {
                    matches!(
                        operation.outcome,
                        handover_core::OutgoingOutcome::Provider(
                            handover_core::MessageStatus::Sent
                                | handover_core::MessageStatus::Delivered
                                | handover_core::MessageStatus::Displayed
                        )
                    )
                });
            if confirmed {
                break;
            }
            match send_events.recv().await {
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("send event channel closed"),
            }
        }
    })
    .await
    .expect("grouped attachment send status reaches the daemon");
    let cleared = client
        .attachment_send(
            rcs.id.clone(),
            group_operation.clone(),
            String::new(),
            bound.revision,
            true,
        )
        .await
        .unwrap();
    assert!(cleared.attachment.is_none());
    assert!(cleared.pending_operation.is_none());
    let count_before = operations.len();
    let missing_url = url::Url::from_file_path(attachment_dir.path().join("missing"))
        .unwrap()
        .to_string();
    assert!(
        client
            .send_message_files(
                rcs.id.clone(),
                vec![urls[0].clone(), missing_url],
                Some("must not submit".into())
            )
            .await
            .is_err()
    );
    assert_eq!(
        client.messaging_outgoing().await.unwrap().len(),
        count_before,
        "invalid group creates no send operation"
    );

    // Reactions add and remove.
    client
        .react_to_message(own.clone(), "👍".into())
        .await
        .expect("react accepted");
    wait_for_reaction(&mut subscription, &own, "👍", true).await;
    let (reacted, _) = client
        .messaging_history(rcs.id.clone(), Some(10), None)
        .await
        .expect("reacted history");
    let entry = reacted
        .iter()
        .find(|message| message.id == own)
        .expect("own message");
    assert!(
        entry
            .reactions
            .iter()
            .any(|reaction| reaction.emoji == "👍")
    );
    client
        .unreact_to_message(own.clone(), "👍".into())
        .await
        .expect("unreact accepted");
    wait_for_reaction(&mut subscription, &own, "👍", false).await;
    let (unreacted, _) = client
        .messaging_history(rcs.id.clone(), Some(10), None)
        .await
        .expect("unreacted history");
    let entry = unreacted
        .iter()
        .find(|message| message.id == own)
        .expect("own message");
    assert!(entry.reactions.is_empty());

    // Only own messages can be deleted; peer messages are rejected.
    let peer = fresh
        .iter()
        .find(|message| !message.sender.is_self)
        .expect("peer message")
        .id
        .clone();
    let delete_error = client
        .delete_message(peer)
        .await
        .expect_err("peer delete rejected");
    assert!(matches!(
        delete_error,
        IpcError::Server {
            code: ErrorCode::InvalidMessagingCommand,
            ..
        }
    ));
    client
        .delete_message(own.clone())
        .await
        .expect("delete accepted");
    wait_for_message_removed(&mut subscription, &own).await;
    let (after_delete, _) = client
        .messaging_history(rcs.id.clone(), Some(20), None)
        .await
        .expect("history after delete");
    assert!(!after_delete.iter().any(|message| message.id == own));

    // Typing-start queues; the helper reports inbound typing.
    client
        .start_typing(rcs.id.clone())
        .await
        .expect("typing accepted");
    wait_for_typing(&mut subscription, &rcs.id).await;

    // Mark read clears the unread flag.
    client
        .mark_conversation_read(rcs.id.clone(), None)
        .await
        .expect("read accepted");
    wait_until(
        || {
            state
                .read()
                .unwrap()
                .messaging()
                .snapshot_read()
                .iter()
                .any(|read| read.conversation_id == rcs.id && !read.unread)
        },
        Duration::from_secs(10),
        "read state",
    )
    .await;

    // Open a new conversation by address.
    client
        .open_conversation(
            MessagingAccountId::new("gmessages:test"),
            vec!["+15559999".into()],
        )
        .await
        .expect("open accepted");
    wait_until(
        || {
            state
                .read()
                .unwrap()
                .messaging()
                .snapshot_conversations()
                .len()
                == 4
        },
        Duration::from_secs(10),
        "opened conversation",
    )
    .await;

    // Helper traffic never disturbs device state.
    assert_eq!(client.devices().await.expect("devices").len(), 1);

    // Logout revokes access: the account and its state disappear.
    client
        .messaging_logout(MessagingAccountId::new("gmessages:test"))
        .await
        .expect("logout accepted");
    wait_until(
        || {
            state
                .read()
                .unwrap()
                .messaging()
                .snapshot_accounts()
                .is_empty()
        },
        Duration::from_secs(10),
        "account removal",
    )
    .await;
    assert!(
        state
            .read()
            .unwrap()
            .messaging()
            .snapshot_conversations()
            .is_empty()
    );

    // Shut the helper down so no orphan process outlives the test:
    // aborting the supervisor drops the child (kill-on-drop).
    supervisor.abort();
    task.abort();
    unsafe {
        std::env::remove_var("HANDOVER_GMESSAGES_HELPER");
        std::env::remove_var("XDG_STATE_HOME");
    }
}

async fn wait_for_status(subscription: &mut handover_ipc::Subscription, status: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if Instant::now() > deadline {
            panic!("timed out waiting for status {status}");
        }
        let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
            .await
            .expect("event in time")
            .expect("event decodes");
        if let ServerPayload::MessageStatus { update } = message.payload {
            let rendered = format!("{:?}", update.status).to_lowercase();
            if rendered.contains(status) {
                return update.message_id.to_string();
            }
        }
    }
}

async fn wait_for_reaction(
    subscription: &mut handover_ipc::Subscription,
    message_id: &MessageId,
    emoji: &str,
    present: bool,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if Instant::now() > deadline {
            panic!("timed out waiting for reaction state");
        }
        let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
            .await
            .expect("event in time")
            .expect("event decodes");
        let matches = match message.payload {
            ServerPayload::MessageAdded { message } | ServerPayload::MessageUpdated { message }
                if message.id == *message_id =>
            {
                message
                    .reactions
                    .iter()
                    .any(|reaction| reaction.emoji == emoji)
            }
            _ => continue,
        };
        if matches == present {
            return;
        }
    }
}

async fn wait_for_attachment(subscription: &mut handover_ipc::Subscription, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if Instant::now() > deadline {
            panic!("timed out waiting for attachment state");
        }
        let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
            .await
            .expect("event in time")
            .expect("event decodes");
        match message.payload {
            ServerPayload::MessageAdded { message } | ServerPayload::MessageUpdated { message }
                if message
                    .attachments
                    .iter()
                    .any(|attachment| attachment.name.as_deref() == Some(name)) =>
            {
                return;
            }
            _ => {}
        }
    }
}

async fn wait_for_message_removed(
    subscription: &mut handover_ipc::Subscription,
    message_id: &MessageId,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if Instant::now() > deadline {
            panic!("timed out waiting for message removal");
        }
        let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
            .await
            .expect("event in time")
            .expect("event decodes");
        if let ServerPayload::MessageRemoved {
            message_id: removed,
        } = message.payload
            && removed == *message_id
        {
            return;
        }
    }
}

async fn wait_for_typing(
    subscription: &mut handover_ipc::Subscription,
    conversation: &ConversationId,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if Instant::now() > deadline {
            panic!("timed out waiting for typing");
        }
        let message = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
            .await
            .expect("event in time")
            .expect("event decodes");
        if let ServerPayload::Typing { state } = message.payload
            && &state.conversation_id == conversation
            && !state.participant_ids.is_empty()
        {
            return;
        }
    }
}
