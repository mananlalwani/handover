use adw::prelude::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

const WIDTH: i32 = 360;
const HEIGHT: i32 = 640;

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
        picture.set_content_fit(gtk::ContentFit::Fill);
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
            let drag = gtk::GestureDrag::new();
            let origin = std::rc::Rc::new(std::cell::Cell::new((0.0, 0.0)));
            let start = origin.clone();
            drag.connect_drag_begin(move |_, x, y| start.set((x, y)));
            let weak = picture.downgrade();
            let output = commands.clone();
            drag.connect_drag_end(move |_, dx, dy| {
                let Some(picture) = weak.upgrade() else { return; };
                let (x, y) = origin.get();
                let width = f64::from(picture.width().max(1));
                let height = f64::from(picture.height().max(1));
                let coordinate = |value: f64, extent: f64| (value / extent).clamp(0.0, 1.0);
                let (x, y, end_x, end_y) = (coordinate(x, width), coordinate(y, height),
                    coordinate(x + dx, width), coordinate(y + dy, height));
                let command = if dx.abs() + dy.abs() < 8.0 {
                    format!(r#"{{"action":"tap","x":{x},"y":{y}}}"#)
                } else {
                    format!(r#"{{"action":"swipe","x":{x},"y":{y},"end_x":{end_x},"end_y":{end_y},"duration_ms":300}}"#)
                };
                let _ = output.try_send(command);
            });
            picture.add_controller(drag);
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
            loop {
                let mut bytes = vec![0; (WIDTH * HEIGHT * 3) as usize];
                if input.read_exact(&mut bytes).is_err() || frames.send_blocking(bytes).is_err() { break; }
            }
        });
        let weak = window.downgrade();
        gtk::glib::spawn_future_local(async move {
            while let Ok(frame) = receiver.recv().await {
                let texture = gtk::gdk::MemoryTexture::new(WIDTH, HEIGHT, gtk::gdk::MemoryFormat::R8g8b8,
                    &gtk::glib::Bytes::from_owned(frame), (WIDTH * 3) as usize);
                picture.set_paintable(Some(&texture));
            }
            if let Some(window) = weak.upgrade() { window.close(); }
        });
        window.present();
    });
    app.run_with_args::<&str>(&[])
}
