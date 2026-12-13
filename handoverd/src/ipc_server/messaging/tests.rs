use std::collections::BTreeSet;

use handover_core::{
    BatteryState, Capability, Device, DeviceEvent, DeviceId, MediaCommand, MediaControl,
    MediaEvent, MediaSession, MediaSessionId, Message, MessageId, MessagingAccountId, Notification,
    NotificationEvent, NotificationId, PlaybackState,
};
use handover_ipc::{Client, ServerPayload};
use tempfile::TempDir;
use tokio::io::{AsyncWriteExt, BufReader};

use super::*;

#[test]
fn oversized_history_page_is_cut_newest_first() {
    use handover_core::{ConversationId, Participant};
    let conversation = ConversationId::new(MessagingAccountId::new("a"), "c");
    // 100 legal messages at maximum text size would exceed the
    // 1 MiB line limit several times over.
    let messages: Vec<Message> = (0..100)
        .map(|index| Message {
            id: MessageId::new(conversation.clone(), format!("m{index:03}")),
            sender: Participant {
                local_id: "peer".into(),
                display_name: None,
                address: None,
                is_self: false,
            },
            transport: None,
            sent_at: Some(index),
            text: Some("x".repeat(8000)),
            attachments: vec![],
            reply_preview: None,
            reply_to: None,
            reactions: vec![],
            deleted: false,
        })
        .collect();
    let (kept, cursor) = fit_history_page(&conversation, messages, None);
    assert!(!kept.is_empty());
    assert!(kept.len() < 100);
    let encoded = serde_json::to_vec(&ServerMessage::new(ServerPayload::History {
        conversation_id: conversation,
        messages: kept.clone(),
        cursor_next: cursor.clone(),
    }))
    .expect("serializes");
    assert!(encoded.len() <= MAX_HISTORY_LINE_BYTES);
    // The cursor addresses the oldest kept message, so the next
    // page overlaps the cut instead of skipping it.
    assert_eq!(
        cursor.as_deref(),
        kept.first().map(|message| message.id.local_id.as_str())
    );
    assert_eq!(kept.last().map(|m| m.id.local_id.as_str()), Some("m099"));
}

fn device(name: &str, percentage: u8) -> Device {
    Device {
        id: DeviceId::new(name.to_lowercase()),
        name: name.into(),
        connected: true,
        paired: true,
        battery: Some(BatteryState::new(percentage, false).expect("valid battery")),
        connectivity: None,
        capabilities: BTreeSet::from([Capability::Battery]),
    }
}

