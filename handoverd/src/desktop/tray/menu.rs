//! `com.canonical.dbusmenu` D-Bus interface and tray menu actions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use zbus::interface;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};

use super::super::DesktopHost;
use super::{SharedTray, TraySummary, build_summary};

const MENU_STATUS: i32 = 1;
const MENU_OPEN_HANDOVER: i32 = 2;
const MENU_OPEN_MESSAGES: i32 = 3;
const MENU_SEND_FILE: i32 = 4;
const MENU_SEPARATOR: i32 = 5;
const MENU_SEND_CLIPBOARD: i32 = 6;
const MENU_TOGGLE_AUDIO: i32 = 7;
const MENU_RING_PHONE: i32 = 8;
const MENU_VIEW_SCREEN: i32 = 11;

const MENU_QUIT_SEPARATOR: i32 = 9;
const MENU_QUIT: i32 = 10;

const MENU_ORDER: [i32; 11] = [
    MENU_STATUS,
    MENU_OPEN_HANDOVER,
    MENU_OPEN_MESSAGES,
    MENU_SEND_FILE,
    MENU_SEPARATOR,
    MENU_VIEW_SCREEN,
    MENU_SEND_CLIPBOARD,
    MENU_TOGGLE_AUDIO,
    MENU_RING_PHONE,
    MENU_QUIT_SEPARATOR,
    MENU_QUIT,
];

type MenuItem = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

pub(super) struct TrayMenu {
    pub(super) quit: tokio::sync::watch::Sender<bool>,
    pub(super) host: DesktopHost,
    pub(super) shared: Arc<RwLock<SharedTray>>,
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

pub(super) fn launch_ui(args: &[&str]) {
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

fn page_menu_id(summary: &TraySummary) -> Option<i32> {
    let (id, _) = summary.page.as_ref()?;
    Some(i32::from_str_radix(id.get(..7)?, 16).ok()? + 100)
}

fn props_for(id: i32, summary: &TraySummary) -> HashMap<String, OwnedValue> {
    let has_peer = summary.connected_peer_id.is_some();
    match id {
        key if Some(key) == page_menu_id(summary) => menu_item_props(
            &format!("Continue on {}", summary.page.as_ref().unwrap().1),
            true,
        ),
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
        MENU_SEPARATOR | MENU_QUIT_SEPARATOR => menu_separator_props(),
        MENU_QUIT => menu_item_props("Quit Handover", true),
        MENU_VIEW_SCREEN => {
            let label = match &summary.connected_device_name {
                Some(name) => format!("View {name} Screen"),
                None => "View Phone Screen".to_owned(),
            };
            menu_item_props(&label, has_peer)
        }
        MENU_SEND_CLIPBOARD => {
            let label = match &summary.connected_device_name {
                Some(name) => format!("Send Clipboard to {name}"),
                None => "Send Clipboard to Phone".to_owned(),
            };
            menu_item_props(&label, has_peer)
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
            menu_item_props(&label, has_peer)
        }
        MENU_RING_PHONE => {
            let label = match &summary.connected_device_name {
                Some(name) => format!("Ring {name}"),
                None => "Ring Phone".to_owned(),
            };
            menu_item_props(&label, has_peer)
        }
        _ => HashMap::new(),
    }
}

pub(super) fn build_menu_children(summary: &TraySummary) -> Vec<OwnedValue> {
    page_menu_id(summary)
        .into_iter()
        .chain(MENU_ORDER)
        .map(|id| {
            let item: MenuItem = (id, props_for(id, summary), Vec::new());
            to_owned_value(Value::from(item))
        })
        .collect()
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
            .map(|id| (id, props_for(id, &summary)))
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
        props_for(id, &summary)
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
    pub(super) async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

impl TrayMenu {
    fn handle_click(&self, id: i32) {
        if id >= 100 {
            let guard = self
                .shared
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(summary) = &guard.summary
                && page_menu_id(summary) == Some(id)
                && let Some((key, _)) = &summary.page
            {
                self.host.open_page(key);
            }
            return;
        }
        match id {
            MENU_QUIT => {
                let _ = self.quit.send(true);
            }
            MENU_OPEN_HANDOVER => launch_ui(&[]),
            MENU_OPEN_MESSAGES => launch_ui(&["--messages"]),
            MENU_SEND_FILE => launch_ui(&["--send"]),
            MENU_VIEW_SCREEN => {
                let peer = self
                    .shared
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .summary
                    .as_ref()
                    .and_then(|s| s.connected_peer_id.clone());
                if let Some(peer) = peer
                    && let Some(native) = crate::native_backend()
                {
                    let _ = native.view_phone_screen(&peer);
                }
            }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_is_available_offline_and_only_responds_to_clicks() {
        let (quit, mut shutdown) = tokio::sync::watch::channel(false);
        let (events, _) = tokio::sync::broadcast::channel(8);
        let menu = TrayMenu {
            quit,
            host: DesktopHost::new(Arc::default(), events),
            shared: Arc::new(RwLock::new(SharedTray {
                revision: 1,
                summary: None,
            })),
        };
        assert_eq!(MENU_ORDER.last(), Some(&MENU_QUIT));
        assert_eq!(
            menu.get_property(MENU_QUIT, "label"),
            to_owned_value(Value::from("Quit Handover"))
        );
        assert!(bool::try_from(menu.get_property(MENU_QUIT, "enabled")).unwrap());
        menu.event(MENU_QUIT, "hovered", Value::from(0), 0);
        assert!(!shutdown.has_changed().unwrap());
        menu.event(MENU_QUIT, "clicked", Value::from(0), 0);
        assert!(*shutdown.borrow_and_update());
        menu.event_group(vec![(MENU_QUIT, "clicked".into(), OwnedValue::from(0), 0)]);
        assert!(shutdown.has_changed().unwrap());
    }
}
