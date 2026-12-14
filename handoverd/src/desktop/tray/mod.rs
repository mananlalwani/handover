//! In-process StatusNotifierItem (`org.kde.StatusNotifierItem`) and DBusMenu
//! (`com.canonical.dbusmenu`) system tray integration.

mod icon;
mod menu;
mod sni;

use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::StreamExt;
use handover_core::{AudioStreamPhase, AudioStreamStatus, Device, StateEvent};
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;
use zbus::fdo::DBusProxy;
use zbus::{Connection, Proxy};

use super::{CALL_TIMEOUT, DesktopHost};
use menu::TrayMenu;
use sni::StatusNotifier;

const WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const SNI_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";

#[derive(Clone, Debug, PartialEq, Eq)]
struct TraySummary {
    status_line: String,
    tooltip_body: String,
    unread_conversations: usize,
    connected_peer_id: Option<String>,
    connected_device_name: Option<String>,
    page: Option<(String, String)>,
    audio_streaming: bool,
}

impl TraySummary {
    fn audio_action_changed(&self, status: &AudioStreamStatus) -> bool {
        self.connected_peer_id.as_deref().is_some_and(|peer| {
            status.device_id.as_str().strip_prefix("native:") == Some(peer)
                && self.audio_streaming != (status.state != AudioStreamPhase::Idle)
        })
    }
}

#[derive(Default)]
struct SharedTray {
    revision: u32,
    summary: Option<TraySummary>,
}

fn summarize(host: &DesktopHost) -> TraySummary {
    let (devices, unread) = host.tray_state();
    let streams = crate::native_backend().map_or_else(Vec::new, |native| native.audio_streams());
    let mut summary = build_summary(&devices, &streams, unread);
    summary.page = host.latest_page();
    summary
}

fn build_summary(
    devices: &[Device],
    audio_streams: &[AudioStreamStatus],
    unread_conversations: usize,
) -> TraySummary {
    let connected: Vec<&Device> = devices.iter().filter(|d| d.connected && d.paired).collect();
    let primary = connected.first().copied();
    let status_line = match primary {
        Some(device) => {
            let battery = device.battery.as_ref().map(|b| {
                if b.charging {
                    format!(" · {}% (Charging)", b.percentage())
                } else {
                    format!(" · {}%", b.percentage())
                }
            });
            let extra = if connected.len() > 1 {
                format!(" (+{} more)", connected.len() - 1)
            } else {
                String::new()
            };
            format!("{}{}{}", device.name, battery.unwrap_or_default(), extra)
        }
        None => "No phone connected".into(),
    };
    let tooltip_body = if unread_conversations == 0 {
        status_line.clone()
    } else if unread_conversations == 1 {
        format!("{status_line}\n1 unread conversation")
    } else {
        format!("{status_line}\n{unread_conversations} unread conversations")
    };
    let connected_peer_id =
        primary.and_then(|d| d.id.as_str().strip_prefix("native:").map(str::to_owned));
    let audio_streaming = primary.is_some_and(|device| {
        audio_streams
            .iter()
            .any(|stream| stream.device_id == device.id && stream.state != AudioStreamPhase::Idle)
    });
    TraySummary {
        status_line,
        tooltip_body,
        unread_conversations,
        connected_peer_id,
        connected_device_name: primary.map(|d| d.name.clone()),
        page: None,
        audio_streaming,
    }
}

async fn register_with_watcher(connection: &Connection) {
    let Ok(proxy) = Proxy::new(connection, WATCHER_SERVICE, WATCHER_PATH, WATCHER_SERVICE).await
    else {
        return;
    };
    let _ = timeout(
        CALL_TIMEOUT,
        proxy.call::<_, _, ()>("RegisterStatusNotifierItem", &(SNI_PATH,)),
    )
    .await;
}

