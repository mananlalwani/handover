mod call_audio;
mod call_audio_backend;
mod call_audio_control;
mod clipboard;
mod clipboard_history;
mod clipboard_mirror;
mod custom_commands;
mod desktop;
mod ipc_server;
mod local_cmd;
mod messaging;
mod messaging_archive;
mod messaging_backend;
mod messaging_cache;
mod messaging_workspace;
mod outgoing;
mod presentation;
mod remote_input;
mod screensaver;
mod send_staging;
mod startup;
mod state;
mod storage;
mod transfer_activity;
mod volume;
mod wayland_input;

use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock};

use std::sync::{Arc, RwLock};
use std::time::Duration;

use handover_core::{CallEvent, DeviceEvent, DeviceId, MediaEvent, SharedResource, StateEvent};
use handover_native::NativeBackend;
use ipc_server::{EVENT_CAPACITY, IpcServer};
use messaging::MessagingChange;
use messaging_backend::{MessagingHub, spawn_supervisor};
use state::{DeviceChange, MediaChange, NotificationChange, StateChange, StateStore};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::broadcast;
use tracing::{info, warn};

static NATIVE: OnceLock<NativeBackend> = OnceLock::new();
static ACTIVE_CALLS: Mutex<BTreeSet<DeviceId>> = Mutex::new(BTreeSet::new());
static MIRROR: OnceLock<Arc<clipboard_mirror::Mirror>> = OnceLock::new();
static CLIPBOARD_HISTORY: OnceLock<clipboard_history::ClipboardHistory> = OnceLock::new();

pub(crate) fn mirror() -> Option<Arc<clipboard_mirror::Mirror>> {
    MIRROR.get().cloned()
}

pub(crate) fn clipboard_history() -> &'static clipboard_history::ClipboardHistory {
    CLIPBOARD_HISTORY.get_or_init(clipboard_history::ClipboardHistory::load)
}
/// Explicit desktop inhibitor override from local IPC. `None` follows the
/// automatic policy (any connected native phone or any phone keep-awake
/// request); `Some` forces the inhibitor on or off.
static MANUAL_SCREENSAVER: Mutex<Option<bool>> = Mutex::new(None);

pub(crate) fn native_backend() -> Option<&'static NativeBackend> {
    NATIVE.get()
}

