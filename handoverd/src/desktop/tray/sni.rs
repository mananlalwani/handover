//! `org.kde.StatusNotifierItem` D-Bus interface for the system tray icon.

use std::sync::{Arc, RwLock};

use zbus::interface;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use super::icon::{IconPixmapEntry, render_tray_icon};
use super::menu::launch_ui;
use super::{MENU_PATH, SharedTray};

type ToolTip = (String, Vec<IconPixmapEntry>, String, String);

pub(super) struct StatusNotifier {
    pub(super) shared: Arc<RwLock<SharedTray>>,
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
    pub(super) async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    pub(super) async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}
