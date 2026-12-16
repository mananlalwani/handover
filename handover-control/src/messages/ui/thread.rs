use super::*;

struct ThreadRenderContext<'a> {
    group: bool,
    replies: bool,
    find_query: &'a str,
}

impl Window {
    pub(super) fn note_message_changes(&self, messages: &[Message]) {
        let model = self.model.borrow();
        let mut dirty = self.dirty_messages.borrow_mut();
        for message in messages {
            if model
                .messages
                .iter()
                .any(|old| old.id == message.id && old != message)
            {
                dirty.insert(message.id.clone());
            }
        }
    }

    fn build_row_stamp(
        &self,
        model: &Model,
        message: &Message,
        previous: Option<&Message>,
        ctx: &ThreadRenderContext<'_>,
    ) -> RowStamp {
        RowStamp {
            previous: previous.map(|previous| {
                (
                    previous.sender.local_id.clone(),
                    previous.sender.is_self,
                    previous.sent_at,
                )
            }),
            group: ctx.group,
            replies: ctx.replies,
            reactions: model.can(MessagingCapability::Reactions),
            delete_own: model.can(MessagingCapability::MessageDeleteOwn),
            quote: message
                .reply_to
                .as_ref()
                .map(|id| self.quote_label(model, id)),
            find_query: ctx.find_query.to_owned(),
            unread: self
                .unread_visit
                .borrow()
                .as_ref()
                .and_then(|visit| visit.first.as_ref())
                == Some(&message.id),
            sender: self.photos.borrow().label(&message.sender),
            failure: if message.sender.is_self && !message.deleted {
                model.message_failure(&message.id)
            } else {
                None
            },
            delivery: if message.sender.is_self && !message.deleted {
                model.message_status(&message.id)
            } else {
                None
            },
        }
    }

