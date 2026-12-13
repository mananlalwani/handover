use super::*;

pub(crate) fn snapshot(state: &Arc<RwLock<StateStore>>) -> StateSnapshot {
    state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot()
}

#[derive(Default)]
pub(crate) struct MessagingSnapshot {
    pub(crate) accounts: Vec<handover_core::MessagingAccount>,
    pub(crate) conversations: Vec<handover_core::Conversation>,
    pub(crate) typing: Vec<handover_core::TypingState>,
    pub(crate) read: Vec<handover_core::ReadState>,
}

pub(crate) fn messaging_snapshot(state: &Arc<RwLock<StateStore>>) -> MessagingSnapshot {
    let guard = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    MessagingSnapshot {
        accounts: guard.messaging().snapshot_accounts(),
        conversations: guard.messaging().snapshot_conversations(),
        typing: guard.messaging().snapshot_typing(),
        read: guard.messaging().snapshot_read(),
    }
}

pub(crate) fn snapshot_payload(
    state: &Arc<RwLock<StateStore>>,
    include_media: bool,
    include_messages: bool,
) -> ServerPayload {
    let snapshot = snapshot(state);
    let messaging = if include_messages {
        messaging_snapshot(state)
    } else {
        Default::default()
    };
    ServerPayload::Snapshot {
        devices: snapshot.devices,
        calls: snapshot.calls,
        notifications: snapshot.notifications,
        media_sessions: if include_media {
            snapshot.media_sessions
        } else {
            Vec::new()
        },
        messaging_accounts: if include_messages {
            messaging.accounts
        } else {
            Vec::new()
        },
        conversations: if include_messages {
            messaging.conversations
        } else {
            Vec::new()
        },
        typing_states: if include_messages {
            messaging.typing
        } else {
            Vec::new()
        },
        read_states: if include_messages {
            messaging.read
        } else {
            Vec::new()
        },
    }
}

pub(crate) fn message_from_event(event: StateEvent) -> ServerMessage {
    match event {
        StateEvent::PairingChanged => ServerMessage::new(ServerPayload::PairingChanged),
        StateEvent::AudioStream(status) => {
            ServerMessage::new(ServerPayload::AudioStreamUpdated { status })
        }
        StateEvent::AudioControlsUpdated(snapshot) => {
            ServerMessage::new(ServerPayload::AudioControlsUpdated { snapshot })
        }
        StateEvent::AudioControlRequest { .. } => ServerMessage::protocol_error(
            ErrorCode::BackendRejected,
            "audio control requests are not broadcast to desktop clients",
        ),
        StateEvent::Device(event) => ServerMessage::from_device_event(event),
        StateEvent::Notification(event) => ServerMessage::from_notification_event(event),
        StateEvent::Media(event) => ServerMessage::from_media_event(event),
        StateEvent::Call(event) => ServerMessage::from_call_event(event),
        StateEvent::CallCommandResult(result) => {
            ServerMessage::new(ServerPayload::CallCommandResult { result })
        }
        StateEvent::DeviceCommandResult(result) => {
            ServerMessage::new(ServerPayload::DeviceCommandResult { result })
        }
        StateEvent::CallAudioControls(controls) => {
            ServerMessage::new(ServerPayload::CallAudioControls { controls })
        }
        StateEvent::DeviceVolume(state) => {
            ServerMessage::new(ServerPayload::DeviceVolume { state })
        }
        StateEvent::DeviceVolumeResult(result) => {
            ServerMessage::new(ServerPayload::DeviceVolumeResult { result })
        }
        StateEvent::Messaging(event) => ServerMessage::from_messaging_event(event),
        StateEvent::PagesChanged => ServerMessage::new(ServerPayload::PagesChanged),
        StateEvent::ShareReceived(share) => {
            ServerMessage::new(ServerPayload::ShareReceived { share })
        }
        StateEvent::ShareProgress(progress) => {
            ServerMessage::new(ServerPayload::ShareProgress { progress })
        }
        StateEvent::ShareResult(result) => {
            ServerMessage::new(ServerPayload::ShareResult { result })
        }
        StateEvent::FileDownload(download) => {
            ServerMessage::new(ServerPayload::FileDownload { download })
        }
        StateEvent::Filesystem(result) => ServerMessage::new(ServerPayload::Filesystem { result }),
        StateEvent::RemoteDesktopControl { .. }
        | StateEvent::DesktopPlaybackToggle { .. }
        | StateEvent::Presentation(_) => ServerMessage::protocol_error(
            ErrorCode::BackendRejected,
            "desktop control commands are not broadcast to desktop clients",
        ),
        StateEvent::Volume(_) => ServerMessage::protocol_error(
            ErrorCode::BackendRejected,
            "volume commands are not broadcast to desktop clients",
        ),
        StateEvent::Contacts(event) => ServerMessage::new(match event {
            handover_core::ContactsEvent::Changed { device_id, count } => {
                ServerPayload::ContactsSynced { device_id, count }
            }
            handover_core::ContactsEvent::Synced {
                device_id,
                contacts,
            } => ServerPayload::ContactsSynced {
                device_id,
                count: contacts.len(),
            },
            handover_core::ContactsEvent::Removed(device_id) => {
                ServerPayload::ContactsRemoved { device_id }
            }
            handover_core::ContactsEvent::SyncFailed { device_id, failure } => {
                ServerPayload::ContactsSyncFailed { device_id, failure }
            }
        }),
        StateEvent::Clipboard(_) => ServerMessage::protocol_error(
            ErrorCode::BackendRejected,
            "clipboard changes are not broadcast to desktop clients",
        ),
        StateEvent::ClipboardFile(_) => ServerMessage::protocol_error(
            ErrorCode::BackendRejected,
            "clipboard changes are not broadcast to desktop clients",
        ),
        StateEvent::RemoteInput(_) => ServerMessage::protocol_error(
            ErrorCode::BackendRejected,
            "remote input events are not broadcast to desktop clients",
        ),
    }
}

