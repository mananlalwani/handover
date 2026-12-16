use super::*;

pub(super) struct NotificationRow {
    note: Notification,
    device: Option<String>,
    ready: bool,
    busy: bool,
    row: gtk::Box,
}

impl Window {
    pub(super) fn button(
        self: &Rc<Self>,
        label: &str,
        ready: bool,
        request: Request,
    ) -> gtk::Button {
        let button = gtk::Button::with_label(label);
        button.set_sensitive(ready && !self.busy());
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade()
                && !this.busy()
            {
                this.request(request.clone());
            }
        });
        button
    }
    pub(super) fn render_phone(self: &Rc<Self>) {
        while let Some(child) = self.phone_pane.first_child() {
            self.phone_pane.remove(&child);
        }
        let model = self.model.borrow();
        let selected = self.selected.borrow();
        let Some(device) = selected.as_ref().and_then(|id| model.devices.get(id)) else {
            self.phone_pane.append(&toolbar_text(
                if model.connected {
                    "All devices"
                } else {
                    "Service offline"
                },
                "card-subtitle",
            ));
            return;
        };
        let ready = model.ready(&device.id);
        let state = if ready {
            "Connected"
        } else if device.paired {
            "Offline"
        } else {
            "Not paired"
        };
        let battery = device
            .battery
            .map(|b| {
                format!(
                    " · {}%{}",
                    b.percentage(),
                    if ready {
                        if b.charging { " charging" } else { " battery" }
                    } else {
                        " last known"
                    }
                )
            })
            .unwrap_or_default();
        self.phone_pane.append(&toolbar_text(
            &format!("{state}{battery}"),
            if ready {
                "connected-label"
            } else {
                "card-subtitle"
            },
        ));
    }
    pub(super) fn overview(self: &Rc<Self>) {
        let model = self.model.borrow();
        let selected = self.selected.borrow().clone();
        let Some(device) = selected.as_ref().and_then(|id| model.devices.get(id)) else {
            if model.devices.is_empty() {
                self.body.append(&empty(
                    "phone-symbolic",
                    "Connect your phone",
                    "Open Handover on Android, tap Pair desktop, then confirm the code in Devices & pairing.",
                ));
            } else {
                let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
                panel.add_css_class("detail-list");
                for device in model.devices.values() {
                    let button = gtk::Button::new();
                    button.add_css_class("flat");
                    button.add_css_class("settings-row");
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                    row.append(&gtk::Image::from_icon_name("phone-symbolic"));
                    let labels = gtk::Box::new(gtk::Orientation::Vertical, 4);
                    labels.set_hexpand(true);
                    labels.append(&text(&device.name, "card-title"));
                    labels.append(&text(
                        if model.ready(&device.id) {
                            "Online"
                        } else {
                            "Offline"
                        },
                        "card-subtitle",
                    ));
                    row.append(&labels);
                    row.append(&gtk::Image::from_icon_name("go-next-symbolic"));
                    button.set_child(Some(&row));
                    button.update_property(&[gtk::accessible::Property::Label(&device.name)]);
                    let weak = Rc::downgrade(self);
                    let id = device.id.clone();
                    button.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            this.select_device(Some(id.clone()));
                            this.render();
                        }
                    });
                    panel.append(&button);
                }
                self.body.append(&panel);
            }
            return;
        };
        let ready = model.ready(&device.id);
        let hero = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        hero.add_css_class("phone-identity");
        let icon = gtk::Image::from_icon_name("phone-symbolic");
        icon.set_pixel_size(32);
        icon.set_valign(gtk::Align::Center);
        hero.append(&icon);
        let labels = gtk::Box::new(gtk::Orientation::Vertical, 3);
        labels.set_valign(gtk::Align::Center);
        labels.set_hexpand(true);
        labels.append(&text(&device.name, "device-heading"));
        let status_copy = if ready {
            if let Some(battery) = device.battery {
                format!(
                    "Connected · {}%{}",
                    battery.percentage(),
                    if battery.charging { " charging" } else { "" }
                )
            } else {
                "Connected".to_owned()
            }
        } else {
            "Offline · Open Handover on the phone to reconnect".to_owned()
        };
        labels.append(&text(&status_copy, "card-subtitle"));
        hero.append(&labels);
        let hero_actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        hero_actions.set_valign(gtk::Align::Center);
        let view = self.button(
            "View phone screen",
            ready,
            Request::ViewPhoneScreen(device.id.clone()),
        );
        view.set_tooltip_text(Some(
            "Request a read-only screen view. Your phone asks for approval before sharing.",
        ));
        view.add_css_class("suggested-action");
        hero_actions.append(&view);
        hero.append(&hero_actions);
        self.body.append(&hero);

        // Quiet Now Playing row when the selected phone has an active media session.
        if let Some(session) = model
            .media
            .values()
            .filter(|m| m.id.device_id == device.id)
            .max_by_key(|m| m.playback == PlaybackState::Playing)
        {
            let playing = session.playback == PlaybackState::Playing;
            let glance = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            glance.add_css_class("detail-list");
            glance.add_css_class("settings-row");
            let art_icon = gtk::Image::from_icon_name("multimedia-player-symbolic");
            art_icon.add_css_class("dim-label");
            glance.append(&art_icon);
            let info = gtk::Box::new(gtk::Orientation::Vertical, 2);
            info.set_hexpand(true);
            let title_text = session
                .title
                .as_deref()
                .filter(|t| !t.is_empty())
                .unwrap_or(&session.application);
            let title_lbl = text(title_text, "row-title");
            title_lbl.set_wrap(false);
            title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            info.append(&title_lbl);
            let artist = session.artist.as_deref().filter(|a| !a.is_empty());
            let app = (!session.application.is_empty()).then_some(session.application.as_str());
            let subtitle = match (artist, app) {
                (Some(a), Some(p)) => format!("{a} · {p}"),
                (Some(a), None) => a.to_owned(),
                (None, Some(p)) => p.to_owned(),
                (None, None) => if playing { "Playing" } else { "Paused" }.to_owned(),
            };
            let sub_lbl = text(&subtitle, "card-subtitle");
            sub_lbl.set_wrap(false);
            sub_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            info.append(&sub_lbl);
            glance.append(&info);
            let controls = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            controls.set_valign(gtk::Align::Center);
            for (icon_name, tooltip, cmd) in [
                (
                    "media-skip-backward-symbolic",
                    "Previous track",
                    MediaCommand::Previous {
                        id: session.id.clone(),
                    },
                ),
                (
                    if playing {
                        "media-playback-pause-symbolic"
                    } else {
                        "media-playback-start-symbolic"
                    },
                    if playing { "Pause" } else { "Play" },
                    if playing {
                        MediaCommand::Pause {
                            id: session.id.clone(),
                        }
                    } else {
                        MediaCommand::Play {
                            id: session.id.clone(),
                        }
                    },
                ),
                (
                    "media-skip-forward-symbolic",
                    "Next track",
                    MediaCommand::Next {
                        id: session.id.clone(),
                    },
                ),
            ] {
                let btn = gtk::Button::from_icon_name(icon_name);
                btn.add_css_class("flat");
                btn.set_tooltip_text(Some(tooltip));
                btn.set_sensitive(ready && !self.busy());
                let weak = Rc::downgrade(self);
                btn.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade()
                        && !this.busy()
                    {
                        this.request(Request::Media(cmd.clone()));
                    }
                });
                controls.append(&btn);
            }
            let open_media = gtk::Button::from_icon_name("go-next-symbolic");
            open_media.add_css_class("flat");
            open_media.set_tooltip_text(Some("Open Media"));
            let weak = Rc::downgrade(self);
            open_media.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.navigate(Page::Media);
                }
            });
            controls.append(&open_media);
            glance.append(&controls);
            self.body.append(&glance);
        }

        let tools = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(24)
            .row_spacing(12)
            .build();
        for (title, actions) in [
            (
                "Send to phone",
                self.share_actions(&device.id).upcast::<gtk::Widget>(),
            ),
            (
                "Capture on phone",
                self.capture_actions(&device.id).upcast::<gtk::Widget>(),
            ),
        ] {
            let group = gtk::Box::new(gtk::Orientation::Vertical, 8);
            group.append(&text(title, "list-heading"));
            group.append(&actions);
            tools.append(&group);
        }
        self.body.append(&tools);
        self.body.append(&text("Device controls", "list-heading"));
        let controls = self.phone_primary_controls(&device.id);
        let secondary = self.phone_secondary_controls(&device.id);
        while let Some(row) = secondary.first_child() {
            secondary.remove(&row);
            controls.append(&row);
        }
        self.body.append(&controls);
        self.body.append(&self.remote_input(&device.id));
    }
    fn share_actions(self: &Rc<Self>, id: &DeviceId) -> gtk::FlowBox {
        let model = self.model.borrow();
        let ready = model.ready(id);
        let files = ready
            && model
                .devices
                .get(id)
                .is_some_and(|d| d.capabilities.contains(&Capability::FileTransfer));
        let actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .column_spacing(4)
            .row_spacing(4)
            .build();
        for (label, icon, kind) in [
            ("Send file", "folder-open-symbolic", 0),
            ("Send link", "insert-link-symbolic", 1),
            ("Send clipboard text", "edit-paste-symbolic", 2),
        ] {
            let button = gtk::Button::with_label(label);
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            content.set_halign(gtk::Align::Center);
            content.append(&gtk::Image::from_icon_name(icon));
            content.append(&toolbar_text(label, "action-label"));
            button.set_child(Some(&content));
            button.set_tooltip_text(Some(label));
            button.add_css_class("share-action");
            button.set_sensitive((if kind == 2 { ready } else { files }) && !self.busy());
            let weak = Rc::downgrade(self);
            let id = id.clone();
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    if kind == 0 {
                        this.select_device(Some(id.clone()));
                        this.navigate(Page::Sharing);
                        this.choose_files();
                    } else {
                        this.text_dialog_to(id.clone(), kind - 1);
                    }
                }
            });
            actions.append(&button);
        }
        actions
    }
    pub(super) fn notifications(self: &Rc<Self>) {
        self.notification_drafts();
        let previous = self.notification_rows.take();
        let model = self.model.borrow();
        let query = self.search.text().to_lowercase();
        let all_device_notes: Vec<_> = model
            .notifications
            .values()
            .filter(|n| self.matches_device(&n.id.device_id))
            .collect();
        let mut app_names: Vec<String> = all_device_notes
            .iter()
            .filter(|n| !n.app_name.is_empty())
            .map(|n| n.app_name.clone())
            .collect();
        app_names.sort();
        app_names.dedup();
        if app_names.len() > 1 {
            let filter_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            filter_bar.add_css_class("app-filter-bar");
            let all_btn = gtk::Button::with_label("All");
            all_btn.add_css_class("flat");
            all_btn.add_css_class("filter-chip");
            if query.is_empty() {
                all_btn.add_css_class("selected");
            }
            let weak = Rc::downgrade(self);
            all_btn.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.search.set_text("");
                }
            });
            filter_bar.append(&all_btn);
            for app in app_names.iter().take(6) {
                let chip = gtk::Button::with_label(app);
                chip.add_css_class("flat");
                chip.add_css_class("filter-chip");
                if query == app.to_lowercase() {
                    chip.add_css_class("selected");
                }
                let weak = Rc::downgrade(self);
                let target = app.clone();
                chip.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        if this.search.text().eq_ignore_ascii_case(&target) {
                            this.search.set_text("");
                        } else {
                            this.search.set_text(&target);
                        }
                    }
                });
                filter_bar.append(&chip);
            }
            self.body.append(&filter_bar);
        }
        let mut notes = all_device_notes
            .into_iter()
            .filter(|n| {
                query.is_empty()
                    || format!("{} {} {}", n.app_name, n.title, n.body)
                        .to_lowercase()
                        .contains(&query)
            })
            .collect::<Vec<_>>();
        notes.sort_by(|a, b| (&a.app_name, &a.id).cmp(&(&b.app_name, &b.id)));
        if notes.is_empty() {
            self.body.append(&empty(
                "preferences-system-notifications-symbolic",
                if query.is_empty() {
                    "No notifications"
                } else {
                    "No results"
                },
                if query.is_empty() {
                    "Notifications from your phone appear here."
                } else {
                    "Try a different search."
                },
            ));
            return;
        }
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("notification-list");
        let mut previous = previous;
        for &note in notes.iter().take(100) {
            let device = self
                .selected
                .borrow()
                .is_none()
                .then(|| model.name(&note.id.device_id));
            let ready = model.ready(&note.id.device_id);
            let busy = self.busy();
            if let Some(existing) = previous.remove(&note.id)
                && existing.note == *note
                && existing.device == device
                && existing.ready == ready
                && existing.busy == busy
            {
                if let Some(parent) = existing.row.parent().and_downcast::<gtk::Box>() {
                    parent.remove(&existing.row);
                }
                list.append(&existing.row);
                self.notification_rows
                    .borrow_mut()
                    .insert(note.id.clone(), existing);
                continue;
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.add_css_class("notification-item");
            let initials = note
                .app_name
                .split_whitespace()
                .filter_map(|word| word.chars().next())
                .take(2)
                .flat_map(char::to_uppercase)
                .collect::<String>();
            let badge = gtk::Label::new(Some(if initials.is_empty() { "?" } else { &initials }));
            badge.add_css_class("notification-app-badge");
            badge.set_size_request(32, 32);
            badge.set_valign(gtk::Align::Start);
            row.append(&badge);
            let content = gtk::Box::new(gtk::Orientation::Vertical, 5);
            content.set_hexpand(true);
            let context = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let app = text(&note.app_name, "notification-app-name");
            app.set_wrap(false);
            app.set_ellipsize(gtk::pango::EllipsizeMode::End);
            app.set_hexpand(true);
            context.append(&app);
            if self.selected.borrow().is_none() {
                let device = text(&model.name(&note.id.device_id), "notification-device");
                device.set_wrap(false);
                device.set_ellipsize(gtk::pango::EllipsizeMode::End);
                device.set_max_width_chars(18);
                context.append(&device);
            }
            if note.clearable {
                let dismiss = self.button(
                    "Dismiss on phone",
                    model.ready(&note.id.device_id),
                    Request::Dismiss(note.id.clone()),
                );
                dismiss.set_icon_name("window-close-symbolic");
                dismiss.set_tooltip_text(Some("Dismiss on phone"));
                dismiss.update_property(&[gtk::accessible::Property::Label("Dismiss on phone")]);
                dismiss.add_css_class("flat");
                dismiss.add_css_class("notification-dismiss");
                context.append(&dismiss);
            }
            content.append(&context);
            if !note.title.is_empty() {
                let title = text(&note.title, "notification-title");
                title.set_selectable(true);
                content.append(&title);
            }
            if let Some(progress) = note.progress {
                let label = if model.ready(&note.id.device_id) {
                    progress.label()
                } else {
                    format!("Last reported · {}", progress.label())
                };
                if let handover_core::NotificationProgress::Measured { current, total } = progress
                    && total > 0
                {
                    let bar = gtk::ProgressBar::new();
                    bar.set_fraction(f64::from(current) / f64::from(total));
                    bar.set_show_text(true);
                    bar.set_text(Some(&label));
                    content.append(&bar);
                } else {
                    content.append(&text(&label, "notification-body"));
                }
            }
            if !note.body.is_empty() {
                let body = text(&note.body, "notification-body");
                body.set_selectable(true);
                body.set_lines(6);
                body.set_ellipsize(gtk::pango::EllipsizeMode::End);
                content.append(&body);
            }
            if !note.actions.is_empty() || note.reply_supported {
                let actions = gtk::FlowBox::new();
                actions.set_selection_mode(gtk::SelectionMode::None);
                actions.set_min_children_per_line(1);
                actions.set_max_children_per_line(8);
                actions.set_column_spacing(4);
                actions.set_row_spacing(4);
                actions.set_halign(gtk::Align::Start);
                actions.add_css_class("notification-actions");
                for action in &note.actions {
                    let button = self.button(
                        &action.label,
                        model.ready(&note.id.device_id),
                        Request::Action(note.id.clone(), action.id.clone()),
                    );
                    button.add_css_class("flat");
                    actions.insert(&button, -1);
                }
                if note.reply_supported {
                    let reply = gtk::Button::with_label("Reply…");
                    reply.set_sensitive(model.ready(&note.id.device_id) && !self.busy());
                    reply.add_css_class("flat");
                    let weak = Rc::downgrade(self);
                    let id = note.id.clone();
                    reply.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            this.open_notification_reply(id.clone());
                        }
                    });
                    actions.insert(&reply, -1);
                }
                content.append(&actions);
            }
            row.append(&content);
            list.append(&row);
            self.notification_rows.borrow_mut().insert(
                note.id.clone(),
                NotificationRow {
                    note: note.clone(),
                    device,
                    ready,
                    busy,
                    row,
                },
            );
        }
        self.body.append(&list);
        if notes.len() > 100 {
            self.body.append(&text(
                "100 shown. Search to narrow the list.",
                "card-subtitle",
            ));
        }
    }
    pub(super) fn prompt_phone_capture(self: &Rc<Self>, device: DeviceId, scan: bool) {
        let dialog = gtk::FileDialog::builder()
            .title("Save phone capture in…")
            .build();
        let weak = Rc::downgrade(self);
        dialog.select_folder(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |result| {
                if let (Some(this), Ok(folder)) = (weak.upgrade(), result) {
                    if let Some(path) = folder
                        .path()
                        .and_then(|p| p.into_os_string().into_string().ok())
                    {
                        this.request(Request::Capture(device, path, scan));
                    } else {
                        this.transient_notice("Choose a local folder.");
                    }
                }
            },
        );
    }
    fn capture_actions(self: &Rc<Self>, id: &DeviceId) -> gtk::Box {
        let capture = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        for (label, scan) in [("Take photo…", false), ("Scan document…", true)] {
            let button = gtk::Button::with_label(label);
            button.add_css_class("share-action");
            button.set_sensitive(self.model.borrow().ready(id) && !self.busy());
            let weak = Rc::downgrade(self);
            let device = id.clone();
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.prompt_phone_capture(device.clone(), scan);
                }
            });
            button.set_tooltip_text(Some(if scan {
                "Choose where to save the PDF, then scan and review pages on the phone."
            } else {
                "Choose where to save the JPEG, then take and review a photo on the phone."
            }));
            capture.append(&button);
        }
        capture
    }

    pub(super) fn sharing(self: &Rc<Self>) {
        self.file_tabs();
        let model = self.model.borrow();
        if let Some(id) = self.selected.borrow().as_ref() {
            self.body.append(&self.share_actions(id));
            self.body.append(&self.capture_actions(id));
        } else {
            self.body.append(&text(
                "Select a phone to send links, take photos or scan documents.",
                "card-subtitle",
            ));
        }
        self.body.append(&self.file_composer());
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        heading.append(&text("Recent transfers", "list-heading"));
        let note = text("This session", "card-subtitle");
        note.set_hexpand(true);
        note.set_xalign(1.0);
        note.set_tooltip_text(Some(
            "Keeps the last 128 observed transfers until Handover restarts.",
        ));
        heading.append(&note);
        self.body.append(&heading);
        let mut count = 0;
        let saved: BTreeSet<_> = model
            .transfers
            .iter()
            .filter_map(|item| match &item.event {
                TransferActivityEvent::Download { download } => match &download.state {
                    FileDownloadState::Completed { path } => Some((&download.device_id, path)),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        for item in &model.transfers {
            let (id, title, detail): (&DeviceId, String, String) = match &item.event {
                TransferActivityEvent::Received { share } => (
                    &share.device_id,
                    if matches!(share.resource, SharedResource::Page { .. }) {
                        "Continue from phone"
                    } else {
                        "Received"
                    }
                    .into(),
                    match &share.resource {
                        SharedResource::File { path } => std::path::Path::new(path)
                            .file_name()
                            .map(|v| v.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "File".into()),
                        SharedResource::Url { url } => url.clone(),
                        SharedResource::Page { origin, title, .. } => format!("{origin}\n{title}"),
                    },
                ),
                TransferActivityEvent::Progress { progress } => (
                    &progress.device_id,
                    "Sending".into(),
                    format!(
                        "{} of {} · Awaiting confirmation",
                        transfer_size(progress.bytes_sent),
                        transfer_size(progress.total_bytes)
                    ),
                ),
                TransferActivityEvent::Result { result } => (
                    &result.device_id,
                    match result.status {
                        ShareStatus::Completed => "Received by phone",
                        ShareStatus::Failed => "Transfer failed",
                    }
                    .into(),
                    result
                        .reason
                        .map(|r| failure(r).to_string())
                        .unwrap_or_else(|| "Transfer complete".into()),
                ),
                TransferActivityEvent::Download { download } => {
                    let basename = std::path::Path::new(&download.source_path)
                        .file_name()
                        .and_then(|v| v.to_str())
                        .unwrap_or(&download.source_path);
                    let (title, detail) = match &download.state {
                        FileDownloadState::Queued => (
                            "Download queued",
                            format!("{basename} · Waiting for the phone"),
                        ),
                        FileDownloadState::Preparing {
                            processed_bytes,
                            total_bytes,
                        } => (
                            "Checking source",
                            format!(
                                "{basename} · {}{} checked",
                                transfer_size(*processed_bytes),
                                total_bytes
                                    .map(|n| format!(" of {}", transfer_size(n)))
                                    .unwrap_or_default()
                            ),
                        ),
                        FileDownloadState::Receiving => {
                            ("Downloading", format!("{basename} · Receiving from phone"))
                        }
                        FileDownloadState::Verifying => (
                            "Verifying download",
                            format!("{basename} · Checking received files"),
                        ),
                        FileDownloadState::Paused { reason } => (
                            "Download paused",
                            format!("{basename} · {}", super::download_failure(*reason)),
                        ),
                        FileDownloadState::Cancelled => ("Download cancelled", basename.to_owned()),
                        FileDownloadState::Completed { path } => {
                            ("Download saved", format!("{basename} · {path}"))
                        }
                        FileDownloadState::Failed { reason } => (
                            "Download failed",
                            format!("{basename} · {}", super::download_failure(*reason)),
                        ),
                    };
                    (&download.device_id, title.into(), detail)
                }
            };
            if !self.matches_device(id) {
                continue;
            }
            if let TransferActivityEvent::Received { share } = &item.event
                && let SharedResource::File { path } = &share.resource
                && saved.contains(&(&share.device_id, path))
            {
                continue;
            }
            count += 1;
            let time = glib::DateTime::from_unix_local(
                (item.observed_at_ms / 1000).min(i64::MAX as u64) as i64,
            )
            .ok()
            .and_then(|d| d.format("%b %e · %H:%M").ok())
            .map(|s| s.to_string())
            .unwrap_or_default();
            let card = card(&title, &format!("{} · {time}", model.name(id)));
            card.add_css_class("transfer-row");
            let label = text(&detail, "body-copy");
            label.set_lines(6);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_selectable(true);
            card.append(&label);
            if let TransferActivityEvent::Received { share } = &item.event
                && let SharedResource::Page { id, .. } = &share.resource
            {
                let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                for (name, open) in [("Continue in browser", true), ("Dismiss", false)] {
                    let button = gtk::Button::with_label(name);
                    let weak = Rc::downgrade(self);
                    let key = id.clone();
                    button.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            this.request(Request::PageAction(key.clone(), open));
                        }
                    });
                    actions.append(&button);
                }
                card.append(&actions);
            }
            if let TransferActivityEvent::Download { download } = &item.event {
                let p = &download.progress;
                let mut progress = Vec::new();
                if p.total_bytes.is_some() || p.received_bytes > 0 {
                    progress.push(match p.total_bytes {
                        Some(total) => format!(
                            "{} / {}",
                            transfer_size(p.received_bytes),
                            transfer_size(total)
                        ),
                        None => transfer_size(p.received_bytes),
                    });
                }
                if p.total_files.is_some() || p.completed_files > 0 {
                    progress.push(match p.total_files {
                        Some(total) => format!("{} / {} files", p.completed_files, total),
                        None => format!("{} files", p.completed_files),
                    });
                }
                if !progress.is_empty() {
                    card.append(&text(&progress.join(" · "), "card-subtitle"));
                }
                let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                for control in [DownloadControl::Resume, DownloadControl::Cancel] {
                    if download.controls.contains(&control) {
                        let label = if control == DownloadControl::Resume {
                            "Resume"
                        } else {
                            "Cancel"
                        };
                        let button = gtk::Button::with_label(label);
                        button.set_sensitive(if control == DownloadControl::Resume {
                            model.ready(id)
                        } else {
                            model.connected
                        });
                        let weak = Rc::downgrade(self);
                        let device = download.device_id.clone();
                        let transfer = download.transfer_id.clone();
                        button.connect_clicked(move |_| {
                            if let Some(this) = weak.upgrade() {
                                this.request(Request::DownloadControl(
                                    device.clone(),
                                    transfer.clone(),
                                    control,
                                ));
                            }
                        });
                        actions.append(&button);
                    }
                }
                if actions.first_child().is_some() {
                    card.append(&actions);
                }
            }
            // Paths are not opened automatically. The user chooses whether to reveal a received file.
            if let TransferActivityEvent::Received {
                share:
                    ReceivedShare {
                        resource: SharedResource::File { path },
                        ..
                    },
            } = &item.event
            {
                let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let file = std::path::Path::new(path);
                if file
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "mp4"
                                | "m4v"
                                | "webm"
                                | "mkv"
                                | "mov"
                                | "mp3"
                                | "m4a"
                                | "ogg"
                                | "opus"
                                | "flac"
                                | "wav"
                        )
                    })
                {
                    let play = gtk::Button::with_label("Play on this computer");
                    let parent = self.window.downgrade();
                    let file = gio::File::for_path(file);
                    play.connect_clicked(move |_| {
                        let Some(parent) = parent.upgrade() else {
                            return;
                        };
                        let window = gtk::Window::builder()
                            .title("Shared media")
                            .transient_for(&parent)
                            .destroy_with_parent(true)
                            .default_width(720)
                            .default_height(440)
                            .build();
                        window.add_css_class("control");
                        if !file.path().is_some_and(|path| {
                            path.symlink_metadata().is_ok_and(|meta| meta.is_file())
                        }) {
                            window
                                .set_child(Some(&media_error("This file is no longer available.")));
                            window.present();
                            return;
                        }
                        let stream = gtk::MediaFile::for_file(&file);
                        let video = gtk::Video::for_media_stream(Some(&stream));
                        video.set_vexpand(true);
                        let error = media_error(
                            "Playback unavailable. Check the file and installed codecs.",
                        );
                        error.set_visible(false);
                        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
                        content.append(&video);
                        content.append(&error);
                        stream.connect_error_notify(move |media| {
                            error.set_visible(media.error().is_some())
                        });
                        window.set_child(Some(&content));
                        window.present();
                        stream.play();
                        window.connect_close_request(move |_| {
                            stream.pause();
                            stream.clear();
                            glib::Propagation::Proceed
                        });
                    });
                    actions.append(&play);
                }
                let path = std::path::Path::new(path).parent().map(|p| p.to_path_buf());
                if let Some(path) = path {
                    let open = gtk::Button::with_label("Open containing folder");
                    open.connect_clicked(move |_| {
                        let uri = gio::File::for_path(&path).uri();
                        let _ = gio::AppInfo::launch_default_for_uri(
                            &uri,
                            None::<&gio::AppLaunchContext>,
                        );
                    });
                    actions.append(&open);
                }
                if actions.first_child().is_some() {
                    card.append(&actions);
                }
            }
            if let TransferActivityEvent::Download {
                download:
                    FileDownload {
                        state: FileDownloadState::Completed { path },
                        kind,
                        ..
                    },
            } = &item.event
                && let Some(path) = std::path::Path::new(path).parent().map(|p| p.to_path_buf())
            {
                let target = if *kind == FileDownloadKind::Directory {
                    path.clone()
                } else {
                    path.parent()
                        .unwrap_or(std::path::Path::new("."))
                        .to_path_buf()
                };
                let open = gtk::Button::with_label(if *kind == FileDownloadKind::Directory {
                    "Open folder"
                } else {
                    "Open containing folder"
                });
                open.connect_clicked(move |_| {
                    let uri = gio::File::for_path(&target).uri();
                    let _ =
                        gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
                });
                card.append(&open);
            }
            self.body.append(&card);
        }
        if count == 0 {
            self.body
                .append(&text("No recent transfers", "card-subtitle"));
        }
    }
    pub(super) fn text_dialog_to(self: &Rc<Self>, id: DeviceId, kind: u8) {
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some(if kind == 0 {
                "Send link"
            } else {
                "Send clipboard text"
            }),
            Some(&format!("To {}", self.model.borrow().name(&id))),
        );
        dialog.set_application(self.window.application().as_ref());
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("send", "Send");
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("send"));
        dialog.set_response_appearance("send", adw::ResponseAppearance::Suggested);
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some(if kind == 0 {
            "https://…"
        } else {
            "Text to send to your phone"
        }));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_margin_start(20);
        content.set_margin_end(20);
        content.set_margin_top(20);
        content.set_margin_bottom(20);
        let error = text(
            "Device disconnected. Reconnect before sending.",
            "transfer-error",
        );
        error.set_visible(false);
        content.append(&entry);
        content.append(&error);
        dialog.set_extra_child(Some(&content));
        dialog.set_response_enabled("send", false);
        let weak_dialog = dialog.downgrade();
        entry.connect_changed(move |entry| {
            if let Some(dialog) = weak_dialog.upgrade() {
                dialog.set_response_enabled("send", !entry.text().trim().is_empty());
            }
        });
        let weak_dialog = dialog.downgrade();
        entry.connect_activate(move |entry| {
            if !entry.text().trim().is_empty()
                && let Some(dialog) = weak_dialog.upgrade()
            {
                dialog.response("send");
            }
        });
        if kind == 1 {
            let weak = entry.downgrade();
            self.window
                .clipboard()
                .read_text_async(None::<&gio::Cancellable>, move |result| {
                    if let (Some(entry), Ok(Some(text))) = (weak.upgrade(), result)
                        && entry.text().is_empty()
                    {
                        entry.set_text(&text);
                    }
                });
        }
        let weak = Rc::downgrade(self);
        let input = entry.clone();
        dialog.connect_response(None, move |dialog, response| {
            let entry = &input;
            if response == "send" {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                let value = entry.text().to_string();
                if value.trim().is_empty() {
                    entry.grab_focus();
                    return;
                }
                if !this.model.borrow().ready(&id) {
                    error.set_visible(true);
                    entry.grab_focus();
                    return;
                }
                this.request(if kind == 0 {
                    Request::SendLink(id.clone(), value)
                } else {
                    Request::Clipboard(id.clone(), value)
                });
            }
            dialog.close();
        });
        dialog.present();
        entry.grab_focus();
    }
    pub(super) fn contacts(self: &Rc<Self>) {
        let model = self.model.borrow();
        let query = self.search.text().to_lowercase();
        let contacts = model
            .contacts
            .iter()
            .filter(|c| self.matches_device(&c.device_id) && c.matches_query(&query))
            .collect::<Vec<_>>();
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let count = text(
            &format!(
                "{} contact{}",
                contacts.len(),
                if contacts.len() == 1 { "" } else { "s" }
            ),
            "card-subtitle",
        );
        count.set_hexpand(true);
        toolbar.append(&count);
        if let Some(id) = self.selected.borrow().clone() {
            let sync = self.button(
                "Sync contacts from phone",
                model.ready(&id),
                Request::SyncContacts(id),
            );
            sync.set_icon_name("view-refresh-symbolic");
            sync.set_tooltip_text(Some("Sync contacts from phone"));
            sync.update_property(&[gtk::accessible::Property::Label("Sync contacts from phone")]);
            sync.add_css_class("flat");
            toolbar.append(&sync);
        }
        self.body.append(&toolbar);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("detail-list");
        if !contacts.is_empty() {
            self.body.append(&list);
        }
        self.windowed_rows(
            &list,
            contacts.iter().take(100).map(|c| (**c).clone()).collect(),
            106,
            |this, contact| {
                let model = this.model.borrow();
                let device = if this.selected.borrow().is_none() {
                    model.name(&contact.device_id)
                } else {
                    String::new()
                };
                let card = card(&contact.display_name, &device);
                card.add_css_class("contact-row");
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                let avatar = contact_images::avatar(&contact.display_name, 42);
                contact_images::load_photo(
                    &avatar,
                    &format!("{}:{}", contact.device_id, contact.local_id),
                    contact.photo.as_deref(),
                );
                row.append(&avatar);
                card.set_hexpand(true);
                row.append(&card);
                for address in contact.phones.iter().chain(&contact.emails) {
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    let label = text(address, "body-copy");
                    label.set_hexpand(true);
                    label.set_selectable(true);
                    row.append(&label);
                    let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
                    copy.set_valign(gtk::Align::Center);
                    copy.set_tooltip_text(Some("Copy"));
                    copy.update_property(&[gtk::accessible::Property::Label("Copy address")]);
                    copy.add_css_class("flat");
                    let value = address.clone();
                    let clipboard = this.window.clipboard();
                    let weak = Rc::downgrade(this);
                    copy.connect_clicked(move |_| {
                        clipboard.set_text(&value);
                        if let Some(this) = weak.upgrade() {
                            this.transient_notice("Copied to clipboard");
                        }
                    });
                    row.append(&copy);
                    if contact.phones.contains(address)
                        && let Some(number) = dial_number(address)
                    {
                        let call = gtk::Button::with_label("Call…");
                        call.set_valign(gtk::Align::Center);
                        call.set_sensitive(
                            model.ready(&contact.device_id)
                                && model
                                    .calls
                                    .get(&contact.device_id)
                                    .is_some_and(|c| c.controls.contains(&CallAction::Place))
                                && !this.busy(),
                        );
                        let weak = Rc::downgrade(this);
                        let id = contact.device_id.clone();
                        call.connect_clicked(move |_| {
                            if let Some(this) = weak.upgrade() {
                                this.select_device(Some(id.clone()));
                                this.dial_address.replace(number.clone());
                                this.navigate(Page::Calls);
                            }
                        });
                        row.append(&call);
                        let msg = gtk::Button::from_icon_name("user-available-symbolic");
                        msg.set_valign(gtk::Align::Center);
                        msg.add_css_class("flat");
                        msg.set_tooltip_text(Some("Open Messages"));
                        msg.update_property(&[gtk::accessible::Property::Label("Open Messages")]);
                        let weak = Rc::downgrade(this);
                        msg.connect_clicked(move |_| {
                            if let Some(this) = weak.upgrade() {
                                this.launch_messages();
                            }
                        });
                        row.append(&msg);
                    }
                    card.append(&row);
                }
                row.add_css_class("contact-with-avatar");
                row
            },
        );
        if contacts.is_empty() {
            self.body.append(&empty(
                "avatar-default-symbolic",
                if query.is_empty() {
                    "No contacts"
                } else {
                    "No results"
                },
                if query.is_empty() {
                    "Sync contacts from a connected phone."
                } else {
                    "Try a different search."
                },
            ));
        }
        if contacts.len() > 100 {
            self.body.append(&text(
                "Showing the first 100 contacts. Search to narrow the list.",
                "card-subtitle",
            ));
        }
    }
    pub(super) fn media(self: &Rc<Self>) {
        self.laptop_audio();
        self.body.append(&text("Phone playback", "list-heading"));
        if let Some(id) = self.selected.borrow().clone() {
            self.body.append(&self.phone_volume_panel(&id));
        }
        let model = self.model.borrow();
        let mut count = 0;
        for session in model
            .media
            .values()
            .filter(|s| self.matches_device(&s.id.device_id))
        {
            count += 1;
            let panel = gtk::Box::new(gtk::Orientation::Vertical, 18);
            panel.add_css_class("card");
            let header = gtk::Box::new(gtk::Orientation::Horizontal, 16);
            let icon = gtk::Image::from_icon_name("audio-x-generic-symbolic");
            icon.set_pixel_size(32);
            header.append(&icon);
            let identity = gtk::Box::new(gtk::Orientation::Vertical, 5);
            identity.set_hexpand(true);
            identity.append(&text(
                session.title.as_deref().unwrap_or(&session.application),
                "media-title",
            ));
            if let Some(artist) = &session.artist {
                identity.append(&text(artist, "body-copy"));
            }
            identity.append(&text(
                &format!(
                    "{} · {}",
                    model.name(&session.id.device_id),
                    session.application
                ),
                "card-subtitle",
            ));
            header.append(&identity);
            panel.append(&header);
            let mut commands = Vec::new();
            if session.controls.contains(&MediaControl::Previous) {
                commands.push((
                    "Previous",
                    "media-skip-backward-symbolic",
                    MediaCommand::Previous {
                        id: session.id.clone(),
                    },
                ));
            }
            if session.playback == PlaybackState::Playing
                && session.controls.contains(&MediaControl::Pause)
            {
                commands.push((
                    "Pause",
                    "media-playback-pause-symbolic",
                    MediaCommand::Pause {
                        id: session.id.clone(),
                    },
                ));
            } else if matches!(
                session.playback,
                PlaybackState::Paused | PlaybackState::Stopped
            ) && session.controls.contains(&MediaControl::Play)
            {
                commands.push((
                    "Play",
                    "media-playback-start-symbolic",
                    MediaCommand::Play {
                        id: session.id.clone(),
                    },
                ));
            } else if session.controls.contains(&MediaControl::PlayPause) {
                commands.push((
                    "Play / pause",
                    if session.playback == PlaybackState::Playing {
                        "media-playback-pause-symbolic"
                    } else {
                        "media-playback-start-symbolic"
                    },
                    MediaCommand::PlayPause {
                        id: session.id.clone(),
                    },
                ));
            } else {
                if session.controls.contains(&MediaControl::Play) {
                    commands.push((
                        "Play",
                        "media-playback-start-symbolic",
                        MediaCommand::Play {
                            id: session.id.clone(),
                        },
                    ));
                }
                if session.controls.contains(&MediaControl::Pause) {
                    commands.push((
                        "Pause",
                        "media-playback-pause-symbolic",
                        MediaCommand::Pause {
                            id: session.id.clone(),
                        },
                    ));
                }
            }
            if session.controls.contains(&MediaControl::Next) {
                commands.push((
                    "Next",
                    "media-skip-forward-symbolic",
                    MediaCommand::Next {
                        id: session.id.clone(),
                    },
                ));
            }
            let controls = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            controls.set_halign(gtk::Align::Center);
            for (label, icon, command) in commands {
                let button = self.button(
                    label,
                    model.ready(&session.id.device_id),
                    Request::Media(command),
                );
                button.set_icon_name(icon);
                button.set_tooltip_text(Some(label));
                button.update_property(&[gtk::accessible::Property::Label(label)]);
                button.add_css_class("circular");
                if matches!(label, "Play" | "Pause" | "Play / pause") {
                    button.add_css_class("suggested-action");
                }
                controls.append(&button);
            }
            panel.append(&controls);
            panel.append(&text(
                match session.playback {
                    PlaybackState::Playing => "Playing",
                    PlaybackState::Paused => "Paused",
                    PlaybackState::Stopped => "Stopped",
                    PlaybackState::Unknown => "Playback state unavailable",
                },
                "card-subtitle",
            ));
            self.body.append(&panel);
        }
        if count == 0 {
            self.body.append(&empty(
                "multimedia-player-symbolic",
                "Nothing playing",
                "Start playback on your phone.",
            ));
        }
    }
    pub(super) fn pairing(self: &Rc<Self>) {
        self.body.append(&text("Pair a device", "list-heading"));
        self.body.append(&text(
            "On your phone, tap Pair desktop. Choose this computer from the nearby list, or show the QR code to scan. Compare the codes and approve on both devices.",
            "card-subtitle",
        ));
        let model = self.model.borrow();
        for peer in &model.pairing {
            let card = card(
                &peer.name,
                "Compare this code with the phone. Approve only when both codes match.",
            );
            let code = text(&peer.code, "pair-code");
            code.set_xalign(0.5);
            card.append(&code);
            let confirm = gtk::CheckButton::with_label("The codes match on both devices");
            card.append(&confirm);
            let approve = self.button(
                "Pair device",
                false,
                Request::Pair(peer.id.clone(), peer.code.clone()),
            );
            approve.set_halign(gtk::Align::Start);
            approve.add_css_class("suggested-action");
            let weak = approve.downgrade();
            let enabled = model.connected && !self.busy();
            confirm.connect_toggled(move |check| {
                if let Some(button) = weak.upgrade() {
                    button.set_sensitive(enabled && check.is_active());
                }
            });
            card.append(&approve);
            self.body.append(&card);
        }
        if let Some(info) = &model.pairing_info
            && !info.endpoints.is_empty()
        {
            let payload =
                serde_json::json!({"type":"handover-pairing", "version":1, "channel":info.channel,
                "fingerprint":info.fingerprint, "endpoints":info.endpoints})
                .to_string();
            if self
                .pairing_qr
                .borrow()
                .as_ref()
                .is_none_or(|(key, _)| key != &payload)
            {
                self.pairing_qr.take();
                if let Ok(code) = qrcode::QrCode::new(payload.as_bytes()) {
                    // Render whole pixels at the displayed size so filtering cannot blur modules.
                    let scale = 4;
                    let width = (code.width() + 8) * scale;
                    let mut pixels = vec![255u8; width * width * 3];
                    for y in 0..code.width() {
                        for x in 0..code.width() {
                            if code[(x, y)] == qrcode::Color::Dark {
                                for dy in 0..scale {
                                    let offset =
                                        (((y + 4) * scale + dy) * width + (x + 4) * scale) * 3;
                                    pixels[offset..offset + scale * 3].fill(0);
                                }
                            }
                        }
                    }
                    let texture = gtk::gdk::MemoryTexture::new(
                        width as i32,
                        width as i32,
                        gtk::gdk::MemoryFormat::R8g8b8,
                        &glib::Bytes::from_owned(pixels),
                        width * 3,
                    );
                    self.pairing_qr.replace(Some((payload, texture)));
                }
            }
            if let Some((_, texture)) = self.pairing_qr.borrow().as_ref() {
                let width = texture.width();
                let picture = gtk::Picture::for_paintable(texture);
                picture.set_size_request(width, width);
                picture.set_content_fit(gtk::ContentFit::Contain);
                picture.set_can_shrink(false);
                picture.set_halign(gtk::Align::Start);
                let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
                panel.append(&picture);
                panel.append(&text(
                    "Scan in Handover on your phone, then compare the codes on both devices.",
                    "card-subtitle",
                ));
                self.body.append(&self.remembered_expander(
                    "pairing-qr",
                    "Show pairing QR code",
                    &panel,
                ));
            }
        }
        if model.pairing.is_empty() {
            self.body.append(&text(
                "Waiting for your phone. Pairing requests will appear here automatically.",
                "card-subtitle",
            ));
        }
        for peer in &model.peers {
            let card = card(&peer.name, "Trusted device");
            let device_id = DeviceId::new(format!("native:{}", peer.id));
            let fingerprint = text(&peer.fingerprint, "card-subtitle");
            fingerprint.set_selectable(true);
            let details = gtk::Expander::new(Some("Device fingerprint"));
            details.set_child(Some(&fingerprint));
            card.append(&details);
            card.append(&text(
                "This name is used only by Handover on this computer.",
                "card-subtitle",
            ));
            let name = gtk::Entry::new();
            name.set_max_length(80);
            name.set_placeholder_text(Some("Name in Handover"));
            let effective_name = model
                .devices
                .get(&device_id)
                .map(|device| device.name.as_str())
                .unwrap_or(&peer.name);
            name.set_text(
                self.device_name_drafts
                    .borrow()
                    .get(&device_id)
                    .map(String::as_str)
                    .unwrap_or(effective_name),
            );
            let weak = Rc::downgrade(self);
            let draft_device = device_id.clone();
            name.connect_changed(move |entry| {
                if let Some(this) = weak.upgrade() {
                    this.device_name_drafts
                        .borrow_mut()
                        .insert(draft_device.clone(), entry.text().to_string());
                }
            });
            card.append(&name);
            let name_actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let save_name = gtk::Button::with_label("Save name");
            save_name.set_sensitive(model.connected && !self.busy());
            let weak = Rc::downgrade(self);
            let target = device_id.clone();
            let entry = name.clone();
            save_name.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.request(Request::RenameDevice(
                        target.clone(),
                        entry.text().to_string(),
                    ));
                }
            });
            let save = save_name.downgrade();
            name.connect_activate(move |_| {
                if let Some(button) = save.upgrade()
                    && button.is_sensitive()
                {
                    button.emit_clicked();
                }
            });
            name_actions.append(&save_name);
            let reset_name = gtk::Button::with_label("Use phone name");
            reset_name.set_sensitive(model.connected && !self.busy());
            let weak = Rc::downgrade(self);
            reset_name.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.request(Request::RenameDevice(device_id.clone(), String::new()));
                }
            });
            name_actions.append(&reset_name);
            card.append(&name_actions);
            let forget = gtk::Button::with_label("Forget device…");
            forget.set_halign(gtk::Align::Start);
            forget.add_css_class("destructive-action");
            forget.set_sensitive(model.connected && !self.busy());
            let weak = Rc::downgrade(self);
            let id = peer.id.clone();
            let name = peer.name.clone();
            forget.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    let dialog = adw::MessageDialog::new(
                        Some(&this.window),
                        Some(&format!("Forget {name}?")),
                        Some(
                            "This removes the saved trust. You will need to pair the device again.",
                        ),
                    );
                    dialog.set_application(this.window.application().as_ref());
                    dialog.add_response("cancel", "Cancel");
                    dialog.add_response("forget", "Forget device");
                    dialog.set_response_appearance("forget", adw::ResponseAppearance::Destructive);
                    dialog.set_default_response(Some("cancel"));
                    dialog.set_close_response("cancel");
                    let weak = Rc::downgrade(&this);
                    let id = id.clone();
                    dialog.connect_response(None, move |_, response| {
                        if response == "forget"
                            && let Some(this) = weak.upgrade()
                        {
                            this.request(Request::Forget(id.clone()));
                        }
                    });
                    dialog.present();
                }
            });
            card.append(&forget);
            self.body.append(&card);
        }
        self.desktop_tools();
        let help = gtk::Expander::new(Some("Phone not finding this computer?"));
        let instructions: String = model
            .pairing_info
            .as_ref()
            .and_then(|info| info.endpoints.first())
            .map_or_else(
                || "Connect both devices to the same network. On the phone, enter this computer's address with port 24837.".into(),
                |endpoint| format!("Connect both devices to the same network. On the phone, enter {endpoint}."),
            );
        let instructions = text(&instructions, "card-subtitle");
        instructions.set_selectable(true);
        help.set_child(Some(&instructions));
        self.body.append(&help);
    }
}
pub(super) fn failure(value: ShareFailure) -> &'static str {
    match value {
        ShareFailure::InvalidResource => "Invalid resource",
        ShareFailure::SizeLimit => "Size limit",
        ShareFailure::Storage => "Storage unavailable",
        ShareFailure::Interrupted => "Interrupted",
        ShareFailure::Rejected => "Rejected or cancelled",
        ShareFailure::TimedOut => "Timed out",
        ShareFailure::Disconnected => "Disconnected",
        ShareFailure::Transport => "Connection failure",
    }
}

fn transfer_size(bytes: u64) -> String {
    glib::format_size_full(bytes, glib::FormatSizeFlags::IEC_UNITS).into()
}

fn media_error(message: &str) -> gtk::Label {
    let label = text(message, "transfer-error");
    label.set_margin_start(16);
    label.set_margin_end(16);
    label.set_margin_top(12);
    label.set_margin_bottom(12);
    label
}

pub(super) fn toolbar_text(value: &str, class: &str) -> gtk::Label {
    let label = text(value, class);
    label.set_wrap(false);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_tooltip_text(Some(value));
    label
}

fn dial_number(address: &str) -> Option<String> {
    if !address
        .chars()
        .all(|c| c.is_ascii_digit() || "+()- .".contains(c))
    {
        return None;
    }
    let number = address
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '+')
        .collect::<String>();
    valid_call_address(&number).then_some(number)
}
