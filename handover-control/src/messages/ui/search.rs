use super::*;

pub(super) struct SearchTerms(Vec<(String, Option<String>)>);

impl SearchTerms {
    pub(super) fn new(query: &str) -> Self {
        Self(
            query
                .split_whitespace()
                .map(|term| {
                    let digits = term
                        .chars()
                        .all(|c| c.is_ascii_digit() || "+()- .".contains(c))
                        .then(|| {
                            term.chars()
                                .filter(char::is_ascii_digit)
                                .collect::<String>()
                        })
                        .filter(|digits| digits.len() >= 3);
                    (term.to_lowercase(), digits)
                })
                .collect(),
        )
    }

    fn matches<'a>(&self, fields: impl Iterator<Item = &'a str> + Clone) -> bool {
        self.0.iter().all(|(term, digits)| {
            fields.clone().any(|field| {
                field.to_lowercase().contains(term)
                    || digits.as_ref().is_some_and(|needle| {
                        field
                            .chars()
                            .filter(char::is_ascii_digit)
                            .collect::<String>()
                            .contains(needle)
                    })
            })
        })
    }
}

impl Window {
    pub(super) fn conversation_matches(
        &self,
        conversation: &Conversation,
        query: &SearchTerms,
    ) -> bool {
        let mut fields = vec![conversation.title.clone().unwrap_or_default()];
        for participant in &conversation.participants {
            fields.push(self.photos.borrow().label(participant));
            if let Some(address) = &participant.address {
                fields.push(address.clone());
            }
        }
        query.matches(fields.iter().map(String::as_str))
    }
    pub(super) fn matching_contacts(
        &self,
        contacts: &[Contact],
        query: &SearchTerms,
    ) -> Vec<Contact> {
        let mut seen = BTreeSet::new();
        contacts
            .iter()
            .filter(|contact| {
                let fields = std::iter::once(&contact.display_name)
                    .chain(&contact.phones)
                    .chain(&contact.emails)
                    .map(String::as_str);
                if !query.matches(fields) {
                    return false;
                }
                let identity = (
                    &contact.device_id,
                    if contact.phones.is_empty() && contact.emails.is_empty() {
                        format!(
                            "{}:{}",
                            contact.display_name.to_lowercase(),
                            contact.local_id
                        )
                    } else {
                        contact.display_name.to_lowercase()
                    },
                    contact
                        .phones
                        .iter()
                        .chain(&contact.emails)
                        .filter_map(|address| crate::messages::contact_photos::key(address))
                        .collect::<BTreeSet<_>>(),
                );
                seen.insert(identity)
            })
            .take(30)
            .cloned()
            .collect()
    }
    pub(super) fn sidebar_heading(&self, title: &str) {
        let label = gtk::Label::new(Some(title));
        label.add_css_class("search-section");
        label.set_xalign(0.0);
        let row = gtk::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_child(Some(&label));
        self.list.append(&row);
    }
    pub(super) fn show_contact(self: &Rc<Self>, contact: &Contact) {
        let window = adw::Window::builder()
            .application(&self.window.application().unwrap())
            .transient_for(&self.window)
            .title("Contact details")
            .default_width(420)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(24);
        content.set_margin_bottom(24);
        content.set_margin_start(24);
        content.set_margin_end(24);
        let title = gtk::Label::new(Some(&contact.display_name));
        title.add_css_class("title-2");
        title.set_wrap(true);
        content.append(&title);
        let default_account = {
            let model = self.model.borrow();
            if model.connected {
                let filtered = self.filter.borrow().clone();
                filtered
                    .filter(|id| {
                        model
                            .accounts
                            .iter()
                            .any(|a| &a.id == id && a.connected && a.authenticated)
                    })
                    .or_else(|| {
                        model
                            .accounts
                            .iter()
                            .find(|a| a.connected && a.authenticated)
                            .map(|a| a.id.clone())
                    })
            } else {
                None
            }
        };
        for phone in &contact.phones {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let label = gtk::Label::new(Some(phone));
            label.set_selectable(true);
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_wrap(true);
            row.append(&label);
            if let Some(account_id) = default_account.clone() {
                let message = gtk::Button::with_label("Message");
                message.add_css_class("suggested-action");
                let weak = Rc::downgrade(self);
                let popup = window.downgrade();
                let address = phone.clone();
                message.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.search.set_text("");
                        this.search_changed();
                        this.start_conversation(account_id.clone(), vec![address.clone()]);
                    }
                    if let Some(window) = popup.upgrade() {
                        window.close();
                    }
                });
                row.append(&message);
            }
            let copy = gtk::Button::with_label("Copy");
            let address = phone.clone();
            let weak = window.downgrade();
            copy.connect_clicked(move |_| {
                if let Some(window) = weak.upgrade() {
                    window.clipboard().set_text(&address);
                }
            });
            row.append(&copy);
            content.append(&row);
        }
        for address in &contact.emails {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let label = gtk::Label::new(Some(address));
            label.set_selectable(true);
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_wrap(true);
            let copy = gtk::Button::with_label("Copy");
            let address = address.clone();
            let weak = window.downgrade();
            copy.connect_clicked(move |_| {
                if let Some(window) = weak.upgrade() {
                    window.clipboard().set_text(&address);
                }
            });
            row.append(&label);
            row.append(&copy);
            content.append(&row);
        }
        let addresses = contact
            .phones
            .iter()
            .chain(&contact.emails)
            .filter_map(|address| crate::messages::contact_photos::key(address))
            .collect::<BTreeSet<_>>();
        let model = self.model.borrow();
        let chats = model
            .conversations
            .iter()
            .filter(|conversation| {
                self.filter
                    .borrow()
                    .as_ref()
                    .is_none_or(|account| &conversation.id.account_id == account)
                    && conversation
                        .participants
                        .iter()
                        .filter(|participant| !participant.is_self)
                        .filter_map(|participant| participant.address.as_deref())
                        .filter_map(crate::messages::contact_photos::key)
                        .any(|address| addresses.contains(&address))
            })
            .collect::<Vec<_>>();
        if chats.is_empty() {
            let note = gtk::Label::new(Some(
                if contact.phones.is_empty() && contact.emails.is_empty() {
                    "No saved phone number or email address."
                } else if self.filter.borrow().is_some() {
                    "No existing conversation in this account. You can copy a contact address."
                } else {
                    "No existing conversation. You can copy a contact address."
                },
            ));
            note.set_wrap(true);
            note.add_css_class("dim-label");
            content.append(&note);
        }
        for chat in chats.into_iter().take(20) {
            let name = self.conversation_label(&model, &chat.id);
            let account = model
                .accounts
                .iter()
                .find(|account| account.id == chat.id.account_id)
                .map(|account| account.label.as_str())
                .unwrap_or("Messages");
            let open = gtk::Button::with_label(&format!("Open {name} · {account}"));
            if let Some(label) = open.child().and_downcast::<gtk::Label>() {
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            }
            let weak = Rc::downgrade(self);
            let popup = window.downgrade();
            let id = chat.id.clone();
            open.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.search.set_text("");
                    this.search_changed();
                    this.open(id.clone(), None);
                }
                if let Some(window) = popup.upgrade() {
                    window.close();
                }
            });
            content.append(&open);
        }
        window.add_css_class("handover-messages");
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&content));
        window.set_content(Some(&toolbar));
        crate::messages::ui::close_on_escape(window.upcast_ref());
        window.present();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn contact_query_matches_formatted_phone_and_requires_all_terms() {
        let fields = ["Maya Chen", "+1 (415) 555-0123"];
        assert!(SearchTerms::new("maya 415555").matches(fields.into_iter()));
        assert!(SearchTerms::new("CHEN").matches(fields.into_iter()));
        assert!(!SearchTerms::new("Maya Jordan").matches(fields.into_iter()));
    }
}