pub(crate) fn set_manual_screensaver(inhibit: Option<bool>) {
    *MANUAL_SCREENSAVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = inhibit;
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    // Read-only version queries and invalid arguments must not initialize state.
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.len() == 1 && (arguments[0] == "--version" || arguments[0] == "-V") {
        println!("handoverd {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if !arguments.is_empty() {
        eprintln!("handoverd accepts only --version; use handoverctl for commands");
        std::process::exit(2);
    }
    let _instance = match handover_ipc::runtime_directory() {
        Ok(directory) => match startup::claim(&directory).await {
            Ok(instance) => instance,
            Err(error) => {
                warn!(%error, "daemon startup rejected");
                std::process::exit(1);
            }
        },
        Err(error) => {
            warn!(%error, "daemon runtime unavailable");
            std::process::exit(1);
        }
    };
    info!("handoverd started");
    let _ = clipboard_history();

    let mut initial_state = StateStore::default();
    if let Err(error) = outgoing::restore(&mut initial_state) {
        warn!(%error, "could not restore outgoing operations");
    }
    if !messaging_cache::disabled()
        && let Err(error) = messaging_cache::restore(&mut initial_state)
    {
        warn!(%error, "could not restore messaging cache");
    }
    if !messaging_cache::disabled() {
        match messaging_workspace::Workspace::open_default() {
            Ok(workspace) => initial_state.message_workspace = workspace,
            Err(_) => warn!("could not open messaging workspace; drafts are held in memory"),
        }
        match messaging_archive::MessageArchive::open_default() {
            Ok(archive) => {
                if let Err(error) = archive
                    .merge(initial_state.messaging().snapshot_messages())
                    .await
                {
                    warn!(%error, "could not seed messaging archive");
                }
                initial_state.message_archive = Some(archive);
            }
            Err(error) => warn!(%error, "could not open messaging archive"),
        }
    }
    // Staged send directories left by crashed runs are orphaned;
    // sweep them at startup. Terminal transfers clean their own.
    let staged = crate::send_staging::sweep_startup();
    if staged > 0 {
        info!(staged, "swept orphaned send-staging directories");
    }
    // Imported attachments are transient transfer data. Sweep debris
    // from crashed runs at startup so the directory stays bounded.
    // Retention matches the admission limits: 30 days, 512 MiB,
    // 1,024 files, oldest first.
    match handover_google_messages::staging::imported_staging_directory() {
        Ok(directory) => {
            match handover_google_messages::staging::sweep_directory(
                &directory,
                std::time::Duration::from_secs(30 * 24 * 60 * 60),
                512 * 1024 * 1024,
                1024,
            ) {
                Ok(0) => {}
                Ok(removed) => info!(removed, "swept imported attachments"),
                Err(error) => warn!(%error, "sweeping imported attachments failed"),
            }
        }
        Err(error) => warn!(%error, "imported staging directory unavailable"),
    }
    // Same for the daemon-owned staging root (outbound send copies
    // and loopback staging): 7 days, 256 MiB.
    match handover_google_messages::staging::default_staging_directory() {
        Ok(directory) => {
            match handover_google_messages::staging::sweep_directory(
                &directory,
                std::time::Duration::from_secs(7 * 24 * 60 * 60),
                256 * 1024 * 1024,
                4096,
            ) {
                Ok(0) => {}
                Ok(removed) => info!(removed, "swept staged attachments"),
                Err(error) => warn!(%error, "sweeping staged attachments failed"),
            }
        }
        Err(error) => warn!(%error, "staging directory unavailable"),
    }
    let state = Arc::new(RwLock::new(initial_state));
    if let Err(error) = outgoing::persist(&state).await {
        warn!(%error, "could not persist restored outgoing operations");
    }
    let (events, _) = broadcast::channel(EVENT_CAPACITY);
    call_audio_control::start(state.clone(), events.clone());
    tokio::spawn(transfer_activity::expire_pages(
        state.clone(),
        events.clone(),
    ));
    tokio::spawn(outgoing::run_expiry(Arc::clone(&state), events.clone()));
    let mirror = Arc::new(clipboard_mirror::Mirror::new(
        clipboard_mirror::enabled_from_env(
            std::env::var_os("HANDOVER_CLIPBOARD_MIRROR").as_deref(),
        ),
    ));
    let _ = MIRROR.set(Arc::clone(&mirror));
    tokio::spawn(clipboard_mirror::run(
        Arc::clone(&mirror),
        Arc::clone(&state),
    ));
    match NativeBackend::default_directory()
        .and_then(NativeBackend::open)
        .and_then(NativeBackend::use_desktop_downloads)
    {
        Ok(native) => {
            for device in native.remembered_devices() {
                apply_backend_event(
                    &state,
                    &events,
                    StateEvent::Device(DeviceEvent::Added(device)),
                );
            }
            for download in native.restored_downloads() {
                apply_backend_event(&state, &events, StateEvent::FileDownload(download));
            }
            let _ = NATIVE.set(native.clone());
            let native_state = Arc::clone(&state);
            let native_events = events.clone();
            let runtime = tokio::runtime::Handle::current();
            #[cfg(debug_assertions)]
            let smoke_port = std::env::var("HANDOVER_NATIVE_SMOKE_PORT")
                .ok()
                .and_then(|value| value.parse::<u16>().ok())
                .filter(|port| *port != 0);
            std::thread::spawn(move || {
                let callback = Arc::new(move |event| {
                    // Native callbacks run on OS threads. Cache and outgoing
                    // persistence must schedule work on the daemon's runtime.
                    let _entered = runtime.enter();
                    apply_backend_event(&native_state, &native_events, event)
                });
                #[cfg(debug_assertions)]
                let result = match smoke_port {
                    Some(port) => native.run_on_port(port, callback),
                    None => native.run(callback),
                };
                #[cfg(not(debug_assertions))]
                let result = native.run(callback);
                if let Err(error) = result {
                    warn!(%error, "native backend stopped");
                }
            });
        }
        Err(error) => warn!(%error, "native backend unavailable"),
    }
    let server = match IpcServer::bind(Arc::clone(&state), events.clone()).await {
        Ok(server) => server,
        Err(error) => {
            warn!(%error, "failed to start IPC server");
            return;
        }
    };
    // Messaging helper supervision is optional and isolated: when no helper
    // binary is configured the subsystem stays dormant and every other
    // backend keeps working. A dead helper only marks its own accounts
    // offline.
    let messaging_hub = MessagingHub::new();
    spawn_supervisor(Arc::clone(&state), events.clone(), messaging_hub.clone());
    let server = server.with_messaging(messaging_hub.clone());
    let (desktop_shutdown, mut desktop_shutdown_rx) = tokio::sync::watch::channel(false);
    let desktop_task = Some(desktop::spawn(
        desktop::DesktopHost::new(Arc::clone(&state), events.clone())
            .with_messaging(messaging_hub.clone()),
        desktop_shutdown.clone(),
    ));
    tokio::select! {
        result = server.run() => {
            if let Err(error) = result {
                warn!(%error, "IPC server stopped");
            }
        }
        _ = desktop_shutdown_rx.wait_for(|quit| *quit) => {}
        result = shutdown_signal() => {
            if let Err(error) = result {
                warn!(%error, "failed to listen for shutdown signal");
            }
        }
    }
    let _ = desktop_shutdown.send(true);
    if let Some(task) = desktop_task {
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }
    // Graceful shutdown also stops the messaging helper so it does not
    // outlive the daemon. An unclean kill can still orphan the helper; the
    // next supervisor generation replaces it on restart.
    if let Some(native) = native_backend() {
        native.stop_all_audio();
    }
    call_audio_control::shutdown().await;
    messaging_hub.shutdown().await;
    if let Err(error) = outgoing::persist(&state).await {
        warn!(%error, "could not flush outgoing operations");
    }
    if let Err(error) = messaging_cache::flush(&state).await {
        warn!(%error, "could not flush messaging cache");
    }
    screensaver::update(false);
    tokio::time::sleep(Duration::from_millis(300)).await;
    info!("handoverd stopped");
}

async fn shutdown_signal() -> std::io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;

    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

/// Publish an event that is already reflected in state (used for
/// reconciled windows, where re-applying would suppress the broadcast).
pub(crate) fn publish_event(events: &broadcast::Sender<StateEvent>, event: StateEvent) {
    let _subscriber_count = events.send(event);
}

fn apply_backend_event(
    state: &Arc<RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    event: StateEvent,
) {
    // Both snapshots are owned by the native audio backend. Publishing a
    // diagnostics sample must not block on unrelated StateStore writes.
    if matches!(
        &event,
        StateEvent::AudioStream(_) | StateEvent::AudioControlsUpdated(_)
    ) {
        publish_event(events, event);
        return;
    }
    if let StateEvent::AudioControlRequest {
        device_id,
        request_id,
        change,
    } = &event
    {
        let effect = local_cmd::Effect::NativeAudioControls {
            device_id: device_id.clone(),
            request_id: request_id.clone(),
            change: change.clone(),
            events: events.clone(),
        };
        if !local_cmd::submit_request(effect)
            && let Some(native) = native_backend()
        {
            let noop: Arc<dyn Fn(StateEvent) + Send + Sync> = Arc::new(|_| {});
            native.reply_audio_controls(
                device_id,
                request_id.clone(),
                Err(handover_core::AudioControlFailure::Unavailable),
                &noop,
            );
        }
        return;
    }
    if let StateEvent::ShareResult(result) = &event {
        // Terminal share state: drop any staged send directory.
        send_staging::release(&result.transfer_id);
    }
    if let StateEvent::RemoteDesktopControl { session_id, action } = &event {
        local_cmd::submit(local_cmd::Effect::RemoteDesktopControl {
            session_id: session_id.clone(),
            action: action.clone(),
        });
        return;
    }
    if let StateEvent::Presentation(command) = &event {
        local_cmd::submit(local_cmd::Effect::Presentation(command.clone()));
    }
    if let StateEvent::DesktopPlaybackToggle {
        device_id,
        stream_id,
        playback,
        request_id,
    } = &event
    {
        let effect = local_cmd::Effect::DesktopPlaybackToggle {
            device_id: device_id.clone(),
            stream_id: stream_id.clone(),
            playback: playback.clone(),
            request_id: request_id.clone(),
        };
        if !local_cmd::submit_request(effect)
            && let Some(native) = native_backend()
        {
            native.reply_audio_playback(device_id, request_id.clone(), false);
        }
    }
    if let StateEvent::Volume(command) = &event {
        local_cmd::submit(local_cmd::Effect::Volume(command.clone()));
    }
    if let StateEvent::Clipboard(text) = &event {
        if let Err(error) = clipboard_history().record_phone_text(&text.text) {
            warn!(%error, "could not persist clipboard history");
        }
        local_cmd::submit(local_cmd::Effect::ClipboardText(text.clone()));
    }
    if let StateEvent::ClipboardFile(file) = &event {
        local_cmd::submit(local_cmd::Effect::ClipboardFile(file.clone()));
    }
    if let StateEvent::RemoteInput(command) = &event {
        local_cmd::submit(local_cmd::Effect::RemoteInput(command.clone()));
    }
    let call_started = match &event {
        StateEvent::Call(CallEvent::Updated(call))
            if call.phase == handover_core::CallPhase::OffHook =>
        {
            ACTIVE_CALLS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(call.device_id.clone())
        }
        StateEvent::Call(CallEvent::Updated(call)) => {
            ACTIVE_CALLS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&call.device_id);
            false
        }
        StateEvent::Call(CallEvent::Removed(id)) => {
            ACTIVE_CALLS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(id);
            false
        }
        _ => false,
    };
    let media_device = match &event {
        StateEvent::Device(DeviceEvent::Removed(id)) => Some(id),
        StateEvent::Device(DeviceEvent::Updated(device)) if !device.connected || !device.paired => {
            Some(&device.id)
        }
        _ => None,
    };
    if let Some(device_id) = media_device {
        let remove_contacts = matches!(
            &event,
            StateEvent::Device(DeviceEvent::Removed(_))
                | StateEvent::Device(DeviceEvent::Updated(handover_core::Device {
                    paired: false,
                    ..
                }))
        );
        if is_native_device(device_id) && remove_contacts {
            apply_backend_event(
                state,
                events,
                StateEvent::Contacts(handover_core::ContactsEvent::Removed(device_id.clone())),
            );
        }
        apply_backend_event(
            state,
            events,
            StateEvent::Call(handover_core::CallEvent::Removed(device_id.clone())),
        );
        let sessions = state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .media_sessions();
        for session in sessions
            .into_iter()
            .filter(|session| &session.id.device_id == device_id)
        {
            apply_backend_event(
                state,
                events,
                StateEvent::Media(MediaEvent::Removed(session.id)),
            );
        }
    }
    let inhibitor_event = matches!(
        &event,
        StateEvent::Device(_)
            | StateEvent::DeviceCommandResult(handover_core::DeviceCommandResult {
                action: handover_core::DeviceCommandAction::Screensaver,
                ..
            })
    );
    let call_audio_event = matches!(
        &event,
        StateEvent::Call(_)
            | StateEvent::Device(
                handover_core::DeviceEvent::Added(_) | handover_core::DeviceEvent::Removed(_)
            )
    );
    // Typing, delivery and pairing updates have no representation in the cache.
    use handover_core::{ContactsEvent, MessagingEvent};
    let messaging_event = matches!(
        &event,
        StateEvent::Messaging(
            MessagingEvent::Account(_)
                | MessagingEvent::Conversation(_)
                | MessagingEvent::Message(_)
                | MessagingEvent::Read(_)
        ) | StateEvent::Contacts(ContactsEvent::Synced { .. } | ContactsEvent::Removed(_))
    );
    let outgoing_event = matches!(
        &event,
        StateEvent::Messaging(
            handover_core::MessagingEvent::Outgoing(_)
                | handover_core::MessagingEvent::OutgoingRemoved(_)
                | handover_core::MessagingEvent::Account(
                    handover_core::MessagingAccountEvent::Removed(_)
                )
        )
    );
    let has_receivers = events.receiver_count() > 0;
    let published = has_receivers.then(|| match &event {
        StateEvent::Contacts(ContactsEvent::Synced {
            device_id,
            contacts,
        }) => StateEvent::Contacts(ContactsEvent::Changed {
            device_id: device_id.clone(),
            count: contacts.len(),
        }),
        _ => event.clone(),
    });
    let outcome = state
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .apply(event);
    if outcome.changed && call_audio_event {
        call_audio_control::notify();
    }
    for change in outcome.changes {
        log_change(change);
    }
    if outcome.changed {
        if let Some(published) = published {
            let _subscriber_count = events.send(published);
        }
        if outgoing_event {
            outgoing::schedule_persist(state);
        }
        if messaging_event && let Err(error) = messaging_cache::persist(state) {
            warn!(%error, "could not persist messaging cache");
        }
    }
    if inhibitor_event {
        if let Some(mirror) = MIRROR.get() {
            let guard = state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            mirror.set_connected(guard.native_connected());
        }
        refresh_screensaver(state);
    }
    if call_started {
        pause_desktop_media();
    }
}

