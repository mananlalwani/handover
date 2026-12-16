use adw::prelude::*;
use std::io::{Read, Write};

fn point(picture: &gtk::Picture, x: f64, y: f64) -> Option<(f64, f64)> {
    let texture = picture.paintable()?;
    let (width, height) = (
        f64::from(texture.intrinsic_width()),
        f64::from(texture.intrinsic_height()),
    );
    coordinates(
        f64::from(picture.width()),
        f64::from(picture.height()),
        width,
        height,
        x,
        y,
    )
}

fn coordinates(
    view_width: f64,
    view_height: f64,
    width: f64,
    height: f64,
    x: f64,
    y: f64,
) -> Option<(f64, f64)> {
    if width <= 0.0 || height <= 0.0 || view_width <= 0.0 || view_height <= 0.0 {
        return None;
    }
    let scale = (view_width / width).min(view_height / height);
    let (left, top) = (
        (view_width - width * scale) / 2.0,
        (view_height - height * scale) / 2.0,
    );
    let (x, y) = ((x - left) / (width * scale), (y - top) / (height * scale));
    if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
        Some((x, y))
    } else {
        None
    }
}

fn png_frame(input: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut frame = vec![0; 8];
    input.read_exact(&mut frame)?;
    if frame != b"\x89PNG\r\n\x1a\n" {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    loop {
        let mut header = [0; 8];
        input.read_exact(&mut header)?;
        let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        if length > 8 * 1024 * 1024 || frame.len() + length + 12 > 8 * 1024 * 1024 {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        if (frame.len() == 8 && &header[4..] != b"IHDR")
            || (&header[4..] == b"IHDR" && (frame.len() != 8 || length != 13))
            || (&header[4..] == b"IEND" && length != 0)
        {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        frame.extend_from_slice(&header);
        let start = frame.len();
        frame.resize(start + length + 4, 0);
        input.read_exact(&mut frame[start..])?;
        if &header[4..] == b"IHDR" {
            let width = u32::from_be_bytes(frame[start..start + 4].try_into().unwrap());
            let height = u32::from_be_bytes(frame[start + 4..start + 8].try_into().unwrap());
            if width == 0 || height == 0 || width > 4096 || height > 4096 {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
        }
        if &header[4..] == b"IEND" {
            return Ok(frame);
        }
    }
}

fn drop_recipient(
    sessions: &[handover_core::RemoteDesktopSession],
    id: &str,
) -> Option<handover_core::DeviceId> {
    use handover_core::{RemoteDesktopPhase, RemoteDesktopTarget};
    sessions
        .iter()
        .find(|s| {
            s.session_id == id
                && s.phase == RemoteDesktopPhase::Connected
                && s.target == RemoteDesktopTarget::Phone
                && s.screen_allowed
        })
        .map(|s| s.device_id.clone())
}

async fn send_drop(
    session: &str,
    uri: String,
    updates: &async_channel::Sender<&'static str>,
) -> Result<&'static str, handover_ipc::IpcError> {
    use handover_ipc::{Client, ServerPayload};
    let mut events = Client::connect().await?.subscribe_control_center().await?;
    let mut client = Client::connect().await?;
    let Some(device) = drop_recipient(&client.remote_desktop_sessions().await?, session) else {
        return Ok("Phone session ended. Nothing sent.");
    };
    let id = match client
        .send_viewer_file(device.clone(), session.into(), uri)
        .await
    {
        Ok(Some(id)) => id,
        Ok(None) => return Ok("File queued. Delivery unconfirmed."),
        Err(handover_ipc::IpcError::Server { .. }) => {
            return Ok("File declined. Check the phone session and file.");
        }
        Err(error) => return Err(error),
    };
    let _ = updates.send("File queued. Waiting for the phone…").await;
    loop {
        if let ServerPayload::ShareResult { result } = events.next_message().await?.payload
            && result.transfer_id == id
            && result.device_id == device
        {
            return Ok(match result.status {
                handover_core::ShareStatus::Completed => {
                    "Saved on phone. Use Share in the file notification if available."
                }
                handover_core::ShareStatus::Failed => {
                    "File transfer failed. Check Files for details."
                }
            });
        }
    }
}

#[cfg(test)]
fn install_drop(picture: &gtk::Picture, session: String) -> gtk::Label {
    install_drop_with_overlay(picture, session).1
}

fn install_drop_with_overlay(picture: &gtk::Picture, session: String) -> (gtk::Box, gtk::Label) {
    let overlay = gtk::Box::new(gtk::Orientation::Vertical, 8);
    overlay.add_css_class("phone-drop-overlay");
    overlay.set_halign(gtk::Align::Fill);
    overlay.set_valign(gtk::Align::Fill);
    overlay.set_can_target(false);
    overlay.set_visible(false);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("phone-drop-card");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);
    card.set_vexpand(true);
    let icon = gtk::Image::from_icon_name("document-send-symbolic");
    icon.set_pixel_size(34);
    card.append(&icon);
    let title = gtk::Label::new(Some("Drop file to send to phone"));
    title.add_css_class("title-4");
    card.append(&title);
    overlay.append(&card);

    let label = gtk::Label::new(None);
    label.set_visible(false);
    label.connect_label_notify(|label| label.set_visible(!label.text().is_empty()));
    label.add_css_class("phone-status-pill");
    label.set_halign(gtk::Align::Center);
    label.set_valign(gtk::Align::End);
    label.set_margin_bottom(12);
    label.set_margin_start(12);
    label.set_margin_end(12);
    label.set_wrap(true);
    label.set_can_target(false);

    let target = gtk::DropTarget::new(
        gtk::gdk::FileList::static_type(),
        gtk::gdk::DragAction::COPY,
    );
    {
        let overlay = overlay.clone();
        target.connect_enter(move |_, _, _| {
            overlay.set_visible(true);
            gtk::gdk::DragAction::COPY
        });
    }
    {
        let overlay = overlay.clone();
        target.connect_leave(move |_| {
            overlay.set_visible(false);
        });
    }
    let status = label.clone();
    let busy = std::rc::Rc::new(std::cell::Cell::new(false));
    let drop_overlay = overlay.clone();
    target.connect_drop(move |_, value, _, _| {
        drop_overlay.set_visible(false);
        if busy.get() {
            return false;
        }
        let Ok(files) = value.get::<gtk::gdk::FileList>() else {
            return false;
        };
        let files = files.files();
        let [file] = files.as_slice() else {
            status.set_text("Drop one file at a time.");
            return false;
        };
        let Some(path) = file.path() else {
            status.set_text("Choose a local file.");
            return false;
        };
        let uri = file.uri().to_string();
        busy.set(true);
        status.set_text("Checking file and phone session…");
        let (updates, receiver) = async_channel::bounded(2);
        let session = session.clone();
        std::thread::spawn(move || {
            let outcome = if !path.is_file() {
                "Only regular files can be sent."
            } else if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                runtime.block_on(async {
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(180),
                        send_drop(&session, uri, &updates),
                    )
                    .await
                    {
                        Ok(Ok(message)) => message,
                        _ => "Delivery unconfirmed. Check Files.",
                    }
                })
            } else {
                "Could not start file transfer."
            };
            let _ = updates.send_blocking(outcome);
        });
        let status = status.clone();
        let busy = busy.clone();
        gtk::glib::spawn_future_local(async move {
            while let Ok(update) = receiver.recv().await {
                status.set_text(update);
            }
            busy.set(false);
        });
        true
    });
    picture.add_controller(target);
    (overlay, label)
}