pub(crate) async fn run_tray(
    host: DesktopHost,
    connection: Connection,
    mut shutdown: watch::Receiver<bool>,
    quit: watch::Sender<bool>,
) {
    let shared = Arc::new(RwLock::new(SharedTray {
        revision: 1,
        summary: Some(summarize(&host)),
    }));
    let server = connection.object_server();
    if server
        .at(
            SNI_PATH,
            StatusNotifier {
                shared: Arc::clone(&shared),
            },
        )
        .await
        .is_err()
    {
        return;
    }
    if server
        .at(
            MENU_PATH,
            TrayMenu {
                quit,
                host: host.clone(),
                shared: Arc::clone(&shared),
            },
        )
        .await
        .is_err()
    {
        let _ = server.remove::<StatusNotifier, _>(SNI_PATH).await;
        return;
    }
    register_with_watcher(&connection).await;
    let mut watcher_changes = match DBusProxy::new(&connection).await {
        Ok(bus) => bus
            .receive_name_owner_changed_with_args(&[(0, WATCHER_SERVICE)])
            .await
            .ok(),
        Err(_) => None,
    };
    let mut events = host.subscribe();
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(StateEvent::AudioStream(status)) => {
                    let changed = shared.read().unwrap_or_else(std::sync::PoisonError::into_inner)
                        .summary.as_ref().is_none_or(|tray| tray.audio_action_changed(&status));
                    if changed {
                        update_tray(&host, &connection, &shared).await;
                    }
                }
                Ok(
                    StateEvent::Device(_)
                    | StateEvent::PagesChanged | StateEvent::ShareReceived(_) | StateEvent::Messaging(handover_core::MessagingEvent::Account(_) | handover_core::MessagingEvent::Conversation(_) | handover_core::MessagingEvent::Read(_)),
                ) => {
                    update_tray(&host, &connection, &shared).await;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    events = host.subscribe();
                    update_tray(&host, &connection, &shared).await;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            Some(_) = async {
                match watcher_changes.as_mut() {
                    Some(stream) => stream.next().await,
                    None => std::future::pending().await,
                }
            } => {
                tokio::time::sleep(Duration::from_millis(200)).await;
                register_with_watcher(&connection).await;
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }
    let _ = server.remove::<StatusNotifier, _>(SNI_PATH).await;
    let _ = server.remove::<TrayMenu, _>(MENU_PATH).await;
}

async fn update_tray(
    host: &DesktopHost,
    connection: &Connection,
    shared: &Arc<RwLock<SharedTray>>,
) {
    let next = summarize(host);
    let revision = {
        let mut guard = shared
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.summary.as_ref() == Some(&next) {
            return;
        }
        guard.revision = guard.revision.saturating_add(1);
        guard.summary = Some(next);
        guard.revision
    };
    if let Ok(iface) = connection
        .object_server()
        .interface::<_, StatusNotifier>(SNI_PATH)
        .await
    {
        let emitter = iface.signal_emitter();
        let _ = StatusNotifier::new_icon(emitter).await;
        let _ = StatusNotifier::new_tool_tip(emitter).await;
    }
    if let Ok(iface) = connection
        .object_server()
        .interface::<_, TrayMenu>(MENU_PATH)
        .await
    {
        let _ = TrayMenu::layout_updated(iface.signal_emitter(), revision, 0).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handover_core::{BatteryState, DeviceId};
    use std::collections::BTreeSet;

    fn device(id: &str, name: &str, connected: bool, battery: Option<(u8, bool)>) -> Device {
        Device {
            id: DeviceId::new(id),
            name: name.into(),
            connected,
            paired: true,
            battery: battery.map(|(pct, charging)| BatteryState::new(pct, charging).unwrap()),
            connectivity: None,
            capabilities: BTreeSet::new(),
        }
    }

    #[test]
    fn audio_samples_only_refresh_the_tray_when_the_primary_action_changes() {
        let devices = [device("native:abc", "Phone", true, None)];
        let mut status = AudioStreamStatus::idle(DeviceId::new("native:abc"));
        let idle = build_summary(&devices, &[], 0);
        assert!(!idle.audio_action_changed(&status));
        status.state = AudioStreamPhase::Starting;
        assert!(idle.audio_action_changed(&status));
        let active = build_summary(&devices, &[status.clone()], 0);
        status.state = AudioStreamPhase::Streaming;
        status.revision += 1;
        assert!(!active.audio_action_changed(&status));
        status.state = AudioStreamPhase::Idle;
        assert!(active.audio_action_changed(&status));
        status.device_id = DeviceId::new("native:other");
        assert!(!active.audio_action_changed(&status));
    }

    #[test]
    fn summary_formats_disconnected_connected_and_unread_states() {
        let empty = build_summary(&[], &[], 0);
        assert_eq!(empty.status_line, "No phone connected");
        assert!(empty.connected_peer_id.is_none());
        assert!(!empty.audio_streaming);

        let mut stream = AudioStreamStatus::idle(DeviceId::new("native:abc"));
        stream.state = AudioStreamPhase::Streaming;
        let one = build_summary(
            &[device("native:abc", "Pixel 9", true, Some((84, true)))],
            &[stream],
            2,
        );
        assert_eq!(one.status_line, "Pixel 9 · 84% (Charging)");
        assert_eq!(
            one.tooltip_body,
            "Pixel 9 · 84% (Charging)\n2 unread conversations"
        );
        assert_eq!(one.connected_peer_id.as_deref(), Some("abc"));
        assert!(one.audio_streaming);

        let children = menu::build_menu_children(&one);
        assert_eq!(children.len(), 10);

        let pixmap = icon::render_tray_icon(true, false);
        assert_eq!(pixmap.len(), 1);
        assert_eq!(pixmap[0].0, 32);
        assert_eq!(pixmap[0].1, 32);
        assert_eq!(pixmap[0].2.len(), 32 * 32 * 4);
    }
}