/// Recompute the desktop idle inhibitor from connection state, phone
/// keep-awake requests, and the explicit local override.
pub(crate) fn refresh_screensaver(state: &Arc<RwLock<StateStore>>) {
    let native_connected = state
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .native_connected();
    let phone_requests =
        native_backend().is_some_and(|native| !native.phone_screensaver_requests().is_empty());
    let manual = *MANUAL_SCREENSAVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let inhibit_on_connect = std::env::var_os("HANDOVER_INHIBIT_ON_CONNECT").as_deref()
        != Some(std::ffi::OsStr::new("0"));
    screensaver::update(
        manual.unwrap_or((inhibit_on_connect && native_connected) || phone_requests),
    );
}

fn pause_desktop_media() {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async {
            // Pause local MPRIS players without sending a pause back through
            // Handover's MPRIS proxy to a phone.
            let _ = tokio::task::spawn_blocking(|| {
                let mut command = std::process::Command::new("playerctl");
                command.args(["--all-players", "--ignore-player=handover", "pause"]);
                local_cmd::status_timeout(&mut command)
            })
            .await;
        });
    }
}

/// Native device IDs use the `native:` namespace.
fn is_native_device(id: &DeviceId) -> bool {
    id.as_str().starts_with("native:")
}

fn log_change(change: StateChange) {
    match change {
        StateChange::Device(change) => log_device_change(change),
        StateChange::Notification(change) => log_notification_change(change),
        StateChange::Media(change) => log_media_change(change),
        StateChange::Call(call) => {
            tracing::debug!(device_id = %call.device_id, "call state changed")
        }
        StateChange::CallRemoved(id) => tracing::debug!(device_id = %id, "call state unavailable"),
        StateChange::CallCommandResult(result) => tracing::debug!(
            device_id = %result.device_id,
            request_id = %result.request_id,
            action = ?result.action,
            accepted = result.accepted,
            failure = ?result.failure,
            "phone call command result"
        ),
        StateChange::DeviceVolume(_)
        | StateChange::DeviceVolumeResult(_)
        | StateChange::CallAudioControls(_) => {}
        StateChange::DeviceCommandResult(result) => info!(
            device_id = %result.device_id,
            request_id = %result.request_id,
            action = ?result.action,
            accepted = result.accepted,
            failure = ?result.failure,
            "device command result"
        ),
        StateChange::ShareReceived(share) => {
            let kind = match share.resource {
                SharedResource::File { .. } => "file",
                SharedResource::Url { .. } => "url",
                SharedResource::Page { .. } => "page",
            };
            info!(device_id = %share.device_id, kind, "share received");
        }
        StateChange::ShareProgress(progress) => tracing::debug!(
            device_id = %progress.device_id,
            transfer_id = %progress.transfer_id,
            bytes_sent = progress.bytes_sent,
            total_bytes = progress.total_bytes,
            "share progress"
        ),
        StateChange::ShareResult(result) => {
            info!(device_id = %result.device_id, transfer_id = %result.transfer_id,
                status = ?result.status, reason = ?result.reason, "share result");
        }
        StateChange::FileDownload(_) => {}
        StateChange::Filesystem(result) => {
            info!(device_id = %result.device_id, request_id = %result.request_id,
                entries = result.entries.len(), failed = result.failure.is_some(),
                "filesystem listing result");
        }
        StateChange::Messaging(change) => log_messaging_change(change),
    }
}

