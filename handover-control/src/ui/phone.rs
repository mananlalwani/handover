use super::*;

impl Window {
    pub(super) fn phone_primary_controls(self: &Rc<Self>, id: &DeviceId) -> gtk::Box {
        let ready = self.model.borrow().ready(id);
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.add_css_class("detail-list");
        let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        find_row.add_css_class("settings-row");
        let find_labels = gtk::Box::new(gtk::Orientation::Vertical, 3);
        find_labels.set_hexpand(true);
        find_labels.append(&text("Find your phone", "row-title"));
        find_labels.append(&text(
            "Ring the phone or request a location you approve on it",
            "card-subtitle",
        ));
        find_row.append(&find_labels);
        let ring = self.button(
            "Ring",
            ready,
            Request::Phone(id.clone(), DeviceCommandAction::Ring, None),
        );
        ring.set_valign(gtk::Align::Center);
        find_row.append(&ring);
        let location = self.button("Ask for location", ready, Request::Location(id.clone()));
        location.set_valign(gtk::Align::Center);
        find_row.append(&location);
        panel.append(&find_row);

        let apps_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        apps_row.add_css_class("settings-row");
        let apps_labels = gtk::Box::new(gtk::Orientation::Vertical, 3);
        apps_labels.set_hexpand(true);
        apps_labels.append(&text("Phone apps", "row-title"));
        apps_labels.append(&text(
            "Choose an app to open on your phone",
            "card-subtitle",
        ));
        apps_row.append(&apps_labels);
        let browse = self.button("Browse apps", ready, Request::Apps(id.clone()));
        browse.set_valign(gtk::Align::Center);
        apps_row.append(&browse);
        panel.append(&apps_row);
        panel
    }

    pub(super) fn phone_secondary_controls(self: &Rc<Self>, id: &DeviceId) -> gtk::Box {
        let ready = self.model.borrow().ready(id);
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.add_css_class("detail-list");
        for (title, detail, label, action, enabled) in [
            (
                "Lock screen",
                "Requires remote lock permission on the phone",
                "Lock",
                DeviceCommandAction::Lock,
                None,
            ),
            (
                "Screen timeout",
                "Keep the screen awake or restore its normal timeout",
                "Keep awake",
                DeviceCommandAction::KeepAwake,
                Some(true),
            ),
            (
                "Hotspot",
                "Open tethering settings on the phone",
                "Open settings",
                DeviceCommandAction::Tethering,
                None,
            ),
        ] {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
            row.add_css_class("settings-row");
            let labels = gtk::Box::new(gtk::Orientation::Vertical, 3);
            labels.set_hexpand(true);
            labels.append(&text(title, "row-title"));
            labels.append(&text(detail, "card-subtitle"));
            row.append(&labels);
            let button = self.button(label, ready, Request::Phone(id.clone(), action, enabled));
            button.set_valign(gtk::Align::Center);
            row.append(&button);
            if action == DeviceCommandAction::KeepAwake {
                let release = self.button(
                    "Release",
                    ready,
                    Request::Phone(id.clone(), action, Some(false)),
                );
                release.set_valign(gtk::Align::Center);
                row.append(&release);
            }
            panel.append(&row);
        }
        panel
    }

