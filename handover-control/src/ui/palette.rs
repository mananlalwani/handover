use super::*;

#[derive(Clone)]
enum PaletteAction {
    Navigate(Page),
    SelectDevice(Option<DeviceId>),
    OpenMessages,
    ViewPhoneScreen(DeviceId),
    RingPhone(DeviceId),
    SendFile(DeviceId),
    SendLink(DeviceId),
    SendClipboard(DeviceId),
    ScanDocument(DeviceId),
    Refresh,
    DialContact(DeviceId, String),
}

struct PaletteItem {
    category: &'static str,
    title: String,
    subtitle: String,
    icon: &'static str,
    shortcut: &'static str,
    action: PaletteAction,
}

impl Window {
    pub(super) fn open_command_palette(self: &Rc<Self>) {
        let dialog = gtk::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .decorated(false)
            .resizable(false)
            .default_width(520)
            .title("Quick Actions")
            .build();
        dialog.add_css_class("command-palette-window");

        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        container.add_css_class("command-palette");

        let search_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        search_row.add_css_class("palette-search-row");
        let search_icon = gtk::Image::from_icon_name("system-search-symbolic");
        search_icon.add_css_class("dim-label");
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("Jump to a page, action, device, or contact…"));
        entry.set_hexpand(true);
        entry.add_css_class("palette-entry");
        let esc_hint = toolbar_text("Esc", "kbd-hint");
        search_row.append(&search_icon);
        search_row.append(&entry);
        search_row.append(&esc_hint);
        container.append(&search_row);

        let list = gtk::ListBox::new();
        list.add_css_class("palette-list");
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.set_activate_on_single_click(true);

        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(120)
            .max_content_height(380)
            .propagate_natural_height(true)
            .child(&list)
            .build();
        container.append(&scroll);

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        footer.add_css_class("palette-footer");
        footer.append(&toolbar_text("↑↓ Navigate", "card-subtitle"));
        footer.append(&toolbar_text("↵ Run", "card-subtitle"));
        footer.append(&toolbar_text("Esc Close", "card-subtitle"));
        container.append(&footer);

        dialog.set_child(Some(&container));

        let items = Rc::new(self.palette_items());
        let visible_actions: Rc<RefCell<Vec<PaletteAction>>> = Rc::new(RefCell::new(Vec::new()));

        let populate = {
            let items = Rc::clone(&items);
            let visible_actions = Rc::clone(&visible_actions);
            let list = list.clone();
            move |query: &str| {
                while let Some(child) = list.first_child() {
                    list.remove(&child);
                }
                let needle = query.trim().to_lowercase();
                let mut actions = Vec::new();
                let mut last_category = "";
                for item in items.iter() {
                    if !needle.is_empty()
                        && !item.title.to_lowercase().contains(&needle)
                        && !item.subtitle.to_lowercase().contains(&needle)
                        && !item.category.to_lowercase().contains(&needle)
                    {
                        continue;
                    }
                    if actions.len() >= 24 {
                        break;
                    }
                    if item.category != last_category {
                        last_category = item.category;
                        let header_row = gtk::ListBoxRow::new();
                        header_row.set_selectable(false);
                        header_row.set_activatable(false);
                        header_row.add_css_class("palette-category-row");
                        header_row.set_child(Some(&text(item.category, "palette-category")));
                        list.append(&header_row);
                    }
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                    row.add_css_class("palette-row");
                    let icon = gtk::Image::from_icon_name(item.icon);
                    icon.add_css_class("dim-label");
                    row.append(&icon);
                    let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
                    labels.set_hexpand(true);
                    let title = text(&item.title, "row-title");
                    title.set_wrap(false);
                    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    labels.append(&title);
                    if !item.subtitle.is_empty() {
                        let sub = text(&item.subtitle, "card-subtitle");
                        sub.set_wrap(false);
                        sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
                        labels.append(&sub);
                    }
                    row.append(&labels);
                    if !item.shortcut.is_empty() {
                        let hint = toolbar_text(item.shortcut, "kbd-hint");
                        hint.set_valign(gtk::Align::Center);
                        row.append(&hint);
                    }
                    let list_row = gtk::ListBoxRow::new();
                    list_row.set_child(Some(&row));
                    // Store the action index in widget name for reliable lookup past category headers.
                    list_row.set_widget_name(&format!("palette-action-{}", actions.len()));
                    list.append(&list_row);
                    actions.push(item.action.clone());
                }
                if actions.is_empty() {
                    let empty_row = gtk::ListBoxRow::new();
                    empty_row.set_selectable(false);
                    empty_row.set_activatable(false);
                    let label = text("No matching commands", "card-subtitle");
                    label.set_halign(gtk::Align::Center);
                    label.set_margin_top(24);
                    label.set_margin_bottom(24);
                    empty_row.set_child(Some(&label));
                    list.append(&empty_row);
                } else {
                    // Select first actionable row.
                    let mut child = list.first_child();
                    while let Some(widget) = child {
                        if let Ok(row) = widget.clone().downcast::<gtk::ListBoxRow>()
                            && row.is_selectable()
                        {
                            list.select_row(Some(&row));
                            break;
                        }
                        child = widget.next_sibling();
                    }
                }
                *visible_actions.borrow_mut() = actions;
            }
        };

