use super::*;

#[tokio::test]
async fn mark_read_queues_during_capability_publication_without_losing_scope_or_bounds() {
    use handover_core::*;
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    helper.online.insert("fixture".into());
    helper.conversations.insert(
        ("fixture".into(), "thread".into()),
        Conversation {
            id: ConversationId::new(MessagingAccountId::new("fixture"), "thread"),
            kind: ConversationKind::Direct,
            transport: TransportKind::Sms,
            title: None,
            participants: vec![],
            latest_message_id: None,
            last_activity_at: None,
            unread_count: Some(1),
            cursor: None,
            capabilities: Default::default(),
        },
    );
    let (commands, mut incoming) = mpsc::channel(1);
    let workers = BTreeMap::from([(
        "fixture".into(),
        LiveWorker {
            generation: 1,
            ready: true,
            commands,
            task: None,
        },
    )]);
    assert!(!queue_mark_read(
        &helper,
        &workers,
        "other",
        "thread".into(),
        None
    ));
    assert!(!queue_mark_read(
        &helper,
        &workers,
        "fixture",
        "other".into(),
        None
    ));
    assert!(queue_mark_read(
        &helper,
        &workers,
        "fixture",
        "thread".into(),
        Some("seen".into())
    ));
    assert!(
        !queue_mark_read(&helper, &workers, "fixture", "thread".into(), None),
        "the worker queue remains bounded"
    );
    assert!(
        matches!(incoming.recv().await, Some(LiveCommand::MarkRead { conversation, message }) if conversation == "thread" && message.as_deref() == Some("seen"))
    );
}
#[test]
fn mark_read_capability_reaches_normalized_clients() {
    use handover_core::*;
    let conversation = Conversation {
        id: ConversationId::new(MessagingAccountId::new("fixture"), "thread"),
        kind: ConversationKind::Direct,
        transport: TransportKind::Sms,
        title: None,
        participants: vec![],
        latest_message_id: None,
        last_activity_at: None,
        unread_count: Some(1),
        cursor: None,
        capabilities: [MessagingCapability::ReadReceipts].into_iter().collect(),
    };
    assert!(
        wire_conversation(conversation)
            .capabilities
            .iter()
            .any(|value| value == "read_receipts")
    );
}

#[test]
fn login_failure_preserves_safe_http_diagnostics() {
    let error = handover_google_messages::ProbeError::HttpErrorWithStatus(
        400,
        handover_google_messages::RpcStatus::InvalidArgument,
    );
    let prompt = login_failure_prompt(&error);
    assert!(prompt.contains("http_error, HTTP 400, RPC InvalidArgument"));
    let invalid = login_failure_prompt(&handover_google_messages::ProbeError::HttpError(0));
    assert!(!invalid.contains("HTTP 0"));
    assert!(
        login_failure_prompt(&handover_google_messages::ProbeError::RpcErrorWithStatus(
            handover_google_messages::RpcStatus::Unauthenticated,
        ))
        .contains("rpc_error, RPC Unauthenticated")
    );
    assert!(
        login_failure_prompt(&handover_google_messages::ProbeError::ReceiveProtocol(
            handover_google_messages::receive::ReceiveError::Malformed,
        ))
        .contains("receive_failed, framing Malformed")
    );
}

fn account_ids(events: &[HelperEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            HelperEvent::Account { account, .. } => Some(account.as_str()),
            _ => None,
        })
        .collect()
}

fn line(helper: &mut NativeHelper, command: &HelperCommand) -> Vec<HelperEvent> {
    let encoded = serde_json::to_vec(command).unwrap();
    helper
        .handle_line(&encoded)
        .iter()
        .map(|raw| serde_json::from_str(raw).expect("helper emits valid JSON"))
        .collect()
}

#[test]
fn credential_failure_does_not_invite_pairing_again() {
    let prompt = login_failure_prompt(&handover_google_messages::ProbeError::CredentialStore(
        handover_google_messages::credential_store::CredentialError::Locked,
    ));
    assert_eq!(
        prompt,
        "Native account verified, but Google authentication was not saved (Locked). Sign in again; do not pair again."
    );
}

#[tokio::test]
async fn text_send_admission_and_abandonment_are_bounded_and_explicit() {
    use handover_core::messaging::{
        Conversation, ConversationId, ConversationKind, MessagingAccountId, MessagingCapability,
        Participant, TransportKind,
    };
    for case in [
        "accepted",
        "reply_accepted",
        "busy",
        "offline",
        "no_capability",
        "reply",
        "empty",
        "nul",
        "full",
        "closed",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut helper = helper_with_store(directory.path());
        helper.online.insert("work".into());
        let model = Conversation {
            id: ConversationId::new(MessagingAccountId::new("work"), "thread"),
            kind: ConversationKind::Direct,
            transport: TransportKind::Unknown,
            title: None,
            participants: vec![Participant {
                local_id: "peer".into(),
                display_name: None,
                address: None,
                is_self: false,
            }],
            latest_message_id: None,
            last_activity_at: None,
            unread_count: None,
            cursor: None,
            capabilities: if case == "reply_accepted" {
                BTreeSet::from([MessagingCapability::Text, MessagingCapability::Replies])
            } else {
                BTreeSet::from([MessagingCapability::Text])
            },
        };
        helper
            .conversations
            .insert(("work".into(), "thread".into()), model);
        let (commands, mut incoming) = mpsc::channel(1);
        let mut workers = BTreeMap::new();
        workers.insert(
            "work".into(),
            LiveWorker {
                generation: 1,
                ready: true,
                commands,
                task: None,
            },
        );
        let mut sends = BTreeMap::new();
        if case == "busy" {
            sends.insert("work".into(), ("previous".into(), "thread".into()));
        }
        if case == "offline" {
            helper.online.clear();
        }
        if case == "no_capability" {
            helper
                .conversations
                .values_mut()
                .next()
                .unwrap()
                .capabilities
                .clear();
        }
        if case == "full" {
            workers["work"]
                .commands
                .try_send(LiveCommand::Conversations)
                .unwrap_or_else(|_| panic!("fixture queue"));
        }
        if case == "closed" {
            incoming.close();
        }
        let mut output = Vec::new();
        queue_send(
            &helper,
            &workers,
            &mut sends,
            &mut output,
            TextSend {
                request_id: "send-test".into(),
                account: "work".into(),
                conversation: "thread".into(),
                text: Zeroizing::new(
                    match case {
                        "empty" => " ",
                        "nul" => "a\0b",
                        _ => "hello",
                    }
                    .into(),
                ),
                reply_to: matches!(case, "reply" | "reply_accepted").then(|| "message".into()),
            },
        )
        .await
        .unwrap();
        let event: HelperEvent = serde_json::from_slice(&output).unwrap();
        assert!(
            matches!(event, HelperEvent::CommandResult { ok, .. } if ok == matches!(case, "accepted" | "reply_accepted")),
            "case {case}"
        );
        if matches!(case, "accepted" | "reply_accepted") {
            let LiveCommand::SendText {
                accepted, reply_to, ..
            } = incoming.recv().await.unwrap()
            else {
                panic!("queued send");
            };
            assert_eq!(
                reply_to.as_deref(),
                (case == "reply_accepted").then_some("message")
            );
            accepted.await.unwrap();
            output.clear();
            abandon_send(&mut output, &mut sends, "work").await.unwrap();
            let event: HelperEvent = serde_json::from_slice(&output).unwrap();
            assert!(
                matches!(event, HelperEvent::SendStatus { status, message: None, .. } if status=="unknown")
            );
            assert!(sends.is_empty());
            output.clear();
            abandon_send(&mut output, &mut sends, "work").await.unwrap();
            assert!(output.is_empty(), "abandonment is reported once");
        } else {
            assert!(
                sends
                    .get("work")
                    .is_none_or(|pending| pending.0 == "previous")
            );
            if case != "full" {
                assert!(incoming.try_recv().is_err());
            }
        }
    }
}

