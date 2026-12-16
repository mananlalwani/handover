//! Native presentation of the existing setup tool's bounded, sanitized status stream.
use adw::prelude::*;
use gtk::{gio, glib};
use std::{
    cell::{Cell, RefCell},
    ffi::OsStr,
    path::PathBuf,
    rc::Rc,
};

struct Setup {
    window: adw::ApplicationWindow,
    picker: gtk::DropDown,
    choose: gtk::Button,
    connect: gtk::Button,
    status: gtk::Label,
    spinner: gtk::Spinner,
    verification_card: gtk::Box,
    verification: gtk::Label,
    browsers: RefCell<Vec<PathBuf>>,
    browser: RefCell<Option<PathBuf>>,
    process: RefCell<Option<gio::Subprocess>>,
    buffer: RefCell<Vec<u8>>,
    inventory: Cell<bool>,
    closing: Cell<bool>,
    completed: Cell<bool>,
    saved: Cell<bool>,
}

pub fn present(parent: &impl IsA<gtk::Window>) {
    let window = adw::ApplicationWindow::builder()
        .application(&parent.application().unwrap())
        .transient_for(parent)
        .modal(true)
        .title("Connect Google Messages")
        .default_width(480)
        .default_height(460)
        .build();
    let toolbar = adw::ToolbarView::new();
    window.add_css_class("handover-messages");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    header.add_css_class("app-chrome");
    let space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    space.set_hexpand(true);
    header.append(&space);
    let close = gtk::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("chrome-close");
    close.set_tooltip_text(Some("Close setup"));
    let weak = window.downgrade();
    close.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            window.close();
        }
    });
    header.append(&close);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&header));
    toolbar.add_top_bar(&handle);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
    content.set_margin_top(20);
    content.set_margin_bottom(20);
    content.set_margin_start(24);
    content.set_margin_end(24);
    let icon = gtk::Image::from_icon_name("chat-message-new-symbolic");
    icon.set_pixel_size(48);
    icon.add_css_class("accent");
    content.append(&icon);
    let title = gtk::Label::new(Some("Connect your messages"));
    title.add_css_class("title-1");
    content.append(&title);
    let instructions = gtk::Label::new(Some(
        "Sign in to Google Messages in your browser. When you're done, close the browser from its menu and verify on your phone if asked.",
    ));
    instructions.set_wrap(true);
    instructions.set_justify(gtk::Justification::Center);
    instructions.set_max_width_chars(48);
    instructions.add_css_class("dim-label");
    content.append(&instructions);
    let picker = gtk::DropDown::from_strings(&[]);
    let choose = gtk::Button::with_label("Choose browser executable…");
    let browsers = gtk::ListBox::new();
    browsers.set_selection_mode(gtk::SelectionMode::None);
    browsers.add_css_class("boxed-list");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_margin_top(8);
    row.set_margin_bottom(8);
    row.set_margin_start(14);
    row.set_margin_end(8);
    let label = gtk::Label::new(Some("Browser"));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    row.append(&label);
    row.append(&picker);
    browsers.append(&row);
    content.append(&browsers);
    choose.add_css_class("flat");
    choose.set_halign(gtk::Align::Center);
    content.append(&choose);
    let status_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    status_row.set_halign(gtk::Align::Center);
    let spinner = gtk::Spinner::new();
    spinner.set_valign(gtk::Align::Center);
    status_row.append(&spinner);
    let status = gtk::Label::new(None);
    status.set_wrap(true);
    status.set_justify(gtk::Justification::Center);
    status.set_max_width_chars(48);
    status_row.append(&status);
    content.append(&status_row);
    let verification_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    verification_card.add_css_class("card");
    verification_card.set_halign(gtk::Align::Center);
    verification_card.set_visible(false);
    let verification = gtk::Label::new(None);
    verification.set_wrap(true);
    verification.set_justify(gtk::Justification::Center);
    verification.set_margin_top(12);
    verification.set_margin_bottom(12);
    verification.set_margin_start(16);
    verification.set_margin_end(16);
    verification.add_css_class("title-1");
    verification_card.append(&verification);
    content.append(&verification_card);
    let privacy = gtk::Label::new(Some(
        "Your normal browser profile stays separate. Authentication is saved in your desktop credential store. Messaging pauses during setup.",
    ));
    privacy.set_wrap(true);
    privacy.add_css_class("dim-label");
    privacy.add_css_class("caption");
    privacy.set_max_width_chars(52);
    privacy.set_justify(gtk::Justification::Center);
    content.append(&privacy);
    let connect = gtk::Button::with_label("Continue in browser");
    connect.add_css_class("suggested-action");
    connect.set_sensitive(false);
    connect.set_halign(gtk::Align::Center);
    connect.set_margin_top(4);
    content.append(&connect);
    toolbar.set_content(Some(&content));
    window.set_content(Some(&toolbar));
    crate::messages::ui::close_on_escape(window.upcast_ref());
    let setup = Rc::new(Setup {
        window,
        picker,
        choose,
        connect,
        status,
        spinner,
        verification_card,
        verification,
        browsers: RefCell::new(vec![]),
        browser: RefCell::new(None),
        process: RefCell::new(None),
        buffer: RefCell::new(vec![]),
        inventory: Cell::new(true),
        closing: Cell::new(false),
        completed: Cell::new(false),
        saved: Cell::new(false),
    });
    let weak = Rc::downgrade(&setup);
    setup.picker.connect_selected_notify(move |picker| {
        if let Some(setup) = weak.upgrade() {
            *setup.browser.borrow_mut() = setup
                .browsers
                .borrow()
                .get(picker.selected() as usize)
                .cloned();
            setup.controls();
        }
    });
    let weak = Rc::downgrade(&setup);
    setup.choose.connect_clicked(move |_| {
        if let Some(setup) = weak.upgrade() {
            let weak = Rc::downgrade(&setup);
            gtk::FileDialog::builder()
                .title("Choose a Chromium browser executable")
                .build()
                .open(
                    Some(&setup.window),
                    None::<&gio::Cancellable>,
                    move |result| {
                        if let (Some(setup), Ok(file)) = (weak.upgrade(), result)
                            && let Some(path) = file.path()
                        {
                            let name = file.basename().unwrap_or_else(|| path.clone());
                            let model = setup
                                .picker
                                .model()
                                .and_downcast::<gtk::StringList>()
                                .expect("browser picker uses a string list");
                            setup.browsers.borrow_mut().push(path);
                            let index = model.n_items();
                            model.append(&name.to_string_lossy());
                            setup.picker.set_selected(index);
                            setup.set_status("Browser selected. Continue to sign in.", None, false);
                            setup.controls();
                        }
                    },
                );
        }
    });
    let weak = Rc::downgrade(&setup);
    setup.connect.connect_clicked(move |_| {
        if let Some(setup) = weak.upgrade() {
            if setup.saved.get() {
                setup.window.close();
                return;
            }
            let browser = setup.browser.borrow().clone();
            if let Some(browser) = browser {
                setup.start(vec!["--browser".into(), browser.into_os_string()], false);
            }
        }
    });
    let weak = Rc::downgrade(&setup);
    setup.window.connect_close_request(move |_| {
        if let Some(setup) = weak.upgrade() {
            if let Some(process) = setup.process.borrow().as_ref() {
                setup.closing.set(true);
                setup.set_status("Finishing cancellation…", None, true);
                process.send_signal(libc::SIGTERM);
                let weak = Rc::downgrade(&setup);
                glib::timeout_add_local_once(std::time::Duration::from_secs(30), move || {
                    if let Some(setup) = weak.upgrade()
                        && let Some(process) = setup.process.borrow().as_ref()
                    {
                        process.force_exit();
                    }
                });
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        } else {
            glib::Propagation::Proceed
        }
    });
    let keepalive = Rc::new(RefCell::new(Some(setup.clone())));
    setup.window.connect_destroy(move |_| {
        keepalive.borrow_mut().take();
    });
    setup.window.present();
    setup.start(vec!["--list-browsers".into()], true);
}

