use super::*;

impl Window {
    pub(super) fn event(self: &Rc<Self>, event: Event) {
        match event {
            Event::Connected(accounts, conversations, typing, read) => {
                self.last_read.borrow_mut().take();
                self.recent_threads.borrow_mut().clear();
                {
                    let mut model = self.model.borrow_mut();
                    model.connected = true;
                    model.settings_loaded = false;
                    model.settings.clear();
                    model.accounts = accounts;
                    model.conversations = conversations;
                    model.reset_typing(typing);
                    model.reset_read(read);
                    model.statuses.clear();
                    model.outgoing.clear();
                    model.previews.clear();
                    self.previewed.borrow_mut().clear();
                    for draft in model.drafts.values_mut() {
                        draft.loaded = false;
                        draft.saving = false;
                    }
                }
                self.request(Request::Settings);
                self.request(Request::Workspace);
                self.request(Request::Contacts);
                self.render_sidebar();
                if let Some((id, anchor)) = self.pending_open.borrow_mut().take() {
                    self.open(id, anchor);
                } else {
                    let target = {
                        let model = self.model.borrow();
                        model
                            .selected
                            .clone()
                            .map(|id| (id, model.scroll_anchor.clone()))
                    };
                    if let Some((id, anchor)) = target {
                        self.open(id, anchor);
                    }
                }
            }
            Event::Disconnected => {
                self.recent_threads.borrow_mut().clear();
                let mut model = self.model.borrow_mut();
                model.connected = false;
                model.typing.clear();
                model.notice = "Handover disconnected. Submitted sends are never retried.".into();
            }
            Event::State(payload) => {
                if let ServerPayload::ConversationSettingsUpdated { settings } = payload.as_ref() {
                    self.model.borrow_mut().apply_settings(settings.clone());
                    self.schedule_sidebar();
                    self.render_organization();
                    self.render_status();
                    return;
                }
                if matches!(
                    payload.as_ref(),
                    ServerPayload::AccountAdded { .. } | ServerPayload::Snapshot { .. }
                ) {
                    if self
                        .pending
                        .borrow()
                        .values()
                        .any(|request| matches!(request, Request::Settings))
                    {
                        self.settings_again.set(true);
                    } else {
                        self.request(Request::Settings);
                    }
                }
                match payload.as_ref() {
                    ServerPayload::MessageAdded { message }
                    | ServerPayload::MessageUpdated { message } => {
                        self.cached_messages.borrow_mut().remove(&message.id);
                    }
                    ServerPayload::MessageRemoved { message_id } => {
                        self.cached_messages.borrow_mut().remove(message_id);
                    }
                    _ => {}
                }
                self.recent_threads
                    .borrow_mut()
                    .retain(|thread| match payload.as_ref() {
                        ServerPayload::Snapshot { .. } => false,
                        ServerPayload::AccountRemoved { account_id } => {
                            &thread.id.account_id != account_id
                        }
                        ServerPayload::AccountUpdated { account }
                            if !account.connected || !account.authenticated =>
                        {
                            thread.id.account_id != account.id
                        }
                        ServerPayload::ConversationRemoved { conversation_id } => {
                            &thread.id != conversation_id
                        }
                        ServerPayload::MessageAdded { message }
                        | ServerPayload::MessageUpdated { message } => {
                            thread.id != message.id.conversation_id
                        }
                        ServerPayload::MessageRemoved { message_id } => {
                            thread.id != message_id.conversation_id
                        }
                        _ => true,
                    });
                if !matches!(
                    payload.as_ref(),
                    ServerPayload::Snapshot { .. }
                        | ServerPayload::AccountAdded { .. }
                        | ServerPayload::AccountUpdated { .. }
                        | ServerPayload::AccountRemoved { .. }
                        | ServerPayload::ConversationAdded { .. }
                        | ServerPayload::ConversationUpdated { .. }
                        | ServerPayload::ConversationRemoved { .. }
                        | ServerPayload::MessageAdded { .. }
                        | ServerPayload::MessageUpdated { .. }
                        | ServerPayload::MessageRemoved { .. }
                        | ServerPayload::MessageStatus { .. }
                        | ServerPayload::OutgoingOperations { .. }
                        | ServerPayload::OutgoingOperation { .. }
                        | ServerPayload::OutgoingOperationRemoved { .. }
                        | ServerPayload::Typing { .. }
                        | ServerPayload::ContactsSynced { .. }
                        | ServerPayload::ContactsRemoved { .. }
                        | ServerPayload::ReadState { .. }
                ) {
                    return;
                }
                if matches!(payload.as_ref(), ServerPayload::Typing { .. }) {
                    self.model.borrow_mut().state(*payload);
                    self.render_typing();
                    return;
                }
                let thread_changed = {
                    let model = self.model.borrow();
                    let selected = model.selected.as_ref();
                    match payload.as_ref() {
                        ServerPayload::MessageAdded { message }
                        | ServerPayload::MessageUpdated { message } => {
                            selected == Some(&message.id.conversation_id)
                        }
                        ServerPayload::MessageRemoved { message_id } => {
                            selected == Some(&message_id.conversation_id)
                        }
                        ServerPayload::MessageStatus { update } => {
                            selected == Some(&update.message_id.conversation_id)
                        }
                        ServerPayload::ConversationUpdated { conversation } => {
                            selected == Some(&conversation.id)
                        }
                        ServerPayload::ConversationRemoved { conversation_id } => {
                            selected == Some(conversation_id)
                        }
                        ServerPayload::AccountUpdated { account } => {
                            selected.is_some_and(|id| id.account_id == account.id)
                        }
                        ServerPayload::AccountRemoved { account_id } => {
                            selected.is_some_and(|id| &id.account_id == account_id)
                        }
                        ServerPayload::OutgoingOperation { operation } => {
                            selected == Some(&operation.conversation_id)
                        }
                        ServerPayload::OutgoingOperations { operations, .. } => operations
                            .iter()
                            .any(|operation| selected == Some(&operation.conversation_id)),
                        ServerPayload::OutgoingOperationRemoved { operation_id } => model
                            .outgoing
                            .get(operation_id)
                            .is_some_and(|operation| selected == Some(&operation.conversation_id)),
                        ServerPayload::Snapshot { .. } => true,
                        _ => false,
                    }
                };
                let sidebar_changed = matches!(
                    payload.as_ref(),
                    ServerPayload::Snapshot { .. }
                        | ServerPayload::AccountAdded { .. }
                        | ServerPayload::AccountUpdated { .. }
                        | ServerPayload::AccountRemoved { .. }
                        | ServerPayload::ConversationAdded { .. }
                        | ServerPayload::ConversationUpdated { .. }
                        | ServerPayload::ConversationRemoved { .. }
                        | ServerPayload::MessageAdded { .. }
                        | ServerPayload::MessageUpdated { .. }
                        | ServerPayload::MessageRemoved { .. }
                        | ServerPayload::ContactsSynced { .. }
                        | ServerPayload::ContactsRemoved { .. }
                        | ServerPayload::ReadState { .. }
                );
                let contacts_changed = matches!(
                    *payload,
                    ServerPayload::ContactsSynced { .. } | ServerPayload::ContactsRemoved { .. }
                );
                let snapshots = matches!(*payload, ServerPayload::Snapshot { .. });
                if contacts_changed || snapshots {
                    self.contacts_request.set(None);
                }
                if let ServerPayload::MessageAdded { message }
                | ServerPayload::MessageUpdated { message } = payload.as_ref()
                {
                    self.note_message_changes(std::slice::from_ref(message));
                    if self.quotes.borrow().contains_key(&message.id)
                        || (self.quotes.borrow().len() < 256 && self.pending.borrow().values().any(
                            |request| matches!(request, Request::Quote(id) if id == &message.id)))
                    {
                        self.quotes
                            .borrow_mut()
                            .insert(message.id.clone(), Some(message.clone()));
                    }
                }
                if let ServerPayload::MessageRemoved { message_id } = payload.as_ref() {
                    let referenced = self
                        .model
                        .borrow()
                        .messages
                        .iter()
                        .any(|message| message.reply_to.as_ref() == Some(message_id));
                    if self.quotes.borrow().contains_key(message_id)
                        || (referenced && self.quotes.borrow().len() < 256)
                    {
                        self.quotes.borrow_mut().insert(message_id.clone(), None);
                    }
                }
                if let ServerPayload::AccountRemoved { account_id } = payload.as_ref() {
                    self.attachments
                        .borrow_mut()
                        .retain(|id, _| &id.account_id != account_id);
                    self.attachment_state
                        .borrow_mut()
                        .retain(|id, _| &id.account_id != account_id);
                    self.attachment_binding
                        .borrow_mut()
                        .retain(|id, _| &id.account_id != account_id);
                    self.attachment_errors
                        .borrow_mut()
                        .retain(|id, _| &id.account_id != account_id);
                }
                let attachment_status_changed = matches!(
                    payload.as_ref(),
                    ServerPayload::OutgoingOperation { .. }
                        | ServerPayload::OutgoingOperations { .. }
                        | ServerPayload::OutgoingOperationRemoved { .. }
                        | ServerPayload::Snapshot { .. }
                        | ServerPayload::AccountRemoved { .. }
                );
                let account_removed =
                    matches!(payload.as_ref(), ServerPayload::AccountRemoved { .. });
                let auto_open = match payload.as_ref() {
                    ServerPayload::ConversationAdded { conversation }
                    | ServerPayload::ConversationUpdated { conversation }
                        if self.match_pending_start(conversation) =>
                    {
                        Some(conversation.id.clone())
                    }
                    _ => None,
                };
                self.model.borrow_mut().state(*payload);
                if let Some(id) = auto_open {
                    self.model.borrow_mut().notice.clear();
                    self.open(id.clone(), None);
                    self.focus_reply(id);
                }
                if attachment_status_changed {
                    self.reconcile_attachment_sends();
                    if thread_changed || snapshots || account_removed {
                        self.render_attachments();
                    }
                }
                if sidebar_changed {
                    self.schedule_sidebar();
                }
                if thread_changed {
                    self.render_thread();
                }
                if contacts_changed || snapshots {
                    self.request(Request::Contacts);
                }
                if snapshots {
                    self.previewed.borrow_mut().clear();
                    self.request(Request::Workspace);
                }
            }
            Event::Reply(id, result) => {
                let Some(request) = self.pending.borrow_mut().remove(&id) else {
                    return;
                };
                if let Request::Draft(conversation) = &request
                    && self
                        .draft_mutations
                        .borrow()
                        .get(conversation)
                        .is_some_and(|mutation| id < *mutation)
                {
                    return;
                }
                if matches!(
                    request,
                    Request::History(..)
                        | Request::Context(_)
                        | Request::ReplyContext(_)
                        | Request::UnreadContext(_)
                        | Request::ResolveReply(_)
                ) && self.history_epochs.borrow_mut().remove(&id)
                    != Some(self.history_epoch.get())
                {
                    return;
                }
                if matches!(request, Request::Contacts) && self.contacts_request.get() != Some(id) {
                    return;
                }
                if matches!(request, Request::Search { .. })
                    && self.search_request.get() != Some(id)
                {
                    return;
                }
                match result {
                    Ok(reply) => self.reply(request, reply),
                    Err(error) => self.failed(request, error),
                }
            }
        }
        self.warm_previews();
        self.clear_open_reminder();
        self.render_selection();
        self.reconcile_text_sends();
        self.render_send_activity();
        self.render_editor();
        self.render_status();
        if self.closing.get() {
            if self
                .model
                .borrow()
                .drafts
                .values()
                .all(|draft| !draft.dirty && !draft.saving)
                && !self.any_attachment_saving()
                && !self
                    .attachments
                    .borrow()
                    .keys()
                    .any(|id| self.unsaved_attachment(id))
                && self.attachment_errors.borrow().is_empty()
            {
                self.window.destroy();
            } else if self
                .model
                .borrow()
                .drafts
                .values()
                .any(|draft| !draft.error.is_empty())
                || (!self.any_attachment_saving() && !self.attachment_errors.borrow().is_empty())
            {
                self.unsaved_dialog();
            }
        }
    }

