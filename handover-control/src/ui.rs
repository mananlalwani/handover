use crate::{
    connection::{self, Command, Event, Failure, Reply, Request},
    model::Model,
};
use adw::prelude::*;
use gtk::{gio, glib};
use handover_core::*;
use handover_ipc::ServerPayload;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

mod audio;
mod clipboard;
mod contact_images;
mod files;
mod notification_reply;
mod pages;
use pages::toolbar_text;
mod palette;
mod phone;
mod phone_audio;
mod phone_files;
mod settings;
#[cfg(test)]
mod tests;
mod tools;
mod viewport;

pub(super) fn download_failure(reason: FileDownloadFailure) -> &'static str {
    match reason {
        FileDownloadFailure::PermissionRequired => "Enable file sharing in the phone app",
        FileDownloadFailure::InvalidResource => "The phone rejected this file path",
        FileDownloadFailure::SizeLimit => "The file is too large to download",
        FileDownloadFailure::Unavailable => "The file is unavailable on the phone",
        FileDownloadFailure::Storage => "There is not enough storage to save the file",
        FileDownloadFailure::Interrupted => "The download was interrupted",
        FileDownloadFailure::TimedOut => "The phone did not respond in time",
        FileDownloadFailure::Disconnected => "The phone disconnected during the download",
        FileDownloadFailure::SourceChanged => "The source file changed. Download it again.",
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Page {
    Overview,
    Calls,
    PhoneFiles,
    Notifications,
    Sharing,
    Contacts,
    Clipboard,
    Media,
    Connection,
    Settings,
}
impl Page {
    fn name(self) -> &'static str {
        match self {
            Self::Overview => "Phone",
            Self::Calls => "Calls",
            Self::PhoneFiles => "Phone folders",
            Self::Notifications => "Notifications",
            Self::Sharing => "Files",
            Self::Contacts => "Contacts",
            Self::Clipboard => "Clipboard",
            Self::Media => "Media",
            Self::Connection => "Devices & pairing",
            Self::Settings => "Settings",
        }
    }
    fn description(self) -> &'static str {
        match self {
            Self::Overview => "Send files, capture scans and control your phone",
            Self::Calls => "Calls on your phone",
            Self::PhoneFiles => "Folders shared by your phone",
            Self::Notifications => "Notifications from your phones",
            Self::Sharing => "Transfers, phone scans and shared pages",
            Self::Contacts => "Contacts synced from your phone",
            Self::Clipboard => "Send clipboard contents and manage history",
            Self::Media => "Laptop audio and phone playback",
            Self::Connection => "Trusted devices and pairing requests",
            Self::Settings => "Desktop integration, notifications, sharing, and commands",
        }
    }
}
type CallAudioDraft = (DeviceId, (String, String, String));

