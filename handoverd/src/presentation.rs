use std::process::Stdio;

use handover_core::{PresentationAction, PresentationCommand};

/// Presentation and remote desktop share the native Wayland input worker.
/// X11 sessions retain their existing xdotool bridge.
pub(crate) fn execute(command: &PresentationCommand) {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        crate::wayland_input::submit(crate::wayland_input::presentation(
            command.action,
            command.delta_x,
            command.delta_y,
        ));
        return;
    }
    let mut process = std::process::Command::new("xdotool");
    match command.action {
        PresentationAction::Previous => process.args(["key", "Left"]),
        PresentationAction::Next => process.args(["key", "Right"]),
        PresentationAction::Start => process.args(["key", "F5"]),
        PresentationAction::Stop => process.args(["key", "Escape"]),
        PresentationAction::Fullscreen => process.args(["key", "F11"]),
        PresentationAction::Blank => process.args(["key", "b"]),
        PresentationAction::PointerMove => process.args([
            "mousemove_relative",
            &command.delta_x.to_string(),
            &command.delta_y.to_string(),
        ]),
        PresentationAction::PointerClick => process.args(["click", "1"]),
    };
    let _ = crate::local_cmd::status_timeout(
        process
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    );
}
