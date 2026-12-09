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
        let popover = gtk::Popover::new();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let copy = gtk::Button::with_label("Copy text");
        copy.add_css_class("flat");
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
        let select = gtk::Button::with_label("Select message");
        select.add_css_class("flat");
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
            let review = gtk::Button::with_label("Edit and resend");
            review.add_css_class("flat");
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
                let button = gtk::Button::with_label("Copy link");
                button.set_tooltip_text(Some(&link));
                button.add_css_class("flat");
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
                let button = gtk::Button::with_label(&format!(
                    "Save {}…",
                    attachment.name.as_deref().unwrap_or("attachment")
                ));
                button.set_sensitive(attachment.staged_path.is_some());
                button.add_css_class("flat");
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
        let reply = gtk::Button::with_label("Reply");
        reply.add_css_class("flat");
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
            let weak = Rc::downgrade(self);
            let id = message.id.clone();
            let popup = popover.downgrade();
            more.set_create_popup_func(move |more| {
                let chooser = gtk::EmojiChooser::new();
                let weak = weak.clone();
                let id = id.clone();
                let popup = popup.clone();
                chooser.connect_emoji_picked(move |chooser, emoji| {
                    if let Some(this) = weak.upgrade() {
                        this.react(&id, emoji, false);
                    }
                    chooser.popdown();
                    if let Some(popup) = popup.upgrade() {
                        popup.popdown();
                    }
                });
                more.set_popover(Some(&chooser));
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
                let button =
                    gtk::Button::with_label(&format!("Remove my {} reaction", reaction.emoji));
                button.add_css_class("flat");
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
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .max_content_height(420)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .child(&content)
            .build();
        popover.set_child(Some(&scroll));
        menu.set_popover(Some(&popover));
        menu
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
            self.model.borrow_mut().edit(
                id.clone(),
                buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .to_string(),
                reply,
            );
        }
        if let Some(id) = id
            && let Some(draft) = self.model.borrow_mut().drafts.get_mut(&id)
            && validate_message_draft(&draft.value).is_err()
        {
            draft.error =
                "Messages are limited to 8000 characters; shorten the draft to save or send it."
                    .into();
        }
        self.render_status();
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
