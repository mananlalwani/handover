use std::sync::{Arc, RwLock};

use handover_core::{
    BatteryState, Capability, Conversation, ConversationEvent, ConversationId, ConversationKind,
    Device, DeviceId, Message, MessageId, MessagingAccount, MessagingAccountEvent,
    MessagingAccountId, MessagingEvent as CoreEvent, Participant, TransportKind,
};
use handover_ipc::{Client, ErrorCode, IpcError, ServerMessage, ServerPayload};
use std::collections::BTreeSet;

use super::*;

fn seeded_state() -> Arc<RwLock<StateStore>> {
    let account_id = MessagingAccountId::new("gmessages:test");
    let conversation_id = ConversationId::new(account_id.clone(), "thread-1");
    let mut store = StateStore::default();
    store.apply(StateEvent::Messaging(CoreEvent::Account(
        MessagingAccountEvent::Added(MessagingAccount {
            id: account_id.clone(),
            label: "Test".into(),
            connected: true,
            authenticated: true,
        }),
    )));
    store.apply(StateEvent::Messaging(CoreEvent::Conversation(
        ConversationEvent::Added(Conversation {
            id: conversation_id.clone(),
            kind: ConversationKind::Direct,
            transport: TransportKind::Rcs,
            title: None,
            participants: vec![
                Participant {
                    local_id: "self".into(),
                    display_name: None,
                    address: None,
                    is_self: true,
                },
                Participant {
                    local_id: "peer".into(),
                    display_name: None,
                    address: None,
                    is_self: false,
                },
            ],
            latest_message_id: Some(MessageId::new(conversation_id.clone(), "m1")),
            last_activity_at: None,
            unread_count: None,
            cursor: None,
            capabilities: BTreeSet::from([handover_core::MessagingCapability::Text]),
        }),
    )));
    store.apply(StateEvent::Messaging(CoreEvent::Message(
        handover_core::MessageEvent::Added(Message {
            id: MessageId::new(conversation_id, "m1"),
            sender: Participant {
                local_id: "peer".into(),
                display_name: None,
                address: None,
                is_self: false,
            },
            transport: None,
            sent_at: Some(10),
            text: Some("hello".into()),
            attachments: vec![],
            reply_preview: None,
            reply_to: None,
            reactions: vec![],
            deleted: false,
        }),
    )));
    Arc::new(RwLock::new(store))
}

#[tokio::test]
async fn large_conversation_lists_keep_order_and_terminal_chunk() {
    let state = seeded_state();
    let account = MessagingAccountId::new("gmessages:test");
    let expected = {
        let mut store = state.write().unwrap();
        let mut template = store.messaging().snapshot_conversations().remove(0);
        template.kind = ConversationKind::Group;
        template.latest_message_id = None;
        template.participants = (0..16)
            .map(|index| Participant {
                local_id: format!("participant-{index}"),
                display_name: Some("x".repeat(128)),
                address: None,
                is_self: index == 0,
            })
            .collect();
        for index in 0..400 {
            let mut conversation = template.clone();
            conversation.id = ConversationId::new(account.clone(), format!("group-{index}"));
            store.apply(StateEvent::Messaging(CoreEvent::Conversation(
                ConversationEvent::Added(conversation),
            )));
        }
        store.messaging().snapshot_conversations()
    };
    assert_eq!(expected.len(), 401);
    let mut bytes = Vec::new();
    handle_conversations(account, &mut bytes, &state)
        .await
        .unwrap();
    let lines: Vec<_> = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    assert!(lines.len() > 1);
    let mut actual = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        assert!(line.len() < handover_ipc::PREFERRED_LINE_BYTES);
        let response: ServerMessage = serde_json::from_slice(line).unwrap();
        let ServerPayload::ConversationsChunk {
            conversations,
            done,
        } = response.payload
        else {
            panic!("expected conversation chunk");
        };
        assert_eq!(done, index + 1 == lines.len());
        actual.extend(conversations);
    }
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn native_browser_login_bundle_is_rejected_for_the_production_helper() {
    let hub = crate::messaging_backend::MessagingHub::new();
    hub.set_helper_name(Some("handover-gmessages/production".into()))
        .await;
    let mut writer = Vec::new();
    let bundle = format!(
        "{}eA==",
        handover_gmessages::contract::NATIVE_BROWSER_LOGIN_BUNDLE_PREFIX
    );
    let handled = super::handle_login(
        MessagingAccountId::new("gmessages-test"),
        bundle,
        &mut writer,
        &Some(hub.clone()),
    )
    .await
    .unwrap();
    assert!(handled);
    let response: ServerMessage = serde_json::from_slice(&writer[..writer.len() - 1]).unwrap();
    assert!(matches!(
        response.payload,
        ServerPayload::Error {
            code: ErrorCode::CredentialRejected,
            ..
        }
    ));
    assert!(!hub.try_has_sender());
}

