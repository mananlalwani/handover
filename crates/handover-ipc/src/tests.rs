use std::collections::BTreeSet;

use handover_core::{
    BatteryState, Capability, DeviceCommandAction, DeviceCommandFailure, DeviceCommandResult,
};

use super::*;

#[test]
fn call_control_accepts_legacy_requests_and_preserves_observed_generation() {
    let legacy = serde_json::json!({"protocol": PROTOCOL_VERSION, "method":"calls.control", "device_id":"phone", "action":"answer", "address":null});
    assert!(matches!(
        serde_json::from_value::<Request>(legacy.clone())
            .unwrap()
            .method,
        Method::CallsControl {
            expected_generation: None,
            ..
        }
    ));
    let mut guarded = legacy;
    guarded["expected_generation"] = serde_json::json!(17);
    let request = serde_json::from_value::<Request>(guarded.clone()).unwrap();
    assert!(matches!(
        request.method,
        Method::CallsControl {
            expected_generation: Some(17),
            ..
        }
    ));
    assert_eq!(serde_json::to_value(request).unwrap(), guarded);
}

fn device() -> Device {
    Device {
        id: DeviceId::new("phone-123"),
        name: "Phone".into(),
        connected: true,
        paired: true,
        battery: Some(BatteryState::new(76, false).expect("valid battery")),
        connectivity: None,
        capabilities: BTreeSet::from([Capability::Battery]),
    }
}

#[test]
fn request_round_trips_as_expected_json() {
    let request = Request::new(Method::DevicesList);
    let json = serde_json::to_string(&request).expect("request serializes");

    assert_eq!(json, r#"{"protocol":1,"method":"devices.list"}"#);
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        request
    );
}

#[test]
fn file_download_request_and_status_use_normalized_wire_shape() {
    let request = Request::new(Method::FileDownload {
        device_id: DeviceId::new("native:phone"),
        path: "DCIM/photo.jpg".into(),
        kind: handover_core::FileDownloadKind::File,
    });
    let json = serde_json::to_string(&request).unwrap();
    assert_eq!(
        json,
        r#"{"protocol":1,"method":"files.download","device_id":"native:phone","path":"DCIM/photo.jpg"}"#
    );
    assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), request);

    let response = ServerMessage::new(ServerPayload::FileDownload {
        download: handover_core::FileDownload {
            device_id: DeviceId::new("native:phone"),
            transfer_id: "download-1".into(),
            source_path: "DCIM/photo.jpg".into(),
            revision: 0,
            kind: handover_core::FileDownloadKind::File,
            progress: Default::default(),
            controls: Default::default(),
            state: handover_core::FileDownloadState::Queued,
        },
    });
    let encoded = serde_json::to_string(&response).unwrap();
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).unwrap(),
        response
    );
}

#[test]
fn error_names_a_conversation_only_when_the_command_addressed_one() {
    let plain = ServerMessage::protocol_error(ErrorCode::BackendRejected, "rejected");
    assert_eq!(
        serde_json::to_string(&plain).expect("serializes"),
        r#"{"protocol":1,"type":"error","code":"backend_rejected","message":"rejected"}"#
    );

    let conversation = ConversationId::new(MessagingAccountId::new("acct"), "thread");
    let correlated = ServerMessage::conversation_error(
        ErrorCode::HistoryUnavailable,
        "history page is unavailable",
        conversation,
    );
    let encoded = serde_json::to_string(&correlated).expect("serializes");
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).expect("deserializes"),
        correlated
    );

    let legacy = r#"{"protocol":1,"type":"error","code":"history_unavailable","message":"history page is unavailable"}"#;
    let decoded: ServerMessage = serde_json::from_str(legacy).expect("legacy error deserializes");
    assert!(matches!(
        decoded.payload,
        ServerPayload::Error {
            conversation_id: None,
            ..
        }
    ));
}

