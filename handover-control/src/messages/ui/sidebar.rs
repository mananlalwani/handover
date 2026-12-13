use super::*;

impl Window {
    pub(super) fn warm_previews(&self) {
        if !self.model.borrow().connected {
            return;
        }
        if self
            .pending
            .borrow()
            .values()
            .any(|request| matches!(request, Request::Previews(_)))
        {
            return;
        }
        let ids = {
            let model = self.model.borrow();
            let mut conversations = model.conversations.iter().collect::<Vec<_>>();
            conversations
                .sort_by_key(|conversation| std::cmp::Reverse(conversation.last_activity_at));
            let eligible = conversations.into_iter().take(512).collect::<Vec<_>>();
            self.previewed
                .borrow_mut()
                .retain(|id| eligible.iter().any(|conversation| &conversation.id == id));
            eligible
                .into_iter()
                .filter(|conversation| {
                    !self.previewed.borrow().contains(&conversation.id)
                        && !model.previews.contains_key(&conversation.id)
                })
                .take(20)
                .map(|conversation| conversation.id.clone())
                .collect::<Vec<_>>()
        };
        if !ids.is_empty() && self.request(Request::Previews(ids.clone())) {
            self.previewed.borrow_mut().extend(ids);
        }
    }

    pub(super) fn conversation_label(&self, model: &Model, id: &ConversationId) -> String {
        if let Some(conversation) = model
            .conversations
            .iter()
            .find(|conversation| &conversation.id == id)
            && conversation
                .title
                .as_deref()
                .is_none_or(|title| title.trim().is_empty())
        {
            let names = conversation
                .participants
                .iter()
                .filter(|participant| !participant.is_self)
                .map(|participant| self.photos.borrow().label(participant))
                .collect::<Vec<_>>()
                .join(", ");
            if !names.is_empty() {
                return names;
            }
        }
        model.label(id)
    }

    pub(super) fn send_draft_preview(&self, model: &Model, id: &ConversationId) -> Option<String> {
        let draft = model.drafts.get(id);
        let operation = draft
            .and_then(|draft| draft.value.pending_operation.clone())
            .or_else(|| {
                self.attachment_state
                    .borrow()
                    .get(id)
                    .and_then(|draft| draft.pending_operation.clone())
            });
        let prefix = operation
            .as_deref()
            .map(|operation| model.send_preview(operation));
        if let Some(text) = draft
            .map(|draft| &draft.value.text)
            .filter(|text| !text.is_empty())
        {
            Some(format!("{} · {text}", prefix.unwrap_or("Draft")))
        } else if self.attachments.borrow().contains_key(id) {
            Some(
                prefix
                    .map(|prefix| format!("{prefix} · Attachments"))
                    .unwrap_or_else(|| "Attachment draft".into()),
            )
        } else {
            None
        }
    }

    pub(super) fn schedule_sidebar(self: &Rc<Self>) {
        if self.sidebar_timer.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        *self.sidebar_timer.borrow_mut() = Some(glib::timeout_add_local_once(
            std::time::Duration::from_millis(16),
            move || {
                if let Some(this) = weak.upgrade() {
                    this.sidebar_timer.borrow_mut().take();
                    this.render_sidebar();
                }
            },
        ));
    }

    fn sync_account_dropdown(&self, model: &Model) {
        let mut labels = vec!["All accounts".to_string()];
        labels.extend(model.accounts.iter().map(|account| {
            format!(
                "{}{}",
                account.label,
                if account.connected && account.authenticated {
                    ""
                } else {
                    " · offline"
                }
            )
        }));
        let model_changed = self
            .accounts
            .model()
            .and_then(|existing| existing.downcast::<gtk::StringList>().ok())
            .is_none_or(|existing| {
                existing.n_items() as usize != labels.len()
                    || labels.iter().enumerate().any(|(index, label)| {
                        existing.string(index as u32).as_deref() != Some(label.as_str())
                    })
            });
        if model_changed {
            let strings =
                gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
            self.accounts.set_model(Some(&strings));
        }
        let desired_account = self
            .filter
            .borrow()
            .as_ref()
            .and_then(|id| model.accounts.iter().position(|a| &a.id == id))
            .map_or(0, |index| index as u32 + 1);
        if self.accounts.selected() != desired_account {
            self.accounts.set_selected(desired_account);
        }
    }

