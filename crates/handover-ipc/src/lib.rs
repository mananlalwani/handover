//! Versioned newline-delimited JSON protocol shared by `handoverd` and clients.

use std::env;
use std::path::PathBuf;

use handover_core::{
    CallEvent, CallState, Conversation, ConversationId, Device, DeviceEvent, DeviceId,
    MediaCommand, MediaEvent, MediaSession, MediaSessionId, Message, MessageId,
    MessageStatusUpdate, MessagingAccount, MessagingAccountId, MessagingEvent, Notification,
    NotificationEvent, NotificationId, OutgoingOperation, ReadState, ReceivedShare, ShareProgress,
    ShareResult, TypingState,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

pub const PROTOCOL_VERSION: u32 = 1;
/// Preferred size for ordinary collection responses and snapshot chunks.
/// Keeping batches at 1 MiB preserves their existing size for older clients.
pub const PREFERRED_LINE_BYTES: usize = 1024 * 1024;
/// Hard line bound. A 1 MiB helper event can grow during normalization when
/// message scopes and sender metadata are added. Individual records may use
/// this headroom without changing payloads or inventing truncated content.
pub const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
/// Aggregate bound for a chunked subscription or recovery snapshot. Exceeding
/// either limit fails the read; an incomplete snapshot is never published.
pub const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SNAPSHOT_CHUNKS: usize = 256;

const SOCKET_DIRECTORY: &str = "handover";
const SOCKET_NAME: &str = "handoverd.sock";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Request {
    pub protocol: u32,
    #[serde(flatten)]
    pub method: Method,
}

impl Request {
    pub fn new(method: Method) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            method,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "method")]