#[tokio::test]
async fn media_admission_checks_capability_availability_and_shared_send_lock() {
    use handover_core::messaging::{
        Conversation, ConversationId, ConversationKind, MessagingAccountId, MessagingCapability,
        Participant, TransportKind,
    };
    for case in [
        "accepted",
        "batch",
        "empty",
        "too-many",
        "offline",
        "unsupported",
        "busy",
        "full",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut helper = helper_with_store(directory.path());
        helper.online.insert("work".into());
        helper.conversations.insert(
            ("work".into(), "thread".into()),
            Conversation {
                id: ConversationId::new(MessagingAccountId::new("work"), "thread"),
                kind: ConversationKind::Direct,
                transport: TransportKind::Unknown,
                title: None,
                participants: vec![Participant {
                    local_id: "peer".into(),
                    display_name: None,
                    address: None,
                    is_self: false,
                }],
                latest_message_id: None,
                last_activity_at: None,
                unread_count: None,
                cursor: None,
                capabilities: BTreeSet::from([MessagingCapability::Media]),
            },
        );
        let (commands, mut incoming) = mpsc::channel(1);
        let mut workers = BTreeMap::new();
        workers.insert(
            "work".into(),
            LiveWorker {
                generation: 1,
                ready: true,
                commands,
                task: None,
            },
        );
        let mut sends = BTreeMap::new();
        if case == "offline" {
            helper.online.clear();
        }
        if case == "unsupported" {
            helper
                .conversations
                .get_mut(&("work".into(), "thread".into()))
                .unwrap()
                .capabilities
                .clear();
        }
        if case == "busy" {
            sends.insert("work".into(), ("prior".into(), "thread".into()));
        }
        if case == "full" {
            workers["work"]
                .commands
                .try_send(LiveCommand::Conversations)
                .unwrap();
        }
        let mut output = Vec::new();
        queue_media(
            &helper,
            &workers,
            &mut sends,
            &mut output,
            MediaSend {
                request_id: "media-test".into(),
                account: "work".into(),
                conversation: "thread".into(),
                paths: match case {
                    "empty" => Vec::new(),
                    "batch" => vec![
                        Zeroizing::new("/tmp/staged.jpg".into()),
                        Zeroizing::new("/tmp/second.png".into()),
                    ],
                    "too-many" => (0..11)
                        .map(|_| Zeroizing::new("/tmp/staged.jpg".into()))
                        .collect(),
                    _ => vec![Zeroizing::new("/tmp/staged.jpg".into())],
                },
                caption: Some(Zeroizing::new("caption".into())),
            },
        )
        .await
        .unwrap();
        let event: HelperEvent = serde_json::from_slice(&output).unwrap();
        assert!(
            matches!(event, HelperEvent::CommandResult { ok, .. } if ok == (case == "accepted" || case == "batch")),
            "case {case}"
        );
        if case == "accepted" || case == "batch" {
            let LiveCommand::SendMedia {
                accepted,
                paths,
                caption,
                ..
            } = incoming.recv().await.unwrap()
            else {
                panic!("queued media");
            };
            assert_eq!(&*paths[0], "/tmp/staged.jpg");
            assert_eq!(paths.len(), if case == "batch" { 2 } else { 1 });
            assert_eq!(caption.as_deref().map(|value| &**value), Some("caption"));
            accepted.await.unwrap();
            assert_eq!(
                sends.get("work").map(|pending| pending.0.as_str()),
                Some("media-test")
            );
            // The same account lock rejects text while media is awaiting its result.
            queue_send(
                &helper,
                &workers,
                &mut sends,
                &mut Vec::new(),
                TextSend {
                    request_id: "text-test".into(),
                    account: "work".into(),
                    conversation: "thread".into(),
                    text: Zeroizing::new("hello".into()),
                    reply_to: None,
                },
            )
            .await
            .unwrap();
            assert!(incoming.try_recv().is_err());
        } else {
            if case == "full" {
                assert!(matches!(
                    incoming.try_recv(),
                    Ok(LiveCommand::Conversations)
                ));
            }
            assert!(incoming.try_recv().is_err(), "rejected media was queued");
            assert!(sends.get("work").is_none_or(|pending| pending.0 == "prior"));
        }
    }
}

#[tokio::test]
async fn conversation_pages_keep_the_contract_bound_and_remain_incremental() {
    use handover_core::messaging::{
        Conversation, ConversationId, ConversationKind, MessagingAccountId, MessagingCapability,
        Participant, TransportKind,
    };
    let account = MessagingAccountId::new("gmessages-fixture");
    let mut page = Vec::new();
    for index in 0..12 {
        page.push(Conversation {
            id: ConversationId::new(account.clone(), format!("thread-{index}")),
            kind: ConversationKind::Group,
            transport: if index == 0 {
                TransportKind::Rcs
            } else {
                TransportKind::Unknown
            },
            title: Some("Fixture".into()),
            participants: (0..256)
                .map(|participant| Participant {
                    local_id: format!("participant-{participant}"),
                    display_name: Some("N".repeat(256)),
                    address: Some("A".repeat(256)),
                    is_self: false,
                })
                .collect(),
            latest_message_id: None,
            last_activity_at: Some(1234),
            unread_count: None,
            cursor: None,
            capabilities: if index == 0 {
                BTreeSet::from([
                    MessagingCapability::Text,
                    MessagingCapability::Media,
                    MessagingCapability::Replies,
                    MessagingCapability::Reactions,
                ])
            } else {
                BTreeSet::new()
            },
        });
    }
    let mut output = Vec::new();
    publish_page(&mut output, account.as_str().into(), page, None)
        .await
        .unwrap();
    let mut count = 0;
    let mut chunks = 0;
    for line in output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        assert!(line.len() <= MAX_HELPER_LINE_BYTES);
        let HelperEvent::Conversations {
            conversations,
            full,
            generation,
            ..
        } = serde_json::from_slice(line).unwrap()
        else {
            panic!("page must contain only conversations")
        };
        assert!(!full);
        assert!(generation.is_none());
        for wire in conversations {
            let normalized = handover_gmessages::normalize_conversation(&account, wire).unwrap();
            if normalized.id.local_id == "thread-0" {
                assert_eq!(normalized.transport, TransportKind::Rcs);
                assert_eq!(
                    normalized.capabilities,
                    BTreeSet::from([
                        MessagingCapability::Text,
                        MessagingCapability::Media,
                        MessagingCapability::Replies,
                        MessagingCapability::Reactions
                    ])
                );
            } else {
                assert_eq!(normalized.transport, TransportKind::Unknown);
                assert!(normalized.capabilities.is_empty());
            }
            count += 1;
        }
        chunks += 1;
    }
    assert_eq!(count, 12);
    assert!(chunks > 1);
}