    fn conversation_preview_text(&self, model: &Model, conversation: &Conversation) -> String {
        self.send_draft_preview(model, &conversation.id)
            .unwrap_or_else(|| {
                if self.attachments.borrow().contains_key(&conversation.id) {
                    "Attachment draft".into()
                } else if model.drafted.contains(&conversation.id) {
                    "Draft saved".into()
                } else if let Some(message) =
                    model.previews.get(&conversation.id).filter(|message| {
                        conversation
                            .latest_message_id
                            .as_ref()
                            .is_none_or(|latest| latest == &message.id)
                    })
                {
                    if message.deleted {
                        "Message deleted".into()
                    } else {
                        let text = message
                            .text
                            .clone()
                            .filter(|text| !text.is_empty())
                            .unwrap_or_else(|| {
                                if message.attachments.is_empty() {
                                    "Message".into()
                                } else {
                                    "Attachment".into()
                                }
                            });
                        if message.sender.is_self {
                            format!("You: {text}")
                        } else {
                            text
                        }
                    }
                } else {
                    match conversation.transport {
                        TransportKind::Rcs => "RCS conversation",
                        TransportKind::Sms => "SMS conversation",
                        TransportKind::Mms => "MMS conversation",
                        _ => "Conversation",
                    }
                    .into()
                }
            })
    }

    fn set_sidebar_placeholder(&self, model: &Model, query_empty: bool) {
        let placeholder = gtk::Box::new(gtk::Orientation::Vertical, 10);
        placeholder.set_margin_top(36);
        placeholder.set_margin_start(24);
        placeholder.set_margin_end(24);
        let icon = gtk::Image::from_icon_name(if query_empty {
            "chat-message-new-symbolic"
        } else {
            "edit-find-symbolic"
        });
        icon.set_pixel_size(32);
        icon.add_css_class("dim-label");
        placeholder.append(&icon);
        let title = gtk::Label::new(Some(if model.accounts.is_empty() {
            "No messaging accounts"
        } else if query_empty {
            "No conversations yet"
        } else {
            "No saved matches"
        }));
        title.add_css_class("heading");
        title.set_wrap(true);
        placeholder.append(&title);
        let description = gtk::Label::new(Some(if model.accounts.is_empty() {
            "Connect an account from the menu to get started."
        } else {
            "Only history saved on this computer is searched."
        }));
        description.set_wrap(true);
        description.set_justify(gtk::Justification::Center);
        description.add_css_class("dim-label");
        description.add_css_class("caption");
        placeholder.append(&description);
        self.list.set_placeholder(Some(&placeholder));
    }