#[test]
fn device_command_permission_denial_round_trips() {
    let message = ServerMessage::new(ServerPayload::DeviceCommandResult {
        result: DeviceCommandResult {
            device_id: DeviceId::new("native:phone-123"),
            request_id: "0123456789abcdef0123456789abcdef".into(),
            action: DeviceCommandAction::Lock,
            accepted: false,
            failure: Some(DeviceCommandFailure::PermissionDenied),
        },
    });
    let json = serde_json::to_string(&message).expect("response serializes");

    assert!(json.contains(r#""type":"device_command_result""#));
    assert!(json.contains(r#""failure":"permission_denied""#));
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&json).expect("response deserializes"),
        message
    );
}

#[test]
fn share_cancel_uses_versioned_method_name() {
    let request = Request::new(Method::ShareCancel {
        device_id: DeviceId::new("native:phone-123"),
        transfer_id: "0123456789abcdef0123456789abcdef".into(),
    });
    let json = serde_json::to_string(&request).expect("request serializes");

    assert_eq!(
        json,
        r#"{"protocol":1,"method":"share.cancel","device_id":"native:phone-123","transfer_id":"0123456789abcdef0123456789abcdef"}"#
    );
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        request
    );
}

#[test]
fn screensaver_methods_use_versioned_names() {
    for method in [
        Method::ScreensaverInhibit,
        Method::ScreensaverRelease,
        Method::ScreensaverFollow,
    ] {
        let request = Request::new(method);
        let json = serde_json::to_string(&request).expect("request serializes");
        let decoded = serde_json::from_str::<Request>(&json).expect("request deserializes");
        assert_eq!(decoded, request);
    }
    let keep_awake = Request::new(Method::NativeKeepAwake {
        id: "peer-1".into(),
        inhibit: true,
    });
    let json = serde_json::to_string(&keep_awake).expect("request serializes");
    assert_eq!(
        json,
        r#"{"protocol":1,"method":"native.keep_awake","id":"peer-1","inhibit":true}"#
    );
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        keep_awake
    );
    let tethering = Request::new(Method::NativeTethering {
        id: "peer-1".into(),
    });
    let json = serde_json::to_string(&tethering).expect("request serializes");
    assert_eq!(
        json,
        r#"{"protocol":1,"method":"native.tethering","id":"peer-1"}"#
    );
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        tethering
    );

    let device_cases = [
        (
            Request::new(Method::DevicePing {
                device_id: DeviceId::new("native:peer-1"),
            }),
            r#"{"protocol":1,"method":"device.ping","device_id":"native:peer-1"}"#,
        ),
        (
            Request::new(Method::DeviceRing {
                device_id: DeviceId::new("native:peer-1"),
            }),
            r#"{"protocol":1,"method":"device.ring","device_id":"native:peer-1"}"#,
        ),
        (
            Request::new(Method::DeviceLock {
                device_id: DeviceId::new("native:peer-1"),
            }),
            r#"{"protocol":1,"method":"device.lock","device_id":"native:peer-1"}"#,
        ),
        (
            Request::new(Method::DeviceKeepAwake {
                device_id: DeviceId::new("native:peer-1"),
                inhibit: true,
            }),
            r#"{"protocol":1,"method":"device.keep_awake","device_id":"native:peer-1","inhibit":true}"#,
        ),
        (
            Request::new(Method::DeviceTethering {
                device_id: DeviceId::new("native:peer-1"),
            }),
            r#"{"protocol":1,"method":"device.tethering","device_id":"native:peer-1"}"#,
        ),
    ];
    for (request, expected) in device_cases {
        let json = serde_json::to_string(&request).expect("device request serializes");
        assert_eq!(json, expected);
        assert_eq!(
            serde_json::from_str::<Request>(&json).expect("device request deserializes"),
            request
        );
    }
}

#[test]
fn clipboard_mirror_methods_use_versioned_names() {
    let set = Request::new(Method::ClipboardMirror { enable: true });
    let json = serde_json::to_string(&set).expect("request serializes");
    assert_eq!(
        json,
        r#"{"protocol":1,"method":"clipboard.mirror","enable":true}"#
    );
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        set
    );
    let status = Request::new(Method::ClipboardMirrorStatus);
    let json = serde_json::to_string(&status).expect("request serializes");
    assert_eq!(json, r#"{"protocol":1,"method":"clipboard.mirror_status"}"#);
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        status
    );
}