#[tokio::test]
async fn authoritative_inventory_closes_including_an_empty_list() {
    use handover_core::messaging::{
        Conversation, ConversationId, ConversationKind, MessagingAccountId, TransportKind,
    };
    let mut output = Vec::new();
    publish_page(&mut output, "acct".into(), Vec::new(), Some(3))
        .await
        .unwrap();
    let event: HelperEvent = serde_json::from_slice(
        output
            .split(|byte| *byte == b'\n')
            .find(|line| !line.is_empty())
            .unwrap(),
    )
    .unwrap();
    assert!(matches!(
        event,
        HelperEvent::Conversations {
            full: true,
            generation: Some(3),
            ref conversations,
            ..
        } if conversations.is_empty()
    ));

    output.clear();
    publish_page(&mut output, "acct".into(), Vec::new(), None)
        .await
        .unwrap();
    assert!(output.is_empty());

    output.clear();
    let conversation = Conversation {
        id: ConversationId::new(MessagingAccountId::new("acct"), "thread"),
        kind: ConversationKind::Direct,
        transport: TransportKind::Sms,
        title: None,
        participants: Vec::new(),
        latest_message_id: None,
        last_activity_at: None,
        unread_count: None,
        cursor: None,
        capabilities: Default::default(),
    };
    publish_page(&mut output, "acct".into(), vec![conversation], Some(4))
        .await
        .unwrap();
    let event: HelperEvent = serde_json::from_slice(
        output
            .split(|byte| *byte == b'\n')
            .find(|line| !line.is_empty())
            .unwrap(),
    )
    .unwrap();
    assert!(matches!(
        event,
        HelperEvent::Conversations {
            full: true,
            generation: Some(4),
            ref conversations,
            ..
        } if conversations.len() == 1
    ));
}

fn helper_with_store(directory: &std::path::Path) -> NativeHelper {
    let mut helper = NativeHelper::new();
    helper.store = Some(SessionStore::new(directory.join("sessions")));
    helper.desktop_credentials = false;
    helper
}

fn saved_login(helper: &NativeHelper) -> (String, String) {
    let registration = handover_google_messages::registration::RegistrationAttempt::prepare()
        .unwrap()
        .accept_response(
            br#"[[],"c3ludGhldGljLWlk",null,["c3ludGhldGljLXRva2Vu","3600000000"]]"#,
            std::time::Duration::from_secs(3600),
        )
        .unwrap();
    let account = registration.handover_account_id().to_owned();
    registration
        .persist_pending(helper.store.as_ref().unwrap())
        .unwrap();
    let mut bytes = b"HOVL\x01\0".to_vec();
    bytes.extend(
        serde_json::to_vec(&serde_json::json!({
            "type": "gaia_login", "endpoint": "https://instantmessaging-pa.googleapis.com",
            "origin": "https://messages.google.com", "authorization": "Bearer synthetic",
            "api_key": "synthetic", "auth_user": "0", "service_cookie": "SID=synthetic",
            "account_email": "person@example.test",
        }))
        .unwrap(),
    );
    (
        account,
        base64::engine::general_purpose::STANDARD.encode(bytes),
    )
}

fn hello_events(helper: &mut NativeHelper) -> Vec<HelperEvent> {
    line(helper, &HelperCommand::Hello)
}

#[test]
fn hello_reports_the_contract_version_and_nothing_else_when_empty() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    assert_eq!(
        hello_events(&mut helper),
        vec![HelperEvent::Hello {
            helper_protocol: HELPER_PROTOCOL,
            name: HELPER_NAME.into(),
        }]
    );
}

#[test]
fn hello_announces_the_persisted_random_account_alias() {
    let directory = tempfile::tempdir().unwrap();
    let store = SessionStore::new(directory.path().join("sessions"));
    let response = br#"[[],"c3ludGhldGljLWlk",null,["c3ludGhldGljLXRva2Vu","3600000000"]]"#;
    let registration = handover_google_messages::registration::RegistrationAttempt::prepare()
        .unwrap()
        .accept_response(response, std::time::Duration::from_secs(3600))
        .unwrap();
    let account_id = registration.handover_account_id().to_string();
    let protocol_identity =
        handover_google_messages::session_store::account_key_for_identity(b"synthetic-id").unwrap();
    registration.persist_pending(&store).unwrap();
    let mut helper = NativeHelper::new();
    helper.store = Some(store);

    let events = hello_events(&mut helper);
    assert_eq!(account_ids(&events), vec![account_id.as_str()]);
    assert!(!account_ids(&events).contains(&protocol_identity.as_str()));
    assert!(matches!(
        events
            .iter()
            .find(|event| matches!(event, HelperEvent::Account { .. })),
        Some(HelperEvent::Account {
            connected: false,
            authenticated: false,
            ..
        })
    ));
}

fn saved_confirmed_login(
    helper: &mut NativeHelper,
    directory: &std::path::Path,
) -> (String, SessionStore, SessionStore) {
    let (account, _) = saved_login(helper);
    let store = helper.store.as_ref().unwrap().clone();
    let pending = store.load_all().unwrap();
    let (key, registration) = &pending[0];
    fn bytes(field: u32, value: &[u8], output: &mut Vec<u8>) {
        prost::encoding::encode_varint(u64::from((field << 3) | 2), output);
        prost::encoding::encode_varint(value.len() as u64, output);
        output.extend_from_slice(value);
    }
    // Synthetic local record, independent of the protocol crate's private
    // serializer. It carries no browser material or live pairing evidence.
    let mut pairing = vec![8, 1];
    bytes(2, &[0; 32], &mut pairing);
    bytes(3, &[1; 32], &mut pairing);
    bytes(4, b"synthetic-phone", &mut pairing);
    bytes(5, b"12345678-1234-4234-8234-123456789abc", &mut pairing);
    let mut record = vec![8, 1];
    bytes(2, registration.as_bytes(), &mut record);
    bytes(3, &pairing, &mut record);
    let confirmed_store = SessionStore::new(directory.join("sessions/confirmed"));
    confirmed_store
        .store(
            key,
            &handover_google_messages::session_store::SessionRecord::new(record).unwrap(),
        )
        .unwrap();
    (account, store, confirmed_store)
}

