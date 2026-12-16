use super::*;

impl Window {
    pub(super) fn search_changed(self: &Rc<Self>) {
        if self.updating.get() {
            return;
        }
        self.result_navigation.set(None);
        {
            let mut model = self.model.borrow_mut();
            model.query = self.search.text().to_string();
            model.offset = 0;
            model.hits.clear();
            model.more = false;
        }
        self.render_sidebar();
        if let Some(timer) = self.search_timer.borrow_mut().take() {
            timer.remove();
        }
        let weak = Rc::downgrade(self);
        *self.search_timer.borrow_mut() = Some(glib::timeout_add_local_once(
            std::time::Duration::from_millis(250),
            move || {
                if let Some(this) = weak.upgrade() {
                    this.search_timer.borrow_mut().take();
                    this.search_now();
                }
            },
        ));
    }
    pub(super) fn search_now(&self) {
        let request = {
            let model = self.model.borrow();
            (model.connected && !model.query.trim().is_empty()).then(|| Request::Search {
                query: model.query.clone(),
                account: self.filter.borrow().clone(),
                offset: model.offset,
            })
        };
        if let Some(request) = request
            && self.request(request)
        {
            self.search_request.set(Some(self.sequence.get()));
        }
    }
    pub(super) fn resolve_unread(&self) -> Option<MessageId> {
        let model = self.model.borrow();
        let mut visit = self.unread_visit.borrow_mut();
        let visit = visit
            .as_mut()
            .filter(|visit| model.selected.as_ref() == Some(&visit.boundary.conversation_id))?;
        if visit.first.is_none() {
            visit.first = visit.boundary.first_unread(&model.messages);
        }
        visit.first.clone()
    }
    pub(super) fn jump_unread(self: &Rc<Self>) {
        let Some(boundary) = self
            .unread_visit
            .borrow()
            .as_ref()
            .map(|visit| visit.boundary.clone())
        else {
            return;
        };
        if let Some(first) = self.resolve_unread() {
            if self
                .model
                .borrow()
                .messages
                .iter()
                .any(|message| message.id == first)
            {
                self.model.borrow_mut().browsing_older = true;
                *self.navigation_target.borrow_mut() = Some((first, 0.0));
                self.render_thread();
            } else {
                self.open_position(
                    boundary.conversation_id,
                    Some(first.clone()),
                    Some((first, 0.0)),
                );
            }
        } else if let Some(anchor) = boundary.last_read_message_id {
            if !self
                .pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::UnreadContext(_)))
            {
                self.request(Request::UnreadContext(anchor));
                self.model.borrow_mut().notice = "Finding unread messages…".into();
            }
        } else {
            if boundary.latest_message_id.is_none()
                || boundary.count.is_none_or(|count| count == 0 || count > 300)
            {
                self.model.borrow_mut().notice =
                    "The phone hasn't supplied a usable unread position.".into();
                self.render_status();
                return;
            }
            if let Some(visit) = self.unread_visit.borrow_mut().as_mut() {
                visit.jump = true;
                visit.pages = 0;
            }
            self.model.borrow_mut().browsing_older = true;
            self.load_older(true);
            if self.model.borrow().cursor.is_none() {
                self.model.borrow_mut().notice =
                    "The unread position isn't available in saved history.".into();
            }
        }
        self.render_history_status();
        self.render_status();
    }
    pub(super) fn unread_history_target(&self) -> bool {
        let target = self.resolve_unread();
        let mut visit = self.unread_visit.borrow_mut();
        let Some(visit) = visit.as_mut().filter(|visit| visit.jump) else {
            return false;
        };
        if let Some(first) = target {
            visit.jump = false;
            self.model.borrow_mut().browsing_older = true;
            *self.navigation_target.borrow_mut() = Some((first, 0.0));
            return true;
        }
        let usable = visit.boundary.last_read_message_id.is_some()
            || (visit.boundary.latest_message_id.is_some()
                && visit
                    .boundary
                    .count
                    .is_some_and(|count| count > 0 && count <= 300));
        if usable && self.model.borrow().cursor.is_some() && visit.pages < 6 {
            visit.pages += 1;
            self.model.borrow_mut().browsing_older = true;
            return true;
        }
        visit.jump = false;
        false
    }
    pub(super) fn viewport_anchor(&self) -> Option<(MessageId, f64)> {
        let y = self.scroll.vadjustment().value();
        let mut child = self.thread.first_child();
        for id in self.rendered.borrow().iter() {
            let widget = child?;
            let (top, height) = message_bounds(&widget, &self.thread);
            if top + height >= y {
                return Some((id.clone(), top - y));
            }
            child = widget.next_sibling();
        }
        None
    }
    pub(super) fn open_search_result(self: &Rc<Self>, target: MessageId) {
        if self.context_return.borrow().is_none() {
            let model = self.model.borrow();
            if let Some(id) = &model.selected {
                let viewport = if model.browsing_older || model.anchor.is_some() {
                    self.viewport_anchor()
                } else {
                    None
                };
                let anchor = model
                    .anchor
                    .clone()
                    .or_else(|| viewport.as_ref().map(|(id, _)| id.clone()));
                *self.context_return.borrow_mut() = Some(ContextReturn {
                    was_context: model.anchor.is_some(),
                    conversation: id.clone(),
                    anchor,
                    viewport,
                });
            }
        }
        self.open(target.conversation_id.clone(), Some(target));
    }
    pub(super) fn return_to_conversation(self: &Rc<Self>) {
        let origin = self.context_return.borrow_mut().take();
        self.result_navigation.set(None);
        self.find.close();
        self.search.set_text("");
        self.search_changed();
        if let Some(origin) = origin {
            let restore_history = !origin.was_context && origin.anchor.is_some();
            self.open_position(origin.conversation, origin.anchor, origin.viewport);
            self.restore_history_context.set(restore_history);
        } else {
            let selected = self.model.borrow().selected.clone();
            if let Some(id) = selected {
                self.open(id, None);
            }
        }
    }
    pub(super) fn navigate_search_result(self: &Rc<Self>, direction: i32) {
        let (target, page) = {
            let model = self.model.borrow();
            let index = model
                .anchor
                .as_ref()
                .and_then(|anchor| model.hits.iter().position(|hit| &hit.message_id == anchor));
            let Some(index) = index else {
                return;
            };
            if direction < 0 && index > 0 {
                (Some(model.hits[index - 1].message_id.clone()), None)
            } else if direction > 0 && index + 1 < model.hits.len() {
                (Some(model.hits[index + 1].message_id.clone()), None)
            } else if direction < 0 && model.offset > 0 {
                (None, Some(model.offset.saturating_sub(25)))
            } else if direction > 0 && model.more && model.offset < 10000 {
                (None, Some(model.offset + 25))
            } else {
                (None, None)
            }
        };
        if let Some(target) = target {
            self.open_search_result(target);
        }
        if let Some(offset) = page {
            self.model.borrow_mut().offset = offset;
            self.result_navigation.set(Some(direction));
            self.search_now();
            self.render_status();
        }
    }
    pub(super) fn render_context_bar(&self) {
        let model = self.model.borrow();
        self.context_bar.set_visible(model.anchor.is_some());
        if let Some(action) = self
            .window
            .lookup_action("back-context")
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(model.anchor.is_some());
        }
        self.context_back.set_sensitive(model.connected);
        let index = model
            .anchor
            .as_ref()
            .and_then(|anchor| model.hits.iter().position(|hit| &hit.message_id == anchor));
        let global =
            !model.query.trim().is_empty() && index.is_some() && self.find.query().is_empty();
        self.context_previous.set_visible(global);
        self.context_next.set_visible(global);
        let waiting = self.result_navigation.get().is_some();
        self.context_previous.set_sensitive(
            !waiting && model.connected && index.is_some_and(|index| index > 0 || model.offset > 0),
        );
        self.context_next.set_sensitive(
            !waiting
                && model.connected
                && index.is_some_and(|index| index + 1 < model.hits.len() || model.more),
        );
        self.context_label
            .set_text(&if let Some(index) = index.filter(|_| global) {
                format!(
                    "Result {} of {}{}",
                    model.offset as usize + index + 1,
                    model.offset as usize + model.hits.len(),
                    if model.more { "+" } else { "" }
                )
            } else if !self.find.query().is_empty() {
                "Search match · surrounding messages".into()
            } else {
                "Message context".into()
            });
    }
    pub(super) fn quote_label(&self, model: &Model, id: &MessageId) -> String {
        let quotes = self.quotes.borrow();
        let original = model
            .messages
            .iter()
            .find(|message| &message.id == id)
            .or_else(|| quotes.get(id).and_then(Option::as_ref));
        match original {
            Some(message) => {
                let sender = if message.sender.is_self {
                    "You".to_owned()
                } else {
                    self.photos.borrow().label(&message.sender)
                };
                let text = if message.deleted {
                    "Message deleted"
                } else {
                    message
                        .text
                        .as_deref()
                        .filter(|text| !text.is_empty())
                        .unwrap_or({
                            if message.attachments.is_empty() {
                                "Message"
                            } else {
                                "Attachment"
                            }
                        })
                };
                format!("{}\n{}", sender, text.chars().take(240).collect::<String>())
            }
            None if model.messages.iter().any(|message| {
                message.reply_to.as_ref() == Some(id) && message.reply_preview.is_some()
            }) =>
            {
                let preview = model
                    .messages
                    .iter()
                    .find(|message| {
                        message.reply_to.as_ref() == Some(id) && message.reply_preview.is_some()
                    })
                    .and_then(|message| message.reply_preview.as_deref())
                    .unwrap_or_default();
                format!("Reply\n{}", preview.chars().take(240).collect::<String>())
            }
            None if !quotes.contains_key(id) => "Loading original message…".into(),
            None => "Original message unavailable".into(),
        }
    }
    pub(super) fn jump_to(self: &Rc<Self>, target: &MessageId) {
        let index = self.rendered.borrow().iter().position(|id| id == target);
        if let Some(index) = index {
            if let Some(widget) = self.thread.first_child().and_then(|first| {
                let mut current = first;
                for _ in 0..index {
                    current = current.next_sibling()?;
                }
                Some(current)
            }) {
                self.model.borrow_mut().browsing_older = true;
                self.scroll
                    .vadjustment()
                    .set_value(message_bounds(&widget, &self.thread).0.max(0.0));
                widget.add_css_class("quote-target");
                let weak = widget.downgrade();
                glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                    if let Some(widget) = weak.upgrade() {
                        widget.remove_css_class("quote-target");
                    }
                });
            }
        } else {
            self.open(target.conversation_id.clone(), Some(target.clone()));
        }
    }
    pub(super) fn jump_to_reply(self: &Rc<Self>, source: &MessageId, target: &MessageId) {
        if self.rendered.borrow().contains(target) {
            self.jump_to(target);
        } else if self
            .quotes
            .borrow()
            .get(target)
            .is_some_and(Option::is_some)
        {
            self.request(Request::ReplyContext(target.clone()));
        } else if !self
            .pending
            .borrow()
            .values()
            .any(|request| matches!(request, Request::ResolveReply(id) if id == source))
        {
            self.request(Request::ResolveReply(source.clone()));
        }
    }
    pub(super) fn reaction_details(
        self: &Rc<Self>,
        model: &Model,
        message: &Message,
        reaction: &Reaction,
    ) -> (gtk::ToggleButton, gtk::Widget) {
        let button = gtk::ToggleButton::builder()
            .tooltip_text("Reactions")
            .build();
        button.add_css_class("flat");
        button.add_css_class("reaction-chip");
        if model.has_own_reaction(&message.id, &reaction.emoji) {
            button.add_css_class("own-reaction");
            button.set_tooltip_text(Some(&format!("You reacted with {}", reaction.emoji)));
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let conversation = model
            .conversations
            .iter()
            .find(|conversation| conversation.id == message.id.conversation_id);
        let group =
            conversation.is_some_and(|conversation| conversation.kind == ConversationKind::Group);
        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        let emoji = gtk::Label::new(Some(&reaction.emoji));
        emoji.add_css_class("reaction-emoji");
        chip.append(&emoji);
        button.set_child(Some(&chip));
        let mut faces = 0u64;
        let mut actors = BTreeSet::new();
        for actor in reaction
            .participant_ids
            .iter()
            .filter(|actor| actors.insert(actor.as_str()))
            .take(256)
        {
            let participant = conversation.and_then(|conversation| {
                conversation
                    .participants
                    .iter()
                    .find(|participant| &participant.local_id == actor)
            });
            let name = participant
                .map(|participant| {
                    if participant.is_self {
                        "You".to_owned()
                    } else {
                        self.photos.borrow().label(participant)
                    }
                })
                .unwrap_or_else(|| "Unknown participant".into());
            if group && faces < 3 {
                let avatar = adw::Avatar::new(16, Some(&name), participant.is_some());
                avatar.add_css_class("reaction-face");
                if let Some(participant) = participant
                    && let Some(photo) = self.photos.borrow().participant(participant)
                {
                    self.media.avatar(&avatar, photo);
                }
                chip.append(&avatar);
                faces += 1;
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.add_css_class("reaction-person-row");
            let avatar = adw::Avatar::new(20, Some(&name), true);
            if let Some(participant) = participant
                && let Some(photo) = self.photos.borrow().participant(participant)
            {
                self.media.avatar(&avatar, photo);
            }
            row.append(&avatar);
            let label = gtk::Label::new(Some(&name));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_max_width_chars(24);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.add_css_class("reaction-person");
            row.append(&label);
            if participant.is_some_and(|participant| participant.is_self)
                && model.has_own_reaction(&message.id, &reaction.emoji)
            {
                let remove = gtk::Button::with_label("Remove");
                remove.add_css_class("flat");
                remove.add_css_class("reaction-remove");
                remove.set_tooltip_text(Some("Remove your reaction"));
                remove.set_sensitive(model.can(MessagingCapability::Reactions));
                let weak = Rc::downgrade(self);
                let id = message.id.clone();
                let emoji = reaction.emoji.clone();
                remove.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.react(&id, &emoji, true);
                    }
                });
                row.append(&remove);
            }
            content.append(&row);
        }
        if group && reaction.count > faces {
            let overflow = gtk::Label::new(Some(&format!("+{}", reaction.count - faces)));
            overflow.add_css_class("reaction-overflow");
            chip.append(&overflow);
        }
        let unknown = reaction.count.saturating_sub(actors.len() as u64);
        if unknown > 0 {
            let label = gtk::Label::new(Some(&format!(
                "{unknown} {}",
                if unknown == 1 { "other" } else { "others" }
            )));
            label.set_tooltip_text(Some("Participant details are unavailable"));
            label.add_css_class("dim-label");
            label.add_css_class("reaction-person-row");
            content.append(&label);
        }
        let people = if actors.len() + usize::from(unknown > 0) <= 4 {
            content.upcast::<gtk::Widget>()
        } else {
            gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .min_content_height(0)
                .max_content_height(120)
                .propagate_natural_height(true)
                .propagate_natural_width(true)
                .child(&content)
                .build()
                .upcast()
        };
        (button, people)
    }

    pub(super) fn message_actions(self: &Rc<Self>, message: &Message) -> gtk::MenuButton {
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Message actions")
            .valign(gtk::Align::Center)
            .build();
        menu.add_css_class("flat");
        menu.add_css_class("message-actions");
        let weak = Rc::downgrade(self);
        let message = message.clone();
        menu.set_create_popup_func(move |button| {
            if button.popover().is_some() {
                return;
            }
            if let Some(this) = weak.upgrade() {
                let popover = this.build_message_actions_popover(&message);
                button.set_popover(Some(&popover));
            }
        });
        menu
    }

    fn build_message_actions_popover(self: &Rc<Self>, message: &Message) -> gtk::Popover {
        let popover = gtk::Popover::new();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let action_button = |text: &str| {
            let button = gtk::Button::with_label(text);
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.0);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                label.set_max_width_chars(28);
            }
            button.add_css_class("flat");
            button
        };
        let copy = action_button("Copy text");
        copy.set_sensitive(
            !message.deleted && message.text.as_ref().is_some_and(|text| !text.is_empty()),
        );
        let text = message.text.clone().unwrap_or_default();
        let weak = self.window.downgrade();
        let popup = popover.downgrade();
        copy.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                window.clipboard().set_text(&text);
            }
            if let Some(popup) = popup.upgrade() {
                popup.popdown();
            }
        });
        content.append(&copy);
        let select = action_button("Select message");
        select.set_sensitive(!message.deleted);
        let weak = Rc::downgrade(self);
        let id = message.id.clone();
        let popup = popover.downgrade();
        select.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.selection_mode.set(true);
                this.select_message(&id, true);
            }
            if let Some(popup) = popup.upgrade() {
                popup.popdown();
            }
        });
        content.append(&select);
        if message.sender.is_self
            && !message.deleted
            && message.attachments.is_empty()
            && message
                .text
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty())
            && self.model.borrow().message_failure(&message.id).is_some()
        {
            let review = action_button("Edit and resend");
            review.add_css_class("review-failed-message");
            review.set_tooltip_text(Some(
                "Restore this text as a draft. Nothing is sent until you press Send.",
            ));
            let weak = Rc::downgrade(self);
            let id = message.id.clone();
            let popup = popover.downgrade();
            review.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.review_failed_message(&id);
                }
                if let Some(popup) = popup.upgrade() {
                    popup.popdown();
                }
            });
            content.append(&review);
        }
        if !message.deleted {
            for link in crate::messages::message_text::links(message.text.as_deref().unwrap_or(""))
            {
                let button = action_button("Copy link");
                button.set_tooltip_text(Some(&link));
                let weak = self.window.downgrade();
                let popup = popover.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(window) = weak.upgrade() {
                        window.clipboard().set_text(&link);
                    }
                    if let Some(popup) = popup.upgrade() {
                        popup.popdown();
                    }
                });
                content.append(&button);
            }
            for attachment in &message.attachments {
                if attachment
                    .mime
                    .as_deref()
                    .is_some_and(|m| m.starts_with("image/"))
                    && let Some(path) = attachment.staged_path.clone()
                {
                    let copy_img = action_button("Copy image");
                    let weak = self.window.downgrade();
                    let popup = popover.downgrade();
                    copy_img.connect_clicked(move |_| {
                        if let Some(popup) = popup.upgrade() {
                            popup.popdown();
                        }
                        let weak = weak.clone();
                        let path = path.clone();
                        glib::spawn_future_local(async move {
                            let texture = gio::spawn_blocking(move || {
                                gtk::gdk::Texture::from_file(&gio::File::for_path(&path)).ok()
                            })
                            .await
                            .ok()
                            .flatten();
                            if let (Some(window), Some(texture)) = (weak.upgrade(), texture) {
                                window.clipboard().set_texture(&texture);
                            }
                        });
                    });
                    content.append(&copy_img);
                }
                let button = action_button(&format!(
                    "Save {}…",
                    attachment.name.as_deref().unwrap_or("attachment")
                ));
                button.set_sensitive(attachment.staged_path.is_some());
                let weak = self.window.downgrade();
                let attachment = attachment.clone();
                let popup = popover.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(parent) = weak.upgrade() {
                        crate::messages::file_actions::save(&parent, &attachment);
                    }
                    if let Some(popup) = popup.upgrade() {
                        popup.popdown();
                    }
                });
                content.append(&button);
            }
        }
        let reply = action_button("Reply");
        reply.set_sensitive(
            !message.deleted && self.model.borrow().can(MessagingCapability::Replies),
        );
        let weak = Rc::downgrade(self);
        let id = message.id.clone();
        let popup = popover.downgrade();
        reply.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.set_reply(Some(id.clone()));
            }
            if let Some(popup) = popup.upgrade() {
                popup.popdown();
            }
        });
        content.append(&reply);
        if !message.deleted && self.model.borrow().can(MessagingCapability::Reactions) {
            content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let reactions = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            for emoji in ["👍", "❤️", "😂", "😮", "😢", "🙏"] {
                let button = gtk::Button::with_label(emoji);
                button.add_css_class("flat");
                let weak = Rc::downgrade(self);
                let id = message.id.clone();
                let popup = popover.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.react(&id, emoji, false);
                    }
                    if let Some(popup) = popup.upgrade() {
                        popup.popdown();
                    }
                });
                reactions.append(&button);
            }
            let more = gtk::MenuButton::builder()
                .label("More reactions…")
                .tooltip_text("More reactions")
                .build();
            more.add_css_class("flat");
            let id = message.id.clone();
            let popup = popover.downgrade();
            self.bind_emoji(&more, move |this, emoji| {
                this.react(&id, emoji, false);
                if let Some(popup) = popup.upgrade() {
                    popup.popdown();
                }
            });
            content.append(&reactions);
            content.append(&more);
            for reaction in message
                .reactions
                .iter()
                .filter(|reaction| {
                    self.model
                        .borrow()
                        .has_own_reaction(&message.id, &reaction.emoji)
                })
                .take(32)
            {
                let button = action_button(&format!("Remove my {} reaction", reaction.emoji));
                let weak = Rc::downgrade(self);
                let id = message.id.clone();
                let emoji = reaction.emoji.clone();
                let popup = popover.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.react(&id, &emoji, true);
                    }
                    if let Some(popup) = popup.upgrade() {
                        popup.popdown();
                    }
                });
                content.append(&button);
            }
        }
        if message.sender.is_self
            && !message.deleted
            && self
                .model
                .borrow()
                .can(MessagingCapability::MessageDeleteOwn)
        {
            content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let delete = action_button("Delete message…");
            delete.add_css_class("error");
            let weak = Rc::downgrade(self);
            let id = message.id.clone();
            let popup = popover.downgrade();
            delete.connect_clicked(move |_| {
                if let Some(popup) = popup.upgrade() {
                    popup.popdown();
                }
                if let Some(this) = weak.upgrade() {
                    this.confirm_delete_message(id.clone());
                }
            });
            content.append(&delete);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .max_content_height(420)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .child(&content)
            .build();
        popover.set_child(Some(&scroll));
        popover
    }
    pub(super) fn react(&self, id: &MessageId, emoji: &str, remove: bool) {
        let model = self.model.borrow();
        if model.selected.as_ref() != Some(&id.conversation_id)
            || !model.can(MessagingCapability::Reactions)
            || (remove && !model.has_own_reaction(id, emoji))
            || self
                .pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::React(target, ..) if target == id))
        {
            return;
        }
        drop(model);
        self.reaction_error.borrow_mut().take();
        self.request(Request::React(id.clone(), emoji.into(), remove));
        self.render_status();
    }
    pub(super) fn confirm_delete_message(self: &Rc<Self>, id: MessageId) {
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Delete message?"),
            Some("This removes your message on your phone and on this computer."),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("delete", "Delete");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if response == "delete"
                && let Some(this) = weak.upgrade()
            {
                this.delete_message(&id);
            }
        });
        dialog.present();
    }
    pub(super) fn delete_message(&self, id: &MessageId) {
        let model = self.model.borrow();
        if model.selected.as_ref() != Some(&id.conversation_id)
            || !model.can(MessagingCapability::MessageDeleteOwn)
            || self
                .pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::DeleteMessage(target) if target == id))
        {
            return;
        }
        drop(model);
        self.request(Request::DeleteMessage(id.clone()));
        self.render_status();
    }
    pub(super) fn confirm_delete_conversation(self: &Rc<Self>, id: ConversationId) {
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Delete conversation?"),
            Some("This removes the conversation on your phone and on this computer."),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("delete", "Delete");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if response == "delete"
                && let Some(this) = weak.upgrade()
            {
                this.delete_conversation(&id);
            }
        });
        dialog.present();
    }
    pub(super) fn delete_conversation(&self, id: &ConversationId) {
        let model = self.model.borrow();
        if model.selected.as_ref() != Some(id)
            || !model.can(MessagingCapability::ConversationDelete)
            || self.pending.borrow().values().any(
                |request| matches!(request, Request::DeleteConversation(target) if target == id),
            )
        {
            return;
        }
        drop(model);
        self.request(Request::DeleteConversation(id.clone()));
        self.render_status();
    }
    fn collect_new_conversation_targets(
        &self,
    ) -> Option<(Vec<OnlineAccount>, Vec<RecipientChoice>)> {
        let model = self.model.borrow();
        if !model.connected {
            return None;
        }
        let online = model
            .accounts
            .iter()
            .filter(|account| account.connected && account.authenticated)
            .map(|account| (account.id.clone(), account.label.clone()))
            .collect::<Vec<_>>();
        if online.is_empty() {
            return None;
        }
        let mut entries = Vec::new();
        let mut seen = BTreeSet::new();
        for contact in &model.contacts {
            for phone in &contact.phones {
                let trimmed = phone.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if seen.insert((&contact.device_id, new_conversation_address_key(trimmed))) {
                    entries.push((contact.display_name.clone(), trimmed.to_owned()));
                }
            }
        }
        entries.sort_by(|a, b| {
            a.0.to_lowercase()
                .cmp(&b.0.to_lowercase())
                .then_with(|| a.1.cmp(&b.1))
        });
        Some((online, entries))
    }

    pub(super) fn open_new_conversation_dialog(self: &Rc<Self>) {
        let Some((online_accounts, contacts)) = self.collect_new_conversation_targets() else {
            return;
        };
        let dialog = adw::Window::builder()
            .title("New conversation")
            .transient_for(&self.window)
            .modal(true)
            .resizable(false)
            .default_width(420)
            .build();
        close_on_escape(dialog.upcast_ref());
        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.set_margin_top(16);
        body.set_margin_bottom(16);
        body.set_margin_start(16);
        body.set_margin_end(16);

        let account_picker = if online_accounts.len() > 1 {
            let labels = online_accounts
                .iter()
                .map(|(_, label)| label.as_str())
                .collect::<Vec<_>>();
            let dropdown = gtk::DropDown::from_strings(&labels);
            if let Some(current) = self.filter.borrow().as_ref()
                && let Some(index) = online_accounts.iter().position(|(id, _)| id == current)
            {
                dropdown.set_selected(index as u32);
            }
            let account_label = gtk::Label::new(Some("Account"));
            account_label.set_xalign(0.0);
            account_label.add_css_class("dim-label");
            body.append(&account_label);
            body.append(&dropdown);
            Some(dropdown)
        } else {
            None
        };

        let recipients_label = gtk::Label::new(Some("Recipients"));
        recipients_label.set_xalign(0.0);
        recipients_label.add_css_class("dim-label");
        body.append(&recipients_label);

        let chips = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .row_spacing(6)
            .column_spacing(6)
            .visible(false)
            .build();
        body.append(&chips);

        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some(if contacts.is_empty() {
            "+1 555 010 9999 (comma-separated for group)"
        } else {
            "Search contacts or enter phone number"
        }));
        entry.set_activates_default(true);
        body.append(&entry);

        let contact_list = gtk::ListBox::new();
        contact_list.set_selection_mode(gtk::SelectionMode::None);
        contact_list.add_css_class("boxed-list");
        let contact_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .max_content_height(240)
            .propagate_natural_height(true)
            .child(&contact_list)
            .visible(!contacts.is_empty())
            .build();
        if !contacts.is_empty() {
            body.append(&contact_scroll);
        }

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let list = contact_list.downgrade();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            if key == gtk::gdk::Key::Down
                && !modifiers.intersects(gtk::accelerator_get_default_mod_mask())
                && let Some(row) = list.upgrade().and_then(|list| list.row_at_index(0))
                && row.grab_focus()
            {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        entry.add_controller(keys);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_halign(gtk::Align::End);
        let cancel = gtk::Button::with_label("Cancel");
        let start = gtk::Button::with_label("Start");
        start.add_css_class("suggested-action");
        start.set_sensitive(false);
        actions.append(&cancel);
        actions.append(&start);
        body.append(&actions);

        dialog.add_css_class("handover-messages");
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&body));
        dialog.set_content(Some(&toolbar));
        dialog.set_default_widget(Some(&start));

        let selected: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let contacts = Rc::new(contacts);
        let visible_contacts: Rc<RefCell<Vec<(String, String)>>> =
            Rc::new(RefCell::new(Vec::new()));

        let update_start: Rc<dyn Fn()> = {
            let selected = selected.clone();
            let entry_weak = entry.downgrade();
            let start_weak = start.downgrade();
            Rc::new(move || {
                let Some(start) = start_weak.upgrade() else {
                    return;
                };
                let typed = entry_weak
                    .upgrade()
                    .map(|entry| !parse_phone_addresses(entry.text().as_str()).is_empty())
                    .unwrap_or(false);
                start.set_sensitive(!selected.borrow().is_empty() || typed);
            })
        };

        let rebuild_list: Rc<dyn Fn()> = {
            let contacts = contacts.clone();
            let selected = selected.clone();
            let visible_contacts = visible_contacts.clone();
            let entry_weak = entry.downgrade();
            let list_weak = contact_list.downgrade();
            let scroll_weak = contact_scroll.downgrade();
            Rc::new(move || {
                let Some(list) = list_weak.upgrade() else {
                    return;
                };
                let query = entry_weak
                    .upgrade()
                    .map(|entry| entry.text().to_string())
                    .unwrap_or_default();
                let shown =
                    rebuild_contact_picker_list(&list, &contacts, &selected.borrow(), &query);
                if let Some(scroll) = scroll_weak.upgrade() {
                    scroll.set_visible(!shown.is_empty());
                }
                *visible_contacts.borrow_mut() = shown;
            })
        };

        let rebuild_chips: Rc<CallbackSlot> = Rc::new(RefCell::new(None));
        {
            let selected = selected.clone();
            let chips_weak = chips.downgrade();
            let update_start = update_start.clone();
            let rebuild_list = rebuild_list.clone();
            let self_slot = Rc::downgrade(&rebuild_chips);
            *rebuild_chips.borrow_mut() = Some(Rc::new(move || {
                let Some(chips) = chips_weak.upgrade() else {
                    return;
                };
                rebuild_recipient_chips(
                    &chips,
                    &selected,
                    &self_slot,
                    &rebuild_list,
                    &update_start,
                );
            }));
        }

        rebuild_list();

        {
            let selected = selected.clone();
            let visible_contacts = visible_contacts.clone();
            let entry_weak = entry.downgrade();
            let rebuild_chips = rebuild_chips.clone();
            let rebuild_list = rebuild_list.clone();
            let update_start = update_start.clone();
            contact_list.connect_row_activated(move |_, row| {
                let index = row.index();
                if index < 0 {
                    return;
                }
                if let Some((name, phone)) = visible_contacts.borrow().get(index as usize).cloned()
                {
                    let key = new_conversation_address_key(&phone);
                    if !selected
                        .borrow()
                        .iter()
                        .any(|(_, existing)| new_conversation_address_key(existing) == key)
                    {
                        selected.borrow_mut().push((name, phone));
                    }
                    if let Some(entry) = entry_weak.upgrade() {
                        entry.set_text("");
                        entry.grab_focus();
                    }
                    if let Some(refresh) = rebuild_chips.borrow().as_ref().cloned() {
                        refresh();
                    }
                    rebuild_list();
                    update_start();
                }
            });
        }

        {
            let rebuild_list = rebuild_list.clone();
            let update_start = update_start.clone();
            entry.connect_changed(move |_| {
                rebuild_list();
                update_start();
            });
        }

        let dialog_weak = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog_weak.upgrade() {
                dialog.close();
            }
        });

        let weak = Rc::downgrade(self);
        let dialog_weak = dialog.downgrade();
        let entry_weak = entry.downgrade();
        let picker_weak = account_picker.as_ref().map(gtk::DropDown::downgrade);
        let account_ids = online_accounts
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        start.connect_clicked(move |_| {
            let mut addresses = Vec::new();
            let mut seen = BTreeSet::new();
            for (_, phone) in selected.borrow().iter() {
                if seen.insert(new_conversation_address_key(phone)) {
                    addresses.push(phone.clone());
                }
            }
            if let Some(entry) = entry_weak.upgrade() {
                for phone in parse_phone_addresses(entry.text().as_str()) {
                    if seen.insert(new_conversation_address_key(&phone)) {
                        addresses.push(phone);
                    }
                }
            }
            if addresses.is_empty() {
                return;
            }
            let selected_index = picker_weak
                .as_ref()
                .and_then(|picker| picker.upgrade())
                .map(|picker| picker.selected() as usize)
                .unwrap_or(0);
            let Some(account_id) = account_ids.get(selected_index).cloned() else {
                return;
            };
            if let Some(this) = weak.upgrade() {
                this.start_conversation(account_id, addresses);
            }
            if let Some(dialog) = dialog_weak.upgrade() {
                dialog.close();
            }
        });

        dialog.present();
        entry.grab_focus();
    }
    pub(super) fn start_conversation(
        self: &Rc<Self>,
        account_id: MessagingAccountId,
        addresses: Vec<String>,
    ) {
        let keys = addresses
            .iter()
            .map(|address| {
                crate::messages::contact_photos::key(address)
                    .unwrap_or_else(|| address.trim().to_owned())
            })
            .collect::<BTreeSet<_>>();
        *self.pending_start.borrow_mut() =
            Some((account_id.clone(), keys, std::time::Instant::now()));
        self.model.borrow_mut().notice = "Opening conversation…".into();
        self.request(Request::OpenConversation(account_id, addresses));
        self.render_status();
    }
    pub(super) fn match_pending_start(&self, conversation: &Conversation) -> bool {
        let Some((account_id, keys, started_at)) = self.pending_start.borrow().clone() else {
            return false;
        };
        if started_at.elapsed() > std::time::Duration::from_secs(30) {
            self.pending_start.borrow_mut().take();
            return false;
        }
        if conversation.id.account_id != account_id || keys.is_empty() {
            return false;
        }
        let participants = conversation
            .participants
            .iter()
            .filter(|participant| !participant.is_self)
            .filter_map(|participant| participant.address.as_deref())
            .map(|address| {
                crate::messages::contact_photos::key(address)
                    .unwrap_or_else(|| address.trim().to_owned())
            })
            .collect::<BTreeSet<_>>();
        let matched = if keys.len() == 1 {
            conversation.kind == ConversationKind::Direct
                && keys.iter().all(|key| participants.contains(key))
        } else {
            conversation.kind == ConversationKind::Group
                && keys.iter().all(|key| participants.contains(key))
        };
        if matched {
            self.pending_start.borrow_mut().take();
        }
        matched
    }
    pub(super) fn maybe_send_typing(&self, id: &ConversationId, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        {
            let model = self.model.borrow();
            if model.selected.as_ref() != Some(id) || !model.can(MessagingCapability::TypingSend) {
                return;
            }
        }
        if self
            .pending
            .borrow()
            .values()
            .any(|request| matches!(request, Request::Typing(target) if target == id))
        {
            return;
        }
        let now = std::time::Instant::now();
        let throttled = self
            .last_typing
            .borrow()
            .as_ref()
            .is_some_and(|(last_id, sent_at)| {
                last_id == id && now.duration_since(*sent_at) < std::time::Duration::from_secs(5)
            });
        if throttled {
            return;
        }
        *self.last_typing.borrow_mut() = Some((id.clone(), now));
        self.request(Request::Typing(id.clone()));
    }
    pub(super) fn edited(self: &Rc<Self>) {
        if self.updating.get() {
            return;
        }
        let (buffer, id, reply) = {
            let model = self.model.borrow();
            (
                self.compose.buffer(),
                model.selected.clone(),
                model
                    .selected_draft()
                    .and_then(|draft| draft.value.reply_to.clone()),
            )
        };
        if let Some(id) = id.clone() {
            let text = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .to_string();
            self.maybe_send_typing(&id, &text);
            self.model.borrow_mut().edit(id.clone(), text, reply);
        }
        if let Some(id) = id
            && let Some(draft) = self.model.borrow_mut().drafts.get_mut(&id)
            && validate_message_draft(&draft.value).is_err()
        {
            draft.error =
                "Messages are limited to 8000 characters; shorten the draft to save or send it."
                    .into();
        }
        self.render_draft_status();
        if let Some(timer) = self.draft_timer.borrow_mut().take() {
            timer.remove();
        }
        let weak = Rc::downgrade(self);
        *self.draft_timer.borrow_mut() = Some(glib::timeout_add_local_once(
            std::time::Duration::from_millis(350),
            move || {
                if let Some(this) = weak.upgrade() {
                    this.draft_timer.borrow_mut().take();
                    this.save_drafts();
                }
            },
        ));
    }
    pub(super) fn save_drafts(&self) {
        let drafts = {
            let model = self.model.borrow();
            if !model.connected {
                return;
            }
            model
                .drafts
                .values()
                .filter(|draft| {
                    draft.loaded
                        && draft.dirty
                        && !draft.saving
                        && !draft.conflict
                        && draft.error.is_empty()
                        && draft.value.pending_operation.is_none()
                        && !self.pending.borrow().values().any(|request| matches!(request, Request::Send(sent) if sent.conversation_id == draft.value.conversation_id))
                })
                .map(|draft| draft.value.clone())
                .collect::<Vec<_>>()
        };
        for draft in drafts {
            if self.request(Request::SaveDraft(draft.clone())) {
                self.model
                    .borrow_mut()
                    .drafts
                    .get_mut(&draft.conversation_id)
                    .unwrap()
                    .saving = true;
            }
        }
    }
    pub(super) fn send_text(self: &Rc<Self>) {
        if !self.send.is_sensitive() {
            return;
        }
        let draft = self
            .model
            .borrow()
            .selected_draft()
            .map(|draft| draft.value.clone());
        if let Some(draft) = draft {
            {
                let mut model = self.model.borrow_mut();
                model.send_notices.remove(&draft.conversation_id);
                model.last_sent.remove(&draft.conversation_id);
            }
            self.model.borrow_mut().notice = "Submitting…".into();
            let attachment = self
                .attachments
                .borrow()
                .get(&draft.conversation_id)
                .cloned();
            if let Some(attachment) = attachment {
                let revision = self
                    .attachment_state
                    .borrow()
                    .get(&draft.conversation_id)
                    .map_or(0, |state| state.revision);
                self.request(Request::Attachment(
                    draft,
                    attachment.files().map(|file| file.uri.clone()).collect(),
                    revision,
                ));
            } else {
                self.request(Request::Send(draft));
            }
            self.render_send_activity();
            self.render_editor();
            self.render_status();
        }
    }
    pub(super) fn set_reply(self: &Rc<Self>, reply: Option<MessageId>) {
        if reply.is_some()
            && self
                .model
                .borrow()
                .selected
                .as_ref()
                .is_some_and(|id| self.attachments.borrow().contains_key(id))
        {
            self.model.borrow_mut().notice =
                "Remove the attachment before replying to a message.".into();
            self.render_status();
            return;
        }
        let value = self
            .model
            .borrow()
            .selected_draft()
            .map(|draft| draft.value.clone());
        if let Some(value) = value {
            self.model
                .borrow_mut()
                .edit(value.conversation_id, value.text, reply);
            self.save_drafts();
            self.render_editor();
            self.compose.grab_focus();
        }
    }
    pub(super) fn mark_read(&self) {
        let adjustment = self.scroll.vadjustment();
        if self
            .unread_visit
            .borrow()
            .as_ref()
            .is_some_and(|visit| visit.jump)
            || !self.window.is_active()
            || adjustment.value() + adjustment.page_size() < adjustment.upper() - 2.0
        {
            return;
        }
        let request = {
            let model = self.model.borrow();
            if model.can(MessagingCapability::ReadReceipts)
                && model.anchor.is_none()
                && !model.browsing_older
            {
                model
                    .messages
                    .last()
                    .filter(|message| self.last_read.borrow().as_ref() != Some(&message.id))
                    .map(|message| {
                        Request::Read(message.id.conversation_id.clone(), Some(message.id.clone()))
                    })
            } else {
                None
            }
        };
        if let Some(request) = request
            && self.request(request.clone())
            && let Request::Read(_, message) = request
        {
            *self.last_read.borrow_mut() = message;
        }
    }
    pub(super) fn navigate(self: &Rc<Self>, direction: i32) {
        let selected = self
            .list
            .selected_row()
            .map(|row| row.index())
            .unwrap_or(-1);
        let rows = self.rows.borrow();
        let mut index = selected + direction;
        while index >= 0 && (index as usize) < rows.len() {
            if let SidebarItem::Chat((id, anchor)) = &rows[index as usize] {
                let target = (id.clone(), anchor.clone());
                drop(rows);
                if let Some(row) = self.list.row_at_index(index) {
                    self.list.select_row(Some(&row));
                }
                if let Some(anchor) = target.1 {
                    self.open_search_result(anchor);
                } else {
                    self.open(target.0, None);
                }
                return;
            }
            index += direction;
        }
    }
}

