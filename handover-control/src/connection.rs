use handover_core::*;
use handover_ipc::{Client, NativePeer, NativePendingPeer, ServerPayload};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc;

#[derive(Clone)]
pub enum Request {
    ViewPhoneScreen(DeviceId),
    Pairing,
    Contacts,
    PageAction(String, bool),
    Transfers,
    ClipboardHistory,
    PinClipboard(u64, bool),
    ClearClipboard(bool),
    NotificationReply(NotificationId, String),
    Pair(String, String),
    Forget(String),
    RenameDevice(DeviceId, String),
    Dismiss(NotificationId),
    Action(NotificationId, String),
    SendFile(DeviceId, String),
    SendLink(DeviceId, String),
    Clipboard(DeviceId, String),
    SendCurrentClipboard(DeviceId),
    Apps(DeviceId),
    LaunchApp(DeviceId, String),
    Location(DeviceId),
    Capture(DeviceId, String, bool),
    SyncContacts(DeviceId),
    Media(MediaCommand),
    Phone(DeviceId, DeviceCommandAction, Option<bool>),
    FolderPage(DeviceId, String, Option<String>),
    DownloadMany(DeviceId, Vec<(String, FileDownloadKind)>),
    DownloadControl(DeviceId, String, handover_core::DownloadControl),
    Volumes,
    RefreshVolume(DeviceId),
    SetVolume(DeviceId, VolumeKind, u32),
    CallAudioControls,
    ConfigureCallAudio(u64, Option<CallAudioSelection>),
    Download(DeviceId, String),
    Call(DeviceId, CallAction, Option<String>, u64),
    Mirror(bool),
    Audio,
    ConfigureAudio(AudioRoutingChange),
    AudioStream(DeviceId, bool),
    AudioProfile(DeviceId, AudioProfile),
    Tools,
    RunCommand(String),
    RemoteInput(RemoteInputCommand),
    Screensaver(Option<bool>),
    CallAudio,
    MessagingAccounts,
    MessagingSync(MessagingAccountId),
    MessagingLogout(MessagingAccountId),
}
impl Request {
    pub fn read_key(&self) -> Option<u8> {
        match self {
            Self::Pairing => Some(0),
            Self::Contacts => Some(1),
            Self::Transfers => Some(2),

            Self::ClipboardHistory => Some(3),
            Self::Audio => Some(4),
            Self::Tools => Some(5),
            Self::CallAudio => Some(6),
            Self::Volumes => Some(7),
            Self::CallAudioControls => Some(8),
            Self::MessagingAccounts => Some(9),
            _ => None,
        }
    }
}
pub enum Reply {
    Apps(DeviceId, DeviceApps),
    RemoteDesktop(RemoteDesktopSession),
    Pairing(
        Vec<NativePeer>,
        Vec<NativePendingPeer>,
        Option<handover_ipc::NativePairingInfo>,
    ),
    RenamedDevice(Device),
    Contacts(Vec<Contact>),
    Transfers(Vec<TransferActivity>),
    ClipboardHistory(Vec<handover_ipc::ClipboardHistoryEntry>, bool),
    Audio(AudioControlsSnapshot, Vec<AudioStreamStatus>),
    AudioControls(AudioControlsSnapshot),
    Tools(Vec<CustomCommandEntry>),
    CommandResult(CustomCommandResult),
    CallAudio(CallAudioStatus),
    CallAudioControls(Box<handover_core::CallAudioControls>),
    Volumes(Vec<DeviceVolumeState>),
    VolumeQueued(String),
    FolderQueued(String),
    Downloads(Vec<FileDownload>, Vec<String>),
    DownloadUpdated(FileDownload),
    MessagingAccounts(Vec<MessagingAccount>),
    Accepted,
    Share(Option<String>),
    Download,
}
pub struct Failure {
    pub message: String,
    pub uncertain: bool,
}
impl Failure {
    fn known(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            uncertain: false,
        }
    }
    fn unknown() -> Self {
        Self {message:"No confirmation received. The outcome is unknown; check the device before trying again.".into(),uncertain:true}
    }
}
pub enum Event {
    Connected(Box<ServerPayload>),
    Disconnected,
    State(Box<ServerPayload>),
    Reply(u64, Result<Reply, Failure>),
}
pub struct Command {
    pub id: u64,
    pub request: Request,
}

