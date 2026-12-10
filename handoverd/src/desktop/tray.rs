//! In-process StatusNotifierItem (`org.kde.StatusNotifierItem`) and DBusMenu
//! (`com.canonical.dbusmenu`) system tray integration.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::StreamExt;
use handover_core::{AudioStreamPhase, AudioStreamStatus, Device, StateEvent};
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;
use zbus::fdo::DBusProxy;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, Proxy, interface};

use super::{CALL_TIMEOUT, DesktopHost};

const WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const SNI_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";

const MENU_STATUS: i32 = 1;
const MENU_OPEN_HANDOVER: i32 = 2;
const MENU_OPEN_MESSAGES: i32 = 3;
const MENU_SEND_FILE: i32 = 4;
const MENU_SEPARATOR: i32 = 5;
const MENU_SEND_CLIPBOARD: i32 = 6;
const MENU_TOGGLE_AUDIO: i32 = 7;
const MENU_RING_PHONE: i32 = 8;

type MenuItem = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);
type IconPixmapEntry = (i32, i32, Vec<u8>);
type ToolTip = (String, Vec<IconPixmapEntry>, String, String);

/// Renders a crisp 32x32 ARGB32 (network byte order) smartphone tray icon.
/// Uses a light foreground with a subtle dark halo so it stays legible on both
/// dark (Quickshell/Hyprland) and light panels.
fn render_tray_icon(connected: bool, unread: bool) -> Vec<IconPixmapEntry> {
    const SIZE: usize = 32;
    let mut pixels = vec![0u8; SIZE * SIZE * 4];
    let mut put = |x: usize, y: usize, a: u8, r: u8, g: u8, b: u8| {
        if x < SIZE && y < SIZE {
            let idx = (y * SIZE + x) * 4;
            pixels[idx] = a;
            pixels[idx + 1] = r;
            pixels[idx + 2] = g;
            pixels[idx + 3] = b;
        }
    };

    // Phone silhouette centered in 32x32: x in 7..25, y in 3..29.
    let (fg_r, fg_g, fg_b) = if connected {
        (0xf0, 0xf4, 0xf8)
    } else {
        (0x9a, 0xa4, 0xb2)
    };
    let (bg_a, bg_r, bg_g, bg_b) = (0xd0, 0x16, 0x1b, 0x22);

    for y in 3..29usize {
        for x in 7..25usize {
            // Round the 4 outer corners by skipping corner pixels.
            let corner = (x == 7 || x == 24) && (y == 3 || y == 28);
            if corner {
                continue;
            }
            let border = x == 7
                || x == 8
                || x == 23
                || x == 24
                || y == 3
                || y == 4
                || y == 27
                || y == 28
                || ((x == 9 || x == 22) && (y == 5 || y == 26));
            if border {
                put(x, y, 0xff, fg_r, fg_g, fg_b);
            } else {
                put(x, y, bg_a, bg_r, bg_g, bg_b);
            }
        }
    }

    // Speaker notch at top (y = 6, x = 14..18) and home bar at bottom (y = 25, x = 13..19).
    for x in 14..18 {
        put(x, 6, 0xff, fg_r, fg_g, fg_b);
    }
    for x in 13..19 {
        put(x, 25, 0xff, fg_r, fg_g, fg_b);
    }

    // Status badge in top-right corner: accent dot for unread messages, green dot when connected.
    if unread || connected {
        let (dr, dg, db) = if unread {
            (0x38, 0xbd, 0xf8)
        } else {
            (0x4a, 0xde, 0x80)
        };
        let cx = 24i32;
        let cy = 7i32;
        for dy in -4..=4i32 {
            for dx in -4..=4i32 {
                let dist2 = dx * dx + dy * dy;
                let px = (cx + dx) as usize;
                let py = (cy + dy) as usize;
                if dist2 <= 9 {
                    put(px, py, 0xff, dr, dg, db);
                } else if dist2 <= 16 {
                    put(px, py, 0xe0, 0x16, 0x1b, 0x22);
                }
            }
        }
    }

    vec![(SIZE as i32, SIZE as i32, pixels)]
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TraySummary {
    status_line: String,
    tooltip_body: String,
    unread_conversations: usize,
    connected_peer_id: Option<String>,
    connected_device_name: Option<String>,
    audio_streaming: bool,
}

#[derive(Default)]
struct SharedTray {
    revision: u32,
    summary: Option<TraySummary>,
}

struct StatusNotifier {
    shared: Arc<RwLock<SharedTray>>,
}

struct TrayMenu {
    host: DesktopHost,
    shared: Arc<RwLock<SharedTray>>,
}

fn summarize(host: &DesktopHost) -> TraySummary {
    let snapshot = host.snapshot();
    let (_, conversations, read_states) = host.messaging_snapshot();
    let mut unread = HashSet::new();
    for state in &read_states {
        if state.unread {
            unread.insert(state.conversation_id.clone());
        }
    }
    for conv in &conversations {
        if conv.unread_count.is_some_and(|n| n > 0)
            && !read_states.iter().any(|r| r.conversation_id == conv.id)
        {
            unread.insert(conv.id.clone());
        }
    }
    let streams = crate::native_backend().map_or_else(Vec::new, |native| native.audio_streams());
    build_summary(&snapshot.devices, &streams, unread.len())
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
        audio_streaming,
    }
}