    pub(super) fn render_sidebar(&self) {
        if let Some(timer) = self.sidebar_timer.borrow_mut().take() {
            timer.remove();
        }
        self.updating.set(true);
        let selected = self
            .list
            .selected_row()
            .and_then(|row| self.rows.borrow().get(row.index() as usize).cloned());
        let model = self.model.borrow();
        self.sync_account_dropdown(&model);
        self.sidebar_previews.borrow_mut().clear();
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let mut rows = Vec::new();
        let query = model.query.to_lowercase();
        let terms = search::SearchTerms::new(&model.query);
        let mut conversations = model
            .conversations
            .iter()
            .filter(|c| {
                self.filter
                    .borrow()
                    .as_ref()
                    .is_none_or(|id| &c.id.account_id == id)
            })
            .collect::<Vec<_>>();
        conversations.retain(|conversation| {
            if !query.is_empty() {
                return true;
            }
            let settings = model.settings.get(&conversation.id);
            let archived = settings.is_some_and(|setting| setting.archived);
            match self.chat_filter.selected() {
                0 => !archived,
                1 => model.unread_marker(&conversation.id),
                2 => archived,
                _ => true,
            }
        });
        conversations.sort_by_key(|c| {
            (
                std::cmp::Reverse(
                    model
                        .settings
                        .get(&c.id)
                        .is_some_and(|settings| settings.pinned),
                ),
                std::cmp::Reverse(c.last_activity_at),
            )
        });
        let mut conversation_heading = false;
        let mut conversation_matches = 0;
        for conversation in conversations {
            if !query.is_empty() {
                if conversation_matches >= 50 {
                    break;
                }
                if !self.conversation_matches(conversation, &terms) {
                    continue;
                }
            }
            let title = self.conversation_label(&model, &conversation.id);
            if !query.is_empty() && !conversation_heading {
                self.sidebar_heading("Conversations");
                rows.push(SidebarItem::Heading);
                conversation_heading = true;
            }
            conversation_matches += 1;
            let preview = self.conversation_preview_text(&model, conversation);
            let label = self.add_row(
                &title,
                &preview,
                model.unread_marker(&conversation.id),
                conversation.last_activity_at,
                conversation.kind == ConversationKind::Group,
                self.photos.borrow().conversation_photos(conversation),
            );
            if let Some(settings) = model.settings.get(&conversation.id)
                && let Some(text) = label.parent().and_downcast::<gtk::Box>()
                && let Some(top) = text.first_child().and_downcast::<gtk::Box>()
            {
                for (enabled, icon, description) in [
                    (
                        settings.pinned,
                        "starred-symbolic",
                        "Pinned on this computer",
                    ),
                    (
                        settings.muted,
                        "notifications-disabled-symbolic",
                        "Handover desktop message alerts muted",
                    ),
                ] {
                    if enabled {
                        let icon = gtk::Image::from_icon_name(icon);
                        icon.set_tooltip_text(Some(description));
                        icon.add_css_class("dim-label");
                        top.append(&icon);
                    }
                }
            }
            self.sidebar_previews.borrow_mut().push(SidebarPreview {
                conversation: conversation.id.clone(),
                label: label.downgrade(),
                text: preview.replace(['\n', '\t'], " "),
            });
            rows.push(SidebarItem::Chat((conversation.id.clone(), None)));
        }
        if !query.is_empty() {
            let contacts = self.matching_contacts(&model.contacts, &terms);
            if !contacts.is_empty() {
                self.sidebar_heading("Contacts · address book");
                rows.push(SidebarItem::Heading);
            }
            for contact in contacts {
                let address = contact
                    .phones
                    .first()
                    .or_else(|| contact.emails.first())
                    .cloned();
                let participant = Participant {
                    local_id: contact.local_id.clone(),
                    display_name: Some(contact.display_name.clone()),
                    address: address.clone(),
                    is_self: false,
                };
                self.add_row(
                    &contact.display_name,
                    address.as_deref().unwrap_or("Contact details"),
                    false,
                    None,
                    false,
                    self.photos
                        .borrow()
                        .participant(&participant)
                        .into_iter()
                        .collect(),
                );
                rows.push(SidebarItem::Contact(contact));
            }
            if !model.hits.is_empty() {
                self.sidebar_heading("Saved messages");
                rows.push(SidebarItem::Heading);
            }
        }
        for hit in &model.hits {
            self.add_row(
                &self.conversation_label(&model, &hit.message_id.conversation_id),
                &hit.snippet,
                false,
                hit.sent_at,
                false,
                self.photos
                    .borrow()
                    .participant(&hit.sender)
                    .into_iter()
                    .collect(),
            );
            rows.push(SidebarItem::Chat((
                hit.message_id.conversation_id.clone(),
                Some(hit.message_id.clone()),
            )));
        }
        if rows.is_empty() {
            self.set_sidebar_placeholder(&model, query.is_empty());
        }
        let selected = selected.or_else(|| {
            model
                .selected
                .clone()
                .map(|id| SidebarItem::Chat((id, model.anchor.clone())))
        });
        let index = selected.and_then(|target| rows.iter().position(|row| row == &target));
        *self.rows.borrow_mut() = rows;
        if let Some(index) = index
            && let Some(row) = self.list.row_at_index(index as i32)
        {
            self.list.select_row(Some(&row));
        }
        self.previous_results.set_visible(!query.is_empty());
        self.next_results.set_visible(!query.is_empty());
        self.previous_results
            .set_sensitive(model.connected && model.offset > 0);
        self.next_results
            .set_sensitive(model.connected && model.more);
        self.updating.set(false);
        self.media.schedule(&self.window);
        self.render_typing();
    }
    pub(super) fn add_row(
        &self,
        title: &str,
        subtitle: &str,
        unread: bool,
        time: Option<i64>,
        group: bool,
        photos: Vec<std::sync::Arc<str>>,
    ) -> gtk::Label {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let avatar = adw::Avatar::new(40, Some(title), true);
        style_avatar(&avatar, title, group);
        self.media.avatar_photos(&avatar, photos);
        row.append(&avatar);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
        text.set_hexpand(true);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let heading = gtk::Label::new(Some(title));
        heading.set_xalign(0.0);
        heading.set_hexpand(true);
        heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
        heading.add_css_class("conversation-name");
        top.append(&heading);
        let date = gtk::Label::new(Some(&sidebar_time(time)));
        date.add_css_class("conversation-time");
        top.append(&date);
        text.append(&top);
        let detail = gtk::Label::new(Some(&subtitle.replace(['\n', '\t'], " ")));
        detail.set_xalign(0.0);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        detail.set_wrap(true);
        detail.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        detail.set_lines(2);
        detail.set_max_width_chars(28);
        detail.add_css_class("conversation-preview");
        text.append(&detail);
        row.append(&text);
        if unread {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("unread-dot");
            dot.set_valign(gtk::Align::Center);
            row.append(&dot);
        }
        self.list.append(&row);
        detail
    }
    pub(super) fn render_editor(&self) {
        self.updating.set(true);
        let model = self.model.borrow();
        let submitting = self.pending.borrow().values().any(|request| matches!(request, Request::Send(draft) if Some(&draft.conversation_id) == model.selected.as_ref()));
        let text = model
            .selected_draft()
            .filter(|draft| draft.value.pending_operation.is_none() && !submitting)
            .map_or("", |draft| draft.value.text.as_str());
        let buffer = self.compose.buffer();
        if buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .as_str()
            != text
        {
            buffer.set_text(text);
        }
        let quote = model
            .selected_draft()
            .filter(|draft| draft.value.pending_operation.is_none())
            .and_then(|draft| draft.value.reply_to.as_ref());
        self.reply.set_label(
            &quote
                .map(|id| self.quote_label(&model, id))
                .unwrap_or_default(),
        );
        self.updating.set(false);
        if self.reply_focus.borrow().as_ref() == model.selected.as_ref()
            && model.selected_draft().is_some_and(|draft| draft.loaded)
        {
            self.reply_focus.borrow_mut().take();
            self.compose.grab_focus();
        }
    }
    pub(super) fn render_typing(&self) {
        let model = self.model.borrow();
        let typing = model.typing_label();
        self.typing_indicator
            .set_label(if typing.is_some() { "Typing…" } else { "" });
        self.typing_indicator.set_visible(typing.is_some());
        self.typing_indicator.set_tooltip_text(typing.as_deref());
        self.composer_typing
            .set_label(typing.as_deref().unwrap_or(""));
        self.composer_typing.set_tooltip_text(typing.as_deref());
        self.subtitle.set_visible(typing.is_none());
        self.typing_indicator
            .update_property(&[gtk::accessible::Property::Label(
                typing.as_deref().unwrap_or(""),
            )]);
        // Update previews in place so typing cannot rebuild the list or disturb
        // its selection, scroll position, contact images, or media playback.
        for preview in self.sidebar_previews.borrow().iter() {
            if let Some(label) = preview.label.upgrade() {
                if let Some(typing) = model.typing_label_for(&preview.conversation) {
                    label.set_label("Typing…");
                    label.set_tooltip_text(Some(&typing));
                    label.update_property(&[gtk::accessible::Property::Label(&typing)]);
                    label.add_css_class("typing-preview");
                } else {
                    label.set_label(&preview.text);
                    label.set_tooltip_text(None);
                    label.update_property(&[gtk::accessible::Property::Label(&preview.text)]);
                    label.remove_css_class("typing-preview");
                }
            }
        }
    }
    fn render_conversation_details(
        &self,
        model: &Model,
        title: &str,
        conversation: Option<&Conversation>,
        account: Option<&MessagingAccount>,
    ) {
        let detail = gtk::Box::new(gtk::Orientation::Vertical, 10);
        detail.set_margin_top(16);
        detail.set_margin_bottom(16);
        detail.set_margin_start(16);
        detail.set_margin_end(16);
        let detail_title = gtk::Label::new(Some(title));
        detail_title.add_css_class("heading");
        detail_title.set_wrap(true);
        detail_title.set_max_width_chars(28);
        detail.append(&detail_title);
        if let Some(conversation) = conversation {
            for participant in conversation
                .participants
                .iter()
                .filter(|participant| !participant.is_self)
                .take(32)
            {
                let name = self.photos.borrow().label(participant);
                let label = gtk::Label::new(Some(&name));
                label.set_xalign(0.0);
                label.set_wrap(true);
                label.set_max_width_chars(30);
                detail.append(&label);
                if let Some(address) = participant
                    .address
                    .as_deref()
                    .filter(|address| *address != name)
                {
                    let label = gtk::Label::new(Some(address));
                    label.add_css_class("dim-label");
                    label.set_xalign(0.0);
                    label.set_selectable(true);
                    detail.append(&label);
                }
            }
        }
        if let Some(account) = account {
            let label = gtk::Label::new(Some(&account.label));
            label.add_css_class("caption");
            label.add_css_class("dim-label");
            detail.append(&label);
        }
        if let Some(parent) = self.organization_box.parent().and_downcast::<gtk::Box>() {
            parent.remove(&self.organization_box);
        }
        if let Some(parent) = self
            .delete_conversation_button
            .parent()
            .and_downcast::<gtk::Box>()
        {
            parent.remove(&self.delete_conversation_button);
        }
        detail.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        detail.append(&self.organization_box);
        let can_delete_conversation = model.can(MessagingCapability::ConversationDelete);
        self.delete_conversation_button
            .set_visible(can_delete_conversation);
        self.delete_conversation_button.set_sensitive(
            can_delete_conversation
                && !self
                    .pending
                    .borrow()
                    .values()
                    .any(|request| matches!(request, Request::DeleteConversation(target) if Some(target) == model.selected.as_ref())),
        );
        if can_delete_conversation {
            detail.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            detail.append(&self.delete_conversation_button);
        }
        self.details.set_child(Some(&detail));
        self.render_organization();
    }