/// Messaging log fields are ids, counts, and delivery state only. Message
/// bodies, titles, names, addresses, and staged paths never enter logs.
pub(crate) fn log_messaging_change(change: MessagingChange) {
    match change {
        MessagingChange::Outgoing(id) | MessagingChange::OutgoingRemoved(id) => {
            info!(operation_id = %id, "outgoing operation changed");
        }
        MessagingChange::AccountAdded(id) | MessagingChange::AccountUpdated(id) => {
            info!(account_id = %id, "messaging account updated")
        }
        MessagingChange::AccountRemoved(id) => {
            info!(account_id = %id, "messaging account removed")
        }
        MessagingChange::ConversationAdded(id) | MessagingChange::ConversationUpdated(id) => {
            info!(conversation_id = %id, "conversation updated")
        }
        MessagingChange::ConversationRemoved(id) => {
            info!(conversation_id = %id, "conversation removed")
        }
        MessagingChange::MessageAdded(id) => {
            info!(message_id = %id, "message added")
        }
        MessagingChange::MessageUpdated(id) => {
            tracing::debug!(message_id = %id, "message updated")
        }
        MessagingChange::MessageRemoved(id) => {
            info!(message_id = %id, "message removed")
        }
        MessagingChange::Status(update) => {
            info!(message_id = %update.message_id, status = ?update.status, "message status")
        }
        MessagingChange::Typing(id) => {
            tracing::debug!(conversation_id = %id, "typing state")
        }
        MessagingChange::TypingCleared(id) => {
            tracing::debug!(conversation_id = %id, "typing cleared")
        }
        MessagingChange::Read(id) => {
            tracing::debug!(conversation_id = %id, "read state")
        }
        MessagingChange::Pairing(id) => {
            info!(account_id = %id, "pairing verification requested")
        }
    }
}