fn launcher_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("HANDOVER_GUI_BIN").filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for name in ["handover-gui", "handover-control"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from("handover-gui")
}

fn launch_ui(args: &[&str]) {
    let exe = launcher_exe();
    let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    tokio::spawn(async move {
        let mut command = tokio::process::Command::new(exe);
        command
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let _ = command.spawn();
    });
}

fn send_clipboard_to_peer(peer_id: String) {
    tokio::spawn(async move {
        let Some(text) = crate::clipboard::read_text_mime("text/plain").await else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let Some(native) = crate::native_backend() else {
            return;
        };
        let _ = native.clipboard_set(&peer_id, &text, None, None);
    });
}

fn to_owned_value(value: Value<'_>) -> OwnedValue {
    value
        .try_to_owned()
        .unwrap_or_else(|_| OwnedValue::from(0i32))
}

fn menu_item_props(label: &str, enabled: bool) -> HashMap<String, OwnedValue> {
    let mut props = HashMap::new();
    props.insert("label".into(), to_owned_value(Value::from(label)));
    props.insert("enabled".into(), to_owned_value(Value::from(enabled)));
    props.insert("visible".into(), to_owned_value(Value::from(true)));
    props
}

fn menu_separator_props() -> HashMap<String, OwnedValue> {
    let mut props = HashMap::new();
    props.insert("type".into(), to_owned_value(Value::from("separator")));
    props.insert("visible".into(), to_owned_value(Value::from(true)));
    props
}

