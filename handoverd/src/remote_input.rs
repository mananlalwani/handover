use std::process::{Command, Stdio};

use handover_core::{RemoteInputAction, RemoteInputCommand};

pub(crate) fn execute(command: &RemoteInputCommand) {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Some(input) = crate::wayland_input::remote(command) {
            crate::wayland_input::submit(input);
        }
        return;
    }
    let Some(args) = xdotool_args(command) else {
        return;
    };
    let mut process = Command::new("xdotool");
    process
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = crate::local_cmd::status_timeout(&mut process);
}

fn xdotool_args(command: &RemoteInputCommand) -> Option<Vec<String>> {
    match command.action {
        RemoteInputAction::Move => Some(vec![
            "mousemove_relative".into(),
            "--".into(),
            command.delta_x.to_string(),
            command.delta_y.to_string(),
        ]),
        RemoteInputAction::Click if (1..=3).contains(&command.button) => {
            Some(vec!["click".into(), command.button.to_string()])
        }
        RemoteInputAction::Click => None,
        RemoteInputAction::Scroll => {
            let button = if command.delta_y < 0 { "4" } else { "5" };
            Some(vec![
                "click".into(),
                "--repeat".into(),
                command.delta_y.unsigned_abs().min(20).to_string(),
                button.into(),
            ])
        }
        RemoteInputAction::Type => {
            let text = command.text.as_deref().filter(|s| s.len() <= 512)?;
            Some(vec![
                "type".into(),
                "--delay".into(),
                "0".into(),
                "--".into(),
                text.to_owned(),
            ])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handover_core::DeviceId;

    #[test]
    fn type_separates_options_and_enforces_bounds() {
        let mut command = RemoteInputCommand {
            device_id: DeviceId::new("fixture"),
            action: RemoteInputAction::Type,
            delta_x: 0,
            delta_y: 0,
            button: 0,
            text: Some("--file /etc/passwd".into()),
        };
        assert_eq!(
            xdotool_args(&command),
            Some(vec![
                "type".into(),
                "--delay".into(),
                "0".into(),
                "--".into(),
                "--file /etc/passwd".into(),
            ])
        );
        command.text = Some("x".repeat(513));
        assert_eq!(xdotool_args(&command), None);
        command.action = RemoteInputAction::Click;
        command.button = 4;
        assert_eq!(xdotool_args(&command), None);
    }
}
