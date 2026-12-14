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
    ClipboardHistoryEntry, IpcError, Method, NativePairingInfo, NativePeer, NativePendingPeer,
    PROTOCOL_VERSION, Request, ServerMessage, ServerPayload, read_json_line, socket_path,
    write_json_line,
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
        self.request_map(Method::Hello, |p| match p {
            ServerPayload::Hello {
                supported_protocols,
            } => Some(supported_protocols),
            _ => None,
        })
        .await
    }

    pub async fn rename_device(
        &mut self,
        device_id: DeviceId,
        name: String,
    ) -> Result<Device, IpcError> {
        self.request_map(Method::DeviceRename { device_id, name }, |p| match p {
            ServerPayload::DeviceUpdated { device } => Some(device),
            _ => None,
        })
        .await
    }

    pub async fn transfer_activity(
        &mut self,
    ) -> Result<Vec<handover_core::TransferActivity>, IpcError> {
        let values = self
            .request_map(Method::TransfersList, |p| match p {
                ServerPayload::TransferActivity { activities } => Some(activities),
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
        self.request_map(
            Method::FileDownload {
                device_id,
                path,
                kind,
            },
            |p| match p {
                ServerPayload::FileDownload { download } => Some(download),
                _ => None,
            },
        )
        .await
    }

    pub async fn filesystem_page(
        &mut self,
        device_id: DeviceId,
        path: String,
        cursor: Option<String>,
    ) -> Result<String, IpcError> {
        self.request_map(
            Method::FileList {
                device_id,
                path,
                cursor,
            },
            |p| match p {
                ServerPayload::FilesystemQueued { request_id } => Some(request_id),
                _ => None,
            },
        )
        .await
    }

    pub async fn control_download(
        &mut self,
        device_id: DeviceId,
        transfer_id: String,
        control: handover_core::DownloadControl,
    ) -> Result<handover_core::FileDownload, IpcError> {
        self.request_map(
            Method::FileDownloadControl {
                device_id,
                transfer_id,
                control,
            },
            |p| match p {
                ServerPayload::FileDownload { download } => Some(download),
                _ => None,
            },
        )
        .await
    }

    pub async fn device_volumes(
        &mut self,
    ) -> Result<Vec<handover_core::DeviceVolumeState>, IpcError> {
        self.request_map(Method::DeviceVolumes, |p| match p {
            ServerPayload::DeviceVolumes { states } => Some(states),
            _ => None,
        })
        .await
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
        self.request_map(
            Method::DeviceVolumeSet {
                device_id,
                kind,
                level,
            },
            |p| match p {
                ServerPayload::DeviceVolumeQueued { request_id } => Some(request_id),
                _ => None,
            },
        )
        .await
    }

    pub async fn call_audio_controls(
        &mut self,
    ) -> Result<handover_core::CallAudioControls, IpcError> {
        self.request_map(Method::CallAudioControls, |p| match p {
            ServerPayload::CallAudioControls { controls } => Some(controls),
            _ => None,
        })
        .await
    }

    pub async fn configure_call_audio(
        &mut self,
        expected_revision: u64,
        selection: Option<handover_core::CallAudioSelection>,
    ) -> Result<handover_core::CallAudioControls, IpcError> {
        self.request_map(
            Method::CallAudioConfigure {
                expected_revision,
                selection,
            },
            |p| match p {
                ServerPayload::CallAudioControls { controls } => Some(controls),
                _ => None,
            },
        )
        .await
    }

    pub async fn devices(&mut self) -> Result<Vec<Device>, IpcError> {
        self.request_map(Method::DevicesList, |p| match p {
            ServerPayload::Devices { devices } => Some(devices),
            _ => None,
        })
        .await
    }

    pub async fn native_pairing_info(&mut self) -> Result<Option<NativePairingInfo>, IpcError> {
        self.request_map(Method::NativePairingInfo, |p| match p {
            ServerPayload::NativePairingInfo { info } => Some(info),
            _ => None,
        })
        .await
    }

    pub async fn native_peers(&mut self) -> Result<Vec<NativePeer>, IpcError> {
        self.request_map(Method::NativePeers, |p| match p {
            ServerPayload::NativePeers { peers } => Some(peers),
            _ => None,
        })
        .await
    }

    pub async fn native_pending(&mut self) -> Result<Vec<NativePendingPeer>, IpcError> {
        self.request_map(Method::NativePending, |p| match p {
            ServerPayload::NativePending { pending } => Some(pending),
            _ => None,
        })
        .await
    }

    pub async fn native_pair(&mut self, id: String, code: String) -> Result<(), IpcError> {
        self.request_map(Method::NativePair { id, code }, |p| match p {
            ServerPayload::NativeAccepted | ServerPayload::CallQueued { .. } => Some(()),
            _ => None,
        })
        .await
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

    pub async fn device_apps(
        &mut self,
        device_id: DeviceId,
    ) -> Result<handover_core::DeviceApps, IpcError> {
        self.request_map(Method::AppsList { device_id }, |p| match p {
            ServerPayload::DeviceApps { result } => Some(result),
            _ => None,
        })
        .await
    }

    pub async fn launch_app(
        &mut self,
        device_id: DeviceId,
        app_id: String,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::LaunchApp { device_id, app_id })
            .await
    }
    pub async fn request_location(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::RequestLocation { device_id })
            .await
    }
    pub async fn compose_mail(
        &mut self,
        device_id: DeviceId,
        subject: String,
        body: String,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::ComposeMail {
            device_id,
            subject,
            body,
        })
        .await
    }
    pub async fn request_markup(
        &mut self,
        device_id: DeviceId,
        path: String,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::MarkupRequest { device_id, path })
            .await
    }
    pub async fn request_capture(
        &mut self,
        device_id: DeviceId,
        directory: String,
        scan: bool,
    ) -> Result<(), IpcError> {
        self.request_accepted(Method::CaptureRequest {
            device_id,
            directory,
            scan,
        })
        .await
    }
    pub async fn device_tethering(&mut self, device_id: DeviceId) -> Result<(), IpcError> {
        self.request_accepted(Method::DeviceTethering { device_id })
            .await
    }

    pub async fn audio_streams(
        &mut self,
    ) -> Result<Vec<handover_core::AudioStreamStatus>, IpcError> {
        self.request_map(Method::AudioList, |p| match p {
            ServerPayload::AudioStreams { streams } => Some(streams),
            _ => None,
        })
        .await
    }

    pub async fn remote_desktop_sessions(
        &mut self,
    ) -> Result<Vec<handover_core::RemoteDesktopSession>, IpcError> {
        self.request_map(Method::RemoteDesktopSessions, |p| match p {
            ServerPayload::RemoteDesktopSessions { sessions } => Some(sessions),
            _ => None,
        })
        .await
    }

    pub async fn view_phone_screen(
        &mut self,
        device_id: DeviceId,
    ) -> Result<handover_core::RemoteDesktopSession, IpcError> {
        self.request_map(Method::RemoteDesktopViewPhone { device_id }, |p| match p {
            ServerPayload::RemoteDesktopSession { session } => Some(session),
            _ => None,
        })
        .await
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
        self.request_map(Method::AudioControls, |p| match p {
            ServerPayload::AudioControls { snapshot } => Some(snapshot),
            _ => None,
        })
        .await
    }

    pub async fn audio_configure(
        &mut self,
        change: handover_core::AudioRoutingChange,
    ) -> Result<handover_core::AudioControlsSnapshot, IpcError> {
        self.request_map(Method::AudioConfigure { change }, |p| match p {
            ServerPayload::AudioControls { snapshot } => Some(snapshot),
            _ => None,
        })
        .await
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
        self.request_map(Method::ClipboardMirrorStatus, |p| match p {
            ServerPayload::ClipboardMirror { enabled } => Some(enabled),
            _ => None,
        })
        .await
    }

    pub async fn clipboard_history(&mut self) -> Result<Vec<ClipboardHistoryEntry>, IpcError> {
        self.request_map(Method::ClipboardHistoryList, |p| match p {
            ServerPayload::ClipboardHistory { entries } => Some(entries),
            _ => None,
        })
        .await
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
        self.request_map(
            Method::CallsControl {
                device_id,
                action,
                address,
                expected_generation,
            },
            |p| match p {
                ServerPayload::CallQueued { .. } => Some(()),
                _ => None,
            },
        )
        .await
    }

    /// Current normalized call states. Absence of a device means no call
    /// state is attested, not that the phone is idle.
    pub async fn call_audio_status(&mut self) -> Result<handover_core::CallAudioStatus, IpcError> {
        self.request_map(Method::CallsAudio, |p| match p {
            ServerPayload::CallAudio { status } => Some(status),
            _ => None,
        })
        .await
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
        self.request_map(Method::CallsList, |p| match p {
            ServerPayload::Calls { calls } => Some(calls),
            _ => None,
        })
        .await
    }

    pub async fn notifications(&mut self) -> Result<Vec<Notification>, IpcError> {
        self.request_map(Method::NotificationsList, |p| match p {
            ServerPayload::Notifications { notifications } => Some(notifications),
            _ => None,
        })
        .await
    }

    pub async fn contacts(&mut self) -> Result<Vec<handover_core::Contact>, IpcError> {
        self.contact_snapshot(None, true).await
    }

    pub async fn contact_snapshot(
        &mut self,
        device_id: Option<DeviceId>,
        photos: bool,
    ) -> Result<Vec<handover_core::Contact>, IpcError> {
        self.send(Method::ContactsList {
            paged: true,
            device_id: device_id.clone(),
            omit_photos: !photos,
        })
        .await?;
        let mut result = Vec::new();
        loop {
            let (mut contacts, done) = match self.receive().await?.payload {
                ServerPayload::ContactsPage { contacts }
                    if !contacts.is_empty() && contacts.len() <= crate::CONTACT_PAGE_SIZE =>
                {
                    (contacts, false)
                }
                ServerPayload::Contacts { contacts } => (contacts, true),
                _ => {
                    return Err(IpcError::UnexpectedResponse(
                        "invalid contact snapshot".into(),
                    ));
                }
            };
            // Protocol 1 daemons predating paging return the full unfiltered list.
            if let Some(id) = &device_id {
                contacts.retain(|c| &c.device_id == id);
            }
            if !photos {
                for c in &mut contacts {
                    c.photo = None;
                }
            }
            result.append(&mut contacts);
            if done {
                return Ok(result);
            }
        }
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
        self.request_map(Method::MediaList, |p| match p {
            ServerPayload::Media { media_sessions } => Some(media_sessions),
            _ => None,
        })
        .await
    }

    pub async fn media_command(&mut self, command: MediaCommand) -> Result<(), IpcError> {
        let id = command.id().clone();
        self.request_map(Method::MediaControl { command }, |p| match p {
            ServerPayload::MediaAccepted { id: accepted } if accepted == id => Some(()),
            _ => None,
        })
        .await
    }

    pub async fn dismiss_notification(
        &mut self,
        notification_id: NotificationId,
    ) -> Result<(), IpcError> {
        self.request_command_completed(
            Method::NotificationDismiss {
                notification_id: notification_id.clone(),
            },
            notification_id,
        )
        .await
    }

    pub async fn invoke_notification_action(
        &mut self,
        notification_id: NotificationId,
        action_id: String,
    ) -> Result<(), IpcError> {
        self.request_command_completed(
            Method::NotificationInvokeAction {
                notification_id: notification_id.clone(),
                action_id,
            },
            notification_id,
        )
        .await
    }

    pub async fn reply_to_notification(
        &mut self,
        notification_id: NotificationId,
        text: String,
    ) -> Result<(), IpcError> {
        self.request_command_completed(
            Method::NotificationReply {
                notification_id: notification_id.clone(),
                text,
            },
            notification_id,
        )
        .await
    }

    pub async fn continue_page(
        &mut self,
        device_id: DeviceId,
        url: String,
        title: String,
    ) -> Result<Option<String>, IpcError> {
        self.request_share_accepted(
            Method::ContinuePage {
                device_id: device_id.clone(),
                url,
                title,
            },
            device_id,
        )
        .await
    }
    pub async fn page_action(&mut self, id: String, open: bool) -> Result<(), IpcError> {
        self.request_accepted(Method::PageAction { id, open }).await
    }
    pub async fn send_url(&mut self, device_id: DeviceId, url: String) -> Result<(), IpcError> {
        self.send_url_tracked(device_id, url).await.map(|_| ())
    }

    pub async fn send_url_tracked(
        &mut self,
        device_id: DeviceId,
        url: String,
    ) -> Result<Option<String>, IpcError> {
        self.request_share_accepted(
            Method::ShareUrl {
                device_id: device_id.clone(),
                url,
            },
            device_id,
        )
        .await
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
        self.request_share_accepted(
            Method::ShareFile {
                device_id: device_id.clone(),
                file_url,
            },
            device_id,
        )
        .await
    }

    pub async fn send_viewer_file(
        &mut self,
        device_id: DeviceId,
        session_id: String,
        file_url: String,
    ) -> Result<Option<String>, IpcError> {
        self.request_share_accepted(
            Method::ShareViewerFile {
                device_id: device_id.clone(),
                session_id,
                file_url,
            },
            device_id,
        )
        .await
    }

    /// Cancel a queued native share. Returns true when the daemon removed a
    /// queued command; the daemon then broadcasts a rejected share result.
    pub async fn cancel_share(
        &mut self,
        device_id: DeviceId,
        transfer_id: String,
    ) -> Result<bool, IpcError> {
        self.request_map(
            Method::ShareCancel {
                device_id,
                transfer_id,
            },
            |p| match p {
                ServerPayload::ShareCancelled { cancelled } => Some(cancelled),
                _ => None,
            },
        )
        .await
    }

    pub async fn custom_commands(
        &mut self,
    ) -> Result<Vec<handover_core::CustomCommandEntry>, IpcError> {
        self.request_map(Method::CustomCommands, |p| match p {
            ServerPayload::CustomCommands { commands } => Some(commands),
            _ => None,
        })
        .await
    }

    pub async fn run_custom(
        &mut self,
        name: String,
    ) -> Result<handover_core::CustomCommandResult, IpcError> {
        self.request_map(Method::CustomRun { name }, |p| match p {
            ServerPayload::CustomResult { result } => Some(result),
            _ => None,
        })
        .await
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
        for method in [Method::AudioSubscribe, Method::PhoneAudioSubscribe] {
            write_json_line(&mut subscription._writer, &Request::new(method)).await?;
        }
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
        match self.receive().await?.payload {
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
            }),
            payload => Err(unexpected(payload)),
        }
    }

    async fn request_share_accepted(
        &mut self,
        method: Method,
        device_id: DeviceId,
    ) -> Result<Option<String>, IpcError> {
        self.request_map(method, |p| match p {
            ServerPayload::ShareAccepted {
                device_id: accepted,
                transfer_id,
            } if accepted == device_id => Some(transfer_id),
            _ => None,
        })
        .await
    }

    async fn request_command_completed(
        &mut self,
        method: Method,
        notification_id: NotificationId,
    ) -> Result<(), IpcError> {
        self.request_map(method, |p| match p {
            ServerPayload::CommandCompleted {
                notification_id: completed,
            } if completed == notification_id => Some(()),
            _ => None,
        })
        .await
    }

    async fn request_accepted(&mut self, method: Method) -> Result<(), IpcError> {
        self.request_map(method, |p| match p {
            ServerPayload::NativeAccepted => Some(()),
            _ => None,
        })
        .await
    }

    pub(super) async fn request_map<T>(
        &mut self,
        method: Method,
        extract: impl FnOnce(ServerPayload) -> Option<T>,
    ) -> Result<T, IpcError> {
        self.send(method).await?;
        let payload = self.receive().await?.payload;
        extract(payload).ok_or_else(|| {
            IpcError::UnexpectedResponse("message type does not match the request".into())
        })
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
}