async fn execute(
    path: &std::path::Path,
    request: Request,
) -> Result<Reply, handover_ipc::IpcError> {
    let mut client = Client::connect_to(path.into()).await?;
    match request {
        Request::ViewPhoneScreen(id) => {
            Ok(Reply::RemoteDesktop(client.view_phone_screen(id).await?))
        }
        Request::Pairing => Ok(Reply::Pairing(
            client.native_peers().await?,
            client.native_pending().await?,
            client.native_pairing_info().await?,
        )),
        Request::Contacts => Ok(Reply::Contacts(client.contacts().await?)),
        Request::PageAction(id, open) => {
            client.page_action(id, open).await?;
            Ok(Reply::Accepted)
        }
        Request::Transfers => Ok(Reply::Transfers(client.transfer_activity().await?)),
        Request::ClipboardHistory => Ok(Reply::ClipboardHistory(
            client.clipboard_history().await?,
            client.clipboard_mirror_status().await?,
        )),
        Request::PinClipboard(id, pinned) => {
            client.set_clipboard_history_pin(id, pinned).await?;
            Ok(Reply::Accepted)
        }
        Request::ClearClipboard(include_pinned) => {
            client.clear_clipboard_history(include_pinned).await?;
            Ok(Reply::Accepted)
        }
        Request::NotificationReply(id, text) => {
            client.reply_to_notification(id, text).await?;
            Ok(Reply::Accepted)
        }
        Request::Mirror(enabled) => {
            client.set_clipboard_mirror(enabled).await?;
            Ok(Reply::Accepted)
        }
        Request::Call(id, action, address, generation) => {
            client
                .call_control_observed(id, action, address, Some(generation))
                .await?;
            Ok(Reply::Accepted)
        }
        Request::FolderPage(id, path, cursor) => Ok(Reply::FolderQueued(
            client.filesystem_page(id, path, cursor).await?,
        )),
        Request::DownloadControl(id, transfer_id, control) => Ok(Reply::DownloadUpdated(
            client.control_download(id, transfer_id, control).await?,
        )),
        Request::DownloadMany(id, items) => {
            let mut accepted = Vec::new();
            let mut errors = Vec::new();
            for (path, kind) in items.into_iter().take(32) {
                match client
                    .download_resource(id.clone(), path.clone(), kind)
                    .await
                {
                    Ok(download) => accepted.push(download),
                    Err(handover_ipc::IpcError::Server { message, .. }) => {
                        errors.push(format!("{path}: {message}"))
                    }
                    Err(_) => {
                        errors.push(format!("No confirmation for {path}. Remaining selections were not submitted; check Recent transfers before trying again."));
                        break;
                    }
                }
            }
            Ok(Reply::Downloads(accepted, errors))
        }
        Request::Volumes => Ok(Reply::Volumes(client.device_volumes().await?)),
        Request::RefreshVolume(id) => {
            client.refresh_device_volume(id).await?;
            Ok(Reply::Accepted)
        }
        Request::SetVolume(id, kind, level) => Ok(Reply::VolumeQueued(
            client.set_device_volume(id, kind, level).await?,
        )),
        Request::CallAudioControls => Ok(Reply::CallAudioControls(Box::new(
            client.call_audio_controls().await?,
        ))),
        Request::ConfigureCallAudio(revision, selection) => Ok(Reply::CallAudioControls(Box::new(
            client.configure_call_audio(revision, selection).await?,
        ))),
        Request::Download(id, path) => {
            client.download_file(id, path).await?;
            Ok(Reply::Download)
        }
        Request::Phone(id, action, enabled) => {
            match action {
                DeviceCommandAction::Ring => client.device_ring(id).await?,
                DeviceCommandAction::Ping => client.device_ping(id).await?,
                DeviceCommandAction::Lock => client.device_lock(id).await?,
                DeviceCommandAction::KeepAwake => {
                    client
                        .device_keep_awake(id, enabled.unwrap_or(false))
                        .await?
                }
                DeviceCommandAction::Tethering => client.device_tethering(id).await?,
                _ => {
                    return Err(handover_ipc::IpcError::Server {
                        code: handover_ipc::ErrorCode::UnsupportedCapability,
                        message: "Unsupported phone control".into(),
                        conversation_id: None,
                    });
                }
            }
            Ok(Reply::Accepted)
        }
        Request::Audio => Ok(Reply::Audio(
            client.audio_controls().await?,
            client.audio_streams().await?,
        )),
        Request::ConfigureAudio(change) => {
            Ok(Reply::AudioControls(client.audio_configure(change).await?))
        }
        Request::AudioStream(id, enabled) => {
            client.set_audio_stream(id, enabled).await?;
            Ok(Reply::Accepted)
        }
        Request::AudioProfile(id, profile) => {
            client.audio_profile(id, profile).await?;
            Ok(Reply::Accepted)
        }
        Request::Tools => Ok(Reply::Tools(client.custom_commands().await?)),
        Request::RunCommand(name) => Ok(Reply::CommandResult(client.run_custom(name).await?)),
        Request::RemoteInput(command) => {
            client.remote_input(command).await?;
            Ok(Reply::Accepted)
        }
        Request::Screensaver(policy) => {
            client.set_screensaver(policy).await?;
            Ok(Reply::Accepted)
        }
        Request::CallAudio => Ok(Reply::CallAudio(client.call_audio_status().await?)),
        Request::Pair(id, code) => {
            client.native_pair(id, code).await?;
            Ok(Reply::Accepted)
        }
        Request::Forget(id) => {
            client.native_unpair(id).await?;
            Ok(Reply::Accepted)
        }
        Request::RenameDevice(id, name) => {
            Ok(Reply::RenamedDevice(client.rename_device(id, name).await?))
        }
        Request::Dismiss(id) => {
            client.dismiss_notification(id).await?;
            Ok(Reply::Accepted)
        }
        Request::Action(id, action) => {
            client.invoke_notification_action(id, action).await?;
            Ok(Reply::Accepted)
        }
        Request::SendFile(id, url) => {
            Ok(Reply::Share(client.send_file_url_tracked(id, url).await?))
        }
        Request::SendLink(id, url) => Ok(Reply::Share(client.send_url_tracked(id, url).await?)),
        Request::Apps(id) => Ok(Reply::Apps(id.clone(), client.device_apps(id).await?)),
        Request::LaunchApp(id, app_id) => {
            client.launch_app(id, app_id).await?;
            Ok(Reply::Accepted)
        }
        Request::Location(id) => {
            client.request_location(id).await?;
            Ok(Reply::Accepted)
        }
        Request::Capture(id, folder, scan) => {
            client.request_capture(id, folder, scan).await?;
            Ok(Reply::Accepted)
        }
        Request::SendCurrentClipboard(id) => {
            client.send_current_clipboard(id).await?;
            Ok(Reply::Accepted)
        }
        Request::Clipboard(id, text) => {
            client.send_clipboard(id, text).await?;
            Ok(Reply::Accepted)
        }
        Request::SyncContacts(id) => {
            client.sync_contacts(id).await?;
            Ok(Reply::Accepted)
        }
        Request::Media(command) => {
            client.media_command(command).await?;
            Ok(Reply::Accepted)
        }
        Request::MessagingAccounts => {
            Ok(Reply::MessagingAccounts(client.messaging_accounts().await?))
        }
        Request::MessagingSync(account) => {
            client.messaging_sync(account).await?;
            Ok(Reply::Accepted)
        }
        Request::MessagingLogout(account) => {
            client.messaging_logout(account).await?;
            Ok(Reply::Accepted)
        }
    }
}

