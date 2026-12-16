use super::*;

impl Window {
    pub(super) fn remembered_expander(
        self: &Rc<Self>,
        key: &'static str,
        title: &str,
        child: &impl IsA<gtk::Widget>,
    ) -> gtk::Expander {
        let expander = gtk::Expander::new(Some(title));
        expander.set_expanded(self.expanded_sections.borrow().contains(key));
        expander.set_child(Some(child));
        expander.add_css_class("advanced-section");
        let weak = Rc::downgrade(self);
        expander.connect_expanded_notify(move |expander| {
            if let Some(this) = weak.upgrade() {
                if expander.is_expanded() {
                    this.expanded_sections.borrow_mut().insert(key);
                } else {
                    this.expanded_sections.borrow_mut().remove(key);
                }
            }
        });
        expander
    }

    pub(super) fn remote_input(self: &Rc<Self>, id: &DeviceId) -> gtk::Expander {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
        panel.add_css_class("card");
        panel.append(&text(
            "Input access must be allowed on the phone.",
            "card-subtitle",
        ));
        let ready = self.model.borrow().ready(id);
        let directions = wrapping_buttons(6);
        for (label, action, x, y, button) in [
            ("Move left", RemoteInputAction::Move, -30, 0, 0),
            ("Move up", RemoteInputAction::Move, 0, -30, 0),
            ("Move down", RemoteInputAction::Move, 0, 30, 0),
            ("Move right", RemoteInputAction::Move, 30, 0, 0),
        ] {
            let command = RemoteInputCommand {
                device_id: id.clone(),
                action,
                delta_x: x,
                delta_y: y,
                button,
                text: None,
            };
            directions.append(&self.button(label, ready, Request::RemoteInput(command)));
        }
        panel.append(&directions);
        let clicks = wrapping_buttons(6);
        for (label, action, y, button) in [
            ("Left click", RemoteInputAction::Click, 0, 1),
            ("Right click", RemoteInputAction::Click, 0, 3),
            ("Scroll up", RemoteInputAction::Scroll, -1, 0),
            ("Scroll down", RemoteInputAction::Scroll, 1, 0),
        ] {
            clicks.append(&self.button(
                label,
                ready,
                Request::RemoteInput(RemoteInputCommand {
                    device_id: id.clone(),
                    action,
                    delta_x: 0,
                    delta_y: y,
                    button,
                    text: None,
                }),
            ));
        }
        panel.append(&clicks);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let entry = gtk::Entry::new();
        entry.set_hexpand(true);
        entry.set_max_length(512);
        entry.set_placeholder_text(Some("Text to type on the phone"));
        entry.set_text(
            self.remote_drafts
                .borrow()
                .get(id)
                .map(String::as_str)
                .unwrap_or_default(),
        );
        let send = gtk::Button::with_label("Type text");
        send.set_sensitive(
            ready && !self.busy() && !entry.text().is_empty() && entry.text().len() <= 512,
        );
        let weak = Rc::downgrade(self);
        let target = id.clone();
        let weak_send = send.downgrade();
        entry.connect_changed(move |entry| {
            if let Some(this) = weak.upgrade() {
                let value = entry.text().to_string();
                if let Some(send) = weak_send.upgrade() {
                    send.set_sensitive(
                        this.model.borrow().ready(&target)
                            && !this.busy()
                            && !value.is_empty()
                            && value.len() <= 512,
                    );
                }
                if value.is_empty() {
                    this.remote_drafts.borrow_mut().remove(&target);
                } else {
                    this.remote_drafts
                        .borrow_mut()
                        .insert(target.clone(), value);
                }
            }
        });
        let weak = Rc::downgrade(self);
        let target = id.clone();
        send.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade()
                && !this.busy()
                && this.model.borrow().ready(&target)
            {
                let value = this
                    .remote_drafts
                    .borrow()
                    .get(&target)
                    .cloned()
                    .unwrap_or_default();
                if !value.is_empty() && value.len() <= 512 {
                    this.request(Request::RemoteInput(RemoteInputCommand {
                        device_id: target.clone(),
                        action: RemoteInputAction::Type,
                        delta_x: 0,
                        delta_y: 0,
                        button: 0,
                        text: Some(value),
                    }));
                }
            }
        });
        let weak_send = send.downgrade();
        entry.connect_activate(move |_| {
            if let Some(send) = weak_send.upgrade()
                && send.is_sensitive()
            {
                send.emit_clicked();
            }
        });
        row.append(&entry);
        row.append(&send);
        panel.append(&row);
        self.remembered_expander("remote", "Remote input", &panel)
    }

    pub(super) fn desktop_tools(self: &Rc<Self>) {
        if let Some(id) = self.selected.borrow().clone() {
            let panel = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            panel.add_css_class("card");
            let label = text(
                &format!(
                    "Send a connection test to {}",
                    self.model.borrow().name(&id)
                ),
                "body-copy",
            );
            label.set_hexpand(true);
            panel.append(&label);
            let ping = self.button(
                "Ping phone",
                self.model.borrow().ready(&id),
                Request::Phone(id.clone(), DeviceCommandAction::Ping, None),
            );
            ping.set_valign(gtk::Align::Center);
            panel.append(&ping);
            self.body.append(&self.remembered_expander(
                "connection-test",
                "Phone connection test",
                &panel,
            ));
            if let Some(peer) = id
                .as_str()
                .strip_prefix("native:")
                .filter(|peer| is_peer_fingerprint(peer))
            {
                self.body.append(&self.desktop_folder_sharing(&id, peer));
            }
        }
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
        panel.add_css_class("card");
        panel.append(&text("Desktop sleep policy", "card-title"));
        panel.append(&text("Automatic follows Handover's connected-device policy. These controls affect this computer.", "card-subtitle"));
        let controls = wrapping_buttons(8);
        for (label, policy) in [
            ("Automatic", None),
            ("Keep desktop awake", Some(true)),
            ("Allow desktop sleep", Some(false)),
        ] {
            controls.append(&self.button(
                label,
                self.model.borrow().connected,
                Request::Screensaver(policy),
            ));
        }
        panel.append(&controls);
        self.body
            .append(&self.remembered_expander("desktop-sleep", "Desktop behavior", &panel));
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
        panel.add_css_class("card");
        panel.append(&text(
            "Commands run on this computer using its configured allowlist.",
            "card-subtitle",
        ));
        let model = self.model.borrow();
        match &model.commands {
            None if self
                .pending
                .borrow()
                .values()
                .any(|r| matches!(r, Request::Tools)) =>
            {
                panel.append(&super::loading_row());
            }
            None => panel.append(&text(
                "Configured commands are unavailable.",
                "card-subtitle",
            )),
            Some(commands) if commands.is_empty() => {
                panel.append(&text("No commands configured.", "card-subtitle"))
            }
            Some(commands) => {
                for command in commands {
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                    let name = text(&command.name, "body-copy");
                    name.set_hexpand(true);
                    row.append(&name);
                    let run = self.button(
                        "Run",
                        model.connected,
                        Request::RunCommand(command.name.clone()),
                    );
                    run.set_tooltip_text(Some(&format!("Run {} on this computer", command.name)));
                    run.set_valign(gtk::Align::Center);
                    row.append(&run);
                    panel.append(&row);
                }
            }
        }
        if let Some(result) = &model.command_result {
            let outcome = if result.accepted {
                format!(
                    "Finished{}",
                    result
                        .exit_code
                        .map(|c| format!(" · Exit {c}"))
                        .unwrap_or_default()
                )
            } else {
                match result.failure {
                    Some(CustomCommandFailure::UnknownCommand) => "No longer configured".into(),
                    Some(CustomCommandFailure::SpawnFailed) => "Could not start".into(),
                    Some(CustomCommandFailure::TimedOut) => "Timed out".into(),
                    None => "Rejected".into(),
                }
            };
            panel.append(&text(
                &format!("{} · {outcome}", result.name),
                if result.accepted && result.exit_code == Some(0) {
                    "card-subtitle"
                } else {
                    "transfer-error"
                },
            ));
        }
        let open_config = gtk::Button::with_label("Edit commands file");
        open_config.set_halign(gtk::Align::Start);
        open_config.set_tooltip_text(Some("Open custom-commands.toml in your default editor"));
        let weak = Rc::downgrade(self);
        open_config.connect_clicked(move |_| {
            let Some(path) = custom_commands_config_path() else {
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
        panel.append(&open_config);
        self.body
            .append(&self.remembered_expander("commands", "Configured commands", &panel));
    }

    fn desktop_folder_sharing(self: &Rc<Self>, id: &DeviceId, peer: &str) -> gtk::Expander {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 10);
        panel.add_css_class("card");
        panel.append(&text(
            &format!(
                "Allow {} to browse one read-only folder on this computer.",
                self.model.borrow().name(id)
            ),
            "card-subtitle",
        ));
        let current = read_desktop_browse_root(peer);
        panel.append(&text(
            &current
                .as_ref()
                .map(|path| format!("Shared folder: {}", path.display()))
                .unwrap_or_else(|| "No desktop folder is shared with this phone.".into()),
            "body-copy",
        ));
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let choose = gtk::Button::with_label("Choose folder…");
        let weak = Rc::downgrade(self);
        let peer_owned = peer.to_owned();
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
                    match write_desktop_browse_root(&peer_inner, &path) {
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
        actions.append(&choose);
        if current.is_some() {
            let stop = gtk::Button::with_label("Stop sharing");
            let weak = Rc::downgrade(self);
            let peer_owned = peer.to_owned();
            stop.connect_clicked(move |_| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                clear_desktop_browse_root(&peer_owned);
                this.model.borrow_mut().notice = "Stopped sharing desktop folder.".into();
                this.schedule();
            });
            actions.append(&stop);
        }
        panel.append(&actions);
        self.remembered_expander("desktop-browse", "Share a desktop folder", &panel)
    }
}

pub(super) fn wrapping_buttons(spacing: u32) -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .halign(gtk::Align::Start)
        .column_spacing(spacing)
        .row_spacing(spacing)
        .build()
}