fn toggle_fullscreen(window: &adw::ApplicationWindow) {
    if window.is_fullscreen() {
        window.unfullscreen();
    } else {
        window.fullscreen();
    }
}

fn install_scroll(picture: &gtk::Picture, output: std::sync::mpsc::SyncSender<String>) {
    use gtk::EventControllerScrollFlags as Flags;
    let scroll = gtk::EventControllerScroll::new(Flags::VERTICAL | Flags::DISCRETE);
    let last = std::cell::Cell::new(None::<std::time::Instant>);
    // Some backends omit pointer coordinates from wheel events.
    let pointer = std::rc::Rc::new(std::cell::Cell::new(None));
    let motion = gtk::EventControllerMotion::new();
    let current = pointer.clone();
    motion.connect_enter(move |_, x, y| current.set(Some((x, y))));
    let current = pointer.clone();
    motion.connect_motion(move |_, x, y| current.set(Some((x, y))));
    let current = pointer.clone();
    motion.connect_leave(move |_| current.set(None));
    picture.add_controller(motion);
    let weak = picture.downgrade();
    scroll.connect_scroll(move |_, _, dy| {
        let position = pointer.get().and_then(|(x, y)| point(&weak.upgrade()?, x, y));
        let Some((x, y)) = position else { return gtk::glib::Propagation::Proceed; };
        if dy != 0.0 && last.get().is_none_or(|t| t.elapsed().as_millis() >= 150) {
            let start = y.clamp(0.25, 0.75);
            let end = start - dy.signum() * 0.22;
            let command = serde_json::json!({"action":"swipe", "x":x, "y":start, "end_x":x, "end_y":end, "duration_ms":140});
            if output.try_send(command.to_string()).is_ok() { last.set(Some(std::time::Instant::now())); }
        }
        gtk::glib::Propagation::Stop
    });
    picture.add_controller(scroll);
}