#[tokio::test]
async fn native_browser_login_bundle_reaches_only_the_in_tree_helper() {
    let hub = crate::messaging_backend::MessagingHub::new();
    hub.set_helper_name(Some(
        handover_gmessages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME.into(),
    ))
    .await;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    hub.set_sender(Some(sender)).await;
    let account_id = MessagingAccountId::new("gmessages-test");
    let bundle = format!(
        "{}eA==",
        handover_gmessages::contract::NATIVE_BROWSER_LOGIN_BUNDLE_PREFIX
    );
    let mut writer = Vec::new();
    super::handle_login(account_id.clone(), bundle.clone(), &mut writer, &Some(hub))
        .await
        .unwrap();

    let accepted: ServerMessage = serde_json::from_slice(&writer[..writer.len() - 1]).unwrap();
    assert_eq!(
        accepted.payload,
        ServerPayload::AccountAccepted { account_id }
    );
    assert!(matches!(
        receiver.recv().await,
        Some(handover_gmessages::contract::HelperCommand::Login {
            account,
            bundle_b64,
        }) if account == "gmessages-test" && bundle_b64 == bundle
    ));
}

async fn server_without_helper(
    state: Arc<RwLock<StateStore>>,
) -> (tempfile::TempDir, PathBuf, tokio::task::JoinHandle<()>) {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("handoverd.sock");
    let (events, _) = broadcast::channel(EVENT_CAPACITY);
    let server = IpcServer::bind_at(path.clone(), Arc::clone(&state), events, None)
        .await
        .expect("server binds");
    let task = tokio::spawn(async move {
        server.run().await.expect("server runs");
    });
    (directory, path, task)
}

#[tokio::test]
async fn helper_down_reports_unavailable_without_touching_devices() {
    let state = seeded_state();
    state
        .write()
        .unwrap()
        .apply(StateEvent::Device(DeviceEvent::Added(Device {
            id: DeviceId::new("phone"),
            name: "Phone".into(),
            connected: true,
            paired: true,
            battery: Some(BatteryState::new(72, false).expect("valid")),
            connectivity: None,
            capabilities: BTreeSet::from([Capability::Battery]),
        })));
    let (_directory, path, task) = server_without_helper(state).await;
    let mut client = Client::connect_to(path).await.expect("connect");

    // Devices keep working with no helper configured.
    assert_eq!(client.devices().await.expect("devices").len(), 1);

    // Validation still runs first: unknown targets report as unknown.
    let missing = ConversationId::new(MessagingAccountId::new("gmessages:test"), "missing");
    let unknown = client
        .send_message_text(missing.clone(), "hi".into())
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

    // Known targets fail closed with MessagingUnavailable, never with a
    // guessed acceptance.
    let thread = ConversationId::new(MessagingAccountId::new("gmessages:test"), "thread-1");
    let down = client
        .send_message_text(thread.clone(), "hi".into())
        .await
        .expect_err("helper down");
    assert!(matches!(
        down,
        IpcError::Server {
            code: ErrorCode::MessagingUnavailable,
            conversation_id: Some(id),
            ..
        } if id == thread
    ));
    task.abort();
}