#[test]
fn confirmed_records_restore_once_as_offline_and_logout_forgets_them() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    let (account, store, confirmed_store) = saved_confirmed_login(&mut helper, directory.path());
    let events = hello_events(&mut helper);
    assert_eq!(account_ids(&events), [account.as_str()]);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, HelperEvent::Account {
        connected: false, authenticated: false, label, ..
    } if label == "Google Messages (offline)"))
    );
    helper.online.insert(account.clone());
    assert!(hello_events(&mut helper).iter().any(|event| matches!(
        event,
        HelperEvent::Account {
            connected: true,
            authenticated: true,
            ..
        }
    )));
    let _ = helper.end_live_session(&account);
    assert!(hello_events(&mut helper).iter().any(|event| matches!(
        event,
        HelperEvent::Account {
            connected: false,
            authenticated: false,
            ..
        }
    )));
    helper.cursor_links.push_back(CursorLink {
        account: account.clone(),
        conversation: "thread".into(),
        message: "oldest".into(),
        native: "private-cursor".into(),
    });
    helper.save_cursor_links().unwrap();
    let mut recovered = helper_with_store(directory.path());
    hello_events(&mut recovered);
    assert_eq!(recovered.cursor_links.len(), 1);
    recovered.desktop_credentials = true;
    assert!(
        recovered
            .dispatch(HelperCommand::FetchHistory {
                account: account.clone(),
                conversation: "thread".into(),
                limit: 100,
                cursor: Some("oldest".into()),
                fetch_id: Some(8),
            })
            .is_empty()
    );
    let queued = recovered.pending_history.as_ref().unwrap();
    assert_eq!(queued.cursor.as_deref(), Some("private-cursor"));
    assert_eq!(queued.limit, 50);
    assert_eq!(queued.fetch_id, Some(8));
    assert!(matches!(
        recovered
            .dispatch(HelperCommand::FetchHistory {
                account: account.clone(),
                conversation: "other-thread".into(),
                limit: 20,
                cursor: Some("oldest".into()),
                fetch_id: Some(9),
            })
            .as_slice(),
        [HelperEvent::Error { .. }]
    ));
    // An offline confirmed account cannot attest phone revocation. The
    // asynchronous command path must retain both saved records.
    let input = format!(
        "{}\n",
        serde_json::to_string(&HelperCommand::Logout {
            account: account.clone()
        })
        .unwrap()
    );
    let mut input = tokio::io::BufReader::new(input.as_bytes());
    let mut output = Vec::new();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(serve_async(&mut helper, &mut input, &mut output))
        .unwrap();
    assert!(matches!(
        serde_json::from_slice::<HelperEvent>(&output).unwrap(),
        HelperEvent::Error { .. }
    ));
    assert!(!store.load_all().unwrap().is_empty());
    assert!(!confirmed_store.load_all().unwrap().is_empty());
    assert!(helper.accounts.contains(&account));
    assert_eq!(
        line(
            &mut helper,
            &HelperCommand::Logout {
                account: account.clone()
            }
        ),
        [HelperEvent::AccountRemoved { account }]
    );
    assert!(store.load_all().unwrap().is_empty());
    assert!(confirmed_store.load_all().unwrap().is_empty());
    let mut restarted = helper_with_store(directory.path());
    assert!(account_ids(&hello_events(&mut restarted)).is_empty());
    assert!(restarted.cursor_links.is_empty());
}

#[test]
fn hello_fails_closed_when_the_store_holds_an_unrecognized_record() {
    let directory = tempfile::tempdir().unwrap();
    let store = SessionStore::new(directory.path().join("sessions"));
    store
        .store(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            &handover_google_messages::session_store::SessionRecord::new(
                b"not a registration".to_vec(),
            )
            .unwrap(),
        )
        .unwrap();
    let mut helper = NativeHelper::new();
    helper.store = Some(store);
    let events = hello_events(&mut helper);
    assert!(account_ids(&events).is_empty(), "no account is announced");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, HelperEvent::Error { .. })),
        "the unreadable store is reported"
    );
}

#[test]
fn login_bounds_the_bundle_and_leaves_the_store_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    let store = helper.store.clone().expect("helper has a store");
    let (account, bundle) = saved_login(&helper);
    let before = store.load_all().unwrap();

    // Nothing browser-derived may reach disk, and the pre-existing record
    // must survive untouched. Count the directory itself rather than
    // `load_all`: that view skips records whose key is not a 64-character
    // digest, so it would miss a badly named write.
    let sessions = directory.path().join("sessions");
    let files = |path: &std::path::Path| {
        let mut names: Vec<String> = std::fs::read_dir(path)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    };
    let before_files = files(&sessions);
    let events = line(
        &mut helper,
        &HelperCommand::Login {
            account: account.clone(),
            bundle_b64: bundle.clone(),
        },
    );
    assert_eq!(account_ids(&events), vec![account.as_str()]);

    let after_files = files(&sessions);
    assert_eq!(
        after_files, before_files,
        "a login writes, deletes, or renames no session record"
    );
    assert_eq!(
        before_files.len(),
        1,
        "the store was seeded with one record"
    );
    let after = store.load_all().unwrap();
    assert_eq!(before[0].0, after[0].0);
    assert_eq!(before[0].1.as_bytes(), after[0].1.as_bytes());

    for bad in ["", "not base64!!", &"A".repeat(MAX_BUNDLE_BYTES + 1)] {
        let rejected = line(
            &mut helper,
            &HelperCommand::Login {
                account: account.clone(),
                bundle_b64: bad.to_string(),
            },
        );
        assert!(
            rejected
                .iter()
                .all(|event| matches!(event, HelperEvent::Error { .. })),
            "bundle {bad:?} must be rejected"
        );
    }
    assert_eq!(
        files(&sessions),
        before_files,
        "a rejected login writes nothing either"
    );
}

#[test]
fn saved_registrations_are_announced_offline() {
    // A pending registration has no paired phone and nothing has been
    // re-attested with Google. Announcing it as live would let a client
    // believe the account is usable.
    assert_eq!(
        announcement(&"a".repeat(64)),
        HelperEvent::Account {
            account: "a".repeat(64),
            label: ACCOUNT_LABEL.into(),
            connected: false,
            authenticated: false,
        }
    );
    // The same shape must come out of both account sources, not just the
    // helper that builds the event.
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    let (account, bundle) = saved_login(&helper);
    let announced = line(
        &mut helper,
        &HelperCommand::Login {
            account: account.clone(),
            bundle_b64: bundle,
        },
    );
    assert_eq!(announced, vec![announcement(&account)]);
}