const VIEWER_CSS: &str = "
.phone-viewer-stage { background: #0e1014; }
.phone-drop-overlay { background: alpha(#0e1014, 0.72); padding: 24px; }
.phone-drop-card { background: alpha(#1b1f26, 0.96); color: #f2f4f8; border: 2px dashed @accent_bg_color; border-radius: 16px; padding: 24px 28px; box-shadow: 0 10px 28px alpha(#000000, 0.45); }
.phone-status-pill { background: alpha(#1b1f26, 0.92); color: #f2f4f8; border: 1px solid alpha(#ffffff, 0.14); border-radius: 9999px; padding: 6px 14px; font-size: 12px; box-shadow: 0 4px 14px alpha(#000000, 0.35); }
";

fn save_screenshot(
    window: &adw::ApplicationWindow,
    picture: &gtk::Picture,
    bytes: &[u8],
) -> String {
    if let Some(paintable) = picture.paintable()
        && let Ok(texture) = paintable.downcast::<gtk::gdk::Texture>()
    {
        window.clipboard().set_texture(&texture);
    }
    let dir = gtk::glib::user_special_dir(gtk::glib::UserDirectory::Pictures)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Pictures")))
        .unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("handover-phone-{stamp}.png"));
    match std::fs::write(&path, bytes) {
        Ok(()) => format!(
            "Screenshot copied and saved to {}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Pictures")
        ),
        Err(_) => "Screenshot copied to clipboard".to_owned(),
    }
}

fn snap_aspect(window: &adw::ApplicationWindow, picture: &gtk::Picture) {
    let Some(paintable) = picture.paintable() else {
        return;
    };
    let (w, h) = (
        f64::from(paintable.intrinsic_width()),
        f64::from(paintable.intrinsic_height()),
    );
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let target_h = if h >= w { 760.0 } else { 520.0 };
    let target_w = (target_h * (w / h)).clamp(300.0, 1100.0);
    window.set_default_size(target_w.round() as i32, target_h.round() as i32);
}

pub(crate) fn run(control: bool, session: Option<String>) -> gtk::glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("org.handover.PhoneViewer")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let provider = gtk::CssProvider::new();
        provider.load_from_data(VIEWER_CSS);
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let window = adw::ApplicationWindow::builder().application(app).title("Phone screen")
            .default_width(400).default_height(760).build();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let title = adw::WindowTitle::new("Phone screen", if control { "Control approved" } else { "View only" });
        header.set_title_widget(Some(&title));
        let stop = gtk::Button::from_icon_name("media-playback-stop-symbolic");
        stop.set_tooltip_text(Some("Stop sharing"));
        stop.update_property(&[gtk::accessible::Property::Label("Stop sharing")]);
        let weak = window.downgrade();
        stop.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() { window.close(); }
        });
        header.pack_start(&stop);
        let latest_frame: std::rc::Rc<std::cell::RefCell<Option<std::sync::Arc<[u8]>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let screenshot_btn = gtk::Button::from_icon_name("camera-photo-symbolic");
        screenshot_btn.set_tooltip_text(Some("Screenshot phone (Ctrl+S)"));
        screenshot_btn.update_property(&[gtk::accessible::Property::Label("Screenshot phone")]);
        header.pack_end(&screenshot_btn);
        let compact_mode = std::rc::Rc::new(std::cell::Cell::new(false));
        let compact_btn = gtk::ToggleButton::new();
        compact_btn.set_icon_name("view-pin-symbolic");
        compact_btn.set_tooltip_text(Some("Minimal frame (Ctrl+Shift+T)"));
        compact_btn.update_property(&[gtk::accessible::Property::Label("Minimal frame")]);
        {
            let bars = toolbar.downgrade();
            let compact = compact_mode.clone();
            let weak = window.downgrade();
            compact_btn.connect_toggled(move |btn| {
                let active = btn.is_active();
                compact.set(active);
                if let Some(bars) = bars.upgrade() {
                    let full = weak.upgrade().is_some_and(|w| w.is_fullscreen());
                    let reveal = !full && !active;
                    bars.set_reveal_top_bars(reveal);
                    bars.set_reveal_bottom_bars(reveal);
                }
            });
        }
        header.pack_end(&compact_btn);
        let fullscreen = gtk::Button::from_icon_name("view-fullscreen-symbolic");
        fullscreen.set_tooltip_text(Some("Full screen (F11)"));
        fullscreen.update_property(&[gtk::accessible::Property::Label("Full screen")]);
        let weak = window.downgrade();
        fullscreen.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() { toggle_fullscreen(&window); }
        });
        header.pack_end(&fullscreen);
        toolbar.add_top_bar(&header);
        let content = gtk::Overlay::new();
        content.add_css_class("phone-viewer-stage");
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Contain);
        picture.set_can_shrink(true);
        picture.set_focusable(control);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        let loading = gtk::Box::new(gtk::Orientation::Vertical, 12);
        loading.set_halign(gtk::Align::Center);
        loading.set_valign(gtk::Align::Center);
        let spinner = gtk::Spinner::new();
        spinner.set_halign(gtk::Align::Center);
        spinner.start();
        loading.append(&spinner);
        loading.append(&gtk::Label::new(Some("Waiting for phone screen…")));
        stack.add_named(&loading, Some("loading"));
        stack.add_named(&picture, Some("frame"));
        content.set_child(Some(&stack));
        let viewer_notice = gtk::Label::new(None);
        viewer_notice.set_visible(false);
        viewer_notice.connect_label_notify(|l| l.set_visible(!l.text().is_empty()));
        viewer_notice.add_css_class("phone-status-pill");
        viewer_notice.set_halign(gtk::Align::Center);
        viewer_notice.set_valign(gtk::Align::End);
        viewer_notice.set_margin_bottom(12);
        viewer_notice.set_can_target(false);
        content.add_overlay(&viewer_notice);
        if let Some(id) = session.clone() {
            let (drop_overlay, status_pill) = install_drop_with_overlay(&picture, id);
            content.add_overlay(&drop_overlay);
            content.add_overlay(&status_pill);
        }
        {
            let weak_win = window.downgrade();
            let weak_pic = picture.downgrade();
            let frame_ref = latest_frame.clone();
            let notice = viewer_notice.clone();
            screenshot_btn.connect_clicked(move |_| {
                if let (Some(win), Some(pic)) = (weak_win.upgrade(), weak_pic.upgrade())
                    && let Some(bytes) = frame_ref.borrow().as_deref()
                {
                    let msg = save_screenshot(&win, &pic, bytes);
                    notice.set_text(&msg);
                    let notice_clear = notice.clone();
                    gtk::glib::timeout_add_local_once(
                        std::time::Duration::from_secs(3),
                        move || {
                            if notice_clear.text() == msg {
                                notice_clear.set_text("");
                            }
                        },
                    );
                }
            });
        }
        toolbar.set_content(Some(&content));
        let bars = toolbar.downgrade();
        let compact_for_full = compact_mode.clone();
        window.connect_fullscreened_notify(move |window| {
            if let Some(bars) = bars.upgrade() {
                let full = window.is_fullscreen();
                let reveal = !full && !compact_for_full.get();
                bars.set_reveal_top_bars(reveal);
                bars.set_reveal_bottom_bars(reveal);
                fullscreen.set_icon_name(if full { "view-restore-symbolic" } else { "view-fullscreen-symbolic" });
                fullscreen.set_tooltip_text(Some(if full { "Leave full screen (F11)" } else { "Full screen (F11)" }));
                fullscreen.update_property(&[gtk::accessible::Property::Label(if full {
                    "Leave full screen"
                } else {
                    "Full screen"
                })]);
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let bars = toolbar.downgrade();
        let weak = window.downgrade();
        let compact_for_motion = compact_mode.clone();
        motion.connect_motion(move |_, _, y| {
            if let Some(window) = weak.upgrade()
                && (window.is_fullscreen() || compact_for_motion.get())
                && let Some(bars) = bars.upgrade()
            {
                let show_top = y <= 6.0 || (bars.reveals_top_bars() && y < 64.0);
                bars.set_reveal_top_bars(show_top);
                let height = f64::from(window.height());
                if height > 0.0 {
                    let show_bottom = y >= height - 6.0 || (bars.reveals_bottom_bars() && y > height - 64.0);
                    bars.set_reveal_bottom_bars(show_bottom);
                }
            }
        });
        window.add_controller(motion);
        let shortcuts = gtk::EventControllerKey::new();
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = window.downgrade();
        let compact_toggle = compact_btn.downgrade();
        let shot_btn = screenshot_btn.downgrade();
        let pic_for_snap = picture.downgrade();
        shortcuts.connect_key_pressed(move |_, key, _, mods| {
            let mods = mods & gtk::accelerator_get_default_mod_mask();
            if key == gtk::gdk::Key::s
                && mods == gtk::gdk::ModifierType::CONTROL_MASK
                && let Some(btn) = shot_btn.upgrade()
            {
                btn.emit_clicked();
                return gtk::glib::Propagation::Stop;
            }
            if key == gtk::gdk::Key::_0
                && mods == gtk::gdk::ModifierType::CONTROL_MASK
                && let (Some(win), Some(pic)) = (weak.upgrade(), pic_for_snap.upgrade())
            {
                snap_aspect(&win, &pic);
                return gtk::glib::Propagation::Stop;
            }
            if key == gtk::gdk::Key::T
                && mods == (gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::SHIFT_MASK)
                && let Some(btn) = compact_toggle.upgrade()
            {
                btn.set_active(!btn.is_active());
                return gtk::glib::Propagation::Stop;
            }
            if let Some(window) = weak.upgrade() && (key == gtk::gdk::Key::F11 || (window.is_fullscreen() && key == gtk::gdk::Key::Escape)) {
                toggle_fullscreen(&window);
                return gtk::glib::Propagation::Stop;
            }
            gtk::glib::Propagation::Proceed
        });
        window.add_controller(shortcuts);
        let (commands, receiver) = std::sync::mpsc::sync_channel::<String>(8);
        std::thread::spawn(move || {
            let mut output = std::io::stdout().lock();
            for command in receiver {
                if writeln!(output, "{command}").and_then(|_| output.flush()).is_err() { break; }
            }
        });
        if control {
            let fingers = gtk::CheckButton::with_label("Use two fingers for swipes");
            let options = gtk::Box::new(gtk::Orientation::Vertical, 10);
            options.set_margin_top(10);
            options.set_margin_bottom(10);
            options.set_margin_start(10);
            options.set_margin_end(10);
            options.append(&fingers);
            let popover = gtk::Popover::new();
            popover.set_child(Some(&options));
            let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text("Gestures and keyboard").popover(&popover).build();
            more.update_property(&[gtk::accessible::Property::Label("Gestures and keyboard")]);
            header.pack_end(&more);
            install_scroll(&picture, commands.clone());
            let drag = gtk::GestureDrag::new();
            let origin = std::rc::Rc::new(std::cell::Cell::new((0.0, 0.0)));
            let geometry = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
            let initial_geometry = geometry.clone();
            let start = origin.clone();
            let focus = picture.downgrade();
            drag.connect_drag_begin(move |_, x, y| {
                if let Some(picture) = focus.upgrade() {
                    picture.grab_focus();
                    if let Some(frame) = picture.paintable() { initial_geometry.set((frame.intrinsic_width(), frame.intrinsic_height())); }
                }
                start.set((x, y));
            });
            let weak = picture.downgrade();
            let output = commands.clone();
            drag.connect_drag_end(move |_, dx, dy| {
                let Some(picture) = weak.upgrade() else { return; };
                let Some(frame) = picture.paintable() else { return; };
                if geometry.get() != (frame.intrinsic_width(), frame.intrinsic_height()) { return; }
                let (x, y) = origin.get();
                let Some((end_x, end_y)) = point(&picture, x + dx, y + dy) else { return; };
                let Some((x, y)) = point(&picture, x, y) else { return; };
                let command = if dx.abs() + dy.abs() < 8.0 {
                    format!(r#"{{"action":"tap","x":{x},"y":{y}}}"#)
                } else {
                    let action = if fingers.is_active() { "two_finger_swipe" } else { "swipe" };
                    format!(r#"{{"action":"{action}","x":{x},"y":{y},"end_x":{end_x},"end_y":{end_y},"duration_ms":300}}"#)
                };
                let _ = output.try_send(command);
            });
            picture.add_controller(drag);
            let long = gtk::GestureClick::new();
            long.set_button(3);
            let weak = picture.downgrade();
            let output = commands.clone();
            long.connect_pressed(move |_, _, x, y| {
                if let Some(picture) = weak.upgrade() && let Some((x, y)) = point(&picture, x, y) {
                    let _ = output.try_send(format!(r#"{{"action":"long_press","x":{x},"y":{y},"duration_ms":700}}"#));
                }
            });
            picture.add_controller(long);
            let keys = gtk::EventControllerKey::new();
            let output = commands.clone();
            let weak_pic_paste = picture.downgrade();
            keys.connect_key_pressed(move |_, key, _, modifiers| {
                let ctrl = modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK);
                let alt = modifiers.contains(gtk::gdk::ModifierType::ALT_MASK);
                let shift = modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK);
                if ctrl && !alt && !shift && matches!(key, gtk::gdk::Key::v | gtk::gdk::Key::V) {
                    if let Some(pic) = weak_pic_paste.upgrade() {
                        let out = output.clone();
                        pic.clipboard().read_text_async(
                            None::<&gtk::gio::Cancellable>,
                            move |res| {
                                if let Ok(Some(text)) = res {
                                    let s = text.as_str();
                                    if !s.is_empty() && s.len() <= 512 {
                                        let _ = out.try_send(
                                            serde_json::json!({"action":"text", "text":s})
                                                .to_string(),
                                        );
                                    }
                                }
                            },
                        );
                    }
                    return gtk::glib::Propagation::Stop;
                }
                if key == gtk::gdk::Key::Back || (alt && !ctrl && key == gtk::gdk::Key::Left) {
                    let _ = output.try_send(r#"{"action":"back"}"#.to_owned());
                    return gtk::glib::Propagation::Stop;
                }
                if alt && !ctrl && key == gtk::gdk::Key::Home {
                    let _ = output.try_send(r#"{"action":"home"}"#.to_owned());
                    return gtk::glib::Propagation::Stop;
                }
                if ctrl && shift && !alt && matches!(key, gtk::gdk::Key::R | gtk::gdk::Key::r) {
                    let _ = output.try_send(r#"{"action":"recents"}"#.to_owned());
                    return gtk::glib::Propagation::Stop;
                }
                let name = key.name().map(|name| name.to_lowercase()).unwrap_or_default();
                let name = match name.as_str() { "return" => "enter",
                    "iso_left_tab" => "tab", "backspace" => "backspace", other => other };
                let recognized = ["enter", "backspace", "delete", "tab", "escape", "left", "right", "up", "down", "home", "end", "space"].contains(&name) ||
                    (name.len() == 1 && name.as_bytes()[0].is_ascii_lowercase());
                if (ctrl || alt || key.to_unicode().is_none_or(|character| character.is_control())) && !recognized {
                    return gtk::glib::Propagation::Proceed;
                }
                let command = if !ctrl && !alt && let Some(character) = key.to_unicode().filter(|character| !character.is_control()) {
                    serde_json::json!({"action":"text", "text":character.to_string()})
                } else { serde_json::json!({"action":"key", "key":name, "ctrl":ctrl, "alt":alt, "shift":shift}) };
                let _ = output.try_send(command.to_string());
                gtk::glib::Propagation::Stop
            });
            picture.add_controller(keys);
            let hint = gtk::Label::new(Some("Click to tap · Right-click to hold\nDrag to swipe · Wheel to scroll\nAlt+← Back · Alt+Home Home · Ctrl+Shift+R Recents"));
            hint.add_css_class("dim-label");
            hint.add_css_class("caption");
            hint.set_xalign(0.0);
            options.append(&hint);
            let zoom = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            zoom.set_homogeneous(true);
            for (label, scale) in [("Pinch in", 0.5), ("Pinch out", 2.0)] {
                let button = gtk::Button::with_label(label);
                let output = commands.clone();
                button.connect_clicked(move |_| { let _ = output.try_send(format!(r#"{{"action":"pinch","x":0.5,"y":0.5,"scale":{scale}}}"#)); });
                zoom.append(&button);
            }
            options.append(&zoom);
            let text = gtk::Entry::builder().placeholder_text("Type text and press Enter").build();
            let keyboard_hint = gtk::Label::new(Some("Select Handover keyboard on phone"));
            keyboard_hint.add_css_class("dim-label");
            keyboard_hint.add_css_class("caption");
            keyboard_hint.set_xalign(0.0);
            options.append(&keyboard_hint);
            let output = commands.clone();
            text.connect_activate(move |entry| {
                let value = entry.text();
                if !value.is_empty() && value.len() <= 512 {
                    let _ = output.try_send(serde_json::json!({"action":"text", "text":value.as_str()}).to_string());
                    entry.set_text("");
                }
            });
            options.append(&text);
            let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            for (label, icon_name, tooltip, action) in [
                ("Back", "go-previous-symbolic", "Back (Alt+Left)", "back"),
                ("Home", "go-home-symbolic", "Home (Alt+Home)", "home"),
                ("Recents", "view-app-grid-symbolic", "Recents (Ctrl+Shift+R)", "recents"),
            ] {
                let button = gtk::Button::new();
                let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                content.set_halign(gtk::Align::Center);
                content.append(&gtk::Image::from_icon_name(icon_name));
                content.append(&gtk::Label::new(Some(label)));
                button.set_child(Some(&content));
                button.set_tooltip_text(Some(tooltip));
                button.update_property(&[gtk::accessible::Property::Label(label)]);
                let output = commands.clone();
                button.connect_clicked(move |_| { let _ = output.try_send(format!(r#"{{"action":"{action}"}}"#)); });
                actions.append(&button);
            }
            actions.add_css_class("toolbar");
            actions.set_homogeneous(true);
            toolbar.add_bottom_bar(&actions);
        }
        window.set_content(Some(&toolbar));
        let (frames, receiver) =
            async_channel::bounded::<(std::sync::Arc<[u8]>, gtk::gdk::Texture)>(1);
        std::thread::spawn(move || {
            let mut input = std::io::BufReader::with_capacity(64 * 1024, std::io::stdin().lock());
            while let Ok(bytes) = png_frame(&mut input) {
                let frame: std::sync::Arc<[u8]> = bytes.into();
                let Ok(texture) =
                    gtk::gdk::Texture::from_bytes(&gtk::glib::Bytes::from_owned(std::sync::Arc::clone(&frame)))
                else {
                    break;
                };
                if frames.force_send((frame, texture)).is_err() {
                    break;
                }
            }
        });
        let weak = window.downgrade();
        let frame_store = latest_frame.clone();
        gtk::glib::spawn_future_local(async move {
            while let Ok((frame, texture)) = receiver.recv().await {
                *frame_store.borrow_mut() = Some(frame);
                picture.set_paintable(Some(&texture));
                if spinner.is_spinning() {
                    spinner.stop();
                    stack.set_visible_child(&picture);
                }
            }
            if let Some(window) = weak.upgrade() { window.close(); }
        });
        window.present();
    });
    app.run_with_args::<&str>(&[])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drops_require_the_exact_live_phone_session() {
        use handover_core::*;
        let mut session = RemoteDesktopSession {
            session_id: "live".into(),
            device_id: DeviceId::new("phone"),
            target: RemoteDesktopTarget::Phone,
            mode: RemoteDesktopMode::Desktop,
            phase: RemoteDesktopPhase::Connected,
            input_allowed: false,
            screen_allowed: true,
            preview_enabled: true,
            failure: None,
        };
        assert_eq!(
            drop_recipient(std::slice::from_ref(&session), "live"),
            Some(session.device_id.clone())
        );
        assert!(drop_recipient(std::slice::from_ref(&session), "old").is_none());
        session.phase = RemoteDesktopPhase::Closed;
        assert!(drop_recipient(std::slice::from_ref(&session), "live").is_none());
        session.phase = RemoteDesktopPhase::Connected;
        session.target = RemoteDesktopTarget::Computer;
        assert!(drop_recipient(&[session], "live").is_none());
    }
    #[test]
    fn input_tracks_portrait_and_landscape_without_accepting_letterbox_margins() {
        assert_eq!(
            coordinates(400.0, 400.0, 100.0, 200.0, 200.0, 200.0),
            Some((0.5, 0.5))
        );
        assert_eq!(coordinates(400.0, 400.0, 100.0, 200.0, 50.0, 200.0), None);
        assert_eq!(
            coordinates(400.0, 400.0, 200.0, 100.0, 200.0, 200.0),
            Some((0.5, 0.5))
        );
        assert_eq!(coordinates(400.0, 400.0, 200.0, 100.0, 200.0, 50.0), None);
        assert_eq!(coordinates(0.0, 400.0, 200.0, 100.0, 200.0, 200.0), None);
    }
    #[test]
    fn frame_reader_rejects_truncation_and_unbounded_chunks() {
        assert!(png_frame(&mut &b"invalid!"[..]).is_err());
        assert!(png_frame(&mut &b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffIHDR"[..]).is_err());
        assert!(png_frame(&mut &b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0"[..]).is_err());
    }
}

#[cfg(test)]
mod drop_test;
