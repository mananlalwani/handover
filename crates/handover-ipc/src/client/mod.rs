mod messaging;

use std::path::PathBuf;

use handover_core::{
    CallState, Conversation, Device, DeviceId, MediaCommand, MediaSession, MessagingAccount,
    Notification, NotificationId, ReadState, TypingState,
};
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::protocol::{
    ClipboardHistoryEntry, IpcError, MAX_SNAPSHOT_BYTES, MAX_SNAPSHOT_CHUNKS, Method,
    NativePairingInfo, NativePeer, NativePendingPeer, PROTOCOL_VERSION, Request, ServerMessage,
    ServerPayload, read_json_line, socket_path, write_json_line,
};

pub struct Client {
    pub(crate) reader: BufReader<OwnedReadHalf>,
    pub(crate) writer: OwnedWriteHalf,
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

pub(crate) fn unexpected(_payload: ServerPayload) -> IpcError {
    IpcError::UnexpectedResponse("message type does not match the request".into())
}