fn log_media_change(change: MediaChange) {
    match change {
        MediaChange::Added(id) => {
            info!(device_id = %id.device_id, player_id = %id.player_id, "media session added")
        }
        MediaChange::Updated(id) => {
            tracing::debug!(device_id = %id.device_id, player_id = %id.player_id, "media session updated")
        }
        MediaChange::Removed(id) => {
            info!(device_id = %id.device_id, player_id = %id.player_id, "media session removed")
        }
    }
}

fn log_device_change(change: DeviceChange) {
    match change {
        DeviceChange::Discovered { id, name, paired } => {
            info!(device_id = %id, device_name = name, paired, "device discovered");
        }
        DeviceChange::NameChanged { id, old, new } => {
            info!(device_id = %id, old_name = old, device_name = new, "device name changed");
        }
        DeviceChange::Connected { id, name } => {
            info!(device_id = %id, device_name = name, "device connected");
        }
        DeviceChange::Disconnected { id, name } => {
            info!(device_id = %id, device_name = name, "device disconnected");
        }
        DeviceChange::PairingChanged { id, name, paired } => {
            info!(device_id = %id, device_name = name, paired, "device pairing changed");
        }
        DeviceChange::BatteryChanged { id, name, battery } => match battery {
            Some(battery) => info!(
                device_id = %id,
                device_name = name,
                percentage = battery.percentage(),
                charging = battery.charging,
                "battery updated"
            ),
            None => info!(device_id = %id, device_name = name, "battery unavailable"),
        },
        DeviceChange::Removed { id, name } => {
            info!(device_id = %id, device_name = name, "device removed");
        }
    }
}

