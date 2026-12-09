use super::ingest::helper_error_category;
use super::*;

#[tokio::test]
async fn setup_waits_for_stopped_helper_and_rejects_wrong_lease() {
    let hub = MessagingHub::new();
    let (sender, _receiver) = mpsc::channel(1);
    hub.set_connection(
        Some(handover_google_messages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME.into()),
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
        Some(handover_google_messages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME.into()),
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
            handover_google_messages::contract::NATIVE_BROWSER_LOGIN_BUNDLE_PREFIX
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
        handover_google_messages::contract::NATIVE_GOOGLE_MESSAGES_HELPER_NAME.into(),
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
                handover_google_messages::contract::HelperCommand::SendText {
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
            handover_google_messages::contract::HelperCommand::SendText {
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

use handover_google_messages::contract::{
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

    assert!(
        !hub.inner
            .page_floors
            .lock()
            .await
            .contains_key(&("a".into(), "c".into(), Some(7)))
    );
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
    use handover_core::{MessageStatus, OutgoingOperation, OutgoingOperationKind, OutgoingOutcome};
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