#[tokio::test]
async fn pre_subscription_reads_have_a_bounded_idle_timeout() {
    let (_client, server) = tokio::io::duplex(64);
    let mut reader = BufReader::new(server);
    assert!(
        read_pre_subscription_request(&mut reader, Duration::from_millis(1))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn calls_snapshot_and_rejections_use_isolated_ipc() {
    use handover_core::{CallAction, CallEvent, CallPhase, CallState};
    let (_directory, path, state, _events, task) = server_with_device().await;
    // No native backend or real phone exists in this fixture.
    let call = CallState {
        recent: Vec::new(),
        device_id: DeviceId::new("phone"),
        phase: CallPhase::Idle,
        controls: BTreeSet::from([CallAction::Place]),
        generation: 1,
    };
    state
        .write()
        .unwrap()
        .apply(StateEvent::Call(CallEvent::Updated(call.clone())));
    let mut client = Client::connect_to(path.clone()).await.unwrap();
    assert_eq!(client.calls().await.unwrap(), vec![call.clone()]);
    assert!(
        client
            .call_control(call.device_id.clone(), CallAction::Answer, None)
            .await
            .is_err()
    );
    assert!(
        client
            .call_control(
                call.device_id.clone(),
                CallAction::Place,
                Some("*#06#".into())
            )
            .await
            .is_err()
    );
    let subscription = client.subscribe().await.unwrap();
    assert_eq!(subscription.calls, vec![call]);
    task.abort();
}

fn notification() -> Notification {
    Notification {
        id: NotificationId::new(DeviceId::new("phone"), "1"),
        app_name: "Messages".into(),
        title: "Alice".into(),
        body: "Hello".into(),
        icon_path: None,
        clearable: true,
        actions: Vec::new(),
        reply_supported: true,
        progress: None,
    }
}

fn media_session() -> MediaSession {
    MediaSession {
        id: MediaSessionId::new(DeviceId::new("phone"), "Player"),
        application: "Player".into(),
        title: Some("Test song".into()),
        artist: None,
        album: None,
        playback: PlaybackState::Paused,
        position_ms: Some(0),
        duration_ms: None,
        volume_percent: None,
        controls: BTreeSet::from([MediaControl::Play]),
    }
}

#[tokio::test]
async fn media_snapshot_subscription_and_events_are_consistent() {
    let (_directory, path, state, events, task) = server_with_device().await;
    let session = media_session();
    state
        .write()
        .unwrap()
        .apply(StateEvent::Media(MediaEvent::Added(session.clone())));
    let mut client = Client::connect_to(path.clone()).await.expect("connect");
    assert_eq!(
        client.media_sessions().await.expect("list"),
        vec![session.clone()]
    );
    let client = Client::connect_to(path).await.expect("connect");
    let mut subscription = client.subscribe().await.expect("subscribe");
    assert_eq!(subscription.media_sessions, vec![session.clone()]);
    let mut updated = session;
    updated.playback = PlaybackState::Playing;
    state
        .write()
        .unwrap()
        .apply(StateEvent::Media(MediaEvent::Updated(updated.clone())));
    events
        .send(StateEvent::Media(MediaEvent::Updated(updated.clone())))
        .expect("subscriber");
    assert_eq!(
        subscription.next_message().await.expect("event").payload,
        ServerPayload::MediaUpdated {
            media_session: updated
        }
    );
    task.abort();
}

#[tokio::test]
async fn media_preflight_rejects_unknown_and_unsupported_controls() {
    let (_directory, path, state, _events, task) = server_with_device().await;
    let mut client = Client::connect_to(path).await.expect("connect");
    let id = media_session().id;
    assert!(matches!(
        client
            .media_command(MediaCommand::Play { id: id.clone() })
            .await,
        Err(IpcError::Server {
            code: ErrorCode::MediaSessionNotFound,
            ..
        })
    ));
    state
        .write()
        .unwrap()
        .apply(StateEvent::Media(MediaEvent::Added(media_session())));
    assert!(matches!(
        client.media_command(MediaCommand::Pause { id }).await,
        Err(IpcError::Server {
            code: ErrorCode::InvalidMediaCommand,
            ..
        })
    ));
    task.abort();
}

async fn server_with_device() -> (
    TempDir,
    PathBuf,
    Arc<RwLock<StateStore>>,
    broadcast::Sender<StateEvent>,
    tokio::task::JoinHandle<()>,
) {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("handoverd.sock");
    let mut store = StateStore::default();
    store.apply(StateEvent::Device(DeviceEvent::Added(device("Phone", 72))));
    let state = Arc::new(RwLock::new(store));
    let (events, _) = broadcast::channel(EVENT_CAPACITY);
    let server = IpcServer::bind_at(path.clone(), Arc::clone(&state), events.clone(), None)
        .await
        .expect("server binds");
    let task = tokio::spawn(async move {
        server.run().await.expect("server runs");
    });
    (directory, path, state, events, task)
}

#[tokio::test]
async fn paged_contacts_keep_one_snapshot_and_finish_before_next_request() {
    let (_directory, path, state, _events, task) = server_with_device().await;
    let mut client = Client::connect_to(path).await.unwrap();
    for name in ["a", "b", "c"] {
        let device_id = DeviceId::new(name);
        let contacts = (0..130)
            .map(|i| handover_core::Contact {
                device_id: device_id.clone(),
                local_id: i.to_string(),
                display_name: "test".into(),
                phones: vec![],
                emails: vec![],
                photo: Some("a".repeat(45 * 1024)),
            })
            .collect();
        state
            .write()
            .unwrap()
            .apply(StateEvent::Contacts(handover_core::ContactsEvent::Synced {
                device_id,
                contacts,
            }));
    }
    let all = client.contacts().await.unwrap();
    assert_eq!(all.len(), 390);
    assert_eq!(all[130].device_id, DeviceId::new("b"));
    assert!(all.iter().all(|c| c.photo.is_some()));
    let scoped = client
        .contact_snapshot(Some(DeviceId::new("b")), false)
        .await
        .unwrap();
    assert_eq!(scoped.len(), 130);
    assert!(
        scoped
            .iter()
            .all(|c| c.device_id == DeviceId::new("b") && c.photo.is_none())
    );
    assert_eq!(client.devices().await.unwrap().len(), 1);
    task.abort();
}

#[tokio::test]
async fn serves_device_snapshot() {
    let (_directory, path, _state, _events, task) = server_with_device().await;
    let mut client = Client::connect_to(path).await.expect("client connects");

    let devices = client.devices().await.expect("snapshot succeeds");

    assert_eq!(devices, vec![device("Phone", 72)]);
    task.abort();
}

#[tokio::test]
async fn subscription_receives_device_event() {
    let (_directory, path, state, events, task) = server_with_device().await;
    let client = Client::connect_to(path).await.expect("client connects");
    let mut subscription = client.subscribe().await.expect("subscription succeeds");
    let updated = device("Phone", 71);
    state
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .apply(StateEvent::Device(DeviceEvent::Updated(updated.clone())));

    events
        .send(StateEvent::Device(DeviceEvent::Updated(updated.clone())))
        .expect("subscriber exists");
    let message = subscription.next_message().await.expect("event arrives");

    assert_eq!(
        message.payload,
        ServerPayload::DeviceUpdated { device: updated }
    );
    task.abort();
}

#[tokio::test]
async fn serves_multiple_clients_after_disconnect() {
    let (_directory, path, _state, _events, task) = server_with_device().await;
    let first = Client::connect_to(path.clone())
        .await
        .expect("first client connects");
    let mut second = Client::connect_to(path)
        .await
        .expect("second client connects");
    drop(first);

    assert_eq!(
        second.devices().await.expect("second client works"),
        vec![device("Phone", 72)]
    );
    task.abort();
}

#[tokio::test]
async fn native_notification_commands_fail_when_the_backend_is_absent() {
    use handover_core::{Notification, NotificationId};
    let (_directory, path, state, _events, task) = server_with_device().await;
    let native = Notification {
        id: NotificationId::new(handover_core::DeviceId::new("native:cert"), "key-1"),
        app_name: "Example".into(),
        title: "Hello".into(),
        body: "World".into(),
        icon_path: None,
        clearable: true,
        actions: vec![],
        reply_supported: false,
        progress: None,
    };
    state
        .write()
        .unwrap()
        .apply(StateEvent::Notification(NotificationEvent::Added(
            native.clone(),
        )));
    let mut client = Client::connect_to(path).await.expect("connect");
    // No native backend is running in this test, so routing must report
    // an unavailable native path for a `native:` device.
    let error = client
        .dismiss_notification(native.id)
        .await
        .expect_err("native backend absent");
    assert!(matches!(
        error,
        IpcError::Server {
            code: ErrorCode::BackendUnavailable,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn native_media_commands_fail_when_the_backend_is_absent() {
    use handover_core::{MediaSession, MediaSessionId, PlaybackState};
    let (_directory, path, state, _events, task) = server_with_device().await;
    // The fixture device lacks the media capability, so add a capable
    // native device first: routing is checked after validation passes.
    let device = Device {
        id: DeviceId::new("native:cert"),
        name: "Native Phone".into(),
        connected: true,
        paired: true,
        battery: None,
        connectivity: None,
        capabilities: BTreeSet::from([
            handover_core::Capability::Battery,
            handover_core::Capability::Media,
        ]),
    };
    state
        .write()
        .unwrap()
        .apply(StateEvent::Device(DeviceEvent::Added(device.clone())));
    let session = MediaSession {
        id: MediaSessionId::new(device.id.clone(), "com.example.music"),
        application: "Example Music".into(),
        title: Some("Test track".into()),
        artist: None,
        album: None,
        playback: PlaybackState::Playing,
        position_ms: None,
        duration_ms: None,
        volume_percent: None,
        controls: BTreeSet::from([handover_core::MediaControl::Pause]),
    };
    state
        .write()
        .unwrap()
        .apply(StateEvent::Media(MediaEvent::Added(session.clone())));
    let mut client = Client::connect_to(path).await.expect("connect");
    // No native backend is running in this test, so routing must report
    // an unavailable native path for a `native:` session.
    let error = client
        .media_command(MediaCommand::Pause { id: session.id })
        .await
        .expect_err("native backend absent");
    assert!(matches!(
        error,
        IpcError::Server {
            code: ErrorCode::BackendUnavailable,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn notification_snapshot_and_subscription_are_consistent() {
    let (_directory, path, state, events, task) = server_with_device().await;
    let current = notification();
    state
        .write()
        .unwrap()
        .apply(StateEvent::Notification(NotificationEvent::Added(
            current.clone(),
        )));
    let mut client = Client::connect_to(path.clone()).await.expect("connect");
    assert_eq!(
        client.notifications().await.expect("list"),
        vec![current.clone()]
    );

    let client = Client::connect_to(path).await.expect("connect");
    let mut subscription = client.subscribe().await.expect("subscribe");
    assert_eq!(subscription.notifications, vec![current.clone()]);

    let mut updated = current.clone();
    updated.title = "Alice again".into();
    state
        .write()
        .unwrap()
        .apply(StateEvent::Notification(NotificationEvent::Updated(
            updated.clone(),
        )));
    events
        .send(StateEvent::Notification(NotificationEvent::Updated(
            updated.clone(),
        )))
        .expect("subscriber");
    assert_eq!(
        subscription.next_message().await.expect("event").payload,
        ServerPayload::NotificationUpdated {
            notification: updated
        }
    );
    task.abort();
}

#[tokio::test]
async fn rejects_unknown_notification_and_action_without_dbus() {
    let (_directory, path, state, _events, task) = server_with_device().await;
    let mut client = Client::connect_to(path).await.expect("connect");
    let error = client
        .dismiss_notification(notification().id.clone())
        .await
        .expect_err("unknown notification");
    assert!(matches!(
        error,
        IpcError::Server {
            code: ErrorCode::NotificationNotFound,
            ..
        }
    ));

    let current = notification();
    state
        .write()
        .unwrap()
        .apply(StateEvent::Notification(NotificationEvent::Added(
            current.clone(),
        )));
    let error = client
        .invoke_notification_action(current.id, "unknown".into())
        .await
        .expect_err("unknown action");
    assert!(matches!(
        error,
        IpcError::Server {
            code: ErrorCode::InvalidNotificationCommand,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn lag_recovery_snapshot_contains_both_state_maps() {
    let (_directory, _path, state, _events, task) = server_with_device().await;
    let current = notification();
    state
        .write()
        .unwrap()
        .apply(StateEvent::Notification(NotificationEvent::Added(
            current.clone(),
        )));

    let media = media_session();
    state
        .write()
        .unwrap()
        .apply(StateEvent::Media(MediaEvent::Added(media.clone())));

    assert_eq!(
        snapshot_payload(&state, true, false),
        ServerPayload::Snapshot {
            devices: vec![device("Phone", 72)],
            notifications: vec![current],
            media_sessions: vec![media],
            calls: vec![],
            messaging_accounts: vec![],
            conversations: vec![],
            typing_states: vec![],
            read_states: vec![],
        }
    );
    task.abort();
}

#[tokio::test]
async fn malformed_input_gets_controlled_error() {
    let (_directory, path, _state, _events, task) = server_with_device().await;
    let mut stream = UnixStream::connect(path)
        .await
        .expect("raw client connects");
    stream
        .write_all(b"this is not json\n")
        .await
        .expect("write succeeds");
    let (reader, _writer) = stream.into_split();
    let mut reader = BufReader::new(reader);

    let response: ServerMessage = read_json_line(&mut reader)
        .await
        .expect("read succeeds")
        .expect("response exists");

    assert!(matches!(
        response.payload,
        ServerPayload::Error {
            code: ErrorCode::MalformedRequest,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn unsupported_protocol_gets_controlled_error() {
    let (_directory, path, _state, _events, task) = server_with_device().await;
    let mut stream = UnixStream::connect(path)
        .await
        .expect("raw client connects");
    stream
        .write_all(b"{\"protocol\":2,\"method\":\"hello\"}\n")
        .await
        .expect("write succeeds");
    let (reader, _writer) = stream.into_split();
    let mut reader = BufReader::new(reader);

    let response: ServerMessage = read_json_line(&mut reader)
        .await
        .expect("read succeeds")
        .expect("response exists");

    assert!(matches!(
        response.payload,
        ServerPayload::Error {
            code: ErrorCode::UnsupportedProtocol,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn bounded_event_channel_reports_lag() {
    let (events, mut receiver) = broadcast::channel(2);
    for percentage in [70, 69, 68] {
        events
            .send(StateEvent::Device(DeviceEvent::Updated(device(
                "Phone", percentage,
            ))))
            .expect("receiver exists");
    }

    assert!(matches!(
        receiver.recv().await,
        Err(broadcast::error::RecvError::Lagged(1))
    ));
}

#[test]
fn outgoing_url_validation_accepts_real_urls_and_rejects_unsafe_values() {
    assert_eq!(
        validate_outgoing_url("https://example.com/a?q=1"),
        Ok("https://example.com/a?q=1".into())
    );
    assert!(validate_outgoing_url("mailto:someone@example.com").is_ok());
    for input in [
        "",
        "example.com",
        " https://example.com",
        "javascript:alert(1)",
        "file:///tmp/x",
        "https://example.com\n",
    ] {
        assert_eq!(
            validate_outgoing_url(input),
            Err(ErrorCode::InvalidResource)
        );
    }
}

#[tokio::test]
async fn file_validation_accepts_regular_unicode_file_and_rejects_other_paths() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("handover ✓ test.txt");
    tokio::fs::write(&path, b"harmless test content")
        .await
        .expect("test file");
    let file_url = Url::from_file_path(&path).expect("file URL").to_string();
    assert_eq!(validate_file_url(&file_url).await, Ok(file_url.clone()));
    let link = directory.path().join("linked file.txt");
    std::os::unix::fs::symlink(&path, &link).expect("create test symlink");
    let link_url = Url::from_file_path(&link).expect("file URL").to_string();
    assert_eq!(validate_file_url(&link_url).await, Ok(link_url));
    let missing = Url::from_file_path(directory.path().join("missing.txt"))
        .expect("file URL")
        .to_string();
    assert_eq!(
        validate_file_url(&missing).await,
        Err(ErrorCode::ResourceNotFound)
    );
    assert_eq!(
        validate_file_url(Url::from_file_path(directory.path()).unwrap().as_ref()).await,
        Err(ErrorCode::InvalidResource)
    );
    assert_eq!(
        validate_file_url(&format!("{file_url}?unexpected=1")).await,
        Err(ErrorCode::InvalidResource)
    );
}

#[tokio::test]
async fn share_preflight_rejects_unknown_device_and_unsupported_plugin() {
    let (_directory, path, _state, _events, task) = server_with_device().await;
    let mut client = Client::connect_to(path).await.expect("client connects");
    let unknown = client
        .send_url(DeviceId::new("unknown"), "https://example.com".into())
        .await
        .expect_err("unknown target");
    assert!(matches!(
        unknown,
        IpcError::Server {
            code: ErrorCode::UnknownDevice,
            ..
        }
    ));
    let unsupported = client
        .send_url(DeviceId::new("phone"), "https://example.com".into())
        .await
        .expect_err("unsupported plugin");
    assert!(matches!(
        unsupported,
        IpcError::Server {
            code: ErrorCode::UnsupportedCapability,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn share_preflight_rejects_missing_file_before_dbus() {
    let (_directory, path, state, _events, task) = server_with_device().await;
    let mut capable = device("Phone", 72);
    capable.capabilities.insert(Capability::FileTransfer);
    state
        .write()
        .unwrap()
        .apply(StateEvent::Device(DeviceEvent::Updated(capable)));
    let mut client = Client::connect_to(path).await.expect("client connects");
    let missing =
        Url::from_file_path("/tmp/handover-definitely-missing-test.txt").expect("file URL");
    let error = client
        .send_file_url(DeviceId::new("phone"), missing.into())
        .await
        .expect_err("missing file");
    assert!(matches!(
        error,
        IpcError::Server {
            code: ErrorCode::ResourceNotFound,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn share_preflight_rejects_disconnected_unpaired_and_invalid_url() {
    let (_directory, path, state, _events, task) = server_with_device().await;
    let mut client = Client::connect_to(path).await.expect("client connects");
    let mut target = device("Phone", 72);
    target.capabilities.insert(Capability::FileTransfer);
    target.connected = false;
    state
        .write()
        .unwrap()
        .apply(StateEvent::Device(DeviceEvent::Updated(target.clone())));
    assert!(matches!(
        client
            .send_url(target.id.clone(), "https://example.com".into())
            .await,
        Err(IpcError::Server {
            code: ErrorCode::DeviceDisconnected,
            ..
        })
    ));

    target.connected = true;
    target.paired = false;
    state
        .write()
        .unwrap()
        .apply(StateEvent::Device(DeviceEvent::Updated(target.clone())));
    assert!(matches!(
        client
            .send_url(target.id.clone(), "https://example.com".into())
            .await,
        Err(IpcError::Server {
            code: ErrorCode::DeviceNotPaired,
            ..
        })
    ));

    target.paired = true;
    state
        .write()
        .unwrap()
        .apply(StateEvent::Device(DeviceEvent::Updated(target.clone())));
    assert!(matches!(
        client.send_url(target.id, "not a URL".into()).await,
        Err(IpcError::Server {
            code: ErrorCode::InvalidResource,
            ..
        })
    ));
    assert!(matches!(
        client
            .send_url(DeviceId::new("phone"), "not a URL".into())
            .await,
        Err(IpcError::Server {
            code: ErrorCode::InvalidResource,
            ..
        })
    ));
    assert_eq!(
        client
            .devices()
            .await
            .expect("connection stays usable")
            .len(),
        1
    );
    task.abort();
}

#[tokio::test]
async fn incoming_share_reaches_subscriber_without_entering_snapshot() {
    let (_directory, path, state, events, task) = server_with_device().await;
    let client = Client::connect_to(path).await.expect("client connects");
    let mut subscription = client.subscribe().await.expect("subscription succeeds");
    let share = handover_core::ReceivedShare {
        device_id: DeviceId::new("phone"),
        resource: handover_core::SharedResource::Url {
            url: "https://example.com".into(),
        },
    };
    let event = StateEvent::ShareReceived(share.clone());
    state.write().unwrap().apply(event.clone());
    events.send(event).expect("subscriber exists");
    assert_eq!(
        subscription
            .next_message()
            .await
            .expect("share event")
            .payload,
        ServerPayload::ShareReceived { share }
    );
    assert!(state.read().unwrap().snapshot().notifications.is_empty());
    task.abort();
}

#[tokio::test]
async fn opt_out_subscriber_does_not_receive_new_share_event() {
    let (_directory, path, _state, events, task) = server_with_device().await;
    let mut stream = UnixStream::connect(path).await.expect("connect");
    stream
        .write_all(b"{\"protocol\":1,\"method\":\"subscribe\",\"shares\":false,\"media\":false,\"messages\":false}\n")
        .await
        .expect("subscribe");
    let (reader, _writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let initial: ServerMessage = read_json_line(&mut reader)
        .await
        .expect("read")
        .expect("response");
    assert!(matches!(initial.payload, ServerPayload::Subscribed { .. }));
    events
        .send(StateEvent::ShareReceived(handover_core::ReceivedShare {
            device_id: DeviceId::new("phone"),
            resource: handover_core::SharedResource::Url {
                url: "https://example.com".into(),
            },
        }))
        .expect("subscriber");
    events
        .send(StateEvent::Device(DeviceEvent::Updated(device(
            "Phone", 71,
        ))))
        .expect("subscriber");
    let next: ServerMessage = read_json_line(&mut reader)
        .await
        .expect("read")
        .expect("event");
    assert!(matches!(next.payload, ServerPayload::DeviceUpdated { .. }));
    task.abort();
}

#[tokio::test]
async fn opt_out_subscriber_does_not_receive_media_events() {
    let (_directory, path, _state, events, task) = server_with_device().await;
    let mut stream = UnixStream::connect(path).await.expect("connect");
    stream
        .write_all(b"{\"protocol\":1,\"method\":\"subscribe\",\"shares\":false,\"media\":false,\"messages\":false}\n")
        .await
        .expect("subscribe");
    let (reader, _writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let initial: ServerMessage = read_json_line(&mut reader)
        .await
        .expect("read")
        .expect("response");
    assert!(matches!(initial.payload, ServerPayload::Subscribed { .. }));
    events
        .send(StateEvent::Media(MediaEvent::Added(media_session())))
        .expect("subscriber");
    events
        .send(StateEvent::Device(DeviceEvent::Updated(device(
            "Phone", 70,
        ))))
        .expect("subscriber");
    let next: ServerMessage = read_json_line(&mut reader)
        .await
        .expect("read")
        .expect("event");
    assert!(matches!(next.payload, ServerPayload::DeviceUpdated { .. }));
    task.abort();
}
