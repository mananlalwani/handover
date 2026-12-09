mod connection;
mod messages;
mod model;
mod phone_viewer;
mod remote_consent;
mod ui;
use adw::prelude::*;
fn main() -> gtk::glib::ExitCode {
    let arguments: Vec<_> = std::env::args().collect();
    let invoked_as_messages = arguments
        .first()
        .and_then(|arg| std::path::Path::new(arg).file_name())
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "handover-messages");
    if invoked_as_messages {
        return messages::run(&arguments);
    }
    if arguments.get(1).is_some_and(|arg| arg == "--messages") {
        let mut forwarded = Vec::with_capacity(arguments.len().saturating_sub(1));
        if let Some(program) = arguments.first() {
            forwarded.push(program.clone());
        }
        forwarded.extend(arguments.iter().skip(2).cloned());
        return messages::run(&forwarded);
    }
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
    let send_target = if arguments.get(1).is_some_and(|arg| arg == "--send") {
        if arguments.len() > 3 {
            eprintln!("handover-control --send accepts at most one file or URL");
            return gtk::glib::ExitCode::from(2);
        }
        Some(
            arguments
                .get(2)
                .cloned()
                .or_else(|| std::env::var("HANDOVER_SHARE_RESOURCE").ok())
                .filter(|value| !value.trim().is_empty()),
        )
    } else {
        None
    };
    let application = adw::Application::builder()
        .application_id(handover_core::channel::application_id(
            "org.handover.Control",
            "org.handover.Control.Dev",
        ))
        .build();
    let controller = std::rc::Rc::new(std::cell::RefCell::new(None::<std::rc::Rc<ui::Window>>));
    let pending_send = std::rc::Rc::new(std::cell::RefCell::new(send_target));
    application.connect_activate(move |app| {
        let window = controller
            .borrow_mut()
            .get_or_insert_with(|| ui::Window::new(app))
            .clone();
        if let Some(resource) = pending_send.borrow_mut().take() {
            window.open_send(resource);
        }
        window.window.present();
    });
    application.run_with_args(&arguments[..1])
}