type OnlineAccount = (MessagingAccountId, String);
type RecipientChoice = (String, String);
type CallbackSlot = RefCell<Option<Rc<dyn Fn()>>>;

fn new_conversation_address_key(value: &str) -> String {
    crate::messages::contact_photos::key(value).unwrap_or_else(|| value.trim().to_owned())
}

fn parse_phone_addresses(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|item| {
            !item.is_empty()
                && item.chars().any(|c| c.is_ascii_digit())
                && item
                    .chars()
                    .all(|c| c.is_ascii_digit() || c.is_whitespace() || "+()-.".contains(c))
        })
        .map(str::to_string)
        .collect()
}

fn rebuild_contact_picker_list(
    list: &gtk::ListBox,
    contacts: &[(String, String)],
    selected: &[(String, String)],
    query: &str,
) -> Vec<(String, String)> {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    let selected_keys = selected
        .iter()
        .map(|(_, phone)| new_conversation_address_key(phone))
        .collect::<BTreeSet<_>>();
    let terms = query
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    let mut shown = Vec::new();
    for (name, phone) in contacts {
        if selected_keys.contains(&new_conversation_address_key(phone)) {
            continue;
        }
        let name_lower = name.to_lowercase();
        let phone_lower = phone.to_lowercase();
        let phone_digits = phone
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>();
        let matched = terms.iter().all(|term| {
            let digits = term
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>();
            name_lower.contains(term)
                || phone_lower.contains(term)
                || (!digits.is_empty() && phone_digits.contains(&digits))
        });
        if !matched {
            continue;
        }
        let row_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        row_box.set_margin_top(6);
        row_box.set_margin_bottom(6);
        row_box.set_margin_start(10);
        row_box.set_margin_end(10);
        let name_label = gtk::Label::new(Some(name));
        name_label.set_xalign(0.0);
        name_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let phone_label = gtk::Label::new(Some(phone));
        phone_label.set_xalign(0.0);
        phone_label.add_css_class("dim-label");
        phone_label.add_css_class("caption");
        row_box.append(&name_label);
        row_box.append(&phone_label);
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&row_box));
        list.append(&row);
        shown.push((name.clone(), phone.clone()));
        if shown.len() >= 40 {
            break;
        }
    }
    shown
}

