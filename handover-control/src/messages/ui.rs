mod attachments;
mod events;
mod navigation;
mod organization;
mod search;
mod selection;
mod send_activity;
mod sidebar;
mod thread;
use crate::messages::{
    connection::{self, Command, Event, Failure, Reply, Request},
    model::{Model, outcome_label},
};
use adw::prelude::*;
use gtk::{gio, glib};
use handover_core::*;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
};

pub(crate) fn close_on_escape(window: &gtk::Window) {
    let keys = gtk::EventControllerKey::new();
    let weak = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape {
            if let Some(window) = weak.upgrade() {
                window.close();
            }
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(keys);
}

type Target = (ConversationId, Option<MessageId>);
#[derive(Clone, PartialEq)]
enum SidebarItem {
    Chat(Target),
    Contact(Contact),
    Heading,
}

#[derive(Clone, PartialEq)]
struct RowStamp {
    previous: Option<(String, bool, Option<i64>)>,
    group: bool,
    replies: bool,
    reactions: bool,
    delete_own: bool,
    quote: Option<String>,
    delivery: Option<&'static str>,
    failure: Option<SendFailure>,
    find_query: String,
    unread: bool,
    sender: String,
}

struct RecentThread {
    id: ConversationId,
    messages: Vec<Message>,
    cursor: Option<String>,
}

#[derive(PartialEq)]
struct ChatAppearance {
    title: String,
    date: String,
    unread: bool,
    group: bool,
    photos: Vec<std::sync::Arc<str>>,
    pinned: bool,
    muted: bool,
}

struct SidebarPreview {
    appearance: ChatAppearance,
    row: gtk::ListBoxRow,
    conversation: ConversationId,
    label: glib::WeakRef<gtk::Label>,
    text: String,
}

struct ContextReturn {
    was_context: bool,
    conversation: ConversationId,
    anchor: Option<MessageId>,
    viewport: Option<(MessageId, f64)>,
}

struct UnreadVisit {
    boundary: crate::messages::model::UnreadBoundary,
    first: Option<MessageId>,
    jump: bool,
    pages: u8,
}

pub struct Window {
    pub window: adw::ApplicationWindow,
    model: RefCell<Model>,
    recent_threads: RefCell<VecDeque<RecentThread>>,
    cached_messages: RefCell<BTreeSet<MessageId>>,
    photos: RefCell<crate::messages::contact_photos::ContactPhotos>,
    organization_box: gtk::Box,
    organization_buttons: [gtk::CheckButton; 4],
    delete_conversation_button: gtk::Button,
    organization_updating: Cell<bool>,
    settings_again: Cell<bool>,
    reminder_open: RefCell<Option<ConversationId>>,
    chat_filter: gtk::DropDown,
    selected_messages: RefCell<BTreeSet<MessageId>>,
    selection_mode: Cell<bool>,
    selection_updating: Cell<bool>,
    selection_bar: gtk::Box,
    selection_count: gtk::Label,
    selection_copy: gtk::Button,
    selection_save: gtk::Button,
    reply_focus: RefCell<Option<ConversationId>>,
    media: crate::messages::media::Media,
    commands: tokio::sync::mpsc::Sender<Command>,
    pending: RefCell<BTreeMap<u64, Request>>,
    sequence: Cell<u64>,
    draft_mutations: RefCell<BTreeMap<ConversationId, u64>>,
    search: gtk::SearchEntry,
    new_conversation: gtk::Button,
    find: Rc<crate::messages::conversation_find::Find>,
    accounts: gtk::DropDown,
    list: gtk::ListBox,
    rows: RefCell<Vec<SidebarItem>>,
    sidebar_previews: RefCell<Vec<SidebarPreview>>,
    sidebar_adjustment: gtk::Adjustment,
    sidebar_view_pending: Cell<bool>,
    emoji_chooser: RefCell<Option<(gtk::EmojiChooser, glib::SignalHandlerId)>>,
    sidebar_timer: RefCell<Option<glib::SourceId>>,
    filter: RefCell<Option<MessagingAccountId>>,
    title: gtk::Label,
    subtitle: gtk::Label,
    avatar: adw::Avatar,
    details: gtk::Popover,
    media_button: gtk::Button,
    media_browser: RefCell<Option<glib::WeakRef<gtk::Window>>>,
    connection_status: gtk::Box,
    previewed: RefCell<BTreeSet<ConversationId>>,
    placeholder: gtk::Label,
    reply_row: gtk::Box,
    attachments: RefCell<BTreeMap<ConversationId, crate::messages::attachments::PendingAttachment>>,
    clipboard_files: RefCell<BTreeMap<ConversationId, Vec<tempfile::NamedTempFile>>>,
    paste_pending: Cell<bool>,
    attachment_row: gtk::Box,
    attachment_state: RefCell<BTreeMap<ConversationId, MessageAttachmentDraft>>,
    attachment_binding: RefCell<BTreeMap<ConversationId, (String, String)>>,
    attachment_errors: RefCell<BTreeMap<ConversationId, String>>,
    quotes: RefCell<BTreeMap<MessageId, Option<Message>>>,
    reaction_error: RefCell<Option<(MessageId, String)>>,
    thread: gtk::Box,
    outbox: gtk::Box,
    scroll: gtk::ScrolledWindow,
    stack: gtk::Stack,
    drop_overlay: gtk::Box,
    compose: gtk::TextView,
    send: gtk::Button,
    attach: gtk::Button,
    record_voice: gtk::Button,
    emoji_button: gtk::MenuButton,
    voice_recorder: RefCell<crate::messages::voice_recorder::VoiceRecorder>,
    history_indicator: gtk::Box,
    history_spinner: gtk::Spinner,
    history_label: gtk::Label,
    history_retry: gtk::Button,
    history_error: RefCell<Option<String>>,
    history_cursors: RefCell<VecDeque<String>>,
    history_epoch: Cell<u64>,
    history_epochs: RefCell<BTreeMap<u64, u64>>,
    empty_history_pages: Cell<u8>,
    loading_latest: Cell<bool>,
    jump_pending: Cell<bool>,
    latest: gtk::Button,
    unread_button: gtk::Button,
    unread_visit: RefCell<Option<UnreadVisit>>,
    context_bar: gtk::Box,
    context_back: gtk::Button,
    context_label: gtk::Label,
    context_previous: gtk::Button,
    context_next: gtk::Button,
    context_return: RefCell<Option<ContextReturn>>,
    navigation_target: RefCell<Option<(MessageId, f64)>>,
    preserve_next_history: Cell<bool>,
    restore_history_context: Cell<bool>,
    result_navigation: Cell<Option<i32>>,
    status: gtk::Label,
    typing_indicator: gtk::Label,
    composer_typing: gtk::Label,
    draft_status: gtk::Label,
    reply: gtk::Label,
    reload: gtk::Button,
    banner: adw::Banner,
    previous_results: gtk::Button,
    next_results: gtk::Button,
    rendered: RefCell<Vec<MessageId>>,
    row_stamps: RefCell<BTreeMap<MessageId, RowStamp>>,
    dirty_messages: RefCell<BTreeSet<MessageId>>,
    restoring: Cell<bool>,
    scroll_timer: RefCell<Option<glib::SourceId>>,
    last_read: RefCell<Option<MessageId>>,
    last_typing: RefCell<Option<(ConversationId, std::time::Instant)>>,
    render_revision: Cell<u64>,
    search_request: Cell<Option<u64>>,
    contacts_request: Cell<Option<u64>>,
    updating: Cell<bool>,
    draft_timer: RefCell<Option<glib::SourceId>>,
    search_timer: RefCell<Option<glib::SourceId>>,
    pending_open: RefCell<Option<Target>>,
    pending_start: RefCell<Option<(MessagingAccountId, BTreeSet<String>, std::time::Instant)>>,
    closing: Cell<bool>,
}

struct SidebarWidgets {
    sidebar: gtk::Box,
    scroll: gtk::ScrolledWindow,
    search: gtk::SearchEntry,
    new_conversation: gtk::Button,
    chat_filter: gtk::DropDown,
    list: gtk::ListBox,
    accounts: gtk::DropDown,
    previous: gtk::Button,
    next: gtk::Button,
}

struct ThreadHeaderWidgets {
    handle: gtk::WindowHandle,
    title: gtk::Label,
    subtitle: gtk::Label,
    typing_indicator: gtk::Label,
    avatar: adw::Avatar,
    connection_status: gtk::Box,
    find_button: gtk::Button,
    media_button: gtk::Button,
    details_button: gtk::MenuButton,
    details: gtk::Popover,
}

struct ComposerWidgets {
    clamp: adw::Clamp,
    composer_typing: gtk::Label,
    status: gtk::Label,
    reply: gtk::Label,
    reply_row: gtk::Box,
    cancel_reply: gtk::Button,
    attachment_row: gtk::Box,
    attach: gtk::Button,
    record_voice: gtk::Button,
    emoji_button: gtk::MenuButton,
    compose: gtk::TextView,
    placeholder: gtk::Label,
    send: gtk::Button,
    draft_status: gtk::Label,
    reload: gtk::Button,
}

fn install_window_css(window: &adw::ApplicationWindow) {
    let provider = gtk::CssProvider::new();
    provider.load_from_data(include_str!("style.css"));
    gtk::style_context_add_provider_for_display(
        &gtk::prelude::WidgetExt::display(window),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn build_sidebar() -> SidebarWidgets {
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar.set_width_request(260);
    sidebar.add_css_class("messages-sidebar");
    let sidebar_header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    sidebar_header.add_css_class("app-chrome");
    let sidebar_handle = gtk::WindowHandle::new();
    sidebar_handle.set_child(Some(&sidebar_header));
    let brand = gtk::Label::new(Some("Messages"));
    brand.add_css_class("sidebar-title");
    sidebar_header.append(&brand);
    let sidebar_space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    sidebar_space.set_hexpand(true);
    sidebar_header.append(&sidebar_space);
    let menu = gio::Menu::new();
    menu.append(
        Some("Connect Google Messages…"),
        Some("win.connect-account"),
    );
    menu.append(Some("Reconnect"), Some("win.reconnect"));
    menu.append(Some("Select messages"), Some("win.select-messages"));
    menu.append(Some("Preferences…"), Some("win.preferences"));
    menu.append(
        Some("Reload conversation organization"),
        Some("win.reload-organization"),
    );
    menu.append(Some("Keyboard shortcuts"), Some("win.shortcuts"));
    menu.append(Some("About Handover Messages"), Some("win.about"));
    let new_conversation = gtk::Button::from_icon_name("mail-message-new-symbolic");
    new_conversation.set_tooltip_text(Some("New conversation"));
    new_conversation.add_css_class("flat");
    sidebar_header.append(&new_conversation);
    let menu_button = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .tooltip_text("Main menu")
        .build();
    sidebar_header.append(&menu_button);
    sidebar.append(&sidebar_handle);
    let tools = gtk::Box::new(gtk::Orientation::Vertical, 6);
    tools.add_css_class("sidebar-tools");
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search"));
    search.set_tooltip_text(Some("Search conversations and saved messages · Ctrl+K"));
    tools.append(&search);
    let chat_filter =
        gtk::DropDown::from_strings(&["Chats", "Unread", "Archived", "All conversations"]);
    chat_filter.update_property(&[gtk::accessible::Property::Label("Conversation filter")]);
    chat_filter.set_tooltip_text(Some(
        "Organization on this computer. Search includes archived conversations.",
    ));
    tools.append(&chat_filter);
    sidebar.append(&tools);
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.set_activate_on_single_click(true);
    list.add_css_class("navigation-sidebar");
    list.add_css_class("conversation-list");
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&list)
        .build();
    sidebar.append(&scroll);
    let pagination = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    pagination.set_halign(gtk::Align::Center);
    pagination.set_margin_top(6);
    pagination.set_margin_bottom(6);
    pagination.set_margin_start(10);
    pagination.set_margin_end(10);
    let previous = gtk::Button::with_label("Previous");
    let next = gtk::Button::with_label("More results");
    previous.add_css_class("flat");
    next.add_css_class("flat");
    pagination.append(&previous);
    pagination.append(&next);
    sidebar.append(&pagination);
    let accounts = gtk::DropDown::from_strings(&["All accounts"]);
    accounts.add_css_class("account-picker");
    accounts.set_tooltip_text(Some("Filter conversations by account"));
    let account_area = gtk::Box::new(gtk::Orientation::Vertical, 4);
    account_area.add_css_class("account-area");
    account_area.append(&accounts);
    let filters = gtk::Popover::new();
    let filter_title = gtk::Label::new(Some("Accounts"));
    filter_title.add_css_class("heading");
    filter_title.set_margin_top(12);
    account_area.prepend(&filter_title);
    filters.set_child(Some(&account_area));
    let filter_button = gtk::MenuButton::builder()
        .label("Accounts")
        .tooltip_text("Filter accounts")
        .popover(&filters)
        .build();
    sidebar_header.insert_child_after(&filter_button, Some(&sidebar_space));
    SidebarWidgets {
        sidebar,
        scroll,
        search,
        new_conversation,
        chat_filter,
        list,
        accounts,
        previous,
        next,
    }
}

fn build_thread_header() -> ThreadHeaderWidgets {
    let content_header = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content_header.add_css_class("app-chrome");
    content_header.add_css_class("thread-chrome");
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&content_header));
    let title = gtk::Label::new(None);
    title.set_xalign(0.0);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.add_css_class("contact-name");
    let subtitle = gtk::Label::new(None);
    subtitle.set_xalign(0.0);
    subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
    subtitle.set_single_line_mode(true);
    subtitle.add_css_class("contact-subtitle");
    let typing_indicator = gtk::Label::new(None);
    typing_indicator.add_css_class("typing-indicator");
    typing_indicator.set_xalign(0.0);
    typing_indicator.set_ellipsize(gtk::pango::EllipsizeMode::End);
    typing_indicator.set_max_width_chars(28);
    typing_indicator.set_single_line_mode(true);
    typing_indicator.set_visible(false);
    let identity = gtk::Box::new(gtk::Orientation::Vertical, 2);
    identity.set_valign(gtk::Align::Center);
    identity.append(&title);
    identity.append(&subtitle);
    identity.append(&typing_indicator);
    let avatar = adw::Avatar::new(40, None, true);
    avatar.set_visible(false);
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    heading.append(&avatar);
    heading.append(&identity);
    heading.add_css_class("contact-heading");
    content_header.append(&heading);
    let thread_space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    thread_space.set_hexpand(true);
    content_header.append(&thread_space);
    let connection_status = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    connection_status.set_size_request(6, 6);
    connection_status.set_valign(gtk::Align::Center);
    connection_status.add_css_class("connection-indicator");
    connection_status.update_property(&[gtk::accessible::Property::Label("Connection status")]);
    content_header.append(&connection_status);
    let find_button = gtk::Button::from_icon_name("system-search-symbolic");
    find_button.set_tooltip_text(Some("Find in conversation (Ctrl+F)"));
    find_button.add_css_class("flat");
    content_header.append(&find_button);
    let media_button = gtk::Button::from_icon_name("folder-pictures-symbolic");
    media_button.set_tooltip_text(Some("Photos and files"));
    media_button.add_css_class("flat");
    content_header.append(&media_button);
    let details = gtk::Popover::new();
    let details_button = gtk::MenuButton::builder()
        .label("Details")
        .tooltip_text("Conversation details")
        .popover(&details)
        .build();
    content_header.append(&details_button);
    let window_controls = gtk::WindowControls::new(gtk::PackType::End);
    content_header.append(&window_controls);
    for button in [
        find_button.upcast_ref::<gtk::Widget>(),
        media_button.upcast_ref(),
        details_button.upcast_ref(),
    ] {
        button.set_visible(false);
    }
    ThreadHeaderWidgets {
        handle,
        title,
        subtitle,
        typing_indicator,
        avatar,
        connection_status,
        find_button,
        media_button,
        details_button,
        details,
    }
}