    fn render_composer_status(&self, model: &Model) {
        let pending = self.pending.borrow().values().any(|request| match request {
            Request::Send(draft) => Some(&draft.conversation_id) == model.selected.as_ref(),
            Request::Attachment(draft, ..) => {
                Some(&draft.conversation_id) == model.selected.as_ref()
            }
            _ => false,
        });
        let draft = model.selected_draft();
        let attachment_busy = model
            .selected
            .as_ref()
            .is_some_and(|id| self.attachment_busy(id));
        let editable = draft.is_some_and(|draft| draft.loaded);
        self.compose.set_sensitive(editable);
        let text_busy = draft.is_some_and(|draft| draft.value.pending_operation.is_some());
        let can_edit_text = !pending && !attachment_busy && !text_busy;
        self.compose.set_editable(can_edit_text);
        self.emoji_button.set_sensitive(editable && can_edit_text);
        self.placeholder.set_visible(draft.is_none_or(|draft| {
            draft.value.text.is_empty() || draft.value.pending_operation.is_some()
        }));
        self.reply_row.set_visible(draft.is_some_and(|draft| {
            draft.value.reply_to.is_some() && draft.value.pending_operation.is_none()
        }));
        let has_attachment = model
            .selected
            .as_ref()
            .is_some_and(|id| self.attachments.borrow().contains_key(id));
        self.media_button.set_sensitive(model.selected.is_some());
        self.send.set_sensitive(
            (if has_attachment {
                model.can(MessagingCapability::Media)
            } else {
                model.can(MessagingCapability::Text)
            }) && !pending
                && !attachment_busy
                && !self.paste_pending.get()
                && model.selected.as_ref().is_some_and(|id| {
                    self.attachment_state.borrow().contains_key(id)
                        && !self.attachment_loading(id)
                        && !self.attachment_saving(id)
                        && !self.unsaved_attachment(id)
                        && !self.attachment_errors.borrow().contains_key(id)
                })
                && draft.is_some_and(|draft| {
                    (has_attachment || !draft.value.text.trim().is_empty())
                        && (!has_attachment || draft.value.reply_to.is_none())
                        && !draft.conflict
                        && !draft.saving
                        && draft.value.pending_operation.is_none()
                        && validate_message_draft(&draft.value).is_ok()
                        && (draft.value.reply_to.is_none()
                            || model.can(MessagingCapability::Replies))
                }),
        );
        let can_attach = model.can(MessagingCapability::Media)
            && !pending
            && !attachment_busy
            && !text_busy
            && model.selected.as_ref().is_none_or(|id| {
                self.attachments
                    .borrow()
                    .get(id)
                    .is_none_or(|head| head.files().count() < 10)
            })
            && model.selected.as_ref().is_some_and(|id| {
                self.attachment_state.borrow().contains_key(id)
                    && !self.attachment_loading(id)
                    && !self.attachment_saving(id)
            });
        self.attach.set_sensitive(can_attach);
        self.record_voice
            .set_sensitive(can_attach || self.voice_recorder.borrow().is_recording());
        self.render_history_status();
        self.render_context_bar();
        self.reload
            .set_visible(draft.is_some_and(|draft| !draft.error.is_empty()));
        self.reload
            .set_sensitive(model.connected && !draft.is_some_and(|draft| draft.saving));
        self.draft_status.set_label(
            &draft
                .map(|draft| {
                    if !draft.error.is_empty() {
                        draft.error.clone()
                    } else if !model.connected && draft.dirty {
                        "Draft stays in this window until Handover reconnects".into()
                    } else if draft.saving {
                        "Saving draft…".into()
                    } else if draft.dirty {
                        "Draft not saved yet".into()
                    } else if model.persistent {
                        String::new()
                    } else {
                        "Draft held for this daemon session · Enter to send".into()
                    }
                })
                .unwrap_or_default(),
        );
        self.draft_status
            .set_visible(!self.draft_status.text().is_empty());
        let send_notice = model
            .selected
            .as_ref()
            .and_then(|id| model.send_notices.get(id));
        let sent = model
            .selected
            .as_ref()
            .and_then(|id| model.last_sent.get(id));
        let reaction_error = self.reaction_error.borrow();
        let reaction_notice = reaction_error
            .as_ref()
            .filter(|(id, _)| Some(&id.conversation_id) == model.selected.as_ref());
        let status = if self.paste_pending.get() {
            "Preparing pasted attachment…".to_owned()
        } else if let Some((_, notice)) = reaction_notice {
            notice.clone()
        } else if let Some(notice) = send_notice {
            notice.clone()
        } else if !model.notice.is_empty() {
            model.notice.clone()
        } else if draft.is_some_and(|draft| draft.value.pending_operation.is_some()) {
            String::new()
        } else if let Some(sent) = sent {
            model
                .outgoing
                .get(sent)
                .map(|operation| outcome_label(&operation.outcome).to_owned())
                .unwrap_or_else(|| "Accepted; delivery is not confirmed".into())
        } else {
            model
                .outcome()
                .map(|outcome| format!("Latest outgoing message: {}", outcome_label(outcome)))
                .unwrap_or_default()
        };
        self.status.set_label(&status);
        self.status.set_visible(
            !status.is_empty()
                && status != "Viewing saved message context"
                && status != "Loading messages…",
        );
    }