#[test]
fn login_rejects_account_names_the_daemon_would_refuse() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    for account in ["", "a/b", "a.b", ".."] {
        let events = line(
            &mut helper,
            &HelperCommand::Login {
                account: account.to_string(),
                bundle_b64: base64::engine::general_purpose::STANDARD.encode(b"x"),
            },
        );
        assert!(
            events
                .iter()
                .all(|event| matches!(event, HelperEvent::Error { .. })),
            "account {account:?} must be rejected"
        );
    }
    assert!(
        helper.accounts.is_empty(),
        "a rejected login announces no account"
    );
}

#[test]
fn logout_removes_only_announced_accounts() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    assert!(
        line(
            &mut helper,
            &HelperCommand::Logout {
                account: "ghost".into()
            }
        )
        .is_empty(),
        "an account this helper never announced is not removed"
    );
    let (account, bundle) = saved_login(&helper);
    line(
        &mut helper,
        &HelperCommand::Login {
            account: account.clone(),
            bundle_b64: bundle,
        },
    );
    assert_eq!(
        line(
            &mut helper,
            &HelperCommand::Logout {
                account: account.clone()
            }
        ),
        vec![HelperEvent::AccountRemoved {
            account: account.clone(),
        }]
    );
    assert!(
        line(
            &mut helper,
            &HelperCommand::Logout {
                account: account.clone()
            }
        )
        .is_empty()
    );
}

#[test]
fn unserved_commands_reject_rather_than_claim_success() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());

    // A send must never look accepted: an accepted command would let the
    // daemon journal an outgoing operation that was never submitted.
    for (request_id, command) in [
        (
            "r1",
            HelperCommand::SendText {
                request_id: "r1".into(),
                account: "work".into(),
                conversation: "c1".into(),
                text: "hi".into(),
                reply_to: None,
            },
        ),
        (
            "r2",
            HelperCommand::DeleteMessage {
                request_id: "r2".into(),
                account: "work".into(),
                conversation: "c1".into(),
                message: "m1".into(),
            },
        ),
    ] {
        assert_eq!(
            line(&mut helper, &command),
            vec![HelperEvent::CommandResult {
                request_id: request_id.into(),
                ok: false,
                error: Some(UNAVAILABLE.into()),
            }]
        );
    }

    // No conversation list, window, or read state may be published: an
    // empty authoritative list would read as "this account is empty".
    for command in [
        HelperCommand::ListConversations {
            account: "work".into(),
        },
        HelperCommand::Sync {
            account: "work".into(),
        },
        HelperCommand::MarkRead {
            account: "work".into(),
            conversation: "c1".into(),
            message: None,
        },
        HelperCommand::Typing {
            account: "work".into(),
            conversation: "c1".into(),
        },
    ] {
        assert!(
            line(&mut helper, &command).is_empty(),
            "{command:?} must publish nothing"
        );
    }

    // A pending history request must fail its waiter rather than hang.
    assert!(matches!(
        line(
            &mut helper,
            &HelperCommand::FetchHistory {
                account: "work".into(),
                conversation: "c1".into(),
                limit: 20,
                cursor: None,
                fetch_id: Some(7),
            }
        )[0],
        HelperEvent::Error { .. }
    ));
}

#[test]
fn shutdown_is_terminal_and_malformed_input_is_dropped_without_echo() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    assert_eq!(
        helper.handle_line(b"{\"type\":\"unknown\"}"),
        vec![encode(&HelperEvent::Error {
            message: "malformed command".into(),
            fetch_id: None
        })]
    );
    assert!(!helper.shutdown_requested());
    assert_eq!(
        line(&mut helper, &HelperCommand::Shutdown),
        Vec::<HelperEvent>::new()
    );
    assert!(helper.shutdown_requested());
}

#[test]
fn oversized_lines_are_dropped_before_parsing() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    let oversized = vec![b'x'; MAX_HELPER_LINE_BYTES + 1];
    assert_eq!(
        helper.handle_line(&oversized),
        vec![encode(&HelperEvent::Error {
            message: "helper line too large".into(),
            fetch_id: None
        })]
    );
    assert!(!helper.shutdown_requested());
}

/// Drive the real read path. `handle_line` alone would not catch an
/// unbounded read, which is the failure this guards against.
#[tokio::test]
async fn serve_bounds_each_read_and_answers_pipelined_commands() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    let mut input: Vec<u8> = Vec::new();
    input.extend_from_slice(b"{\"type\":\"hello\"}\n");
    input.extend_from_slice(b"\n");
    input.extend_from_slice(b"   \n");
    input.extend_from_slice(b"{\"type\":\"nonsense\"}\n");
    input.extend_from_slice(b"{\"type\":\"shutdown\"}\n");
    input.extend_from_slice(b"{\"type\":\"hello\"}\n");
    let mut output: Vec<u8> = Vec::new();
    serve_async(&mut helper, &mut input.as_slice(), &mut output)
        .await
        .expect("serve");
    let stdout = String::from_utf8(output).expect("helper emits UTF-8");

    let events: Vec<HelperEvent> = stdout
        .lines()
        .map(|raw| serde_json::from_str(raw).expect("helper emits valid JSON"))
        .collect();
    assert_eq!(
        events,
        vec![
            HelperEvent::Hello {
                helper_protocol: HELPER_PROTOCOL,
                name: HELPER_NAME.into(),
            },
            HelperEvent::Error {
                message: "malformed command".into(),
                fetch_id: None
            },
        ],
        "blank and whitespace lines are skipped, and shutdown is terminal: \
         neither it nor any command after it produces output"
    );
}

#[tokio::test]
async fn serve_stops_at_an_oversized_line_without_buffering_it() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    // Sized independently of MAX_LINE_READ so the assertion still means
    // something if that cap changes.
    let mut input: Vec<u8> = vec![b'x'; MAX_HELPER_LINE_BYTES + 4096];
    input.push(b'\n');
    input.extend_from_slice(b"{\"type\":\"hello\"}\n");
    let mut output: Vec<u8> = Vec::new();
    serve_async(&mut helper, &mut input.as_slice(), &mut output)
        .await
        .expect("serve");
    let stdout = String::from_utf8(output).expect("helper emits UTF-8");
    let events: Vec<HelperEvent> = stdout
        .lines()
        .map(|raw| serde_json::from_str(raw).expect("helper emits valid JSON"))
        .collect();
    assert_eq!(
        events,
        vec![HelperEvent::Error {
            message: "helper line too large".into(),
            fetch_id: None
        }],
        "the read stops at the cap, so the oversized line is never echoed and \
         the command after it is never reached"
    );
    assert!(!stdout.contains('x'));
}