fn build_composer() -> ComposerWidgets {
    let composer_area = gtk::Box::new(gtk::Orientation::Vertical, 6);
    composer_area.add_css_class("composer-area");
    let composer_typing = gtk::Label::new(None);
    composer_typing.add_css_class("typing-indicator");
    composer_typing.add_css_class("composer-typing-indicator");
    composer_typing.set_xalign(0.0);
    composer_typing.set_margin_start(14);
    composer_typing.set_single_line_mode(true);
    composer_typing.set_ellipsize(gtk::pango::EllipsizeMode::End);
    composer_typing.set_visible(false);
    composer_typing.connect_label_notify(|label| {
        label.set_visible(!label.label().is_empty());
    });
    let status = gtk::Label::new(None);
    status.set_xalign(0.5);
    status.set_wrap(true);
    status.add_css_class("composer-note");

    let reply = gtk::Label::new(None);
    reply.set_xalign(0.0);
    reply.set_hexpand(true);
    reply.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let cancel_reply = gtk::Button::from_icon_name("window-close-symbolic");
    cancel_reply.set_tooltip_text(Some("Cancel reply"));
    cancel_reply.add_css_class("flat");
    cancel_reply.add_css_class("circular");
    let reply_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    reply_row.add_css_class("reply-preview");
    reply_row.append(&reply);
    reply_row.append(&cancel_reply);
    composer_area.append(&reply_row);
    let attachment_row = gtk::Box::new(gtk::Orientation::Vertical, 8);
    attachment_row.add_css_class("attachment-preview");
    composer_area.append(&attachment_row);
    let composer = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    composer.add_css_class("composer");
    let attach = gtk::Button::from_icon_name("list-add-symbolic");
    attach.set_tooltip_text(Some("Attach a file"));
    attach.add_css_class("flat");
    attach.add_css_class("circular");
    attach.set_valign(gtk::Align::End);
    let record_voice = gtk::Button::from_icon_name("audio-input-microphone-symbolic");
    record_voice.set_tooltip_text(Some("Record voice message"));
    record_voice.add_css_class("flat");
    record_voice.add_css_class("circular");
    record_voice.set_valign(gtk::Align::End);
    let emoji_button = gtk::MenuButton::builder()
        .icon_name("face-smile-symbolic")
        .tooltip_text("Insert emoji")
        .valign(gtk::Align::End)
        .build();
    emoji_button.add_css_class("flat");
    emoji_button.add_css_class("circular");
    let composer_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    composer_row.add_css_class("composer-row");
    composer_row.append(&attach);
    composer_row.append(&record_voice);
    composer_row.append(&emoji_button);
    let compose = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(8)
        .right_margin(8)
        .build();
    compose.update_property(&[gtk::accessible::Property::Label("Message")]);
    compose.set_tooltip_text(Some("Enter to send · Shift+Enter for a new line"));
    let compose_scroll = gtk::ScrolledWindow::builder()
        .min_content_height(18)
        .max_content_height(160)
        .vscrollbar_policy(gtk::PolicyType::External)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&compose)
        .build();
    let overlay = gtk::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_child(Some(&compose_scroll));
    let placeholder = gtk::Label::new(Some("Message"));
    placeholder.add_css_class("composer-placeholder");
    placeholder.set_halign(gtk::Align::Start);
    placeholder.set_valign(gtk::Align::Center);
    placeholder.set_can_target(false);
    overlay.add_overlay(&placeholder);
    composer.append(&overlay);
    let send = gtk::Button::from_icon_name("go-up-symbolic");
    send.set_tooltip_text(Some("Send message · Enter"));
    send.add_css_class("suggested-action");
    send.add_css_class("circular");
    send.set_valign(gtk::Align::End);
    composer.append(&send);
    let composer_column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    composer_column.set_hexpand(true);
    composer_column.append(&composer_typing);
    composer_column.append(&composer);
    composer_row.append(&composer_column);
    composer_area.append(&composer_row);
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let draft_status = gtk::Label::new(None);
    draft_status.set_xalign(0.0);
    draft_status.set_hexpand(true);
    draft_status.set_wrap(true);
    draft_status.add_css_class("composer-note");
    let reload = gtk::Button::with_label("Reload saved draft");
    reload.add_css_class("flat");
    footer.append(&draft_status);
    footer.append(&status);
    footer.append(&reload);
    composer_area.append(&footer);
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(840);
    clamp.set_tightening_threshold(600);
    clamp.set_child(Some(&composer_area));
    ComposerWidgets {
        clamp,
        composer_typing,
        status,
        reply,
        reply_row,
        cancel_reply,
        attachment_row,
        attach,
        record_voice,
        emoji_button,
        compose,
        placeholder,
        send,
        draft_status,
        reload,
    }
}

