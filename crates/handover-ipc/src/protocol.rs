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
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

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