pub enum Method {
    #[serde(rename = "remote.view_phone")]
    RemoteDesktopViewPhone { device_id: DeviceId },
    #[serde(rename = "remote.sessions")]
    RemoteDesktopSessions,
    #[serde(rename = "remote.stop")]
    RemoteDesktopStop {
        device_id: DeviceId,
        session_id: String,
    },
    #[serde(rename = "audio.controls")]
    AudioControls,
    #[serde(rename = "audio.configure")]
    AudioConfigure {
        change: handover_core::AudioRoutingChange,
    },
    #[serde(rename = "audio.start")]
    AudioStart { device_id: DeviceId },
    #[serde(rename = "audio.profile")]
    AudioProfile {
        device_id: DeviceId,
        profile: handover_core::AudioProfile,
    },
    #[serde(rename = "audio.stop")]
    AudioStop { device_id: DeviceId },
    #[serde(rename = "audio.list")]
    AudioList,
    #[serde(rename = "audio.subscribe")]
    AudioSubscribe,
    #[serde(rename = "hello")]
    Hello,
    #[serde(rename = "transfers.list")]
    TransfersList,
    #[serde(rename = "files.download")]
    FileDownload {
        device_id: DeviceId,
        path: String,
        #[serde(
            default,
            skip_serializing_if = "handover_core::FileDownloadKind::is_file"
        )]
        kind: handover_core::FileDownloadKind,
    },
    #[serde(rename = "files.list")]
    FileList {
        device_id: DeviceId,
        path: String,
        cursor: Option<String>,
    },
    #[serde(rename = "files.control")]
    FileDownloadControl {
        device_id: DeviceId,
        transfer_id: String,
        control: handover_core::DownloadControl,
    },
    #[serde(rename = "volume.list")]
    DeviceVolumes,
    #[serde(rename = "volume.refresh")]
    DeviceVolumeRefresh { device_id: DeviceId },
    #[serde(rename = "volume.set")]
    DeviceVolumeSet {
        device_id: DeviceId,
        kind: handover_core::VolumeKind,
        level: u32,
    },
    #[serde(rename = "phone.audio.subscribe")]
    PhoneAudioSubscribe,
    #[serde(rename = "calls.audio.controls")]
    CallAudioControls,
    #[serde(rename = "calls.audio.configure")]
    CallAudioConfigure {
        expected_revision: u64,
        selection: Option<handover_core::CallAudioSelection>,
    },
    #[serde(rename = "devices.list")]
    DevicesList,
    #[serde(rename = "devices.rename")]
    DeviceRename { device_id: DeviceId, name: String },
    #[serde(rename = "device.ping")]
    DevicePing { device_id: DeviceId },
    #[serde(rename = "device.ring")]
    DeviceRing { device_id: DeviceId },
    #[serde(rename = "device.lock")]
    DeviceLock { device_id: DeviceId },
    #[serde(rename = "device.keep_awake")]
    DeviceKeepAwake { device_id: DeviceId, inhibit: bool },
    #[serde(rename = "device.tethering")]
    DeviceTethering { device_id: DeviceId },
    #[serde(rename = "native.peers")]
    NativePeers,
    #[serde(rename = "native.pending")]
    NativePending,
    #[serde(rename = "native.pairing_info")]
    NativePairingInfo,
    #[serde(rename = "native.pair")]
    NativePair { id: String, code: String },
    #[serde(rename = "native.unpair")]
    NativeUnpair { id: String },
    /// Legacy alias for `device.ping`; kept for IPC v1 wire compatibility.
    #[serde(rename = "native.ping")]
    NativePing { id: String },
    /// Legacy alias for `device.ring`; kept for IPC v1 wire compatibility.
    #[serde(rename = "native.ring")]
    NativeRing { id: String },
    /// Legacy alias for `device.lock`; kept for IPC v1 wire compatibility.
    #[serde(rename = "native.lock")]
    NativeLock { id: String },
    /// Legacy alias for `device.keep_awake`; kept for IPC v1 wire compatibility.
    #[serde(rename = "native.keep_awake")]
    NativeKeepAwake { id: String, inhibit: bool },
    /// Legacy alias for `device.tethering`; kept for IPC v1 wire compatibility.
    #[serde(rename = "native.tethering")]
    NativeTethering { id: String },
    /// Legacy alias for `files.list`; kept for IPC v1 wire compatibility.
    #[serde(rename = "native.filesystem_list")]
    NativeFilesystemList { id: String, path: String },
    #[serde(rename = "screensaver.inhibit")]
    ScreensaverInhibit,
    #[serde(rename = "screensaver.release")]
    ScreensaverRelease,
    #[serde(rename = "screensaver.follow")]
    ScreensaverFollow,
    #[serde(rename = "custom.commands")]
    CustomCommands,
    #[serde(rename = "custom.run")]
    CustomRun { name: String },
    #[serde(rename = "remote_input.send")]
    RemoteInputSend {
        device_id: DeviceId,
        action: handover_core::RemoteInputAction,
        #[serde(default)]
        delta_x: i32,
        #[serde(default)]
        delta_y: i32,
        #[serde(default)]
        button: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    #[serde(rename = "calls.control")]
    CallsControl {
        device_id: DeviceId,
        action: handover_core::CallAction,
        address: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_generation: Option<u64>,
    },
    #[serde(rename = "native.call")]
    NativeCall {
        id: String,
        action: String,
        address: Option<String>,
    },
    #[serde(rename = "notifications.list")]
    NotificationsList,
    #[serde(rename = "notification.send")]
    NotificationSend {
        device_id: DeviceId,
        app: String,
        title: String,
        body: String,
    },
    #[serde(rename = "clipboard.send")]
    ClipboardSend {
        device_id: DeviceId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        html: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
    },
    #[serde(rename = "clipboard.send_current")]
    ClipboardSendCurrent { device_id: DeviceId },
    #[serde(rename = "clipboard.mirror")]
    ClipboardMirror { enable: bool },
    #[serde(rename = "clipboard.mirror_status")]
    ClipboardMirrorStatus,
    #[serde(rename = "clipboard.history_list")]
    ClipboardHistoryList,
    #[serde(rename = "clipboard.history_pin")]
    ClipboardHistoryPin { id: u64, pinned: bool },
    #[serde(rename = "clipboard.history_save")]
    ClipboardHistorySave { text: String },
    #[serde(rename = "clipboard.history_copy")]
    ClipboardHistoryCopy { id: u64 },
    #[serde(rename = "clipboard.history_clear")]
    ClipboardHistoryClear { include_pinned: bool },
    #[serde(rename = "contacts.list")]
    ContactsList,
    #[serde(rename = "contacts.sync")]
    ContactsSync { device_id: DeviceId },
    #[serde(rename = "calls.list")]
    CallsList,
    #[serde(rename = "calls.audio")]
    CallsAudio,
    #[serde(rename = "media.list")]
    MediaList,
    #[serde(rename = "subscribe")]
    Subscribe {
        shares: bool,
        media: bool,
        messages: bool,
    },
    #[serde(rename = "notification.dismiss")]
    NotificationDismiss { notification_id: NotificationId },
    #[serde(rename = "notification.action")]
    NotificationInvokeAction {
        notification_id: NotificationId,
        action_id: String,
    },
    #[serde(rename = "notification.reply")]
    NotificationReply {
        notification_id: NotificationId,
        text: String,
    },
    #[serde(rename = "share.url")]
    ShareUrl { device_id: DeviceId, url: String },
    #[serde(rename = "share.file")]
    ShareFile {
        device_id: DeviceId,
        file_url: String,
    },
    #[serde(rename = "share.cancel")]
    ShareCancel {
        device_id: DeviceId,
        transfer_id: String,
    },
    #[serde(rename = "media.control")]
    MediaControl {
        #[serde(flatten)]
        command: MediaCommand,
    },
    #[serde(rename = "messages.accounts")]
    MessagesAccounts,
    #[serde(rename = "messages.conversations")]
    MessagesConversations { account_id: MessagingAccountId },
    #[serde(rename = "messages.archive_settings")]
    MessagesArchiveSettings {
        #[serde(default)]
        limit_mib: Option<u32>,
    },
    #[serde(rename = "messages.history")]
    MessagesHistory {
        conversation_id: ConversationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
    },
    #[serde(rename = "messages.outgoing")]
    MessagesOutgoing,
    #[serde(rename = "messages.search")]
    MessagesSearch {
        query: String,
        account_id: Option<MessagingAccountId>,
        #[serde(default)]
        offset: u32,
    },
    #[serde(rename = "messages.search_conversation")]
    MessagesSearchConversation {
        conversation_id: ConversationId,
        query: String,
        #[serde(default)]
        offset: u32,
    },
    #[serde(rename = "messages.media")]
    MessagesMedia {
        conversation_id: ConversationId,
        #[serde(default)]
        offset: u32,
    },
    #[serde(rename = "messages.previews")]
    MessagesPreviews {
        conversation_ids: Vec<ConversationId>,
    },
    #[serde(rename = "messages.context")]
    MessagesContext {
        message_id: MessageId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refresh: bool,
    },
    #[serde(rename = "messages.conversation_settings")]
    MessagesConversationSettings,
    #[serde(rename = "messages.save_conversation_settings")]
    MessagesSaveConversationSettings {
        settings: handover_core::ConversationSettings,
    },
    #[serde(rename = "messages.workspace")]
    MessagesWorkspace,
    #[serde(rename = "messages.select")]
    MessagesSelect {
        location: Option<handover_core::MessagingLocation>,
    },
    #[serde(rename = "messages.draft")]
    MessagesDraft { conversation_id: ConversationId },
    #[serde(rename = "messages.save_draft")]
    MessagesSaveDraft { draft: handover_core::MessageDraft },
    #[serde(rename = "messages.submit_draft")]
    MessagesSubmitDraft { draft: handover_core::MessageDraft },
    #[serde(rename = "messages.resolve_draft_send")]
    MessagesResolveDraftSend { draft: handover_core::MessageDraft },
    #[serde(rename = "messages.attachment_draft")]
    MessagesAttachmentDraft { conversation_id: ConversationId },
    #[serde(rename = "messages.save_attachment_draft")]
    MessagesSaveAttachmentDraft {
        conversation_id: ConversationId,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        queued_files: Vec<handover_core::messaging::AttachmentDraftSource>,
        file_url: Option<String>,
        mime: Option<String>,
        revision: u64,
    },
    #[serde(rename = "messages.attachment_send")]
    MessagesAttachmentSend {
        conversation_id: ConversationId,
        operation_id: String,
        caption: String,
        revision: u64,
        #[serde(default)]
        resolve: bool,
    },
    #[serde(rename = "messages.typing_states")]
    MessagesTypingStates,
    #[serde(rename = "messages.read_states")]
    MessagesReadStates,
    #[serde(rename = "messages.send")]
    MessagesSend {
        conversation_id: ConversationId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageId>,
    },
    #[serde(rename = "messages.send_file")]
    MessagesSendFile {
        conversation_id: ConversationId,
        file_url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    #[serde(rename = "messages.send_files")]
    MessagesSendFiles {
        conversation_id: ConversationId,
        file_urls: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    #[serde(rename = "messages.react")]
    MessagesReact {
        message_id: MessageId,
        emoji: String,
    },
    #[serde(rename = "messages.unreact")]
    MessagesUnreact {
        message_id: MessageId,
        emoji: String,
    },
    #[serde(rename = "messages.read")]
    MessagesRead {
        conversation_id: ConversationId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<MessageId>,
    },
    #[serde(rename = "messages.typing")]
    MessagesTyping { conversation_id: ConversationId },
    #[serde(rename = "messages.delete")]
    MessagesDelete { message_id: MessageId },
    #[serde(rename = "messages.open")]
    MessagesOpen {
        account_id: MessagingAccountId,
        addresses: Vec<String>,
    },
    #[serde(rename = "messages.login")]
    MessagesLogin {
        account_id: MessagingAccountId,
        bundle_b64: String,
    },
    #[serde(rename = "messages.logout")]
    MessagesLogout { account_id: MessagingAccountId },
    #[serde(rename = "messages.sync")]
    MessagesSync { account_id: MessagingAccountId },
    #[serde(rename = "messages.setup.begin")]
    MessagesSetupBegin,
    #[serde(rename = "messages.setup.end")]
    MessagesSetupEnd { lease: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ServerMessage {
    pub protocol: u32,
    #[serde(flatten)]
    pub payload: ServerPayload,
}

impl ServerMessage {
    pub fn new(payload: ServerPayload) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            payload,
        }
    }

    pub fn from_device_event(event: DeviceEvent) -> Self {
        let payload = match event {
            DeviceEvent::Added(device) => ServerPayload::DeviceAdded { device },
            DeviceEvent::Updated(device) => ServerPayload::DeviceUpdated { device },
            DeviceEvent::Removed(device_id) => ServerPayload::DeviceRemoved { device_id },
        };
        Self::new(payload)
    }

    pub fn from_notification_event(event: NotificationEvent) -> Self {
        let payload = match event {
            NotificationEvent::Added(notification) => {
                ServerPayload::NotificationAdded { notification }
            }
            NotificationEvent::Updated(notification) => {
                ServerPayload::NotificationUpdated { notification }
            }
            NotificationEvent::Removed(notification_id) => {
                ServerPayload::NotificationRemoved { notification_id }
            }
        };
        Self::new(payload)
    }

    pub fn from_media_event(event: MediaEvent) -> Self {
        let payload = match event {
            MediaEvent::Added(media_session) => ServerPayload::MediaAdded { media_session },
            MediaEvent::Updated(media_session) => ServerPayload::MediaUpdated { media_session },
            MediaEvent::Removed(media_session_id) => {
                ServerPayload::MediaRemoved { media_session_id }
            }
        };
        Self::new(payload)
    }

    pub fn from_call_event(event: CallEvent) -> Self {
        Self::new(match event {
            CallEvent::Updated(call) => ServerPayload::CallUpdated { call },
            CallEvent::Removed(device_id) => ServerPayload::CallRemoved { device_id },
        })
    }

    pub fn from_messaging_event(event: MessagingEvent) -> Self {
        let payload = match event {
            MessagingEvent::Account(event) => match event {
                handover_core::MessagingAccountEvent::Added(account) => {
                    ServerPayload::AccountAdded { account }
                }
                handover_core::MessagingAccountEvent::Updated(account) => {
                    ServerPayload::AccountUpdated { account }
                }
                handover_core::MessagingAccountEvent::Removed(account_id) => {
                    ServerPayload::AccountRemoved { account_id }
                }
            },
            MessagingEvent::Conversation(event) => match event {
                handover_core::ConversationEvent::Added(conversation) => {
                    ServerPayload::ConversationAdded { conversation }
                }
                handover_core::ConversationEvent::Updated(conversation) => {
                    ServerPayload::ConversationUpdated { conversation }
                }
                handover_core::ConversationEvent::Removed(conversation_id) => {
                    ServerPayload::ConversationRemoved { conversation_id }
                }
            },
            MessagingEvent::Message(event) => match event {
                handover_core::MessageEvent::Added(message) => {
                    ServerPayload::MessageAdded { message }
                }
                handover_core::MessageEvent::Updated(message) => {
                    ServerPayload::MessageUpdated { message }
                }
                handover_core::MessageEvent::Removed(message_id) => {
                    ServerPayload::MessageRemoved { message_id }
                }
            },
            MessagingEvent::Status(update) => ServerPayload::MessageStatus { update },
            MessagingEvent::ConversationSettings(settings) => {
                ServerPayload::ConversationSettingsUpdated { settings }
            }
            MessagingEvent::Outgoing(operation) => ServerPayload::OutgoingOperation { operation },
            MessagingEvent::OutgoingRemoved(operation_id) => {
                ServerPayload::OutgoingOperationRemoved { operation_id }
            }
            MessagingEvent::Typing(state) => ServerPayload::Typing { state },
            MessagingEvent::Read(state) => ServerPayload::ReadState { state },
            MessagingEvent::Pairing(prompt) => ServerPayload::Pairing {
                account_id: prompt.account_id,
                prompt: prompt.prompt,
            },
        };
        Self::new(payload)
    }

    pub fn protocol_error(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::correlated_error(code, message, None)
    }

    /// An error that names the conversation the failed command addressed.
    /// Clients use this to recover one conversation without stopping others.
    pub fn conversation_error(
        code: ErrorCode,
        message: impl Into<String>,
        conversation_id: ConversationId,
    ) -> Self {
        Self::correlated_error(code, message, Some(conversation_id))
    }

    fn correlated_error(
        code: ErrorCode,
        message: impl Into<String>,
        conversation_id: Option<ConversationId>,
    ) -> Self {
        Self::new(ServerPayload::Error {
            code,
            message: message.into(),
            conversation_id,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerPayload {
    PairingChanged,
    RemoteDesktopSession {
        session: handover_core::RemoteDesktopSession,
    },
    RemoteDesktopSessions {
        sessions: Vec<handover_core::RemoteDesktopSession>,
    },
    FilesystemQueued {
        request_id: String,
    },
    DeviceVolumes {
        states: Vec<handover_core::DeviceVolumeState>,
    },
    DeviceVolume {
        state: handover_core::DeviceVolumeState,
    },
    DeviceVolumeQueued {
        request_id: String,
    },
    DeviceVolumeResult {
        result: handover_core::DeviceVolumeResult,
    },
    CallAudioControls {
        controls: handover_core::CallAudioControls,
    },

    FileDownload {
        download: handover_core::FileDownload,
    },
    TransferActivity {
        activities: Vec<handover_core::TransferActivity>,
    },
    TransferActivityChunk {
        activities: Vec<handover_core::TransferActivity>,
        done: bool,
    },
    AudioControls {
        snapshot: handover_core::AudioControlsSnapshot,
    },
    AudioControlsUpdated {
        snapshot: handover_core::AudioControlsSnapshot,
    },
    AudioStreams {
        streams: Vec<handover_core::AudioStreamStatus>,
    },
    AudioStreamUpdated {
        status: handover_core::AudioStreamStatus,
    },
    Hello {
        supported_protocols: Vec<u32>,
    },
    Devices {
        devices: Vec<Device>,
    },
    NativePeers {
        peers: Vec<NativePeer>,
    },
    NativePending {
        pending: Vec<NativePendingPeer>,
    },
    NativePairingInfo {
        info: Option<NativePairingInfo>,
    },
    NativeAccepted,
    Filesystem {
        result: handover_core::FilesystemResult,
    },
    CallQueued {
        request_id: String,
    },
    Notifications {
        notifications: Vec<Notification>,
    },
    NotificationsChunk {
        notifications: Vec<Notification>,
        done: bool,
    },
    Contacts {
        contacts: Vec<handover_core::Contact>,
    },
    ContactsChunk {
        contacts: Vec<handover_core::Contact>,
        done: bool,
    },
    ContactsSynced {
        device_id: DeviceId,
        count: usize,
    },
    ContactsRemoved {
        device_id: DeviceId,
    },
    ContactsSyncFailed {
        device_id: DeviceId,
        failure: handover_core::ContactsSyncFailure,
    },
    Calls {
        calls: Vec<CallState>,
    },
    CallAudio {
        status: handover_core::CallAudioStatus,
    },
    Media {
        media_sessions: Vec<MediaSession>,
    },
    MediaChunk {
        media_sessions: Vec<MediaSession>,
        done: bool,
    },
    Subscribed {
        devices: Vec<Device>,
        notifications: Vec<Notification>,
        media_sessions: Vec<MediaSession>,
        calls: Vec<CallState>,
        messaging_accounts: Vec<MessagingAccount>,
        conversations: Vec<Conversation>,
        typing_states: Vec<TypingState>,
        read_states: Vec<ReadState>,
    },
    SubscribedChunk {
        devices: Vec<Device>,
        notifications: Vec<Notification>,
        media_sessions: Vec<MediaSession>,
        calls: Vec<CallState>,
        messaging_accounts: Vec<MessagingAccount>,
        conversations: Vec<Conversation>,
        typing_states: Vec<TypingState>,
        read_states: Vec<ReadState>,
        done: bool,
    },
    Snapshot {
        devices: Vec<Device>,
        notifications: Vec<Notification>,
        media_sessions: Vec<MediaSession>,
        calls: Vec<CallState>,
        messaging_accounts: Vec<MessagingAccount>,
        conversations: Vec<Conversation>,
        typing_states: Vec<TypingState>,
        read_states: Vec<ReadState>,
    },
    SnapshotChunk {
        devices: Vec<Device>,
        notifications: Vec<Notification>,
        media_sessions: Vec<MediaSession>,
        calls: Vec<CallState>,
        messaging_accounts: Vec<MessagingAccount>,
        conversations: Vec<Conversation>,
        typing_states: Vec<TypingState>,
        read_states: Vec<ReadState>,
        done: bool,
    },
    DeviceAdded {
        device: Device,
    },
    DeviceUpdated {
        device: Device,
    },
    DeviceRemoved {
        device_id: DeviceId,
    },
    NotificationAdded {
        notification: Notification,
    },
    NotificationUpdated {
        notification: Notification,
    },
    NotificationRemoved {
        notification_id: NotificationId,
    },
    MediaAdded {
        media_session: MediaSession,
    },
    MediaUpdated {
        media_session: MediaSession,
    },
    MediaRemoved {
        media_session_id: MediaSessionId,
    },
    CallUpdated {
        call: CallState,
    },
    CallRemoved {
        device_id: DeviceId,
    },
    CallCommandResult {
        result: handover_core::CallCommandResult,
    },
    DeviceCommandResult {
        result: handover_core::DeviceCommandResult,
    },
    ShareReceived {
        share: ReceivedShare,
    },
    ShareProgress {
        progress: ShareProgress,
    },
    ShareResult {
        result: ShareResult,
    },
    ShareAccepted {
        device_id: DeviceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transfer_id: Option<String>,
    },
    ShareCancelled {
        cancelled: bool,
    },
    ClipboardMirror {
        enabled: bool,
    },
    ClipboardHistory {
        entries: Vec<ClipboardHistoryEntry>,
    },
    CustomCommands {
        commands: Vec<handover_core::CustomCommandEntry>,
    },
    CustomResult {
        result: handover_core::CustomCommandResult,
    },
    MediaAccepted {
        id: MediaSessionId,
    },
    Accounts {
        accounts: Vec<MessagingAccount>,
    },
    Conversations {
        conversations: Vec<Conversation>,
    },
    ConversationsChunk {
        conversations: Vec<Conversation>,
        done: bool,
    },
    ConversationSettings {
        settings: Vec<handover_core::ConversationSettings>,
    },
    ConversationSettingsUpdated {
        settings: handover_core::ConversationSettings,
    },
    ArchiveSettings {
        limit_mib: u32,
        used_bytes: u64,
    },
    MessageSearch {
        hits: Vec<handover_core::MessageSearchHit>,
        has_more: bool,
    },
    MessageMedia {
        conversation_id: ConversationId,
        messages: Vec<Message>,
        has_more: bool,
        done: bool,
    },
    MessagePreviews {
        messages: Vec<Message>,
        done: bool,
    },
    MessageContext {
        conversation_id: ConversationId,
        messages: Vec<Message>,
        done: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor_next: Option<String>,
    },
    MessagingWorkspace {
        workspace: handover_core::MessagingWorkspace,
    },
    MessageDraft {
        draft: handover_core::MessageDraft,
    },
    MessageAttachmentDraft {
        draft: handover_core::MessageAttachmentDraft,
    },
    History {
        conversation_id: ConversationId,
        messages: Vec<Message>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor_next: Option<String>,
    },
    OutgoingOperations {
        operations: Vec<OutgoingOperation>,
        done: bool,
    },
    TypingStates {
        states: Vec<TypingState>,
    },
    ReadStates {
        states: Vec<ReadState>,
    },
    AccountAdded {
        account: MessagingAccount,
    },
    AccountUpdated {
        account: MessagingAccount,
    },
    AccountRemoved {
        account_id: MessagingAccountId,
    },
    ConversationAdded {
        conversation: Conversation,
    },
    ConversationUpdated {
        conversation: Conversation,
    },
    ConversationRemoved {
        conversation_id: ConversationId,
    },
    MessageAdded {
        message: Message,
    },
    MessageUpdated {
        message: Message,
    },
    MessageRemoved {
        message_id: MessageId,
    },
    MessageStatus {
        update: MessageStatusUpdate,
    },
    OutgoingOperation {
        operation: OutgoingOperation,
    },
    OutgoingOperationRemoved {
        operation_id: String,
    },
    Typing {
        state: TypingState,
    },
    ReadState {
        state: ReadState,
    },
    Pairing {
        account_id: MessagingAccountId,
        prompt: String,
    },
    MessageAccepted {
        request_id: String,
    },
    ConversationAccepted {
        conversation_id: ConversationId,
    },
    AccountAccepted {
        account_id: MessagingAccountId,
    },
    MessagingSetupPaused {
        lease: String,
        expires_after_seconds: u32,
    },
    MessagingSetupResumed,
    CommandCompleted {
        notification_id: NotificationId,
    },
    Error {
        code: ErrorCode,
        message: String,
        /// Conversation the failed command addressed, when the command had one.
        /// Absent errors are not conversation-scoped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_id: Option<ConversationId>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ClipboardHistoryEntry {
    pub id: u64,
    pub text: String,
    pub pinned: bool,
    pub created_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NativePeer {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NativePairingInfo {
    pub fingerprint: String,
    pub endpoints: Vec<String>,
    pub channel: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NativePendingPeer {
    pub id: String,
    pub name: String,
    pub code: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    SendOutcomeUnknown,
    MalformedRequest,
    UnsupportedProtocol,
    NotificationNotFound,
    InvalidNotificationCommand,
    BackendUnavailable,
    BackendRejected,
    UnknownDevice,
    DeviceDisconnected,
    DeviceNotPaired,
    UnsupportedCapability,
    InvalidResource,
    ResourceNotFound,
    MediaSessionNotFound,
    InvalidMediaCommand,
    MessagingUnavailable,
    UnknownMessagingAccount,
    UnknownConversation,
    UnknownMessage,
    UnsupportedMessagingCapability,
    InvalidMessagingCommand,
    HistoryUnavailable,
    CredentialRejected,
    DraftConflict,
}

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("XDG_RUNTIME_DIR is not set")]
    MissingRuntimeDirectory,
    #[error("XDG_RUNTIME_DIR must be an absolute path: {0}")]
    RelativeRuntimeDirectory(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(JsonPositionError),
    #[error("IPC message exceeded {MAX_LINE_BYTES} bytes")]
    LineTooLong,
    #[error("IPC collection snapshot exceeded its byte or chunk limit")]
    SnapshotTooLarge,
    #[error("IPC write timed out")]
    WriteTimeout,
    #[error("daemon closed the connection")]
    ConnectionClosed,
    #[error("unexpected daemon response: {0}")]
    UnexpectedResponse(String),
    #[error("daemon rejected the request ({code:?}): {message}")]
    Server {
        code: ErrorCode,
        message: String,
        conversation_id: Option<ConversationId>,
    },
}

/// Parser location without the rejected value, which may be private content.
#[derive(Debug, Error)]
#[error("invalid JSON at line {line}, column {column}")]
pub struct JsonPositionError {
    pub line: usize,
    pub column: usize,
}

impl From<serde_json::Error> for IpcError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(JsonPositionError {
            line: error.line(),
            column: error.column(),
        })
    }
}

pub fn runtime_directory() -> Result<PathBuf, IpcError> {
    let directory = env::var_os("XDG_RUNTIME_DIR").ok_or(IpcError::MissingRuntimeDirectory)?;
    let directory = PathBuf::from(directory);
    if !directory.is_absolute() {
        return Err(IpcError::RelativeRuntimeDirectory(directory));
    }
    Ok(directory.join(if handover_core::channel::is_dev() {
        "handover-dev"
    } else {
        SOCKET_DIRECTORY
    }))
}

pub fn socket_path() -> Result<PathBuf, IpcError> {
    Ok(runtime_directory()?.join(SOCKET_NAME))
}

pub async fn read_json_line<R, T>(reader: &mut R) -> Result<Option<T>, IpcError>
where
    R: AsyncBufRead + Unpin,
    T: DeserializeOwned,
{
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            break;
        }

        let newline = available.iter().position(|byte| *byte == b'\n');
        let consumed = newline.map_or(available.len(), |position| position + 1);
        let content_length = newline.unwrap_or(available.len());
        if line.len() + content_length > MAX_LINE_BYTES {
            return Err(IpcError::LineTooLong);
        }
        line.extend_from_slice(&available[..content_length]);
        reader.consume(consumed);
        if newline.is_some() {
            break;
        }
    }

    Ok(Some(serde_json::from_slice(&line)?))
}

pub async fn write_json_line<W, T>(writer: &mut W, value: &T) -> Result<(), IpcError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let encoded = serde_json::to_vec(value)?;
    if encoded.len() + 1 > MAX_LINE_BYTES {
        return Err(IpcError::LineTooLong);
    }
    tokio::time::timeout(WRITE_TIMEOUT, async {
        writer.write_all(&encoded).await?;
        writer.write_all(b"\n").await?;
        writer.flush().await
    })
    .await
    .map_err(|_| IpcError::WriteTimeout)??;
    Ok(())
}

const WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

pub struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Client {
    pub async fn connect() -> Result<Self, IpcError> {
        Self::connect_to(socket_path()?).await
    }

    pub async fn connect_to(path: PathBuf) -> Result<Self, IpcError> {
        let stream = UnixStream::connect(path).await?;
        let (reader, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(reader),
            writer,
        })
    }

    pub async fn hello(&mut self) -> Result<Vec<u32>, IpcError> {
        self.send(Method::Hello).await?;
        match self.receive().await?.payload {
            ServerPayload::Hello {
                supported_protocols,
            } => Ok(supported_protocols),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn rename_device(
        &mut self,
        device_id: DeviceId,
        name: String,
    ) -> Result<Device, IpcError> {
        self.send(Method::DeviceRename { device_id, name }).await?;
        match self.receive().await?.payload {
            ServerPayload::DeviceUpdated { device } => Ok(device),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn transfer_activity(
        &mut self,
    ) -> Result<Vec<handover_core::TransferActivity>, IpcError> {
        self.send(Method::TransfersList).await?;
        let values = self
            .collect_list(|payload| match payload {
                ServerPayload::TransferActivity { activities } => Some((activities, true)),
                ServerPayload::TransferActivityChunk { activities, done } => {
                    Some((activities, done))
                }
                _ => None,
            })
            .await?;
        if values.len() > 128 {
            return Err(IpcError::SnapshotTooLarge);
        }
        Ok(values)
    }

    pub async fn download_file(
        &mut self,
        device_id: DeviceId,
        path: String,
    ) -> Result<handover_core::FileDownload, IpcError> {
        self.download_resource(device_id, path, handover_core::FileDownloadKind::File)
            .await
    }

    pub async fn download_resource(
        &mut self,
        device_id: DeviceId,
        path: String,
        kind: handover_core::FileDownloadKind,
    ) -> Result<handover_core::FileDownload, IpcError> {
        self.send(Method::FileDownload {
            device_id,
            path,
            kind,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::FileDownload { download } => Ok(download),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn filesystem_page(
        &mut self,
        device_id: DeviceId,
        path: String,
        cursor: Option<String>,
    ) -> Result<String, IpcError> {
        self.send(Method::FileList {
            device_id,
            path,
            cursor,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::FilesystemQueued { request_id } => Ok(request_id),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn control_download(
        &mut self,
        device_id: DeviceId,
        transfer_id: String,
        control: handover_core::DownloadControl,
    ) -> Result<handover_core::FileDownload, IpcError> {
        self.send(Method::FileDownloadControl {
            device_id,
            transfer_id,
            control,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::FileDownload { download } => Ok(download),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn device_volumes(
        &mut self,
    ) -> Result<Vec<handover_core::DeviceVolumeState>, IpcError> {
        self.send(Method::DeviceVolumes).await?;
        match self.receive().await?.payload {
            ServerPayload::DeviceVolumes { states } => Ok(states),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn refresh_device_volume(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::DeviceVolumeRefresh { device_id })
            .await
    }
    pub async fn set_device_volume(
        &mut self,
        device_id: DeviceId,
        kind: handover_core::VolumeKind,
        level: u32,
    ) -> Result<String, IpcError> {
        self.send(Method::DeviceVolumeSet {
            device_id,
            kind,
            level,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::DeviceVolumeQueued { request_id } => Ok(request_id),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn call_audio_controls(
        &mut self,
    ) -> Result<handover_core::CallAudioControls, IpcError> {
        self.send(Method::CallAudioControls).await?;
        match self.receive().await?.payload {
            ServerPayload::CallAudioControls { controls } => Ok(controls),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn configure_call_audio(
        &mut self,
        expected_revision: u64,
        selection: Option<handover_core::CallAudioSelection>,
    ) -> Result<handover_core::CallAudioControls, IpcError> {
        self.send(Method::CallAudioConfigure {
            expected_revision,
            selection,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::CallAudioControls { controls } => Ok(controls),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn devices(&mut self) -> Result<Vec<Device>, IpcError> {
        self.send(Method::DevicesList).await?;
        match self.receive().await?.payload {
            ServerPayload::Devices { devices } => Ok(devices),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn native_pairing_info(&mut self) -> Result<Option<NativePairingInfo>, IpcError> {
        self.send(Method::NativePairingInfo).await?;
        match self.receive().await?.payload {
            ServerPayload::NativePairingInfo { info } => Ok(info),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn native_peers(&mut self) -> Result<Vec<NativePeer>, IpcError> {
        self.send(Method::NativePeers).await?;
        match self.receive().await?.payload {
            ServerPayload::NativePeers { peers } => Ok(peers),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn native_pending(&mut self) -> Result<Vec<NativePendingPeer>, IpcError> {
        self.send(Method::NativePending).await?;
        match self.receive().await?.payload {
            ServerPayload::NativePending { pending } => Ok(pending),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn native_pair(&mut self, id: String, code: String) -> Result<(), IpcError> {
        self.send(Method::NativePair { id, code }).await?;
        match self.receive().await?.payload {
            ServerPayload::NativeAccepted | ServerPayload::CallQueued { .. } => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn native_unpair(&mut self, id: String) -> Result<(), IpcError> {
        self.request_accepted(Method::NativeUnpair { id }).await
    }

    pub async fn device_ping(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::DevicePing { device_id })
            .await
    }

    pub async fn device_ring(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::DeviceRing { device_id })
            .await
    }

    pub async fn device_lock(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::DeviceLock { device_id })
            .await
    }

    pub async fn device_keep_awake(
        &mut self,
        device_id: DeviceId,
        inhibit: bool,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::DeviceKeepAwake { device_id, inhibit })
            .await
    }

    pub async fn device_tethering(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::DeviceTethering { device_id })
            .await
    }

    #[deprecated(note = "use Client::device_ping with a DeviceId")]
    pub async fn native_ping(&mut self, id: String) -> Result<(), IpcError> {
        self.request_accepted(Method::NativePing { id }).await
    }

    #[deprecated(note = "use Client::device_ring with a DeviceId")]
    pub async fn native_ring(&mut self, id: String) -> Result<(), IpcError> {
        self.request_accepted(Method::NativeRing { id }).await
    }

    #[deprecated(note = "use Client::device_lock with a DeviceId")]
    pub async fn native_lock(&mut self, id: String) -> Result<(), IpcError> {
        self.request_accepted(Method::NativeLock { id }).await
    }

    #[deprecated(note = "use Client::device_keep_awake with a DeviceId")]
    pub async fn native_keep_awake(&mut self, id: String, inhibit: bool) -> Result<(), IpcError> {
        self.request_accepted(Method::NativeKeepAwake { id, inhibit })
            .await
    }

    pub async fn audio_streams(
        &mut self,
    ) -> Result<Vec<handover_core::AudioStreamStatus>, IpcError> {
        self.send(Method::AudioList).await?;
        match self.receive().await?.payload {
            ServerPayload::AudioStreams { streams } => Ok(streams),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn remote_desktop_sessions(
        &mut self,
    ) -> Result<Vec<handover_core::RemoteDesktopSession>, IpcError> {
        self.send(Method::RemoteDesktopSessions).await?;
        match self.receive().await?.payload {
            ServerPayload::RemoteDesktopSessions { sessions } => Ok(sessions),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn view_phone_screen(
        &mut self,
        device_id: DeviceId,
    ) -> Result<handover_core::RemoteDesktopSession, IpcError> {
        self.send(Method::RemoteDesktopViewPhone { device_id })
            .await?;
        match self.receive().await?.payload {
            ServerPayload::RemoteDesktopSession { session } => Ok(session),
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn stop_remote_desktop(
        &mut self,
        device_id: DeviceId,
        session_id: String,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::RemoteDesktopStop {
            device_id,
            session_id,
        })
        .await
    }

    pub async fn audio_controls(
        &mut self,
    ) -> Result<handover_core::AudioControlsSnapshot, IpcError> {
        self.send(Method::AudioControls).await?;
        match self.receive().await?.payload {
            ServerPayload::AudioControls { snapshot } => Ok(snapshot),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn audio_configure(
        &mut self,
        change: handover_core::AudioRoutingChange,
    ) -> Result<handover_core::AudioControlsSnapshot, IpcError> {
        self.send(Method::AudioConfigure { change }).await?;
        match self.receive().await?.payload {
            ServerPayload::AudioControls { snapshot } => Ok(snapshot),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn audio_profile(
        &mut self,
        device_id: DeviceId,
        profile: handover_core::AudioProfile,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::AudioProfile { device_id, profile })
            .await
    }

    pub async fn set_audio_stream(
        &mut self,
        device_id: DeviceId,
        enable: bool,
    ) -> Result<(), IpcError> {
        self.request_accepted(if enable {
            Method::AudioStart { device_id }
        } else {
            Method::AudioStop { device_id }
        })
        .await
    }

    #[deprecated(note = "use Client::device_tethering with a DeviceId")]
    pub async fn native_tethering(&mut self, id: String) -> Result<(), IpcError> {
        self.request_accepted(Method::NativeTethering { id }).await
    }

    #[deprecated(note = "use Client::filesystem_page with a DeviceId")]
    pub async fn native_filesystem_list(
        &mut self,
        id: String,
        path: String,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::NativeFilesystemList { id, path })
            .await
    }

    /// Force the desktop idle inhibitor on (`true`), off (`false`), or back
    /// to the automatic policy (`None`).
    pub async fn set_screensaver(&mut self, inhibit: Option<bool>) -> Result<(), IpcError> {
        self.request_accepted(match inhibit {
            Some(true) => Method::ScreensaverInhibit,
            Some(false) => Method::ScreensaverRelease,
            None => Method::ScreensaverFollow,
        })
        .await
    }

    pub async fn set_clipboard_mirror(&mut self, enable: bool) -> Result<(), IpcError> {
        self.request_accepted(Method::ClipboardMirror { enable })
            .await
    }

    pub async fn clipboard_mirror_status(&mut self) -> Result<bool, IpcError> {
        self.send(Method::ClipboardMirrorStatus).await?;
        match self.receive().await?.payload {
            ServerPayload::ClipboardMirror { enabled } => Ok(enabled),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn clipboard_history(&mut self) -> Result<Vec<ClipboardHistoryEntry>, IpcError> {
        self.send(Method::ClipboardHistoryList).await?;
        match self.receive().await?.payload {
            ServerPayload::ClipboardHistory { entries } => Ok(entries),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn set_clipboard_history_pin(
        &mut self,
        id: u64,
        pinned: bool,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::ClipboardHistoryPin { id, pinned })
            .await
    }

    pub async fn save_clipboard_history(&mut self, text: String) -> Result<(), IpcError> {
        self.request_accepted(Method::ClipboardHistorySave { text })
            .await
    }

    pub async fn copy_clipboard_history(&mut self, id: u64) -> Result<(), IpcError> {
        self.request_accepted(Method::ClipboardHistoryCopy { id })
            .await
    }

    pub async fn clear_clipboard_history(&mut self, include_pinned: bool) -> Result<(), IpcError> {
        self.request_accepted(Method::ClipboardHistoryClear { include_pinned })
            .await
    }

    pub async fn call_control(
        &mut self,
        device_id: DeviceId,
        action: handover_core::CallAction,
        address: Option<String>,
    ) -> Result<(), IpcError> {
        self.call_control_observed(device_id, action, address, None)
            .await
    }

    /// Bind a control to the call state the user actually saw. Legacy clients
    /// can omit the generation; new clients should carry the observed value.
    pub async fn call_control_observed(
        &mut self,
        device_id: DeviceId,
        action: handover_core::CallAction,
        address: Option<String>,
        expected_generation: Option<u64>,
    ) -> Result<(), IpcError> {
        self.send(Method::CallsControl {
            device_id,
            action,
            address,
            expected_generation,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::CallQueued { .. } => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    /// Current normalized call states. Absence of a device means no call
    /// state is attested, not that the phone is idle.
    pub async fn call_audio_status(&mut self) -> Result<handover_core::CallAudioStatus, IpcError> {
        self.send(Method::CallsAudio).await?;
        match self.receive().await?.payload {
            ServerPayload::CallAudio { status } => Ok(status),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn remote_input(
        &mut self,
        command: handover_core::RemoteInputCommand,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::RemoteInputSend {
            device_id: command.device_id,
            action: command.action,
            delta_x: command.delta_x,
            delta_y: command.delta_y,
            button: command.button,
            text: command.text,
        })
        .await
    }

    pub async fn calls(&mut self) -> Result<Vec<CallState>, IpcError> {
        self.send(Method::CallsList).await?;
        match self.receive().await?.payload {
            ServerPayload::Calls { calls } => Ok(calls),
            payload => Err(unexpected(payload)),
        }
    }

    #[deprecated(note = "use Client::call_control with a DeviceId")]
    pub async fn native_call(
        &mut self,
        id: String,
        action: String,
        address: Option<String>,
    ) -> Result<(), IpcError> {
        self.send(Method::NativeCall {
            id,
            action,
            address,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::CallQueued { .. } => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn notifications(&mut self) -> Result<Vec<Notification>, IpcError> {
        self.send(Method::NotificationsList).await?;
        self.collect_list(|payload| match payload {
            ServerPayload::Notifications { notifications } => Some((notifications, true)),
            ServerPayload::NotificationsChunk {
                notifications,
                done,
            } => Some((notifications, done)),
            _ => None,
        })
        .await
    }

    pub async fn contacts(&mut self) -> Result<Vec<handover_core::Contact>, IpcError> {
        self.send(Method::ContactsList).await?;
        self.collect_list(|payload| match payload {
            ServerPayload::Contacts { contacts } => Some((contacts, true)),
            ServerPayload::ContactsChunk { contacts, done } => Some((contacts, done)),
            _ => None,
        })
        .await
    }

    pub async fn sync_contacts(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::ContactsSync { device_id })
            .await
    }

    pub async fn send_notification(
        &mut self,
        device_id: DeviceId,
        app: String,
        title: String,
        body: String,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::NotificationSend {
            device_id,
            app,
            title,
            body,
        })
        .await
    }

    pub async fn send_clipboard(
        &mut self,
        device_id: DeviceId,
        text: String,
    ) -> Result<(), IpcError> {
        self.send_clipboard_rich(device_id, text, None, None).await
    }

    pub async fn send_clipboard_rich(
        &mut self,
        device_id: DeviceId,
        text: String,
        html: Option<String>,
        uri: Option<String>,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::ClipboardSend {
            device_id,
            text,
            html,
            uri,
        })
        .await
    }

    pub async fn send_current_clipboard(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::ClipboardSendCurrent { device_id })
            .await
    }

    pub async fn media_sessions(&mut self) -> Result<Vec<MediaSession>, IpcError> {
        self.send(Method::MediaList).await?;
        self.collect_list(|payload| match payload {
            ServerPayload::Media { media_sessions } => Some((media_sessions, true)),
            ServerPayload::MediaChunk {
                media_sessions,
                done,
            } => Some((media_sessions, done)),
            _ => None,
        })
        .await
    }

    pub async fn media_command(&mut self, command: MediaCommand) -> Result<(), IpcError> {
        let id = command.id().clone();
        self.send(Method::MediaControl { command }).await?;
        match self.receive().await?.payload {
            ServerPayload::MediaAccepted { id: accepted } if accepted == id => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn dismiss_notification(
        &mut self,
        notification_id: NotificationId,
    ) -> Result<(), IpcError> {
        self.send(Method::NotificationDismiss {
            notification_id: notification_id.clone(),
        })
        .await?;
        self.expect_command_completed(notification_id).await
    }

    pub async fn invoke_notification_action(
        &mut self,
        notification_id: NotificationId,
        action_id: String,
    ) -> Result<(), IpcError> {
        self.send(Method::NotificationInvokeAction {
            notification_id: notification_id.clone(),
            action_id,
        })
        .await?;
        self.expect_command_completed(notification_id).await
    }

    pub async fn reply_to_notification(
        &mut self,
        notification_id: NotificationId,
        text: String,
    ) -> Result<(), IpcError> {
        self.send(Method::NotificationReply {
            notification_id: notification_id.clone(),
            text,
        })
        .await?;
        self.expect_command_completed(notification_id).await
    }

    pub async fn send_url(&mut self, device_id: DeviceId, url: String) -> Result<(), IpcError> {
        self.send_url_tracked(device_id, url).await.map(|_| ())
    }

    pub async fn send_url_tracked(
        &mut self,
        device_id: DeviceId,
        url: String,
    ) -> Result<Option<String>, IpcError> {
        self.send(Method::ShareUrl {
            device_id: device_id.clone(),
            url,
        })
        .await?;
        self.expect_share_accepted(device_id).await
    }

    pub async fn send_file_url(
        &mut self,
        device_id: DeviceId,
        file_url: String,
    ) -> Result<(), IpcError> {
        self.send_file_url_tracked(device_id, file_url)
            .await
            .map(|_| ())
    }

    pub async fn send_file_url_tracked(
        &mut self,
        device_id: DeviceId,
        file_url: String,
    ) -> Result<Option<String>, IpcError> {
        self.send(Method::ShareFile {
            device_id: device_id.clone(),
            file_url,
        })
        .await?;
        self.expect_share_accepted(device_id).await
    }

    async fn expect_share_accepted(
        &mut self,
        device_id: DeviceId,
    ) -> Result<Option<String>, IpcError> {
        match self.receive().await?.payload {
            ServerPayload::ShareAccepted {
                device_id: accepted,
                transfer_id,
            } if accepted == device_id => Ok(transfer_id),
            payload => Err(unexpected(payload)),
        }
    }

    /// Cancel a queued native share. Returns true when the daemon removed a
    /// queued command; the daemon then broadcasts a rejected share result.
    pub async fn cancel_share(
        &mut self,
        device_id: DeviceId,
        transfer_id: String,
    ) -> Result<bool, IpcError> {
        self.send(Method::ShareCancel {
            device_id,
            transfer_id,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::ShareCancelled { cancelled } => Ok(cancelled),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn custom_commands(
        &mut self,
    ) -> Result<Vec<handover_core::CustomCommandEntry>, IpcError> {
        self.send(Method::CustomCommands).await?;
        match self.receive().await?.payload {
            ServerPayload::CustomCommands { commands } => Ok(commands),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn run_custom(
        &mut self,
        name: String,
    ) -> Result<handover_core::CustomCommandResult, IpcError> {
        self.send(Method::CustomRun { name }).await?;
        match self.receive().await?.payload {
            ServerPayload::CustomResult { result } => Ok(result),
            payload => Err(unexpected(payload)),
        }
    }

    async fn expect_command_completed(
        &mut self,
        notification_id: NotificationId,
    ) -> Result<(), IpcError> {
        match self.receive().await?.payload {
            ServerPayload::CommandCompleted {
                notification_id: completed,
            } if completed == notification_id => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn subscribe_with_audio(self) -> Result<Subscription, IpcError> {
        let mut subscription = self.subscribe().await?;
        write_json_line(
            &mut subscription._writer,
            &Request::new(Method::AudioSubscribe),
        )
        .await?;
        Ok(subscription)
    }

    pub async fn subscribe(self) -> Result<Subscription, IpcError> {
        self.subscribe_to(true, true, true).await
    }

    /// Subscribe to device and notification state without media or message history.
    pub async fn subscribe_notifications(self) -> Result<Subscription, IpcError> {
        self.subscribe_to(false, false, false).await
    }

    /// Subscribe to device, notification, and media state without message history.
    pub async fn subscribe_media(self) -> Result<Subscription, IpcError> {
        self.subscribe_to(false, true, false).await
    }

    /// Device continuity state and share events, without messaging history.
    pub async fn subscribe_control_center(self) -> Result<Subscription, IpcError> {
        self.subscribe_to(true, true, false).await
    }

    /// Add receiver and laptop-audio events to a control-center subscription.
    pub async fn subscribe_control_center_with_audio(self) -> Result<Subscription, IpcError> {
        let mut subscription = self.subscribe_control_center().await?;
        write_json_line(
            &mut subscription._writer,
            &Request::new(Method::AudioSubscribe),
        )
        .await?;
        write_json_line(
            &mut subscription._writer,
            &Request::new(Method::PhoneAudioSubscribe),
        )
        .await?;
        Ok(subscription)
    }

    async fn subscribe_to(
        mut self,
        shares: bool,
        media: bool,
        messages: bool,
    ) -> Result<Subscription, IpcError> {
        self.send(Method::Subscribe {
            shares,
            media,
            messages,
        })
        .await?;
        let mut budget = SnapshotBudget::default();
        let message = self.receive().await?;
        budget.record(&message)?;
        match message.payload {
            ServerPayload::Subscribed {
                devices,
                notifications,
                media_sessions,
                calls,
                messaging_accounts,
                conversations,
                typing_states,
                read_states,
            } => Ok(Subscription {
                devices,
                notifications,
                media_sessions,
                calls,
                messaging_accounts,
                conversations,
                typing_states,
                read_states,
                reader: self.reader,
                _writer: self.writer,
                pending: None,
            }),
            ServerPayload::SubscribedChunk {
                mut devices,
                mut notifications,
                mut media_sessions,
                mut calls,
                mut messaging_accounts,
                mut conversations,
                mut typing_states,
                mut read_states,
                mut done,
            } => {
                while !done {
                    let message = self.receive().await?;
                    budget.record(&message)?;
                    match message.payload {
                        ServerPayload::SubscribedChunk {
                            devices: more_devices,
                            notifications: more_notifications,
                            media_sessions: more_media_sessions,
                            calls: more_calls,
                            messaging_accounts: more_accounts,
                            conversations: more_conversations,
                            typing_states: more_typing,
                            read_states: more_read,
                            done: chunk_done,
                        } => {
                            devices.extend(more_devices);
                            notifications.extend(more_notifications);
                            media_sessions.extend(more_media_sessions);
                            calls.extend(more_calls);
                            messaging_accounts.extend(more_accounts);
                            conversations.extend(more_conversations);
                            typing_states.extend(more_typing);
                            read_states.extend(more_read);
                            done = chunk_done;
                        }
                        payload => return Err(unexpected(payload)),
                    }
                }
                Ok(Subscription {
                    devices,
                    notifications,
                    media_sessions,
                    calls,
                    messaging_accounts,
                    conversations,
                    typing_states,
                    read_states,
                    reader: self.reader,
                    _writer: self.writer,
                    pending: None,
                })
            }
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn messaging_accounts(&mut self) -> Result<Vec<MessagingAccount>, IpcError> {
        self.send(Method::MessagesAccounts).await?;
        match self.receive().await?.payload {
            ServerPayload::Accounts { accounts } => Ok(accounts),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn search_messages(
        &mut self,
        query: String,
        account_id: Option<MessagingAccountId>,
        offset: u32,
    ) -> Result<(Vec<handover_core::MessageSearchHit>, bool), IpcError> {
        self.send(Method::MessagesSearch {
            query,
            account_id,
            offset,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageSearch { hits, has_more } => Ok((hits, has_more)),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn search_conversation_messages(
        &mut self,
        conversation_id: ConversationId,
        query: String,
        offset: u32,
    ) -> Result<(Vec<handover_core::MessageSearchHit>, bool), IpcError> {
        let expected = conversation_id.clone();
        self.send(Method::MessagesSearchConversation {
            conversation_id,
            query,
            offset,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageSearch { hits, has_more } => {
                if hits
                    .iter()
                    .any(|hit| hit.message_id.conversation_id != expected)
                {
                    return Err(IpcError::UnexpectedResponse(
                        "conversation search returned a hit from another conversation".into(),
                    ));
                }
                Ok((hits, has_more))
            }
            payload => Err(unexpected(payload)),
        }
    }

    /// List saved messages with attachments for one conversation.
    pub async fn message_media(
        &mut self,
        conversation_id: ConversationId,
        offset: u32,
    ) -> Result<(Vec<Message>, bool), IpcError> {
        let expected_id = conversation_id.clone();
        self.send(Method::MessagesMedia {
            conversation_id,
            offset,
        })
        .await?;
        let mut has_more = false;
        let messages = self
            .collect_list(|payload| match payload {
                ServerPayload::MessageMedia {
                    conversation_id,
                    messages,
                    has_more: frame_has_more,
                    done,
                } if conversation_id == expected_id => {
                    if done {
                        has_more = frame_has_more;
                    }
                    Some((messages, done))
                }
                _ => None,
            })
            .await?;
        Ok((messages, has_more))
    }

    /// Last saved message per requested conversation. Does not contact a backend.
    pub async fn message_previews(
        &mut self,
        conversation_ids: Vec<ConversationId>,
    ) -> Result<Vec<Message>, IpcError> {
        self.send(Method::MessagesPreviews { conversation_ids })
            .await?;
        self.collect_list(|payload| match payload {
            ServerPayload::MessagePreviews { messages, done } => Some((messages, done)),
            _ => None,
        })
        .await
    }

    pub async fn message_context(
        &mut self,
        message_id: MessageId,
    ) -> Result<Vec<Message>, IpcError> {
        self.message_context_page(message_id)
            .await
            .map(|(messages, _)| messages)
    }

    pub async fn message_context_page(
        &mut self,
        message_id: MessageId,
    ) -> Result<(Vec<Message>, Option<String>), IpcError> {
        self.message_context_page_with_refresh(message_id, false)
            .await
    }

    /// Read fresh message metadata without replacing a conversation window.
    pub async fn refresh_message_context(
        &mut self,
        message_id: MessageId,
    ) -> Result<Vec<Message>, IpcError> {
        self.message_context_page_with_refresh(message_id, true)
            .await
            .map(|(messages, _)| messages)
    }

    async fn message_context_page_with_refresh(
        &mut self,
        message_id: MessageId,
        refresh: bool,
    ) -> Result<(Vec<Message>, Option<String>), IpcError> {
        let id = message_id.conversation_id.clone();
        self.send(Method::MessagesContext {
            message_id,
            refresh,
        })
        .await?;
        let mut cursor = None;
        let messages = self
            .collect_list(|payload| match payload {
                ServerPayload::MessageContext {
                    conversation_id,
                    messages,
                    done,
                    cursor_next,
                } if conversation_id == id => {
                    if done {
                        cursor = cursor_next;
                    }
                    Some((messages, done))
                }
                _ => None,
            })
            .await?;
        Ok((messages, cursor))
    }

    pub async fn messaging_workspace(
        &mut self,
    ) -> Result<handover_core::MessagingWorkspace, IpcError> {
        self.send(Method::MessagesWorkspace).await?;
        match self.receive().await?.payload {
            ServerPayload::MessagingWorkspace { workspace } => Ok(workspace),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn select_message_location(
        &mut self,
        location: Option<handover_core::MessagingLocation>,
    ) -> Result<handover_core::MessagingWorkspace, IpcError> {
        self.send(Method::MessagesSelect { location }).await?;
        match self.receive().await?.payload {
            ServerPayload::MessagingWorkspace { workspace } => Ok(workspace),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn conversation_settings(
        &mut self,
    ) -> Result<Vec<handover_core::ConversationSettings>, IpcError> {
        self.send(Method::MessagesConversationSettings).await?;
        match self.receive().await?.payload {
            ServerPayload::ConversationSettings { settings } if settings.len() <= 512 => {
                Ok(settings)
            }
            payload => Err(unexpected(payload)),
        }
    }
    pub async fn save_conversation_settings(
        &mut self,
        settings: handover_core::ConversationSettings,
    ) -> Result<handover_core::ConversationSettings, IpcError> {
        self.send(Method::MessagesSaveConversationSettings { settings })
            .await?;
        match self.receive().await?.payload {
            ServerPayload::ConversationSettingsUpdated { settings } => Ok(settings),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn message_draft(
        &mut self,
        conversation_id: ConversationId,
    ) -> Result<handover_core::MessageDraft, IpcError> {
        self.send(Method::MessagesDraft { conversation_id }).await?;
        match self.receive().await?.payload {
            ServerPayload::MessageDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn save_message_draft(
        &mut self,
        draft: handover_core::MessageDraft,
    ) -> Result<handover_core::MessageDraft, IpcError> {
        self.send(Method::MessagesSaveDraft { draft }).await?;
        match self.receive().await?.payload {
            ServerPayload::MessageDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn attachment_draft(
        &mut self,
        conversation_id: ConversationId,
    ) -> Result<handover_core::MessageAttachmentDraft, IpcError> {
        self.send(Method::MessagesAttachmentDraft { conversation_id })
            .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageAttachmentDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn save_attachment_draft(
        &mut self,
        conversation_id: ConversationId,
        file_url: Option<String>,
        mime: Option<String>,
        revision: u64,
    ) -> Result<handover_core::MessageAttachmentDraft, IpcError> {
        self.save_attachment_queue(
            conversation_id,
            file_url
                .into_iter()
                .map(|file_url| handover_core::messaging::AttachmentDraftSource {
                    file_url,
                    mime: mime.clone(),
                })
                .collect(),
            revision,
        )
        .await
    }

    pub async fn attachment_send(
        &mut self,
        conversation_id: ConversationId,
        operation_id: String,
        caption: String,
        revision: u64,
        resolve: bool,
    ) -> Result<handover_core::MessageAttachmentDraft, IpcError> {
        self.send(Method::MessagesAttachmentSend {
            conversation_id,
            operation_id,
            caption,
            revision,
            resolve,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageAttachmentDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn save_attachment_queue(
        &mut self,
        conversation_id: ConversationId,
        mut files: Vec<handover_core::messaging::AttachmentDraftSource>,
        revision: u64,
    ) -> Result<handover_core::MessageAttachmentDraft, IpcError> {
        let expected = files.len();
        if expected > 10 {
            return Err(IpcError::UnexpectedResponse(
                "attachment queue exceeds 10 files".into(),
            ));
        }
        let first = if files.is_empty() {
            None
        } else {
            Some(files.remove(0))
        };
        let file_url = first.as_ref().map(|file| file.file_url.clone());
        let mime = first.and_then(|file| file.mime);
        self.send(Method::MessagesSaveAttachmentDraft {
            queued_files: files,
            conversation_id,
            file_url,
            mime,
            revision,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageAttachmentDraft { draft }
                if usize::from(draft.attachment.is_some()) + draft.queued_attachments.len()
                    == expected =>
            {
                Ok(draft)
            }
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn messaging_conversations(
        &mut self,
        account_id: MessagingAccountId,
    ) -> Result<Vec<Conversation>, IpcError> {
        self.send(Method::MessagesConversations { account_id })
            .await?;
        self.collect_list(|payload| match payload {
            ServerPayload::Conversations { conversations } => Some((conversations, true)),
            ServerPayload::ConversationsChunk {
                conversations,
                done,
            } => Some((conversations, done)),
            _ => None,
        })
        .await
    }

    pub async fn messaging_history(
        &mut self,
        conversation_id: ConversationId,
        limit: Option<u32>,
        cursor: Option<String>,
    ) -> Result<(Vec<Message>, Option<String>), IpcError> {
        self.send(Method::MessagesHistory {
            conversation_id,
            limit,
            cursor,
        })
        .await?;
        match self.receive().await?.payload {
            ServerPayload::History {
                messages,
                cursor_next,
                ..
            } => Ok((messages, cursor_next)),
            payload => Err(unexpected(payload)),
        }
    }

    /// Read the daemon's durable outgoing operation records. Large snapshots
    /// arrive as bounded chunks and are collected here.
    pub async fn messaging_outgoing(&mut self) -> Result<Vec<OutgoingOperation>, IpcError> {
        self.send(Method::MessagesOutgoing).await?;
        self.collect_list(|payload| match payload {
            ServerPayload::OutgoingOperations { operations, done } => Some((operations, done)),
            _ => None,
        })
        .await
    }

    async fn collect_list<T>(
        &mut self,
        mut decode: impl FnMut(ServerPayload) -> Option<(Vec<T>, bool)>,
    ) -> Result<Vec<T>, IpcError> {
        let mut budget = SnapshotBudget::default();
        let mut kind = None;
        let mut all = Vec::new();
        loop {
            let message = self.receive().await?;
            budget.record(&message)?;
            let current_kind = std::mem::discriminant(&message.payload);
            if kind.is_some_and(|kind| kind != current_kind) {
                return Err(unexpected(message.payload));
            }
            kind = Some(current_kind);
            let (items, done) = decode(message.payload).ok_or_else(|| {
                IpcError::UnexpectedResponse("message type does not match the request".into())
            })?;
            all.extend(items);
            if done {
                return Ok(all);
            }
        }
    }

    async fn expect_message_accepted(&mut self) -> Result<String, IpcError> {
        match self.receive().await?.payload {
            ServerPayload::MessageAccepted { request_id } => Ok(request_id),
            payload => Err(unexpected(payload)),
        }
    }

    async fn expect_conversation_accepted(
        &mut self,
        conversation_id: ConversationId,
    ) -> Result<(), IpcError> {
        match self.receive().await?.payload {
            ServerPayload::ConversationAccepted {
                conversation_id: accepted,
            } if accepted == conversation_id => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    async fn expect_account_accepted(
        &mut self,
        account_id: MessagingAccountId,
    ) -> Result<(), IpcError> {
        match self.receive().await?.payload {
            ServerPayload::AccountAccepted {
                account_id: accepted,
            } if accepted == account_id => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    /// Submit and durably bind a text draft before forwarding it to the backend.
    pub async fn submit_message_draft(
        &mut self,
        draft: handover_core::MessageDraft,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesSubmitDraft { draft }).await?;
        self.expect_message_accepted().await
    }

    pub async fn resolve_draft_send(
        &mut self,
        draft: handover_core::MessageDraft,
    ) -> Result<handover_core::MessageDraft, IpcError> {
        self.send(Method::MessagesResolveDraftSend { draft })
            .await?;
        match self.receive().await?.payload {
            ServerPayload::MessageDraft { draft } => Ok(draft),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn send_message_text(
        &mut self,
        conversation_id: ConversationId,
        text: String,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesSend {
            conversation_id,
            text,
            reply_to: None,
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn send_message_reply(
        &mut self,
        message_id: MessageId,
        text: String,
    ) -> Result<String, IpcError> {
        let conversation_id = message_id.conversation_id.clone();
        self.send(Method::MessagesSend {
            conversation_id,
            text,
            reply_to: Some(message_id),
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn send_message_file(
        &mut self,
        conversation_id: ConversationId,
        file_url: String,
        caption: Option<String>,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesSendFile {
            conversation_id,
            file_url,
            caption,
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn send_message_files(
        &mut self,
        conversation_id: ConversationId,
        file_urls: Vec<String>,
        caption: Option<String>,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesSendFiles {
            conversation_id,
            file_urls,
            caption,
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn react_to_message(
        &mut self,
        message_id: MessageId,
        emoji: String,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesReact { message_id, emoji })
            .await?;
        self.expect_message_accepted().await
    }

    pub async fn unreact_to_message(
        &mut self,
        message_id: MessageId,
        emoji: String,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesUnreact { message_id, emoji })
            .await?;
        self.expect_message_accepted().await
    }

    pub async fn mark_conversation_read(
        &mut self,
        conversation_id: ConversationId,
        message_id: Option<MessageId>,
    ) -> Result<(), IpcError> {
        self.send(Method::MessagesRead {
            conversation_id: conversation_id.clone(),
            message_id,
        })
        .await?;
        self.expect_conversation_accepted(conversation_id).await
    }

    pub async fn start_typing(&mut self, conversation_id: ConversationId) -> Result<(), IpcError> {
        self.send(Method::MessagesTyping {
            conversation_id: conversation_id.clone(),
        })
        .await?;
        self.expect_conversation_accepted(conversation_id).await
    }

    pub async fn delete_message(&mut self, message_id: MessageId) -> Result<String, IpcError> {
        self.send(Method::MessagesDelete { message_id }).await?;
        self.expect_message_accepted().await
    }

    pub async fn open_conversation(
        &mut self,
        account_id: MessagingAccountId,
        addresses: Vec<String>,
    ) -> Result<String, IpcError> {
        self.send(Method::MessagesOpen {
            account_id,
            addresses,
        })
        .await?;
        self.expect_message_accepted().await
    }

    pub async fn messaging_login(
        &mut self,
        account_id: MessagingAccountId,
        bundle_b64: String,
    ) -> Result<(), IpcError> {
        self.send(Method::MessagesLogin {
            account_id: account_id.clone(),
            bundle_b64,
        })
        .await?;
        self.expect_account_accepted(account_id).await
    }

    pub async fn messaging_logout(
        &mut self,
        account_id: MessagingAccountId,
    ) -> Result<(), IpcError> {
        self.send(Method::MessagesLogout {
            account_id: account_id.clone(),
        })
        .await?;
        self.expect_account_accepted(account_id).await
    }

    pub async fn messaging_sync(&mut self, account_id: MessagingAccountId) -> Result<(), IpcError> {
        self.send(Method::MessagesSync {
            account_id: account_id.clone(),
        })
        .await?;
        self.expect_account_accepted(account_id).await
    }

    pub async fn messaging_setup_begin(&mut self) -> Result<String, IpcError> {
        self.send(Method::MessagesSetupBegin).await?;
        match self.receive().await?.payload {
            ServerPayload::MessagingSetupPaused { lease, .. } => Ok(lease),
            payload => Err(unexpected(payload)),
        }
    }

    pub async fn messaging_setup_end(&mut self, lease: String) -> Result<(), IpcError> {
        self.send(Method::MessagesSetupEnd { lease }).await?;
        match self.receive().await?.payload {
            ServerPayload::MessagingSetupResumed => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    async fn request_accepted(&mut self, method: Method) -> Result<(), IpcError> {
        self.send(method).await?;
        match self.receive().await?.payload {
            ServerPayload::NativeAccepted => Ok(()),
            payload => Err(unexpected(payload)),
        }
    }

    async fn send(&mut self, method: Method) -> Result<(), IpcError> {
        write_json_line(&mut self.writer, &Request::new(method)).await
    }

    async fn receive(&mut self) -> Result<ServerMessage, IpcError> {
        receive_message(&mut self.reader).await
    }
}

pub struct Subscription {
    pub devices: Vec<Device>,
    pub notifications: Vec<Notification>,
    pub media_sessions: Vec<MediaSession>,
    pub calls: Vec<CallState>,
    pub messaging_accounts: Vec<MessagingAccount>,
    pub conversations: Vec<Conversation>,
    pub typing_states: Vec<TypingState>,
    pub read_states: Vec<ReadState>,
    reader: BufReader<OwnedReadHalf>,
    _writer: OwnedWriteHalf,
    pending: Option<ServerMessage>,
}

impl Subscription {
    pub async fn next_message(&mut self) -> Result<ServerMessage, IpcError> {
        loop {
            let mut budget = SnapshotBudget::default();
            let message = if let Some(message) = self.pending.take() {
                message
            } else {
                receive_message(&mut self.reader).await?
            };
            if matches!(&message.payload, ServerPayload::SnapshotChunk { .. }) {
                budget.record(&message)?;
            }
            match message.payload {
                ServerPayload::ConversationsChunk { .. } => continue,
                ServerPayload::SnapshotChunk {
                    devices,
                    notifications,
                    media_sessions,
                    calls,
                    messaging_accounts,
                    conversations,
                    typing_states,
                    read_states,
                    done,
                } => {
                    let mut all_devices = devices;
                    let mut all_notifications = notifications;
                    let mut all_media_sessions = media_sessions;
                    let mut all_calls = calls;
                    let mut all_accounts = messaging_accounts;
                    let mut all_conversations = conversations;
                    let mut all_typing_states = typing_states;
                    let mut all_read_states = read_states;
                    let mut done = done;
                    while !done {
                        let message = receive_message(&mut self.reader).await?;
                        budget.record(&message)?;
                        match message.payload {
                            ServerPayload::SnapshotChunk {
                                devices,
                                notifications,
                                media_sessions,
                                calls,
                                messaging_accounts,
                                conversations,
                                typing_states,
                                read_states,
                                done: chunk_done,
                            } => {
                                all_devices.extend(devices);
                                all_notifications.extend(notifications);
                                all_media_sessions.extend(media_sessions);
                                all_calls.extend(calls);
                                all_accounts.extend(messaging_accounts);
                                all_conversations.extend(conversations);
                                all_typing_states.extend(typing_states);
                                all_read_states.extend(read_states);
                                done = chunk_done;
                            }
                            payload => return Err(unexpected(payload)),
                        }
                    }
                    return Ok(ServerMessage::new(ServerPayload::Snapshot {
                        devices: all_devices,
                        notifications: all_notifications,
                        media_sessions: all_media_sessions,
                        calls: all_calls,
                        messaging_accounts: all_accounts,
                        conversations: all_conversations,
                        typing_states: all_typing_states,
                        read_states: all_read_states,
                    }));
                }
                payload => return Ok(ServerMessage::new(payload)),
            }
        }
    }
}

#[derive(Default)]
struct SnapshotBudget {
    chunks: usize,
    bytes: usize,
}

impl SnapshotBudget {
    fn record(&mut self, message: &ServerMessage) -> Result<(), IpcError> {
        self.chunks += 1;
        if self.chunks > MAX_SNAPSHOT_CHUNKS {
            return Err(IpcError::SnapshotTooLarge);
        }
        self.bytes += serde_json::to_vec(message)?.len();
        if self.bytes > MAX_SNAPSHOT_BYTES {
            return Err(IpcError::SnapshotTooLarge);
        }
        Ok(())
    }
}

async fn receive_message(reader: &mut BufReader<OwnedReadHalf>) -> Result<ServerMessage, IpcError> {
    let message: ServerMessage = read_json_line(reader)
        .await?
        .ok_or(IpcError::ConnectionClosed)?;
    if message.protocol != PROTOCOL_VERSION {
        return Err(IpcError::UnexpectedResponse(format!(
            "protocol {}",
            message.protocol
        )));
    }
    if let ServerPayload::Error {
        code,
        message,
        conversation_id,
    } = message.payload
    {
        return Err(IpcError::Server {
            code,
            message,
            conversation_id,
        });
    }
    Ok(message)
}

fn unexpected(_payload: ServerPayload) -> IpcError {
    IpcError::UnexpectedResponse("message type does not match the request".into())
}

#[cfg(test)]
mod tests {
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
        let decoded: ServerMessage =
            serde_json::from_str(legacy).expect("legacy error deserializes");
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
        let error = serde_json::from_str::<Request>(r#"{"method":"hello"}"#)
            .expect_err("protocol is required");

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
        let message =
            ServerMessage::from_notification_event(NotificationEvent::Added(notification()));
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
}

#[cfg(test)]
mod snapshot_tests;

#[cfg(test)]
mod hardening_tests;
