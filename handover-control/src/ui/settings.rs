use super::*;

const LOW_BATTERY_OPTIONS: [u8; 5] = [10, 15, 20, 25, 30];

impl Window {
    pub(super) fn settings_page(self: &Rc<Self>) {
        let prefs = DesktopSettings::load();
        let connected = self.model.borrow().connected;

        // 0. Accounts
        let (accounts_card, account_rows) = settings_card(
            "Accounts",
            "Google Messages accounts connected to Handover on this computer",
        );
        let accounts_snapshot = self.model.borrow().messaging_accounts.clone();
        match accounts_snapshot {
            None => {
                if self
                    .pending
                    .borrow()
                    .values()
                    .any(|request| matches!(request, Request::MessagingAccounts))
                {
                    account_rows.append(&inset(super::loading_row(), 0, 14));
                } else {
                    account_rows.append(&inset(
                        text("Refresh to load accounts.", "card-subtitle"),
                        0,
                        14,
                    ));
                }
            }
            Some(accounts) if accounts.is_empty() => {
                account_rows.append(&inset(
                    text("No Google Messages accounts connected.", "card-subtitle"),
                    0,
                    14,
                ));
            }
            Some(accounts) => {
                for account in accounts {
                    let status = match (account.connected, account.authenticated) {
                        (true, true) => "Online",
                        (true, false) => "Pairing",
                        (false, _) => "Offline",
                    };
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                    row.add_css_class("settings-row");
                    let copy = gtk::Box::new(gtk::Orientation::Vertical, 2);
                    copy.set_hexpand(true);
                    copy.append(&text(&account.label, "row-title"));
                    let status = text(status, "card-subtitle");
                    status.set_tooltip_text(Some(account.id.as_str()));
                    copy.append(&status);
                    row.append(&copy);

                    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                    actions.set_valign(gtk::Align::Center);
                    actions.append(&self.button(
                        "Sync",
                        connected,
                        Request::MessagingSync(account.id.clone()),
                    ));
                    let sign_out = gtk::Button::with_label("Sign out");
                    sign_out.add_css_class("destructive-action");
                    sign_out.set_sensitive(connected);
                    let weak = Rc::downgrade(self);
                    let logout_id = account.id.clone();
                    let logout_label = account.label.clone();
                    sign_out.connect_clicked(move |_| {
                        let Some(this) = weak.upgrade() else {
                            return;
                        };
                        let confirm = adw::MessageDialog::new(
                            Some(&this.window),
                            Some(&format!("Sign out of {logout_label}?")),
                            Some(crate::messages::SIGN_OUT_NOTICE),
                        );
                        confirm.add_response("cancel", "Cancel");
                        confirm.add_response("logout", "Sign out");
                        confirm.set_response_appearance(
                            "logout",
                            adw::ResponseAppearance::Destructive,
                        );
                        confirm.set_default_response(Some("cancel"));
                        confirm.set_close_response("cancel");
                        let weak_inner = Rc::downgrade(&this);
                        let logout_id = logout_id.clone();
                        confirm.connect_response(None, move |_, response| {
                            if response == "logout"
                                && let Some(this) = weak_inner.upgrade()
                            {
                                this.request(Request::MessagingLogout(logout_id.clone()));
                            }
                        });
                        confirm.present();
                    });
                    actions.append(&sign_out);
                    row.append(&actions);
                    account_rows.append(&row);
                }
            }
        }
        let account_footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let connect_button = gtk::Button::with_label("Connect Google Messages…");
        connect_button.set_halign(gtk::Align::Start);
        let weak = Rc::downgrade(self);
        connect_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                crate::messages::setup::present(&this.window);
            }
        });
        account_footer.append(&connect_button);
        let pairing_button = gtk::Button::with_label("Manage paired phones");
        let weak = Rc::downgrade(self);
        pairing_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.navigate(Page::Connection);
            }
        });
        account_footer.append(&pairing_button);
        accounts_card.append(&inset(account_footer, 8, 18));
        self.body.append(&accounts_card);

        // 1. Desktop integration
        let (desktop, desktop_rows) = settings_card(
            "Desktop integration",
            "Automatic behavior on this Linux desktop when your phone is connected",
        );
        desktop_rows.append(&self.settings_switch_row(
            "Auto-pause media on phone call",
            "Pause local Linux media players when your phone rings or is in a call, and resume when the call ends.",
            prefs.auto_pause_media_on_call,
            |settings, value| settings.auto_pause_media_on_call = value,
        ));
        let (threshold_row, threshold) =
            self.low_battery_threshold_row(prefs.low_battery_threshold, prefs.battery_alerts);
        desktop_rows.append(&self.settings_switch_row(
            "Phone battery alerts",
            "Show a desktop notification when a connected phone drops to low battery or reaches 100%.",
            prefs.battery_alerts,
            move |settings, value| {
                settings.battery_alerts = value;
                threshold.set_sensitive(value);
            },
        ));
        desktop_rows.append(&threshold_row);

        let sleep_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        sleep_row.add_css_class("settings-row");
        let sleep_copy = gtk::Box::new(gtk::Orientation::Vertical, 2);
        sleep_copy.set_hexpand(true);
        sleep_copy.append(&text("Desktop sleep policy", "row-title"));
        sleep_copy.append(&text(
            "Override whether Handover keeps this computer awake.",
            "card-subtitle",
        ));
        sleep_row.append(&sleep_copy);
        let sleep_controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        sleep_controls.set_valign(gtk::Align::Center);
        for (label, policy) in [
            ("Automatic", None),
            ("Keep awake", Some(true)),
            ("Allow sleep", Some(false)),
        ] {
            sleep_controls.append(&self.button(label, connected, Request::Screensaver(policy)));
        }
        sleep_row.append(&sleep_controls);
        desktop_rows.append(&sleep_row);
        self.body.append(&desktop);

        // 2. Notifications & Messages
        let (messaging, messaging_rows) = settings_card(
            "Notifications & Messages",
            "Desktop notification actions and Google Messages attachment handling",
        );
        messaging_rows.append(&self.settings_switch_row(
            "Focus",
            "Mute new Handover phone, message and battery alerts on this desktop. Sync continues.",
            prefs.focus,
            |settings, value| settings.focus = value,
        ));
        messaging_rows.append(&self.settings_switch_row(
            "One-click OTP copy",
            "Detect verification codes in incoming notifications and add a Copy action.",
            prefs.otp_notifications,
            |settings, value| settings.otp_notifications = value,
        ));
        messaging_rows.append(&self.settings_switch_row(
            "Inline reply on Messages notifications",
            "Reply directly from Google Messages desktop notification toasts when supported.",
            prefs.inline_reply_messages,
            |settings, value| settings.inline_reply_messages = value,
        ));
        messaging_rows.append(&self.settings_switch_row(
            "Auto-download message attachments",
            "Automatically download incoming photos, voice notes, and files in Handover Messages.",
            prefs.auto_download_media,
            |settings, value| settings.auto_download_media = value,
        ));
        self.body.append(&messaging);

        // 3. Clipboard & File Sharing
        let (sharing, sharing_rows) = settings_card(
            "Clipboard & File sharing",
            "Background clipboard mirroring and read-only desktop folder access",
        );
        let mirror_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        mirror_row.add_css_class("settings-row");
        let mirror_copy = gtk::Box::new(gtk::Orientation::Vertical, 2);
        mirror_copy.set_hexpand(true);
        let mirror_title = text("Background clipboard mirroring", "row-title");
        mirror_copy.append(&mirror_title);
        mirror_copy.append(&text(
            "Automatically send copied Linux text to connected phones (text only, off by default).",
            "card-subtitle",
        ));
        mirror_row.append(&mirror_copy);
        let mirror_switch = gtk::Switch::new();
        mirror_switch.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
            mirror_title.upcast_ref()
        ])]);
        mirror_switch.set_valign(gtk::Align::Center);
        let mirror_enabled = self.model.borrow().clipboard_mirror;
        mirror_switch.set_sensitive(connected && mirror_enabled.is_some());
        mirror_switch.set_active(mirror_enabled.unwrap_or(false));
        let weak = Rc::downgrade(self);
        mirror_switch.connect_state_set(move |_, active| {
            if let Some(this) = weak.upgrade()
                && this.model.borrow().clipboard_mirror != Some(active)
            {
                this.request(Request::Mirror(active));
            }
            glib::Propagation::Proceed
        });
        mirror_row.append(&mirror_switch);
        sharing_rows.append(&mirror_row);

        let selected_native = self.selected.borrow().clone().and_then(|id| {
            id.as_str()
                .strip_prefix("native:")
                .map(|peer| (id.clone(), peer.to_owned()))
        });
        if let Some((id, peer)) = selected_native {
            let folder_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            folder_row.add_css_class("settings-row");
            let folder_copy = gtk::Box::new(gtk::Orientation::Vertical, 2);
            folder_copy.set_hexpand(true);
            folder_copy.append(&text(
                &format!("Shared desktop folder ({})", self.model.borrow().name(&id)),
                "row-title",
            ));
            let current = tools::read_desktop_browse_root(&peer);
            folder_copy.append(&text(
                &current
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "Not sharing a desktop folder with this phone.".into()),
                "card-subtitle",
            ));
            folder_row.append(&folder_copy);
            let folder_actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            folder_actions.set_valign(gtk::Align::Center);
            let choose = gtk::Button::with_label("Choose folder…");
            let weak = Rc::downgrade(self);
            let peer_owned = peer.clone();
            choose.connect_clicked(move |_| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                let dialog = gtk::FileDialog::builder()
                    .title("Choose desktop folder to share")
                    .build();
                let weak_inner = Rc::downgrade(&this);
                let peer_inner = peer_owned.clone();
                dialog.select_folder(
                    Some(&this.window),
                    None::<&gio::Cancellable>,
                    move |result| {
                        let (Some(this), Ok(folder)) = (weak_inner.upgrade(), result) else {
                            return;
                        };
                        let Some(path) = folder.path() else {
                            return;
                        };
                        match tools::write_desktop_browse_root(&peer_inner, &path) {
                            Ok(()) => {
                                this.model.borrow_mut().notice =
                                    format!("Shared desktop folder: {}", path.display());
                            }
                            Err(_) => {
                                this.model.borrow_mut().notice =
                                    "Could not save desktop folder setting.".into();
                            }
                        }
                        this.schedule();
                    },
                );
            });
            folder_actions.append(&choose);
            if current.is_some() {
                let stop = gtk::Button::with_label("Stop sharing");
                let weak = Rc::downgrade(self);
                let peer_owned = peer.clone();
                stop.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        tools::clear_desktop_browse_root(&peer_owned);
                        this.model.borrow_mut().notice = "Stopped sharing desktop folder.".into();
                        this.schedule();
                    }
                });
                folder_actions.append(&stop);
            }
            folder_row.append(&folder_actions);
            sharing_rows.append(&folder_row);
        }
        self.body.append(&sharing);

        // 4. Custom commands
        let (commands_card, command_rows) = settings_card(
            "Custom commands",
            "Commands exposed to your phone from custom-commands.toml",
        );
        let model = self.model.borrow();
        match &model.commands {
            None if self
                .pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::Tools)) =>
            {
                command_rows.append(&inset(super::loading_row(), 0, 14));
            }
            None => command_rows.append(&inset(
                text("Refresh to load configured commands.", "card-subtitle"),
                0,
                14,
            )),
            Some(commands) if commands.is_empty() => {
                command_rows.append(&inset(
                    text("No commands configured.", "card-subtitle"),
                    0,
                    14,
                ));
            }
            Some(commands) => {
                for command in commands {
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                    row.add_css_class("settings-row");
                    let name = text(&command.name, "row-title");
                    name.set_hexpand(true);
                    row.append(&name);
                    row.append(&self.button(
                        "Run",
                        model.connected,
                        Request::RunCommand(command.name.clone()),
                    ));
                    command_rows.append(&row);
                }
            }
        }
        drop(model);
        let open_config = gtk::Button::with_label("Edit commands file");
        open_config.set_halign(gtk::Align::Start);
        let weak = Rc::downgrade(self);
        open_config.connect_clicked(move |_| {
            let Some(path) = tools::custom_commands_config_path() else {
                return;
            };
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if !path.exists() {
                let _ = std::fs::write(
                    &path,
                    "# Handover custom commands allowlist\n# [[commands]]\n# name = \"Lock screen\"\n# argv = [\"loginctl\", \"lock-session\"]\n",
                );
            }
            let uri = gio::File::for_path(&path).uri();
            if gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>).is_err()
                && let Some(this) = weak.upgrade()
            {
                this.model.borrow_mut().notice = format!("Edit {}", path.display());
                this.schedule_chrome();
            }
        });
        commands_card.append(&inset(open_config, 8, 18));
        self.body.append(&commands_card);
    }

    fn settings_switch_row(
        self: &Rc<Self>,
        title: &str,
        subtitle: &str,
        initial: bool,
        apply: impl Fn(&mut DesktopSettings, bool) + 'static,
    ) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("settings-row");
        let copy = gtk::Box::new(gtk::Orientation::Vertical, 2);
        copy.set_hexpand(true);
        let title = text(title, "row-title");
        copy.append(&title);
        copy.append(&text(subtitle, "card-subtitle"));
        row.append(&copy);
        let switch = gtk::Switch::new();
        switch.update_relation(&[gtk::accessible::Relation::LabelledBy(&[title.upcast_ref()])]);
        switch.set_valign(gtk::Align::Center);
        switch.set_active(initial);
        let weak = Rc::downgrade(self);
        switch.connect_state_set(move |_, active| {
            let mut settings = DesktopSettings::load();
            apply(&mut settings, active);
            if settings.save().is_err()
                && let Some(this) = weak.upgrade()
            {
                this.model.borrow_mut().notice = "Could not save settings.".into();
                this.schedule_chrome();
            }
            glib::Propagation::Proceed
        });
        row.append(&switch);
        row
    }

    fn low_battery_threshold_row(
        self: &Rc<Self>,
        current: u8,
        alerts_enabled: bool,
    ) -> (gtk::Box, gtk::DropDown) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("settings-row");
        let copy = gtk::Box::new(gtk::Orientation::Vertical, 2);
        copy.set_hexpand(true);
        let title = text("Low-battery alert threshold", "row-title");
        copy.append(&title);
        copy.append(&text(
            "Notify when a discharging phone drops to or below this level.",
            "card-subtitle",
        ));
        row.append(&copy);
        let labels: Vec<String> = LOW_BATTERY_OPTIONS
            .iter()
            .map(|v| format!("{v}%"))
            .collect();
        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let dropdown = gtk::DropDown::from_strings(&label_refs);
        dropdown.set_valign(gtk::Align::Center);
        dropdown.update_relation(&[gtk::accessible::Relation::LabelledBy(&[title.upcast_ref()])]);
        dropdown.set_sensitive(alerts_enabled);
        let selected_idx = LOW_BATTERY_OPTIONS
            .iter()
            .position(|&v| v == current)
            .unwrap_or(1) as u32;
        dropdown.set_selected(selected_idx);
        let weak = Rc::downgrade(self);
        dropdown.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            if let Some(&threshold) = LOW_BATTERY_OPTIONS.get(idx) {
                let mut settings = DesktopSettings::load();
                if settings.low_battery_threshold != threshold {
                    settings.low_battery_threshold = threshold;
                    if settings.save().is_err()
                        && let Some(this) = weak.upgrade()
                    {
                        this.model.borrow_mut().notice = "Could not save settings.".into();
                        this.schedule_chrome();
                    }
                }
            }
        });
        row.append(&dropdown);
        (row, dropdown)
    }
}

fn settings_card(title: &str, subtitle: &str) -> (gtk::Box, gtk::Box) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("detail-list");
    let header = gtk::Box::new(gtk::Orientation::Vertical, 8);
    header.append(&text(title, "card-title"));
    header.append(&text(subtitle, "card-subtitle"));
    card.append(&inset(header, 18, 4));
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.append(&rows);
    (card, rows)
}

fn inset(widget: impl IsA<gtk::Widget>, top: i32, bottom: i32) -> impl IsA<gtk::Widget> {
    widget.set_margin_start(16);
    widget.set_margin_end(16);
    widget.set_margin_top(top);
    widget.set_margin_bottom(bottom);
    widget
}