fn log_notification_change(change: NotificationChange) {
    match change {
        NotificationChange::Added(notification) => info!(
            notification_id = %notification.id,
            device_id = %notification.id.device_id,
            app_name = notification.app_name,
            "notification added"
        ),
        NotificationChange::Updated(notification) => info!(
            notification_id = %notification.id,
            device_id = %notification.id.device_id,
            app_name = notification.app_name,
            "notification updated"
        ),
        NotificationChange::Removed { id, app_name } => info!(
            notification_id = %id,
            device_id = %id.device_id,
            app_name,
            "notification removed"
        ),
    }
}

#[cfg(test)]
mod native_state_tests {
    use super::*;
    use handover_core::{
        Capability, Device, DeviceId, MediaEvent, MediaSession, MediaSessionId, Notification,
        NotificationEvent, NotificationId, PlaybackState,
    };
    use std::collections::BTreeSet;

    fn device(id: &str, capabilities: BTreeSet<Capability>) -> Device {
        Device {
            id: DeviceId::new(id),
            name: id.into(),
            connected: true,
            paired: true,
            battery: None,
            connectivity: None,
            capabilities,
        }
    }

    fn notification(device_id: &str, local_id: &str) -> Notification {
        Notification {
            id: NotificationId::new(DeviceId::new(device_id), local_id),
            app_name: "Example".into(),
            title: "Hello".into(),
            body: "World".into(),
            icon_path: None,
            clearable: true,
            actions: vec![],
            reply_supported: false,
            progress: None,
        }
    }