pub(crate) fn messaging_validation_error(
    error: &MessagingValidationError,
) -> (ErrorCode, &'static str) {
    match error {
        MessagingValidationError::UnknownAccount => (
            ErrorCode::UnknownMessagingAccount,
            "messaging account is not known",
        ),
        MessagingValidationError::UnknownConversation => {
            (ErrorCode::UnknownConversation, "conversation is not known")
        }
        MessagingValidationError::UnknownMessage => {
            (ErrorCode::UnknownMessage, "message is not known")
        }
        MessagingValidationError::AccountUnavailable => (
            ErrorCode::MessagingUnavailable,
            "messaging account is unavailable",
        ),
        MessagingValidationError::Invalid(
            handover_core::ValidationError::UnsupportedCapability(_),
        ) => (
            ErrorCode::UnsupportedMessagingCapability,
            "conversation does not attest that capability",
        ),
        MessagingValidationError::Invalid(_) => (
            ErrorCode::InvalidMessagingCommand,
            "invalid messaging command",
        ),
    }
}

pub(crate) fn helper_call_error(error: HelperCallError) -> (ErrorCode, String) {
    match error {
        HelperCallError::Unavailable | HelperCallError::NotSubmitted => (
            ErrorCode::MessagingUnavailable,
            "messaging helper is unavailable".into(),
        ),
        HelperCallError::Busy => (
            ErrorCode::BackendRejected,
            "messaging helper is busy".into(),
        ),
        HelperCallError::Timeout => (
            ErrorCode::BackendRejected,
            "messaging helper timed out".into(),
        ),
        HelperCallError::Rejected(reason) if !reason.is_empty() => {
            (ErrorCode::BackendRejected, reason)
        }
        HelperCallError::Rejected(_) => (
            ErrorCode::BackendRejected,
            "messaging helper rejected the command".into(),
        ),
        HelperCallError::BadBundle => (
            ErrorCode::CredentialRejected,
            "credential bundle was rejected".into(),
        ),
    }
}

pub(crate) fn require_messaging_hub(
    messaging: &Option<MessagingHub>,
) -> Result<&MessagingHub, (ErrorCode, String)> {
    messaging
        .as_ref()
        .ok_or_else(|| helper_call_error(HelperCallError::Unavailable))
}

#[cfg(test)]
mod contacts_tests {
    use super::*;

    #[test]
    fn contact_events_broadcast_only_sync_metadata() {
        let device_id = DeviceId::new("native:phone-a");
        let synced =
            message_from_event(StateEvent::Contacts(handover_core::ContactsEvent::Synced {
                device_id: device_id.clone(),
                contacts: vec![handover_core::Contact {
                    device_id: device_id.clone(),
                    local_id: "contact-1".into(),
                    display_name: "Private Name".into(),
                    phones: vec!["+15551234567".into()],
                    emails: vec!["private@example.com".into()],
                    photo: Some("private-photo".into()),
                }],
            }));
        assert_eq!(
            synced.payload,
            ServerPayload::ContactsSynced {
                device_id: device_id.clone(),
                count: 1,
            }
        );
        let encoded = serde_json::to_string(&synced).expect("serializes");
        assert!(!encoded.contains("Private Name"));
        assert!(!encoded.contains("private@example.com"));
        assert!(!encoded.contains("private-photo"));
        let changed = message_from_event(StateEvent::Contacts(
            handover_core::ContactsEvent::Changed {
                device_id: device_id.clone(),
                count: 1,
            },
        ));
        assert_eq!(changed, synced);

        let removed = message_from_event(StateEvent::Contacts(
            handover_core::ContactsEvent::Removed(device_id.clone()),
        ));
        assert_eq!(
            removed.payload,
            ServerPayload::ContactsRemoved {
                device_id: device_id.clone()
            }
        );
        let failed = message_from_event(StateEvent::Contacts(
            handover_core::ContactsEvent::SyncFailed {
                device_id: device_id.clone(),
                failure: handover_core::ContactsSyncFailure::Interrupted,
            },
        ));
        assert_eq!(
            failed.payload,
            ServerPayload::ContactsSyncFailed {
                device_id,
                failure: handover_core::ContactsSyncFailure::Interrupted,
            }
        );
    }
}