#[tokio::test]
async fn serve_answers_a_final_command_that_has_no_trailing_newline() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    let input: Vec<u8> = b"{\"type\":\"hello\"}".to_vec();
    let mut output: Vec<u8> = Vec::new();
    serve_async(&mut helper, &mut input.as_slice(), &mut output)
        .await
        .expect("serve");
    assert_eq!(
        String::from_utf8(output)
            .expect("helper emits UTF-8")
            .lines()
            .map(|raw| serde_json::from_str::<HelperEvent>(raw).unwrap())
            .collect::<Vec<HelperEvent>>(),
        vec![HelperEvent::Hello {
            helper_protocol: HELPER_PROTOCOL,
            name: HELPER_NAME.into(),
        }]
    );
}
#[test]
fn failed_session_discards_its_queued_reads_before_reconnect_selection() {
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    helper.online.insert("first".into());
    helper.pending_history = Some(HistoryRequest {
        account: "first".into(),
        conversation: "thread".into(),
        limit: 20,
        cursor: None,
        fetch_id: Some(7),
    });
    helper.pending_sync = Some("second".into());
    let _ = helper.end_live_session("first");
    assert!(!helper.online.contains("first"));
    assert!(
        helper.pending_history.is_none(),
        "the old request must not start another worker outside the retry policy"
    );
    assert_eq!(helper.pending_sync.as_deref(), Some("second"));
}

#[tokio::test]
async fn keyring_unlock_expedites_only_accounts_waiting_for_credentials() {
    let later = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut retries = BTreeMap::from([("locked".into(), later), ("network".into(), later)]);
    let waiters = std::collections::BTreeSet::from(["locked".into(), "terminal".into()]);
    expedite_credential_retries(&mut retries, &waiters);
    assert!(retries["locked"] <= tokio::time::Instant::now());
    assert_eq!(retries["network"], later);
    assert!(!retries.contains_key("terminal"));
}

#[test]
fn a_bounded_receive_queue_overflow_retries_without_relaxing_payload_limits() {
    use handover_google_messages::{ProbeError, receive::ReceiveError};
    assert!(reconnect_delay(&ProbeError::ReceiveProtocol(ReceiveError::Backpressure), 0).is_some());
    assert!(reconnect_delay(&ProbeError::ReceiveProtocol(ReceiveError::TooLarge), 0).is_none());
}

#[test]
fn expired_session_after_suspend_retries_the_existing_registration_renewal_path() {
    assert!(reconnect_delay(&handover_google_messages::ProbeError::SessionExpired, 0).is_some());
}