impl Window {
    pub fn new(application: &adw::Application) -> Rc<Self> {
        let window = adw::ApplicationWindow::builder()
            .application(application)
            .title("Handover Messages")
            .default_width(1160)
            .default_height(780)
            .width_request(740)
            .height_request(480)
            .build();
        window.add_css_class("handover-messages");
        install_window_css(&window);
        let toolbar = adw::ToolbarView::new();
        let banner = adw::Banner::new("Handover is offline. Reconnecting…");
        toolbar.add_top_bar(&banner);
        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_position(300);
        paned.set_resize_start_child(false);
        paned.set_shrink_start_child(false);
        let sidebar = build_sidebar();
        paned.set_start_child(Some(&sidebar.sidebar));
        let composer = build_composer();
        let find = crate::messages::conversation_find::Find::new(
            handover_ipc::socket_path().expect("runtime directory"),
            &composer.compose,
        );
        let content = adw::ToolbarView::new();
        content.add_css_class("conversation-pane");
        content.set_hexpand(true);
        let header = build_thread_header();
        content.add_top_bar(&header.handle);
        content.add_top_bar(&find.bar);
        let context_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        context_bar.add_css_class("message-context-bar");
        let context_back = gtk::Button::with_label("Back to conversation");
        context_back.add_css_class("flat");
        context_back.set_tooltip_text(Some("Return to where you left off (Alt+Left)"));
        let context_label = gtk::Label::new(None);
        context_label.set_hexpand(true);
        context_label.set_xalign(0.0);
        context_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        context_label.add_css_class("dim-label");
        let context_previous = gtk::Button::from_icon_name("go-up-symbolic");
        context_previous.add_css_class("flat");
        context_previous.set_tooltip_text(Some("Previous search result"));
        let context_next = gtk::Button::from_icon_name("go-down-symbolic");
        context_next.add_css_class("flat");
        context_next.set_tooltip_text(Some("Next search result"));
        context_bar.append(&context_back);
        context_bar.append(&context_label);
        context_bar.append(&context_previous);
        context_bar.append(&context_next);
        context_bar.set_visible(false);
        content.add_top_bar(&context_bar);
        let organization_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let local = gtk::Label::new(Some("Only on this computer"));
        local.add_css_class("caption");
        local.add_css_class("dim-label");
        organization_box.append(&local);
        let organization_buttons = [
            gtk::CheckButton::with_label("Pin conversation"),
            gtk::CheckButton::with_label("Archive here"),
            gtk::CheckButton::with_label("Mute desktop alerts"),
            gtk::CheckButton::with_label("Mark unread here"),
        ];
        for button in &organization_buttons {
            organization_box.append(button);
        }
        organization_buttons[3].set_tooltip_text(Some(
            "A local unread reminder. This does not change the phone's reported read state.",
        ));
        let selection_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        selection_bar.add_css_class("selection-bar");
        let selection_count = gtk::Label::new(Some("0 selected"));
        selection_count.set_hexpand(true);
        selection_count.set_xalign(0.0);
        let selection_all = gtk::Button::with_label("Select all");
        let selection_copy = gtk::Button::with_label("Copy");
        let selection_save = gtk::Button::with_label("Save files");
        let selection_done = gtk::Button::with_label("Done");
        for button in [&selection_all, &selection_copy, &selection_save] {
            button.add_css_class("flat");
        }
        selection_done.add_css_class("suggested-action");
        selection_bar.append(&selection_count);
        for button in [
            &selection_all,
            &selection_copy,
            &selection_save,
            &selection_done,
        ] {
            selection_bar.append(button);
        }
        selection_bar.set_visible(false);
        content.add_top_bar(&selection_bar);
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 12);
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        let icon = gtk::Image::from_icon_name("chat-message-new-symbolic");
        icon.set_pixel_size(36);
        icon.add_css_class("dim-label");
        empty.append(&icon);
        let welcome = gtk::Label::new(Some("Choose a conversation"));
        welcome.add_css_class("empty-title");
        empty.append(&welcome);
        let help = gtk::Label::new(Some("Your messages, photos and files appear here."));
        help.add_css_class("dim-label");
        empty.append(&help);
        stack.add_named(&empty, Some("empty"));
        stack.connect_visible_child_name_notify({
            let find = header.find_button.clone();
            let media = header.media_button.clone();
            let details = header.details_button.clone();
            move |stack| {
                let thread_visible = stack.visible_child_name().as_deref() == Some("thread");
                find.set_visible(thread_visible);
                media.set_visible(thread_visible);
                details.set_visible(thread_visible);
            }
        });
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let thread = gtk::Box::new(gtk::Orientation::Vertical, 0);
        thread.add_css_class("message-thread");
        thread.set_valign(gtk::Align::End);
        let clamp = adw::Clamp::new();
        clamp.set_maximum_size(840);
        clamp.set_tightening_threshold(600);
        let outbox = gtk::Box::new(gtk::Orientation::Vertical, 6);
        outbox.add_css_class("send-activity");
        outbox.set_visible(false);
        clamp.set_child(Some(&thread));
        clamp.set_vexpand(true);
        let scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();
        let viewport = gtk::Overlay::new();
        viewport.set_vexpand(true);
        viewport.set_child(Some(&scroll));
        let history_indicator = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        history_indicator.add_css_class("history-indicator");
        history_indicator.set_halign(gtk::Align::Center);
        history_indicator.set_valign(gtk::Align::Start);
        history_indicator.set_margin_top(10);
        let history_spinner = gtk::Spinner::new();
        let history_label = gtk::Label::new(None);
        history_label.set_wrap(true);
        history_label.set_max_width_chars(32);
        let history_retry = gtk::Button::with_label("Retry");
        history_retry.add_css_class("flat");
        history_indicator.append(&history_spinner);
        history_indicator.append(&history_label);
        history_indicator.append(&history_retry);
        viewport.add_overlay(&history_indicator);
        let latest = gtk::Button::with_label("Latest messages ↓");
        latest.add_css_class("jump-latest");
        latest.set_tooltip_text(Some("Jump to the latest messages"));
        latest.set_halign(gtk::Align::End);
        latest.set_valign(gtk::Align::End);
        latest.set_margin_end(24);
        latest.set_margin_bottom(10);
        viewport.add_overlay(&latest);
        let unread_button = gtk::Button::with_label("First unread ↑");
        unread_button.add_css_class("jump-latest");
        unread_button.set_tooltip_text(Some(
            "Jump to the unread boundary from when you opened this conversation",
        ));
        unread_button.set_halign(gtk::Align::Start);
        unread_button.set_valign(gtk::Align::End);
        unread_button.set_margin_start(24);
        unread_button.set_margin_bottom(10);
        unread_button.set_visible(false);
        viewport.add_overlay(&unread_button);
        body.append(&viewport);
        let activity_clamp = adw::Clamp::new();
        activity_clamp.set_maximum_size(840);
        activity_clamp.set_tightening_threshold(600);
        activity_clamp.set_child(Some(&outbox));
        body.append(&activity_clamp);
        body.append(&composer.clamp);
        stack.add_named(&body, Some("thread"));
        let drop_overlay = gtk::Box::new(gtk::Orientation::Vertical, 8);
        drop_overlay.add_css_class("messages-drop-overlay");
        drop_overlay.set_halign(gtk::Align::Fill);
        drop_overlay.set_valign(gtk::Align::Fill);
        drop_overlay.set_can_target(false);
        drop_overlay.set_visible(false);
        let drop_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        drop_card.add_css_class("messages-drop-card");
        drop_card.set_halign(gtk::Align::Center);
        drop_card.set_valign(gtk::Align::Center);
        drop_card.set_vexpand(true);
        let drop_icon = gtk::Image::from_icon_name("mail-attachment-symbolic");
        drop_icon.set_pixel_size(34);
        drop_card.append(&drop_icon);
        let drop_title = gtk::Label::new(Some("Drop files to attach"));
        drop_title.add_css_class("empty-title");
        drop_card.append(&drop_title);
        let drop_sub = gtk::Label::new(Some("Up to 10 files at a time"));
        drop_sub.add_css_class("dim-label");
        drop_card.append(&drop_sub);
        drop_overlay.append(&drop_card);
        let content_overlay = gtk::Overlay::new();
        content_overlay.set_child(Some(&stack));
        content_overlay.add_overlay(&drop_overlay);
        content.set_content(Some(&content_overlay));
        paned.set_end_child(Some(&content));
        toolbar.set_content(Some(&paned));
        window.set_content(Some(&toolbar));
        let path = handover_ipc::socket_path()
            .unwrap_or_else(|_| std::path::PathBuf::from("/nonexistent/handover.sock"));
        let (commands, events) = connection::start(path);
        let this = Rc::new(Self {
            window,
            model: RefCell::new(Model::default()),
            recent_threads: RefCell::new(VecDeque::new()),
            cached_messages: RefCell::new(BTreeSet::new()),
            photos: RefCell::new(crate::messages::contact_photos::ContactPhotos::default()),
            organization_box,
            organization_buttons,
            delete_conversation_button: {
                let button = gtk::Button::with_label("Delete conversation…");
                button.add_css_class("flat");
                button.add_css_class("error");
                button
            },
            organization_updating: Cell::new(false),
            settings_again: Cell::new(false),
            reminder_open: RefCell::new(None),
            chat_filter: sidebar.chat_filter,
            selected_messages: RefCell::new(BTreeSet::new()),
            selection_mode: Cell::new(false),
            selection_updating: Cell::new(false),
            selection_bar,
            selection_count,
            selection_copy,
            selection_save,
            reply_focus: RefCell::new(None),
            media: crate::messages::media::Media::new(),
            commands,
            pending: RefCell::new(BTreeMap::new()),
            sequence: Cell::new(0),
            draft_mutations: RefCell::new(BTreeMap::new()),
            search: sidebar.search,
            new_conversation: sidebar.new_conversation,
            find,
            accounts: sidebar.accounts,
            list: sidebar.list,
            rows: RefCell::new(vec![]),
            sidebar_previews: RefCell::new(vec![]),
            sidebar_adjustment: sidebar.scroll.vadjustment(),
            sidebar_view_pending: Cell::default(),
            emoji_chooser: RefCell::default(),
            sidebar_timer: RefCell::new(None),
            filter: RefCell::new(None),
            title: header.title,
            subtitle: header.subtitle,
            avatar: header.avatar,
            details: header.details,
            media_button: header.media_button,
            media_browser: RefCell::new(None),
            connection_status: header.connection_status,
            previewed: RefCell::new(BTreeSet::new()),
            placeholder: composer.placeholder,
            reply_row: composer.reply_row,
            attachments: RefCell::new(BTreeMap::new()),
            clipboard_files: RefCell::new(BTreeMap::new()),
            paste_pending: Cell::new(false),
            attachment_row: composer.attachment_row,
            attachment_state: RefCell::new(BTreeMap::new()),
            attachment_binding: RefCell::new(BTreeMap::new()),
            attachment_errors: RefCell::new(BTreeMap::new()),
            quotes: RefCell::new(BTreeMap::new()),
            reaction_error: RefCell::new(None),
            thread,
            outbox,
            scroll,
            stack,
            drop_overlay,
            compose: composer.compose,
            send: composer.send,
            attach: composer.attach,
            record_voice: composer.record_voice,
            emoji_button: composer.emoji_button,
            voice_recorder: RefCell::new(crate::messages::voice_recorder::VoiceRecorder::new()),
            history_indicator,
            history_spinner,
            history_label,
            history_retry,
            history_error: RefCell::new(None),
            history_cursors: RefCell::new(VecDeque::new()),
            history_epoch: Cell::new(0),
            history_epochs: RefCell::new(BTreeMap::new()),
            empty_history_pages: Cell::new(0),
            loading_latest: Cell::new(false),
            jump_pending: Cell::new(false),
            latest,
            unread_button,
            unread_visit: RefCell::new(None),
            context_bar,
            context_back,
            context_label,
            context_previous,
            context_next,
            context_return: RefCell::new(None),
            navigation_target: RefCell::new(None),
            preserve_next_history: Cell::new(false),
            restore_history_context: Cell::new(false),
            result_navigation: Cell::new(None),
            status: composer.status,
            typing_indicator: header.typing_indicator,
            composer_typing: composer.composer_typing,
            draft_status: composer.draft_status,
            reply: composer.reply,
            reload: composer.reload,
            banner,
            previous_results: sidebar.previous,
            next_results: sidebar.next,
            rendered: RefCell::new(vec![]),
            row_stamps: RefCell::new(BTreeMap::new()),
            dirty_messages: RefCell::new(BTreeSet::new()),
            restoring: Cell::new(false),
            scroll_timer: RefCell::new(None),
            last_read: RefCell::new(None),
            last_typing: RefCell::new(None),
            render_revision: Cell::new(0),
            search_request: Cell::new(None),
            contacts_request: Cell::new(None),
            updating: Cell::new(false),
            draft_timer: RefCell::new(None),
            search_timer: RefCell::new(None),
            pending_open: RefCell::new(None),
            pending_start: RefCell::new(None),
            closing: Cell::new(false),
        });
        this.start_event_loop(events);
        this.wire_sidebar_signals(&sidebar.scroll);
        this.wire_thread_signals(
            &header.find_button,
            &selection_all,
            &selection_done,
            &composer.cancel_reply,
        );
        this.wire_window_signals();
        this.render_sidebar();
        this.render_status();
        this
    }

    fn start_event_loop(self: &Rc<Self>, events: async_channel::Receiver<Event>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut turn = std::time::Instant::now();
            while let Ok(event) = events.recv().await {
                let Some(this) = weak.upgrade() else {
                    break;
                };
                this.event(event);
                // A continuously ready channel must still let GTK dispatch
                // input, redraws, and the compositor's responsiveness checks.
                if turn.elapsed() >= std::time::Duration::from_millis(8) {
                    glib::timeout_future(std::time::Duration::from_millis(1)).await;
                    turn = std::time::Instant::now();
                }
            }
        });
    }

    fn wire_sidebar_signals(self: &Rc<Self>, sidebar_scroll: &gtk::ScrolledWindow) {
        let weak = Rc::downgrade(self);
        sidebar_scroll.vadjustment().connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.queue_sidebar_view();
            }
        });
        let weak = Rc::downgrade(self);
        sidebar_scroll
            .vadjustment()
            .connect_value_changed(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.queue_sidebar_view();
                    this.media.refresh();
                }
            });
        let weak = Rc::downgrade(self);
        self.new_conversation.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open_new_conversation_dialog();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.search_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.accounts.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                if this.updating.get() {
                    return;
                }
                let selected = this.accounts.selected();
                *this.filter.borrow_mut() = selected.checked_sub(1).and_then(|index| {
                    this.model
                        .borrow()
                        .accounts
                        .get(index as usize)
                        .map(|a| a.id.clone())
                });
                this.result_navigation.set(None);
                this.model.borrow_mut().offset = 0;
                let deferred = Rc::downgrade(&this);
                glib::idle_add_local_once(move || {
                    if let Some(this) = deferred.upgrade() {
                        this.render_sidebar();
                        this.search_now();
                    }
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.chat_filter.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade()
                && !this.updating.get()
            {
                this.render_sidebar();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                let first = this
                    .rows
                    .borrow()
                    .iter()
                    .position(|item| !matches!(item, SidebarItem::Heading));
                if let Some(index) = first
                    && let Some(row) = this.list.row_at_index(index as i32)
                {
                    this.list.select_row(Some(&row));
                    this.list.emit_by_name::<()>("row-activated", &[&row]);
                } else if !this.model.borrow().query.trim().is_empty() {
                    this.result_navigation.set(Some(1));
                    this.search_now();
                }
            }
        });
        let search_keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        search_keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Down
                && let Some(this) = weak.upgrade()
            {
                let first = this
                    .rows
                    .borrow()
                    .iter()
                    .position(|item| !matches!(item, SidebarItem::Heading));
                if let Some(index) = first
                    && let Some(row) = this.list.row_at_index(index as i32)
                {
                    this.list.select_row(Some(&row));
                    row.grab_focus();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        self.search.add_controller(search_keys);
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(this) = weak.upgrade() {
                let target = this.rows.borrow().get(row.index() as usize).cloned();
                if let Some(SidebarItem::Contact(contact)) = &target {
                    this.show_contact(contact);
                }
                if let Some(SidebarItem::Chat((id, anchor))) = target {
                    if let Some(anchor) = anchor {
                        this.open_search_result(anchor);
                    } else {
                        this.open(id, None);
                    }
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.previous_results.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let offset = this.model.borrow().offset.saturating_sub(25);
                this.result_navigation.set(None);
                this.model.borrow_mut().offset = offset;
                this.search_now();
            }
        });
        let weak = Rc::downgrade(self);
        self.next_results.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade()
                && this.model.borrow().more
            {
                this.result_navigation.set(None);
                this.model.borrow_mut().offset += 25;
                this.search_now();
            }
        });
    }

    fn wire_thread_signals(
        self: &Rc<Self>,
        find_button: &gtk::Button,
        selection_all: &gtk::Button,
        selection_done: &gtk::Button,
        cancel_reply: &gtk::Button,
    ) {
        let weak = Rc::downgrade(self);
        self.find.set_on_select(move |id| {
            if let Some(this) = weak.upgrade() {
                this.open_search_result(id);
                this.find.entry.grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        self.find.set_on_query(move |_| {
            if let Some(this) = weak.upgrade() {
                this.render_thread();
            }
        });
        let weak = Rc::downgrade(self);
        find_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.find.show();
            }
        });
        for (index, button) in self.organization_buttons.iter().enumerate() {
            let weak = Rc::downgrade(self);
            button.connect_toggled(move |button| {
                if let Some(this) = weak.upgrade()
                    && !this.organization_updating.get()
                {
                    this.change_organization(index, button.is_active());
                }
            });
        }
        for (button, action) in [
            (selection_all, 0),
            (&self.selection_copy, 1),
            (&self.selection_save, 2),
            (selection_done, 3),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    match action {
                        0 => this.select_all_messages(),
                        1 => this.copy_selected_messages(),
                        2 => this.save_selected_files(),
                        _ => this.end_selection(),
                    }
                }
            });
        }
        let selection_keys = gtk::EventControllerKey::new();
        selection_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        selection_keys.connect_key_pressed(move |_, key, _, state| {
            if let Some(this) = weak.upgrade()
                && this.selection_mode.get()
            {
                if key == gtk::gdk::Key::Escape {
                    this.end_selection();
                    return glib::Propagation::Stop;
                }
                if key == gtk::gdk::Key::a && state.contains(gtk::gdk::ModifierType::CONTROL_MASK) {
                    this.select_all_messages();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(selection_keys);
        let weak = Rc::downgrade(self);
        self.context_back.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.return_to_conversation();
            }
        });
        let weak = Rc::downgrade(self);
        self.delete_conversation_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.details.popdown();
                let id = this.model.borrow().selected.clone();
                if let Some(id) = id {
                    this.confirm_delete_conversation(id);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.context_previous.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.navigate_search_result(-1);
            }
        });
        let weak = Rc::downgrade(self);
        self.context_next.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.navigate_search_result(1);
            }
        });
        let weak = Rc::downgrade(self);
        self.unread_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.jump_unread();
            }
        });
        let weak = Rc::downgrade(self);
        self.scroll.vadjustment().connect_value_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.scrolled();
            }
        });
        let weak = Rc::downgrade(self);
        self.history_retry.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.history_error.borrow_mut().take();
                this.history_cursors.borrow_mut().clear();
                this.empty_history_pages.set(0);
                if this.model.borrow().messages.is_empty() {
                    let selected = this.model.borrow().selected.clone();
                    if let Some(selected) = selected {
                        let anchor = this.model.borrow().anchor.clone();
                        this.open(selected, anchor);
                    }
                } else {
                    this.load_older(true);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.latest.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Some(visit) = this.unread_visit.borrow_mut().as_mut() {
                    visit.jump = false;
                }
                this.navigation_target.borrow_mut().take();
                let id = this.model.borrow().selected.clone();
                if let Some(id) = id {
                    if this.model.borrow().anchor.is_none() && !this.model.borrow().newer_gap {
                        this.model.borrow_mut().browsing_older = false;
                        this.to_end();
                    } else {
                        this.open(id, None);
                    }
                }
            }
        });
        self.media_button.connect_clicked({
            let weak = Rc::downgrade(self);
            move |_| {
                if let Some(this) = weak.upgrade() {
                    if let Some(browser) = this
                        .media_browser
                        .borrow()
                        .as_ref()
                        .and_then(|window| window.upgrade())
                        .filter(|window| window.is_visible())
                    {
                        browser.close();
                    }
                    let model = this.model.borrow();
                    if let (Some(id), Ok(path)) =
                        (model.selected.clone(), handover_ipc::socket_path())
                    {
                        let browser = crate::messages::media_browser::open(
                            &this.window,
                            &this.media,
                            &model.messages,
                            id,
                            path,
                            {
                                let weak = Rc::downgrade(&this);
                                Rc::new(move |target| {
                                    if let Some(this) = weak.upgrade() {
                                        this.find.close();
                                        this.search.set_text("");
                                        this.search_changed();
                                        this.open_search_result(target);
                                    }
                                })
                            },
                        );
                        *this.media_browser.borrow_mut() = Some(browser.downgrade());
                    }
                }
            }
        });
        self.wire_composer_signals(cancel_reply);
    }

    // One lazily populated native picker per window. Remove the previous
    // callback before reparenting so insertion and reactions never overlap.
    fn bind_emoji(
        self: &Rc<Self>,
        button: &gtk::MenuButton,
        picked: impl Fn(&Rc<Self>, &str) + 'static,
    ) {
        let weak = Rc::downgrade(self);
        let picked = Rc::new(picked);
        button.set_create_popup_func(move |button| {
            let Some(this) = weak.upgrade() else { return };
            let chooser = if let Some((chooser, signal)) = this.emoji_chooser.take() {
                chooser.disconnect(signal);
                if let Some(owner) = chooser.parent().and_downcast::<gtk::MenuButton>() {
                    owner.set_popover(gtk::Popover::NONE);
                }
                chooser
            } else {
                gtk::EmojiChooser::new()
            };
            let weak = weak.clone();
            let picked = picked.clone();
            let signal = chooser.connect_emoji_picked(move |chooser, emoji| {
                chooser.popdown();
                if let Some(this) = weak.upgrade() {
                    picked(&this, emoji);
                }
            });
            button.set_popover(Some(&chooser));
            this.emoji_chooser.replace(Some((chooser, signal)));
        });
    }

    fn wire_composer_signals(self: &Rc<Self>, cancel_reply: &gtk::Button) {
        self.bind_emoji(&self.emoji_button, |this, emoji| {
            if this.compose.is_sensitive() && this.compose.is_editable() {
                this.compose.buffer().insert_at_cursor(emoji);
                this.compose.grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        self.compose.buffer().connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.edited();
            }
        });
        let weak = Rc::downgrade(self);
        self.send.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.send_text();
            }
        });
        let composing = Rc::new(Cell::new(false));
        self.compose.connect_preedit_changed({
            let composing = composing.clone();
            move |_, text| composing.set(!text.is_empty())
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let no_mods = !modifiers.intersects(
                gtk::gdk::ModifierType::SHIFT_MASK
                    | gtk::gdk::ModifierType::CONTROL_MASK
                    | gtk::gdk::ModifierType::ALT_MASK
                    | gtk::gdk::ModifierType::SUPER_MASK,
            );
            if key == gtk::gdk::Key::Escape
                && no_mods
                && !composing.get()
                && let Some(this) = weak.upgrade()
                && this.reply_row.is_visible()
            {
                this.set_reply(None);
                return glib::Propagation::Stop;
            }
            if matches!(key, gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter)
                && no_mods
                && !composing.get()
            {
                if let Some(this) = weak.upgrade() {
                    this.send_text();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.compose.add_controller(keys);
        let weak = Rc::downgrade(self);
        self.attach.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.attach_file();
            }
        });
        let weak = Rc::downgrade(self);
        self.record_voice.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.toggle_voice_recording();
            }
        });
        let weak = Rc::downgrade(self);
        self.compose.connect_paste_clipboard(move |compose| {
            let clipboard = compose.clipboard();
            let formats = clipboard.formats();
            if formats.contains_type(gtk::gdk::Texture::static_type())
                || formats.contains_type(gtk::gdk::FileList::static_type())
                || formats.contain_mime_type("text/uri-list")
                || formats
                    .mime_types()
                    .iter()
                    .any(|mime| mime.starts_with("image/"))
            {
                compose.stop_signal_emission_by_name("paste-clipboard");
                if let Some(this) = weak.upgrade() {
                    this.paste_image(clipboard);
                }
            }
        });
        let weak = Rc::downgrade(self);
        cancel_reply.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.set_reply(None);
            }
        });
        let weak = Rc::downgrade(self);
        self.reload.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let id = this.model.borrow().selected.clone();
                if let Some(id) = id {
                    this.model.borrow_mut().drafts.remove(&id);
                    this.request(Request::Draft(id));
                }
            }
        });
        let drop_target = gtk::DropTarget::new(
            gtk::gdk::FileList::static_type(),
            gtk::gdk::DragAction::COPY,
        );
        {
            let weak = Rc::downgrade(self);
            drop_target.connect_enter(move |_, _, _| {
                if let Some(this) = weak.upgrade()
                    && this.model.borrow().selected.is_some()
                {
                    this.drop_overlay.set_visible(true);
                    return gtk::gdk::DragAction::COPY;
                }
                gtk::gdk::DragAction::empty()
            });
        }
        {
            let weak = Rc::downgrade(self);
            drop_target.connect_leave(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.drop_overlay.set_visible(false);
                }
            });
        }
        let weak = Rc::downgrade(self);
        drop_target.connect_drop(move |_, value, _, _| {
            let Some(this) = weak.upgrade() else {
                return false;
            };
            this.drop_overlay.set_visible(false);
            let Ok(files) = value.get::<gtk::gdk::FileList>() else {
                return false;
            };
            let files = files.files();
            if files.is_empty() || files.len() > 10 {
                this.model.borrow_mut().notice = "Attach up to 10 files at a time.".into();
                this.render_status();
                return false;
            }
            let id = this.model.borrow().selected.clone();
            id.is_some_and(|id| this.stage_files(id, &files))
        });
        self.stack.add_controller(drop_target);
    }

    fn wire_window_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                if !this.window.is_active() {
                    this.last_read.borrow_mut().take();
                }
                this.mark_read();
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            if let Some(this) = weak.upgrade() {
                if this.paste_pending.get() || this.any_attachment_saving() {
                    this.closing.set(true);
                    this.save_drafts();
                    return glib::Propagation::Stop;
                }
                if this
                    .attachments
                    .borrow()
                    .keys()
                    .any(|id| this.unsaved_attachment(id))
                    || this.attachment_errors.borrow().keys().any(|id| {
                        this.attachment_state
                            .borrow()
                            .get(id)
                            .is_some_and(|state| state.attachment.is_some())
                    })
                {
                    this.unsaved_dialog();
                    return glib::Propagation::Stop;
                }
                if this
                    .model
                    .borrow()
                    .drafts
                    .values()
                    .any(|draft| draft.dirty || draft.saving)
                {
                    if !this.model.borrow().connected
                        || this
                            .model
                            .borrow()
                            .drafts
                            .values()
                            .any(|draft| !draft.error.is_empty())
                    {
                        this.unsaved_dialog();
                        return glib::Propagation::Stop;
                    }
                    this.closing.set(true);
                    this.save_drafts();
                    this.render_status();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        for (name, callback) in [
            ("search", 0),
            ("send", 1),
            ("previous", 2),
            ("next", 3),
            ("connect-account", 4),
            ("about", 5),
            ("find", 6),
            ("reconnect", 7),
            ("back-context", 8),
            ("select-messages", 9),
            ("shortcuts", 10),
            ("reload-organization", 11),
            ("new-conversation", 12),
        ] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    match callback {
                        0 => {
                            this.search.grab_focus();
                            this.search.select_region(0, -1);
                        }
                        1 => this.send_text(),
                        2 => this.navigate(-1),
                        3 => this.navigate(1),
                        4 => this.connect_account(),
                        6 => this.find.show(),
                        7 => this.reconnect(),
                        8 => this.return_to_conversation(),
                        9 => {
                            if this.selection_mode.get() {
                                this.end_selection();
                            } else {
                                this.selection_mode.set(true);
                                this.render_selection();
                            }
                        }
                        10 => this.show_shortcuts(),
                        11 => {
                            this.request(Request::Settings);
                        }
                        12 => {
                            if this.new_conversation.is_sensitive() {
                                this.open_new_conversation_dialog();
                            }
                        }
                        _ => this.about(),
                    }
                }
            });
            self.window.add_action(&action);
        }
        let preferences = gio::SimpleAction::new("preferences", None);
        let weak = Rc::downgrade(self);
        preferences.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.show_preferences();
            }
        });
        self.window.add_action(&preferences);
    }

    fn show_preferences(self: &Rc<Self>) {
        let prefs = handover_core::DesktopSettings::load();
        #[allow(deprecated)]
        let dialog = adw::PreferencesWindow::builder()
            .title("Preferences")
            .transient_for(&self.window)
            .modal(true)
            .default_width(520)
            .default_height(460)
            .search_enabled(false)
            .build();

        let page = adw::PreferencesPage::new();
        page.set_title("Messages");
        page.set_icon_name(Some("user-available-symbolic"));

        let accounts_group = adw::PreferencesGroup::builder()
            .title("Accounts")
            .description("Manage connected Google Messages accounts")
            .build();
        let (connected, accounts) = {
            let model = self.model.borrow();
            (model.connected, model.accounts.clone())
        };
        if accounts.is_empty() {
            let empty_row = adw::ActionRow::builder()
                .title("No accounts connected")
                .subtitle("Connect Google Messages to send and receive texts from this computer.")
                .build();
            accounts_group.add(&empty_row);
        } else {
            for account in accounts {
                let status = match (account.connected, account.authenticated) {
                    (true, true) => "Online",
                    (true, false) => "Pairing",
                    (false, _) => "Offline",
                };
                let row = adw::ActionRow::builder()
                    .title(&account.label)
                    .subtitle(format!("{status} · {}", account.id))
                    .build();
                let sync_button = gtk::Button::with_label("Sync");
                sync_button.set_valign(gtk::Align::Center);
                sync_button.set_sensitive(connected);
                let weak = Rc::downgrade(self);
                let sync_id = account.id.clone();
                sync_button.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        this.request(Request::Sync(sync_id.clone()));
                    }
                });
                row.add_suffix(&sync_button);

                let logout_button = gtk::Button::with_label("Sign out");
                logout_button.add_css_class("destructive-action");
                logout_button.set_valign(gtk::Align::Center);
                logout_button.set_sensitive(connected);
                let weak = Rc::downgrade(self);
                let dialog_weak = dialog.downgrade();
                let logout_id = account.id.clone();
                let logout_label = account.label.clone();
                logout_button.connect_clicked(move |_| {
                    let Some(parent) = dialog_weak.upgrade() else {
                        return;
                    };
                    let confirm = adw::MessageDialog::new(
                        Some(&parent),
                        Some(&format!("Sign out of {logout_label}?")),
                        Some(crate::messages::SIGN_OUT_NOTICE),
                    );
                    confirm.add_response("cancel", "Cancel");
                    confirm.add_response("logout", "Sign out");
                    confirm.set_response_appearance("logout", adw::ResponseAppearance::Destructive);
                    confirm.set_default_response(Some("cancel"));
                    confirm.set_close_response("cancel");
                    let weak = weak.clone();
                    let dialog_weak = dialog_weak.clone();
                    let logout_id = logout_id.clone();
                    confirm.connect_response(None, move |_, response| {
                        if response == "logout"
                            && let Some(this) = weak.upgrade()
                        {
                            this.request(Request::Logout(logout_id.clone()));
                            if let Some(dialog) = dialog_weak.upgrade() {
                                dialog.close();
                            }
                        }
                    });
                    confirm.present();
                });
                row.add_suffix(&logout_button);
                accounts_group.add(&row);
            }
        }
        let connect_row = adw::ActionRow::builder()
            .title("Connect Google Messages…")
            .subtitle("Pair or sign in with a Google Messages account")
            .activatable(true)
            .build();
        connect_row.add_suffix(&gtk::Image::from_icon_name("list-add-symbolic"));
        let weak = Rc::downgrade(self);
        let dialog_weak = dialog.downgrade();
        connect_row.connect_activated(move |_| {
            if let Some(dialog) = dialog_weak.upgrade() {
                dialog.close();
            }
            if let Some(this) = weak.upgrade() {
                this.connect_account();
            }
        });
        accounts_group.add(&connect_row);
        page.add(&accounts_group);

        let attachments_group = adw::PreferencesGroup::builder()
            .title("Attachments")
            .description("Control how incoming media and files are handled")
            .build();
        let auto_download = adw::SwitchRow::builder()
            .title("Auto-download attachments")
            .subtitle("Automatically download incoming photos, voice notes, and files")
            .active(prefs.auto_download_media)
            .build();
        let weak = Rc::downgrade(self);
        auto_download.connect_active_notify(move |row| {
            let mut settings = handover_core::DesktopSettings::load();
            settings.auto_download_media = row.is_active();
            if settings.save().is_err()
                && let Some(this) = weak.upgrade()
            {
                this.model.borrow_mut().notice = "Could not save preferences.".into();
                this.render_status();
            }
        });
        attachments_group.add(&auto_download);
        page.add(&attachments_group);

        let notif_group = adw::PreferencesGroup::builder()
            .title("Notifications")
            .description("Desktop notification actions for incoming messages")
            .build();
        let inline_reply = adw::SwitchRow::builder()
            .title("Inline reply on notifications")
            .subtitle("Reply directly from desktop notification toasts when supported")
            .active(prefs.inline_reply_messages)
            .build();
        let weak = Rc::downgrade(self);
        inline_reply.connect_active_notify(move |row| {
            let mut settings = handover_core::DesktopSettings::load();
            settings.inline_reply_messages = row.is_active();
            if settings.save().is_err()
                && let Some(this) = weak.upgrade()
            {
                this.model.borrow_mut().notice = "Could not save preferences.".into();
                this.render_status();
            }
        });
        notif_group.add(&inline_reply);

        let otp_copy = adw::SwitchRow::builder()
            .title("One-click OTP copy")
            .subtitle("Detect verification codes in notifications and add a Copy button")
            .active(prefs.otp_notifications)
            .build();
        let weak = Rc::downgrade(self);
        otp_copy.connect_active_notify(move |row| {
            let mut settings = handover_core::DesktopSettings::load();
            settings.otp_notifications = row.is_active();
            if settings.save().is_err()
                && let Some(this) = weak.upgrade()
            {
                this.model.borrow_mut().notice = "Could not save preferences.".into();
                this.render_status();
            }
        });
        notif_group.add(&otp_copy);
        page.add(&notif_group);

        #[allow(deprecated)]
        dialog.add(&page);
        dialog.present();
    }

    fn reconnect(&self) {
        let accounts = {
            let model = self.model.borrow();
            if !model.connected {
                return;
            }
            let selected = model
                .selected
                .as_ref()
                .map(|id| id.account_id.clone())
                .or_else(|| self.filter.borrow().clone());
            model
                .accounts
                .iter()
                .filter(|account| selected.as_ref().is_none_or(|id| id == &account.id))
                .map(|account| account.id.clone())
                .collect::<Vec<_>>()
        };
        for account in accounts {
            if !self
                .pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::Sync(id) if id == &account))
                && !self.request(Request::Sync(account))
            {
                break;
            }
        }
        self.render_status();
    }

    fn request(&self, request: Request) -> bool {
        if matches!(request, Request::Settings)
            && self
                .pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::Settings))
        {
            return true;
        }
        if let Request::Draft(id) = &request
            && self.pending.borrow().values().any(|request| matches!(request, Request::Send(draft) | Request::ResolveDraftSend(draft, _) if &draft.conversation_id == id)) {
            // The mutation's reply refreshes this draft. A concurrent read could
            // return its previous binding after the mutation has completed.
            return false;
        }
        if matches!(request, Request::Select(_))
            && self
                .pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::Select(_)))
        {
            return true;
        }
        let id = self.sequence.get() + 1;
        self.sequence.set(id);
        if self
            .commands
            .try_send(Command {
                id,
                request: request.clone(),
            })
            .is_err()
        {
            self.model.borrow_mut().notice = "Too many requests. Try again shortly.".into();
            return false;
        }
        if matches!(
            request,
            Request::History(..)
                | Request::Context(_)
                | Request::ReplyContext(_)
                | Request::UnreadContext(_)
                | Request::ResolveReply(_)
        ) {
            self.history_epochs
                .borrow_mut()
                .insert(id, self.history_epoch.get());
        }
        if matches!(request, Request::Contacts) {
            self.contacts_request.set(Some(id));
        }
        if let Request::Send(draft) | Request::ResolveDraftSend(draft, _) = &request {
            let mut mutations = self.draft_mutations.borrow_mut();
            mutations.insert(draft.conversation_id.clone(), id);
            while mutations.len() > 512 {
                mutations.pop_first();
            }
        }
        self.pending.borrow_mut().insert(id, request);
        true
    }

    pub fn open(self: &Rc<Self>, id: ConversationId, anchor: Option<MessageId>) {
        self.open_position(id, anchor, None);
    }
    fn open_position(
        self: &Rc<Self>,
        id: ConversationId,
        anchor: Option<MessageId>,
        position: Option<(MessageId, f64)>,
    ) {
        self.restore_history_context.set(false);
        *self.navigation_target.borrow_mut() = position.clone();
        self.preserve_next_history.set(position.is_some());
        if anchor.is_none() {
            self.context_return.borrow_mut().take();
            self.result_navigation.set(None);
        }
        if self.model.borrow().selected.as_ref() != Some(&id) {
            *self.unread_visit.borrow_mut() =
                self.model
                    .borrow()
                    .unread_boundary(&id)
                    .map(|boundary| UnreadVisit {
                        boundary,
                        first: None,
                        jump: anchor.is_none() && position.is_none(),
                        pages: 0,
                    });
        }
        if !self.model.borrow().connected {
            *self.pending_open.borrow_mut() = Some((id, anchor));
            return;
        }
        {
            let model = self.model.borrow();
            if let Some(current) = model.selected.as_ref()
                && model.anchor.is_none()
                && !model.newer_gap
                && !model.messages.is_empty()
                && !self.loading_latest.get()
            {
                let mut recent = self.recent_threads.borrow_mut();
                recent.retain(|thread| &thread.id != current);
                recent.push_back(RecentThread {
                    id: current.clone(),
                    messages: model.messages.clone(),
                    cursor: model.cursor.clone(),
                });
                while recent.len() > 8 {
                    recent.pop_front();
                }
            }
        }
        let cached = if anchor.is_none() {
            self.recent_threads
                .borrow()
                .iter()
                .find(|thread| thread.id == id)
                .map(|thread| (thread.messages.clone(), thread.cursor.clone()))
        } else {
            None
        };
        let cached_visible = cached.is_some();
        self.find.set_conversation(Some(id.clone()));
        self.save_drafts();
        self.quotes.borrow_mut().clear();
        self.end_selection();
        if self.model.borrow().selected.as_ref() != Some(&id) {
            *self.reminder_open.borrow_mut() = Some(id.clone());
        }
        if self
            .reply_focus
            .borrow()
            .as_ref()
            .is_some_and(|target| target != &id)
        {
            self.reply_focus.borrow_mut().take();
        }
        self.history_epoch.set(self.history_epoch.get() + 1);
        self.history_epochs.borrow_mut().clear();
        self.history_cursors.borrow_mut().clear();
        self.history_error.borrow_mut().take();
        self.empty_history_pages.set(0);
        self.loading_latest.set(anchor.is_none());
        self.jump_pending.set(false);
        {
            let mut model = self.model.borrow_mut();
            model.newer_gap = false;
            model.clear_new_messages();
            model.selected = Some(id.clone());
            model.anchor = anchor.clone();
            model.scroll_anchor = anchor.clone();
            model.browsing_older = position.is_some();
            let (messages, cursor) = cached.unwrap_or_default();
            // Fresh history replaces these provisional rows, but not live updates.
            *self.cached_messages.borrow_mut() =
                messages.iter().map(|message| message.id.clone()).collect();
            model.messages = messages;
            model.cursor = cursor;
            model.notice = if cached_visible {
                ""
            } else {
                "Loading messages…"
            }
            .into();
        }
        self.request(Request::Draft(id.clone()));
        self.request(Request::AttachmentDraft(id.clone()));
        self.request(Request::Select(Some(MessagingLocation {
            conversation_id: id.clone(),
            message_id: anchor.clone(),
        })));
        if let Some(anchor) = anchor {
            self.request(Request::Context(anchor));
        } else {
            self.request(Request::History(id, None));
        }
        self.render_thread();
        if cached_visible {
            self.to_end();
        }
        self.render_send_activity();
        self.render_editor();
        self.render_attachments();
        self.render_status();
        self.compose.grab_focus();
    }
}

