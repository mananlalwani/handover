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
    process.args(xdotool_args(command));
    let _ = crate::local_cmd::status_timeout(
        process
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    );
}

fn xdotool_args(command: &PresentationCommand) -> Vec<String> {
    match command.action {
        PresentationAction::Previous => vec!["key".into(), "Left".into()],
        PresentationAction::Next => vec!["key".into(), "Right".into()],
        PresentationAction::Start => vec!["key".into(), "F5".into()],
        PresentationAction::Stop => vec!["key".into(), "Escape".into()],
        PresentationAction::Fullscreen => vec!["key".into(), "F11".into()],
        PresentationAction::Blank => vec!["key".into(), "b".into()],
        PresentationAction::PointerMove => vec![
            "mousemove_relative".into(),
            "--".into(),
            command.delta_x.to_string(),
            command.delta_y.to_string(),
        ],
        PresentationAction::PointerClick => vec!["click".into(), "1".into()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handover_core::DeviceId;

    #[test]
    fn pointer_move_separates_negative_deltas() {
        let command = PresentationCommand {
            device_id: DeviceId::new("fixture"),
            action: PresentationAction::PointerMove,
            delta_x: -12,
            delta_y: -4,
        };
        assert_eq!(
            xdotool_args(&command),
            vec![
                "mousemove_relative".to_owned(),
                "--".to_owned(),
                "-12".to_owned(),
                "-4".to_owned(),
            ]
        );
    }
}