async fn run_request(path: &std::path::Path, request: Request) -> Result<Reply, Failure> {
    let mutation = request.read_key().is_none() && !matches!(request, Request::Apps(_));
    let timeout_seconds = match &request {
        Request::DownloadMany(..) => 60,
        Request::ConfigureCallAudio(..) => 30,
        _ => 12,
    };
    match tokio::time::timeout(Duration::from_secs(timeout_seconds), execute(path, request)).await {
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(handover_ipc::IpcError::Server {
            code: handover_ipc::ErrorCode::SendOutcomeUnknown,
            ..
        })) => Err(Failure::unknown()),
        Ok(Err(handover_ipc::IpcError::Server { code, .. })) => {
            Err(Failure::known(rejection(code)))
        }
        _ => Err(if mutation {
            Failure::unknown()
        } else {
            Failure::known("Could not refresh this view. Reopen it or reconnect to try again.")
        }),
    }
}

pub fn start(path: PathBuf) -> (mpsc::Sender<Command>, async_channel::Receiver<Event>) {
    let (commands, incoming) = mpsc::channel::<Command>(16);
    let (events, receiver) = async_channel::bounded(32);
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("control center runtime");
        runtime.block_on(run_connection_loop(path, incoming, events));
    });
    (commands, receiver)
}