#[tokio::test]
async fn login_rejects_bad_bundles_before_helper_contact() {
    let (_directory, path, task) = server_without_helper(seeded_state()).await;
    let mut client = Client::connect_to(path).await.expect("connect");
    let error = client
        .messaging_login(MessagingAccountId::new("gmessages:test"), String::new())
        .await
        .expect_err("empty bundle");
    assert!(matches!(
        error,
        IpcError::Server {
            code: ErrorCode::CredentialRejected,
            ..
        }
    ));
    // An oversized bundle cannot even cross the 64 KiB IPC line limit:
    // it fails closed at the transport (line-too-long, a closed
    // connection, or a broken pipe on the racing write), never reaching
    // the helper.
    let error = client
        .messaging_login(
            MessagingAccountId::new("gmessages:test"),
            "x".repeat(256 * 1024 + 1),
        )
        .await
        .expect_err("oversized bundle");
    assert!(
        matches!(
            error,
            IpcError::LineTooLong
                | IpcError::ConnectionClosed
                | IpcError::Server { .. }
                | IpcError::Io(_)
        ),
        "oversized bundle must fail closed, got {error:?}"
    );
    task.abort();
}

#[tokio::test]
async fn older_archived_history_is_served_without_a_provider_request() {
    let directory = tempfile::tempdir().unwrap();
    let archive =
        crate::messaging_archive::MessageArchive::open(&directory.path().join("history.sqlite"))
            .unwrap();
    let state = seeded_state();
    let template = state.read().unwrap().messaging().snapshot_messages()[0].clone();
    let id = template.id.conversation_id.clone();
    let mut messages = Vec::new();
    for number in 1..=100 {
        let mut message = template.clone();
        message.id.local_id = format!("archived-{number}");
        message.sent_at = Some(number);
        messages.push(message);
    }
    archive
        .store_page(
            id.clone(),
            Some("outside-live-window".into()),
            messages.clone(),
            None,
        )
        .await
        .unwrap();
    state.write().unwrap().message_archive = Some(archive);
    let hub = MessagingHub::new();
    let (sender, mut commands) = tokio::sync::mpsc::channel(8);
    hub.set_sender(Some(sender)).await;
    let mut output = Vec::new();
    handle_history(
        id,
        Some(100),
        Some("outside-live-window".into()),
        &mut output,
        &state,
        &Some(hub),
    )
    .await
    .unwrap();
    let result: ServerMessage = serde_json::from_slice(&output).unwrap();
    let ServerPayload::History {
        messages: restored,
        cursor_next,
        ..
    } = result.payload
    else {
        panic!("expected archived history");
    };
    assert_eq!(restored, messages);
    assert!(cursor_next.is_none());
    assert!(commands.try_recv().is_err());
}