        populate("");

        {
            let populate = populate.clone();
            entry.connect_changed(move |entry| {
                populate(&entry.text());
            });
        }

        let run_selected = {
            let weak = Rc::downgrade(self);
            let visible_actions = Rc::clone(&visible_actions);
            let dialog = dialog.clone();
            move |row: Option<gtk::ListBoxRow>| {
                let Some(row) = row else {
                    return;
                };
                let name = row.widget_name();
                let Some(idx_str) = name.strip_prefix("palette-action-") else {
                    return;
                };
                let Ok(idx) = idx_str.parse::<usize>() else {
                    return;
                };
                let action = visible_actions.borrow().get(idx).cloned();
                dialog.close();
                if let (Some(this), Some(action)) = (weak.upgrade(), action) {
                    this.execute_palette_action(action);
                }
            }
        };

        {
            let run_selected = run_selected.clone();
            list.connect_row_activated(move |_, row| {
                run_selected(Some(row.clone()));
            });
        }

        {
            let run_selected = run_selected.clone();
            let list = list.clone();
            entry.connect_activate(move |_| {
                run_selected(list.selected_row());
            });
        }

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let dialog = dialog.clone();
            let list = list.clone();
            keys.connect_key_pressed(move |_, key, _, _| match key {
                gtk::gdk::Key::Escape => {
                    dialog.close();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Down => {
                    move_selection(&list, 1);
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Up => {
                    move_selection(&list, -1);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            });
        }
        dialog.add_controller(keys);

        dialog.present();
        entry.grab_focus();
    }

    fn palette_items(&self) -> Vec<PaletteItem> {
        let model = self.model.borrow();
        let selected_id = self.selected.borrow().clone();
        let active_device = selected_id
            .as_ref()
            .and_then(|id| model.devices.get(id))
            .or_else(|| model.devices.values().find(|d| model.ready(&d.id)));

        let mut items = Vec::new();

        // Quick Actions
        if let Some(device) = active_device
            && model.ready(&device.id)
        {
            items.push(PaletteItem {
                category: "Quick actions",
                title: format!("View {} screen", device.name),
                subtitle: "Start a live phone screen view".into(),
                icon: "phone-symbolic",
                shortcut: "",
                action: PaletteAction::ViewPhoneScreen(device.id.clone()),
            });
            items.push(PaletteItem {
                category: "Quick actions",
                title: format!("Send file to {}", device.name),
                subtitle: "Choose files to transfer to your phone".into(),
                icon: "folder-open-symbolic",
                shortcut: "",
                action: PaletteAction::SendFile(device.id.clone()),
            });
            items.push(PaletteItem {
                category: "Quick actions",
                title: format!("Send clipboard text to {}", device.name),
                subtitle: "Send text to your phone clipboard".into(),
                icon: "edit-paste-symbolic",
                shortcut: "",
                action: PaletteAction::SendClipboard(device.id.clone()),
            });
            items.push(PaletteItem {
                category: "Quick actions",
                title: format!("Send link to {}", device.name),
                subtitle: "Open a URL on your phone".into(),
                icon: "insert-link-symbolic",
                shortcut: "",
                action: PaletteAction::SendLink(device.id.clone()),
            });
            items.push(PaletteItem {
                category: "Quick actions",
                title: format!("Scan document with {}", device.name),
                subtitle: "Capture a PDF or photo on your phone into Linux".into(),
                icon: "scanner-symbolic",
                shortcut: "",
                action: PaletteAction::ScanDocument(device.id.clone()),
            });
            items.push(PaletteItem {
                category: "Quick actions",
                title: format!("Ring {}", device.name),
                subtitle: "Play a sound on your phone to find it".into(),
                icon: "audio-volume-high-symbolic",
                shortcut: "",
                action: PaletteAction::RingPhone(device.id.clone()),
            });
        }
        items.push(PaletteItem {
            category: "Quick actions",
            title: "Open Handover Messages".into(),
            subtitle: "SMS and RCS conversations".into(),
            icon: "user-available-symbolic",
            shortcut: "Ctrl+M",
            action: PaletteAction::OpenMessages,
        });
        items.push(PaletteItem {
            category: "Quick actions",
            title: "Refresh current view".into(),
            subtitle: "Reload state from the Handover service".into(),
            icon: "view-refresh-symbolic",
            shortcut: "Ctrl+R",
            action: PaletteAction::Refresh,
        });

        // Navigation pages
        for (idx, (page, icon)) in [
            (Page::Overview, "phone-symbolic"),
            (
                Page::Notifications,
                "preferences-system-notifications-symbolic",
            ),
            (Page::Calls, "call-start-symbolic"),
            (Page::Sharing, "folder-symbolic"),
            (Page::Clipboard, "edit-paste-symbolic"),
            (Page::Contacts, "system-users-symbolic"),
            (Page::Media, "multimedia-player-symbolic"),
            (Page::Connection, "network-wireless-symbolic"),
            (Page::Settings, "preferences-system-symbolic"),
        ]
        .into_iter()
        .enumerate()
        {
            let shortcut = match idx {
                0 => "Ctrl+1",
                1 => "Ctrl+2",
                2 => "Ctrl+3",
                3 => "Ctrl+4",
                4 => "Ctrl+5",
                5 => "Ctrl+6",
                6 => "Ctrl+7",
                7 => "Ctrl+8",
                8 => "Ctrl+9",
                _ => "",
            };
            items.push(PaletteItem {
                category: "Pages",
                title: page.name().into(),
                subtitle: page.description().into(),
                icon,
                shortcut,
                action: PaletteAction::Navigate(page),
            });
        }
        items.push(PaletteItem {
            category: "Pages",
            title: Page::PhoneFiles.name().into(),
            subtitle: Page::PhoneFiles.description().into(),
            icon: "folder-remote-symbolic",
            shortcut: "",
            action: PaletteAction::Navigate(Page::PhoneFiles),
        });

        // Devices
        if !model.devices.is_empty() {
            items.push(PaletteItem {
                category: "Devices",
                title: "All devices".into(),
                subtitle: "Show activity from every paired phone".into(),
                icon: "computer-symbolic",
                shortcut: "",
                action: PaletteAction::SelectDevice(None),
            });
            for device in model.devices.values() {
                let status = if model.ready(&device.id) {
                    "Connected"
                } else {
                    "Offline"
                };
                items.push(PaletteItem {
                    category: "Devices",
                    title: device.name.clone(),
                    subtitle: status.into(),
                    icon: "phone-symbolic",
                    shortcut: "",
                    action: PaletteAction::SelectDevice(Some(device.id.clone())),
                });
            }
        }

        // Contacts (capped so filtering stays instantaneous)
        for contact in model.contacts.iter().take(120) {
            if let Some(number) = contact.phones.first() {
                items.push(PaletteItem {
                    category: "Contacts",
                    title: contact.display_name.clone(),
                    subtitle: format!("Call {number}"),
                    icon: "avatar-default-symbolic",
                    shortcut: "",
                    action: PaletteAction::DialContact(contact.device_id.clone(), number.clone()),
                });
            }
        }

        items
    }

    fn execute_palette_action(self: &Rc<Self>, action: PaletteAction) {
        match action {
            PaletteAction::Navigate(page) => self.navigate(page),
            PaletteAction::SelectDevice(id) => {
                self.select_device(id);
                self.scroll.vadjustment().set_value(0.0);
                self.render();
            }
            PaletteAction::OpenMessages => self.launch_messages(),
            PaletteAction::ViewPhoneScreen(id) => {
                self.request(Request::ViewPhoneScreen(id));
            }
            PaletteAction::RingPhone(id) => {
                self.request(Request::Phone(id, DeviceCommandAction::Ring, None));
            }
            PaletteAction::SendFile(id) => {
                self.select_device(Some(id));
                self.navigate(Page::Sharing);
                self.choose_files();
            }
            PaletteAction::SendLink(id) => {
                self.text_dialog_to(id, 0);
            }
            PaletteAction::SendClipboard(id) => {
                self.text_dialog_to(id, 1);
            }
            PaletteAction::ScanDocument(id) => {
                self.prompt_phone_capture(id, true);
            }
            PaletteAction::Refresh => self.refresh_page(),
            PaletteAction::DialContact(device_id, number) => {
                self.select_device(Some(device_id));
                *self.dial_address.borrow_mut() = number;
                self.navigate(Page::Calls);
            }
        }
    }
}

fn move_selection(list: &gtk::ListBox, delta: i32) {
    let mut rows = Vec::new();
    let mut child = list.first_child();
    while let Some(widget) = child {
        if let Ok(row) = widget.clone().downcast::<gtk::ListBoxRow>()
            && row.is_selectable()
        {
            rows.push(row);
        }
        child = widget.next_sibling();
    }
    if rows.is_empty() {
        return;
    }
    let current = list
        .selected_row()
        .and_then(|sel| rows.iter().position(|r| r == &sel))
        .unwrap_or(0);
    let next = if delta > 0 {
        (current + 1) % rows.len()
    } else if current == 0 {
        rows.len() - 1
    } else {
        current - 1
    };
    list.select_row(Some(&rows[next]));
    rows[next].grab_focus();
}