    pub(super) fn reply(self: &Rc<Self>, request: Request, reply: Reply) {
        match reply {
            Reply::Settings(settings) => {
                {
                    let mut model = self.model.borrow_mut();
                    for setting in settings {
                        model.apply_settings(setting);
                    }
                    model.settings_loaded = true;
                }
                if self.settings_again.replace(false) {
                    self.request(Request::Settings);
                }
                self.schedule_sidebar();
            }
            Reply::Setting(settings) => {
                self.model.borrow_mut().apply_settings(settings);
                self.schedule_sidebar();
            }
            Reply::Workspace(workspace) => {
                let location = workspace.location;
                let sidebar_changed = self.model.borrow().drafted != workspace.draft_conversations;
                {
                    let mut model = self.model.borrow_mut();
                    model.persistent = workspace.persistent;
                    model.drafted = workspace.draft_conversations;
                }
                if matches!(request, Request::Workspace)
                    && self.model.borrow().selected.is_none()
                    && let Some(location) = location
                {
                    self.open(location.conversation_id, location.message_id);
                }
                if let Request::Select(submitted) = request {
                    let desired = {
                        let model = self.model.borrow();
                        model
                            .selected
                            .clone()
                            .map(|conversation_id| MessagingLocation {
                                conversation_id,
                                message_id: model.scroll_anchor.clone(),
                            })
                    };
                    if desired != submitted {
                        self.request(Request::Select(desired));
                    }
                }
                if sidebar_changed {
                    self.schedule_sidebar();
                }
            }
            Reply::Draft(draft) => {
                let id = draft.conversation_id.clone();
                if matches!(request, Request::ResolveDraftSend(..)) {
                    let mut model = self.model.borrow_mut();
                    model.send_notices.remove(&id);
                    model.notice = if draft.text.is_empty() {
                        String::new()
                    } else {
                        model.last_sent.remove(&id);
                        "Draft restored. Review it before sending again.".into()
                    };
                }
                let previous_text = self
                    .model
                    .borrow()
                    .drafts
                    .get(&id)
                    .map(|draft| draft.value.text.clone())
                    .unwrap_or_default();
                if matches!(request, Request::SaveDraft(_)) {
                    self.model.borrow_mut().draft_saved(draft);
                    self.save_drafts();
                } else {
                    self.model
                        .borrow_mut()
                        .draft_loaded(draft, matches!(request, Request::ResolveDraftSend(..)));
                    self.save_drafts();
                }
                if matches!(request, Request::ResolveDraftSend(..))
                    || self
                        .model
                        .borrow()
                        .drafts
                        .get(&id)
                        .map(|draft| draft.value.text.as_str())
                        .unwrap_or("")
                        != previous_text
                {
                    self.schedule_sidebar();
                }
                if matches!(request, Request::ResolveDraftSend(_, true))
                    && self.model.borrow().selected.as_ref() == Some(&id)
                {
                    self.render_status();
                    self.send_text();
                }
            }
            Reply::Search(hits, more) => {
                if let Request::Search {
                    query,
                    account,
                    offset,
                } = request
                    && query == self.model.borrow().query
                    && account == *self.filter.borrow()
                    && offset == self.model.borrow().offset
                {
                    self.model.borrow_mut().hits = hits;
                    self.model.borrow_mut().more = more;
                    self.render_sidebar();
                    if let Some(direction) = self.result_navigation.take() {
                        let target = if direction < 0 {
                            self.model
                                .borrow()
                                .hits
                                .last()
                                .map(|hit| hit.message_id.clone())
                        } else {
                            self.model
                                .borrow()
                                .hits
                                .first()
                                .map(|hit| hit.message_id.clone())
                        };
                        if let Some(target) = target {
                            self.open_search_result(target);
                        }
                    }
                }
            }
            Reply::History(id, messages, cursor) => {
                let older = matches!(request, Request::History(_, Some(_)));
                if self.model.borrow().selected.as_ref() == Some(&id)
                    && (older || self.model.borrow().anchor.is_none())
                {
                    if older {
                        let advances = messages.iter().any(|message| {
                            !self
                                .model
                                .borrow()
                                .messages
                                .iter()
                                .any(|old| old.id == message.id)
                        });
                        self.empty_history_pages.set(if advances {
                            0
                        } else {
                            self.empty_history_pages.get().saturating_add(1)
                        });
                        self.model.borrow_mut().browsing_older = true;
                        if self.empty_history_pages.get() >= 3 && cursor.is_some() {
                            *self.history_error.borrow_mut() =
                                Some("Couldn't load earlier messages. Try again.".into());
                        }
                    }
                    self.note_message_changes(&messages);
                    if !older {
                        // Event handlers remove live updates from this set.
                        let cached = self.cached_messages.take();
                        self.model
                            .borrow_mut()
                            .messages
                            .retain(|message| !cached.contains(&message.id));
                    }
                    self.model.borrow_mut().merge(messages);
                    self.model.borrow_mut().cursor = cursor;
                    self.model.borrow_mut().notice.clear();
                    if !older {
                        self.loading_latest.set(false);
                    }
                    let unread_target = self.unread_history_target();
                    let preserve = !older && self.preserve_next_history.replace(false);
                    self.render_thread();
                    if !older && !unread_target && !preserve {
                        self.to_end();
                    }
                    self.mark_read();
                    if !older {
                        self.schedule_sidebar();
                    }
                }
            }
            Reply::Context(id, messages, cursor) => {
                let unread_target = if matches!(request, Request::UnreadContext(_)) {
                    self.unread_visit
                        .borrow()
                        .as_ref()
                        .and_then(|visit| visit.boundary.first_unread(&messages))
                } else {
                    None
                };
                if matches!(request, Request::UnreadContext(_)) && unread_target.is_none() {
                    self.model.borrow_mut().notice =
                        "The unread position isn't available in saved history.".into();
                    return;
                }
                let matches = match &request {
                    Request::Context(anchor) => self.model.borrow().anchor.as_ref() == Some(anchor),
                    Request::ReplyContext(anchor) | Request::UnreadContext(anchor)
                        if self.model.borrow().selected.as_ref() == Some(&id)
                            && messages.iter().any(|message| &message.id == anchor) =>
                    {
                        self.history_epoch.set(self.history_epoch.get() + 1);
                        self.history_epochs.borrow_mut().clear();
                        self.quotes.borrow_mut().clear();
                        self.history_cursors.borrow_mut().clear();
                        self.history_error.borrow_mut().take();
                        self.cached_messages.borrow_mut().clear();
                        self.loading_latest.set(false);
                        let mut model = self.model.borrow_mut();
                        model.anchor = Some(anchor.clone());
                        model.scroll_anchor = Some(anchor.clone());
                        model.messages.clear();
                        model.browsing_older = true;
                        model.newer_gap = false;
                        drop(model);
                        self.request(Request::Select(Some(MessagingLocation {
                            conversation_id: id.clone(),
                            message_id: Some(anchor.clone()),
                        })));
                        true
                    }
                    _ => false,
                };
                if matches && self.model.borrow().selected.as_ref() == Some(&id) {
                    self.note_message_changes(&messages);
                    self.model.borrow_mut().merge(messages);
                    self.model.borrow_mut().cursor = cursor;
                    self.model.borrow_mut().notice = "Viewing saved message context".into();
                    if let Some(first) = unread_target {
                        if let Some(visit) = self.unread_visit.borrow_mut().as_mut() {
                            visit.first = Some(first.clone());
                            visit.jump = false;
                        }
                        self.model.borrow_mut().anchor = Some(first.clone());
                        *self.navigation_target.borrow_mut() = Some((first, 0.0));
                    }
                    if self.restore_history_context.replace(false) {
                        let mut model = self.model.borrow_mut();
                        model.newer_gap = !model
                            .conversations
                            .iter()
                            .find(|conversation| conversation.id == id)
                            .and_then(|conversation| conversation.latest_message_id.as_ref())
                            .is_some_and(|latest| {
                                model.messages.iter().any(|message| &message.id == latest)
                            });
                        model.anchor = None;
                        model.browsing_older = true;
                    }
                    self.resolve_unread();
                    self.render_thread();
                }
            }
            Reply::Sent(operation) => {
                let id = match &request {
                    Request::Send(draft) => Some(draft.conversation_id.clone()),
                    Request::Attachment(draft, ..) => Some(draft.conversation_id.clone()),
                    _ => None,
                };
                if let Request::Attachment(sent, _, revision) = &request {
                    self.attachment_binding.borrow_mut().insert(
                        sent.conversation_id.clone(),
                        (operation.clone(), sent.text.clone()),
                    );
                    self.request(Request::AttachmentSend(
                        sent.conversation_id.clone(),
                        operation.clone(),
                        sent.text.clone(),
                        *revision,
                        false,
                        false,
                    ));
                } else if let Request::Send(sent) = request {
                    if let Some(draft) = self
                        .model
                        .borrow_mut()
                        .drafts
                        .get_mut(&sent.conversation_id)
                    {
                        draft.value.pending_operation = Some(operation.clone());
                        draft.dirty = false;
                        draft.loaded = false;
                    }
                    self.request(Request::Draft(sent.conversation_id));
                    self.schedule_sidebar();
                }
                self.render_attachments();
                if let Some(id) = id {
                    let mut model = self.model.borrow_mut();
                    model.send_notices.remove(&id);
                    model.last_sent.insert(id, operation);
                    model.notice.clear();
                }
            }
            Reply::AttachmentDraft(saved) => {
                let id = saved.conversation_id.clone();
                let had_attachment = self.attachments.borrow().contains_key(&id);
                if !self
                    .model
                    .borrow()
                    .accounts
                    .iter()
                    .any(|account| account.id == id.account_id)
                {
                    return;
                }
                let dirty = self.unsaved_attachment(&id);
                let previous = self.attachment_state.borrow().get(&id).cloned();
                let old_revision = self
                    .attachment_state
                    .borrow()
                    .get(&id)
                    .map_or(0, |state| state.revision);
                let loading = matches!(request, Request::AttachmentDraft(_));
                self.attachment_state
                    .borrow_mut()
                    .insert(id.clone(), saved.clone());
                if loading && dirty {
                    self.attachment_errors.borrow_mut().insert(id.clone(), if old_revision == saved.revision {
                        "Attachment was not saved. Retry saving it.".into()
                    } else { "Attachment changed in another window. Reload the saved attachment before continuing.".into() });
                } else {
                    self.attachment_errors.borrow_mut().remove(&id);
                    if let Some(attachment) = saved.attachment.clone().and_then(|part| {
                        crate::messages::attachments::PendingAttachment::from_saved(
                            part,
                            saved.queued_attachments.clone(),
                        )
                    }) {
                        self.attachments.borrow_mut().insert(id.clone(), attachment);
                    } else {
                        self.attachments.borrow_mut().remove(&id);
                    }
                }
                if let Request::AttachmentSend(_, _, _, _, resolve, _) = &request {
                    self.attachment_binding.borrow_mut().remove(&id);
                    if *resolve {
                        if let Some(caption) = previous.and_then(|state| state.pending_caption) {
                            if saved.attachment.is_none() {
                                self.model.borrow_mut().accepted(&MessageDraft {
                                    conversation_id: id.clone(),
                                    text: caption,
                                    reply_to: None,
                                    revision: 0,
                                    pending_operation: None,
                                });
                            } else if self
                                .model
                                .borrow()
                                .drafts
                                .get(&id)
                                .is_some_and(|draft| draft.value.text.is_empty())
                            {
                                self.model.borrow_mut().edit(id.clone(), caption, None);
                            }
                            self.save_drafts();
                        }
                        if saved.attachment.is_some() {
                            self.model.borrow_mut().last_sent.remove(&id);
                            self.model.borrow_mut().notice =
                                "Draft restored. Edit it before sending again.".into();
                        }
                        self.model.borrow_mut().send_notices.remove(&id);
                    }
                }
                if self.attachment_state.borrow().len() > 256 {
                    let selected = self.model.borrow().selected.clone();
                    self.attachment_state.borrow_mut().retain(|id, _| {
                        Some(id) == selected.as_ref() || self.attachments.borrow().contains_key(id)
                    });
                }
                self.render_attachments();
                if had_attachment
                    != self
                        .attachments
                        .borrow()
                        .contains_key(&saved.conversation_id)
                {
                    self.schedule_sidebar();
                }
                if matches!(request, Request::AttachmentSend(_, _, _, _, true, true))
                    && self.model.borrow().selected.as_ref() == Some(&id)
                {
                    self.render_status();
                    self.send_text();
                }
            }
            Reply::Quote(id, message) => {
                if self.model.borrow().selected.as_ref() == Some(&id.conversation_id)
                    && self.quotes.borrow().len() < 256
                {
                    if let Some(message) = message {
                        self.quotes.borrow_mut().insert(id, Some(*message));
                    } else {
                        self.quotes.borrow_mut().entry(id).or_insert(None);
                    }
                    self.render_thread();
                }
            }
            Reply::Resolved(source, message) => {
                if self.model.borrow().selected.as_ref() != Some(&source.conversation_id) {
                    return;
                }
                if let Some(message) = message {
                    let target = message.reply_to.clone();
                    let mut model = self.model.borrow_mut();
                    if let Some(saved) = model.messages.iter_mut().find(|saved| saved.id == source)
                    {
                        *saved = *message;
                    }
                    drop(model);
                    self.render_thread();
                    if let Some(target) = target {
                        if self.rendered.borrow().contains(&target) {
                            self.jump_to(&target);
                        } else {
                            self.request(Request::ReplyContext(target));
                        }
                    } else {
                        self.model.borrow_mut().notice =
                            "The phone no longer supplies this reply's original.".into();
                    }
                } else {
                    self.model.borrow_mut().notice =
                        "The phone could not return this reply. Your conversation is still open."
                            .into();
                }
            }
            Reply::Contacts(contacts) => {
                self.model.borrow_mut().contacts = contacts
                    .iter()
                    .map(|contact| Contact {
                        device_id: contact.device_id.clone(),
                        local_id: contact.local_id.clone(),
                        display_name: contact.display_name.clone(),
                        phones: contact.phones.clone(),
                        emails: contact.emails.clone(),
                        photo: None,
                    })
                    .collect();
                self.schedule_sidebar();
                if self.photos.borrow_mut().replace(contacts) {
                    self.schedule_sidebar();
                    self.render_thread();
                }
            }
            Reply::Previews(messages) => {
                if let Request::Previews(ids) = request {
                    let mut model = self.model.borrow_mut();
                    for message in messages {
                        if ids.contains(&message.id.conversation_id)
                            && model
                                .conversations
                                .iter()
                                .any(|conversation| conversation.id == message.id.conversation_id)
                        {
                            model.remember_preview(&message);
                        }
                    }
                    drop(model);
                    self.schedule_sidebar();
                }
            }
            Reply::Accepted => match request {
                Request::Sync(_) => {
                    self.model.borrow_mut().notice = "Reconnect requested.".into();
                }
                Request::OpenConversation(..) => {
                    let existing = self
                        .model
                        .borrow()
                        .conversations
                        .iter()
                        .find(|conversation| self.match_pending_start(conversation))
                        .map(|conversation| conversation.id.clone());
                    if let Some(id) = existing {
                        self.model.borrow_mut().notice.clear();
                        self.open(id.clone(), None);
                        self.focus_reply(id);
                    } else {
                        self.model.borrow_mut().notice = "Conversation opened.".into();
                    }
                }
                _ => {}
            },
        }
        self.reconcile_attachment_sends();
    }

