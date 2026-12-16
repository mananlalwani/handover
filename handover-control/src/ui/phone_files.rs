use super::*;

pub(super) struct DownloadSection {
    device: DeviceId,
    actions: BTreeMap<String, Option<&'static str>>,
    card: gtk::Box,
}

impl Window {
    // The first activity for a path determines its button in the folder.
    fn download_actions(model: &Model, id: &DeviceId) -> BTreeMap<String, Option<&'static str>> {
        let mut actions = BTreeMap::new();
        for activity in &model.transfers {
            if let TransferActivityEvent::Download { download } = &activity.event
                && &download.device_id == id
            {
                actions
                    .entry(download.source_path.clone())
                    .or_insert(match download.state {
                        FileDownloadState::Failed { .. } => Some("Retry"),
                        FileDownloadState::Completed { .. } | FileDownloadState::Cancelled => {
                            Some("Download again")
                        }
                        _ => None,
                    });
            }
        }
        actions
    }

    pub(super) fn refresh_downloads(self: &Rc<Self>) {
        if self.body_dirty.get() {
            return;
        }
        let Some(id) = self.selected.borrow().clone() else {
            return;
        };
        let model = self.model.borrow();
        let actions = Self::download_actions(&model, &id);
        let ready = model.ready(&id) && !self.busy() && !self.folder_busy.get();
        drop(model);
        // A newly observed download or evicted history can change folder buttons.
        if let Some(section) = self.download_section.borrow().as_ref()
            && section.device == id
            && section.actions == actions
        {
            self.body.remove(&section.card);
        } else {
            self.schedule();
            return;
        }
        self.download_rows(&id, ready, actions);
    }

    pub(super) fn file_tabs(self: &Rc<Self>) {
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        tabs.add_css_class("section-tabs");
        for (label, page) in [("Transfers", Page::Sharing), ("On phone", Page::PhoneFiles)] {
            let button = gtk::Button::with_label(label);
            super::tools::set_choice_state(&button, self.page.get() == page);
            if self.page.get() == page {
                button.add_css_class("selected");
            }
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.navigate(page);
                }
            });
            tabs.append(&button);
        }
        self.body.append(&tabs);
    }

    fn browse_folder(self: &Rc<Self>, id: DeviceId, path: String, cursor: Option<String>) {
        if self.folder_busy.get() || self.busy() || !self.model.borrow().ready(&id) {
            return;
        }
        let path = if path.trim().is_empty() {
            ".".into()
        } else {
            path.trim().to_owned()
        };
        if std::path::Path::new(&path).is_absolute()
            || path.split('/').any(|s| s == "..")
            || path.contains(['\0', '\\'])
        {
            self.transient_notice("Use a folder path relative to the phone's shared root.");
            return;
        }
        let root = cursor.is_none();
        self.folder_path.replace(path.clone());
        self.folder_requested
            .replace(Some((id.clone(), path.clone())));
        self.folder_pending_cursor.replace(cursor.clone());
        if root {
            self.folder_entries.borrow_mut().clear();
            self.folder_cursor.replace(None);
        }
        self.folder_request_id.borrow_mut().take();
        self.folder_early_result.borrow_mut().clear();
        self.folder_busy.set(true);
        self.request(Request::FolderPage(id, path, cursor));
        let weak = Rc::downgrade(self);
        let generation = self.folder_generation.get().wrapping_add(1);
        self.folder_generation.set(generation);
        glib::timeout_add_local_once(std::time::Duration::from_secs(20), move || {
            if let Some(this) = weak.upgrade()
                && this.folder_busy.get()
                && this.folder_generation.get() == generation
            {
                this.folder_busy.set(false);
                this.transient_notice(
                    "No folder listing received. Reconnect the phone or try again.",
                );
                this.schedule();
            }
        });
    }

    pub(super) fn folder_submitted(self: &Rc<Self>, request_id: String) {
        if !self.folder_busy.get() {
            return;
        }
        self.folder_request_id.replace(Some(request_id.clone()));
        let early = self.folder_early_result.borrow_mut().remove(&request_id);
        self.folder_early_result.borrow_mut().clear();
        if let Some(result) = early {
            self.accept_folder_result(result);
        }
    }

    pub(super) fn accept_folder_result(self: &Rc<Self>, result: FilesystemResult) {
        if self.folder_requested.borrow().as_ref()
            != Some(&(result.device_id.clone(), result.path.clone()))
        {
            return;
        }
        let expected = self.folder_request_id.borrow().clone();
        if expected.is_none() && self.folder_busy.get() {
            let mut early = self.folder_early_result.borrow_mut();
            if early.len() >= 4 {
                early.pop_first();
            }
            early.insert(result.request_id.clone(), result);
            return;
        }
        if expected.as_deref() != Some(result.request_id.as_str()) {
            return;
        }
        self.folder_busy.set(false);
        if result.failure.is_none() {
            if result.cursor_next.is_some()
                && result.cursor_next == *self.folder_pending_cursor.borrow()
            {
                self.transient_notice(
                    "The phone repeated a folder page. Refresh the folder to try again.",
                );
                return;
            }
            let mut entries = self.folder_entries.borrow_mut();
            if self.folder_pending_cursor.borrow().is_none() {
                entries.clear();
            }
            for entry in &result.entries {
                if !entries.iter().any(|old| old.name == entry.name) {
                    entries.push(entry.clone());
                }
            }
            self.folder_cursor.replace(result.cursor_next.clone());
        }
        self.model.borrow_mut().folder = Some(result);
    }

    fn human_bytes(bytes: u64) -> String {
        const KIB: u64 = 1024;
        const MIB: u64 = KIB * 1024;
        const GIB: u64 = MIB * 1024;
        if bytes >= GIB {
            format!("{:.1} GiB", bytes as f64 / GIB as f64)
        } else if bytes >= MIB {
            format!("{:.1} MiB", bytes as f64 / MIB as f64)
        } else if bytes >= KIB {
            format!("{:.1} KiB", bytes as f64 / KIB as f64)
        } else {
            format!("{bytes} bytes")
        }
    }

    fn transfer_progress(download: &FileDownload) -> String {
        let p = &download.progress;
        let bytes = match p.total_bytes {
            Some(total) if total > 0 => {
                format!(
                    "{} / {}",
                    Self::human_bytes(p.received_bytes),
                    Self::human_bytes(total)
                )
            }
            _ if p.received_bytes > 0 => Self::human_bytes(p.received_bytes),
            _ => String::new(),
        };
        let files = match p.total_files {
            Some(total) => format!("{} / {} files", p.completed_files, total),
            _ if p.completed_files > 0 => format!("{} files", p.completed_files),
            _ => String::new(),
        };
        [bytes, files]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }

    fn reveal(download: &FileDownload) -> gtk::Button {
        let path = match &download.state {
            FileDownloadState::Completed { path } => path.clone(),
            _ => String::new(),
        };
        let target = if download.kind == FileDownloadKind::Directory {
            std::path::PathBuf::from(path)
        } else {
            std::path::Path::new(&path)
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf()
        };
        let button = gtk::Button::with_label(if download.kind == FileDownloadKind::Directory {
            "Open folder"
        } else {
            "Open containing folder"
        });
        button.connect_clicked(move |_| {
            let uri = gio::File::for_path(&target).uri();
            let _ = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
        });
        button
    }

    fn download_rows(
        self: &Rc<Self>,
        id: &DeviceId,
        ready: bool,
        actions: BTreeMap<String, Option<&'static str>>,
    ) {
        let model = self.model.borrow();
        let downloads = model
            .transfers
            .iter()
            .filter_map(|activity| match &activity.event {
                TransferActivityEvent::Download { download } if &download.device_id == id => {
                    Some(download)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        if downloads.is_empty() {
            return;
        }
        let recent = card("Recent downloads", &model.name(id));
        for download in downloads {
            let basename = std::path::Path::new(&download.source_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&download.source_path);
            let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
            let heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let name = text(basename, "body-copy");
            name.set_hexpand(true);
            name.set_wrap(false);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            heading.append(&name);
            let state: String = match &download.state {
                FileDownloadState::Queued => "Queued".into(),
                FileDownloadState::Preparing { .. } => "Checking source".into(),
                FileDownloadState::Receiving => "Receiving".into(),
                FileDownloadState::Verifying => "Verifying".into(),
                FileDownloadState::Paused { reason } => {
                    format!("Paused · {}", super::download_failure(*reason))
                }
                FileDownloadState::Cancelled => "Cancelled".into(),
                FileDownloadState::Completed { .. } => "Saved".into(),
                FileDownloadState::Failed { reason } => super::download_failure(*reason).into(),
            };
            if matches!(&download.state, FileDownloadState::Completed { .. }) {
                heading.append(&Self::reveal(download));
            }
            if download.controls.contains(&DownloadControl::Cancel) {
                let cancel = gtk::Button::with_label("Cancel");
                cancel.set_sensitive(model.connected);
                let weak = Rc::downgrade(self);
                let device = id.clone();
                let transfer = download.transfer_id.clone();
                cancel.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.request(Request::DownloadControl(
                            device.clone(),
                            transfer.clone(),
                            DownloadControl::Cancel,
                        ));
                    }
                });
                heading.append(&cancel);
            }
            if download.controls.contains(&DownloadControl::Resume) {
                let resume = gtk::Button::with_label("Resume");
                resume.set_sensitive(ready);
                let weak = Rc::downgrade(self);
                let device = id.clone();
                let transfer = download.transfer_id.clone();
                resume.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.request(Request::DownloadControl(
                            device.clone(),
                            transfer.clone(),
                            DownloadControl::Resume,
                        ));
                    }
                });
                heading.append(&resume);
            }
            row.append(&heading);
            let progress = Self::transfer_progress(download);
            let status = if progress.is_empty() {
                state
            } else {
                format!("{state} · {progress}")
            };
            row.append(&text(
                &status,
                if matches!(&download.state, FileDownloadState::Failed { .. }) {
                    "transfer-error"
                } else {
                    "card-subtitle"
                },
            ));
            recent.append(&row);
        }
        self.body.append(&recent);
        self.download_section.replace(Some(DownloadSection {
            device: id.clone(),
            actions,
            card: recent,
        }));
    }

    pub(super) fn phone_files(self: &Rc<Self>) {
        self.file_tabs();
        let Some(id) = self.selected.borrow().clone() else {
            self.body.append(&empty(
                "folder-symbolic",
                "Choose a phone",
                "Select a device in the sidebar to browse shared folders.",
            ));
            return;
        };
        let model = self.model.borrow();
        let ready = model.ready(&id) && !self.busy() && !self.folder_busy.get();
        let management = model
            .devices
            .get(&id)
            .is_some_and(|d| d.capabilities.contains(&Capability::FileManagement));
        let can_download = management
            || model
                .devices
                .get(&id)
                .is_some_and(|d| d.capabilities.contains(&Capability::FileDownload));
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let up = gtk::Button::with_label("Up");
        up.set_sensitive(ready && self.folder_path.borrow().as_str() != ".");
        let weak = Rc::downgrade(self);
        let target = id.clone();
        up.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let path = this.folder_path.borrow().clone();
                let parent = std::path::Path::new(&path)
                    .parent()
                    .and_then(|p| p.to_str())
                    .unwrap_or(".")
                    .to_owned();
                this.browse_folder(
                    target.clone(),
                    if parent.is_empty() {
                        ".".into()
                    } else {
                        parent
                    },
                    None,
                );
            }
        });
        toolbar.append(&up);
        let path = gtk::Entry::new();
        path.set_hexpand(true);
        path.set_text(&self.folder_path.borrow());
        path.set_placeholder_text(Some("Folder under the shared root"));
        let weak = Rc::downgrade(self);
        path.connect_changed(move |e| {
            if let Some(this) = weak.upgrade() {
                this.folder_path.replace(e.text().to_string());
            }
        });
        toolbar.append(&path);
        let refresh = gtk::Button::with_label("Refresh");
        refresh.set_sensitive(ready);
        let weak = Rc::downgrade(self);
        let target = id.clone();
        refresh.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let path = this.folder_path.borrow().clone();
                this.browse_folder(target.clone(), path, None);
            }
        });
        let weak_refresh = refresh.downgrade();
        path.connect_activate(move |_| {
            if let Some(refresh) = weak_refresh.upgrade()
                && refresh.is_sensitive()
            {
                refresh.emit_clicked();
            }
        });
        toolbar.append(&refresh);
        self.body.append(&toolbar);
        let shortcuts = super::tools::wrapping_buttons(6);
        let current_folder = self.folder_path.borrow().clone();
        for (label, target_path) in [
            ("Root", "."),
            ("Camera", "DCIM/Camera"),
            ("Screenshots", "Pictures/Screenshots"),
            ("Downloads", "Download"),
            ("Documents", "Documents"),
        ] {
            let button = gtk::Button::with_label(label);
            button.add_css_class("pill");
            super::tools::set_choice_state(&button, current_folder == target_path);
            if current_folder == target_path {
                button.add_css_class("selected-choice");
            }
            button.set_sensitive(ready);
            let weak = Rc::downgrade(self);
            let device = id.clone();
            let dest = target_path.to_owned();
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.browse_folder(device.clone(), dest.clone(), None);
                }
            });
            shortcuts.append(&button);
        }
        self.body.append(&shortcuts);
        if !can_download {
            self.body.append(&text("This phone app does not support downloads yet. Update the phone app to download files.", "card-subtitle"));
        }
        let selection_controls = if management {
            let count = self.file_selection.borrow().len();
            let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let summary = text(&format!("{count} selected (up to 32)"), "card-subtitle");
            bar.append(&summary);
            let clear = gtk::Button::with_label("Clear selection");
            clear.set_sensitive(count > 0);
            let weak = Rc::downgrade(self);
            clear.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.file_selection.borrow_mut().clear();
                    this.schedule();
                }
            });
            bar.append(&clear);
            let download = gtk::Button::with_label("Download selected");
            download.set_sensitive(ready && count > 0 && can_download);
            let weak = Rc::downgrade(self);
            let target = id.clone();
            download.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    let paths = this
                        .file_selection
                        .borrow()
                        .iter()
                        .map(|(p, k)| (p.clone(), *k))
                        .collect();
                    this.request(Request::DownloadMany(target.clone(), paths));
                }
            });
            bar.append(&download);
            self.body.append(&bar);
            Some((summary, clear, download))
        } else {
            None
        };
        if self.folder_busy.get() {
            self.body.append(&text("Loading folder…", "card-subtitle"));
        }
        let entries = self.folder_entries.borrow();
        let actions = Self::download_actions(&model, &id);
        let result = model.folder.as_ref().filter(|r| {
            r.device_id == id
                && self.folder_requested.borrow().as_ref() == Some(&(id.clone(), r.path.clone()))
        });
        if let Some(result) = result
            && result.failure.is_some()
        {
            self.body.append(&text(
                if result.failure.as_deref() == Some("permission_required") {
                    "Enable file sharing in the phone app, then try again."
                } else {
                    "This folder is unavailable. Android may restrict access, or it may have moved."
                },
                "transfer-error",
            ));
        } else if !entries.is_empty() {
            let path_now = self.folder_path.borrow().clone();
            if path_now != "." {
                let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                crumbs.add_css_class("breadcrumb-bar");
                let root_btn = gtk::Button::with_label("Phone");
                root_btn.add_css_class("flat");
                root_btn.add_css_class("breadcrumb-item");
                root_btn.set_sensitive(ready);
                {
                    let weak = Rc::downgrade(self);
                    let id = id.clone();
                    root_btn.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            this.browse_folder(id.clone(), ".".into(), None);
                        }
                    });
                }
                crumbs.append(&root_btn);
                let mut acc = String::new();
                for part in path_now.split('/').filter(|p| !p.is_empty() && *p != ".") {
                    if !acc.is_empty() {
                        acc.push('/');
                    }
                    acc.push_str(part);
                    crumbs.append(&toolbar_text("/", "card-subtitle"));
                    let btn = gtk::Button::with_label(part);
                    btn.add_css_class("flat");
                    btn.add_css_class("breadcrumb-item");
                    let target = acc.clone();
                    btn.set_sensitive(ready && target != path_now);
                    let weak = Rc::downgrade(self);
                    let id = id.clone();
                    btn.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            this.browse_folder(id.clone(), target.clone(), None);
                        }
                    });
                    crumbs.append(&btn);
                }
                self.body.append(&crumbs);
            }
            let query = self.search.text().trim().to_lowercase();
            let filtered: Vec<_> = entries
                .iter()
                .filter(|entry| query.is_empty() || entry.name.to_lowercase().contains(&query))
                .collect();
            let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let summary = if query.is_empty() {
                format!("Contents of {path_now}")
            } else {
                format!(
                    "Showing {} of {} in {path_now}",
                    filtered.len(),
                    entries.len()
                )
            };
            let summary_label = text(&summary, "card-subtitle");
            summary_label.set_hexpand(true);
            header.append(&summary_label);
            if management && can_download && !filtered.is_empty() {
                let select_all = gtk::Button::with_label("Select shown");
                let weak = Rc::downgrade(self);
                let batch: Vec<(String, FileDownloadKind)> = filtered
                    .iter()
                    .take(32)
                    .map(|entry| {
                        let source = if path_now == "." {
                            entry.name.clone()
                        } else {
                            format!("{path_now}/{}", entry.name)
                        };
                        let kind = if entry.directory {
                            FileDownloadKind::Directory
                        } else {
                            FileDownloadKind::File
                        };
                        (source, kind)
                    })
                    .collect();
                select_all.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        let mut sel = this.file_selection.borrow_mut();
                        for (source, kind) in &batch {
                            if sel.len() >= 32 {
                                break;
                            }
                            sel.insert(source.clone(), *kind);
                        }
                        drop(sel);
                        this.schedule();
                    }
                });
                header.append(&select_all);
            }
            self.body.append(&header);
            if filtered.is_empty() {
                self.body.append(&empty(
                    "system-search-symbolic",
                    "No matching files",
                    "Try a different filter or clear the search box.",
                ));
            } else {
                let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
                list.add_css_class("detail-list");
                let id = id.clone();
                let actions = actions.clone();
                let path_now = path_now.clone();
                self.windowed_rows(
                    &list,
                    filtered.into_iter().cloned().collect(),
                    60,
                    move |this, entry| {
                        let source = if path_now == "." {
                            entry.name.clone()
                        } else {
                            format!("{path_now}/{}", entry.name)
                        };
                        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                        row.add_css_class("settings-row");
                        row.append(&gtk::Image::from_icon_name(if entry.directory {
                            "folder-symbolic"
                        } else {
                            file_icon_name(&entry.name)
                        }));
                        if let Some((summary, clear, download)) = selection_controls.clone() {
                            let check = gtk::CheckButton::new();
                            check.update_property(&[gtk::accessible::Property::Label(&format!(
                                "Select {}",
                                entry.name
                            ))]);
                            check.set_active(this.file_selection.borrow().contains_key(&source));
                            check.set_sensitive(
                                this.file_selection.borrow().contains_key(&source)
                                    || this.file_selection.borrow().len() < 32,
                            );
                            let weak = Rc::downgrade(this);
                            let key = source.clone();
                            let kind = if entry.directory {
                                FileDownloadKind::Directory
                            } else {
                                FileDownloadKind::File
                            };
                            check.connect_toggled(move |c| {
                                if let Some(this) = weak.upgrade() {
                                    let mut s = this.file_selection.borrow_mut();
                                    let was_full = s.len() >= 32;
                                    if c.is_active() {
                                        if s.len() < 32 || s.contains_key(&key) {
                                            s.insert(key.clone(), kind);
                                        }
                                    } else {
                                        s.remove(&key);
                                    }
                                    let count = s.len();
                                    drop(s);
                                    summary.set_text(&format!("{count} selected (up to 32)"));
                                    clear.set_sensitive(count > 0);
                                    download.set_sensitive(ready && count > 0 && can_download);
                                    // Only crossing the limit changes the other checkboxes.
                                    if was_full != (count >= 32) || (was_full && c.is_active()) {
                                        this.schedule();
                                    }
                                }
                            });
                            row.append(&check);
                        }
                        let name = text(&entry.name, "body-copy");
                        name.set_hexpand(true);
                        row.append(&name);
                        if let Some(size) = entry.size {
                            row.append(&text(&Self::human_bytes(size), "card-subtitle"));
                        }
                        if entry.directory
                            && !entry.name.contains(['/', '\\'])
                            && entry.name != "."
                            && entry.name != ".."
                        {
                            let button = gtk::Button::with_label("Open");
                            button.set_valign(gtk::Align::Center);
                            button.set_sensitive(ready);
                            let weak = Rc::downgrade(this);
                            let target = id.clone();
                            let child = source.clone();
                            button.connect_clicked(move |_| {
                                if let Some(this) = weak.upgrade() {
                                    this.browse_folder(target.clone(), child.clone(), None);
                                }
                            });
                            row.append(&button);
                            let dbl = gtk::GestureClick::new();
                            dbl.set_button(1);
                            let weak = Rc::downgrade(this);
                            let target = id.clone();
                            let child = source.clone();
                            dbl.connect_pressed(move |_, n_press, _, _| {
                                if n_press == 2
                                    && ready
                                    && let Some(this) = weak.upgrade()
                                {
                                    this.browse_folder(target.clone(), child.clone(), None);
                                }
                            });
                            row.add_controller(dbl);
                        }
                        if !entry.directory
                            && can_download
                            && !entry.name.contains(['/', '\\'])
                            && entry.name != "."
                            && entry.name != ".."
                        {
                            let action = actions.get(&source).copied().unwrap_or(Some("Download"));
                            if let Some(action) = action {
                                let download = gtk::Button::with_label(action);
                                download.set_valign(gtk::Align::Center);
                                download.set_sensitive(ready);
                                let weak = Rc::downgrade(this);
                                let target = id.clone();
                                let src = source.clone();
                                download.connect_clicked(move |_| {
                                    if let Some(this) = weak.upgrade() {
                                        this.request(Request::Download(
                                            target.clone(),
                                            src.clone(),
                                        ));
                                    }
                                });
                                row.append(&download);
                            }
                        }
                        row
                    },
                );
                self.body.append(&list);
            }
            if self.folder_cursor.borrow().is_some() {
                let more = gtk::Button::with_label("Load more");
                more.set_halign(gtk::Align::Start);
                more.set_sensitive(ready);
                let weak = Rc::downgrade(self);
                let target = id.clone();
                let path = path_now.clone();
                let cursor = self.folder_cursor.borrow().clone();
                more.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.browse_folder(target.clone(), path.clone(), cursor.clone());
                    }
                });
                self.body.append(&more);
            }
        } else if !self.folder_busy.get() && self.folder_requested.borrow().is_some() {
            self.body.append(&empty(
                "folder-symbolic",
                "Empty folder",
                "The phone returned no entries.",
            ));
        } else {
            self.body.append(&empty(
                "folder-symbolic",
                "Phone folders",
                if can_download {
                    "Browse folders shared by your phone and download files to this computer."
                } else {
                    "Downloads need the updated phone app with the file download capability."
                },
            ));
        }
        drop(model);
        self.download_rows(&id, ready, actions);
    }
}

fn file_icon_name(name: &str) -> &'static str {
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "heic" | "heif" | "bmp" | "svg") => {
            "image-x-generic-symbolic"
        }
        Some("mp4" | "mkv" | "mov" | "webm" | "avi" | "3gp") => "video-x-generic-symbolic",
        Some("mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac") => "audio-x-generic-symbolic",
        Some("pdf") => "application-pdf-symbolic",
        Some("zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" | "apk") => {
            "package-x-generic-symbolic"
        }
        _ => "text-x-generic-symbolic",
    }
}