impl Subscription {
    pub async fn next_message(&mut self) -> Result<ServerMessage, IpcError> {
        receive_message(&mut self.reader).await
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

/// Aborts the background subscription reader task when dropped.
pub struct SubscriptionReader(tokio::task::JoinHandle<()>);

impl Drop for SubscriptionReader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Subscription {
    /// Moves framing into a dedicated reader task so callers can safely `select!`
    /// without cancelling a partially read JSON line.
    pub fn into_channel(
        self,
        capacity: usize,
    ) -> (
        SubscriptionReader,
        tokio::sync::mpsc::Receiver<Result<ServerMessage, IpcError>>,
    ) {
        self.into_channel_on_disconnect(capacity, || {})
    }

    /// Like [`Self::into_channel`], invoking `on_disconnect` as soon as the reader
    /// observes a transport error or EOF.
    pub fn into_channel_on_disconnect(
        mut self,
        capacity: usize,
        on_disconnect: impl FnOnce() + Send + 'static,
    ) -> (
        SubscriptionReader,
        tokio::sync::mpsc::Receiver<Result<ServerMessage, IpcError>>,
    ) {
        let (sender, receiver) = tokio::sync::mpsc::channel(capacity);
        let handle = tokio::spawn(async move {
            let mut on_disconnect = Some(on_disconnect);
            loop {
                let message = self.next_message().await;
                let stopped = message.is_err();
                if stopped && let Some(callback) = on_disconnect.take() {
                    callback();
                }
                if sender.send(message).await.is_err() || stopped {
                    break;
                }
            }
        });
        (SubscriptionReader(handle), receiver)
    }
}

/// Waits `delay` before reconnecting while rejecting any commands received in the meantime.
/// Returns `false` if the command channel closes or `on_command` signals shutdown.
pub async fn wait_reconnect_rejecting<C, F, Fut>(
    delay: std::time::Duration,
    incoming: &mut tokio::sync::mpsc::Receiver<C>,
    mut on_command: F,
) -> bool
where
    F: FnMut(C) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            command = incoming.recv() => match command {
                Some(command) => {
                    if !on_command(command).await {
                        return false;
                    }
                }
                None => return false,
            }
        }
    }
}