    pub(super) fn render_status(&self) {
        {
            let model = self.model.borrow();
            for preview in self.sidebar_previews.borrow_mut().iter_mut() {
                if let Some(text) = self.send_draft_preview(&model, &preview.conversation) {
                    preview.text = text;
                }
            }
        }
        self.render_typing();
        let model = self.model.borrow();
        if let Some(action) = self
            .window
            .lookup_action("reconnect")
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(
                model.connected
                    && !model.accounts.is_empty()
                    && !self
                        .pending
                        .borrow()
                        .values()
                        .any(|request| matches!(request, Request::Sync(_))),
            );
        }
        self.new_conversation.set_sensitive(
            model.connected
                && model
                    .accounts
                    .iter()
                    .any(|account| account.connected && account.authenticated),
        );
        self.banner.set_revealed(!model.connected);
        self.stack
            .set_visible_child_name(if model.selected.is_some() {
                "thread"
            } else {
                "empty"
            });
        let title = model
            .selected
            .as_ref()
            .map(|id| self.conversation_label(&model, id))
            .unwrap_or_else(|| "Messages".into());
        self.title.set_label(&title);
        let unread = model
            .conversations
            .iter()
            .filter(|conversation| model.unread_marker(&conversation.id))
            .count();
        self.window.set_title(Some(&if unread == 0 {
            "Handover Messages".into()
        } else {
            format!("Handover Messages · {unread} unread conversations")
        }));
        let conversation = model.selected.as_ref().and_then(|id| {
            model
                .conversations
                .iter()
                .find(|conversation| &conversation.id == id)
        });
        style_avatar(
            &self.avatar,
            &title,
            conversation.is_some_and(|conversation| conversation.kind == ConversationKind::Group),
        );
        self.avatar.set_visible(model.selected.is_some());
        let photos = conversation
            .map(|conversation| self.photos.borrow().conversation_photos(conversation))
            .unwrap_or_default();
        self.media.avatar_photos(&self.avatar, photos);
        self.media.schedule(&self.window);
        let account = model.selected.as_ref().and_then(|id| {
            model
                .accounts
                .iter()
                .find(|account| account.id == id.account_id)
        });
        let connected = model.connected
            && account.is_some_and(|account| account.connected && account.authenticated);
        let transport = conversation
            .map(|conversation| match conversation.transport {
                TransportKind::Rcs => "RCS",
                TransportKind::Sms => "SMS",
                TransportKind::Mms => "MMS",
                _ => "Messages",
            })
            .unwrap_or("");
        self.subtitle.set_label(if connected {
            transport
        } else if model.selected.is_some() {
            "Offline"
        } else {
            ""
        });
        self.connection_status.set_visible(model.selected.is_some());
        self.connection_status
            .remove_css_class(if connected { "offline" } else { "connected" });
        self.connection_status
            .add_css_class(if connected { "connected" } else { "offline" });
        self.connection_status.set_tooltip_text(Some(if connected {
            "Account connected"
        } else {
            "Account offline. You can still write a draft."
        }));
        self.render_conversation_details(&model, &title, conversation, account);
        self.render_composer_status(&model);
    }
    pub(super) fn render_history_status(&self) {
        self.unread_button
            .set_visible(self.unread_visit.borrow().as_ref().is_some_and(|visit| {
                self.model.borrow().selected.as_ref() == Some(&visit.boundary.conversation_id)
            }));
        self.unread_button
            .set_sensitive(self.model.borrow().connected && !self.loading_latest.get());
        let model = self.model.borrow();
        let fetching = self.pending.borrow().iter().any(|(id, request)| {
            self.history_epochs.borrow().get(id) == Some(&self.history_epoch.get())
                && match request {
                    Request::History(id, _) => Some(id) == model.selected.as_ref(),
                    Request::Context(anchor) => model.anchor.as_ref() == Some(anchor),
                    Request::UnreadContext(anchor) => {
                        model.selected.as_ref() == Some(&anchor.conversation_id)
                    }
                    _ => false,
                }
        });
        let history_error = self.history_error.borrow();
        self.history_indicator
            .set_visible(fetching || history_error.is_some());
        self.history_indicator
            .set_can_target(history_error.is_some());
        self.history_spinner.set_visible(fetching);
        self.history_spinner.set_spinning(fetching);
        self.history_label
            .set_label(
                history_error
                    .as_deref()
                    .unwrap_or(if model.messages.is_empty() {
                        "Loading messages…"
                    } else {
                        "Loading earlier messages…"
                    }),
            );
        self.history_retry.set_visible(history_error.is_some());
        self.history_retry
            .set_sensitive(model.connected && !fetching);
        let adjustment = self.scroll.vadjustment();
        let count = model.new_messages.len();
        self.latest.set_label(&if model.new_messages_overflow {
            "New messages ↓".into()
        } else if count == 1 {
            "1 new message ↓".into()
        } else if count > 1 {
            format!("{count} new messages ↓")
        } else {
            "Latest messages ↓".into()
        });
        self.latest.set_visible(
            model.selected.is_some()
                && (model.anchor.is_some()
                    || !model.new_messages.is_empty()
                    || model.newer_gap
                    || adjustment.upper() - adjustment.page_size() - adjustment.value() > 160.0),
        );
    }
    pub(super) fn follow_tail(&self) {
        if self.model.borrow().anchor.is_some()
            || self
                .unread_visit
                .borrow()
                .as_ref()
                .is_some_and(|visit| visit.jump)
        {
            return;
        }
        let adjustment = self.scroll.vadjustment();
        let at_tail = adjustment.value() + adjustment.page_size() >= adjustment.upper() - 2.0;
        let mut model = self.model.borrow_mut();
        if at_tail && !model.newer_gap {
            model.browsing_older = false;
            model.clear_new_messages();
        } else if !at_tail {
            model.browsing_older = true;
        }
    }
}