fn rebuild_recipient_chips(
    chips: &gtk::FlowBox,
    selected: &Rc<RefCell<Vec<RecipientChoice>>>,
    self_slot: &std::rc::Weak<CallbackSlot>,
    rebuild_list: &Rc<dyn Fn()>,
    update_start: &Rc<dyn Fn()>,
) {
    while let Some(child) = chips.first_child() {
        chips.remove(&child);
    }
    let items = selected.borrow().clone();
    chips.set_visible(!items.is_empty());
    for (index, (label, phone)) in items.into_iter().enumerate() {
        let text = if label.is_empty() {
            format!("{phone} ×")
        } else {
            format!("{label} ×")
        };
        let pill = gtk::Button::with_label(&text);
        pill.set_tooltip_text(Some(&format!("Remove {phone}")));
        pill.add_css_class("pill");
        let selected = selected.clone();
        let self_slot = self_slot.clone();
        let update_start = update_start.clone();
        let rebuild_list = rebuild_list.clone();
        pill.connect_clicked(move |_| {
            if index < selected.borrow().len() {
                selected.borrow_mut().remove(index);
            }
            if let Some(slot) = self_slot.upgrade()
                && let Some(refresh) = slot.borrow().as_ref().cloned()
            {
                refresh();
            }
            rebuild_list();
            update_start();
        });
        chips.insert(&pill, -1);
    }
}