fn build_menu_children(summary: &TraySummary) -> Vec<OwnedValue> {
    let messages_label = if summary.unread_conversations == 0 {
        "Open Messages".to_owned()
    } else {
        format!("Open Messages ({})", summary.unread_conversations)
    };
    let clipboard_label = match &summary.connected_device_name {
        Some(name) => format!("Send Clipboard to {name}"),
        None => "Send Clipboard to Phone".to_owned(),
    };
    let audio_label = if summary.audio_streaming {
        "Stop Laptop Audio".to_owned()
    } else {
        match &summary.connected_device_name {
            Some(name) => format!("Stream Laptop Audio to {name}"),
            None => "Stream Laptop Audio".to_owned(),
        }
    };
    let ring_label = match &summary.connected_device_name {
        Some(name) => format!("Ring {name}"),
        None => "Ring Phone".to_owned(),
    };
    let has_peer = summary.connected_peer_id.is_some();
    let items: Vec<MenuItem> = vec![
        (
            MENU_STATUS,
            menu_item_props(&summary.status_line, false),
            Vec::new(),
        ),
        (
            MENU_OPEN_HANDOVER,
            menu_item_props("Open Handover", true),
            Vec::new(),
        ),
        (
            MENU_OPEN_MESSAGES,
            menu_item_props(&messages_label, true),
            Vec::new(),
        ),
        (
            MENU_SEND_FILE,
            menu_item_props("Send File or Link…", true),
            Vec::new(),
        ),
        (MENU_SEPARATOR, menu_separator_props(), Vec::new()),
        (
            MENU_SEND_CLIPBOARD,
            menu_item_props(&clipboard_label, has_peer),
            Vec::new(),
        ),
        (
            MENU_TOGGLE_AUDIO,
            menu_item_props(&audio_label, has_peer),
            Vec::new(),
        ),
        (
            MENU_RING_PHONE,
            menu_item_props(&ring_label, has_peer),
            Vec::new(),
        ),
    ];
    items
        .into_iter()
        .map(|item| to_owned_value(Value::from(item)))
        .collect()
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifier {
    #[zbus(property)]
    fn category(&self) -> &str {
        "Communications"
    }

    #[zbus(property)]
    fn id(&self) -> String {
        handover_core::channel::application_id("handover", "handover-dev").to_owned()
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "Handover"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<IconPixmapEntry> {
        let (connected, unread) = self
            .shared
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .summary
            .as_ref()
            .map(|s| (s.connected_peer_id.is_some(), s.unread_conversations > 0))
            .unwrap_or((false, false));
        render_tray_icon(connected, unread)
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Vec<IconPixmapEntry> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<IconPixmapEntry> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_movie_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        ObjectPath::try_from(MENU_PATH)
            .expect("static menu path")
            .into()
    }

    #[zbus(property)]
    fn tool_tip(&self) -> ToolTip {
        let (title, body) = self
            .shared
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .summary
            .as_ref()
            .map(|s| {
                (
                    format!("Handover · {}", s.status_line),
                    s.tooltip_body.clone(),
                )
            })
            .unwrap_or_else(|| ("Handover".into(), "Handover".into()));
        (String::new(), Vec::new(), title, body)
    }

    fn activate(&self, _x: i32, _y: i32) {
        launch_ui(&[]);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        launch_ui(&["--messages"]);
    }

    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

#[interface(name = "com.canonical.dbusmenu")]
impl TrayMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, MenuItem) {
        let guard = self
            .shared
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let revision = guard.revision;
        let summary = guard
            .summary
            .clone()
            .unwrap_or_else(|| build_summary(&[], &[], 0));
        if parent_id != 0 {
            return (revision, (parent_id, HashMap::new(), Vec::new()));
        }
        let mut root_props = HashMap::new();
        root_props.insert(
            "children-display".into(),
            to_owned_value(Value::from("submenu")),
        );
        (revision, (0, root_props, build_menu_children(&summary)))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let guard = self
            .shared
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let summary = guard
            .summary
            .clone()
            .unwrap_or_else(|| build_summary(&[], &[], 0));
        ids.into_iter()
            .map(|id| (id, self.props_for(id, &summary)))
            .collect()
    }

    fn get_property(&self, id: i32, name: &str) -> OwnedValue {
        let guard = self
            .shared
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let summary = guard
            .summary
            .clone()
            .unwrap_or_else(|| build_summary(&[], &[], 0));
        self.props_for(id, &summary)
            .remove(name)
            .unwrap_or_else(|| to_owned_value(Value::from("")))
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        for (id, event_id, _data, _timestamp) in events {
            if event_id == "clicked" {
                self.handle_click(id);
            }
        }
        Vec::new()
    }

    fn event(&self, id: i32, event_id: &str, _data: Value<'_>, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        self.handle_click(id);
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

impl TrayMenu {
    fn handle_click(&self, id: i32) {
        match id {
            MENU_OPEN_HANDOVER => launch_ui(&[]),
            MENU_OPEN_MESSAGES => launch_ui(&["--messages"]),
            MENU_SEND_FILE => launch_ui(&["--send"]),
            MENU_SEND_CLIPBOARD => {
                let peer = self
                    .shared
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .summary
                    .as_ref()
                    .and_then(|s| s.connected_peer_id.clone());
                if let Some(peer) = peer {
                    send_clipboard_to_peer(peer);
                }
            }
            MENU_TOGGLE_AUDIO => {
                let target = self
                    .shared
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .summary
                    .as_ref()
                    .and_then(|s| {
                        s.connected_peer_id
                            .clone()
                            .map(|peer| (peer, !s.audio_streaming))
                    });
                if let Some((peer, enable)) = target {
                    self.host.set_laptop_audio(&peer, enable);
                }
            }
            MENU_RING_PHONE => {
                let peer = self
                    .shared
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .summary
                    .as_ref()
                    .and_then(|s| s.connected_peer_id.clone());
                if let Some(peer) = peer {
                    self.host.ring_peer(&peer);
                }
            }
            _ => {}
        }
    }

    fn props_for(&self, id: i32, summary: &TraySummary) -> HashMap<String, OwnedValue> {
        match id {
            MENU_STATUS => menu_item_props(&summary.status_line, false),
            MENU_OPEN_HANDOVER => menu_item_props("Open Handover", true),
            MENU_OPEN_MESSAGES => {
                let label = if summary.unread_conversations == 0 {
                    "Open Messages".to_owned()
                } else {
                    format!("Open Messages ({})", summary.unread_conversations)
                };
                menu_item_props(&label, true)
            }
            MENU_SEND_FILE => menu_item_props("Send File or Link…", true),
            MENU_SEPARATOR => menu_separator_props(),
            MENU_SEND_CLIPBOARD => {
                let label = match &summary.connected_device_name {
                    Some(name) => format!("Send Clipboard to {name}"),
                    None => "Send Clipboard to Phone".to_owned(),
                };
                menu_item_props(&label, summary.connected_peer_id.is_some())
            }
            MENU_TOGGLE_AUDIO => {
                let label = if summary.audio_streaming {
                    "Stop Laptop Audio".to_owned()
                } else {
                    match &summary.connected_device_name {
                        Some(name) => format!("Stream Laptop Audio to {name}"),
                        None => "Stream Laptop Audio".to_owned(),
                    }
                };
                menu_item_props(&label, summary.connected_peer_id.is_some())
            }
            MENU_RING_PHONE => {
                let label = match &summary.connected_device_name {
                    Some(name) => format!("Ring {name}"),
                    None => "Ring Phone".to_owned(),
                };
                menu_item_props(&label, summary.connected_peer_id.is_some())
            }
            _ => HashMap::new(),
        }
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
                Ok(
                    StateEvent::Device(_)
                    | StateEvent::Messaging(_)
                    | StateEvent::AudioStream(_),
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

        let children = build_menu_children(&one);
        assert_eq!(children.len(), 8);

        let pixmap = render_tray_icon(true, false);
        assert_eq!(pixmap.len(), 1);
        assert_eq!(pixmap[0].0, 32);
        assert_eq!(pixmap[0].1, 32);
        assert_eq!(pixmap[0].2.len(), 32 * 32 * 4);
    }
}
