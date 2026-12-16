//! Local consent UI. No daemon mutation or capture occurs in this process.
use adw::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

pub(crate) fn run(peer: &str, active: bool) -> gtk::glib::ExitCode {
    if peer.is_empty() || peer.chars().count() > 80 || peer.chars().any(char::is_control) {
        return gtk::glib::ExitCode::FAILURE;
    }
    let app = adw::Application::builder()
        .application_id("org.handover.RemoteConsent")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let result = Rc::new(Cell::new(1));
    let answer = result.clone();
    let peer = peer.to_owned();
    app.connect_activate(move |app| {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Desktop sharing")
            .default_width(400)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
        content.set_margin_top(24);
        content.set_margin_bottom(24);
        content.set_margin_start(24);
        content.set_margin_end(24);
        let title = gtk::Label::new(Some(if active { "Desktop sharing allowed" } else { "Share this desktop?" }));
        title.set_wrap(true);
        title.set_xalign(0.0);
        title.add_css_class("title-2");
        content.append(&title);
        let detail = gtk::Label::new(Some(&if active {
            format!("{peer} can view the selected screen. Stop sharing to end this session and revoke control.")
        } else {
            format!("{peer} is requesting a remote session. Next, choose the screen you want to share.")
        }));
        detail.set_wrap(true);
        detail.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        detail.set_xalign(0.0);
        content.append(&detail);
        if active {
            let stop = gtk::Button::with_label("Stop sharing");
            stop.set_halign(gtk::Align::End);
            stop.add_css_class("destructive-action");
            let weak = app.downgrade();
            stop.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() { app.quit(); }
            });
            content.append(&stop);
            window.set_content(Some(&content));
            window.present();
            return;
        }
        let input = gtk::CheckButton::with_label("Allow keyboard and pointer control");
        input.set_halign(gtk::Align::Start);
        content.append(&input);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_halign(gtk::Align::End);
        let deny = gtk::Button::with_label("Cancel");
        let allow = gtk::Button::with_label("Choose screen");
        allow.add_css_class("suggested-action");
        let weak = app.downgrade();
        deny.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.quit();
            }
        });
        let weak = app.downgrade();
        let answer = answer.clone();
        allow.connect_clicked(move |_| {
            answer.set(if input.is_active() { 10 } else { 0 });
            if let Some(app) = weak.upgrade() {
                app.quit();
            }
        });
        actions.append(&deny);
        actions.append(&allow);
        content.append(&actions);
        window.set_content(Some(&content));
        window.present();
    });
    let _ = app.run_with_args::<&str>(&[]);
    gtk::glib::ExitCode::from(result.get())
}