    fn media_session(device_id: &str, player_id: &str) -> MediaSession {
        MediaSession {
            id: MediaSessionId::new(DeviceId::new(device_id), player_id),
            application: "Example Music".into(),
            title: Some("Test track".into()),
            artist: None,
            album: None,
            playback: PlaybackState::Playing,
            position_ms: None,
            duration_ms: None,
            volume_percent: None,
            controls: BTreeSet::from([handover_core::MediaControl::Pause]),
        }
    }

    #[test]
    fn audio_updates_reach_subscribers_while_the_state_store_is_busy() {
        let state = Arc::new(RwLock::new(StateStore::default()));
        let (events, mut receiver) = broadcast::channel(4);
        let busy = state.write().unwrap();
        let backend_state = state.clone();
        let (done, completed) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut status = handover_core::AudioStreamStatus::idle(DeviceId::new("native:phone"));
            status.state = handover_core::AudioStreamPhase::Streaming;
            for revision in 1..=2 {
                status.revision = revision;
                apply_backend_event(
                    &backend_state,
                    &events,
                    StateEvent::AudioStream(status.clone()),
                );
            }
            done.send(()).unwrap();
        });
        let result = completed.recv_timeout(std::time::Duration::from_secs(2));
        drop(busy);
        worker.join().unwrap();
        result.expect("audio publication blocked on StateStore");
        for revision in 1..=2 {
            assert!(
                matches!(receiver.try_recv(), Ok(StateEvent::AudioStream(status)) if status.revision == revision)
            );
        }
    }

    #[tokio::test]
    async fn paired_phone_disconnect_keeps_contact_names_for_messages() {
        let (state, events) = populated_state();
        let id = handover_core::DeviceId::new("native:cert");
        let contacts = vec![handover_core::Contact {
            device_id: id.clone(),
            local_id: "fixture".into(),
            display_name: "Saved name".into(),
            phones: vec!["+15555550100".into()],
            emails: Vec::new(),
            photo: None,
        }];
        apply_backend_event(
            &state,
            &events,
            StateEvent::Contacts(handover_core::ContactsEvent::Synced {
                device_id: id.clone(),
                contacts: contacts.clone(),
            }),
        );
        let mut device = state
            .read()
            .unwrap()
            .snapshot()
            .devices
            .into_iter()
            .find(|device| device.id == id)
            .unwrap();
        device.connected = false;
        apply_backend_event(
            &state,
            &events,
            StateEvent::Device(DeviceEvent::Updated(device.clone())),
        );
        assert_eq!(state.read().unwrap().contacts(), contacts);
        device.paired = false;
        apply_backend_event(
            &state,
            &events,
            StateEvent::Device(DeviceEvent::Updated(device)),
        );
        assert!(state.read().unwrap().contacts().is_empty());
    }

    fn populated_state() -> (Arc<RwLock<StateStore>>, broadcast::Sender<StateEvent>) {
        let state = Arc::new(RwLock::new(StateStore::default()));
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let id = "native:cert";
        apply_backend_event(
            &state,
            &events,
            StateEvent::Device(DeviceEvent::Added(device(
                id,
                BTreeSet::from([Capability::Notifications, Capability::Media]),
            ))),
        );
        apply_backend_event(
            &state,
            &events,
            StateEvent::Notification(NotificationEvent::Added(notification(id, "n1"))),
        );
        apply_backend_event(
            &state,
            &events,
            StateEvent::Media(MediaEvent::Added(media_session(id, "player"))),
        );
        (state, events)
    }

    #[test]
    fn native_disconnect_removes_its_notifications_and_media() {
        let (state, events) = populated_state();
        for event in [
            StateEvent::Notification(NotificationEvent::Removed(NotificationId::new(
                DeviceId::new("native:cert"),
                "n1",
            ))),
            StateEvent::Media(MediaEvent::Removed(MediaSessionId::new(
                DeviceId::new("native:cert"),
                "player",
            ))),
            StateEvent::Device(DeviceEvent::Removed(DeviceId::new("native:cert"))),
        ] {
            apply_backend_event(&state, &events, event);
        }

        let snapshot = state.read().unwrap().snapshot();
        assert!(snapshot.devices.is_empty());
        assert!(snapshot.notifications.is_empty());
        assert!(snapshot.media_sessions.is_empty());
    }
}