pub struct Window {
    pub window: gtk::ApplicationWindow,
    model: RefCell<Model>,
    file_queue: RefCell<Vec<files::PickedFile>>,
    dial_address: RefCell<String>,
    remote_drafts: RefCell<BTreeMap<DeviceId, String>>,
    device_name_drafts: RefCell<BTreeMap<DeviceId, String>>,
    volume_drafts: RefCell<BTreeMap<(DeviceId, VolumeKind), u32>>,
    call_audio_draft: RefCell<Option<CallAudioDraft>>,
    audio_source_draft: RefCell<Option<AudioSourceSelection>>,
    audio_diagnostics: RefCell<Option<(DeviceId, gtk::Label, gtk::Label)>>,
    expanded_sections: RefCell<BTreeSet<&'static str>>,
    folder_path: RefCell<String>,
    folder_cursor: RefCell<Option<String>>,
    folder_entries: RefCell<Vec<FilesystemEntry>>,
    file_selection: RefCell<BTreeMap<String, FileDownloadKind>>,
    folder_request_id: RefCell<Option<String>>,
    folder_pending_cursor: RefCell<Option<String>>,
    folder_early_result: RefCell<BTreeMap<String, FilesystemResult>>,
    folder_requested: RefCell<Option<(DeviceId, String)>>,
    folder_busy: Cell<bool>,
    folder_generation: Cell<u64>,
    reply_drafts: RefCell<BTreeMap<NotificationId, notification_reply::Draft>>,
    reply_editor: RefCell<Option<Rc<notification_reply::Editor>>>,
    selected: RefCell<Option<DeviceId>>,
    selection_initialized: Cell<bool>,
    page: Cell<Page>,
    devices: gtk::ListBox,
    tabs: Vec<(Page, gtk::ToggleButton)>,
    nav_badges: Vec<(Page, gtk::Label)>,
    device_picker: gtk::MenuButton,
    device_name: gtk::Label,
    device_popover: gtk::Popover,
    phone_pane: gtk::Box,
    phone_state: RefCell<Option<(Option<Device>, bool, bool)>>,
    rail_state: RefCell<Option<(bool, Vec<Device>)>>,
    device_rows: RefCell<Vec<Option<DeviceId>>>,
    body: gtk::Box,
    scroll: gtk::ScrolledWindow,
    body_dirty: Cell<bool>,
    heading: gtk::Label,
    description: gtk::Label,
    service_status: gtk::Label,
    status_bar: gtk::Box,
    status: gtk::Label,
    dismiss_status: gtk::Button,
    filters: gtk::Box,
    search: gtk::SearchEntry,
    refresh: gtk::Button,
    commands: tokio::sync::mpsc::Sender<Command>,
    pending: RefCell<BTreeMap<u64, Request>>,
    refresh_again: RefCell<BTreeSet<u8>>,
    next: Cell<u64>,
    notice_generation: Cell<u64>,
    error_notice: RefCell<Option<String>>,
    progress_refresh: Cell<bool>,
    download_section: RefCell<Option<phone_files::DownloadSection>>,
    viewport: RefCell<Option<viewport::Viewport>>,
    viewport_pending: Cell<bool>,
    notification_rows: RefCell<BTreeMap<NotificationId, pages::NotificationRow>>,
    pairing_qr: RefCell<Option<(String, gtk::gdk::MemoryTexture)>>,
    download_refresh: Cell<bool>,
    close_confirmed: Cell<bool>,
    close_prompt: Cell<bool>,
    rendering: Cell<bool>,
    scheduled: Cell<bool>,
    messages_window: RefCell<Option<Rc<crate::messages::ui::Window>>>,
}
impl Window {
    pub fn new(application: &adw::Application) -> Rc<Self> {
        let provider = gtk::CssProvider::new();
        provider.load_from_data(include_str!("style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let window = gtk::ApplicationWindow::builder()
            .application(application)
            .title(handover_core::channel::application_id(
                "Handover",
                "Handover Dev",
            ))
            .default_width(1120)
            .default_height(780)
            .build();
        window.add_css_class("control");
        // The top toolbar owns window controls and dragging.
        window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        let devices = gtk::ListBox::new();
        devices.add_css_class("device-list");
        let device_popover = gtk::Popover::new();
        device_popover.set_child(Some(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .min_content_width(235)
                .max_content_height(320)
                .propagate_natural_height(true)
                .child(&devices)
                .build(),
        ));
        let device_name = gtk::Label::new(Some("Choose a device"));
        device_name.set_xalign(0.0);
        device_name.set_wrap(false);
        device_name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        device_name.set_hexpand(true);
        device_name.set_max_width_chars(16);
        let device_label = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        device_label.append(&device_name);
        device_label.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let device_picker = gtk::MenuButton::builder()
            .popover(&device_popover)
            .child(&device_label)
            .build();
        device_picker.add_css_class("device-selector");
        let phone_pane = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let messages = gtk::Button::new();
        messages.add_css_class("nav-button");
        messages.set_tooltip_text(Some("Open Messages"));
        let messages_label = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        messages_label.append(&gtk::Image::from_icon_name("user-available-symbolic"));
        messages_label.append(&text("Messages", "nav-label"));
        messages.set_child(Some(&messages_label));
        let rail = gtk::Box::new(gtk::Orientation::Vertical, 4);
        rail.set_width_request(204);
        rail.add_css_class("navigation-rail");
        let brand = text(
            handover_core::channel::application_id("Handover", "Handover Dev"),
            "brand",
        );
        let brand_handle = gtk::WindowHandle::new();
        brand_handle.set_child(Some(&brand));
        rail.append(&brand_handle);
        rail.append(&device_picker);
        rail.append(&phone_pane);
        let navigation = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mut tabs = Vec::new();
        let mut nav_badges = Vec::new();
        let mut first = None::<gtk::ToggleButton>;
        let mut add_tab = |container: &gtk::Box, page: Page, icon: &str| {
            let tab = gtk::ToggleButton::new();
            if let Some(first) = &first {
                tab.set_group(Some(first));
            } else {
                first = Some(tab.clone());
            }
            tab.add_css_class("nav-button");
            let label = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            label.append(&gtk::Image::from_icon_name(icon));
            let title = text(page.name(), "nav-label");
            title.set_hexpand(true);
            title.set_wrap(false);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.append(&title);
            let badge = toolbar_text("", "nav-badge");
            badge.set_xalign(1.0);
            badge.set_visible(false);
            badge.set_valign(gtk::Align::Center);
            label.append(&badge);
            tab.set_child(Some(&label));
            tab.update_property(&[gtk::accessible::Property::Label(page.name())]);
            container.append(&tab);
            tabs.push((page, tab));
            nav_badges.push((page, badge));
        };
        for (page, icon) in [
            (Page::Overview, "phone-symbolic"),
            (
                Page::Notifications,
                "preferences-system-notifications-symbolic",
            ),
            (Page::Sharing, "folder-symbolic"),
        ] {
            add_tab(&navigation, page, icon);
        }
        navigation.append(&messages);
        navigation.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        for (page, icon) in [
            (Page::Calls, "call-start-symbolic"),
            (Page::Media, "multimedia-player-symbolic"),
            (Page::Clipboard, "edit-paste-symbolic"),
            (Page::Contacts, "system-users-symbolic"),
        ] {
            add_tab(&navigation, page, icon);
        }
        let nav_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&navigation)
            .build();
        rail.append(&nav_scroll);
        let system_nav = gtk::Box::new(gtk::Orientation::Vertical, 2);
        system_nav.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        for (page, icon) in [
            (Page::Connection, "network-wireless-symbolic"),
            (Page::Settings, "preferences-system-symbolic"),
        ] {
            add_tab(&system_nav, page, icon);
        }
        rail.append(&system_nav);
        let service_status = text("Connecting…", "service-status");
        rail.append(&service_status);
        tabs[0].1.set_active(true);
        let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main.set_hexpand(true);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        header.add_css_class("page-header");
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 5);
        titles.set_hexpand(true);
        let heading = text("Overview", "page-title");
        let description = text(Page::Overview.description(), "page-description");
        titles.append(&heading);
        titles.append(&description);
        header.append(&titles);
        let handle = gtk::WindowHandle::new();
        handle.set_child(Some(&header));
        main.append(&handle);
        let filters = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        filters.add_css_class("filter-toolbar");
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search this view"));
        search.set_hexpand(true);
        filters.append(&search);
        let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh.add_css_class("flat");
        refresh.set_tooltip_text(Some("Refresh (Ctrl+R)"));
        refresh.update_property(&[gtk::accessible::Property::Label("Refresh")]);
        header.append(&refresh);
        header.append(&gtk::WindowControls::new(gtk::PackType::End));
        main.append(&filters);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.set_margin_top(18);
        body.set_margin_bottom(28);
        let clamp = adw::Clamp::builder()
            .maximum_size(900)
            .tightening_threshold(900)
            .margin_start(24)
            .margin_end(24)
            .child(&body)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        main.append(&scroll);
        let status = gtk::Label::new(Some("Connecting to Handover…"));
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.add_css_class("status-strip");
        let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        status_bar.add_css_class("status-banner");
        status.set_hexpand(true);
        status_bar.append(&status);
        let dismiss_status = gtk::Button::from_icon_name("window-close-symbolic");
        dismiss_status.add_css_class("flat");
        dismiss_status.set_tooltip_text(Some("Dismiss notice"));
        dismiss_status.update_property(&[gtk::accessible::Property::Label("Dismiss notice")]);
        status_bar.append(&dismiss_status);
        main.append(&status_bar);
        let layout = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        layout.append(&rail);
        layout.append(&main);
        let drop_overlay = gtk::Box::new(gtk::Orientation::Vertical, 10);
        drop_overlay.add_css_class("window-drop-overlay");
        drop_overlay.set_halign(gtk::Align::Fill);
        drop_overlay.set_valign(gtk::Align::Fill);
        drop_overlay.set_can_target(false);
        drop_overlay.set_visible(false);
        let drop_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        drop_card.add_css_class("window-drop-card");
        drop_card.set_halign(gtk::Align::Center);
        drop_card.set_valign(gtk::Align::Center);
        drop_card.set_vexpand(true);
        let drop_icon = gtk::Image::from_icon_name("document-send-symbolic");
        drop_icon.set_pixel_size(40);
        drop_card.append(&drop_icon);
        let drop_title = text("Drop files to send to your phone", "empty-title");
        drop_title.set_xalign(0.5);
        drop_card.append(&drop_title);
        let drop_sub = text("Release to stage files in Files", "card-subtitle");
        drop_sub.set_xalign(0.5);
        drop_card.append(&drop_sub);
        drop_overlay.append(&drop_card);
        let window_overlay = gtk::Overlay::new();
        window_overlay.set_child(Some(&layout));
        window_overlay.add_overlay(&drop_overlay);
        window.set_child(Some(&window_overlay));
        let (commands, events) =
            connection::start(handover_ipc::socket_path().expect("Handover runtime directory"));
        let this = Rc::new(Self {
            window,
            model: RefCell::new(Model::default()),
            file_queue: RefCell::new(Vec::new()),
            dial_address: RefCell::new(String::new()),
            remote_drafts: RefCell::new(BTreeMap::new()),
            device_name_drafts: RefCell::new(BTreeMap::new()),
            volume_drafts: RefCell::new(BTreeMap::new()),
            call_audio_draft: RefCell::new(None),
            audio_source_draft: RefCell::new(None),
            audio_diagnostics: RefCell::new(None),
            expanded_sections: RefCell::new(BTreeSet::new()),
            folder_path: RefCell::new(".".into()),
            folder_cursor: RefCell::new(None),
            folder_entries: RefCell::new(Vec::new()),
            file_selection: RefCell::new(BTreeMap::new()),
            folder_request_id: RefCell::new(None),
            folder_pending_cursor: RefCell::new(None),
            folder_early_result: RefCell::new(BTreeMap::new()),
            folder_requested: RefCell::new(None),
            folder_busy: Cell::new(false),
            folder_generation: Cell::new(0),
            reply_drafts: RefCell::new(BTreeMap::new()),
            reply_editor: RefCell::new(None),
            selected: RefCell::new(None),
            selection_initialized: Cell::new(false),
            page: Cell::new(Page::Overview),
            devices,
            tabs,
            nav_badges,
            device_picker,
            device_name,
            device_popover,
            phone_pane,
            phone_state: RefCell::new(None),
            rail_state: RefCell::new(None),
            device_rows: RefCell::new(vec![]),
            body,
            scroll: scroll.clone(),
            body_dirty: Cell::new(true),
            heading,
            description,
            service_status,
            status_bar,
            status,
            dismiss_status: dismiss_status.clone(),
            filters,
            search,
            refresh: refresh.clone(),
            commands,
            pending: RefCell::new(BTreeMap::new()),
            refresh_again: RefCell::new(BTreeSet::new()),
            next: Cell::new(0),
            notice_generation: Cell::new(0),
            error_notice: RefCell::default(),
            progress_refresh: Cell::new(false),
            download_section: RefCell::default(),
            viewport: RefCell::default(),
            viewport_pending: Cell::default(),
            notification_rows: RefCell::default(),
            pairing_qr: RefCell::default(),
            download_refresh: Cell::new(false),
            close_confirmed: Cell::new(false),
            close_prompt: Cell::new(false),
            rendering: Cell::new(false),
            scheduled: Cell::new(false),
            messages_window: RefCell::new(None),
        });
        this.watch_viewport();
        let weak = Rc::downgrade(&this);
        glib::spawn_future_local(async move {
            let mut turn = std::time::Instant::now();
            while let Ok(event) = events.recv().await {
                let Some(this) = weak.upgrade() else {
                    break;
                };
                this.event(event);
                if turn.elapsed() >= std::time::Duration::from_millis(8) {
                    glib::timeout_future(std::time::Duration::from_millis(1)).await;
                    turn = std::time::Instant::now();
                }
            }
        });
        for (page, tab) in &this.tabs {
            let page = *page;
            let weak = Rc::downgrade(&this);
            tab.connect_toggled(move |tab| {
                if let Some(this) = weak.upgrade()
                    && tab.is_active()
                    && !this.rendering.get()
                    && this.page.get() != page
                {
                    this.navigate(page);
                }
            });
        }
        let weak = Rc::downgrade(&this);
        this.devices.connect_row_selected(move |_, row| {
            if let (Some(this), Some(row)) = (weak.upgrade(), row) {
                if this.rendering.get() {
                    return;
                }
                let selected = this
                    .device_rows
                    .borrow()
                    .get(row.index() as usize)
                    .cloned()
                    .flatten();
                this.select_device(selected);
                this.device_popover.popdown();
                this.scroll.vadjustment().set_value(0.0);
                this.render();
            }
        });
        let weak = Rc::downgrade(&this);
        dismiss_status.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.set_notice(String::new(), false);
                this.render();
            }
        });
        let weak = Rc::downgrade(&this);
        refresh.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh_page();
            }
        });
        let weak = Rc::downgrade(&this);
        let search_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        this.search.connect_search_changed(move |entry| {
            if let Some(source) = search_timer.borrow_mut().take() {
                source.remove();
            }
            let Some(this) = weak.upgrade() else {
                return;
            };
            this.scroll.vadjustment().set_value(0.0);
            if entry.text().is_empty() {
                this.schedule();
                return;
            }
            let weak_inner = weak.clone();
            let timer_ref = search_timer.clone();
            *search_timer.borrow_mut() = Some(glib::timeout_add_local_once(
                std::time::Duration::from_millis(150),
                move || {
                    timer_ref.borrow_mut().take();
                    if let Some(this) = weak_inner.upgrade() {
                        this.schedule();
                    }
                },
            ));
        });
        let weak = Rc::downgrade(&this);
        messages.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.launch_messages();
            }
        });
        let weak = Rc::downgrade(&this);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let mods = mods & gtk::accelerator_get_default_mod_mask();
            let control = mods == gtk::gdk::ModifierType::CONTROL_MASK;
            match key {
                gtk::gdk::Key::F5 if mods.is_empty() => this.refresh_page(),
                gtk::gdk::Key::r if control => this.refresh_page(),
                gtk::gdk::Key::w if control => this.window.close(),
                gtk::gdk::Key::k if control => this.open_command_palette(),
                gtk::gdk::Key::m if control => this.launch_messages(),
                gtk::gdk::Key::_1 if control => this.navigate_tab_index(0),
                gtk::gdk::Key::_2 if control => this.navigate_tab_index(1),
                gtk::gdk::Key::_3 if control => this.navigate_tab_index(2),
                gtk::gdk::Key::_4 if control => this.navigate_tab_index(3),
                gtk::gdk::Key::_5 if control => this.navigate_tab_index(4),
                gtk::gdk::Key::_6 if control => this.navigate_tab_index(5),
                gtk::gdk::Key::_7 if control => this.navigate_tab_index(6),
                gtk::gdk::Key::_8 if control => this.navigate_tab_index(7),
                gtk::gdk::Key::_9 if control => this.navigate_tab_index(8),
                gtk::gdk::Key::f if control && this.search.is_visible() => {
                    this.search.grab_focus();
                }
                gtk::gdk::Key::Escape if mods.is_empty() && this.search.is_visible() => {
                    let search_focused = gtk::prelude::GtkWindowExt::focus(&this.window)
                        .is_some_and(|focus| {
                            focus == this.search || focus.is_ancestor(&this.search)
                        });
                    if !search_focused && this.search.text().is_empty() {
                        return glib::Propagation::Proceed;
                    }
                    this.search.set_text("");
                    if search_focused {
                        gtk::prelude::GtkWindowExt::set_focus(&this.window, None::<&gtk::Widget>);
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(&this);
        this.window.connect_close_request(move |_| {
            weak.upgrade()
                .map_or(glib::Propagation::Proceed, |this| this.confirm_close())
        });
        let file_drop = gtk::DropTarget::new(
            gtk::gdk::FileList::static_type(),
            gtk::gdk::DragAction::COPY,
        );
        {
            let overlay = drop_overlay.clone();
            file_drop.connect_enter(move |_, _, _| {
                overlay.set_visible(true);
                gtk::gdk::DragAction::COPY
            });
        }
        {
            let overlay = drop_overlay.clone();
            file_drop.connect_leave(move |_| {
                overlay.set_visible(false);
            });
        }
        let weak = Rc::downgrade(&this);
        file_drop.connect_drop(move |_, value, _, _| {
            drop_overlay.set_visible(false);
            if let (Some(this), Ok(files)) = (weak.upgrade(), value.get::<gtk::gdk::FileList>()) {
                this.add_files(files.files())
            } else {
                false
            }
        });
        this.window.add_controller(file_drop);
        this.window.add_controller(keys);
        this.render();
        this
    }
    fn confirm_close(self: &Rc<Self>) -> glib::Propagation {
        let needs_review = self.file_queue.borrow().iter().any(|file| {
            matches!(
                file.status,
                files::FileStatus::Ready
                    | files::FileStatus::Submitting { .. }
                    | files::FileStatus::Unconfirmed { .. }
            )
        });
        if self.close_confirmed.get()
            || (!needs_review
                && self.reply_drafts.borrow().is_empty()
                && self.remote_drafts.borrow().values().all(|s| s.is_empty())
                && self.audio_source_draft.borrow().is_none())
        {
            return glib::Propagation::Proceed;
        }
        if self.close_prompt.replace(true) {
            return glib::Propagation::Stop;
        }
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Close Handover?"),
            Some(
                "Unsent file selections, reply drafts, remote text, and unapplied audio choices will be discarded. Closing does not cancel submitted commands.",
            ),
        );
        dialog.set_application(self.window.application().as_ref());
        dialog.add_response("keep", "Keep open");
        dialog.add_response("close", "Close");
        dialog.set_close_response("keep");
        dialog.set_default_response(Some("keep"));
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |dialog, response| {
            if let Some(this) = weak.upgrade() {
                this.close_prompt.set(false);
                if response == "close" {
                    this.close_confirmed.set(true);
                    this.window.close();
                }
            }
            dialog.close();
        });
        dialog.present();
        glib::Propagation::Stop
    }
    fn select_device(&self, selected: Option<DeviceId>) {
        if *self.selected.borrow() != selected {
            self.folder_entries.borrow_mut().clear();
            self.folder_cursor.borrow_mut().take();
            self.file_selection.borrow_mut().clear();
            self.folder_request_id.borrow_mut().take();
            self.folder_early_result.borrow_mut().clear();
            self.folder_path.replace(".".into());
            self.folder_requested.borrow_mut().take();
            self.folder_busy.set(false);
            self.model.borrow_mut().folder = None;
        }
        self.selected.replace(selected);
    }
    fn navigate(self: &Rc<Self>, page: Page) {
        #[cfg(test)]
        let _span = crate::trace::Span::new(format!("navigate {page:?}"));
        self.page.set(page);
        self.search.set_text("");
        self.scroll.vadjustment().set_value(0.0);
        self.rendering.set(true);
        for (candidate, tab) in &self.tabs {
            tab.set_active(*candidate == page);
        }
        self.rendering.set(false);
        self.refresh_page();
        self.render();
    }
    fn launch_messages(self: &Rc<Self>) {
        if let Some(existing) = self.messages_window.borrow().as_ref() {
            existing.window.present();
            return;
        }
        let Some(app) = self
            .window
            .application()
            .and_then(|app| app.downcast::<adw::Application>().ok())
        else {
            self.set_notice("Messages could not open.".into(), true);
            self.schedule_chrome();
            return;
        };
        if let Some(existing) = app
            .windows()
            .into_iter()
            .find(|w| w.has_css_class("handover-messages"))
        {
            existing.present();
            return;
        }
        let messages = crate::messages::ui::Window::new(&app);
        let weak = Rc::downgrade(self);
        messages.window.connect_destroy(move |_| {
            if let Some(this) = weak.upgrade() {
                this.messages_window.borrow_mut().take();
            }
        });
        messages.window.present();
        *self.messages_window.borrow_mut() = Some(messages);
    }
    fn request(self: &Rc<Self>, request: Request) {
        let read = request.read_key().is_some();
        if let Some(key) = request.read_key()
            && self
                .pending
                .borrow()
                .values()
                .any(|r| r.read_key() == Some(key))
        {
            self.refresh_again.borrow_mut().insert(key);
            return;
        }
        if !self.model.borrow().connected {
            self.set_notice("Handover is offline. Nothing was submitted.".into(), false);
            self.schedule();
            return;
        }
        let id = self.next.get().saturating_add(1);
        self.next.set(id);
        if self
            .commands
            .try_send(Command {
                id,
                request: request.clone(),
            })
            .is_ok()
        {
            self.pending.borrow_mut().insert(id, request);
        } else {
            self.set_notice(
                "Handover is busy. Nothing was submitted; try again shortly.".into(),
                true,
            );
        }
        if read {
            self.schedule_chrome();
        } else {
            self.schedule();
        }
    }
    fn refresh_page(self: &Rc<Self>) {
        match self.page.get() {
            Page::Connection | Page::Overview => {
                self.request(Request::Pairing);
                if self.page.get() == Page::Connection {
                    self.request(Request::Tools);
                }
            }
            Page::Media => {
                self.request(Request::Audio);
                self.request(Request::Volumes);
            }
            Page::Calls => {
                self.request(Request::CallAudio);
                self.request(Request::CallAudioControls);
                self.request(Request::Volumes);
            }
            Page::Sharing => self.request(Request::Transfers),
            Page::Contacts => self.request(Request::Contacts),
            Page::Clipboard => self.request(Request::ClipboardHistory),
            Page::Settings => {
                self.request(Request::MessagingAccounts);
                self.request(Request::Tools);
                self.request(Request::ClipboardHistory);
            }
            _ => {}
        }
    }
    fn event(self: &Rc<Self>, event: Event) {
        #[cfg(test)]
        let _span = crate::trace::Span::new("event");
        let mut rebuild = true;
        match event {
            Event::Connected(snapshot) => {
                {
                    let mut model = self.model.borrow_mut();
                    model.connected = true;
                    model.apply(*snapshot);
                    model.peers.clear();
                    model.pairing.clear();
                    model.clipboard_history = None;
                    model.clipboard_mirror = None;
                    model.folder = None;
                    model.audio_controls = None;
                    model.audio_error = None;
                    model.audio_streams.clear();
                    model.call_audio = None;
                    model.commands = None;
                    model.command_result = None;
                }
                if !self.selection_initialized.replace(true) {
                    let model = self.model.borrow();
                    let online = model
                        .devices
                        .values()
                        .filter(|d| d.connected && d.paired)
                        .collect::<Vec<_>>();
                    *self.selected.borrow_mut() = if online.len() == 1 {
                        Some(online[0].id.clone())
                    } else if model.devices.len() == 1 {
                        model.devices.keys().next().cloned()
                    } else {
                        None
                    };
                    let unpaired = !model.devices.values().any(|device| device.paired);
                    drop(model);
                    if unpaired {
                        self.navigate(Page::Connection);
                    }
                }
                self.request(Request::Pairing);
                self.request(Request::Contacts);
                self.request(Request::Transfers);
                self.request(Request::Volumes);
                match self.page.get() {
                    Page::Media => self.request(Request::Audio),
                    Page::Calls => {
                        self.request(Request::CallAudio);
                        self.request(Request::CallAudioControls);
                    }
                    Page::Connection => self.request(Request::Tools),
                    _ => {}
                }
                if self.page.get() == Page::Clipboard {
                    self.request(Request::ClipboardHistory);
                }
            }
            Event::Disconnected => {
                self.folder_busy.set(false);
                let mut model = self.model.borrow_mut();
                model.connected = false;
                model.pairing.clear();
            }
            Event::State(payload) => {
                if matches!(
                    *payload,
                    ServerPayload::PairingChanged | ServerPayload::DeviceAdded { .. }
                ) {
                    self.request(Request::Pairing);
                }
                if let ServerPayload::Filesystem { result } = payload.as_ref() {
                    self.accept_folder_result(result.clone());
                    self.schedule();
                    return;
                }
                if let ServerPayload::DeviceVolume { state } = payload.as_ref() {
                    self.volume_drafts.borrow_mut().retain(|(id, kind), level| {
                        id != &state.device_id
                            || !state
                                .streams
                                .iter()
                                .any(|s| s.kind == *kind && s.level == *level)
                    });
                }
                // Download events already contain the full record. Keep the model current
                // without asking for all 128 transfers on every chunk.
                if let ServerPayload::FileDownload { download } = payload.as_ref()
                    && matches!(
                        download.state,
                        FileDownloadState::Preparing { .. } | FileDownloadState::Receiving
                    )
                {
                    self.model.borrow_mut().apply(*payload);
                    // A list requested before this event can still arrive afterwards.
                    if self
                        .pending
                        .borrow()
                        .values()
                        .any(|r| matches!(r, Request::Transfers))
                    {
                        self.refresh_again.borrow_mut().insert(2);
                    }
                    if matches!(self.page.get(), Page::Sharing | Page::PhoneFiles)
                        && !self.download_refresh.replace(true)
                    {
                        let weak = Rc::downgrade(self);
                        glib::timeout_add_local_once(
                            std::time::Duration::from_millis(200),
                            move || {
                                if let Some(this) = weak.upgrade() {
                                    this.download_refresh.set(false);
                                    if this.page.get() == Page::PhoneFiles {
                                        this.refresh_downloads();
                                    } else if this.page.get() == Page::Sharing {
                                        this.schedule();
                                    }
                                }
                            },
                        );
                    }
                    return;
                }
                rebuild = self.affects_page(&payload);
                if let ServerPayload::ShareResult { result } = payload.as_ref() {
                    self.file_result(result);
                    if self.page.get() == Page::Sharing {
                        rebuild = true;
                    }
                }
                if self.page.get() == Page::Calls
                    && matches!(
                        *payload,
                        ServerPayload::CallUpdated { .. } | ServerPayload::CallRemoved { .. }
                    )
                {
                    self.request(Request::CallAudio);
                }
                let snapshot = matches!(*payload, ServerPayload::Snapshot { .. });
                let transfers = matches!(payload.as_ref(), ServerPayload::DeviceRemoved { .. })
                    || matches!(payload.as_ref(),ServerPayload::DeviceUpdated{device} if !device.paired)
                    || matches!(
                        *payload,
                        ServerPayload::PagesChanged
                            | ServerPayload::ShareReceived { .. }
                            | ServerPayload::ShareProgress { .. }
                            | ServerPayload::ShareResult { .. }
                            | ServerPayload::FileDownload { .. }
                    );
                let contacts = matches!(
                    *payload,
                    ServerPayload::ContactsSynced { .. } | ServerPayload::ContactsRemoved { .. }
                );
                let progress = matches!(payload.as_ref(), ServerPayload::ShareProgress { .. });
                self.model.borrow_mut().apply(*payload);
                if progress {
                    if self.page.get() == Page::Sharing && !self.progress_refresh.replace(true) {
                        let weak = Rc::downgrade(self);
                        glib::timeout_add_local_once(
                            std::time::Duration::from_millis(250),
                            move || {
                                if let Some(this) = weak.upgrade() {
                                    this.progress_refresh.set(false);
                                    if this.page.get() == Page::Sharing
                                        && this.model.borrow().connected
                                    {
                                        this.request(Request::Transfers);
                                    }
                                }
                            },
                        );
                    }
                    return;
                } else if transfers || snapshot {
                    self.request(Request::Transfers);
                }
                if contacts || snapshot {
                    self.request(Request::Contacts);
                }
                if snapshot {
                    self.request(Request::Pairing);
                }
            }
            Event::Reply(id, result) => {
                let request = self.pending.borrow_mut().remove(&id);
                if matches!(request, Some(Request::FolderPage(..))) && result.is_err() {
                    self.folder_busy.set(false);
                }
                if let Some(request) = &request {
                    self.file_reply(request, &result);
                    self.notification_reply_result(request, &result);
                }
                let key = request.as_ref().and_then(Request::read_key);
                rebuild = match key {
                    Some(0) => matches!(self.page.get(), Page::Connection | Page::Overview),
                    Some(1) => self.page.get() == Page::Contacts,
                    Some(2) => self.page.get() == Page::Sharing,
                    Some(3) => matches!(self.page.get(), Page::Clipboard | Page::Settings),
                    Some(4) => self.page.get() == Page::Media,
                    Some(5) => matches!(self.page.get(), Page::Connection | Page::Settings),
                    Some(6) => self.page.get() == Page::Calls,
                    Some(9) => self.page.get() == Page::Settings,
                    _ => true,
                };
                match result {
                    Ok(Reply::Pairing(peers, pairing, info)) => {
                        let mut model = self.model.borrow_mut();
                        model.peers = peers;
                        model.pairing = pairing;
                        model.pairing_info = info;
                    }
                    Ok(Reply::RenamedDevice(device)) => {
                        let id = device.id.clone();
                        self.model
                            .borrow_mut()
                            .apply(ServerPayload::DeviceUpdated { device });
                        self.device_name_drafts.borrow_mut().remove(&id);
                        self.request(Request::Pairing);
                    }
                    Ok(Reply::Contacts(contacts)) => {
                        self.model.borrow_mut().contacts = contacts;
                    }
                    Ok(Reply::MessagingAccounts(accounts)) => {
                        self.model.borrow_mut().messaging_accounts = Some(accounts);
                    }
                    Ok(Reply::ClipboardHistory(entries, mirror)) => {
                        let mut model = self.model.borrow_mut();
                        model.clipboard_history = Some(entries);
                        model.clipboard_mirror = Some(mirror);
                    }
                    Ok(Reply::Audio(controls, streams)) => {
                        let mut model = self.model.borrow_mut();
                        model.observe_audio_controls(controls);
                        for stream in streams {
                            model.observe_audio_stream(stream);
                        }
                    }
                    Ok(Reply::AudioControls(controls)) => {
                        self.model.borrow_mut().observe_audio_controls(controls);
                        if matches!(
                            request,
                            Some(Request::ConfigureAudio(AudioRoutingChange {
                                source: Some(_),
                                ..
                            }))
                        ) {
                            self.audio_source_draft.borrow_mut().take();
                        }
                    }
                    Ok(Reply::FolderQueued(id)) => self.folder_submitted(id),
                    Ok(Reply::Volumes(states)) => {
                        self.model.borrow_mut().volumes = states
                            .into_iter()
                            .map(|s| (s.device_id.clone(), s))
                            .collect();
                    }
                    Ok(Reply::VolumeQueued(request_id)) => {
                        if !self.model.borrow().volume_results.contains_key(&request_id) {
                            self.transient_notice(
                                "Volume request queued. Waiting for the phone's report.",
                            );
                        }
                    }
                    Ok(Reply::CallAudioControls(controls)) => {
                        self.model.borrow_mut().observe_call_audio(*controls)
                    }
                    Ok(Reply::DownloadUpdated(download)) => {
                        self.model
                            .borrow_mut()
                            .apply(ServerPayload::FileDownload { download });
                        self.request(Request::Transfers);
                    }
                    Ok(Reply::Downloads(downloads, errors)) => {
                        let count = downloads.len();
                        for download in downloads {
                            if self.selected.borrow().as_ref() == Some(&download.device_id) {
                                self.file_selection
                                    .borrow_mut()
                                    .remove(&download.source_path);
                            }
                            self.model
                                .borrow_mut()
                                .apply(ServerPayload::FileDownload { download });
                        }
                        self.request(Request::Transfers);
                        self.transient_notice(&if errors.is_empty() {
                            format!("{count} downloads queued")
                        } else {
                            format!("{count} downloads queued. {}", errors.join("; "))
                        });
                    }
                    Ok(Reply::CallAudio(status)) => {
                        self.model.borrow_mut().call_audio = Some(status)
                    }
                    Ok(Reply::Tools(commands)) => self.model.borrow_mut().commands = Some(commands),
                    Ok(Reply::CommandResult(result)) => {
                        self.model.borrow_mut().command_result = Some(result)
                    }
                    Ok(Reply::Transfers(activities)) => {
                        for activity in &activities {
                            if let TransferActivityEvent::Result { result } = &activity.event {
                                self.file_result(result);
                            }
                        }
                        self.model.borrow_mut().transfers = activities
                    }
                    Ok(Reply::Share(id)) => {
                        self.request(Request::Transfers);
                        self.transient_notice(if id.is_some() {
                            "Transfer accepted"
                        } else {
                            "Share accepted · No tracking available"
                        });
                    }
                    Ok(Reply::Download) => {
                        self.set_notice(String::new(), false);
                        self.request(Request::Transfers);
                        self.transient_notice("Download queued. Progress is shown in Files.");
                    }
                    Ok(Reply::Apps(device, result)) => {
                        if self.page.get() == Page::Overview
                            && self.selected.borrow().as_ref() == Some(&device)
                            && self.model.borrow().ready(&device)
                        {
                            self.app_picker(device, result);
                        }
                    }
                    Ok(Reply::RemoteDesktop(_session)) => {
                        self.transient_notice("Screen view requested. Review the notification on your phone. Close the viewer to stop sharing.");
                    }
                    Ok(Reply::Accepted) => {
                        self.set_notice(String::new(), false);
                        if matches!(
                            request,
                            Some(
                                Request::PinClipboard(..)
                                    | Request::ClearClipboard(..)
                                    | Request::Mirror(..)
                            )
                        ) {
                            self.request(Request::ClipboardHistory);
                        }
                        if let Some(Request::RemoteInput(command)) = &request
                            && command.action == RemoteInputAction::Type
                            && self.remote_drafts.borrow().get(&command.device_id)
                                == command.text.as_ref()
                        {
                            self.remote_drafts.borrow_mut().remove(&command.device_id);
                        }
                        if matches!(
                            request,
                            Some(Request::AudioStream(..) | Request::AudioProfile(..))
                        ) {
                            self.request(Request::Audio);
                        }
                        if matches!(
                            request,
                            Some(Request::SendCurrentClipboard(..) | Request::Clipboard(..))
                        ) {
                            self.transient_notice("Clipboard request queued for the phone.");
                        }
                        if matches!(request, Some(Request::LaunchApp(..))) {
                            self.transient_notice("App request queued. Confirm on the phone. Screen sharing is separate.");
                        }
                        if matches!(request, Some(Request::Location(..))) {
                            self.transient_notice(
                                "Location request queued. Review on the phone within two minutes.",
                            );
                        }
                        if matches!(request, Some(Request::Capture(..))) {
                            self.transient_notice(
                                "Capture request queued. Confirm on the phone within 15 minutes.",
                            );
                        }
                        if matches!(request, Some(Request::Screensaver(..))) {
                            self.transient_notice("Desktop sleep policy request accepted.");
                        }
                        if matches!(request, Some(Request::RemoteInput(..))) {
                            self.transient_notice(
                                "Input request accepted. Check the phone for its effect.",
                            );
                        }
                        if matches!(request, Some(Request::Phone(..) | Request::Call(..))) {
                            self.transient_notice("Request queued for the phone.");
                        }
                        if matches!(request, Some(Request::NotificationReply(..))) {
                            self.transient_notice(
                                "Reply accepted. Check the conversation for delivery.",
                            );
                        }
                        if matches!(request, Some(Request::Pair(..) | Request::Forget(..))) {
                            self.request(Request::Pairing);
                        }
                        if matches!(request, Some(Request::MessagingSync(..))) {
                            self.transient_notice("Account sync requested.");
                            self.request(Request::MessagingAccounts);
                        }
                        if matches!(request, Some(Request::MessagingLogout(..))) {
                            self.transient_notice(
                                "Sign-out requested; account access ends on revoke.",
                            );
                            self.request(Request::MessagingAccounts);
                        }
                    }
                    Err(failure) if key == Some(4) => {
                        self.model.borrow_mut().audio_error = Some(failure.message)
                    }
                    Err(failure) => self.set_notice(failure.message, true),
                }
                if let Some(key) = key
                    && self.refresh_again.borrow_mut().remove(&key)
                {
                    self.request(match key {
                        0 => Request::Pairing,
                        1 => Request::Contacts,
                        2 => Request::Transfers,
                        3 => Request::ClipboardHistory,
                        4 => Request::Audio,
                        5 => Request::Tools,
                        9 => Request::MessagingAccounts,
                        _ => Request::CallAudio,
                    });
                }
            }
        }
        if rebuild {
            self.schedule();
        } else {
            self.schedule_chrome();
        }
    }
    fn set_notice(&self, notice: String, is_error: bool) {
        self.notice_generation
            .set(self.notice_generation.get().wrapping_add(1));
        *self.error_notice.borrow_mut() = is_error.then(|| notice.clone());
        self.model.borrow_mut().notice = notice;
    }
    fn navigate_tab_index(self: &Rc<Self>, index: usize) {
        if let Some((page, _)) = self.tabs.get(index) {
            self.navigate(*page);
        }
    }
    fn transient_notice(self: &Rc<Self>, notice: &str) {
        self.set_notice(notice.into(), false);
        let generation = self.notice_generation.get();
        let notice = notice.to_string();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_secs(6), move || {
            if let Some(this) = weak.upgrade()
                && this.notice_generation.get() == generation
                && this.model.borrow().notice == notice
            {
                this.model.borrow_mut().notice.clear();
                this.schedule_chrome();
            }
        });
    }
    fn affects_page(&self, payload: &ServerPayload) -> bool {
        let page = self.page.get();
        match payload {
            ServerPayload::Snapshot { .. }
            | ServerPayload::DeviceAdded { .. }
            | ServerPayload::DeviceRemoved { .. } => true,
            ServerPayload::DeviceUpdated { .. } if page == Page::Overview => true,
            ServerPayload::DeviceUpdated { device } => self
                .model
                .borrow()
                .devices
                .get(&device.id)
                .is_none_or(|old| {
                    old.connected != device.connected
                        || old.paired != device.paired
                        || old.capabilities != device.capabilities
                }),
            ServerPayload::NotificationAdded { .. }
            | ServerPayload::NotificationUpdated { .. }
            | ServerPayload::NotificationRemoved { .. } => {
                matches!(page, Page::Notifications | Page::Overview)
            }
            ServerPayload::MediaAdded { .. }
            | ServerPayload::MediaUpdated { .. }
            | ServerPayload::MediaRemoved { .. } => {
                matches!(page, Page::Media | Page::Overview)
            }
            ServerPayload::CallUpdated { .. } | ServerPayload::CallRemoved { .. } => {
                matches!(page, Page::Overview | Page::Calls)
            }
            ServerPayload::DeviceVolume { .. } | ServerPayload::DeviceVolumeResult { .. } => {
                matches!(page, Page::Media | Page::Calls)
            }
            ServerPayload::CallAudioControls { .. } => page == Page::Calls,
            ServerPayload::Filesystem { .. } => page == Page::PhoneFiles,
            ServerPayload::FileDownload { .. } => matches!(page, Page::PhoneFiles | Page::Sharing),
            ServerPayload::AudioStreamUpdated { status } => {
                page == Page::Media
                    && self
                        .model
                        .borrow()
                        .audio_streams
                        .get(&status.device_id)
                        .is_none_or(|old| {
                            old.state != status.state
                                || old.enabled != status.enabled
                                || old.profile != status.profile
                                || old.failure != status.failure
                                || old.retry_attempt != status.retry_attempt
                        })
            }
            ServerPayload::AudioStreams { .. } | ServerPayload::AudioControlsUpdated { .. } => {
                page == Page::Media
            }
            ServerPayload::ContactsSynced { .. } | ServerPayload::ContactsRemoved { .. } => {
                page == Page::Contacts
            }
            _ => false,
        }
    }
    fn schedule(self: &Rc<Self>) {
        self.body_dirty.set(true);
        self.schedule_chrome();
    }
    fn schedule_chrome(self: &Rc<Self>) {
        if self.scheduled.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(40), move || {
            if let Some(this) = weak.upgrade() {
                this.scheduled.set(false);
                this.render_inner(this.body_dirty.replace(false));
            }
        });
    }
    fn busy(&self) -> bool {
        self.pending
            .borrow()
            .values()
            .any(|r| r.read_key().is_none())
    }
    fn render(self: &Rc<Self>) {
        self.body_dirty.set(false);
        self.render_inner(true);
    }
    fn render_inner(self: &Rc<Self>, rebuild: bool) {
        #[cfg(test)]
        let _span = crate::trace::Span::new(format!("render {:?} {rebuild}", self.page.get()));
        self.rendering.set(true);
        let model = self.model.borrow();
        if self
            .selected
            .borrow()
            .as_ref()
            .is_some_and(|id| !model.devices.contains_key(id))
        {
            self.selected.borrow_mut().take();
        }
        let state = (
            model.connected,
            model
                .devices
                .values()
                .cloned()
                .map(|mut d| {
                    d.battery = None;
                    d.connectivity = None;
                    d.capabilities.clear();
                    d
                })
                .collect::<Vec<_>>(),
        );
        if self.rail_state.borrow().as_ref() != Some(&state) {
            while let Some(child) = self.devices.first_child() {
                self.devices.remove(&child);
            }
            let all = gtk::Box::new(gtk::Orientation::Horizontal, 9);
            all.append(&gtk::Image::from_icon_name("computer-symbolic"));
            all.append(&text("All devices", "nav-label"));
            self.devices.append(&all);
            let mut rows = vec![None];
            for device in model.devices.values() {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 9);
                row.append(&gtk::Image::from_icon_name("phone-symbolic"));
                let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
                labels.set_hexpand(true);
                let name = text(&device.name, "nav-label");
                name.set_wrap(false);
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                labels.append(&name);
                labels.append(&text(
                    if model.connected && device.connected {
                        "Connected"
                    } else {
                        "Offline"
                    },
                    "device-status",
                ));
                row.append(&labels);
                self.devices.append(&row);
                rows.push(Some(device.id.clone()));
            }
            *self.device_rows.borrow_mut() = rows;
            *self.rail_state.borrow_mut() = Some(state);
        }
        let index = self
            .device_rows
            .borrow()
            .iter()
            .position(|id| *id == *self.selected.borrow())
            .unwrap_or(0);
        self.devices
            .select_row(self.devices.row_at_index(index as i32).as_ref());
        self.heading
            .set_label(if self.page.get() == Page::PhoneFiles {
                "Files"
            } else {
                self.page.get().name()
            });
        for (page, tab) in &self.tabs {
            tab.set_active(
                *page == self.page.get()
                    || (*page == Page::Sharing && self.page.get() == Page::PhoneFiles),
            );
        }
        let notification_count = model
            .notifications
            .values()
            .filter(|n| self.matches_device(&n.id.device_id))
            .count();
        let active_call = model.calls.iter().any(|(id, call)| {
            self.matches_device(id) && matches!(call.phase, CallPhase::Ringing | CallPhase::OffHook)
        });
        let pending_pairing = model.pairing.len();
        for (page, badge) in &self.nav_badges {
            let (label, accent) = match page {
                Page::Notifications if notification_count > 0 => (
                    if notification_count > 99 {
                        "99+".to_owned()
                    } else {
                        notification_count.to_string()
                    },
                    false,
                ),
                Page::Calls if active_call => ("●".to_owned(), true),
                Page::Connection if pending_pairing > 0 => (pending_pairing.to_string(), true),
                _ => (String::new(), false),
            };
            badge.set_visible(!label.is_empty());
            badge.set_label(&label);
            if accent {
                badge.add_css_class("nav-badge-accent");
            } else {
                badge.remove_css_class("nav-badge-accent");
            }
        }
        self.description.set_label(self.page.get().description());
        self.service_status.set_visible(!model.connected);
        self.service_status.set_label(if model.connected {
            "●  Service connected"
        } else {
            "●  Service offline"
        });
        let selected = self
            .selected
            .borrow()
            .as_ref()
            .and_then(|id| model.devices.get(id))
            .cloned();
        self.device_name.set_label(
            selected
                .as_ref()
                .map(|d| d.name.as_str())
                .unwrap_or("All devices"),
        );
        self.device_picker
            .set_tooltip_text(selected.as_ref().map(|device| device.name.as_str()));
        let phone_state = (selected.clone(), model.connected, self.busy());
        let phone_changed = self.phone_state.borrow().as_ref() != Some(&phone_state);
        if phone_changed {
            *self.phone_state.borrow_mut() = Some(phone_state);
        }
        self.status_bar
            .set_visible(!model.connected || !model.notice.is_empty());
        self.dismiss_status.set_visible(!model.notice.is_empty());
        let is_error =
            !model.notice.is_empty() && self.error_notice.borrow().as_ref() == Some(&model.notice);
        if is_error && model.connected {
            self.status_bar.add_css_class("error");
        } else {
            self.status_bar.remove_css_class("error");
        }
        if model.connected {
            self.status_bar.remove_css_class("warning");
        } else {
            self.status_bar.add_css_class("warning");
        }
        let status = if !model.connected {
            if model.notice.is_empty() {
                "Reconnecting to Handover…".to_owned()
            } else {
                format!("Reconnecting to Handover…\n{}", model.notice)
            }
        } else {
            model.notice.clone()
        };
        self.status.set_label(&status);
        drop(model);
        self.refresh_notification_reply();
        if self.page.get() == Page::Media {
            self.update_audio_diagnostics();
        } else {
            self.audio_diagnostics.borrow_mut().take();
        }
        if phone_changed {
            self.render_phone();
        }
        self.refresh.set_visible(matches!(
            self.page.get(),
            Page::Overview
                | Page::Connection
                | Page::Settings
                | Page::Sharing
                | Page::Clipboard
                | Page::Media
                | Page::Calls
        ));
        self.search
            .set_placeholder_text(Some(match self.page.get() {
                Page::Contacts => "Search contacts",
                Page::Clipboard => "Search clipboard history",
                Page::PhoneFiles => "Filter phone files",
                _ => "Search notifications",
            }));
        let show_search = matches!(
            self.page.get(),
            Page::Notifications | Page::Contacts | Page::Clipboard | Page::PhoneFiles
        );
        self.search.set_visible(show_search);
        self.filters.set_visible(show_search);
        if !rebuild {
            self.rendering.set(false);
            return;
        }
        self.viewport.take();
        if self.page.get() != Page::Notifications {
            self.notification_rows.borrow_mut().clear();
        }
        self.download_section.take();
        while let Some(child) = self.body.first_child() {
            self.body.remove(&child);
        }
        match self.page.get() {
            Page::Overview => self.overview(),
            Page::Calls => self.calls(),
            Page::PhoneFiles => self.phone_files(),
            Page::Notifications => self.notifications(),
            Page::Sharing => self.sharing(),
            Page::Contacts => self.contacts(),
            Page::Clipboard => self.clipboard_history(),
            Page::Media => self.media(),
            Page::Connection => self.pairing(),
            Page::Settings => self.settings_page(),
        }
        self.rendering.set(false);
    }
    fn matches_device(&self, id: &DeviceId) -> bool {
        self.selected
            .borrow()
            .as_ref()
            .is_none_or(|selected| selected == id)
    }
}
fn text(value: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(value));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.add_css_class(class);
    label
}
fn loading_row() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let spinner = gtk::Spinner::new();
    spinner.start();
    row.append(&spinner);
    row.append(&text("Loading…", "card-subtitle"));
    row
}
fn card(title: &str, subtitle: &str) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("card");
    card.append(&text(title, "card-title"));
    if !subtitle.is_empty() {
        card.append(&text(subtitle, "card-subtitle"));
    }
    card
}

fn empty(icon: &str, title: &str, description: &str) -> gtk::Box {
    let area = gtk::Box::new(gtk::Orientation::Vertical, 10);
    area.add_css_class("empty-state");
    area.set_halign(gtk::Align::Center);
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(38);
    image.add_css_class("dim-label");
    area.append(&image);
    let title = text(title, "empty-title");
    title.set_xalign(0.5);
    area.append(&title);
    let label = text(description, "card-subtitle");
    label.set_xalign(0.5);
    area.append(&label);
    area
}