#[tokio::test(start_paused = true)]
async fn recoverable_receive_failures_restore_online_without_login() {
    use handover_google_messages::{ProbeError, RpcStatus, session::SessionError};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    for (cause, diagnostic) in [
        (ProbeError::RpcError, "native receive ended (rpc_error)"),
        (
            ProbeError::RpcErrorWithStatus(RpcStatus::Unknown),
            "native receive ended (rpc_status, Unknown)",
        ),
        (
            ProbeError::RpcErrorWithStatus(RpcStatus::Cancelled),
            "native receive ended (rpc_status, Cancelled)",
        ),
        (
            ProbeError::RpcErrorWithStatus(RpcStatus::Aborted),
            "native receive ended (rpc_status, Aborted)",
        ),
        (
            ProbeError::SessionProtocol(SessionError::ConversationCursor),
            "native receive ended (session_protocol, ConversationCursor)",
        ),
        (
            ProbeError::SessionProtocol(SessionError::InvalidUnreadCount),
            "native receive ended (session_protocol, InvalidUnreadCount)",
        ),
        (
            ProbeError::SessionProtocol(SessionError::DirectParticipants),
            "native receive ended (session_protocol, DirectParticipants)",
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut helper = helper_with_store(directory.path());
        let (account, _, _) = saved_confirmed_login(&mut helper, directory.path());
        hello_events(&mut helper);
        helper.desktop_credentials = true;
        let attempts = Arc::new(AtomicUsize::new(0));
        let observed_attempts = attempts.clone();
        let failure = cause.clone();
        let factory =
            move |account: String,
                  generation,
                  _store,
                  signals: mpsc::Sender<(u64, String, LiveSignal)>| {
                let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                let failure = failure.clone();
                let (commands, mut incoming) = mpsc::channel(1);
                let task = tokio::spawn(async move {
                    if attempt == 0 {
                        let _ = signals
                            .send((generation, account, LiveSignal::Ended(Err(failure))))
                            .await;
                        return;
                    }
                    for event in [LiveEvent::Online, LiveEvent::Conversations(Vec::new())] {
                        let (accepted, processed) = tokio::sync::oneshot::channel();
                        if signals
                            .send((
                                generation,
                                account.clone(),
                                LiveSignal::Output(LiveOutput { event, accepted }),
                            ))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        if processed.await.is_err() {
                            return;
                        }
                    }
                    while let Some(command) = incoming.recv().await {
                        assert!(
                            matches!(command, LiveCommand::Conversations),
                            "recovery must not submit a mutation"
                        );
                    }
                });
                LiveWorker {
                    generation,
                    ready: false,
                    commands,
                    task: Some(task),
                }
            };
        let (client, server) = tokio::io::duplex(16384);
        let (read, mut write) = tokio::io::split(server);
        let task = tokio::spawn(async move {
            let mut read = tokio::io::BufReader::new(read);
            serve_with_worker(&mut helper, &mut read, &mut write, factory)
                .await
                .unwrap();
        });
        let (read, mut write) = tokio::io::split(client);
        let mut read = tokio::io::BufReader::new(read);
        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::to_string(&HelperCommand::Sync { account }).unwrap()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut observed_failure = false;
        let result = tokio::time::timeout(std::time::Duration::from_secs(120), async {
            let mut online = false;
            loop {
                let mut line = String::new();
                assert!(read.read_line(&mut line).await.unwrap() > 0);
                match serde_json::from_str::<HelperEvent>(&line).unwrap() {
                    HelperEvent::Account {
                        connected: true,
                        authenticated: true,
                        ..
                    } => online = true,
                    HelperEvent::Conversations { full: true, .. } if online => break,
                    HelperEvent::Error { message, .. } => {
                        assert_eq!(message, diagnostic);
                        observed_failure = true;
                    }
                    _ => {}
                }
            }
        })
        .await;
        task.abort();
        let _ = task.await;
        assert!(
            result.is_ok(),
            "{cause:?} stranded a saved account offline instead of reconnecting"
        );
        assert!(
            observed_failure,
            "the failed worker must publish its safe diagnostic"
        );
        assert_eq!(observed_attempts.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn stale_conversation_inventory_reconnects_instead_of_staying_offline() {
    let error = handover_google_messages::ProbeError::SessionProtocol(
        handover_google_messages::session::SessionError::UnknownUpdateConversation,
    );
    assert!(
        reconnect_delay(&error, 0).is_some(),
        "A valid push for an uncached conversation must refresh the session inventory"
    );
}

#[test]
fn reconnect_survives_locked_credentials_and_a_prolonged_network_outage() {
    use handover_google_messages::{ProbeError, credential_store::CredentialError};
    for error in [
        ProbeError::CredentialStore(CredentialError::Missing),
        ProbeError::RegistrationNotSubmitted,
        ProbeError::CredentialStore(CredentialError::Locked),
        ProbeError::CredentialStore(CredentialError::Unavailable),
        ProbeError::CredentialStore(CredentialError::Timeout),
        ProbeError::Network,
        ProbeError::Timeout,
        ProbeError::ReceiveFailed,
        ProbeError::ReceiveProtocol(
            handover_google_messages::receive::ReceiveError::SessionTimeout,
        ),
        ProbeError::ReceiveProtocol(
            handover_google_messages::receive::ReceiveError::InactivityTimeout,
        ),
    ] {
        for attempt in 0..=u8::MAX {
            let delay = reconnect_delay(&error, attempt)
                .expect("saved accounts must recover after unlock or network restoration");
            assert!(delay.as_secs() > 0 && delay.as_secs() <= 60);
        }
    }
}

#[test]
fn unexpected_server_responses_do_not_permanently_stop_recovery() {
    use handover_google_messages::ProbeError;
    for attempt in [0, 1, 6, u8::MAX] {
        assert_eq!(
            reconnect_delay(&ProbeError::UnexpectedResponse, attempt),
            Some(std::time::Duration::from_secs(60)),
            "an unexpected server response must not permanently strand a saved session"
        );
    }
}

#[test]
fn temporary_server_rejections_recover_without_retrying_authentication() {
    use handover_google_messages::{ProbeError, RpcStatus};
    for error in [
        ProbeError::HttpError(408),
        ProbeError::HttpError(429),
        ProbeError::RpcErrorWithStatus(RpcStatus::DeadlineExceeded),
        ProbeError::RpcErrorWithStatus(RpcStatus::ResourceExhausted),
        ProbeError::RpcErrorWithStatus(RpcStatus::Internal),
        ProbeError::RpcErrorWithStatus(RpcStatus::Unavailable),
        ProbeError::HttpErrorWithStatus(429, RpcStatus::ResourceExhausted),
    ] {
        assert!(
            reconnect_delay(&error, 0).is_some(),
            "temporary server rejection must schedule recovery: {error:?}"
        );
    }
    for error in [
        ProbeError::HttpErrorWithStatus(503, RpcStatus::Unauthenticated),
        ProbeError::HttpErrorWithStatus(429, RpcStatus::PermissionDenied),
        ProbeError::RpcErrorWithStatus(RpcStatus::Unauthenticated),
        ProbeError::RpcErrorWithStatus(RpcStatus::PermissionDenied),
        ProbeError::RpcErrorWithStatus(RpcStatus::InvalidArgument),
        ProbeError::RpcErrorWithStatus(RpcStatus::FailedPrecondition),
        ProbeError::RpcErrorWithReason(
            RpcStatus::Unknown,
            handover_google_messages::RpcReason::ApiKeyInvalid,
        ),
    ] {
        assert!(
            reconnect_delay(&error, 0).is_none(),
            "server authentication and invalid requests must stay terminal"
        );
    }
}

#[test]
fn interrupted_receive_documents_schedule_bounded_recovery() {
    use handover_google_messages::{
        ProbeError,
        receive::{ReceiveError, ReceiveStream},
    };
    for body in [b"[[]]".as_slice(), b"[[[1]".as_slice()] {
        let mut stream = ReceiveStream::default();
        stream.feed(body, |_| Ok(())).unwrap();
        let error = stream.finish().unwrap_err();
        assert!(matches!(
            error,
            ReceiveError::MissingStatus | ReceiveError::Truncated
        ));
        for attempt in [0, 1, 8] {
            assert!(
                reconnect_delay(&ProbeError::ReceiveProtocol(error), attempt)
                    .is_some_and(|delay| delay.as_secs() > 0 && delay.as_secs() <= 60),
                "an interrupted receive stream must not leave the account offline"
            );
        }
    }
    for error in [
        ReceiveError::InvalidEvents,
        ReceiveError::Malformed,
        ReceiveError::SessionPreempted,
    ] {
        assert!(reconnect_delay(&ProbeError::ReceiveProtocol(error), 0).is_none());
    }
}

#[test]
fn reconnect_delay_is_capped_and_never_retries_preemption_or_invalid_authentication() {
    use handover_google_messages::{ProbeError, receive::ReceiveError, session::SessionError};
    assert_eq!(
        reconnect_delay(&ProbeError::Network, 0).unwrap().as_secs(),
        1
    );
    assert_eq!(
        reconnect_delay(&ProbeError::ReceiveFailed, 4)
            .unwrap()
            .as_secs(),
        16
    );
    assert_eq!(
        reconnect_delay(&ProbeError::Network, 5).unwrap().as_secs(),
        32
    );
    assert_eq!(
        reconnect_delay(&ProbeError::Network, 6).unwrap().as_secs(),
        60
    );
    for error in [
        ProbeError::CredentialStore(
            handover_google_messages::credential_store::CredentialError::Invalid,
        ),
        ProbeError::CredentialStore(
            handover_google_messages::credential_store::CredentialError::Ambiguous,
        ),
        ProbeError::InvalidCredentials,
        ProbeError::HttpError(401),
        ProbeError::RegistrationRenewalDue,
        ProbeError::RegistrationFailed,
        ProbeError::ReceiveProtocol(ReceiveError::SessionPreempted),
        ProbeError::ReceiveProtocol(ReceiveError::MissingPairingBody),
        ProbeError::ReceiveProtocol(ReceiveError::InvalidIdentifiers),
        ProbeError::SessionProtocol(SessionError::UpdateAuthentication),
        ProbeError::SessionProtocol(SessionError::SendReplyIdentity),
    ] {
        assert!(reconnect_delay(&error, 0).is_none());
    }
}

#[tokio::test]
async fn message_updates_publish_content_before_normalized_delivery_status() {
    use handover_core::messaging::{
        ConversationId, Message, MessageId, MessagingAccountId, Participant,
    };
    let id = MessageId::new(
        ConversationId::new(MessagingAccountId::new("fixture"), "thread"),
        "message",
    );
    let record = Message {
        id: id.clone(),
        sender: Participant {
            local_id: "self:fixture".into(),
            display_name: None,
            address: None,
            is_self: true,
        },
        transport: None,
        sent_at: None,
        text: Some("synthetic".into()),
        attachments: Vec::new(),
        reply_preview: None,
        reply_to: None,
        reactions: Vec::new(),
        deleted: false,
    };
    let mut output = Vec::new();
    publish_message_updates(
        &mut output,
        "fixture".into(),
        vec![record],
        vec![(id.clone(), "delivered")],
        vec![("send-0123456789abcdef0123456789abcdef".into(), id)],
    )
    .await
    .unwrap();
    let events: Vec<HelperEvent> = output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    assert_eq!(events.len(), 3);
    assert!(
        matches!(&events[0], HelperEvent::Messages { messages, page_complete: false, .. } if messages.len() == 1)
    );
    assert!(
        matches!(&events[1], HelperEvent::SendStatus { request_id, account, conversation, message: Some(message), status } if request_id == "send-0123456789abcdef0123456789abcdef" && account == "fixture" && conversation == "thread" && message == "message" && status == "delivered")
    );
    assert!(
        matches!(&events[2], HelperEvent::Status { account, conversation, message, status } if account == "fixture" && conversation == "thread" && message == "message" && status == "delivered")
    );
    let HelperEvent::Status { status, .. } = &events[2] else {
        panic!("status")
    };
    assert_eq!(
        handover_gmessages::normalize::parse_status(status).unwrap(),
        handover_core::messaging::MessageStatus::Delivered
    );
}

#[tokio::test]
async fn live_messages_keep_thread_binding_without_closing_history() {
    use handover_core::messaging::{
        ConversationId, Message, MessageId, MessagingAccountId, Participant,
    };
    let records = (0..40)
        .map(|n| Message {
            id: MessageId::new(
                ConversationId::new(
                    MessagingAccountId::new("fixture"),
                    if n % 2 == 0 { "first" } else { "second" },
                ),
                format!("m{n}"),
            ),
            sender: Participant {
                local_id: "peer".into(),
                display_name: None,
                address: None,
                is_self: false,
            },
            transport: Some(handover_core::messaging::TransportKind::Sms),
            sent_at: Some(n),
            text: Some("x".repeat(60_000)),
            attachments: vec![],
            reply_preview: None,
            reply_to: None,
            reactions: vec![],
            deleted: false,
        })
        .collect();
    let mut output = Vec::new();
    publish_push_messages(&mut output, "fixture".into(), records)
        .await
        .unwrap();
    let mut count = 0;
    let mut threads = BTreeSet::new();
    for raw in output
        .split(|byte| *byte == b'\n')
        .filter(|raw| !raw.is_empty())
    {
        assert!(raw.len() <= MAX_HELPER_LINE_BYTES);
        let HelperEvent::Messages {
            account,
            conversation,
            messages,
            cursor_next,
            page_complete,
            full,
            generation,
            fetch_id,
        } = serde_json::from_slice(raw).unwrap()
        else {
            panic!("messages");
        };
        assert_eq!(account, "fixture");
        assert!(!page_complete && !full);
        assert!(cursor_next.is_none() && generation.is_none() && fetch_id.is_none());
        assert!(
            messages.iter().all(|message| message.transport
                == Some(handover_gmessages::contract::WireTransport::Sms))
        );
        count += messages.len();
        threads.insert(conversation);
    }
    assert_eq!(count, 40);
    assert_eq!(threads.len(), 2);
}

#[tokio::test]
async fn history_chunks_preserve_fetch_correlation_and_close_empty_pages() {
    use handover_core::messaging::{
        ConversationId, Message, MessageId, MessagingAccountId, Participant,
    };
    let conversation = ConversationId::new(MessagingAccountId::new("fixture"), "thread");
    let records = (0..30)
        .map(|index| Message {
            id: MessageId::new(conversation.clone(), format!("message-{index}")),
            sender: Participant {
                local_id: "peer".into(),
                display_name: None,
                address: None,
                is_self: false,
            },
            transport: None,
            sent_at: Some(1),
            text: Some("x".repeat(60_000)),
            attachments: Vec::new(),
            reply_preview: None,
            reply_to: None,
            reactions: Vec::new(),
            deleted: false,
        })
        .collect();
    let mut output = Vec::new();
    publish_history(
        &mut output,
        "fixture".into(),
        "thread".into(),
        Some(7),
        handover_google_messages::history::HistoryPage {
            messages: records,
            cursor_next: Some("opaque-cursor".into()),
            downloads: Vec::new(),
            original_fetch_error: None,
            complete: true,
        },
    )
    .await
    .unwrap();
    let lines: Vec<_> = output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    assert!(lines.len() > 1);
    let mut count = 0;
    for (index, line) in lines.iter().enumerate() {
        assert!(line.len() <= MAX_HELPER_LINE_BYTES);
        let HelperEvent::Messages {
            messages,
            fetch_id,
            page_complete,
            cursor_next,
            full,
            generation,
            ..
        } = serde_json::from_slice(line).unwrap()
        else {
            panic!("history event required")
        };
        count += messages.len();
        assert_eq!(fetch_id, Some(7));
        assert_eq!(page_complete, index + 1 == lines.len());
        assert!(!full);
        assert_eq!(generation, None);
        assert_eq!(
            cursor_next.as_deref(),
            if page_complete {
                Some("opaque-cursor")
            } else {
                None
            }
        );
    }
    assert_eq!(count, 30);
    output.clear();
    publish_history(
        &mut output,
        "fixture".into(),
        "thread".into(),
        Some(8),
        handover_google_messages::history::HistoryPage {
            messages: Vec::new(),
            cursor_next: None,
            downloads: Vec::new(),
            original_fetch_error: None,
            complete: true,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        serde_json::from_slice::<HelperEvent>(&output).unwrap(),
        HelperEvent::Messages {
            page_complete: true,
            fetch_id: Some(8),
            ..
        }
    ));
}
#[test]
fn cursor_links_evict_old_entries_without_crossing_account_or_thread() {
    use handover_core::messaging::{
        ConversationId, Message, MessageId, MessagingAccountId, Participant,
    };
    let directory = tempfile::tempdir().unwrap();
    let mut helper = helper_with_store(directory.path());
    for index in 0..=MAX_CURSOR_LINKS {
        let message = Message {
            id: MessageId::new(
                ConversationId::new(MessagingAccountId::new("fixture"), "thread"),
                format!("message-{index}"),
            ),
            sender: Participant {
                local_id: "peer".into(),
                display_name: None,
                address: None,
                is_self: false,
            },
            transport: None,
            sent_at: Some(index as i64),
            text: Some("Fixture".into()),
            attachments: Vec::new(),
            reply_preview: None,
            reply_to: None,
            reactions: Vec::new(),
            deleted: false,
        };
        helper.remember_cursor(
            "fixture",
            "thread",
            &handover_google_messages::history::HistoryPage {
                messages: vec![message],
                cursor_next: Some(format!("cursor-{index}")),
                downloads: Vec::new(),
                original_fetch_error: None,
                complete: true,
            },
        );
    }
    assert_eq!(helper.cursor_links.len(), MAX_CURSOR_LINKS);
    assert_eq!(helper.cursor_links.front().unwrap().message, "message-1");
    helper.save_cursor_links().unwrap();
    let record = helper
        .store
        .as_ref()
        .unwrap()
        .history_cursor_store()
        .unwrap()
        .load("index")
        .unwrap()
        .unwrap();
    assert!(record.as_bytes().len() < MAX_CURSOR_BYTES);
    assert!(
        !record
            .as_bytes()
            .windows(b"Fixture".len())
            .any(|bytes| bytes == b"Fixture")
    );
    let mut recovered = helper_with_store(directory.path());
    recovered.restore_cursor_links().unwrap();
    assert!(
        recovered.cursor_links.is_empty(),
        "unpaired accounts cannot recover cursor state"
    );
}
