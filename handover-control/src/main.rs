mod connection;
mod model;
mod phone_viewer;
mod remote_consent;
mod ui;
use adw::prelude::*;
fn main() -> gtk::glib::ExitCode {
    let arguments: Vec<_> = std::env::args().collect();
    if arguments.get(1).is_some_and(|arg| arg == "--phone-viewer") {
        return if arguments.len() == 3 && matches!(arguments[2].as_str(), "view" | "control") {
            phone_viewer::run(arguments[2] == "control")
        } else {
            gtk::glib::ExitCode::FAILURE
        };
    }
    if arguments
        .get(1)
        .is_some_and(|arg| arg == "--remote-consent" || arg == "--remote-session")
    {
        return if arguments.len() == 3 {
            remote_consent::run(&arguments[2], arguments[1] == "--remote-session")
        } else {
            gtk::glib::ExitCode::FAILURE
        };
    }
    let application = adw::Application::builder()
        .application_id(handover_core::channel::application_id(
            "org.handover.Control",
            "org.handover.Control.Dev",
        ))
        .build();
    let controller = std::rc::Rc::new(std::cell::RefCell::new(None::<std::rc::Rc<ui::Window>>));
    application.connect_activate(move |app| {
        let window = controller
            .borrow_mut()
            .get_or_insert_with(|| ui::Window::new(app))
            .clone();
        window.window.present();
    });
    application.run()
}