async fn run_connection_loop(
    path: PathBuf,
    mut incoming: mpsc::Receiver<Command>,
    events: async_channel::Sender<Event>,
) {
    let session = Arc::new(AtomicU64::new(0));
    let (execution, requests) = mpsc::channel::<(u64, Command)>(16);
    tokio::spawn(run_request_worker(
        path.clone(),
        session.clone(),
        events.clone(),
        requests,
    ));

    let mut generation = 0u64;
    loop {
        let connection = tokio::time::timeout(Duration::from_secs(5), async {
            Client::connect_to(path.clone())
                .await?
                .subscribe_control_center_with_audio()
                .await
        })
        .await;
        let Ok(Ok(mut subscription)) = connection else {
            if !wait_offline_reconnect(&mut incoming, &events).await {
                return;
            }
            continue;
        };
        while let Ok(command) = incoming.try_recv() {
            if events
                .send(Event::Reply(
                    command.id,
                    Err(Failure::known("Connection changed. Nothing was submitted.")),
                ))
                .await
                .is_err()
            {
                return;
            }
        }
        let Some(next) = generation.checked_add(1) else {
            return;
        };
        generation = next;
        session.store(generation, Ordering::Release);
        let baseline = ServerPayload::Snapshot {
            devices: std::mem::take(&mut subscription.devices),
            notifications: std::mem::take(&mut subscription.notifications),
            media_sessions: std::mem::take(&mut subscription.media_sessions),
            calls: std::mem::take(&mut subscription.calls),
            messaging_accounts: vec![],
            conversations: vec![],
            typing_states: vec![],
            read_states: vec![],
        };
        if events
            .send(Event::Connected(Box::new(baseline)))
            .await
            .is_err()
        {
            return;
        }
        let reader_session = session.clone();
        let (_reader, mut update) = subscription.into_channel_on_disconnect(8, move || {
            reader_session.store(0, Ordering::Release);
        });
        let keep_running =
            pump_session(generation, &mut update, &mut incoming, &execution, &events).await;
        session.store(0, Ordering::Release);
        if !keep_running || events.send(Event::Disconnected).await.is_err() {
            return;
        }
    }
}

async fn run_request_worker(
    path: PathBuf,
    session: Arc<AtomicU64>,
    events: async_channel::Sender<Event>,
    mut requests: mpsc::Receiver<(u64, Command)>,
) {
    while let Some((generation, command)) = requests.recv().await {
        // Queued work from a lost subscription is rejected, never replayed in a new session.
        let read = command.request.read_key().is_some();
        let mut result = if session.load(Ordering::Acquire) == generation {
            run_request(&path, command.request).await
        } else {
            Err(Failure::known("Connection changed. Nothing was submitted."))
        };
        if read && session.load(Ordering::Acquire) != generation {
            result = Err(Failure::known(
                "Connection changed. Refresh this view to try again.",
            ));
        }
        if events.send(Event::Reply(command.id, result)).await.is_err() {
            break;
        }
    }
}

async fn wait_offline_reconnect(
    incoming: &mut mpsc::Receiver<Command>,
    events: &async_channel::Sender<Event>,
) -> bool {
    if events.send(Event::Disconnected).await.is_err() {
        return false;
    }
    handover_ipc::wait_reconnect_rejecting(Duration::from_secs(2), incoming, |command| async move {
        events
            .send(Event::Reply(
                command.id,
                Err(Failure::known(
                    "Handover is offline. Nothing was submitted.",
                )),
            ))
            .await
            .is_ok()
    })
    .await
}

async fn pump_session(
    generation: u64,
    update: &mut mpsc::Receiver<Result<handover_ipc::ServerMessage, handover_ipc::IpcError>>,
    incoming: &mut mpsc::Receiver<Command>,
    execution: &mpsc::Sender<(u64, Command)>,
    events: &async_channel::Sender<Event>,
) -> bool {
    loop {
        tokio::select! {
            message = update.recv() => match message {
                Some(Ok(message)) => {
                    if events.send(Event::State(Box::new(message.payload))).await.is_err() {
                        return false;
                    }
                }
                _ => return true,
            },
            command = incoming.recv() => {
                let Some(command) = command else {
                    return false;
                };
                if let Err(error) = execution.try_send((generation, command)) {
                    let (_, command) = error.into_inner();
                    if events
                        .send(Event::Reply(
                            command.id,
                            Err(Failure::known("Handover is busy. Nothing was submitted; try again shortly.")),
                        ))
                        .await
                        .is_err()
                    {
                        return false;
                    }
                }
            }
        }
    }
}

fn rejection(code: handover_ipc::ErrorCode) -> &'static str {
    use handover_ipc::ErrorCode;
    match code {
        ErrorCode::UnknownDevice | ErrorCode::DeviceDisconnected => {
            "Phone disconnected. Reconnect and try again."
        }
        ErrorCode::DeviceNotPaired => "Pair this device before using this action.",
        ErrorCode::UnsupportedCapability => "This action is not available on this device.",
        ErrorCode::NotificationNotFound => "This notification is no longer available.",
        ErrorCode::BackendUnavailable => "Handover service is unavailable.",
        _ => "Request rejected. Review the current controls and try again.",
    }
}
