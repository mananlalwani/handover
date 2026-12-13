use super::*;

pub(super) fn pump_until(mut condition: impl FnMut() -> bool, description: &str) {
    let _span = crate::trace::Span::new(format!("wait {description}"));
    let context = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        while context.pending() {
            context.iteration(false);
        }
        if condition() {
            return;
        }
        thread::sleep(Duration::from_millis(8));
    }
    panic!("timed out waiting for {description}");
}

pub(super) fn wait_for_layout(window: &impl IsA<gtk::Widget>) {
    let frames = Rc::new(Cell::new(0));
    let rendered = frames.clone();
    window.add_tick_callback(move |_, _| {
        rendered.set(rendered.get() + 1);
        if rendered.get() >= 3 {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    pump_until(|| frames.get() >= 3, "fixture layout and paint");
}

pub(super) fn capture_fixture(window: &impl IsA<gtk::Widget>, path: PathBuf) {
    wait_for_layout(window);
    let status = Command::new("import")
        .args(["-window", "root"])
        .arg(path)
        .status()
        .expect("ImageMagick import is required for requested screenshot");
    assert!(status.success(), "native fixture screenshot capture failed");
}

pub(super) fn text(view: &gtk::TextView) -> String {
    let buffer = view.buffer();
    buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), false)
        .to_string()
}

pub(super) fn find_widget(
    root: &gtk::Widget,
    predicate: &impl Fn(&gtk::Widget) -> bool,
) -> Option<gtk::Widget> {
    if predicate(root) {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_widget(&widget, predicate) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

pub(super) fn widgets_with_class(root: &gtk::Widget, class: &str) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    if root.has_css_class(class) {
        found.push(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        found.extend(widgets_with_class(&widget, class));
        child = widget.next_sibling();
    }
    found
}

pub(super) fn ancestor_with_class(widget: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
    let mut current = Some(widget.clone());
    while let Some(candidate) = current {
        if candidate.has_css_class(class) {
            return Some(candidate);
        }
        current = candidate.parent();
    }
    None
}

pub(super) fn setup_window(app: &adw::Application) -> adw::ApplicationWindow {
    pump_until(
        || {
            app.windows()
                .iter()
                .any(|window| window.title().as_deref() == Some("Connect Google Messages"))
        },
        "native setup window",
    );
    app.windows()
        .into_iter()
        .find(|window| window.title().as_deref() == Some("Connect Google Messages"))
        .and_downcast::<adw::ApplicationWindow>()
        .expect("setup application window")
}

pub(super) struct ChildProcess(pub(super) Child);

impl Drop for ChildProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn saw_target(requests: &Mutex<Vec<Value>>, method: &str, target: &str) -> bool {
    requests.lock().unwrap().iter().any(|request| {
        request["method"] == method
            && (request["conversation_id"]["local_id"] == target
                || request["location"]["conversation_id"]["local_id"] == target)
    })
}
