use adw::prelude::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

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

pub(crate) fn run(control: bool) -> gtk::glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("org.handover.PhoneViewer")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let window = adw::ApplicationWindow::builder().application(app).title("Phone screen")
            .default_width(400).default_height(760).build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let status = gtk::Label::new(Some(if control { "Control approved on phone" } else { "View only" }));
        content.append(&status);
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Contain);
        picture.set_focusable(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        content.append(&picture);
        let (commands, receiver) = std::sync::mpsc::sync_channel::<String>(8);
        std::thread::spawn(move || {
            let mut output = std::io::stdout().lock();
            for command in receiver {
                if writeln!(output, "{command}").and_then(|_| output.flush()).is_err() { break; }
            }
        });
        if control {
            let fingers = gtk::CheckButton::with_label("Use two fingers for swipes");
            content.append(&fingers);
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
            keys.connect_key_pressed(move |_, key, _, modifiers| {
                let ctrl = modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK);
                let alt = modifiers.contains(gtk::gdk::ModifierType::ALT_MASK);
                let shift = modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK);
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
            let hint = gtk::Label::new(Some("Click to tap · Drag to swipe · Right-click to hold"));
            content.append(&hint);
            let zoom = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            for (label, scale) in [("Pinch in", 0.5), ("Pinch out", 2.0)] {
                let button = gtk::Button::with_label(label);
                let output = commands.clone();
                button.connect_clicked(move |_| { let _ = output.try_send(format!(r#"{{"action":"pinch","x":0.5,"y":0.5,"scale":{scale}}}"#)); });
                zoom.append(&button);
            }
            content.append(&zoom);
            let text = gtk::Entry::builder().placeholder_text("Text · Select Handover remote keyboard on phone").build();
            let output = commands.clone();
            text.connect_activate(move |entry| {
                let value = entry.text();
                if !value.is_empty() && value.len() <= 512 {
                    let _ = output.try_send(serde_json::json!({"action":"text", "text":value.as_str()}).to_string());
                    entry.set_text("");
                }
            });
            content.append(&text);
            let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            for (label, action) in [("Back", "back"), ("Home", "home"), ("Recents", "recents")] {
                let button = gtk::Button::with_label(label);
                let output = commands.clone();
                button.connect_clicked(move |_| { let _ = output.try_send(format!(r#"{{"action":"{action}"}}"#)); });
                actions.append(&button);
            }
            content.append(&actions);
        }
        let stop = gtk::Button::with_label("Stop sharing");
        let weak = window.downgrade();
        stop.connect_clicked(move |_| { if let Some(window) = weak.upgrade() { window.close(); } });
        content.append(&stop);
        window.set_content(Some(&content));
        let (frames, receiver) = async_channel::bounded(1);
        let input = Arc::new(Mutex::new(std::io::stdin()));
        std::thread::spawn(move || {
            let mut input = input.lock().unwrap();
            while let Ok(bytes) = png_frame(&mut *input) {
                if frames.send_blocking(bytes).is_err() { break; }
            }
        });
        let weak = window.downgrade();
        gtk::glib::spawn_future_local(async move {
            while let Ok(frame) = receiver.recv().await {
                let Ok(texture) = gtk::gdk::Texture::from_bytes(&gtk::glib::Bytes::from_owned(frame)) else { break; };
                picture.set_paintable(Some(&texture));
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
