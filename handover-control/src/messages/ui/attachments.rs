use super::*;

impl Window {
    pub(super) fn attachment_loading(&self, id: &ConversationId) -> bool {
        self.pending
            .borrow()
            .values()
            .any(|request| matches!(request, Request::AttachmentDraft(target) if target == id))
    }
    pub(super) fn attachment_saving(&self, id: &ConversationId) -> bool {
        self.pending.borrow().values().any(
            |request| matches!(request, Request::SaveAttachmentQueue(target, ..) | Request::AttachmentSend(target, ..) if target == id),
        )
    }
    pub(super) fn any_attachment_saving(&self) -> bool {
        self.pending.borrow().values().any(|request| {
            matches!(
                request,
                Request::SaveAttachmentQueue(..) | Request::AttachmentSend(..)
            )
        })
    }
    pub(super) fn unsaved_attachment(&self, id: &ConversationId) -> bool {
        self.attachments.borrow().get(id).is_some_and(|pending| {
            self.attachment_state
                .borrow()
                .get(id)
                .and_then(|state| state.attachment.as_ref())
                .and_then(|part| part.staged_path.as_ref())
                != pending.attachment.staged_path.as_ref()
                || self.attachment_state.borrow().get(id).is_none_or(|saved| {
                    saved.queued_attachments
                        != pending
                            .queued
                            .iter()
                            .map(|file| file.attachment.clone())
                            .collect::<Vec<_>>()
                })
        })
    }
    pub(super) fn paste_image(self: &Rc<Self>, clipboard: gtk::gdk::Clipboard) {
        let Some(id) = self.model.borrow().selected.clone() else {
            return;
        };
        if self.paste_pending.get() || !self.model.borrow().can(MessagingCapability::Media) {
            return;
        }
        self.paste_pending.set(true);
        self.render_status();
        let epoch = self.history_epoch.get();
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = async {
                if clipboard
                    .formats()
                    .contains_type(gtk::gdk::FileList::static_type())
                    || clipboard.formats().contain_mime_type("text/uri-list")
                {
                    let value = clipboard
                        .read_value_future(
                            gtk::gdk::FileList::static_type(),
                            glib::Priority::DEFAULT,
                        )
                        .await
                        .map_err(|_| "Unable to read copied image".to_owned())?;
                    let files = value
                        .get::<gtk::gdk::FileList>()
                        .map_err(|_| "Unable to read copied image".to_owned())?
                        .files();
                    if files.is_empty() || files.len() > 10 {
                        return Err("Paste up to 10 files at a time.".to_owned());
                    }
                    return Ok((files, None));
                }
                let texture = clipboard
                    .read_texture_future()
                    .await
                    .map_err(|_| "Unable to read clipboard image".to_owned())?
                    .ok_or_else(|| "No image is available on the clipboard".to_owned())?;
                let (sender, receiver) = async_channel::bounded(1);
                std::thread::spawn(move || {
                    let _ = sender
                        .send_blocking(crate::messages::attachments::clipboard_image(&texture));
                });
                let file = receiver
                    .recv()
                    .await
                    .map_err(|_| "Unable to prepare clipboard image".to_owned())??;
                Ok((vec![gio::File::for_path(file.path())], Some(file)))
            }
            .await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            this.paste_pending.set(false);
            if this.model.borrow().selected.as_ref() != Some(&id)
                || this.history_epoch.get() != epoch
            {
                this.render_status();
                if this.closing.get() {
                    this.window.close();
                }
                return;
            }
            match result {
                Ok((image, temporary)) => {
                    if this.stage_files(id.clone(), &image)
                        && let Some(temporary) = temporary
                    {
                        this.clipboard_files
                            .borrow_mut()
                            .entry(id)
                            .or_default()
                            .push(temporary);
                    }
                }
                Err(error) => {
                    this.model.borrow_mut().notice = error;
                    this.render_status();
                }
            }
            this.render_status();
            if this.closing.get() {
                this.window.close();
            }
        });
    }
    pub(super) fn toggle_voice_recording(self: &Rc<Self>) {
        let recording = self.voice_recorder.borrow().is_recording();
        if recording {
            let active = self.voice_recorder.borrow_mut().take_active();
            self.clear_voice_recording_controls();
            let selected = self.model.borrow().selected.clone();
            if let Some(active) = active {
                let weak = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    let outcome = gio::spawn_blocking(move || active.finish())
                        .await
                        .unwrap_or_else(|_| Err("Voice recording failed.".into()));
                    let Some(this) = weak.upgrade() else { return };
                    match outcome {
                        Ok(path) => {
                            if let Some(id) = selected {
                                this.stage_files(id, &[gio::File::for_path(&path)]);
                            }
                        }
                        Err(error) => this.model.borrow_mut().notice = error,
                    }
                    this.render_status();
                });
            }
            self.render_status();
            return;
        }
        if self.model.borrow().selected.is_none() {
            return;
        }
        let outcome = self.voice_recorder.borrow_mut().start();
        match outcome {
            Ok(()) => self.show_voice_recording_controls(),
            Err(error) => self.model.borrow_mut().notice = error,
        }
        self.render_status();
    }

    fn show_voice_recording_controls(self: &Rc<Self>) {
        self.record_voice
            .set_icon_name("media-playback-stop-symbolic");
        self.record_voice.add_css_class("destructive-action");
        self.record_voice
            .set_tooltip_text(Some("Stop recording and attach voice message"));

        let composer = self
            .attachment_row
            .parent()
            .and_downcast::<gtk::Box>()
            .expect("attachment preview belongs to the composer");
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        controls.add_css_class("voice-recording-controls");
        let elapsed = gtk::Label::new(Some("Recording · 0:00"));
        elapsed.add_css_class("caption");
        elapsed.add_css_class("dim-label");
        controls.append(&elapsed);
        let cancel = gtk::Button::with_label("Cancel recording");
        cancel.add_css_class("flat");
        let weak = Rc::downgrade(self);
        cancel.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Some(active) = this.voice_recorder.borrow_mut().take_active() {
                    std::mem::drop(gio::spawn_blocking(move || active.cancel()));
                }
                this.clear_voice_recording_controls();
                this.render_status();
            }
        });
        controls.append(&cancel);
        composer.insert_child_after(&controls, Some(&self.attachment_row));

        let started = std::time::Instant::now();
        let controls = controls.downgrade();
        let elapsed = elapsed.downgrade();
        glib::timeout_add_seconds_local(1, move || {
            let Some(_) = controls.upgrade().filter(|row| row.parent().is_some()) else {
                return glib::ControlFlow::Break;
            };
            let Some(elapsed) = elapsed.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let seconds = started.elapsed().as_secs();
            elapsed.set_label(&format!("Recording · {}:{:02}", seconds / 60, seconds % 60));
            glib::ControlFlow::Continue
        });
    }

    fn clear_voice_recording_controls(&self) {
        self.record_voice
            .set_icon_name("audio-input-microphone-symbolic");
        self.record_voice.remove_css_class("destructive-action");
        self.record_voice
            .set_tooltip_text(Some("Record voice message"));
        if let Some(composer) = self.attachment_row.parent().and_downcast::<gtk::Box>()
            && let Some(controls) = self.attachment_row.next_sibling()
            && controls.has_css_class("voice-recording-controls")
        {
            composer.remove(&controls);
        }
    }

    pub(super) fn attach_file(self: &Rc<Self>) {
        let Some(id) = self.model.borrow().selected.clone() else {
            return;
        };
        let dialog = gtk::FileDialog::builder().title("Attach a file").build();
        let weak = Rc::downgrade(self);
        dialog.open_multiple(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |result| {
                if let (Some(this), Ok(files)) = (weak.upgrade(), result) {
                    let files = (0..files.n_items())
                        .filter_map(|index| files.item(index).and_downcast::<gio::File>())
                        .collect::<Vec<_>>();
                    this.stage_files(id.clone(), &files);
                }
            },
        );
    }
    #[cfg(test)]
    pub(super) fn stage_file(self: &Rc<Self>, id: ConversationId, file: &gio::File) -> bool {
        self.stage_files(id, std::slice::from_ref(file))
    }
    pub(super) fn stage_files(self: &Rc<Self>, id: ConversationId, files: &[gio::File]) -> bool {
        let model = self.model.borrow();
        if model.selected.as_ref() != Some(&id) || !model.can(MessagingCapability::Media)
            || model.selected_draft().is_some_and(|draft| draft.value.pending_operation.is_some())
            || self.pending.borrow().values().any(|request| matches!(request, Request::Send(draft) if draft.conversation_id == id))
            || !self.attachment_state.borrow().contains_key(&id) || self.attachment_loading(&id) || self.attachment_saving(&id) || self.attachment_busy(&id)
            || self.pending.borrow().values().any(|request| matches!(request, Request::Attachment(draft, ..) if draft.conversation_id == id)) { return false; }
        let mut current = self.attachments.borrow().get(&id).cloned();
        let count = current.as_ref().map_or(0, |head| head.files().count());
        let result = if model
            .selected_draft()
            .is_some_and(|draft| draft.value.reply_to.is_some())
        {
            Err("Cancel the reply before attaching files.".to_owned())
        } else if files.is_empty() || count + files.len() > 10 {
            Err("Attach up to 10 files per message batch.".to_owned())
        } else if count == 0 && self.attachments.borrow().len() >= 32 {
            Err("Finish an attachment draft before adding another.".to_owned())
        } else {
            files
                .iter()
                .map(crate::messages::attachments::from_file)
                .collect::<Result<Vec<_>, _>>()
        };
        drop(model);
        match result {
            Ok(files) => {
                for file in files {
                    if let Some(head) = &mut current {
                        head.queued.push(file);
                    } else {
                        current = Some(file);
                    }
                }
                let attachment = current.expect("nonempty validated files");
                let revision = self
                    .attachment_state
                    .borrow()
                    .get(&id)
                    .map_or(0, |state| state.revision);
                self.request(Request::SaveAttachmentQueue(
                    id.clone(),
                    attachment.sources(),
                    revision,
                ));
                self.attachments.borrow_mut().insert(id.clone(), attachment);
                self.attachment_errors.borrow_mut().remove(&id);
                self.model.borrow_mut().notice.clear();
                self.render_attachments();
                self.render_status();
                true
            }
            Err(error) => {
                self.model.borrow_mut().notice = error;
                self.render_status();
                false
            }
        }
    }
    pub(super) fn attachment_busy(&self, id: &ConversationId) -> bool {
        self.attachment_binding.borrow().contains_key(id)
            || self
                .attachment_state
                .borrow()
                .get(id)
                .is_some_and(|saved| saved.pending_operation.is_some())
    }
    pub(super) fn reconcile_attachment_sends(&self) {
        let ready = self
            .attachment_state
            .borrow()
            .values()
            .filter_map(|saved| {
                let operation = saved.pending_operation.as_ref()?;
                let model = self.model.borrow();
                let outcome = &model.outgoing.get(operation)?.outcome;
                if matches!(
                    outcome,
                    OutgoingOutcome::Provider(
                        MessageStatus::Sent | MessageStatus::Delivered | MessageStatus::Displayed
                    )
                ) && model
                    .drafts
                    .get(&saved.conversation_id)
                    .is_some_and(|draft| draft.loaded)
                    && !self.attachment_saving(&saved.conversation_id)
                {
                    Some((
                        saved.conversation_id.clone(),
                        operation.clone(),
                        saved.revision,
                    ))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        for (id, operation, revision) in ready {
            self.request(Request::AttachmentSend(
                id,
                operation,
                String::new(),
                revision,
                true,
                false,
            ));
        }
    }
    pub(super) fn remove_attachment(
        self: &Rc<Self>,
        id: ConversationId,
        index: Option<usize>,
        revision: u64,
    ) {
        if self.attachment_busy(&id) || self.attachment_saving(&id)
            || self.attachment_state.borrow().get(&id).is_none_or(|saved| saved.revision != revision)
            || self.pending.borrow().values().any(|request| matches!(request, Request::Attachment(draft, ..) if draft.conversation_id == id)) { return; }
        let Some(current) = self.attachments.borrow().get(&id).cloned() else {
            return;
        };
        let mut files = current
            .files()
            .cloned()
            .map(|mut file| {
                file.queued.clear();
                file
            })
            .collect::<Vec<_>>();
        if let Some(index) = index {
            if index >= files.len() {
                return;
            }
            files.remove(index);
        } else {
            files.clear();
        }
        let sources = files
            .iter()
            .map(|file| handover_core::AttachmentDraftSource {
                file_url: file.uri.clone(),
                mime: file.attachment.mime.clone(),
            })
            .collect();
        self.request(Request::SaveAttachmentQueue(id.clone(), sources, revision));
        if files.is_empty() {
            self.attachments.borrow_mut().remove(&id);
        } else {
            let mut head = files.remove(0);
            head.queued = files;
            self.attachments.borrow_mut().insert(id, head);
        }
        self.render_attachments();
        self.render_status();
    }
    pub(super) fn render_attachments(self: &Rc<Self>) {
        self.clipboard_files.borrow_mut().retain(|id, files| {
            files.retain(|file| {
                self.attachments.borrow().get(id).is_some_and(|pending| {
                    pending.files().any(|part| {
                        part.attachment
                            .staged_path
                            .as_deref()
                            .map(std::path::Path::new)
                            == Some(file.path())
                    })
                })
            });
            !files.is_empty()
        });
        while let Some(child) = self.attachment_row.first_child() {
            self.attachment_row.remove(&child);
        }
        let model = self.model.borrow();
        let selected = model.selected.clone();
        let attachment = selected
            .as_ref()
            .and_then(|id| self.attachments.borrow().get(id).cloned());
        drop(model);
        let error = selected
            .as_ref()
            .and_then(|id| self.attachment_errors.borrow().get(id).cloned());
        self.attachment_row
            .set_visible(attachment.is_some() || error.is_some());
        if let (Some(id), Some(error)) = (selected.clone(), error) {
            let message = gtk::Label::new(Some(&error));
            message.add_css_class("error");
            message.set_wrap(true);
            message.set_max_width_chars(35);
            message.set_xalign(0.0);
            self.attachment_row.append(&message);
            let reload = gtk::Button::with_label("Reload saved attachment");
            reload.add_css_class("flat");
            reload.set_halign(gtk::Align::Start);
            reload.set_sensitive(!self.attachment_saving(&id) && !self.attachment_loading(&id));
            let weak = Rc::downgrade(self);
            reload.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.attachments.borrow_mut().remove(&id);
                    this.attachment_binding.borrow_mut().remove(&id);
                    this.request(Request::AttachmentDraft(id.clone()));
                }
            });
            self.attachment_row.append(&reload);
        }
        if let (Some(id), Some(pending)) = (selected, attachment) {
            let state = self.attachment_state.borrow().get(&id).cloned();
            let revision = state.as_ref().map_or(0, |saved| saved.revision);
            let saving = self.attachment_saving(&id);
            let sending = self.pending.borrow().values().any(|request| matches!(request, Request::Attachment(draft, ..) if draft.conversation_id == id));
            let busy = self.attachment_busy(&id);
            let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let count = pending.files().count();
            let label = gtk::Label::new(Some(&format!(
                "{count} {}",
                if count == 1 {
                    "attachment"
                } else {
                    "attachments"
                }
            )));
            label.set_hexpand(true);
            label.set_xalign(0.0);
            header.append(&label);
            let clear = gtk::Button::with_label("Clear all");
            clear.add_css_class("flat");
            clear.add_css_class("attachment-clear");
            clear.set_tooltip_text(Some("Clear all attachments"));
            clear.set_sensitive(!saving && !sending && !busy);
            let weak = Rc::downgrade(self);
            let target = id.clone();
            clear.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.remove_attachment(target.clone(), None, revision);
                }
            });
            header.append(&clear);
            self.attachment_row.append(&header);
            let files = pending
                .files()
                .map(|file| file.attachment.clone())
                .collect::<Vec<_>>();
            let weak = Rc::downgrade(self);
            let target = id.clone();
            let grid = crate::messages::attachment_tiles::selection(
                &files,
                &self.media,
                &self.window,
                !saving && !sending && !busy,
                move |index| {
                    if let Some(this) = weak.upgrade() {
                        this.remove_attachment(target.clone(), Some(index), revision);
                    }
                },
            );
            self.attachment_row.append(&grid);
            let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let local = self.attachment_binding.borrow().get(&id).cloned();
            let operation_id = state
                .as_ref()
                .and_then(|state| state.pending_operation.clone())
                .or_else(|| local.map(|(operation, _)| operation));
            let outcome = operation_id.as_ref().and_then(|operation| {
                self.model
                    .borrow()
                    .outgoing
                    .get(operation)
                    .map(|operation| operation.outcome.clone())
            });
            let unresolved = matches!(
                outcome,
                Some(
                    OutgoingOutcome::Submitting
                        | OutgoingOutcome::Provider(MessageStatus::Accepted)
                )
            );
            let failed = matches!(
                outcome,
                Some(
                    OutgoingOutcome::Rejected | OutgoingOutcome::Provider(MessageStatus::Failed(_))
                )
            );
            let review = busy
                && (!unresolved
                    && !matches!(
                        outcome,
                        Some(OutgoingOutcome::Provider(
                            MessageStatus::Sent
                                | MessageStatus::Delivered
                                | MessageStatus::Displayed
                        ))
                    ));
            let text = if sending {
                "Preparing message…"
            } else if saving {
                "Saving…"
            } else if let Some(OutgoingOutcome::Provider(MessageStatus::Failed(reason))) = outcome {
                crate::messages::model::failure_label(reason)
            } else if failed {
                "Couldn't send. Your files and caption are kept."
            } else if review && outcome.is_none() {
                "Send status unavailable. Check the conversation before sending again."
            } else if review {
                "Send outcome unknown. Check the conversation before sending again."
            } else if busy {
                "Waiting for send confirmation…"
            } else if self.unsaved_attachment(&id) {
                "Changes haven't been saved."
            } else {
                "Add a caption or more files below."
            };
            if sending || saving || unresolved {
                let spinner = gtk::Spinner::new();
                spinner.start();
                footer.append(&spinner);
            }
            let status = gtk::Label::new(Some(text));
            status.add_css_class("attachment-state");
            if let Some(OutgoingOutcome::Provider(MessageStatus::Failed(reason))) = outcome {
                status.set_tooltip_text(Some(crate::messages::model::failure_detail(reason)));
            }
            status.add_css_class("dim-label");
            status.set_xalign(0.0);
            status.set_wrap(true);
            status.set_hexpand(true);
            footer.append(&status);
            if review
                && !saving
                && let Some(operation) = operation_id
            {
                let edit = gtk::Button::with_label("Keep editing");
                edit.set_sensitive(self.model.borrow().connected);
                let weak = Rc::downgrade(self);
                let target = id.clone();
                edit.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.request(Request::AttachmentSend(
                            target.clone(),
                            operation.clone(),
                            String::new(),
                            revision,
                            true,
                            false,
                        ));
                        this.render_attachments();
                        this.render_status();
                    }
                });
                footer.append(&edit);
            }
            if failed
                && !saving
                && let Some(operation) = state
                    .as_ref()
                    .and_then(|state| state.pending_operation.clone())
            {
                let retry = gtk::Button::with_label("Retry");
                retry.add_css_class("retry-attachment-send");
                retry.set_sensitive(self.model.borrow().connected);
                let weak = Rc::downgrade(self);
                let target = id.clone();
                retry.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.request(Request::AttachmentSend(
                            target.clone(),
                            operation.clone(),
                            String::new(),
                            revision,
                            true,
                            true,
                        ));
                        this.render_attachments();
                    }
                });
                footer.append(&retry);
            }
            if self.unsaved_attachment(&id) && !saving && !busy {
                let retry = gtk::Button::with_label("Retry saving attachment");
                let weak = Rc::downgrade(self);
                let target = id.clone();
                let sources = pending.sources();
                retry.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.request(Request::SaveAttachmentQueue(
                            target.clone(),
                            sources.clone(),
                            revision,
                        ));
                        this.render_attachments();
                        this.render_status();
                    }
                });
                footer.append(&retry);
            }
            self.attachment_row.append(&footer);
            self.media.schedule(&self.window);
        }
    }
    pub(super) fn unsaved_dialog(self: &Rc<Self>) {
        self.closing.set(false);
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Keep your unsent changes?"),
            Some(
                "Keep editing, or close and discard changes that were not saved to Handover. Saved drafts and attachments remain available when you return.",
            ),
        );
        dialog.add_responses(&[
            ("keep", "Keep editing"),
            ("discard", "Discard unsaved changes"),
        ]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("keep");
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if response == "discard"
                && let Some(this) = weak.upgrade()
            {
                this.window.destroy();
            }
        });
        dialog.present();
    }
    pub(super) fn connect_account(self: &Rc<Self>) {
        crate::messages::setup::present(&self.window);
    }
    pub(super) fn about(&self) {
        let dialog=adw::AboutWindow::builder().transient_for(&self.window).application_name("Handover Messages").version(env!("CARGO_PKG_VERSION"))
        .developer_name("Handover contributors").license_type(gtk::License::MitX11).comments("Your phone messages on Linux. Search saved history and keep your drafts across restarts.").build();
        dialog.present();
    }
}