impl Setup {
    fn set_status(&self, text: &str, class: Option<&str>, spinning: bool) {
        self.status.set_label(text);
        self.status.remove_css_class("error");
        self.status.remove_css_class("success");
        if let Some(class) = class {
            self.status.add_css_class(class);
        }
        self.spinner.set_visible(spinning);
        self.spinner.set_spinning(spinning);
    }

    fn controls(&self) {
        let running = self.process.borrow().is_some();
        let saved = self.saved.get();
        self.picker.set_sensitive(!running && !saved);
        self.choose.set_sensitive(!running && !saved);
        self.connect
            .set_label(if saved { "Done" } else { "Continue in browser" });
        self.connect
            .set_sensitive(!running && (saved || self.browser.borrow().is_some()));
    }
    fn start(self: &Rc<Self>, args: Vec<std::ffi::OsString>, inventory: bool) {
        if self.process.borrow().is_some() {
            return;
        }
        self.inventory.set(inventory);
        self.completed.set(false);
        self.buffer.borrow_mut().clear();
        self.verification_card.set_visible(false);
        self.verification.set_label("");
        let program = std::env::current_exe()
            .ok()
            .and_then(|path| {
                path.parent()
                    .map(|parent| parent.join("handover-google-messages-setup"))
            })
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from("handover-google-messages-setup"));
        let mut argv = vec![program.as_os_str()];
        argv.extend(args.iter().map(AsRef::<OsStr>::as_ref));
        let process = match gio::Subprocess::newv(
            &argv,
            gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
        ) {
            Ok(process) => process,
            Err(_) => {
                self.set_status(
                    "Install Handover's optional Google Messages setup component to continue.",
                    Some("error"),
                    false,
                );
                return;
            }
        };
        let stream = process.stdout_pipe().unwrap();
        *self.process.borrow_mut() = Some(process.clone());
        self.controls();
        self.set_status(
            if inventory {
                "Looking for installed browsers…"
            } else {
                "Opening browser…"
            },
            None,
            true,
        );
        self.read(stream);
        let setup = self.clone();
        process.wait_check_async(None::<&gio::Cancellable>, move |result| {
            setup.process.borrow_mut().take();
            setup.controls();
            setup.verification.set_label("");
            setup.verification_card.set_visible(false);
            if !setup.inventory.get() && !setup.completed.get() {
                setup.set_status(
                    "Setup ended before completion could be confirmed.",
                    Some("error"),
                    false,
                );
            } else if setup.inventory.get() && result.is_err() {
                setup.set_status(
                    "Browser discovery failed. Install the optional setup component or choose a browser executable.",
                    Some("error"),
                    false,
                );
            }
            if setup.closing.get() {
                setup.window.destroy();
            }
        });
    }
    fn read(self: &Rc<Self>, stream: gio::InputStream) {
        let setup = self.clone();
        let next = stream.clone();
        stream.read_bytes_async(
            1024,
            glib::Priority::DEFAULT,
            None::<&gio::Cancellable>,
            move |result| {
                let Ok(bytes) = result else {
                    return;
                };
                if bytes.is_empty() {
                    return;
                }
                {
                    let mut pending = setup.buffer.borrow_mut();
                    pending.extend_from_slice(&bytes);
                    if pending.len() > 16 * 1024 {
                        drop(pending);
                        setup.invalid();
                        return;
                    }
                }
                loop {
                    let line = {
                        let mut pending = setup.buffer.borrow_mut();
                        pending
                            .iter()
                            .position(|byte| *byte == b'\n')
                            .map(|end| pending.drain(..=end).collect::<Vec<_>>())
                    };
                    let Some(line) = line else {
                        break;
                    };
                    if !setup.record(&line) {
                        setup.invalid();
                        return;
                    }
                }
                setup.read(next);
            },
        );
    }
    fn invalid(&self) {
        self.set_status(
            "Setup returned an invalid status. Please try again.",
            Some("error"),
            false,
        );
        if let Some(process) = self.process.borrow().as_ref() {
            process.send_signal(libc::SIGTERM);
        }
    }
    fn record(&self, line: &[u8]) -> bool {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            return false;
        };
        if self.inventory.get() {
            let Some(browsers) = value
                .get("browsers")
                .and_then(|value| value.as_array())
                .filter(|items| items.len() <= 32)
            else {
                return false;
            };
            let mut paths = vec![];
            let mut names = vec![];
            for browser in browsers {
                let (Some(name), Some(path)) = (
                    browser
                        .get("name")
                        .and_then(|value| value.as_str())
                        .filter(|name| name.len() <= 128),
                    browser
                        .get("path")
                        .and_then(|value| value.as_str())
                        .filter(|path| path.len() <= 4096),
                ) else {
                    return false;
                };
                if !std::path::Path::new(path).is_absolute() {
                    return false;
                }
                names.push(name.to_owned());
                paths.push(PathBuf::from(path));
            }
            *self.browsers.borrow_mut() = paths;
            *self.browser.borrow_mut() = self.browsers.borrow().first().cloned();
            self.picker.set_model(Some(&gtk::StringList::new(
                &names.iter().map(String::as_str).collect::<Vec<_>>(),
            )));
            self.set_status(
                if names.is_empty() {
                    "Choose an installed Chromium browser executable."
                } else {
                    "Choose a browser, then continue."
                },
                None,
                false,
            );
            true
        } else {
            let Some(status) = value
                .get("status")
                .and_then(|value| value.as_str())
                .filter(|status| matches!(*status, "progress" | "failed" | "saved"))
            else {
                return false;
            };
            let Some(message) = value
                .get("message")
                .and_then(|value| value.as_str())
                .filter(|message| message.len() <= 2048)
            else {
                return false;
            };
            self.completed.set(matches!(status, "saved" | "failed"));
            self.saved.set(status == "saved");
            self.controls();
            match status {
                "saved" => self.set_status(
                    "Setup saved. Handover is reconnecting the account.",
                    Some("success"),
                    false,
                ),
                "failed" => self.set_status(message, Some("error"), false),
                _ => self.set_status(message, None, true),
            }
            let symbol = value
                .get("verification")
                .and_then(|value| value.as_str())
                .filter(|symbol| symbol.chars().count() <= 32);
            self.verification_card.set_visible(
                status == "progress" && symbol.is_some_and(|symbol| !symbol.is_empty()),
            );
            self.verification.set_label(&if status == "progress" {
                symbol
                    .map(|symbol| format!("Confirm {symbol} on your phone"))
                    .unwrap_or_default()
            } else {
                String::new()
            });
            true
        }
    }
}