#[tokio::test]
async fn stale_newest_archive_requires_refresh_and_reports_scoped_failure() {
    for (empty, cached_timestamp) in [
        (false, Some(4 * 60 + 5)),
        (false, None),
        (true, Some(4 * 60 + 5)),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let archive = crate::messaging_archive::MessageArchive::open(
            &directory.path().join("history.sqlite"),
        )
        .unwrap();
        let state = seeded_state();
        let mut template = state.read().unwrap().messaging().snapshot_messages()[0].clone();
        let id = template.id.conversation_id.clone();
        template.sent_at = cached_timestamp;
        state
            .write()
            .unwrap()
            .apply(StateEvent::Messaging(CoreEvent::Message(
                handover_core::MessageEvent::Updated(template.clone()),
            )));
        state.write().unwrap().messaging_mut().prune_window(
            &id,
            &std::collections::BTreeSet::from([template.id.local_id.clone()]),
        );
        archive
            .store_page(id.clone(), None, vec![template.clone()], None)
            .await
            .unwrap();
        let mut conversation = state
            .read()
            .unwrap()
            .messaging()
            .conversation(&id)
            .unwrap()
            .clone();
        // The thread says it changed at 06:10, while its newest cached message
        // and archived page stop at 04:05.
        conversation.last_activity_at = Some(6 * 60 + 10);
        state
            .write()
            .unwrap()
            .apply(StateEvent::Messaging(CoreEvent::Conversation(
                ConversationEvent::Updated(conversation),
            )));
        state.write().unwrap().message_archive = Some(archive);
        if empty {
            state
                .write()
                .unwrap()
                .messaging_mut()
                .prune_window(&id, &std::collections::BTreeSet::new());
        }

        let hub = MessagingHub::new();
        let mut output = Vec::new();
        handle_history(id.clone(), None, None, &mut output, &state, &Some(hub))
            .await
            .unwrap();
        let response: ServerMessage = serde_json::from_slice(&output).unwrap();
        assert!(matches!(
            response.payload,
            ServerPayload::Error {
                code: ErrorCode::HistoryUnavailable,
                conversation_id: Some(response_id),
                ..
            } if response_id == id
        ));
    }
}

#[tokio::test]
async fn switching_short_or_empty_cached_threads_never_refetches_history() {
    for empty in [false, true] {
        let state = seeded_state();
        let id = ConversationId::new(MessagingAccountId::new("gmessages:test"), "thread-1");
        if empty {
            state
                .write()
                .unwrap()
                .messaging_mut()
                .prune_window(&id, &std::collections::BTreeSet::new());
        }
        state
            .write()
            .unwrap()
            .messaging_mut()
            .mark_history_loaded(&id, 20);
        let hub = MessagingHub::new();
        let (sender, mut commands) = tokio::sync::mpsc::channel(8);
        hub.set_sender(Some(sender)).await;
        for _ in 0..2 {
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                handle_history(
                    id.clone(),
                    Some(20),
                    None,
                    &mut tokio::io::sink(),
                    &state,
                    &Some(hub.clone()),
                ),
            )
            .await
            .expect("cached history must respond without helper I/O")
            .unwrap();
        }
        assert!(commands.try_recv().is_err());
    }
}

#[tokio::test]
async fn short_cached_history_remains_readable_without_helper() {
    let (_directory, path, task) = server_without_helper(seeded_state()).await;
    let mut client = Client::connect_to(path).await.expect("connect");
    let (messages, cursor) = client
        .messaging_history(
            ConversationId::new(MessagingAccountId::new("gmessages:test"), "thread-1"),
            None,
            None,
        )
        .await
        .expect("cached history remains available");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id.local_id, "m1");
    assert!(cursor.is_none());
    task.abort();
}

#[tokio::test]
async fn history_gap_without_helper_is_unavailable() {
    let (_directory, path, task) = server_without_helper(seeded_state()).await;
    let mut client = Client::connect_to(path).await.expect("connect");
    // No helper is configured, so an aged-out cursor cannot be paged:
    // the subsystem reports itself unavailable rather than guessing.
    let error = client
        .messaging_history(
            ConversationId::new(MessagingAccountId::new("gmessages:test"), "thread-1"),
            None,
            Some("aged-out".into()),
        )
        .await
        .expect_err("cursor gap");
    assert!(matches!(
        error,
        IpcError::Server {
            code: ErrorCode::MessagingUnavailable,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn unknown_account_stays_unknown() {
    let (_directory, path, task) = server_without_helper(seeded_state()).await;
    let mut client = Client::connect_to(path).await.expect("connect");
    let error = client
        .messaging_conversations(MessagingAccountId::new("gmessages:ghost"))
        .await
        .expect_err("unknown account");
    assert!(matches!(
        error,
        IpcError::Server {
            code: ErrorCode::UnknownMessagingAccount,
            ..
        }
    ));
    task.abort();
}