pub(super) fn set_choice_state(button: &gtk::Button, active: bool) {
    let pressed = if active {
        gtk::AccessibleTristate::True
    } else {
        gtk::AccessibleTristate::False
    };
    button.update_state(&[gtk::accessible::State::Pressed(pressed)]);
}

fn config_home() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config"))
        })
}

pub(super) fn custom_commands_config_path() -> Option<std::path::PathBuf> {
    Some(config_home()?.join("handover/custom-commands.toml"))
}

fn is_peer_fingerprint(peer: &str) -> bool {
    peer.len() == 64 && peer.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn desktop_browse_file(peer: &str) -> Option<std::path::PathBuf> {
    if !is_peer_fingerprint(peer) {
        return None;
    }
    Some(
        config_home()?
            .join("handover/desktop-browse")
            .join(format!("{peer}.root")),
    )
}

pub(super) fn read_desktop_browse_root(peer: &str) -> Option<std::path::PathBuf> {
    let raw = std::fs::read_to_string(desktop_browse_file(peer)?).ok()?;
    let path = std::path::PathBuf::from(raw.trim_end_matches(['\r', '\n']));
    path.is_absolute().then_some(path)
}

pub(super) fn write_desktop_browse_root(peer: &str, path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path must be absolute",
        ));
    }
    let file = desktop_browse_file(peer).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid peer fingerprint")
    })?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    std::fs::write(&file, format!("{}\n", path.display()))?;
    let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
    Ok(())
}

pub(super) fn clear_desktop_browse_root(peer: &str) {
    if let Some(file) = desktop_browse_file(peer) {
        let _ = std::fs::remove_file(file);
    }
}