    fn build_message_bubble(
        self: &Rc<Self>,
        model: &Model,
        message: &Message,
        grouped: bool,
        find_query: &str,
    ) -> gtk::Box {
        let bubble = gtk::Box::new(gtk::Orientation::Vertical, 6);
        bubble.add_css_class("message-bubble");
        bubble.set_halign(if message.sender.is_self {
            gtk::Align::End
        } else {
            gtk::Align::Start
        });
        bubble.add_css_class(if message.sender.is_self {
            "outgoing"
        } else {
            "incoming"
        });
        if grouped {
            bubble.add_css_class("grouped");
        }
        if model.anchor.as_ref() == Some(&message.id) {
            bubble.add_css_class("search-anchor");
        }
        bubble.set_tooltip_text(message.sent_at.map(message_time).as_deref());
        if let Some(target) = message.reply_to.as_ref().filter(|_| !message.deleted) {
            let quote = gtk::Button::with_label(&self.quote_label(model, target));
            quote.add_css_class("quoted-message");
            quote.set_tooltip_text(Some("Jump to original message"));
            if let Some(label) = quote.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.0);
                label.set_wrap(true);
                label.set_lines(3);
                label.set_max_width_chars(42);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            }
            let weak = Rc::downgrade(self);
            let target = target.clone();
            let source = message.id.clone();
            quote.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.jump_to_reply(&source, &target);
                }
            });
            bubble.append(&quote);
        }
        let text = crate::messages::message_text::label(
            if message.deleted {
                "Message deleted"
            } else {
                message.text.as_deref().unwrap_or("")
            },
            (!find_query.is_empty()).then_some(find_query),
        );
        text.set_xalign(0.0);
        text.set_wrap(true);
        text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        text.set_max_width_chars(48);
        text.set_selectable(true);
        text.add_css_class("message-text");
        text.set_visible(
            message.deleted || message.text.as_ref().is_some_and(|text| !text.is_empty()),
        );
        bubble.append(&text);
        for attachment in message.attachments.iter().filter(|_| !message.deleted) {
            if crate::messages::media::is_image(attachment) {
                continue;
            }
            if matches!(
                AttachmentKind::of_mime(attachment.mime.as_deref()),
                AttachmentKind::Audio | AttachmentKind::Video
            ) {
                bubble.append(&crate::messages::playback::widget(attachment));
                bubble.append(&crate::messages::file_actions::save_button(
                    &self.window,
                    attachment,
                ));
                continue;
            }
            let button =
                gtk::Button::with_label(attachment.name.as_deref().unwrap_or("Attachment"));
            button.set_sensitive(attachment.staged_path.is_some());
            button.set_tooltip_text(attachment.name.as_deref());
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_max_width_chars(32);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            }
            let path = attachment.staged_path.clone();
            button.connect_clicked(move |_| {
                if let Some(path) = &path {
                    let _ = gio::AppInfo::launch_default_for_uri(
                        &gio::File::for_path(path).uri(),
                        None::<&gio::AppLaunchContext>,
                    );
                }
            });
            let file_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            file_row.append(&button);
            file_row.append(&crate::messages::file_actions::save_button(
                &self.window,
                attachment,
            ));
            bubble.append(&file_row);
        }
        bubble.set_visible(
            text.is_visible()
                || message.reply_to.is_some()
                || message
                    .attachments
                    .iter()
                    .any(|attachment| !crate::messages::media::is_image(attachment)),
        );
        bubble
    }

    fn append_reaction_strip(self: &Rc<Self>, model: &Model, message: &Message, column: &gtk::Box) {
        if message.reactions.is_empty() || message.deleted {
            return;
        }
        let reactions = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        reactions.add_css_class("reaction-strip");
        let align = if message.sender.is_self {
            gtk::Align::End
        } else {
            gtk::Align::Start
        };
        reactions.set_halign(align);
        let details = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(140)
            .halign(align)
            .build();
        details.add_css_class("reaction-people");
        let items: Vec<_> = message
            .reactions
            .iter()
            .take(32)
            .map(|reaction| self.reaction_details(model, message, reaction))
            .collect();
        let buttons: Vec<_> = items.iter().map(|(button, _)| button.downgrade()).collect();
        for (button, content) in items {
            let others = buttons.clone();
            let panel = details.downgrade();
            let media = self.media.clone();
            button.connect_toggled(move |button| {
                let Some(panel) = panel.upgrade() else {
                    return;
                };
                if button.is_active() {
                    for other in others.iter().filter_map(glib::WeakRef::upgrade) {
                        if other != *button {
                            other.set_active(false);
                        }
                    }
                    panel.set_child(Some(&content));
                    panel.set_reveal_child(true);
                    media.schedule(&panel);
                } else if panel.child().as_ref() == Some(content.upcast_ref()) {
                    panel.set_reveal_child(false);
                }
            });
            reactions.append(&button);
        }
        column.append(&reactions);
        column.append(&details);
    }

    fn build_message_row(
        self: &Rc<Self>,
        model: &Model,
        message: &Message,
        previous: Option<&Message>,
        stamp: &RowStamp,
        ctx: &ThreadRenderContext<'_>,
    ) -> gtk::Box {
        let grouped = !stamp.unread
            && previous.is_some_and(|previous| {
                previous.sender.local_id == message.sender.local_id
                    && previous.sender.is_self == message.sender.is_self
                    && previous
                        .sent_at
                        .zip(message.sent_at)
                        .is_some_and(|(a, b)| (0..=300_000_000).contains(&b.saturating_sub(a)))
            });
        // Keep one wrapper per message so saved scroll anchors retain their identity.
        let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
        if let Some(time) = message.sent_at.filter(|time| {
            previous
                .and_then(|message| message.sent_at)
                .is_none_or(|previous| time.saturating_sub(previous) > 900_000_000)
        }) {
            let date = gtk::Label::new(Some(&message_time(time)));
            date.add_css_class("message-date");
            date.set_halign(gtk::Align::Center);
            wrapper.append(&date);
        }
        if stamp.unread {
            let divider = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            divider.add_css_class("unread-divider");
            let left = gtk::Separator::new(gtk::Orientation::Horizontal);
            left.set_hexpand(true);
            left.set_valign(gtk::Align::Center);
            let label = gtk::Label::new(Some("Unread messages"));
            let right = gtk::Separator::new(gtk::Orientation::Horizontal);
            right.set_hexpand(true);
            right.set_valign(gtk::Align::Center);
            divider.append(&left);
            divider.append(&label);
            divider.append(&right);
            wrapper.append(&divider);
        }
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.add_css_class("message-row");
        row.set_margin_top(if grouped { 3 } else { 8 });
        row.set_halign(if message.sender.is_self {
            gtk::Align::End
        } else {
            gtk::Align::Start
        });
        // Leave breathing room on the opposite side without forcing short bubbles to fill it.
        let opposite_margin = if message
            .attachments
            .iter()
            .filter(|attachment| crate::messages::media::is_image(attachment))
            .count()
            > 1
        {
            16
        } else {
            48
        };
        row.set_margin_start(if message.sender.is_self {
            opposite_margin
        } else {
            0
        });
        row.set_margin_end(if message.sender.is_self {
            0
        } else {
            opposite_margin
        });
        let select = gtk::CheckButton::new();
        select.add_css_class("message-selection");
        select.set_tooltip_text(Some("Select this message"));
        select.set_valign(gtk::Align::Start);
        select.set_visible(self.selection_mode.get());
        select.set_sensitive(!message.deleted);
        let id = message.id.clone();
        let weak = Rc::downgrade(self);
        select.connect_toggled(move |button| {
            if let Some(this) = weak.upgrade()
                && !this.selection_updating.get()
            {
                this.select_message(&id, button.is_active());
            }
        });
        row.append(&select);
        let body_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        if !grouped && !message.sender.is_self && ctx.group {
            let sender = gtk::Label::new(Some(&stamp.sender));
            sender.set_xalign(0.0);
            sender.add_css_class("message-sender");
            body_box.append(&sender);
        }
        let bubble_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let bubble = self.build_message_bubble(model, message, grouped, ctx.find_query);
        column.append(&bubble);
        if !message.deleted
            && message
                .attachments
                .iter()
                .any(crate::messages::media::is_image)
        {
            let images = self
                .media
                .message_images(&message.attachments, &self.window);
            images.set_halign(if message.sender.is_self {
                gtk::Align::End
            } else {
                gtk::Align::Start
            });
            if bubble.is_visible() {
                images.set_margin_top(6);
            }
            column.append(&images);
        }
        if message.sender.is_self && !message.deleted {
            let label = gtk::Label::new(None);
            label.set_xalign(1.0);
            label.add_css_class("status-slot");
            column.append(&label);
            update_status_slot(
                label.upcast_ref(),
                model.message_status(&message.id),
                model.message_failure(&message.id),
            );
        }
        let reply = gtk::Button::from_icon_name("mail-reply-sender-symbolic");
        reply.set_tooltip_text(Some("Reply to this message"));
        reply.add_css_class("flat");
        reply.add_css_class("circular");
        reply.add_css_class("message-actions");
        reply.set_valign(gtk::Align::Start);
        reply.set_sensitive(!message.deleted && ctx.replies);
        let id = message.id.clone();
        let weak = Rc::downgrade(self);
        reply.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.set_reply(Some(id.clone()));
            }
        });
        let actions = self.message_actions(message);
        actions.set_valign(gtk::Align::Start);
        let action_bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        action_bar.add_css_class("message-action-bar");
        action_bar.set_valign(gtk::Align::Start);
        if !message.deleted && model.can(MessagingCapability::Reactions) {
            for emoji in ["👍", "❤️", "😂"] {
                let react_btn = gtk::Button::with_label(emoji);
                react_btn.add_css_class("flat");
                react_btn.add_css_class("quick-react-button");
                react_btn.set_tooltip_text(Some(&format!("React with {emoji}")));
                let weak = Rc::downgrade(self);
                let msg_id = message.id.clone();
                react_btn.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        let remove = this.model.borrow().has_own_reaction(&msg_id, emoji);
                        this.react(&msg_id, emoji, remove);
                    }
                });
                action_bar.append(&react_btn);
            }
        }
        action_bar.append(&reply);
        action_bar.append(&actions);
        if message.sender.is_self {
            bubble_row.append(&action_bar);
            bubble_row.append(&column);
        } else {
            bubble_row.append(&column);
            bubble_row.append(&action_bar);
        }
        body_box.append(&bubble_row);
        row.append(&body_box);
        let active_row = row.downgrade();
        actions.connect_active_notify(move |menu| {
            if let Some(row) = active_row.upgrade() {
                if menu.is_active() {
                    row.add_css_class("actions-open");
                } else {
                    row.remove_css_class("actions-open");
                }
            }
        });
        let click = gtk::GestureClick::new();
        click.set_button(3);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak_actions = actions.downgrade();
        click.connect_pressed(move |gesture, _, _, _| {
            if let Some(actions) = weak_actions.upgrade() {
                actions.popup();
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        row.add_controller(click);
        self.append_reaction_strip(model, message, &column);
        wrapper.append(&row);
        wrapper
    }

    fn restore_scroll_after_layout(
        self: &Rc<Self>,
        generation: u64,
        following: bool,
        target: Option<(MessageId, f64)>,
    ) {
        self.after_layout(generation, move |this| {
            let adjustment = this.scroll.vadjustment();
            if following {
                adjustment.set_value((adjustment.upper() - adjustment.page_size()).max(0.0));
                if this.jump_pending.replace(false) {
                    this.loading_latest.set(false);
                }
            } else if let Some((id, offset)) = &target
                && let Some(index) = this.rendered.borrow().iter().position(|known| known == id)
            {
                let mut child = this.thread.first_child();
                for _ in 0..index {
                    child = child.and_then(|widget| widget.next_sibling());
                }
                if let Some(child) = child {
                    adjustment
                        .set_value((message_bounds(&child, &this.thread).0 - offset).max(0.0));
                    if this
                        .navigation_target
                        .borrow()
                        .as_ref()
                        .is_some_and(|(target, _)| target == id)
                    {
                        this.navigation_target.borrow_mut().take();
                    }
                }
            }
            this.restoring.set(false);
            if this
                .unread_visit
                .borrow()
                .as_ref()
                .is_some_and(|visit| visit.jump)
            {
                this.load_older(true);
            }
            this.follow_tail();
            if following {
                this.mark_read();
            }
            this.media.refresh();
            this.load_older(false);
            this.render_history_status();
        });
    }

    pub(super) fn render_thread(self: &Rc<Self>) {
        #[cfg(test)]
        let _span = crate::trace::Span::new("render_thread");
        let generation = self.render_revision.get() + 1;
        self.render_revision.set(generation);
        self.restoring.set(true);
        let adjustment = self.scroll.vadjustment();
        let previous_y = adjustment.value();
        let following = self.jump_pending.get()
            || (self.model.borrow().anchor.is_none()
                && !self.model.borrow().browsing_older
                && previous_y + adjustment.page_size() >= adjustment.upper() - 2.0);
        let initial = self.rendered.borrow().is_empty();
        let mut previous = None;
        let mut child = self.thread.first_child();
        let mut index = 0;
        while let Some(widget) = child {
            let (y, height) = message_bounds(&widget, &self.thread);
            if y + height >= previous_y {
                previous = self
                    .rendered
                    .borrow()
                    .get(index)
                    .cloned()
                    .map(|id| (id, y - previous_y));
                break;
            }
            child = widget.next_sibling();
            index += 1;
        }
        let mut rows = BTreeMap::new();
        let mut widget = self.thread.first_child();
        for id in self.rendered.take() {
            let Some(row) = widget else {
                break;
            };
            widget = row.next_sibling();
            rows.insert(id, row);
        }
        let model = self.model.borrow();
        let message_query = {
            let query = self.find.query();
            if query.is_empty() && model.anchor.is_some() {
                model.query.clone()
            } else {
                query
            }
        };
        let ctx = ThreadRenderContext {
            group: model.conversations.iter().any(|conversation| {
                Some(&conversation.id) == model.selected.as_ref()
                    && conversation.kind == ConversationKind::Group
            }),
            replies: model.can(MessagingCapability::Replies),
            find_query: &message_query,
        };
        let mut previous_stamps = self.row_stamps.take();
        let mut stamps = BTreeMap::new();
        let mut preceding: Option<gtk::Widget> = None;

        for (index, message) in model.messages.iter().enumerate() {
            let previous_message = index
                .checked_sub(1)
                .and_then(|index| model.messages.get(index));
            let stamp = self.build_row_stamp(&model, message, previous_message, &ctx);
            let old = rows.remove(&message.id);
            if let Some(old) = old.as_ref()
                && !self.dirty_messages.borrow().contains(&message.id)
                && let Some(mut previous) = previous_stamps.remove(&message.id)
            {
                let delivery_changed = previous.delivery != stamp.delivery;
                previous.delivery = stamp.delivery;
                if previous == stamp {
                    if delivery_changed {
                        update_status_slot(old, stamp.delivery, stamp.failure);
                    }
                    if old.prev_sibling() != preceding {
                        self.thread.reorder_child_after(old, preceding.as_ref());
                    }
                    preceding = Some(old.clone());
                    stamps.insert(message.id.clone(), stamp);
                    continue;
                }
            }
            if let Some(old) = old {
                self.thread.remove(&old);
            }
            let wrapper = self.build_message_row(&model, message, previous_message, &stamp, &ctx);
            stamps.insert(message.id.clone(), stamp);
            self.thread.insert_child_after(&wrapper, preceding.as_ref());
            preceding = Some(wrapper.upcast());
        }
        // Reused and replaced rows were consumed above. Only obsolete rows remain.
        for row in rows.into_values() {
            self.thread.remove(&row);
        }
        *self.row_stamps.borrow_mut() = stamps;
        self.dirty_messages.borrow_mut().clear();
        *self.rendered.borrow_mut() = model
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect();
        let target = if let Some(target) = self
            .navigation_target
            .borrow()
            .clone()
            .filter(|(id, _)| model.messages.iter().any(|message| &message.id == id))
        {
            Some(target)
        } else if initial {
            model.anchor.clone().map(|id| (id, 0.0)).or(previous)
        } else {
            previous
        };
        let missing_quotes = model
            .messages
            .iter()
            .filter_map(|message| message.reply_to.clone())
            .chain(
                model
                    .selected_draft()
                    .and_then(|draft| draft.value.reply_to.clone()),
            )
            .filter(|id| {
                !model.messages.iter().any(|message| &message.id == id)
                    && !self.quotes.borrow().contains_key(id)
            })
            .take(4)
            .collect::<Vec<_>>();
        drop(model);
        self.render_selection();
        for id in missing_quotes {
            if !self
                .pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::Quote(target) if target == &id))
                && self.quotes.borrow().len() < 256
                && self.pending.borrow().len() < 12
            {
                self.request(Request::Quote(id));
            }
        }
        self.restore_scroll_after_layout(generation, following, target);
    }
    pub(super) fn to_end(self: &Rc<Self>) {
        self.jump_pending.set(true);
        self.after_layout(self.render_revision.get(), |this| {
            let adjustment = this.scroll.vadjustment();
            adjustment.set_value((adjustment.upper() - adjustment.page_size()).max(0.0));
            this.loading_latest.set(false);
            this.jump_pending.set(false);
            this.model.borrow_mut().clear_new_messages();
            this.mark_read();
            this.load_older(false);
            this.render_history_status();
        });
    }
    pub(super) fn after_layout(
        self: &Rc<Self>,
        generation: u64,
        action: impl Fn(&Rc<Self>) + 'static,
    ) {
        let weak = Rc::downgrade(self);
        let frame = Cell::new(0);
        self.scroll.add_tick_callback(move |_, _| {
            frame.set(frame.get() + 1);
            if frame.get() < 2 {
                return glib::ControlFlow::Continue;
            }
            if let Some(this) = weak.upgrade()
                && this.render_revision.get() == generation
            {
                action(&this);
            }
            glib::ControlFlow::Break
        });
    }

    pub(super) fn load_older(self: &Rc<Self>, force: bool) {
        if self.closing.get()
            || self.restoring.get()
            || self.loading_latest.get()
            || self.history_error.borrow().is_some()
        {
            return;
        }
        if !force
            && self.scroll.vadjustment().value() > self.scroll.vadjustment().page_size().max(240.0)
        {
            return;
        }
        let request = {
            let model = self.model.borrow();
            if !model.connected {
                return;
            }
            let (Some(id), Some(cursor)) = (model.selected.clone(), model.cursor.clone()) else {
                return;
            };
            if self.pending.borrow().iter().any(|(request_id, request)| {
                self.history_epochs.borrow().get(request_id) == Some(&self.history_epoch.get())
                    && matches!(request, Request::History(pending, _) if pending == &id)
            }) {
                return;
            }
            if self.history_cursors.borrow().contains(&cursor) {
                *self.history_error.borrow_mut() =
                    Some("Couldn't load earlier messages. Try again.".into());
                return;
            }
            (id, cursor)
        };
        if self.request(Request::History(request.0, Some(request.1.clone()))) {
            let mut cursors = self.history_cursors.borrow_mut();
            cursors.push_back(request.1);
            if cursors.len() > 32 {
                cursors.pop_front();
            }
        } else {
            *self.history_error.borrow_mut() =
                Some("Could not load earlier messages. Try again.".into());
        }
        self.render_history_status();
    }

    pub(super) fn scrolled(self: &Rc<Self>) {
        self.media.schedule(&self.window);
        if self.restoring.get() || self.updating.get() {
            return;
        }
        self.follow_tail();
        self.load_older(false);
        self.render_history_status();
        if let Some(timer) = self.scroll_timer.borrow_mut().take() {
            timer.remove();
        }
        let weak = Rc::downgrade(self);
        *self.scroll_timer.borrow_mut() = Some(glib::timeout_add_local_once(
            std::time::Duration::from_millis(350),
            move || {
                if let Some(this) = weak.upgrade() {
                    this.scroll_timer.borrow_mut().take();
                    let adjustment = this.scroll.vadjustment();
                    let mut anchor = None;
                    if adjustment.value() + adjustment.page_size() < adjustment.upper() - 2.0 {
                        let mut widget = this.thread.first_child();
                        let mut index = 0;
                        while let Some(child) = widget {
                            let (y, height) = message_bounds(&child, &this.thread);
                            if y + height >= adjustment.value() {
                                anchor = this.rendered.borrow().get(index).cloned();
                                break;
                            }
                            widget = child.next_sibling();
                            index += 1;
                        }
                    }
                    let location = {
                        let mut model = this.model.borrow_mut();
                        model.scroll_anchor = anchor.clone();
                        if !model.connected {
                            return;
                        }
                        model
                            .selected
                            .clone()
                            .map(|conversation_id| MessagingLocation {
                                conversation_id,
                                message_id: anchor,
                            })
                    };
                    if let Some(location) = location {
                        this.request(Request::Select(Some(location)));
                    }
                    this.mark_read();
                }
            },
        ));
    }
}