use handover_ipc::ServerPayload;

fn update_status_slot(widget: &gtk::Widget, status: Option<&str>, failure: Option<SendFailure>) {
    if widget.has_css_class("status-slot")
        && let Some(label) = widget.downcast_ref::<gtk::Label>()
    {
        label.set_label(status.unwrap_or(""));
        label.set_visible(status.is_some());
        if status.is_some() {
            label.add_css_class("message-status");
        } else {
            label.remove_css_class("message-status");
        }
        if failure.is_some() {
            label.add_css_class("error");
        } else {
            label.remove_css_class("error");
        }
        label.set_tooltip_text(Some(if let Some(reason) = failure { crate::messages::model::failure_detail(reason) } else { match status {
            Some("Accepted") => "The command was accepted. Delivery has not been confirmed.",
            Some("Outcome unknown") => {
                "Check the conversation before sending again. Handover never resends automatically."
            }
            _ => "Reported message status",
        }}));
        return;
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        update_status_slot(&widget, status, failure);
        child = widget.next_sibling();
    }
}

fn message_bounds(wrapper: &gtk::Widget, thread: &gtk::Box) -> (f64, f64) {
    fn content(widget: &gtk::Widget) -> Option<gtk::Widget> {
        if widget.is_visible()
            && (widget.has_css_class("message-bubble") || widget.has_css_class("image-attachment"))
        {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(content) = content(&widget) {
                return Some(content);
            }
            child = widget.next_sibling();
        }
        None
    }
    let widget = content(wrapper).unwrap_or_else(|| wrapper.clone());
    let y = widget
        .compute_point(thread, &gtk::graphene::Point::zero())
        .map(|point| f64::from(point.y()))
        .unwrap_or_else(|| f64::from(wrapper.allocation().y()));
    (y, f64::from(widget.height()))
}

fn style_avatar(avatar: &adw::Avatar, title: &str, group: bool) {
    avatar.set_text(Some(title));
    let human_name = title.chars().any(char::is_alphabetic);
    avatar.set_show_initials(human_name && !group);
    avatar.set_icon_name(Some(if group {
        "system-users-symbolic"
    } else {
        "avatar-default-symbolic"
    }));
}

fn sidebar_time(time: Option<i64>) -> String {
    let Some(time) = time.and_then(|time| glib::DateTime::from_unix_local(time / 1_000_000).ok())
    else {
        return String::new();
    };
    let format = glib::DateTime::now_local().ok().map_or("%b %-d", |now| {
        if now.year() == time.year() && now.day_of_year() == time.day_of_year() {
            "%H:%M"
        } else {
            "%b %-d"
        }
    });
    time.format(format)
        .map(|time| time.to_string())
        .unwrap_or_default()
}

fn message_time(time: i64) -> String {
    glib::DateTime::from_unix_local(time / 1_000_000)
        .ok()
        .and_then(|time| time.format("%a, %b %-d · %H:%M").ok())
        .map(|time| time.to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
