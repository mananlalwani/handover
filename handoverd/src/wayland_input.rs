//! Native Wayland input, shared by remote desktop and presentation controls.
//! Runs on a dedicated bounded worker; a stalled compositor cannot stall IPC.
use std::sync::{OnceLock, mpsc};

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use handover_core::{PresentationAction, RemoteInputAction, RemoteInputCommand};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Input {
    Move(i32, i32),
    Click(u8),
    Scroll(i32),
    Text(String),
    Key(Key),
}

pub(crate) fn remote(command: &RemoteInputCommand) -> Option<Input> {
    match command.action {
        RemoteInputAction::Move => Some(Input::Move(command.delta_x, command.delta_y)),
        RemoteInputAction::Click if (1..=3).contains(&command.button) => {
            Some(Input::Click(command.button))
        }
        RemoteInputAction::Click => None,
        RemoteInputAction::Scroll => Some(Input::Scroll(command.delta_y.clamp(-20, 20))),
        RemoteInputAction::Type => command
            .text
            .as_ref()
            .filter(|s| s.len() <= 512)
            .cloned()
            .map(Input::Text),
    }
}

pub(crate) fn presentation(action: PresentationAction, dx: i32, dy: i32) -> Input {
    match action {
        PresentationAction::Previous => Input::Key(Key::LeftArrow),
        PresentationAction::Next => Input::Key(Key::RightArrow),
        PresentationAction::Start => Input::Key(Key::F5),
        PresentationAction::Stop => Input::Key(Key::Escape),
        PresentationAction::Fullscreen => Input::Key(Key::F11),
        PresentationAction::Blank => Input::Key(Key::Unicode('b')),
        PresentationAction::PointerMove => Input::Move(dx, dy),
        PresentationAction::PointerClick => Input::Click(1),
    }
}

pub(crate) fn submit(input: Input) {
    submit_scoped(input, std::sync::Arc::new(|| true));
}

type InputGate = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;
type Work = (Input, InputGate);

pub(crate) fn submit_scoped(input: Input, allowed: InputGate) {
    static SENDER: OnceLock<mpsc::SyncSender<Work>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel::<Work>(64);
        std::thread::Builder::new()
            .name("handover-wayland-input".into())
            .spawn(move || {
                let mut engine = None;
                for (input, allowed) in receiver {
                    if !allowed() {
                        continue;
                    }
                    // The input library has verbose payload-bearing debug logs. Never
                    // forward them, even when the daemon's global log level is debug.
                    let succeeded = tracing::subscriber::with_default(
                        tracing::subscriber::NoSubscriber::default(),
                        || {
                            if engine.is_none() {
                                engine = Enigo::new(&Settings::default()).ok();
                            }
                            let Some(engine) = engine.as_mut() else {
                                return false;
                            };
                            if !allowed() {
                                return true;
                            }
                            let result = match input {
                                Input::Move(x, y) => engine.move_mouse(x, y, Coordinate::Rel),
                                Input::Click(button) => engine.button(
                                    match button {
                                        1 => Button::Left,
                                        2 => Button::Middle,
                                        _ => Button::Right,
                                    },
                                    Direction::Click,
                                ),
                                Input::Scroll(amount) => engine.scroll(amount, Axis::Vertical),
                                Input::Text(text) => engine.text(&text),
                                Input::Key(key) => engine.key(key, Direction::Click),
                            };
                            result.is_ok()
                        },
                    );
                    if !succeeded {
                        tracing::warn!("Wayland remote input was not applied");
                    }
                }
            })
            .expect("Wayland input worker spawns");
        sender
    });
    if sender.try_send((input, allowed)).is_err() {
        tracing::warn!("Wayland remote input queue unavailable");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handover_core::DeviceId;

    #[test]
    fn presentation_uses_the_same_pointer_and_keyboard_backend() {
        assert_eq!(
            presentation(PresentationAction::PointerMove, 12, -4),
            Input::Move(12, -4)
        );
        assert_eq!(
            presentation(PresentationAction::PointerClick, 0, 0),
            Input::Click(1)
        );
        assert_eq!(
            presentation(PresentationAction::Next, 0, 0),
            Input::Key(Key::RightArrow)
        );
        assert_eq!(
            presentation(PresentationAction::Stop, 0, 0),
            Input::Key(Key::Escape)
        );
    }

    #[test]
    fn rejects_invalid_buttons_and_oversized_text_without_injecting_input() {
        let mut command = RemoteInputCommand {
            device_id: DeviceId::new("fixture"),
            action: RemoteInputAction::Click,
            delta_x: 0,
            delta_y: 0,
            button: 9,
            text: None,
        };
        assert_eq!(remote(&command), None);
        command.action = RemoteInputAction::Type;
        command.text = Some("x".repeat(513));
        assert_eq!(remote(&command), None);
        command.text = Some("hello".into());
        assert_eq!(remote(&command), Some(Input::Text("hello".into())));
        command.action = RemoteInputAction::Scroll;
        command.delta_y = -400;
        assert_eq!(remote(&command), Some(Input::Scroll(-20)));
    }
}