    pub(super) fn calls(self: &Rc<Self>) {
        let model = self.model.borrow();
        let Some(id) = self.selected.borrow().clone() else {
            self.body.append(&empty(
                "call-start-symbolic",
                "Choose a phone",
                "Select a device in the sidebar to see its call controls.",
            ));
            self.body.append(&self.call_audio_panel());
            return;
        };
        let call = model.calls.get(&id);
        let ready = model.ready(&id);
        let panel = card("Phone calls", &model.name(&id));
        panel.append(&text(
            match call.map(|c| c.phase) {
                Some(CallPhase::Idle) => "No active call",
                Some(CallPhase::Ringing) => "Incoming call",
                Some(CallPhase::OffHook) => "Dialing or call in progress",
                _ => "Call state not reported",
            },
            "call-state",
        ));
        let number = gtk::Entry::new();
        number.set_placeholder_text(Some("Phone number, including country code"));
        number.set_text(&self.dial_address.borrow());
        if call.is_some_and(|c| c.controls.contains(&CallAction::Place)) {
            panel.append(&number);
        }
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let place = gtk::Button::with_label("Call");
        place.add_css_class("suggested-action");
        let weak_place = place.downgrade();
        number.connect_activate(move |_| {
            if let Some(button) = weak_place.upgrade()
                && button.is_sensitive()
            {
                button.emit_clicked();
            }
        });
        let generation = call.map(|c| c.generation);
        let can_place =
            ready && call.is_some_and(|c| c.controls.contains(&CallAction::Place)) && !self.busy();
        place.set_sensitive(can_place && valid_call_address(&number.text()));
        let weak = Rc::downgrade(self);
        let weak_place = place.downgrade();
        number.connect_changed(move |entry| {
            if let Some(this) = weak.upgrade() {
                this.dial_address.replace(entry.text().to_string());
            }
            if let Some(button) = weak_place.upgrade() {
                button.set_sensitive(can_place && valid_call_address(&entry.text()));
            }
        });
        let weak = Rc::downgrade(self);
        let target = id.clone();
        place.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let model = this.model.borrow();
                let current = model.calls.get(&target);
                let valid = model.ready(&target)
                    && !this.busy()
                    && current.is_some_and(|c| {
                        Some(c.generation) == generation && c.controls.contains(&CallAction::Place)
                    });
                drop(model);
                let address = this.dial_address.borrow().clone();
                if valid
                    && valid_call_address(&address)
                    && let Some(generation) = generation
                {
                    this.request(Request::Call(
                        target.clone(),
                        CallAction::Place,
                        Some(address),
                        generation,
                    ));
                }
            }
        });
        if call.is_some_and(|c| c.controls.contains(&CallAction::Place)) {
            actions.append(&place);
        }
        if let Some(call) = call {
            for (label, action, style) in [
                ("Answer", CallAction::Answer, "suggested-action"),
                ("Decline", CallAction::Decline, "destructive-action"),
                ("Hang up", CallAction::Hangup, "destructive-action"),
            ] {
                if call.controls.contains(&action) {
                    let button = self.button(
                        label,
                        ready,
                        Request::Call(id.clone(), action, None, call.generation),
                    );
                    button.add_css_class(style);
                    actions.append(&button);
                }
            }
        }
        panel.append(&actions);
        self.body.append(&panel);
        if let Some(call) = call
            && !call.recent.is_empty()
        {
            let activity = card(
                "Recent call activity",
                "Observed during this connection · newest first",
            );
            for item in call.recent.iter().rev() {
                let Ok(date) = gtk::glib::DateTime::from_unix_local(item.observed_at_secs as i64)
                else {
                    continue;
                };
                let Ok(time) = date.format("%b %d · %H:%M:%S") else {
                    continue;
                };
                let phase = match item.phase {
                    CallPhase::Ringing => "Ringing",
                    CallPhase::OffHook => "Dialing or in call",
                    CallPhase::Idle => "Idle",
                    CallPhase::Unknown => continue,
                };
                activity.append(&text(&format!("{time}   {phase}"), "card-subtitle"));
            }
            self.body.append(&activity);
        }
        self.body.append(&self.call_routing_panel());
        self.body.append(&self.phone_volume_panel(&id));
        self.body.append(&self.call_audio_panel());
    }

    fn call_audio_panel(self: &Rc<Self>) -> gtk::Expander {
        let model = self.model.borrow();
        let status = model.call_audio.as_ref();
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 6);
        panel.add_css_class("card");
        match status {
            None if self
                .pending
                .borrow()
                .values()
                .any(|r| matches!(r, Request::CallAudio)) =>
            {
                panel.append(&super::loading_row());
            }
            _ => panel.append(&text(
                match status {
                    Some(s) if s.observed && s.duplex_running && s.gateway_ready => {
                        "Microphone and speakers are active for calls"
                    }
                    Some(s) if s.observed && s.gateway_ready => {
                        "Bluetooth call audio is selected · Microphone and speakers are inactive"
                    }
                    Some(s) if s.observed => "No Bluetooth call audio is selected",
                    _ => "Local call audio status is unavailable",
                },
                "body-copy",
            )),
        }
        panel.append(&text("This computer's audio observations do not confirm the phone association or microphone/speaker routing.", "card-subtitle"));
        self.remembered_expander("call-audio", "Call audio on this computer", &panel)
    }
}