    pub(super) fn failed(self: &Rc<Self>, request: Request, error: Failure) {
        let attachment_error = matches!(
            &request,
            Request::AttachmentDraft(_)
                | Request::AttachmentSend(..)
                | Request::SaveAttachmentQueue(..)
        );
        match request {
            Request::Settings => {
                self.model.borrow_mut().notice =
                    "Conversation organization is unavailable. Reconnect to reload it.".into();
            }
            Request::SaveSettings(_) => {
                self.model.borrow_mut().notice = error.message;
                self.request(Request::Settings);
            }
            Request::Read(_, message) => {
                if *self.last_read.borrow() == message {
                    self.last_read.borrow_mut().take();
                }
                self.model.borrow_mut().notice = error.message;
            }
            Request::Context(anchor) if self.model.borrow().anchor.as_ref() == Some(&anchor) => {
                *self.history_error.borrow_mut() = Some(error.message);
                self.model.borrow_mut().notice.clear();
                self.loading_latest.set(false);
            }
            Request::History(id, _) if self.model.borrow().selected.as_ref() == Some(&id) => {
                *self.history_error.borrow_mut() = Some(error.message);
                self.model.borrow_mut().notice.clear();
                self.loading_latest.set(false);
            }
            Request::UnreadContext(_) => {
                self.model.borrow_mut().notice =
                    "Couldn't load the unread position. Your conversation is still open.".into();
            }
            Request::ReplyContext(id) => {
                if self.model.borrow().selected.as_ref() == Some(&id.conversation_id) {
                    self.model.borrow_mut().notice =
                        "The original message is unavailable. Your conversation is still open."
                            .into();
                }
            }
            Request::ResolveReply(id) => {
                if self.model.borrow().selected.as_ref() == Some(&id.conversation_id) {
                    self.model.borrow_mut().notice =
                        "Couldn't refresh this reply. Your conversation is still open.".into();
                }
            }
            Request::Quote(id) => {
                if self.model.borrow().selected.as_ref() == Some(&id.conversation_id)
                    && self.quotes.borrow().len() < 256
                {
                    self.quotes.borrow_mut().entry(id).or_insert(None);
                }
            }
            Request::AttachmentDraft(id)
            | Request::AttachmentSend(id, ..)
            | Request::SaveAttachmentQueue(id, ..) => {
                if !self
                    .model
                    .borrow()
                    .accounts
                    .iter()
                    .any(|account| account.id == id.account_id)
                {
                    return;
                }
                self.attachment_errors
                    .borrow_mut()
                    .insert(id, error.message);
            }
            Request::Previews(_) | Request::Contacts => {}
            Request::ResolveDraftSend(sent, _) => {
                if let Some(draft) = self
                    .model
                    .borrow_mut()
                    .drafts
                    .get_mut(&sent.conversation_id)
                {
                    draft.error = error.message;
                }
                if error.code.is_none()
                    || error.code == Some(handover_ipc::ErrorCode::DraftConflict)
                {
                    self.request(Request::Draft(sent.conversation_id));
                }
            }
            Request::SaveDraft(sent) => {
                if let Some(draft) = self
                    .model
                    .borrow_mut()
                    .drafts
                    .get_mut(&sent.conversation_id)
                {
                    draft.saving = false;
                    draft.error = error.message;
                    draft.conflict = error.code == Some(handover_ipc::ErrorCode::DraftConflict);
                }
            }
            Request::Typing(_) => {}
            Request::DeleteMessage(_) => {
                self.model.borrow_mut().notice = if error.uncertain {
                    "Delete outcome unknown. Check the conversation before trying again.".into()
                } else {
                    error.message
                };
            }
            Request::ArchiveConversation(..) => {
                self.model.borrow_mut().notice = format!(
                    "Saved archive state on this computer, but phone sync failed: {}",
                    error.message
                );
            }
            Request::DeleteConversation(_) => {
                self.model.borrow_mut().notice = if error.uncertain {
                    "Delete outcome unknown. Check your phone before trying again.".into()
                } else {
                    error.message
                };
            }
            Request::OpenConversation(..) => {
                self.pending_start.borrow_mut().take();
                self.model.borrow_mut().notice = error.message;
            }
            Request::React(id, ..) => {
                let message = if error.uncertain {
                    "Reaction outcome unknown. Check the message before trying again.".into()
                } else {
                    error.message
                };
                *self.reaction_error.borrow_mut() = Some((id, message));
            }
            Request::Send(MessageDraft {
                conversation_id, ..
            })
            | Request::Attachment(
                MessageDraft {
                    conversation_id, ..
                },
                ..,
            ) => {
                let message = if error.uncertain {
                    "Send outcome unknown. Check the conversation before sending again.".into()
                } else {
                    error.message
                };
                self.request(Request::Draft(conversation_id.clone()));
                let mut model = self.model.borrow_mut();
                model
                    .send_notices
                    .insert(conversation_id.clone(), message.clone());
                if model.selected.as_ref() == Some(&conversation_id) {
                    model.notice = message;
                }
            }
            _ => self.model.borrow_mut().notice = error.message,
        }
        if attachment_error {
            if self.attachment_errors.borrow().len() > 256 {
                let selected = self.model.borrow().selected.clone();
                self.attachment_errors.borrow_mut().retain(|id, _| {
                    Some(id) == selected.as_ref() || self.attachments.borrow().contains_key(id)
                });
            }
            self.render_attachments();
        }
    }
}