#[test]
fn clipboard_history_methods_use_versioned_names() {
    let list = Request::new(Method::ClipboardHistoryList);
    let json = serde_json::to_string(&list).expect("request serializes");
    assert_eq!(json, r#"{"protocol":1,"method":"clipboard.history_list"}"#);
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        list
    );

    let pin = Request::new(Method::ClipboardHistoryPin {
        id: 7,
        pinned: true,
    });
    let json = serde_json::to_string(&pin).expect("request serializes");
    assert_eq!(
        json,
        r#"{"protocol":1,"method":"clipboard.history_pin","id":7,"pinned":true}"#
    );
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        pin
    );
}

#[test]
fn snapshot_round_trips_with_domain_device() {
    let message = ServerMessage::new(ServerPayload::Devices {
        devices: vec![device()],
    });
    let json = serde_json::to_string(&message).expect("response serializes");
    let decoded: ServerMessage = serde_json::from_str(&json).expect("response deserializes");

    assert_eq!(decoded, message);
    assert!(json.contains(r#""type":"devices""#));
    assert!(json.contains(r#""percentage":76"#));
}

#[test]
fn device_event_maps_without_backend_details() {
    let message = ServerMessage::from_device_event(DeviceEvent::Added(device()));

    assert!(matches!(message.payload, ServerPayload::DeviceAdded { .. }));
    assert!(
        !serde_json::to_string(&message)
            .expect("event serializes")
            .contains(r#""backend""#)
    );
}

#[test]
fn protocol_version_is_required() {
    let error =
        serde_json::from_str::<Request>(r#"{"method":"hello"}"#).expect_err("protocol is required");

    assert!(error.to_string().contains("protocol"));
}

fn notification() -> Notification {
    Notification {
        id: NotificationId::new(DeviceId::new("phone-123"), "42"),
        app_name: "Messages".into(),
        title: "Alex".into(),
        body: "Hello".into(),
        icon_path: None,
        clearable: true,
        actions: vec![],
        reply_supported: true,
    }
}

fn media_session() -> MediaSession {
    MediaSession {
        id: MediaSessionId::new(DeviceId::new("phone-123"), "player-1"),
        application: "Music".into(),
        title: Some("Song".into()),
        artist: Some("Artist".into()),
        album: None,
        playback: handover_core::PlaybackState::Playing,
        position_ms: Some(1_000),
        duration_ms: Some(120_000),
        volume_percent: Some(80),
        controls: BTreeSet::from([handover_core::MediaControl::Play]),
    }
}

#[test]
fn notification_request_uses_versioned_method_names() {
    let request = Request::new(Method::NotificationReply {
        notification_id: notification().id,
        text: "Thanks".into(),
    });
    let json = serde_json::to_string(&request).expect("request serializes");

    assert_eq!(
        json,
        r#"{"protocol":1,"method":"notification.reply","notification_id":{"device_id":"phone-123","local_id":"42"},"text":"Thanks"}"#
    );
}

#[test]
fn notification_event_maps_to_backend_independent_wire_event() {
    let message = ServerMessage::from_notification_event(NotificationEvent::Added(notification()));
    let json = serde_json::to_string(&message).expect("event serializes");

    assert!(matches!(
        message.payload,
        ServerPayload::NotificationAdded { .. }
    ));
    assert!(json.contains(r#""type":"notification_added""#));
    assert!(!json.contains(r#""backend""#));
}

#[test]
fn current_subscription_and_snapshot_payloads_require_all_collections() {
    for json in [
        r#"{"protocol":1,"type":"subscribed","devices":[]}"#,
        r#"{"protocol":1,"type":"subscribed_chunk","devices":[],"done":true}"#,
        r#"{"protocol":1,"type":"snapshot","devices":[]}"#,
        r#"{"protocol":1,"type":"snapshot_chunk","devices":[],"done":true}"#,
    ] {
        assert!(
            serde_json::from_str::<ServerMessage>(json).is_err(),
            "{json}"
        );
    }
}

#[test]
fn notification_snapshot_round_trips() {
    let message = ServerMessage::new(ServerPayload::Snapshot {
        devices: vec![device()],
        notifications: vec![notification()],
        media_sessions: vec![],
        calls: vec![],
        messaging_accounts: vec![],
        conversations: vec![],
        typing_states: vec![],
        read_states: vec![],
    });
    let decoded: ServerMessage =
        serde_json::from_str(&serde_json::to_string(&message).expect("serializes"))
            .expect("deserializes");

    assert_eq!(decoded, message);
}

#[test]
fn media_request_uses_flattened_versioned_command() {
    let request = Request::new(Method::MediaControl {
        command: MediaCommand::Play {
            id: media_session().id,
        },
    });
    let json = serde_json::to_string(&request).expect("request serializes");

    assert_eq!(
        json,
        r#"{"protocol":1,"method":"media.control","action":"play","id":{"device_id":"phone-123","player_id":"player-1"}}"#
    );
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("request deserializes"),
        request
    );
}

#[test]
fn media_request_rejects_unknown_action_and_missing_identity() {
    let unknown = r#"{"protocol":1,"method":"media.control","action":"explode","id":{"device_id":"phone","player_id":"Player"}}"#;
    let missing = r#"{"protocol":1,"method":"media.control","action":"play"}"#;
    assert!(serde_json::from_str::<Request>(unknown).is_err());
    assert!(serde_json::from_str::<Request>(missing).is_err());
}

#[test]
fn media_snapshot_and_events_round_trip() {
    let session = media_session();
    let snapshot = ServerMessage::new(ServerPayload::Snapshot {
        devices: vec![device()],
        notifications: vec![],
        media_sessions: vec![session.clone()],
        calls: vec![],
        messaging_accounts: vec![],
        conversations: vec![],
        typing_states: vec![],
        read_states: vec![],
    });
    let decoded: ServerMessage =
        serde_json::from_str(&serde_json::to_string(&snapshot).expect("snapshot serializes"))
            .expect("snapshot deserializes");
    assert_eq!(decoded, snapshot);

    let event = ServerMessage::from_media_event(MediaEvent::Updated(session));
    assert!(matches!(event.payload, ServerPayload::MediaUpdated { .. }));
}

#[test]
fn share_requests_use_protocol_one_without_backend_details() {
    let request = Request::new(Method::ShareUrl {
        device_id: DeviceId::new("phone-a"),
        url: "https://example.com/path".into(),
    });
    let encoded = serde_json::to_string(&request).expect("serializes");
    assert_eq!(
        encoded,
        r#"{"protocol":1,"method":"share.url","device_id":"phone-a","url":"https://example.com/path"}"#
    );
    assert_eq!(
        serde_json::from_str::<Request>(&encoded).expect("deserializes"),
        request
    );

    let file = Request::new(Method::ShareFile {
        device_id: DeviceId::new("phone-a"),
        file_url: "file:///tmp/handover%20test.txt".into(),
    });
    assert_eq!(
        serde_json::from_str::<Request>(&serde_json::to_string(&file).expect("serializes"))
            .expect("deserializes"),
        file
    );
}

#[test]
fn incoming_share_event_round_trips() {
    let message = ServerMessage::new(ServerPayload::ShareReceived {
        share: ReceivedShare {
            device_id: DeviceId::new("phone-a"),
            resource: handover_core::SharedResource::Url {
                url: "https://example.com".into(),
            },
        },
    });
    let encoded = serde_json::to_string(&message).expect("serializes");
    assert!(encoded.contains(r#""type":"share_received""#));
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).expect("deserializes"),
        message
    );
}

#[test]
fn contacts_sync_events_and_chunks_round_trip_without_contact_data() {
    let synced = ServerMessage::new(ServerPayload::ContactsSynced {
        device_id: DeviceId::new("native:phone-a"),
        count: 17,
    });
    let encoded = serde_json::to_string(&synced).expect("serializes");
    assert!(encoded.contains(r#""type":"contacts_synced""#));
    assert!(!encoded.contains("display_name"));
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).expect("deserializes"),
        synced
    );

    let failed = ServerMessage::new(ServerPayload::ContactsSyncFailed {
        device_id: DeviceId::new("native:phone-a"),
        failure: handover_core::ContactsSyncFailure::PermissionDenied,
    });
    let encoded = serde_json::to_string(&failed).expect("serializes");
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).expect("deserializes"),
        failed
    );

    let removed = ServerMessage::new(ServerPayload::ContactsRemoved {
        device_id: DeviceId::new("native:phone-a"),
    });
    let encoded = serde_json::to_string(&removed).expect("serializes");
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).expect("deserializes"),
        removed
    );

    let chunk = ServerMessage::new(ServerPayload::ContactsChunk {
        contacts: vec![handover_core::Contact {
            device_id: DeviceId::new("native:phone-a"),
            local_id: "contact-1".into(),
            display_name: "Alice Example".into(),
            phones: vec!["+15551234567".into()],
            emails: Vec::new(),
            photo: None,
        }],
        done: true,
    });
    let encoded = serde_json::to_string(&chunk).expect("serializes");
    assert!(encoded.contains(r#""type":"contacts_chunk""#));
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).expect("deserializes"),
        chunk
    );
}

#[test]
fn share_result_round_trips_and_acceptance_omits_an_absent_transfer_id() {
    let result = ServerMessage::new(ServerPayload::ShareResult {
        result: handover_core::ShareResult {
            device_id: DeviceId::new("phone-a"),
            transfer_id: "0123456789abcdef0123456789abcdef".into(),
            status: handover_core::ShareStatus::Failed,
            reason: Some(handover_core::ShareFailure::TimedOut),
        },
    });
    let encoded = serde_json::to_string(&result).unwrap();
    assert!(encoded.contains("\"type\":\"share_result\""));
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).unwrap(),
        result
    );
    let accepted = ServerMessage::new(ServerPayload::ShareAccepted {
        device_id: DeviceId::new("phone-a"),
        transfer_id: None,
    });
    assert!(
        !serde_json::to_string(&accepted)
            .unwrap()
            .contains("transfer_id")
    );
}

#[test]
fn messaging_methods_use_versioned_names() {
    let account = MessagingAccountId::new("gmessages:default");
    let conversation = ConversationId::new(account.clone(), "thread-1");
    let request = Request::new(Method::MessagesSend {
        conversation_id: conversation.clone(),
        text: "hello".into(),
        reply_to: None,
    });
    let json = serde_json::to_string(&request).expect("serializes");
    assert_eq!(
        json,
        r#"{"protocol":1,"method":"messages.send","conversation_id":{"account_id":"gmessages:default","local_id":"thread-1"},"text":"hello"}"#
    );
    assert_eq!(
        serde_json::from_str::<Request>(&json).expect("deserializes"),
        request
    );

    let history = Request::new(Method::MessagesHistory {
        conversation_id: conversation,
        limit: Some(25),
        cursor: None,
    });
    let json = serde_json::to_string(&history).expect("serializes");
    assert!(json.contains(r#""method":"messages.history""#));
    assert!(json.contains(r#""limit":25"#));
    assert!(!json.contains("cursor"));

    let outgoing = Request::new(Method::MessagesOutgoing);
    let json = serde_json::to_string(&outgoing).expect("serializes");
    assert_eq!(json, r#"{"protocol":1,"method":"messages.outgoing"}"#);
    assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), outgoing);
}

#[test]
fn messaging_send_files_wire_shape_and_single_file_compatibility() {
    let conversation = ConversationId::new(MessagingAccountId::new("loopback"), "thread-1");
    let files = Request::new(Method::MessagesSendFiles {
        conversation_id: conversation.clone(),
        file_urls: vec!["file:///first".into(), "file:///second".into()],
        caption: Some("caption".into()),
    });
    let encoded = serde_json::to_string(&files).expect("serializes");
    assert_eq!(
        encoded,
        r#"{"protocol":1,"method":"messages.send_files","conversation_id":{"account_id":"loopback","local_id":"thread-1"},"file_urls":["file:///first","file:///second"],"caption":"caption"}"#
    );
    assert_eq!(serde_json::from_str::<Request>(&encoded).unwrap(), files);

    let single = Request::new(Method::MessagesSendFile {
        conversation_id: conversation,
        file_url: "file:///first".into(),
        caption: None,
    });
    assert_eq!(
        serde_json::to_string(&single).expect("serializes"),
        r#"{"protocol":1,"method":"messages.send_file","conversation_id":{"account_id":"loopback","local_id":"thread-1"},"file_url":"file:///first"}"#
    );
}

#[test]
fn messaging_events_round_trip_without_backend_details() {
    let message = ServerMessage::from_messaging_event(MessagingEvent::Typing(TypingState {
        conversation_id: ConversationId::new(
            MessagingAccountId::new("gmessages:default"),
            "thread-1",
        ),
        participant_ids: vec!["peer".into()],
    }));
    let json = serde_json::to_string(&message).expect("serializes");
    assert!(json.contains(r#""type":"typing""#));
    assert!(!json.contains(r#""backend""#));
    assert!(!json.contains("bugle"));
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&json).expect("deserializes"),
        message
    );
}

#[test]
fn outgoing_operation_events_and_chunks_round_trip() {
    let operation = OutgoingOperation {
        id: "send-1".into(),
        conversation_id: ConversationId::new(
            MessagingAccountId::new("gmessages:default"),
            "thread-1",
        ),
        kind: handover_core::OutgoingOperationKind::Text,
        created_at: 10,
        updated_at: 11,
        outcome: handover_core::OutgoingOutcome::Unknown,
        message_id: None,
    };
    for event in [
        MessagingEvent::Outgoing(operation.clone()),
        MessagingEvent::OutgoingRemoved(operation.id.clone()),
    ] {
        let message = ServerMessage::from_messaging_event(event);
        let encoded = serde_json::to_string(&message).expect("serializes");
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&encoded).expect("deserializes"),
            message
        );
    }
    let chunk = ServerMessage::new(ServerPayload::OutgoingOperations {
        operations: vec![operation],
        done: true,
    });
    let encoded = serde_json::to_string(&chunk).expect("serializes");
    assert!(encoded.contains(r#""type":"outgoing_operations""#));
    assert_eq!(
        serde_json::from_str::<ServerMessage>(&encoded).expect("deserializes"),
        chunk
    );
}

#[test]
fn subscription_requires_explicit_current_flags() {
    assert!(serde_json::from_str::<Request>(r#"{"protocol":1,"method":"subscribe"}"#).is_err());
    let current = Request::new(Method::Subscribe {
        shares: true,
        media: true,
        messages: true,
    });
    assert_eq!(
        serde_json::to_string(&current).expect("serializes"),
        r#"{"protocol":1,"method":"subscribe","shares":true,"media":true,"messages":true}"#
    );
}

#[tokio::test]
async fn large_library_snapshot_lines_decode() {
    // Regression: a real 86-thread conversation list measures ~71 KiB
    // serialized, which the old 64 KiB bound rejected, breaking
    // subscribe/snapshot/history for real libraries.
    let bodies = "x".repeat(100 * 1024);
    let message = ServerMessage::new(ServerPayload::Notifications {
        notifications: vec![Notification {
            id: NotificationId::new(DeviceId::new("phone"), "1"),
            app_name: "Messages".into(),
            title: "Big".into(),
            body: bodies,
            icon_path: None,
            clearable: true,
            actions: vec![],
            reply_supported: true,
        }],
    });
    let mut encoded = serde_json::to_vec(&message).expect("serializes");
    assert!(encoded.len() > 64 * 1024);
    encoded.push(b'\n');
    let mut reader = BufReader::new(encoded.as_slice());
    let decoded: Option<ServerMessage> = read_json_line(&mut reader).await.expect("decodes");
    assert_eq!(decoded, Some(message));
}

#[tokio::test]
async fn writes_reject_lines_that_clients_cannot_read() {
    let value = "x".repeat(MAX_LINE_BYTES);
    let error = write_json_line(&mut tokio::io::sink(), &value)
        .await
        .expect_err("oversized output must be rejected");
    assert!(matches!(error, IpcError::LineTooLong));
}
