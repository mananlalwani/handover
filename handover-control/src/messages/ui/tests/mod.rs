mod fake_server;
mod fixtures;
mod harness;

use super::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use fake_server::*;
use fixtures::*;
use harness::*;

#[test]
#[ignore = "run scripts/test-handover-messages.py"]
fn native_window_round_trips_real_frontend_actions() {
    let root = PathBuf::from(
        std::env::var_os("HANDOVER_MESSAGES_TEST_ROOT")
            .expect("run scripts/test-handover-messages.py"),
    );
    let runtime = root.join("runtime");
    assert_eq!(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        Some(runtime)
    );
    let socket = guard();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let fail_send = Arc::new(AtomicBool::new(false));
    let disconnect_subscription = Arc::new(AtomicBool::new(false));
    let subscriptions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let subscription_writer = Arc::new(Mutex::new(None));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let drafts = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
    let attachment_drafts = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
    let outgoing = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
    gtk::init().expect("GTK display");
    adw::init().expect("libadwaita initialization");
    let (staged_path, photo_base64) = make_media_fixtures(&root);
    let (audio_path, video_path) = make_av_fixtures(&root);
    assert_media_fd_stream_opens(&audio_path);
    assert_media_fd_stream_opens(&video_path);
    let _server = fake_server(
        socket,
        FixtureState {
            fail_send: fail_send.clone(),
            disconnect_subscription,
            subscriptions: subscriptions.clone(),
            subscription_writer: subscription_writer.clone(),
            requests: requests.clone(),
            sent: sent.clone(),
            drafts,
            attachment_drafts,
            outgoing: outgoing.clone(),
        },
        staged_path.clone(),
        photo_base64,
        root.join("fixture-attachment-drafts"),
    );
    assert!(
        root.join("runtime/handover/handoverd.sock").exists(),
        "private fake daemon must be bound before constructing the window"
    );
    if std::env::var_os("HANDOVER_MESSAGES_TEST_DARK").is_some() {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    }
    let app = adw::Application::builder()
        .application_id("org.handover.Messages.GuiTest")
        .build();
    app.register(None::<&gtk::gio::Cancellable>)
        .expect("register test application");
    let startup = crate::trace::Span::new("window to connected");
    let ui = Window::new(&app);
    if let Ok(width) = std::env::var("HANDOVER_MESSAGES_TEST_WIDTH") {
        ui.window
            .set_default_size(width.parse().expect("fixture width"), 780);
    }
    ui.window.present();
    pump_until(|| ui.model.borrow().connected, "fake daemon connection");
    drop(startup);
    ui.open(id(), None);
    pump_until(
        || ui.model.borrow().selected.as_ref() == Some(&id()),
        "conversation selection",
    );
    pump_until(
        || ui.model.borrow().selected_draft().is_some_and(|d| d.loaded),
        "draft load",
    );
    pump_until(
        || ui.avatar.custom_image().is_some(),
        "synced contact photo in conversation header",
    );
    pump_until(
        || {
            find_widget(ui.list.upcast_ref(), &|widget| {
                widget.downcast_ref::<adw::Avatar>().is_some_and(|avatar| {
                    avatar.icon_name().as_deref() == Some("system-users-symbolic")
                        && avatar.custom_image().is_some()
                })
            })
            .is_some()
        },
        "group member photos in sidebar with QML-compatible address matching",
    );
    pump_until(
        || {
            find_widget(ui.window.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<crate::messages::image_canvas::ImageCanvas>()
                    .is_some_and(|canvas| canvas.texture().is_some())
            })
            .is_some()
        },
        "decoded inline image preview",
    );
    let family_index = ui
        .rows
        .borrow()
        .iter()
        .position(|item| matches!(item, SidebarItem::Chat((id, _)) if id.local_id == "family-chat"))
        .unwrap();
    let family_row = ui.list.row_at_index(family_index as i32).unwrap();
    assert!(
        find_widget(family_row.upcast_ref(), &|widget| widget
            .has_css_class("unread-dot"))
        .is_none(),
        "initial subscription read state overrides an older conversation unread count"
    );
    let read_thread = ConversationId::new(MessagingAccountId::new(ACCOUNT), "maya-chen");
    let unread_dot_visible = || {
        let index = ui
            .rows
            .borrow()
            .iter()
            .position(|item| matches!(item, SidebarItem::Chat((id, _)) if id == &read_thread))
            .unwrap();
        let row = ui.list.row_at_index(index as i32).unwrap();
        find_widget(row.upcast_ref(), &|widget| {
            widget.has_css_class("unread-dot")
        })
        .is_some()
    };
    assert!(unread_dot_visible());
    ui.event(Event::State(Box::new(ServerPayload::ReadState {
        state: ReadState {
            conversation_id: read_thread.clone(),
            last_read_message_id: None,
            unread: false,
        },
    })));
    pump_until(
        || ui.sidebar_timer.borrow().is_none(),
        "read state sidebar update",
    );
    assert!(
        !unread_dot_visible(),
        "an authoritative read event must clear the conversation dot"
    );
    ui.event(Event::State(Box::new(ServerPayload::ReadState {
        state: ReadState {
            conversation_id: read_thread.clone(),
            last_read_message_id: None,
            unread: true,
        },
    })));
    pump_until(
        || ui.sidebar_timer.borrow().is_none(),
        "unread state sidebar update",
    );
    assert!(
        unread_dot_visible(),
        "a later authoritative unread event restores the dot"
    );
    let avatar_blanks = Rc::new(Cell::new(0));
    let blanks = avatar_blanks.clone();
    let avatar_watch = ui.avatar.connect_custom_image_notify(move |avatar| {
        if avatar.custom_image().is_none() {
            blanks.set(blanks.get() + 1);
        }
    });
    ui.request(Request::Contacts);
    pump_until(
        || {
            !ui.pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::Contacts))
        },
        "unchanged address book refresh",
    );
    assert_eq!(
        avatar_blanks.get(),
        0,
        "unchanged contacts must not blank an already decoded avatar"
    );
    ui.avatar.set_visible(false);
    ui.media.refresh();
    ui.avatar.set_visible(true);
    assert_eq!(
        avatar_blanks.get(),
        0,
        "temporarily hidden avatars keep their decoded image"
    );
    ui.avatar.disconnect(avatar_watch);

    pump_until(
        || {
            ui.model.borrow().settings_loaded
                && ui
                    .model
                    .borrow()
                    .selected_draft()
                    .is_some_and(|draft| draft.loaded)
        },
        "conversation settings load before actions",
    );
    ui.organization_buttons[0].set_active(true);
    pump_until(
        || {
            ui.model
                .borrow()
                .settings
                .get(&id())
                .is_some_and(|settings| settings.pinned)
                && ui.organization_box.is_sensitive()
        },
        "pin is confirmed by the daemon",
    );
    pump_until(
        || ui.sidebar_timer.borrow().is_none(),
        "pinned sidebar order settles",
    );
    assert!(
        matches!(ui.rows.borrow().first(), Some(SidebarItem::Chat((target, None))) if target == &id())
    );
    ui.organization_buttons[1].set_active(true);
    pump_until(
        || {
            ui.model
                .borrow()
                .settings
                .get(&id())
                .is_some_and(|settings| settings.archived)
                && ui.sidebar_timer.borrow().is_none()
        },
        "archive updates local organization",
    );
    assert!(
        !ui.rows
            .borrow()
            .iter()
            .any(|item| matches!(item, SidebarItem::Chat((target, _)) if target == &id()))
    );
    ui.chat_filter.set_selected(2);
    assert!(
        ui.rows
            .borrow()
            .iter()
            .any(|item| matches!(item, SidebarItem::Chat((target, _)) if target == &id()))
    );
    ui.organization_buttons[1].set_active(false);
    pump_until(
        || {
            ui.organization_box.is_sensitive()
                && ui
                    .model
                    .borrow()
                    .settings
                    .get(&id())
                    .is_some_and(|settings| !settings.archived)
        },
        "unarchive is confirmed",
    );
    ui.chat_filter.set_selected(0);
    ui.organization_buttons[2].set_active(true);
    pump_until(
        || {
            ui.organization_box.is_sensitive()
                && ui
                    .model
                    .borrow()
                    .settings
                    .get(&id())
                    .is_some_and(|settings| settings.muted)
        },
        "local mute persists",
    );
    let saved_preferences = ui.model.borrow().settings.get(&id()).unwrap().clone();
    let original_writer = subscription_writer
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .try_clone()
        .unwrap();
    let restored_window = Window::new(&app);
    restored_window.window.present();
    pump_until(
        || {
            restored_window.model.borrow().connected
                && restored_window.model.borrow().settings_loaded
        },
        "replacement window reloads organization",
    );
    restored_window.open(id(), None);
    pump_until(
        || restored_window.model.borrow().settings.get(&id()) == Some(&saved_preferences),
        "organization survives frontend replacement",
    );
    assert!(
        restored_window.organization_buttons[0].is_active()
            && restored_window.organization_buttons[2].is_active()
    );
    restored_window.window.close();
    drop(restored_window);
    pump_until(
        || subscription_writer.lock().unwrap().is_none(),
        "organization replacement closes normally",
    );
    *subscription_writer.lock().unwrap() = Some(original_writer);
    ui.window.present();
    ui.organization_buttons[2].set_active(false);
    pump_until(
        || {
            ui.organization_box.is_sensitive()
                && ui
                    .model
                    .borrow()
                    .settings
                    .get(&id())
                    .is_some_and(|settings| !settings.muted)
        },
        "unmute is confirmed",
    );
    let reported_unread = ui.model.borrow().unread(&id());
    ui.organization_buttons[3].set_active(true);
    pump_until(
        || {
            ui.organization_box.is_sensitive()
                && ui
                    .model
                    .borrow()
                    .settings
                    .get(&id())
                    .is_some_and(|settings| settings.unread_reminder)
        },
        "local unread reminder appears",
    );
    assert_eq!(
        ui.model.borrow().unread(&id()),
        reported_unread,
        "local reminder never changes provider read state"
    );
    {
        let model = ui.model.borrow();
        let chat = model.conversations.iter().find(|c| c.id == id()).unwrap();
        assert!(model.unread_marker(chat));
    }
    ui.open(read_thread.clone(), None);
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| draft.loaded)
        },
        "switch away from reminder",
    );
    ui.open(id(), None);
    pump_until(
        || {
            ui.model
                .borrow()
                .settings
                .get(&id())
                .is_some_and(|settings| !settings.unread_reminder)
                && ui.organization_box.is_sensitive()
        },
        "opening chat acknowledges its local reminder",
    );
    ui.organization_buttons[0].set_active(false);
    pump_until(
        || {
            ui.organization_box.is_sensitive()
                && ui
                    .model
                    .borrow()
                    .settings
                    .get(&id())
                    .is_some_and(|settings| !settings.pinned)
        },
        "restore ordinary conversation order",
    );
    pump_until(
        || ui.model.borrow().messages.len() >= 5 && !ui.loading_latest.get(),
        "restored history before selection",
    );
    ui.selection_mode.set(true);
    ui.select_message(&MessageId::new(id(), "m1"), true);
    ui.select_message(&MessageId::new(id(), "m2"), true);
    assert_eq!(ui.selection_count.text(), "2 selected");
    assert!(ui.selection_bar.is_visible());
    ui.selection_copy.emit_clicked();
    let copied = Rc::new(RefCell::new(None));
    let copied_text = copied.clone();
    let clipboard = ui.window.clipboard();
    glib::spawn_future_local(async move {
        *copied_text.borrow_mut() = clipboard
            .read_text_future()
            .await
            .unwrap()
            .map(|text| text.to_string());
    });
    pump_until(
        || copied.borrow().is_some(),
        "selected messages reach clipboard",
    );
    let copied = copied.borrow().clone().unwrap();
    assert!(
        copied.find("Hey! Are we still").unwrap() < copied.find("Absolutely").unwrap(),
        "multi-copy preserves conversation chronology"
    );
    ui.select_message(&MessageId::new(id(), "m5"), true);
    assert!(ui.selection_save.is_sensitive());
    ui.end_selection();
    assert!(ui.selected_messages.borrow().is_empty() && !ui.selection_bar.is_visible());
    ui.focus_reply(id());
    assert_eq!(
        gtk::prelude::RootExt::focus(&ui.window),
        Some(ui.compose.clone().upcast()),
        "notification Reply focuses the existing composer without sending"
    );
    assert!(sent.lock().unwrap().is_empty());
    {
        let model = ui.model.borrow();
        let alex = model
            .contacts
            .iter()
            .find(|contact| contact.display_name == "Alex Example")
            .unwrap();
        let mut other = alex.clone();
        other.device_id = handover_core::DeviceId::new("second-phone");
        let matches = ui.matching_contacts(
            &[alex.clone(), other],
            &search::SearchTerms::new("3125550100"),
        );
        assert_eq!(matches.len(), 2, "overlapping address books stay separate");
    }
    ui.search.set_text("3125550100");
    pump_until(
        || {
            ui.rows.borrow().iter().any(|item| matches!(item, SidebarItem::Contact(contact) if contact.display_name == "Alex Example"))
        },
        "formatted contact number matches global search",
    );
    assert!(
        ui.rows
            .borrow()
            .iter()
            .any(|item| matches!(item, SidebarItem::Chat((target, None)) if target == &id()))
    );
    let contact_row = ui
        .rows
        .borrow()
        .iter()
        .position(|item| matches!(item, SidebarItem::Contact(_)))
        .unwrap();
    ui.list.emit_by_name::<()>(
        "row-activated",
        &[&ui.list.row_at_index(contact_row as i32).unwrap()],
    );
    let contact_card = app
        .windows()
        .into_iter()
        .find(|window| window.title().as_deref() == Some("Contact details"))
        .expect("contact result opens details");
    assert!(
        find_widget(contact_card.upcast_ref(), &|widget| widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "+1 (312) 555-0100"))
        .is_some()
    );
    contact_card.close();
    ui.search.set_text("");
    ui.search_changed();
    ui.show_shortcuts();
    let shortcuts = app
        .windows()
        .into_iter()
        .find(|window| window.title().as_deref() == Some("Keyboard shortcuts"))
        .expect("keyboard reference window");
    shortcuts.close();

    let original_messages = ui.model.borrow().messages.clone();
    let original_conversations_for_names = ui.model.borrow().conversations.clone();
    {
        let mut model = ui.model.borrow_mut();
        model
            .conversations
            .iter_mut()
            .find(|conversation| conversation.id == id())
            .unwrap()
            .kind = ConversationKind::Group;
        for message in &mut model.messages {
            if !message.sender.is_self {
                message.sender.display_name = None;
                message.sender.address = Some("3125550100".into());
                message.text = Some("Hi".into());
                message.reply_to = None;
                message.attachments.clear();
            }
        }
    }
    ui.row_stamps.borrow_mut().clear();
    ui.render_thread();
    assert!(
        find_widget(ui.thread.upcast_ref(), &|widget| {
            widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
                label.has_css_class("message-sender") && label.text() == "Alex Example"
            })
        })
        .is_some(),
        "group senders resolve names from synced contacts even without a provider name"
    );
    wait_for_layout(&ui.window);
    let sender_label = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget.has_css_class("message-sender")
    })
    .unwrap();
    let sender_column = sender_label.parent().unwrap();
    let short_bubble = find_widget(&sender_column, &|widget| {
        widget.has_css_class("message-bubble")
    })
    .unwrap();
    let bubble_bounds = short_bubble.compute_bounds(&sender_column).unwrap();
    let name_bounds = sender_label.compute_bounds(&sender_column).unwrap();
    assert!(
        bubble_bounds.width() > 0.0 && bubble_bounds.width() < name_bounds.width(),
        "a short group message bubble must not stretch to the sender name's width: bubble={}, name={}",
        bubble_bounds.width(),
        name_bounds.width()
    );
    ui.model.borrow_mut().messages = original_messages;
    ui.model.borrow_mut().conversations = original_conversations_for_names;
    ui.row_stamps.borrow_mut().clear();
    ui.render_thread();
    let cached_message_ids = ui
        .model
        .borrow()
        .messages
        .iter()
        .map(|message| message.id.clone())
        .collect::<Vec<_>>();
    ui.open(
        ConversationId::new(MessagingAccountId::new(ACCOUNT), "maya-chen"),
        None,
    );
    ui.open(id(), None);
    assert_eq!(
        ui.model
            .borrow()
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect::<Vec<_>>(),
        cached_message_ids,
        "returning to a recent conversation shows its loaded messages before network history completes"
    );
    pump_until(
        || {
            !ui.pending.borrow().values().any(|request| {
                matches!(
                    request,
                    Request::History(..)
                        | Request::Draft(_)
                        | Request::AttachmentDraft(_)
                        | Request::Select(_)
                )
            })
        },
        "fresh history and draft validation after cached switching",
    );
    let row_before_background_event = ui.list.selected_row();
    let thread_before_background_event = ui.thread.first_child();
    ui.event(Event::State(Box::new(ServerPayload::Media {
        media_sessions: vec![],
    })));
    assert_eq!(
        ui.list.selected_row(),
        row_before_background_event,
        "unrelated continuity events must not rebuild the entire conversation list"
    );
    assert_eq!(ui.thread.first_child(), thread_before_background_event);
    // Match a real library's scale while keeping all data synthetic.
    let original_conversations = ui.model.borrow().conversations.clone();
    let (_, prototype) = fixture();
    let mut background_conversations = Vec::new();
    for index in 0..426 {
        let mut conversation = prototype.clone();
        conversation.id.local_id = format!("background-{index}");
        conversation.title = Some(format!("Background chat {index}"));
        conversation.last_activity_at = Some(0);
        background_conversations.push(conversation);
    }
    ui.model
        .borrow_mut()
        .conversations
        .extend(background_conversations.clone());
    let inventory = crate::trace::Span::new("populate 426 chats");
    ui.render_sidebar();
    drop(inventory);
    let unchanged = background_conversations[150].id.clone();
    let unchanged_row = || {
        ui.sidebar_previews
            .borrow()
            .iter()
            .find(|p| p.conversation == unchanged)
            .unwrap()
            .row
            .clone()
    };
    let original_row = unchanged_row();
    assert!(
        original_row.child().is_none(),
        "distant avatars are deferred"
    );
    let row_before_burst = ui.list.selected_row();
    let thread_revision = ui.render_revision.get();
    for index in 0..100 {
        let mut conversation =
            background_conversations[index % background_conversations.len()].clone();
        conversation.title = Some(format!("Updated background chat {index}"));
        ui.event(Event::State(Box::new(ServerPayload::ConversationUpdated {
            conversation,
        })));
    }
    assert_eq!(
        ui.render_revision.get(),
        thread_revision,
        "an inventory burst for other chats must not rebuild the open thread"
    );
    assert_eq!(
        ui.list.selected_row(),
        row_before_burst,
        "inventory events coalesce before touching GTK rows"
    );
    pump_until(
        || ui.sidebar_timer.borrow().is_none(),
        "coalesced sidebar update",
    );
    assert_eq!(
        unchanged_row(),
        original_row,
        "unrelated updates must preserve chat widgets"
    );
    assert!(
        ui.sidebar_previews
            .borrow()
            .iter()
            .any(|p| p.appearance.title == "Updated background chat 99")
    );
    wait_for_layout(&ui.window);
    ui.sidebar_adjustment
        .set_value(f64::from(original_row.allocation().y()));
    pump_until(
        || original_row.child().is_some(),
        "scroll materializes distant chat",
    );
    ui.sidebar_adjustment.set_value(0.0);
    pump_until(
        || original_row.child().is_none(),
        "scroll releases distant chat",
    );
    assert_eq!(ui.model.borrow().selected.as_ref(), Some(&id()));
    // A newly active chat moves ahead of the others without rebuilding its neighbors.
    let mut promoted = background_conversations[200].clone();
    promoted.last_activity_at = Some(i64::MAX / 1000);
    let promoted_id = promoted.id.clone();
    assert!(
        original_row.index()
            < ui.sidebar_previews
                .borrow()
                .iter()
                .find(|p| p.conversation == promoted_id)
                .unwrap()
                .row
                .index()
    );
    ui.event(Event::State(Box::new(ServerPayload::ConversationUpdated {
        conversation: promoted,
    })));
    ui.render_sidebar();
    assert_eq!(unchanged_row(), original_row);
    let previews = ui.sidebar_previews.borrow();
    let promoted = previews
        .iter()
        .find(|p| p.conversation == promoted_id)
        .unwrap();
    assert!(promoted.row.index() < original_row.index());
    assert!(
        ui.rows.borrow().get(promoted.row.index() as usize)
            == Some(&SidebarItem::Chat((promoted_id, None)))
    );
    drop(previews);
    ui.model.borrow_mut().conversations = original_conversations;
    ui.render_sidebar();
    assert!(original_row.parent().is_none());
    let image_button = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget.has_css_class("image-attachment")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    assert!(
        ancestor_with_class(image_button.upcast_ref(), "message-image-grid").is_some(),
        "photos attached to one message share a compact grid"
    );
    image_button.emit_clicked();
    pump_until(
        || {
            app.windows()
                .iter()
                .any(|window| window.title().as_deref() == Some("route.heic"))
        },
        "in-app image viewer",
    );
    let viewer = app
        .windows()
        .into_iter()
        .find(|window| window.title().as_deref() == Some("route.heic"))
        .unwrap();
    pump_until(
        || {
            find_widget(viewer.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<crate::messages::image_canvas::ImageCanvas>()
                    .is_some_and(|canvas| canvas.texture().is_some())
            })
            .is_some()
        },
        "viewer image decode",
    );
    let canvas = find_widget(viewer.upcast_ref(), &|widget| {
        widget.has_css_class("image-canvas")
    })
    .unwrap()
    .downcast::<crate::messages::image_canvas::ImageCanvas>()
    .unwrap();
    let zoom = find_widget(viewer.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Zoom in")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    zoom.emit_clicked();
    assert!(canvas.zoomed_size().0 > 0);
    let viewer_keys = (0..viewer.observe_controllers().n_items())
        .filter_map(|index| viewer.observe_controllers().item(index))
        .find_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
        .unwrap();
    assert!(viewer_keys.emit_by_name::<bool>(
        "key-pressed",
        &[
            &gtk::gdk::Key::plus,
            &0u32,
            &gtk::gdk::ModifierType::empty()
        ]
    ));
    wait_for_layout(&viewer);
    let viewport = ancestor_with_class(canvas.upcast_ref(), "image-canvas")
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let scroll = {
        let mut parent = Some(viewport);
        loop {
            let widget = parent.expect("image scrolled viewport");
            if let Ok(scroll) = widget.clone().downcast::<gtk::ScrolledWindow>() {
                break scroll;
            }
            parent = widget.parent();
        }
    };
    let previous_x = scroll.hadjustment().value();
    assert!(viewer_keys.emit_by_name::<bool>(
        "key-pressed",
        &[
            &gtk::gdk::Key::Right,
            &0u32,
            &gtk::gdk::ModifierType::SHIFT_MASK
        ]
    ));
    assert!(
        scroll.hadjustment().value() > previous_x,
        "Shift+arrow pans a zoomed image without changing gallery item"
    );
    assert_eq!(viewer.title().as_deref(), Some("route.heic"));

    let fit = find_widget(viewer.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("Fit"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    fit.emit_clicked();
    assert_eq!(canvas.zoomed_size(), (0, 0));
    // Real X11 events exercise gesture arbitration and modifier handling on the
    // runner's private Xvfb display, rather than emitting gestures without input.
    let located = Command::new("xdotool")
        .args(["search", "--onlyvisible", "--name", "^route[.]heic$"])
        .output()
        .unwrap();
    assert!(located.status.success());
    let xid = String::from_utf8(located.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_owned();
    let pointer = |args: &[&str]| {
        assert!(
            Command::new("xdotool")
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    pointer(&[
        "mousemove",
        "--window",
        &xid,
        "320",
        "260",
        "keydown",
        "ctrl",
        "click",
        "--repeat",
        "4",
        "--delay",
        "40",
        "4",
        "keyup",
        "ctrl",
    ]);
    pump_until(
        || canvas.zoomed_size().0 > 0,
        "real Ctrl+wheel zooms the viewer",
    );
    wait_for_layout(&viewer);
    let pan_before = scroll.hadjustment().value();
    pointer(&[
        "mousemove",
        "--window",
        &xid,
        "420",
        "300",
        "mousedown",
        "1",
        "mousemove",
        "--window",
        &xid,
        "360",
        "300",
        "mouseup",
        "1",
    ]);
    pump_until(
        || scroll.hadjustment().value() > pan_before + 20.0,
        "real mouse drag pans the zoomed image",
    );
    pointer(&["click", "--repeat", "2", "--delay", "80", "1"]);
    pump_until(
        || canvas.zoomed_size() == (0, 0),
        "real double click restores Fit without being swallowed by drag",
    );
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        let path = PathBuf::from(path);
        let name = format!("{}-viewer.png", path.file_stem().unwrap().to_string_lossy());
        capture_fixture(&viewer, path.with_file_name(name));
    }
    viewer.close();
    let album = (0..6)
        .map(|index| Attachment {
            local_id: format!("album-{index}"),
            name: Some(format!("album-{index}.png")),
            mime: Some("image/png".into()),
            size_bytes: None,
            staged_path: Some(staged_path.to_string_lossy().into_owned()),
        })
        .collect::<Vec<_>>();
    let album_grid = ui.media.message_images(&album, &ui.window);
    assert!(
        find_widget(&album_grid, &|widget| widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "+2"))
        .is_some(),
        "overflow is explicit rather than a nested scroll area"
    );
    let overflow = find_widget(&album_grid, &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("Open image 4 of 6"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    overflow.emit_clicked();
    pump_until(
        || {
            app.windows()
                .iter()
                .any(|window| window.title().as_deref() == Some("album-3.png"))
        },
        "overflow opens the matching image within its own message gallery",
    );
    let album_viewer = app
        .windows()
        .into_iter()
        .find(|window| window.title().as_deref() == Some("album-3.png"))
        .unwrap();
    let album_next = find_widget(album_viewer.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Next image")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    album_next.emit_clicked();
    pump_until(
        || album_viewer.title().as_deref() == Some("album-4.png"),
        "next image remains within the message album",
    );
    album_next.emit_clicked();
    pump_until(
        || album_viewer.title().as_deref() == Some("album-5.png") && !album_next.is_sensitive(),
        "gallery exposes every original and stops at the last image in this message",
    );
    album_viewer.close();

    pump_until(
        || ui.model.borrow().messages.len() >= 5,
        "fixture thread with loaded replies and reactions",
    );
    let av_message = json!({
        "id":{"conversation_id":id(),"local_id":"av-fixture"},
        "sender":{"local_id":"self","display_name":"You","address":null,"is_self":true},
        "transport":"rcs","sent_at":1794407170000000i64,
        "text":"Local playback fixtures",
        "attachments":[
            {"local_id":"audio-fixture","mime":"audio/wav","name":"sample.wav","size_bytes":null,"staged_path":audio_path},
            {"local_id":"video-fixture","mime":"video/webm","name":"sample.webm","size_bytes":null,"staged_path":video_path}
        ],
        "reply_to":null,"reactions":[],"deleted":false
    });
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("message_added", json!({"message":av_message})),
    );
    pump_until(
        || {
            ui.model
                .borrow()
                .messages
                .iter()
                .any(|message| message.id.local_id == "av-fixture")
        },
        "audio and video attachment event",
    );
    for kind in ["audio-attachment", "video-attachment"] {
        let player_widget =
            find_widget(ui.thread.upcast_ref(), &|widget| widget.has_css_class(kind)).unwrap();
        assert!(
            find_widget(&player_widget, &|widget| widget
                .downcast_ref::<gtk::MediaControls>()
                .is_some()
                || widget.downcast_ref::<gtk::Video>().is_some())
            .is_none(),
            "unopened attachments must not create decoder controls"
        );
        let start = find_widget(&player_widget, &|widget| {
            widget.tooltip_text().as_deref() == Some("Load and play this attachment")
        })
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
        start.emit_clicked();
        let stream = find_widget(&player_widget, &|widget| {
            widget.downcast_ref::<gtk::MediaControls>().is_some()
        })
        .unwrap()
        .downcast::<gtk::MediaControls>()
        .unwrap()
        .media_stream()
        .unwrap();
        assert!(stream.is_muted(), "synthetic fixture playback stays silent");
        pump_until(
            || {
                stream.is_prepared()
                    || stream.error().is_some()
                    || stream
                        .downcast_ref::<gtk::MediaFile>()
                        .is_some_and(|file| file.file().is_none())
            },
            &format!("Play prepares the generated {kind}"),
        );
        assert!(
            stream
                .downcast_ref::<gtk::MediaFile>()
                .unwrap()
                .file()
                .is_some(),
            "{kind} unloaded during preparation; widget mapped={}",
            player_widget.is_mapped()
        );
        assert!(
            stream.error().is_none(),
            "fixture media must decode: {:?}",
            stream.error()
        );
        pump_until(
            || stream.timestamp() > 0 || stream.error().is_some(),
            "Play advances the media timestamp",
        );
        assert!(stream.timestamp() > 0);
        ui.selection_mode.set(true);
        ui.select_message(&MessageId::new(id(), "av-fixture"), true);
        assert!(
            stream.is_playing(),
            "message selection keeps the playing decoder intact"
        );
        ui.end_selection();

        pump_until(
            || stream.duration() > 0 && stream.is_seekable(),
            "local media reports a seekable duration",
        );
        assert!(
            find_widget(&player_widget, &|widget| widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(
                    |label| label.has_css_class("playback-state") && label.text().contains(" / ")
                ))
            .is_some()
        );
        stream.pause();
        let forward = find_widget(&player_widget, &|widget| {
            widget.has_css_class("seek-forward")
        })
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
        forward.emit_clicked();
        pump_until(
            || !stream.is_seeking() && stream.timestamp() >= stream.duration() - 200_000,
            "forward seek clamps to the local file's duration",
        );
        let back = find_widget(&player_widget, &|widget| widget.has_css_class("seek-back"))
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap();
        pump_until(
            || back.is_sensitive(),
            "backward seek is available after seeking completes",
        );
        back.emit_clicked();
        pump_until(
            || !stream.is_seeking() && stream.timestamp() < 500_000,
            "backward seek returns a short file to its start",
        );
        stream.play();

        send_json(
            subscription_writer.lock().unwrap().as_mut().unwrap(),
            response(
                "message_status",
                json!({"update":{"message_id":{"conversation_id":id(),"local_id":"av-fixture"},"status":"delivered"}}),
            ),
        );
        pump_until(
            || {
                ui.model
                    .borrow()
                    .message_status(&MessageId::new(id(), "av-fixture"))
                    == Some("Delivered")
            },
            "receipt decoration during playback",
        );
        assert!(
            stream.is_playing(),
            "receipts must preserve the playing stream"
        );
        stream.pause();
        assert!(!stream.is_playing());
        stream.play();
        let row = ancestor_with_class(&player_widget, "message-row").unwrap();
        row.set_visible(false);
        pump_until(
            || {
                // MediaFile retains cached stream flags after clear; the
                // removed source establishes that the backend was unloaded.
                stream
                    .downcast_ref::<gtk::MediaFile>()
                    .is_some_and(|file| file.file().is_none())
            },
            "unmapping unloads playback",
        );
        row.set_visible(true);
        let reload = find_widget(&player_widget, &|widget| {
            widget.tooltip_text().as_deref() == Some("Load and play this attachment")
        })
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
        reload.emit_clicked();
        let reloaded_stream = find_widget(&player_widget, &|widget| {
            widget.downcast_ref::<gtk::MediaControls>().is_some()
        })
        .unwrap()
        .downcast::<gtk::MediaControls>()
        .unwrap()
        .media_stream()
        .unwrap();
        pump_until(
            || reloaded_stream.is_prepared(),
            "stopped media can be loaded again",
        );
        find_widget(&player_widget, &|widget| {
            widget.has_css_class("stop-playback")
        })
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
        assert!(
            reloaded_stream
                .downcast_ref::<gtk::MediaFile>()
                .unwrap()
                .file()
                .is_none(),
            "Stop releases the decoder and its pinned source"
        );
        assert!(reload.is_visible() && reload.is_sensitive());
    }
    let damaged_path = root.join("damaged-audio.wav");
    std::fs::write(&damaged_path, b"Not a valid media stream").unwrap();
    let damaged_part = Attachment {
        local_id: "damaged-audio".into(),
        mime: Some("audio/wav".into()),
        name: Some("damaged-audio.wav".into()),
        size_bytes: None,
        staged_path: Some(damaged_path.to_string_lossy().into_owned()),
    };
    let damaged_widget = crate::messages::playback::widget(&damaged_part);
    let damaged_window = gtk::Window::builder()
        .application(&app)
        .transient_for(&ui.window)
        .child(&damaged_widget)
        .build();
    damaged_window.present();
    let damaged_start = find_widget(&damaged_widget, &|widget| {
        widget.tooltip_text().as_deref() == Some("Load and play this attachment")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    damaged_start.emit_clicked();
    pump_until(
        || {
            find_widget(&damaged_widget, &|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text().contains("could not be played"))
            })
            .is_some()
        },
        "damaged media reports a playback error",
    );
    assert!(damaged_start.is_visible() && damaged_start.is_sensitive());
    assert!(
        find_widget(&damaged_widget, &|widget| widget
            .downcast_ref::<gtk::MediaControls>()
            .is_some())
        .is_none(),
        "decoder failure releases the player controls"
    );
    damaged_window.close();
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response(
            "message_removed",
            json!({"message_id":{"conversation_id":id(),"local_id":"av-fixture"}}),
        ),
    );
    pump_until(
        || {
            ui.model
                .borrow()
                .messages
                .iter()
                .all(|message| message.id.local_id != "av-fixture")
        },
        "media fixture event removal",
    );
    let map_text = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text().contains("The entrance is on Water Street"))
    })
    .expect("map message text label");
    let markup = map_text.downcast_ref::<gtk::Label>().unwrap().label();
    assert!(
        markup.contains(
            "href=\"https://example.test/riverside-market?day=saturday&amp;time=12%3A00\""
        ),
        "safe link markup: {markup}"
    );
    let map_row = ancestor_with_class(&map_text, "message-row").unwrap();
    let map_actions = find_widget(&map_row, &|widget| {
        widget
            .downcast_ref::<gtk::MenuButton>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("Message actions"))
    })
    .unwrap()
    .downcast::<gtk::MenuButton>()
    .unwrap();
    wait_for_layout(&ui.window);
    let row_size = (map_row.width(), map_row.height());
    map_actions.popup();
    let map_menu = map_actions.popover().expect("map message actions menu");
    wait_for_layout(&ui.window);
    assert_eq!(
        (map_row.width(), map_row.height()),
        row_size,
        "opening message actions preserves the row geometry"
    );
    pump_until(|| map_menu.is_visible(), "map message actions menu opens");
    let copy_link = find_widget(map_menu.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("Copy link"))
    })
    .expect("copy-link action");
    copy_link
        .downcast_ref::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    let copied_link = Rc::new(RefCell::new(None));
    let copied = copied_link.clone();
    ui.window
        .clipboard()
        .read_text_async(None::<&gio::Cancellable>, move |result| {
            *copied.borrow_mut() = result.ok().flatten().map(|value| value.to_string());
        });
    pump_until(
        || {
            copied_link.borrow().as_deref()
                == Some("https://example.test/riverside-market?day=saturday&time=12%3A00")
        },
        "copy-link action copies the visible HTTPS URL",
    );

    ui.find.show();
    ui.find.entry.set_text("Saturday");
    pump_until(
        || {
            requests.lock().unwrap().iter().any(|request| {
                request["method"] == "messages.search_conversation"
                    && request["conversation_id"]["local_id"] == "thread-1"
                    && request["query"] == "Saturday"
                    && request["offset"] == 0
            }) && ui.model.borrow().anchor.as_ref() == Some(&MessageId::new(id(), "m1"))
                && ui.model.borrow().messages.iter().any(|message| {
                    message.id.local_id == "m1"
                        && message
                            .text
                            .as_deref()
                            .is_some_and(|text| text.contains("Saturday"))
                })
                && !ui.restoring.get()
        },
        "conversation-scoped find selects the first match",
    );
    let highlighted = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text().contains("Hey! Are we still on for Saturday?"))
    })
    .expect("first search result label");
    assert!(
        highlighted
            .downcast_ref::<gtk::Label>()
            .unwrap()
            .label()
            .contains("<span"),
        "search terms are rendered as a literal highlighted span"
    );
    ui.find.next.emit_clicked();
    pump_until(
        || {
            requests.lock().unwrap().iter().any(|request| {
                request["method"] == "messages.search_conversation"
                    && request["conversation_id"]["local_id"] == "thread-1"
                    && request["offset"] == 25
            }) && ui.model.borrow().anchor.as_ref() == Some(&MessageId::new(id(), "m3"))
        },
        "next find page selects the second fixture message",
    );
    ui.find.previous.emit_clicked();
    pump_until(
        || ui.model.borrow().anchor.as_ref() == Some(&MessageId::new(id(), "m1")),
        "previous find page returns to the first fixture message",
    );
    assert!(ui.context_bar.is_visible());
    let return_target = ui
        .context_return
        .borrow()
        .as_ref()
        .and_then(|origin| origin.viewport.clone());
    ui.context_back.emit_clicked();
    pump_until(
        || !ui.context_bar.is_visible() && !ui.restoring.get(),
        "scoped search returns to the original conversation position",
    );
    if let Some((id, _)) = return_target {
        assert!(
            ui.model
                .borrow()
                .messages
                .iter()
                .any(|message| message.id == id)
        );
    }
    ui.open(id(), None);
    pump_until(
        || {
            ui.model.borrow().messages.len() == 5
                && ui.model.borrow().anchor.is_none()
                && !ui.restoring.get()
        },
        "restore newest history after scoped search",
    );
    let (mut reconnect_account, _) = fixture();
    reconnect_account.connected = false;
    ui.event(Event::State(Box::new(ServerPayload::AccountUpdated {
        account: reconnect_account.clone(),
    })));
    pump_until(
        || ui.sidebar_timer.borrow().is_none(),
        "offline account sidebar update",
    );
    let reconnect_sidebar_row = ui.list.selected_row();
    gio::prelude::ActionGroupExt::activate_action(&ui.window, "reconnect", None);
    pump_until(
        || {
            requests.lock().unwrap().iter().any(|request| {
                request["method"] == "messages.sync" && request["account_id"] == ACCOUNT
            }) && ui
                .pending
                .borrow()
                .values()
                .all(|request| !matches!(request, Request::Sync(_)))
        },
        "Reconnect resumes the selected account through the existing sync contract",
    );
    assert_eq!(ui.list.selected_row(), reconnect_sidebar_row);
    assert_eq!(ui.model.borrow().notice, "Reconnect requested.");

    assert!(
        !ui.model
            .borrow()
            .accounts
            .iter()
            .find(|account| account.id.as_str() == ACCOUNT)
            .unwrap()
            .connected,
        "accepting reconnect must not invent a successful connection"
    );
    reconnect_account.connected = true;
    ui.event(Event::State(Box::new(ServerPayload::AccountUpdated {
        account: reconnect_account,
    })));
    pump_until(
        || ui.sidebar_timer.borrow().is_none(),
        "restored account sidebar update",
    );
    let selected_sidebar_row = ui.list.selected_row();
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        serde_json::to_value(handover_ipc::ServerMessage::from_messaging_event(
            MessagingEvent::Typing(TypingState {
                conversation_id: id(),
                participant_ids: vec!["alex".into()],
            }),
        ))
        .unwrap(),
    );
    pump_until(
        || {
            find_widget(ui.window.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
                    label.has_css_class("typing-indicator")
                        && label.is_visible()
                        && label.text() == "Typing…"
                        && label.tooltip_text().as_deref() == Some("Alex Example is typing…")
                })
            })
            .is_some()
        },
        "typing indicator for selected conversation",
    );
    assert!(
        ancestor_with_class(ui.typing_indicator.upcast_ref(), "contact-heading").is_some(),
        "typing must be visible in the conversation header, as in QML"
    );
    assert!(!ui.subtitle.is_visible());
    assert_eq!(ui.composer_typing.text(), "Alex Example is typing…");
    assert!(ancestor_with_class(ui.composer_typing.upcast_ref(), "composer-area").is_some());
    assert_eq!(ui.list.selected_row(), selected_sidebar_row);
    let sidebar_typing = ui
        .sidebar_previews
        .borrow()
        .iter()
        .find(|preview| preview.conversation == id())
        .unwrap()
        .label
        .upgrade()
        .unwrap();
    assert_eq!(sidebar_typing.text(), ui.typing_indicator.text());
    assert!(sidebar_typing.has_css_class("typing-preview"));
    wait_for_layout(&ui.window);
    assert!(ui.typing_indicator.is_mapped());
    assert!(ui.composer_typing.is_mapped());
    let typing_bounds = ui.composer_typing.compute_bounds(&ui.window).unwrap();
    let compose_bounds = ui.compose.compute_bounds(&ui.window).unwrap();
    assert!(
        typing_bounds.y() + typing_bounds.height() <= compose_bounds.y(),
        "participant typing appears directly above the message box"
    );
    assert!(
        !ui.typing_indicator.layout().is_ellipsized(),
        "Typing stays readable in narrow windows"
    );
    let bounds = ui.typing_indicator.compute_bounds(&ui.window).unwrap();
    assert!(
        bounds.y() >= 0.0 && bounds.y() < 90.0 && bounds.height() > 0.0,
        "typing is placed at the top of the window"
    );
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        let path = PathBuf::from(path);
        let name = format!("{}-typing.png", path.file_stem().unwrap().to_string_lossy());
        capture_fixture(&ui.window, path.with_file_name(name));
    }
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        serde_json::to_value(handover_ipc::ServerMessage::from_messaging_event(
            MessagingEvent::Typing(TypingState {
                conversation_id: id(),
                participant_ids: vec![],
            }),
        ))
        .unwrap(),
    );
    pump_until(
        || {
            find_widget(ui.window.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
                    label.has_css_class("typing-indicator") && label.text().is_empty()
                })
            })
            .is_some()
        },
        "typing indicator clears after empty participant update",
    );
    assert!(!ui.typing_indicator.is_visible());
    assert!(ui.composer_typing.text().is_empty());
    assert!(ui.subtitle.is_visible());
    assert!(!sidebar_typing.has_css_class("typing-preview"));
    assert_eq!(ui.list.selected_row(), selected_sidebar_row);
    let other_thread = ConversationId::new(MessagingAccountId::new(ACCOUNT), "maya-chen");
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response(
            "typing",
            json!({"state":{"conversation_id":other_thread,"participant_ids":["maya-chen"]}}),
        ),
    );
    pump_until(
        || {
            ui.sidebar_previews.borrow().iter().any(|preview| {
                preview.conversation == other_thread
                    && preview.label.upgrade().is_some_and(|label| {
                        label.text().as_str() == "Typing…"
                            && label.tooltip_text().as_deref() == Some("Maya Chen is typing…")
                    })
            })
        },
        "typing in another conversation appears in its sidebar preview",
    );
    assert!(
        !ui.typing_indicator.is_visible(),
        "another chat cannot change this header"
    );
    assert_eq!(ui.model.borrow().selected.as_ref(), Some(&id()));
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response(
            "typing",
            json!({"state":{"conversation_id":other_thread,"participant_ids":[]}}),
        ),
    );
    pump_until(
        || {
            ui.sidebar_previews
                .borrow()
                .iter()
                .filter(|preview| preview.conversation == other_thread)
                .all(|preview| {
                    preview
                        .label
                        .upgrade()
                        .is_some_and(|label| !label.has_css_class("typing-preview"))
                })
        },
        "other chat restores its message preview when typing stops",
    );

    let m2 = MessageId::new(id(), "m2");
    for status in ["delivered", "displayed"] {
        send_json(
            subscription_writer.lock().unwrap().as_mut().unwrap(),
            response(
                "message_status",
                json!({"update":{"message_id":m2,"status":status}}),
            ),
        );
        let expected = if status == "delivered" {
            "Delivered"
        } else {
            "Read"
        };
        pump_until(
            || {
                let statuses = widgets_with_class(ui.thread.upcast_ref(), "message-status");
                statuses.len() == 1
                    && statuses[0]
                        .downcast_ref::<gtk::Label>()
                        .is_some_and(|label| label.text() == expected)
            },
            "status for the single updated outgoing message",
        );
    }

    let quoted = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget.has_css_class("quoted-message")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    let quote_label = quoted.label().unwrap_or_default();
    assert!(
        quote_label.contains("Alex Example"),
        "quote sender: {quote_label}"
    );
    assert!(
        quote_label.contains("Hey! Are we still on for Saturday?"),
        "quote text: {quote_label}"
    );
    let context_requests_before = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request["method"] == "messages.context")
        .count();
    quoted.emit_clicked();
    pump_until(
        || {
            find_widget(ui.thread.upcast_ref(), &|widget| {
                widget.has_css_class("quote-target")
            })
            .is_some()
        },
        "quoted message jumps to loaded original",
    );
    assert_eq!(
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request["method"] == "messages.context")
            .count(),
        context_requests_before,
        "jumping to an already loaded quote does not fetch message context"
    );

    let mut stale_reply = ui
        .model
        .borrow()
        .messages
        .iter()
        .find(|message| message.id.local_id == "m3")
        .unwrap()
        .clone();
    stale_reply.reply_to = Some(MessageId::new(id(), "stale-target"));
    stale_reply.reply_preview = Some("Hey! Are we still on for Saturday?".into());
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("message_updated", json!({"message":stale_reply})),
    );
    pump_until(
        || {
            ui.model.borrow().messages.iter().any(|message| {
                message.id.local_id == "m3"
                    && message
                        .reply_to
                        .as_ref()
                        .is_some_and(|target| target.local_id == "stale-target")
            })
        },
        "stale archived reply reaches the UI",
    );
    let stale_quote = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
            button.has_css_class("quoted-message")
                && button
                    .label()
                    .is_some_and(|label| label.starts_with("Reply\n"))
        })
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    stale_quote.emit_clicked();
    pump_until(
        || {
            ui.model.borrow().messages.iter().any(|message| {
                message.id.local_id == "m3"
                    && message
                        .reply_to
                        .as_ref()
                        .is_some_and(|target| target.local_id == "m1")
            }) && ui
                .model
                .borrow()
                .messages
                .iter()
                .any(|message| message.id.local_id == "m1")
        },
        "clicking a stale reply refreshes its target and retains the loaded original",
    );

    let retained_messages = ui.model.borrow().messages.clone();
    ui.request(Request::ReplyContext(MessageId::new(id(), "stale-target")));
    pump_until(
        || {
            ui.model
                .borrow()
                .notice
                .contains("Your conversation is still open")
        },
        "unavailable reply destination keeps the conversation visible",
    );
    assert_eq!(ui.model.borrow().messages, retained_messages);
    ui.model.borrow_mut().notice.clear();

    let missing_original_reply = json!({
        "id":{"conversation_id":id(),"local_id":"m6"},
        "sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},
        "transport":"rcs","sent_at":1794407180000000i64,
        "text":"A final note from the earlier conversation.",
        "attachments":[],
        "reply_to":{"conversation_id":id(),"local_id":"m0"},
        "reply_preview":"Quoted text from phone",
        "reactions":[],"deleted":false
    });
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response(
            "message_added",
            json!({"message":missing_original_reply.clone()}),
        ),
    );
    pump_until(
        || ui.model.borrow().messages.len() == 6,
        "subscription adds a reply to an unloaded original",
    );
    let messages_before_missing_quote = ui.model.borrow().messages.clone();
    let _missing_quote = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
            button.has_css_class("quoted-message")
                && button
                    .label()
                    .is_some_and(|label| label.contains("Quoted text from phone"))
        })
    })
    .expect("reply to an unloaded original shows the phone excerpt immediately");
    pump_until(
        || {
            find_widget(ui.thread.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
                    button.has_css_class("quoted-message")
                        && button
                            .label()
                            .is_some_and(|label| label.contains("Found in saved history"))
                })
            })
            .is_some()
        },
        "unloaded quote resolves from saved message context",
    );
    assert_eq!(
        ui.model.borrow().messages,
        messages_before_missing_quote,
        "fetching quote context does not replace or change the current thread"
    );
    let resolved_quote = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
            button.has_css_class("quoted-message")
                && button
                    .label()
                    .is_some_and(|label| label.contains("Found in saved history"))
        })
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    resolved_quote.emit_clicked();
    let missing_target = MessageId::new(id(), "m0");
    pump_until(
        || {
            let model = ui.model.borrow();
            model.anchor.as_ref() == Some(&missing_target)
                && model.messages.iter().any(|message| {
                    message.id == missing_target
                        && message.text.as_deref() == Some("Found in saved history")
                })
        },
        "resolved quote opens the original saved message context",
    );
    ui.open(id(), None);
    pump_until(
        || {
            let model = ui.model.borrow();
            model.selected.as_ref() == Some(&id())
                && model.anchor.is_none()
                && model.messages.len() >= 5
                && model
                    .messages
                    .last()
                    .is_some_and(|message| message.id.local_id == "m5")
        },
        "returning from quoted context reopens latest messages",
    );
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("message_added", json!({"message":missing_original_reply})),
    );
    pump_until(
        || {
            find_widget(ui.thread.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
                    button.has_css_class("quoted-message")
                        && button
                            .label()
                            .is_some_and(|label| label.contains("Found in saved history"))
                })
            })
            .is_some()
        },
        "latest thread refetches its unloaded quote",
    );
    let updated_original = json!({
        "id":{"conversation_id":id(),"local_id":"m0"},
        "sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},
        "transport":"rcs","sent_at":1,
        "text":"Updated saved history text",
        "attachments":[],"reply_to":null,"reactions":[],"deleted":false
    });
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("message_updated", json!({"message":updated_original})),
    );
    pump_until(
        || {
            find_widget(ui.thread.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
                    button.has_css_class("quoted-message")
                        && button
                            .label()
                            .is_some_and(|label| label.contains("Updated saved history text"))
                })
            })
            .is_some()
        },
        "subscription update refreshes a cached quote",
    );
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response(
            "message_removed",
            json!({"message_id":{"conversation_id":id(),"local_id":"m0"}}),
        ),
    );
    pump_until(
        || {
            find_widget(ui.thread.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
                    button.has_css_class("quoted-message")
                        && button
                            .label()
                            .is_some_and(|label| label.contains("Quoted text from phone"))
                })
            })
            .is_some()
                && ui
                    .model
                    .borrow()
                    .messages
                    .iter()
                    .any(|message| message.id.local_id == "m6")
        },
        "subscription removal invalidates a cached quote",
    );

    let original_text = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "Hey! Are we still on for Saturday?")
    })
    .unwrap();
    let message_row = ancestor_with_class(&original_text, "message-row").unwrap();
    // At narrow widths the older row can be outside the scroll viewport.
    // Bring it into view as a user would before opening its actions.
    ui.jump_to(&MessageId {
        conversation_id: id(),
        local_id: "m1".into(),
    });
    wait_for_layout(&ui.window);
    let actions = find_widget(&message_row, &|widget| {
        widget
            .downcast_ref::<gtk::MenuButton>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("Message actions"))
    })
    .unwrap()
    .downcast::<gtk::MenuButton>()
    .unwrap();
    actions.popup();
    let actions_popover = actions.popover().expect("message actions popover");
    pump_until(
        || actions_popover.is_visible(),
        "message actions menu opens",
    );
    let copy_action = find_widget(actions_popover.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("Copy text"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    copy_action.emit_clicked();
    let copied_text = Rc::new(RefCell::new(None));
    let copied = copied_text.clone();
    ui.window
        .clipboard()
        .read_text_async(None::<&gio::Cancellable>, move |result| {
            *copied.borrow_mut() = result.ok().flatten().map(|value| value.to_string());
        });
    pump_until(
        || copied_text.borrow().as_deref() == Some("Hey! Are we still on for Saturday?"),
        "message actions copies original text",
    );
    pump_until(
        || !actions_popover.is_visible() && !actions.is_active(),
        "copy action finishes closing its menu before reopening",
    );
    actions.popup();
    pump_until(
        || actions_popover.is_visible(),
        "message actions menu reopens",
    );
    let reply_action = find_widget(actions_popover.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("Reply"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    reply_action.emit_clicked();
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| draft.value.reply_to == Some(MessageId::new(id(), "m1")))
        },
        "message actions reply targets original message",
    );
    ui.set_reply(None);
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| !draft.dirty && !draft.saving)
        },
        "reply draft clears before inspecting reaction details",
    );
    ui.jump_to(&MessageId::new(id(), "m1"));
    wait_for_layout(&ui.window);

    let reaction_before = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.has_css_class("reaction-emoji") && label.text() == "👍")
    })
    .expect("initial reaction aggregate");
    let reaction_chip = ancestor_with_class(&reaction_before, "reaction-chip")
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    assert!(
        !reaction_chip.has_css_class("own-reaction"),
        "another person's reaction does not use the own-reaction highlight"
    );
    assert!(
        find_widget(reaction_chip.upcast_ref(), &|widget| widget
            .is::<adw::Avatar>())
        .is_none(),
        "direct reactions show the emoji without faces"
    );
    reaction_chip.set_active(true);
    let column = reaction_chip.parent().unwrap().parent().unwrap();
    let people = find_widget(&column, &|widget| widget.has_css_class("reaction-people"))
        .unwrap()
        .downcast::<gtk::Revealer>()
        .unwrap();
    pump_until(
        || {
            people.is_child_revealed()
                && find_widget(people.upcast_ref(), &|widget| {
                    widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
                        label.has_css_class("reaction-person") && label.text() == "Alex Example"
                    })
                })
                .is_some()
        },
        "inline reaction details shows contact name",
    );
    pump_until(
        || {
            find_widget(people.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<adw::Avatar>()
                    .is_some_and(|avatar| avatar.custom_image().is_some())
            })
            .is_some()
        },
        "inline reaction details uses synced contact photo",
    );
    assert!(
        find_widget(people.upcast_ref(), &|widget| widget
            .has_css_class("reaction-remove"))
        .is_none(),
        "someone else's reaction details cannot offer removal"
    );
    pump_until(
        || people.is_child_revealed(),
        "inline reaction details finishes expanding",
    );
    assert!(
        people.height() <= 36,
        "one reaction person uses a compact inline row, got {}px",
        people.height()
    );
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        let path = PathBuf::from(path);
        let name = format!(
            "{}-reactions.png",
            path.file_stem().unwrap().to_string_lossy()
        );
        capture_fixture(&ui.window, path.with_file_name(name));
    }
    reaction_chip.set_active(false);
    pump_until(
        || !people.reveals_child() && !reaction_chip.is_active(),
        "inline reaction details collapse",
    );
    actions.popup();
    assert!(
        find_widget(actions_popover.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.label().as_deref() == Some("Remove my 👍 reaction"))
        })
        .is_none(),
        "someone else's reaction must not be offered as my removable reaction"
    );
    let more_reactions = find_widget(actions_popover.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::MenuButton>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("More reactions"))
    })
    .expect("full emoji reaction picker")
    .downcast::<gtk::MenuButton>()
    .unwrap();
    let painted = Rc::new(Cell::new(false));
    let painted_signal = painted.clone();
    let first_frame = RefCell::new(crate::trace::Span::new("emoji first paint"));
    let popup_time = crate::trace::Span::new("emoji popup call");
    more_reactions.popup();
    drop(popup_time);
    let chooser = more_reactions
        .popover()
        .unwrap()
        .downcast::<gtk::EmojiChooser>()
        .expect("native emoji chooser with search and categories");
    let clock = chooser.frame_clock().unwrap();
    let frame = clock.connect_after_paint(move |_| {
        first_frame.take();
        painted_signal.set(true);
    });
    pump_until(
        || painted.get() && chooser.is_visible(),
        "full emoji picker opens",
    );
    clock.disconnect(frame);
    for emoji in ["🦊", "👩🏽‍💻", "🇺🇸"] {
        if emoji == "🇺🇸" {
            ui.emoji_button.popup();
            assert_eq!(
                ui.emoji_button.popover().unwrap(),
                chooser.clone().upcast::<gtk::Popover>()
            );
            assert!(more_reactions.popover().is_none());
            ui.emoji_button.popdown();
            pump_until(|| !chooser.is_visible(), "composer releases picker");
        }
        if !chooser.is_visible() {
            actions.popup();
            let _popup_time = crate::trace::Span::new("emoji repeat popup call");
            more_reactions.popup();
        }
        chooser.emit_by_name::<()>("emoji-picked", &[&emoji]);
        pump_until(
            || {
                requests.lock().unwrap().iter().any(|request| {
                    request["method"] == "messages.react"
                        && request["message_id"]["local_id"] == "m1"
                        && request["emoji"] == emoji
                })
            },
            "full emoji selection preserves Unicode in the reaction request",
        );
        pump_until(
            || !actions_popover.is_visible() && !chooser.is_visible(),
            "emoji selection closes both popovers",
        );
    }
    actions.popup();
    let reaction_action = find_widget(actions_popover.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("👍"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    reaction_action.emit_clicked();
    pump_until(
        || {
            requests.lock().unwrap().iter().any(|request| {
                request["method"] == "messages.react"
                    && request["message_id"]["local_id"] == "m1"
                    && request["emoji"] == "👍"
            })
        },
        "reaction request uses normalized message id",
    );
    assert_eq!(
        reaction_before.downcast_ref::<gtk::Label>().unwrap().text(),
        "👍",
        "accepted reaction keeps the direct-conversation chip emoji-only"
    );
    pump_until(
        || !actions_popover.is_visible() && !actions.is_active(),
        "reaction picker finishes closing",
    );
    let mut own_conversation = ui
        .model
        .borrow()
        .conversations
        .iter()
        .find(|conversation| conversation.id == id())
        .unwrap()
        .clone();
    own_conversation.participants.push(Participant {
        local_id: "self".into(),
        display_name: None,
        address: None,
        is_self: true,
    });
    own_conversation.kind = ConversationKind::Group;
    own_conversation.participants.push(Participant {
        local_id: "jordan".into(),
        display_name: Some("Jordan".into()),
        address: None,
        is_self: false,
    });
    ui.event(Event::State(Box::new(ServerPayload::ConversationUpdated {
        conversation: own_conversation,
    })));
    let mut owned_message = ui
        .model
        .borrow()
        .messages
        .iter()
        .find(|message| message.id == MessageId::new(id(), "m1"))
        .unwrap()
        .clone();
    owned_message.reactions[0]
        .participant_ids
        .push("self".into());
    owned_message.reactions[0].count = 2;
    ui.event(Event::State(Box::new(ServerPayload::MessageUpdated {
        message: owned_message.clone(),
    })));
    let original_text = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "Hey! Are we still on for Saturday?")
    })
    .unwrap();
    let row = ancestor_with_class(&original_text, "message-row").unwrap();
    let mixed_chip = find_widget(&row, &|widget| widget.has_css_class("reaction-chip"))
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    assert!(
        mixed_chip.has_css_class("own-reaction"),
        "a confirmed own reaction stays highlighted while collapsed"
    );
    assert_eq!(
        widgets_with_class(mixed_chip.upcast_ref(), "reaction-face").len(),
        2,
        "group reaction chips show the reacting participants' faces"
    );
    pump_until(
        || {
            widgets_with_class(mixed_chip.upcast_ref(), "reaction-face")
                .iter()
                .any(|widget| {
                    widget
                        .downcast_ref::<adw::Avatar>()
                        .is_some_and(|avatar| avatar.custom_image().is_some())
                })
        },
        "group reaction chip uses the reacting contact's photo",
    );
    mixed_chip.set_active(true);
    let mixed_people = find_widget(&row, &|widget| widget.has_css_class("reaction-people"))
        .unwrap()
        .downcast::<gtk::Revealer>()
        .unwrap();
    pump_until(
        || {
            find_widget(mixed_people.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Label>().is_some_and(|label| {
                    label.has_css_class("reaction-person") && label.text() == "You"
                })
            })
            .is_some()
        },
        "inline reaction details identifies a confirmed self actor",
    );
    let owned_reaction = find_widget(mixed_chip.upcast_ref(), &|widget| {
        widget.has_css_class("reaction-emoji")
    })
    .unwrap();
    let remove_reaction = find_widget(mixed_people.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("Remove"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        pump_until(
            || mixed_people.is_child_revealed(),
            "own reaction details finish expanding",
        );
        let path = PathBuf::from(path);
        capture_fixture(
            &ui.window,
            path.with_file_name(format!(
                "{}-group-reactions.png",
                path.file_stem().unwrap().to_string_lossy()
            )),
        );
    }
    remove_reaction.emit_clicked();
    pump_until(
        || {
            requests.lock().unwrap().iter().any(|request| {
                request["method"] == "messages.unreact"
                    && request["message_id"]["local_id"] == "m1"
                    && request["emoji"] == "👍"
            })
        },
        "reaction removal request uses normalized message id",
    );
    assert_eq!(
        owned_reaction.downcast_ref::<gtk::Label>().unwrap().text(),
        "👍",
        "accepted removal keeps the emoji until the provider confirms the change"
    );
    assert!(
        ui.model
            .borrow()
            .has_own_reaction(&MessageId::new(id(), "m1"), "👍"),
        "accepted removal alone cannot erase the confirmed own reaction"
    );

    pump_until(
        || {
            !ui.pending
                .borrow()
                .values()
                .any(|request| matches!(request, Request::React(..)))
        },
        "reaction removal command finishes",
    );
    owned_message.reactions[0]
        .participant_ids
        .retain(|id| id != "self");
    owned_message.reactions[0].count = 1;
    ui.event(Event::State(Box::new(ServerPayload::MessageUpdated {
        message: owned_message,
    })));
    remove_reaction.emit_clicked();
    assert!(
        !ui.pending
            .borrow()
            .values()
            .any(|request| matches!(request, Request::React(_, _, true))),
        "a stale remove button must not remove a reaction after ownership changes"
    );

    ui.media_button.emit_clicked();
    pump_until(
        || {
            app.windows()
                .iter()
                .any(|window| window.title().as_deref() == Some("Photos and files"))
        },
        "media browser opens from conversation header",
    );
    pump_until(
        || {
            requests
                .lock()
                .unwrap()
                .iter()
                .any(|request| request["method"] == "messages.media")
        },
        "media browser requests saved media",
    );
    let browser = app
        .windows()
        .into_iter()
        .find(|window| window.title().as_deref() == Some("Photos and files"))
        .unwrap();
    let first_photo = find_widget(browser.upcast_ref(), &|widget| {
        widget.has_css_class("image-attachment")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    first_photo.emit_clicked();
    pump_until(
        || {
            app.windows()
                .iter()
                .any(|window| window.title().as_deref() == Some("route.heic"))
        },
        "first media gallery image opens",
    );
    let gallery_viewer = app
        .windows()
        .into_iter()
        .find(|window| window.title().as_deref() == Some("route.heic"))
        .unwrap();
    let next_photo = find_widget(gallery_viewer.upcast_ref(), &|widget| {
        widget.tooltip_text().as_deref() == Some("Next image")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    next_photo.emit_clicked();
    pump_until(
        || {
            app.windows()
                .iter()
                .any(|window| window.title().as_deref() == Some("market-photo.heic"))
        },
        "gallery navigation changes the displayed filename",
    );
    gallery_viewer.close();
    pump_until(
        || {
            find_widget(browser.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text().starts_with("Saved page 1"))
            })
            .is_some()
        },
        "saved media page finishes loading",
    );
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        let path = PathBuf::from(path);
        capture_fixture(
            &browser,
            path.with_file_name(format!(
                "{}-browser.png",
                path.file_stem().unwrap().to_string_lossy()
            )),
        );
    }

    for (name, expected) in [("Files", "notes.cc"), ("Video", "missing-clip.mp4")] {
        find_widget(browser.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::ToggleButton>()
                .is_some_and(|button| button.label().as_deref() == Some(name))
        })
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap()
        .set_active(true);
        assert!(
            find_widget(browser.upcast_ref(), &|widget| widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == expected))
            .is_some(),
            "{name} filter must show {expected}"
        );
        assert!(
            find_widget(browser.upcast_ref(), &|widget| widget
                .has_css_class("image-attachment"))
            .is_none(),
            "category filter hides unrelated photos"
        );
    }
    let previous_view = ui.model.borrow().selected.clone();
    find_widget(browser.upcast_ref(), &|widget| {
        widget.has_css_class("media-message-link")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap()
    .emit_clicked();
    pump_until(
        || {
            !browser.is_visible()
                && ui.model.borrow().anchor.as_ref() == Some(&MessageId::new(id(), "m5"))
        },
        "media item jumps to its saved original message",
    );
    assert!(ui.context_back.is_visible());
    ui.return_to_conversation();
    pump_until(
        || ui.model.borrow().selected == previous_view && !ui.context_back.is_visible(),
        "return from media context restores the conversation",
    );

    let staged_file = gio::File::for_path(&staged_path);
    ui.compose.buffer().set_text("caption to keep");
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| !draft.dirty && draft.value.text == "caption to keep")
        },
        "attachment caption saves before drop",
    );
    let controllers = ui.stack.observe_controllers();
    let drop_target = (0..controllers.n_items())
        .find_map(|index| {
            controllers
                .item(index)
                .and_then(|object| object.downcast::<gtk::DropTarget>().ok())
        })
        .expect("conversation stack file drop controller");
    ui.compose.clipboard().set_text("pasted text");
    ui.compose.buffer().set_text("");
    ui.compose.emit_by_name::<()>("paste-clipboard", &[]);
    pump_until(
        || text(&ui.compose) == "pasted text",
        "ordinary text paste still works",
    );
    ui.compose.buffer().set_text("caption to keep");
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| !draft.dirty)
        },
        "caption restored before image paste",
    );
    let clipboard_image = gtk::gdk::Texture::from_file(&staged_file).unwrap();
    ui.compose.clipboard().set_texture(&clipboard_image);
    ui.compose.emit_by_name::<()>("paste-clipboard", &[]);
    assert!(
        !ui.send.is_sensitive(),
        "send waits for clipboard image preparation"
    );
    pump_until(
        || ui.attachment_row.is_visible() && !ui.attachment_saving(&id()),
        "pasting a clipboard image stages a saved attachment",
    );
    assert_eq!(
        text(&ui.compose),
        "caption to keep",
        "image paste preserves caption"
    );
    let pasted = ui
        .attachment_state
        .borrow()
        .get(&id())
        .unwrap()
        .attachment
        .clone()
        .unwrap();
    assert_eq!(pasted.mime.as_deref(), Some("image/png"));
    assert!(
        std::fs::read(pasted.staged_path.unwrap())
            .unwrap()
            .starts_with(b"\x89PNG\r\n\x1a\n")
    );
    assert!(
        !requests.lock().unwrap().iter().any(is_media_send),
        "pasting an image never sends automatically"
    );
    ui.compose.clipboard().set_texture(&clipboard_image);
    ui.compose.emit_by_name::<()>("paste-clipboard", &[]);
    pump_until(
        || {
            requests.lock().unwrap().iter().any(|request| {
                request["method"] == "messages.save_attachment_draft"
                    && request["queued_files"]
                        .as_array()
                        .is_some_and(|files| files.len() == 1)
            }) && !ui.attachment_saving(&id())
        },
        "repeated image paste queues a second saved image",
    );
    pump_until(
        || !ui.attachment_saving(&id()),
        "second image is saved before individual removal",
    );
    assert!(
        ui.attach.is_sensitive(),
        "file picker stays available with existing attachments"
    );
    let remove_one = find_widget(ui.attachment_row.upcast_ref(), &|widget| {
        widget.has_css_class("attachment-remove")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    remove_one.emit_clicked();
    pump_until(
        || {
            !ui.attachment_saving(&id())
                && ui
                    .attachment_state
                    .borrow()
                    .get(&id())
                    .is_some_and(|state| {
                        state.attachment.is_some() && state.queued_attachments.is_empty()
                    })
        },
        "individual removal preserves the other attachment",
    );
    assert_eq!(text(&ui.compose), "caption to keep");
    let remove_paste = find_widget(ui.attachment_row.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("Clear all attachments"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    remove_paste.emit_clicked();
    pump_until(
        || !ui.attachment_row.is_visible() && !ui.attachment_saving(&id()),
        "pasted image can be removed before another attachment",
    );
    let one_file = gtk::gdk::FileList::from_array(std::slice::from_ref(&staged_file));
    ui.compose
        .clipboard()
        .set_content(Some(&gtk::gdk::ContentProvider::for_value(
            &one_file.to_value(),
        )))
        .unwrap();
    ui.compose.emit_by_name::<()>("paste-clipboard", &[]);
    pump_until(
        || ui.attachment_row.is_visible() && !ui.attachment_saving(&id()),
        "copied image file pastes into the saved attachment draft",
    );
    assert_eq!(
        ui.attachment_state
            .borrow()
            .get(&id())
            .unwrap()
            .attachment
            .as_ref()
            .unwrap()
            .name,
        staged_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    );
    let remove_file_paste = find_widget(ui.attachment_row.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("Clear all attachments"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    remove_file_paste.emit_clicked();
    pump_until(
        || !ui.attachment_row.is_visible() && !ui.attachment_saving(&id()),
        "copied image attachment can be removed",
    );
    let one_file_value = gtk::glib::BoxedValue(one_file.to_value()).to_value();
    assert!(
        drop_target.emit_by_name::<bool>("drop", &[&one_file_value, &0.0f64, &0.0f64]),
        "single local file drop is accepted"
    );
    pump_until(
        || ui.attachment_row.is_visible(),
        "staged attachment preview appears",
    );
    assert!(
        !requests.lock().unwrap().iter().any(is_media_send),
        "staging an attachment does not send it"
    );
    pump_until(
        || {
            ui.attachment_state
                .borrow()
                .get(&id())
                .is_some_and(|draft| draft.attachment.is_some() && !ui.unsaved_attachment(&id()))
        },
        "attachment draft is acknowledged as saved",
    );
    let attachment_state = ui.attachment_state.borrow();
    let saved_path = attachment_state[&id()]
        .attachment
        .as_ref()
        .and_then(|attachment| attachment.staged_path.as_deref())
        .expect("saved attachment has a private staged path");
    assert_ne!(saved_path, staged_path.to_string_lossy());
    assert!(PathBuf::from(saved_path).starts_with(root.join("fixture-attachment-drafts")));
    assert_eq!(
        PathBuf::from(saved_path).file_name(),
        staged_path.file_name(),
        "fake daemon copy keeps the fixture basename"
    );
    drop(attachment_state);
    let multiple_files = gtk::gdk::FileList::from_array(&vec![staged_file.clone(); 11]);
    let multiple_files_value = gtk::glib::BoxedValue(multiple_files.to_value()).to_value();
    assert!(
        !drop_target.emit_by_name::<bool>("drop", &[&multiple_files_value, &0.0f64, &0.0f64]),
        "oversized file batch is rejected"
    );
    assert!(
        ui.attachment_row.is_visible(),
        "rejected drop preserves staged file"
    );
    assert_eq!(
        text(&ui.compose),
        "caption to keep",
        "rejected drop preserves existing caption"
    );
    let remove_attachment = find_widget(ui.attachment_row.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("Clear all attachments"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    remove_attachment.emit_clicked();
    pump_until(
        || {
            !ui.attachment_row.is_visible()
                && ui
                    .attachment_state
                    .borrow()
                    .get(&id())
                    .is_some_and(|draft| draft.attachment.is_none() && draft.revision > 0)
        },
        "attachment can be removed from the draft",
    );
    assert_eq!(
        text(&ui.compose),
        "caption to keep",
        "removing media retains its caption"
    );
    assert!(
        ui.stage_file(id(), &staged_file),
        "fixture image can be staged again"
    );
    pump_until(
        || {
            ui.attachment_state
                .borrow()
                .get(&id())
                .is_some_and(|draft| draft.attachment.is_some() && !ui.unsaved_attachment(&id()))
        },
        "restaged attachment save is acknowledged before sending",
    );
    let first_subscription = subscription_writer
        .lock()
        .unwrap()
        .as_ref()
        .expect("first window subscription remains connected")
        .try_clone()
        .unwrap();
    std::fs::remove_file(&staged_path).expect("original fixture can be removed after staging");
    let restored_window = Window::new(&app);
    restored_window.window.present();
    pump_until(
        || restored_window.model.borrow().connected,
        "second window connects to the same fake daemon",
    );
    restored_window.open(id(), None);
    pump_until(
        || {
            restored_window.model.borrow().selected.as_ref() == Some(&id())
                && restored_window
                    .attachment_state
                    .borrow()
                    .get(&id())
                    .and_then(|draft| draft.attachment.as_ref())
                    .and_then(|attachment| attachment.staged_path.as_ref())
                    .is_some_and(|path| {
                        PathBuf::from(path).starts_with(root.join("fixture-attachment-drafts"))
                            && PathBuf::from(path).is_file()
                    })
        },
        "new window restores private attachment after original source is removed",
    );
    restored_window.window.close();
    drop(restored_window);
    pump_until(
        || subscription_writer.lock().unwrap().is_none(),
        "second window subscription closes",
    );
    *subscription_writer.lock().unwrap() = Some(first_subscription);

    let other = ConversationId::new(MessagingAccountId::new(ACCOUNT), "other");
    ui.open(other.clone(), None);
    pump_until(
        || ui.model.borrow().selected.as_ref() == Some(&other),
        "switch away from attachment draft",
    );
    ui.open(id(), None);
    pump_until(
        || {
            ui.model.borrow().selected.as_ref() == Some(&id())
                && ui
                    .attachment_state
                    .borrow()
                    .get(&id())
                    .is_some_and(|draft| {
                        draft.attachment.as_ref().is_some_and(|attachment| {
                            attachment.staged_path.as_deref().is_some_and(|path| {
                                PathBuf::from(path)
                                    .starts_with(root.join("fixture-attachment-drafts"))
                            })
                        })
                    })
                && ui.attachment_row.is_visible()
                && ui.send.is_sensitive()
        },
        "saved attachment draft restores after switching conversations",
    );
    let saved_file = gio::File::for_uri(&ui.attachments.borrow().get(&id()).unwrap().uri);
    let code_path = root.join("example.cc");
    std::fs::write(&code_path, b"int main() { return 0; }\n").unwrap();
    let extra = gtk::gdk::FileList::from_array(&[saved_file, gio::File::for_path(&code_path)]);
    ui.compose
        .clipboard()
        .set_content(Some(&gtk::gdk::ContentProvider::for_value(
            &extra.to_value(),
        )))
        .unwrap();
    ui.compose.emit_by_name::<()>("paste-clipboard", &[]);
    pump_until(
        || {
            ui.attachment_state
                .borrow()
                .get(&id())
                .is_some_and(|saved| saved.queued_attachments.len() == 2)
                && !ui.attachment_saving(&id())
        },
        "multiple copied files join the existing saved draft",
    );
    assert!(
        find_widget(ui.attachment_row.upcast_ref(), &|widget| widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(
                |label| label.has_css_class("attachment-name") && label.text() == "example.cc"
            ))
        .is_some(),
        "original source filename is visible in the compact file tile"
    );
    ui.send.emit_clicked();
    pump_until(
        || {
            !ui.attachment_saving(&id())
                && ui
                    .attachment_state
                    .borrow()
                    .get(&id())
                    .is_some_and(|state| state.pending_operation.is_some())
        },
        "accepted attachment send is saved without clearing the draft",
    );
    assert_eq!(text(&ui.compose), "caption to keep");
    assert!(ui.attachment_row.is_visible());
    assert!(!ui.send.is_sensitive());
    assert!(!ui.compose.is_editable());
    let pending_op = ui
        .attachment_state
        .borrow()
        .get(&id())
        .unwrap()
        .pending_operation
        .clone()
        .unwrap();
    let active_writer = subscription_writer
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .try_clone()
        .unwrap();
    let pending_window = Window::new(&app);
    pending_window.window.present();
    pump_until(
        || pending_window.model.borrow().connected,
        "replacement window connects during send",
    );
    pending_window.open(id(), None);
    pump_until(
        || {
            pending_window
                .attachment_state
                .borrow()
                .get(&id())
                .is_some_and(|state| {
                    state.pending_operation.as_deref() == Some(pending_op.as_str())
                })
                && !pending_window.send.is_sensitive()
        },
        "replacement window restores a pending send without resubmission",
    );
    assert_eq!(
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| is_media_send(request))
            .count(),
        1
    );
    pending_window.window.close();
    drop(pending_window);
    pump_until(
        || subscription_writer.lock().unwrap().is_none(),
        "pending replacement window closes normally",
    );
    *subscription_writer.lock().unwrap() = Some(active_writer);
    ui.window.present();
    let mut failed = outgoing.lock().unwrap().get(&pending_op).unwrap().clone();
    failed["outcome"] = json!({"provider":{"failed":"rejected"}});
    failed["updated_at"] = json!(2);
    outgoing
        .lock()
        .unwrap()
        .insert(pending_op.clone(), failed.clone());
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("outgoing_operation", json!({"operation":failed})),
    );
    pump_until(
        || {
            find_widget(ui.attachment_row.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Button>()
                    .is_some_and(|button| button.label().as_deref() == Some("Keep editing"))
            })
            .is_some()
        },
        "late send failure keeps the saved selection recoverable",
    );
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        let path = PathBuf::from(path);
        capture_fixture(
            &ui.window,
            path.with_file_name(format!(
                "{}-composer-failed.png",
                path.file_stem().unwrap().to_string_lossy()
            )),
        );
    }
    assert_eq!(text(&ui.compose), "caption to keep");
    let retry = find_widget(ui.attachment_row.upcast_ref(), &|widget| {
        widget.has_css_class("retry-attachment-send")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    retry.emit_clicked();
    pump_until(
        || {
            !ui.attachment_saving(&id())
                && ui
                    .attachment_state
                    .borrow()
                    .get(&id())
                    .is_some_and(|state| {
                        state
                            .pending_operation
                            .as_ref()
                            .is_some_and(|operation| operation != &pending_op)
                    })
        },
        "explicit attachment retry submits the saved group once",
    );
    let operation_id = ui
        .attachment_state
        .borrow()
        .get(&id())
        .unwrap()
        .pending_operation
        .clone()
        .unwrap();
    let mut confirmed = outgoing.lock().unwrap().get(&operation_id).unwrap().clone();
    confirmed["outcome"] = json!({"provider":"sent"});
    confirmed["updated_at"] = json!(3);
    outgoing
        .lock()
        .unwrap()
        .insert(operation_id, confirmed.clone());
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("outgoing_operation", json!({"operation":confirmed})),
    );
    pump_until(
        || {
            !ui.attachment_row.is_visible()
                && text(&ui.compose).is_empty()
                && requests.lock().unwrap().iter().any(|request| {
                    is_media_send(request)
                        && request["conversation_id"]["local_id"] == "thread-1"
                        && request["caption"] == "caption to keep"
                })
                && ui
                    .attachment_state
                    .borrow()
                    .get(&id())
                    .is_some_and(|draft| draft.attachment.is_none() && draft.revision > 0)
        },
        "accepted attachment send retains caption in request then clears captured draft",
    );
    let media_sends = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| is_media_send(request))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        media_sends.len(),
        2,
        "only an explicit retry adds a second grouped send request"
    );
    assert_eq!(media_sends[0]["caption"], "caption to keep");
    assert_eq!(media_sends[0]["method"], "messages.send_files");
    assert_eq!(media_sends[0]["file_urls"].as_array().unwrap().len(), 3);
    let retry_file = gio::File::for_uri(media_sends[0]["file_urls"][0].as_str().unwrap());
    assert!(ui.stage_files(id(), &[retry_file.clone(), retry_file]));
    pump_until(
        || !ui.attachment_saving(&id()),
        "second batch saves before failure check",
    );
    let send_count = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| is_media_send(r))
        .count();
    fail_send.store(true, Ordering::SeqCst);
    ui.send.emit_clicked();
    pump_until(
        || {
            ui.model
                .borrow()
                .send_notices
                .get(&id())
                .is_some_and(|notice| notice.contains("unknown"))
        },
        "uncertain attachment send stops the batch",
    );
    assert_eq!(
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| is_media_send(r))
            .count(),
        send_count + 1
    );
    assert_eq!(
        ui.attachment_state
            .borrow()
            .get(&id())
            .unwrap()
            .queued_attachments
            .len(),
        1,
        "unsent files stay in the saved queue after uncertainty"
    );
    let clear_batch = find_widget(ui.attachment_row.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("Clear all attachments"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    clear_batch.emit_clicked();
    pump_until(
        || !ui.attachment_row.is_visible() && !ui.attachment_saving(&id()),
        "failed batch clears only on explicit removal",
    );
    ui.compose.buffer().set_text("");
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| !draft.dirty)
        },
        "empty draft saved before existing round-trip checks",
    );

    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        pump_until(
            || {
                ui.model.borrow().messages.len() >= 4
                    && ui.model.borrow().previews.len() >= conversations().len()
                    && requests
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|request| request["method"] == "messages.previews")
            },
            "history and daemon-requested conversation previews for screenshot",
        );
        capture_fixture(&ui.window, PathBuf::from(path));
    }

    ui.compose.buffer().set_text("persist this text");
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|d| !d.dirty && d.value.revision > 0)
        },
        "draft save through IPC",
    );
    ui.open(
        ConversationId::new(MessagingAccountId::new(ACCOUNT), "other"),
        None,
    );
    ui.open(id(), None);
    pump_until(
        || text(&ui.compose) == "persist this text",
        "restoring saved draft after switching conversations",
    );
    ui.search.set_text("saved term");
    pump_until(
        || !ui.model.borrow().hits.is_empty(),
        "search results from IPC",
    );
    let result_index = ui
        .rows
        .borrow()
        .iter()
        .position(|item| matches!(item, SidebarItem::Chat((_, Some(_)))))
        .expect("saved-message result");
    let result_row = ui
        .list
        .row_at_index(result_index as i32)
        .expect("search hit row");
    ui.list.emit_by_name::<()>("row-activated", &[&result_row]);
    pump_until(
        || ui.model.borrow().anchor.is_some() && !ui.model.borrow().messages.is_empty(),
        "search result opens message context",
    );
    assert!(ui.context_bar.is_visible());
    assert!(ui.context_next.is_sensitive());
    ui.context_next.emit_clicked();
    pump_until(
        || ui.model.borrow().anchor.as_ref() == Some(&MessageId::new(id(), "message-2")),
        "next global result retains surrounding context",
    );
    assert!(ui.context_previous.is_sensitive());
    ui.context_previous.emit_clicked();
    pump_until(
        || ui.model.borrow().anchor.as_ref() == Some(&MessageId::new(id(), "message-1")),
        "previous global result returns to the first match",
    );
    ui.context_back.emit_clicked();
    pump_until(
        || {
            !ui.context_bar.is_visible()
                && ui.model.borrow().anchor.is_none()
                && ui.model.borrow().query.is_empty()
        },
        "return from search restores normal conversation and clears search controls",
    );

    ui.open(id(), None);
    pump_until(
        || ui.model.borrow().selected_draft().is_some_and(|d| d.loaded),
        "thread draft reload",
    );
    let mut unread_conversation = fixture().1;
    unread_conversation.latest_message_id = Some(MessageId::new(id(), "m5"));
    unread_conversation.unread_count = Some(1);
    ui.open(
        ConversationId::new(MessagingAccountId::new(ACCOUNT), "other"),
        None,
    );
    ui.event(Event::State(Box::new(ServerPayload::ConversationUpdated {
        conversation: unread_conversation,
    })));
    ui.event(Event::State(Box::new(ServerPayload::ReadState {
        state: ReadState {
            conversation_id: id(),
            last_read_message_id: Some(MessageId::new(id(), "m1")),
            unread: true,
        },
    })));
    ui.open(id(), None);
    pump_until(
        || {
            ui.unread_visit
                .borrow()
                .as_ref()
                .and_then(|visit| visit.first.as_ref())
                .is_some_and(|first| first.local_id == "m3")
                && !ui.restoring.get()
        },
        "opening an unread chat locates the first incoming message after its read anchor",
    );
    assert!(
        find_widget(ui.thread.upcast_ref(), &|widget| widget
            .has_css_class("unread-divider"))
        .is_some()
    );
    ui.event(Event::State(Box::new(ServerPayload::ReadState {
        state: ReadState {
            conversation_id: id(),
            last_read_message_id: Some(MessageId::new(id(), "m5")),
            unread: false,
        },
    })));
    ui.render_thread();
    assert!(
        find_widget(ui.thread.upcast_ref(), &|widget| widget
            .has_css_class("unread-divider"))
        .is_some(),
        "read acknowledgement does not move the opening unread divider"
    );
    ui.unread_button.emit_clicked();
    pump_until(
        || !ui.restoring.get() && ui.navigation_target.borrow().is_none(),
        "first unread action returns to the saved boundary",
    );
    ui.open(
        ConversationId::new(MessagingAccountId::new(ACCOUNT), "other"),
        None,
    );
    ui.open(id(), None);
    pump_until(
        || ui.model.borrow().selected.as_ref() == Some(&id()) && !ui.loading_latest.get(),
        "leaving the chat ends its previous unread visit",
    );
    assert!(ui.unread_visit.borrow().is_none());

    // Offline account state must disable send while retaining an editable draft.
    let mut offline = fixture().0;
    offline.connected = false;
    offline.authenticated = false;
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("account_updated", json!({"account":offline})),
    );
    pump_until(
        || !ui.model.borrow().accounts[0].connected,
        "account offline state event",
    );
    ui.compose.buffer().set_text("offline draft");
    assert!(!ui.send.is_sensitive());
    assert_eq!(text(&ui.compose), "offline draft");
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("account_updated", json!({"account":fixture().0})),
    );
    pump_until(
        || ui.model.borrow().accounts[0].connected,
        "account online state event",
    );

    let compose_controllers = ui.compose.observe_controllers();
    let compose_keys = (0..compose_controllers.n_items())
        .filter_map(|index| compose_controllers.item(index))
        .filter_map(|object| object.downcast::<gtk::EventControllerKey>().ok())
        .find(|controller| controller.propagation_phase() == gtk::PropagationPhase::Capture)
        .expect("composer send key controller");
    ui.compose.buffer().set_text("accepted text");
    assert!(
        !compose_keys.emit_by_name::<bool>(
            "key-pressed",
            &[
                &gtk::gdk::Key::Return,
                &0u32,
                &gtk::gdk::ModifierType::SHIFT_MASK,
            ]
        ),
        "Shift+Enter reaches the text view's newline handler"
    );
    ui.compose.emit_preedit_changed("composing");
    assert!(
        !compose_keys.emit_by_name::<bool>(
            "key-pressed",
            &[
                &gtk::gdk::Key::Return,
                &0u32,
                &gtk::gdk::ModifierType::empty(),
            ]
        ),
        "Enter confirms input-method composition without sending"
    );
    assert!(sent.lock().unwrap().is_empty());
    ui.compose.emit_preedit_changed("");
    assert!(
        compose_keys.emit_by_name::<bool>(
            "key-pressed",
            &[
                &gtk::gdk::Key::Return,
                &0u32,
                &gtk::gdk::ModifierType::empty(),
            ]
        ),
        "Enter sends and does not insert a newline"
    );
    pump_until(
        || {
            sent.lock().unwrap().len() == 1
                && ui.model.borrow().selected_draft().is_some_and(|draft| {
                    draft.loaded && draft.value.pending_operation.as_deref() == Some("op-text-1")
                })
        },
        "accepted text is durably bound before clearing the composer",
    );
    assert_eq!(
        ui.model.borrow().selected_draft().unwrap().value.text,
        "accepted text"
    );
    assert!(!ui.send.is_sensitive());
    assert!(ui.outbox.is_visible());
    assert!(
        !ui.stage_file(id(), &staged_file),
        "a submitted text draft cannot acquire attachments through paste or drop"
    );
    pump_until(
        || {
            ui.sidebar_previews.borrow().iter().any(|preview| {
                preview.conversation == id()
                    && preview.label.upgrade().is_some_and(|label| {
                        ["Submitting ·", "Accepted ·"]
                            .iter()
                            .any(|prefix| label.text().starts_with(prefix))
                    })
            })
        },
        "sidebar identifies the bound sending draft",
    );
    let original_writer = subscription_writer
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .try_clone()
        .unwrap();
    let recovered_text_window = Window::new(&app);
    recovered_text_window.window.present();
    pump_until(
        || recovered_text_window.model.borrow().connected,
        "text recovery window connects",
    );
    recovered_text_window.open(id(), None);
    pump_until(
        || {
            recovered_text_window
                .model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| {
                    draft.loaded && draft.value.pending_operation.as_deref() == Some("op-text-1")
                })
        },
        "replacement window restores the bound text send",
    );
    assert!(recovered_text_window.outbox.is_visible());
    assert!(!recovered_text_window.send.is_sensitive());
    assert_eq!(
        sent.lock().unwrap().len(),
        1,
        "reopening never resubmits text"
    );
    recovered_text_window.window.close();
    drop(recovered_text_window);
    pump_until(
        || subscription_writer.lock().unwrap().is_none(),
        "text recovery window closes normally",
    );
    *subscription_writer.lock().unwrap() = Some(original_writer);
    ui.window.present();
    let sidebar_row_before_failure = ui.list.selected_row();
    let mut failed_text = outgoing.lock().unwrap().get("op-text-1").unwrap().clone();
    failed_text["outcome"] = json!({"provider":{"failed":"rejected"}});
    outgoing
        .lock()
        .unwrap()
        .insert("op-text-1".into(), failed_text.clone());
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("outgoing_operation", json!({"operation":failed_text})),
    );
    pump_until(
        || {
            find_widget(ui.outbox.upcast_ref(), &|widget| {
                widget.has_css_class("retry-send")
            })
            .is_some()
        },
        "failed text offers explicit retry",
    );
    pump_until(
        || {
            ui.sidebar_previews.borrow().iter().any(|preview| {
                preview.conversation == id()
                    && preview
                        .label
                        .upgrade()
                        .is_some_and(|label| label.text().starts_with("Not sent ·"))
            })
        },
        "sidebar identifies the failed bound draft",
    );
    assert_eq!(
        ui.list.selected_row(),
        sidebar_row_before_failure,
        "send status changes preserve the conversation row and its avatar"
    );

    assert_eq!(
        sent.lock().unwrap().len(),
        1,
        "failure never resubmits automatically"
    );
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        let path = PathBuf::from(path);
        capture_fixture(
            &ui.window,
            path.with_file_name(format!(
                "{}-text-failed.png",
                path.file_stem().unwrap().to_string_lossy()
            )),
        );
    }

    let stale_draft = ui.model.borrow().selected_draft().unwrap().value.clone();
    let stale_read = ui.sequence.get() + 1;
    ui.sequence.set(stale_read);
    ui.pending
        .borrow_mut()
        .insert(stale_read, Request::Draft(id()));
    find_widget(ui.outbox.upcast_ref(), &|widget| {
        widget.has_css_class("retry-send")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap()
    .emit_clicked();
    pump_until(
        || {
            sent.lock().unwrap().len() == 2
                && ui.model.borrow().selected_draft().is_some_and(|draft| {
                    draft.loaded && draft.value.pending_operation.as_deref() == Some("op-text-2")
                })
        },
        "explicit retry submits the retained text once",
    );
    assert_eq!(sent.lock().unwrap()[0], "accepted text");
    assert_eq!(sent.lock().unwrap()[1], "accepted text");
    ui.event(Event::Reply(stale_read, Ok(Reply::Draft(stale_draft))));
    assert_eq!(
        ui.model
            .borrow()
            .selected_draft()
            .unwrap()
            .value
            .pending_operation
            .as_deref(),
        Some("op-text-2"),
        "a delayed read cannot restore a previous submission binding"
    );

    let mut confirmed = outgoing.lock().unwrap().get("op-text-2").unwrap().clone();
    confirmed["outcome"] = json!({"provider":"sent"});
    outgoing
        .lock()
        .unwrap()
        .insert("op-text-2".into(), confirmed.clone());
    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response("outgoing_operation", json!({"operation":confirmed})),
    );
    pump_until(
        || {
            ui.model.borrow().selected_draft().is_some_and(|draft| {
                draft.loaded
                    && draft.value.pending_operation.is_none()
                    && draft.value.text.is_empty()
            })
        },
        "provider sent evidence clears retained text",
    );
    assert!(!ui.outbox.is_visible());
    pump_until(
        || {
            ui.sidebar_previews.borrow().iter().any(|preview| {
                preview.conversation == id()
                    && preview.label.upgrade().is_some_and(|label| {
                        !label.text().starts_with("Draft")
                            && !["Submitting ·", "Accepted ·"]
                                .iter()
                                .any(|prefix| label.text().starts_with(prefix))
                    })
            })
        },
        "confirmed send clears the saved-draft sidebar badge",
    );

    // A historical failed text can be restored for review without sending or
    // overwriting an unrelated draft, even after its original send binding is gone.
    let mut historical = ui
        .model
        .borrow()
        .messages
        .iter()
        .find(|message| message.id.local_id == "m2")
        .unwrap()
        .clone();
    historical.id.local_id = "historical-failure".into();
    historical.text = Some("Text from an earlier failed reply".into());
    historical.reply_to = Some(MessageId::new(id(), "m1"));
    historical.attachments.clear();
    let historical_id = historical.id.clone();
    ui.event(Event::State(Box::new(
        handover_ipc::ServerPayload::MessageAdded {
            message: historical,
        },
    )));
    ui.event(Event::State(Box::new(
        handover_ipc::ServerPayload::MessageStatus {
            update: MessageStatusUpdate {
                message_id: historical_id.clone(),
                status: MessageStatus::Failed(SendFailure::NoRoute),
            },
        },
    )));
    let failed_status = find_widget(ui.thread.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "Failed · No route")
    })
    .expect("reported failure reason in timeline");
    assert_eq!(
        failed_status.tooltip_text().as_deref(),
        Some(crate::messages::model::failure_detail(SendFailure::NoRoute))
    );
    let failed_row = ancestor_with_class(&failed_status, "message-row").unwrap();
    let failed_actions = find_widget(&failed_row, &|widget| {
        widget
            .downcast_ref::<gtk::MenuButton>()
            .is_some_and(|button| button.tooltip_text().as_deref() == Some("Message actions"))
    })
    .unwrap()
    .downcast::<gtk::MenuButton>()
    .unwrap();
    failed_actions.popup();
    let failed_menu = failed_actions.popover().unwrap();
    let restore = find_widget(failed_menu.upcast_ref(), &|widget| {
        widget.has_css_class("review-failed-message")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    let sent_before_review = sent.lock().unwrap().len();
    ui.compose.buffer().set_text("Keep my current draft");
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| !draft.dirty && !draft.saving)
        },
        "existing draft saves before review",
    );
    restore.emit_clicked();
    assert_eq!(text(&ui.compose), "Keep my current draft");
    assert_eq!(sent.lock().unwrap().len(), sent_before_review);
    ui.compose.buffer().set_text("");
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| !draft.dirty && !draft.saving)
        },
        "empty composer saves before review",
    );
    restore.emit_clicked();
    pump_until(
        || {
            text(&ui.compose) == "Text from an earlier failed reply"
                && ui.model.borrow().selected_draft().is_some_and(|draft| {
                    !draft.dirty && draft.value.reply_to == Some(MessageId::new(id(), "m1"))
                })
        },
        "failed reply restores into a saved review draft",
    );
    assert_eq!(
        sent.lock().unwrap().len(),
        sent_before_review,
        "review never submits a message"
    );
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        let path = PathBuf::from(path);
        capture_fixture(
            &ui.window,
            path.with_file_name(format!(
                "{}-review-restored.png",
                path.file_stem().unwrap().to_string_lossy()
            )),
        );
    }

    assert!(
        ui.model
            .borrow()
            .messages
            .iter()
            .any(|message| message.id == historical_id)
    );
    ui.compose.buffer().set_text("");
    ui.set_reply(None);
    pump_until(
        || {
            ui.model
                .borrow()
                .selected_draft()
                .is_some_and(|draft| !draft.dirty && !draft.saving)
        },
        "review draft cleared without sending",
    );
    ui.event(Event::State(Box::new(
        handover_ipc::ServerPayload::OutgoingOperation {
            operation: OutgoingOperation {
                id: "historical-unknown".into(),
                conversation_id: id(),
                kind: OutgoingOperationKind::Text,
                created_at: 1,
                updated_at: 2,
                outcome: OutgoingOutcome::Unknown,
                message_id: Some(historical_id.clone()),
            },
        },
    )));
    ui.review_failed_message(&historical_id);
    assert_eq!(
        text(&ui.compose),
        "",
        "unknown outcome cannot be restored as a confirmed failure"
    );
    ui.event(Event::State(Box::new(
        handover_ipc::ServerPayload::MessageRemoved {
            message_id: historical_id,
        },
    )));

    send_json(
        subscription_writer.lock().unwrap().as_mut().unwrap(),
        response(
            "typing",
            json!({"state":{"conversation_id":id(),"participant_ids":["alex"]}}),
        ),
    );
    pump_until(
        || ui.typing_indicator.text() == "Typing…",
        "typing before interrupted send",
    );
    ui.compose.buffer().set_text("uncertain text");
    let previous_subscriptions = subscriptions.load(Ordering::SeqCst);
    fail_send.store(true, Ordering::SeqCst);
    ui.send.emit_clicked();
    pump_until(
        || {
            sent.lock().unwrap().len() == 3
                && ui
                    .model
                    .borrow()
                    .send_notices
                    .get(&id())
                    .is_some_and(|notice| notice.contains("outcome unknown"))
        },
        "uncertain send failure",
    );
    assert_eq!(
        ui.model.borrow().selected_draft().unwrap().value.text,
        "uncertain text"
    );
    let count = sent.lock().unwrap().len();
    pump_until(
        || subscriptions.load(Ordering::SeqCst) > previous_subscriptions,
        "IPC subscription reconnect after uncertain send",
    );
    assert_eq!(
        ui.model.borrow().selected_draft().unwrap().value.text,
        "uncertain text",
        "reconnect preserves the submitted text"
    );
    pump_until(
        || ui.typing_indicator.text().is_empty(),
        "reconnect clears stale typing",
    );
    assert_eq!(
        sent.lock().unwrap().len(),
        count,
        "reconnect must not replay an uncertain send"
    );
    pump_until(
        || {
            find_widget(ui.outbox.upcast_ref(), &|widget| {
                widget.has_css_class("edit-send") && widget.is_sensitive()
            })
            .is_some()
        },
        "unknown text offers manual review",
    );
    assert!(
        find_widget(ui.outbox.upcast_ref(), &|widget| widget
            .has_css_class("retry-send"))
        .is_none(),
        "unknown sends have no direct retry"
    );
    let edit_unknown = find_widget(ui.outbox.upcast_ref(), &|widget| {
        widget.has_css_class("edit-send")
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    edit_unknown.emit_clicked();
    pump_until(
        || {
            text(&ui.compose) == "uncertain text"
                && ui
                    .model
                    .borrow()
                    .selected_draft()
                    .is_some_and(|draft| draft.value.pending_operation.is_none())
        },
        "manual review restores unknown text without submitting",
    );
    assert_eq!(sent.lock().unwrap().len(), count);

    // This uses the runner's fake helper on PATH. It never launches a real browser or account flow.
    ui.connect_account();
    let setup = setup_window(&app);
    pump_until(
        || {
            find_widget(setup.upcast_ref(), &|widget| {
                widget.downcast_ref::<gtk::Button>().is_some_and(|button| {
                    button.label().as_deref() == Some("Continue in browser")
                        && button.is_sensitive()
                })
            })
            .is_some()
        },
        "fake browser inventory enables setup",
    );
    if let Some(path) = std::env::var_os("HANDOVER_MESSAGES_TEST_SCREENSHOT") {
        let path = PathBuf::from(path);
        let name = format!("{}-setup.png", path.file_stem().unwrap().to_string_lossy());
        capture_fixture(&setup, path.with_file_name(name));
    }
    let continue_button = find_widget(setup.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("Continue in browser"))
    })
    .unwrap()
    .downcast::<gtk::Button>()
    .unwrap();
    continue_button.emit_clicked();
    pump_until(
        || {
            find_widget(setup.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text().contains("Fake setup progress"))
            })
            .is_some()
        },
        "sanitized setup progress",
    );
    pump_until(
        || {
            find_widget(setup.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text().contains("Setup saved."))
            })
            .is_some()
        },
        "sanitized setup completion",
    );
    assert!(
        setup.is_visible(),
        "setup window remains alive through helper callbacks"
    );

    // Keep this window's subscription separate from the routing subprocess below.
    let mut ui_subscription = subscription_writer
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .try_clone()
        .unwrap();
    let binary = PathBuf::from(
        std::env::var_os("HANDOVER_MESSAGES_TEST_BINARY")
            .expect("runner supplies isolated native Messages binary"),
    );
    let first_thread = "first-process-thread";
    let mut first = ChildProcess(
        Command::new(&binary)
            .args(["--account", ACCOUNT, "--conversation", first_thread])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start first native Messages process"),
    );
    pump_until(
        || saw_target(&requests, "messages.select", first_thread),
        "first process routes its requested conversation",
    );
    let second_thread = "thread-2";
    let mut second = ChildProcess(
        Command::new(&binary)
            .args([
                "--account",
                ACCOUNT,
                "--conversation",
                second_thread,
                "--reply",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start second native Messages invocation"),
    );
    pump_until(
        || second.0.try_wait().ok().flatten().is_some(),
        "second invocation exits after GApplication routing",
    );
    assert_eq!(second.0.wait().unwrap().code(), Some(0));
    pump_until(
        || saw_target(&requests, "messages.select", second_thread),
        "second invocation routes target into first process",
    );
    assert!(
        first.0.try_wait().unwrap().is_none(),
        "original GUI process remains alive after routed invocation"
    );
    assert!(saw_target(&requests, "messages.draft", second_thread));

    let history_id = ConversationId::new(MessagingAccountId::new(ACCOUNT), "scroll-history");
    ui.open(history_id.clone(), None);
    pump_until(
        || {
            ui.model.borrow().selected.as_ref() == Some(&history_id)
                && ui.model.borrow().messages.len() == 50
                && !ui.restoring.get()
                && !ui.loading_latest.get()
                && ui.scroll.vadjustment().upper() > ui.scroll.vadjustment().page_size()
        },
        "overflowing newest page in synthetic history",
    );
    let initial_requests = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| {
            request["method"] == "messages.history"
                && request["conversation_id"]["local_id"] == "scroll-history"
        })
        .count();
    assert_eq!(initial_requests, 1);
    let retained_row = ui.thread.first_child().unwrap().next_sibling().unwrap();
    let retained_id = ui.rendered.borrow()[1].clone();
    let anchor = ui.rendered.borrow()[0].clone();
    let anchor_offset = message_bounds(&ui.thread.first_child().unwrap(), &ui.thread).0;
    ui.scroll.vadjustment().set_value(0.0);
    pump_until(
        || {
            requests.lock().unwrap().iter().any(|request| {
                request["method"] == "messages.history"
                    && request["conversation_id"]["local_id"] == "scroll-history"
                    && request["cursor"] == "older-50"
            })
        },
        "automatic older-page request at scroll top",
    );
    for _ in 0..5 {
        ui.scroll.vadjustment().set_value(1.0);
        ui.scroll.vadjustment().set_value(0.0);
    }
    pump_until(
        || ui.model.borrow().messages.len() == 100 && ui.model.borrow().cursor.is_none(),
        "older page prepended and history exhausted",
    );
    pump_until(|| !ui.restoring.get(), "viewport restored after prepend");
    let index = ui
        .rendered
        .borrow()
        .iter()
        .position(|id| id == &anchor)
        .unwrap();
    let mut widget = ui.thread.first_child().unwrap();
    for _ in 0..index {
        widget = widget.next_sibling().unwrap();
    }
    let restored_offset = message_bounds(&widget, &ui.thread).0 - ui.scroll.vadjustment().value();
    let index = ui
        .rendered
        .borrow()
        .iter()
        .position(|id| id == &retained_id)
        .unwrap();
    let mut row = ui.thread.first_child().unwrap();
    for _ in 0..index {
        row = row.next_sibling().unwrap();
    }
    assert_eq!(
        row, retained_row,
        "unchanged message rows should survive prepending history"
    );
    assert!(
        (restored_offset - anchor_offset).abs() <= 2.0,
        "prepending moved the visible message: {anchor_offset} -> {restored_offset}"
    );

    let incoming = json!({
        "id":{"conversation_id":history_id,"local_id":"live-arrival"},
        "sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},
        "transport":"rcs","sent_at":1794408000000000i64,
        "text":"A new message arrived while browsing history.",
        "attachments":[],"reply_to":null,"reactions":[],"deleted":false
    });
    send_json(
        &mut ui_subscription,
        response("message_added", json!({"message":incoming})),
    );
    pump_until(
        || ui.latest.label().as_deref() == Some("1 new message ↓"),
        "one new incoming message while browsing history",
    );
    let anchor_index = ui
        .rendered
        .borrow()
        .iter()
        .position(|message_id| message_id == &anchor)
        .expect("visible history anchor remains rendered");
    let mut anchor_widget = ui.thread.first_child().unwrap();
    for _ in 0..anchor_index {
        anchor_widget = anchor_widget.next_sibling().unwrap();
    }
    let arrival_anchor_offset =
        message_bounds(&anchor_widget, &ui.thread).0 - ui.scroll.vadjustment().value();
    assert!(
        (arrival_anchor_offset - anchor_offset).abs() <= 2.0,
        "incoming message moved the visible history anchor: {anchor_offset} -> {arrival_anchor_offset}"
    );
    let incoming_update = json!({
        "id":{"conversation_id":history_id,"local_id":"live-arrival"},
        "sender":{"local_id":"alex","display_name":"Alex Example","address":null,"is_self":false},
        "transport":"rcs","sent_at":1794408000000000i64,
        "text":"The same incoming message was updated.",
        "attachments":[],"reply_to":null,"reactions":[],"deleted":false
    });
    send_json(
        &mut ui_subscription,
        response("message_updated", json!({"message":incoming_update})),
    );
    pump_until(
        || {
            ui.model.borrow().messages.iter().any(|message| {
                message.id.local_id == "live-arrival"
                    && message.text.as_deref() == Some("The same incoming message was updated.")
            })
        },
        "duplicate message update applied",
    );
    pump_until(
        || !ui.restoring.get(),
        "viewport restored after duplicate message update",
    );
    assert_eq!(ui.latest.label().as_deref(), Some("1 new message ↓"));
    ui.latest.emit_clicked();
    pump_until(
        || {
            ui.model.borrow().new_messages.is_empty()
                && ui.scroll.vadjustment().value() + ui.scroll.vadjustment().page_size()
                    >= ui.scroll.vadjustment().upper() - 2.0
        },
        "latest action clears new-message count and scrolls to end",
    );

    let history_requests = || {
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| {
                request["method"] == "messages.history"
                    && request["conversation_id"]["local_id"] == "scroll-history"
            })
            .count()
    };
    assert_eq!(
        history_requests(),
        2,
        "only the initial and one older-page request are expected"
    );
    ui.scroll.vadjustment().set_value(0.0);
    pump_until(
        || ui.scroll.vadjustment().value() == 0.0,
        "repeated top scroll settles",
    );
    thread::sleep(Duration::from_millis(250));
    assert_eq!(
        history_requests(),
        2,
        "exhausted history must not issue more requests"
    );

    // Returning to a retained tail is a scroll, not another history fetch.
    ui.latest.emit_clicked();
    pump_until(
        || {
            !ui.loading_latest.get()
                && ui.scroll.vadjustment().value() + ui.scroll.vadjustment().page_size()
                    >= ui.scroll.vadjustment().upper() - 2.0
        },
        "jump to retained latest messages",
    );
    assert_eq!(history_requests(), 2);
    // A restored location carries its real continuation and pages normally.
    let restored = MessageId::new(history_id.clone(), "history-055");
    ui.open(history_id.clone(), Some(restored.clone()));
    pump_until(
        || !ui.restoring.get() && ui.model.borrow().messages.len() >= 10,
        "restored message context",
    );
    let before_search = ui
        .viewport_anchor()
        .expect("visible history position before search");
    ui.open_search_result(MessageId::new(id(), "m1"));
    pump_until(
        || ui.model.borrow().selected.as_ref() == Some(&id()) && !ui.restoring.get(),
        "search context can open another conversation",
    );
    ui.context_back.emit_clicked();
    pump_until(
        || {
            ui.model.borrow().selected.as_ref() == Some(&history_id)
                && ui.model.borrow().anchor.as_ref() == Some(&restored)
                && !ui.restoring.get()
        },
        "return to search origin restores the old history context",
    );
    let after_search = ui.viewport_anchor().expect("restored history position");
    assert_eq!(after_search.0, before_search.0);
    assert!(
        (after_search.1 - before_search.1).abs() <= 2.0,
        "returning from search moved the visible history position"
    );
    ui.scroll.vadjustment().set_value(0.0);
    pump_until(
        || {
            !ui.restoring.get()
                && ui.model.borrow().messages.len() == 60
                && ui.model.borrow().cursor.is_none()
        },
        "automatic pagination from restored context",
    );
    assert_eq!(ui.model.borrow().anchor.as_ref(), Some(&restored));
    // An old older-page reply must not contaminate a fresh latest view of the same chat.
    ui.open(history_id.clone(), None);
    pump_until(
        || {
            ui.model.borrow().messages.len() == 50
                && !ui.restoring.get()
                && !ui.loading_latest.get()
        },
        "latest page before reopen race",
    );
    ui.scroll.vadjustment().set_value(0.0);
    pump_until(
        || {
            ui.pending.borrow().values().any(
                |request| matches!(request, Request::History(id, Some(_)) if id == &history_id),
            )
        },
        "older request in flight",
    );
    ui.open(history_id.clone(), None);
    pump_until(
        || {
            !ui.restoring.get()
                && !ui.loading_latest.get()
                && !ui
                    .pending
                    .borrow()
                    .values()
                    .any(|request| matches!(request, Request::History(..)))
        },
        "fresh latest view after delayed old reply",
    );
    assert_eq!(ui.model.borrow().messages.len(), 50);
    assert_eq!(ui.model.borrow().cursor.as_deref(), Some("older-50"));

    ui.window.destroy();
    let _ = first.0.kill();
    let _ = first.0.wait();
    drop(Rc::clone(&ui));
}