impl Window {
    pub(super) fn app_picker(self: &Rc<Self>, device: DeviceId, result: DeviceApps) {
        let dialog = gtk::Window::builder()
            .title("Open on phone")
            .transient_for(&self.window)
            .destroy_with_parent(true)
            .modal(true)
            .default_width(420)
            .build();
        dialog.add_css_class("control");
        let keys = gtk::EventControllerKey::new();
        let popup = dialog.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape
                && let Some(dialog) = popup.upgrade()
            {
                dialog.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        dialog.add_controller(keys);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(16);
        content.set_margin_bottom(16);
        content.set_margin_start(16);
        content.set_margin_end(16);
        dialog.set_child(Some(&content));
        let weak = Rc::downgrade(self);
        let popup = dialog.downgrade();
        let launch = move |id: String| {
            if let Some(dialog) = popup.upgrade() {
                dialog.close();
            }
            if let Some(this) = weak.upgrade()
                && this.model.borrow().ready(&device)
            {
                this.request(Request::LaunchApp(device.clone(), id));
            }
        };
        match result {
            DeviceApps::Disabled => content.append(&text(
                "On your phone, open Handover → Phone apps and turn on Share app list with paired desktop. Then browse again.",
                "body-copy")),
            DeviceApps::Unsupported => content.append(&text("Update Handover on your phone to browse apps by name.", "body-copy")),
            DeviceApps::Available { mut apps, truncated } => {
                apps.sort_by_cached_key(|app| app.name.to_lowercase());
                content.append(&text("Choose an app, then confirm on your phone.", "card-subtitle"));
                let search = gtk::SearchEntry::builder().placeholder_text("Search apps").build();
                content.append(&search);
                let list = gtk::ListBox::new();
                list.add_css_class("boxed-list");
                list.set_selection_mode(gtk::SelectionMode::None);
                list.set_placeholder(Some(&gtk::Label::new(Some("No matching apps"))));
                let mut terms = Vec::new();
                for app in &apps {
                    let row = adw::ActionRow::new();
                    row.set_use_markup(false);
                    row.set_title(&app.name);
                    row.set_title_lines(1);
                    row.set_tooltip_text(Some(&app.id));
                    row.set_activatable(true);
                    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                    list.append(&row);
                    terms.push(format!("{} {}", app.name, app.id).to_lowercase());
                }
                let query = Rc::new(RefCell::new(String::new()));
                let filter = query.clone();
                list.set_filter_func(move |row| terms.get(row.index() as usize).is_some_and(|term| term.contains(filter.borrow().as_str())));
                let target = list.clone();
                search.connect_search_changed(move |entry| {
                    *query.borrow_mut() = entry.text().trim().to_lowercase();
                    target.invalidate_filter();
                });
                let choose = launch.clone();
                list.connect_row_activated(move |_, row| {
                    if let Some(app) = apps.get(row.index() as usize) { choose(app.id.clone()); }
                });
                content.append(&gtk::ScrolledWindow::builder().child(&list).min_content_height(300).vexpand(true).build());
                if truncated { content.append(&text("Only part of the phone’s app list is available.", "card-subtitle")); }
                GtkWindowExt::set_focus(&dialog, Some(&search));
            }
        }
        let manual = gtk::Expander::new(Some("Open by package ID"));
        let entry = gtk::Entry::builder()
            .placeholder_text("Package ID · Press Enter to request")
            .max_length(255)
            .build();
        entry.connect_activate(move |entry| {
            if !entry.text().trim().is_empty() {
                launch(entry.text().trim().to_owned());
            }
        });
        manual.set_child(Some(&entry));
        content.append(&manual);
        dialog.present();
    }
}
