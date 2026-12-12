//! Paired-TLS signaling. SDP stays here and never enters public snapshots or logs.
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use handover_core::{
    DeviceId, RemoteDesktopFailure, RemoteDesktopMode, RemoteDesktopPhase, RemoteDesktopSession,
    RemoteDesktopTarget,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};

use crate::{NativeBackend, NativeCommandError, protocol::Message};

pub(crate) const MAX_SDP: usize = 30 * 1024;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PhoneInput {
    Text {
        text: String,
    },
    Key {
        key: String,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        shift: bool,
    },
    LongPress {
        x: f32,
        y: f32,
        duration_ms: u16,
    },
    Pinch {
        x: f32,
        y: f32,
        scale: f32,
    },
    Tap {
        x: f32,
        y: f32,
    },
    TwoFingerSwipe {
        x: f32,
        y: f32,
        end_x: f32,
        end_y: f32,
        duration_ms: u16,
    },
    Swipe {
        x: f32,
        y: f32,
        end_x: f32,
        end_y: f32,
        duration_ms: u16,
    },
    Back,
    Home,
    Recents,
}
impl PhoneInput {
    fn valid(&self) -> bool {
        let coordinate = |value: f32| value.is_finite() && (0.0..=1.0).contains(&value);
        match *self {
            Self::Text { ref text } => {
                !text.is_empty() && text.len() <= 512 && !text.contains('\0')
            }
            Self::Key { ref key, .. } => {
                [
                    "enter",
                    "backspace",
                    "delete",
                    "tab",
                    "escape",
                    "left",
                    "right",
                    "up",
                    "down",
                    "home",
                    "end",
                    "space",
                ]
                .contains(&key.as_str())
                    || (key.len() == 1 && key.as_bytes()[0].is_ascii_lowercase())
            }
            Self::LongPress { x, y, duration_ms } => {
                coordinate(x) && coordinate(y) && (50..=1000).contains(&duration_ms)
            }
            Self::Pinch { x, y, scale } => {
                coordinate(x) && coordinate(y) && scale.is_finite() && (0.5..=2.0).contains(&scale)
            }
            Self::Tap { x, y } => coordinate(x) && coordinate(y),
            Self::TwoFingerSwipe {
                x,
                y,
                end_x,
                end_y,
                duration_ms,
            }
            | Self::Swipe {
                x,
                y,
                end_x,
                end_y,
                duration_ms,
            } => {
                coordinate(x)
                    && coordinate(y)
                    && coordinate(end_x)
                    && coordinate(end_y)
                    && (50..=1000).contains(&duration_ms)
            }
            _ => true,
        }
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteDesktopSignal {
    Input {
        command: PhoneInput,
    },
    Permission {
        input: bool,
        screen: bool,
    },
    Offer {
        sdp: String,
    },
    Answer {
        sdp: String,
    },
    Mode {
        mode: RemoteDesktopMode,
        preview: bool,
    },
    Stop {
        failure: Option<RemoteDesktopFailure>,
    },
}
impl fmt::Debug for RemoteDesktopSignal {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Input { .. } => "Input",
            Self::Permission { .. } => "Permission",
            Self::Offer { .. } => "Offer(<redacted>)",
            Self::Answer { .. } => "Answer(<redacted>)",
            Self::Mode { .. } => "Mode",
            Self::Stop { .. } => "Stop",
        })
    }
}
impl RemoteDesktopSignal {
    fn valid(&self) -> bool {
        match self {
            Self::Offer { sdp } | Self::Answer { sdp } => valid_sdp(sdp),
            _ => true,
        }
    }
}
pub(crate) fn valid_sdp(sdp: &str) -> bool {
    sdp.starts_with("v=0")
        && sdp.len() <= MAX_SDP
        && sdp
            .bytes()
            .all(|byte| byte == b'\r' || byte == b'\n' || (32..=126).contains(&byte))
}

/// A media worker must stop immediately when `closed` becomes true or is dropped.
/// The receiver is bounded; duplicate negotiation cannot accumulate in it.
pub struct RemoteDesktopEndpoint {
    pub session: RemoteDesktopSession,
    pub signals: mpsc::Receiver<RemoteDesktopSignal>,
    pub closed: watch::Receiver<bool>,
}
struct Entry {
    session: RemoteDesktopSession,
    sender: mpsc::Sender<RemoteDesktopSignal>,
    closed: watch::Sender<bool>,
    started: Instant,
    offer: bool,
    answer: bool,
}
impl Entry {
    fn close(&mut self, failure: Option<RemoteDesktopFailure>) {
        self.session.close(failure);
        let _ = self.closed.send(true);
    }
    fn signal(&mut self, signal: &RemoteDesktopSignal, outbound: bool) -> bool {
        if self.session.phase == RemoteDesktopPhase::Closed || !signal.valid() {
            return false;
        }
        match signal {
            RemoteDesktopSignal::Input { command } => {
                outbound
                    && self.session.target == RemoteDesktopTarget::Phone
                    && self.session.phase == RemoteDesktopPhase::Connected
                    && self.session.input_allowed
                    && command.valid()
            }
            RemoteDesktopSignal::Permission { input, screen } => {
                // Only the controlled device can grant its own permission.
                if outbound != (self.session.target == RemoteDesktopTarget::Computer) {
                    return false;
                }
                let approved = self.session.approve(*input, *screen);
                if approved {
                    self.started = Instant::now();
                }
                approved
            }
            RemoteDesktopSignal::Offer { .. } => {
                if self.session.phase != RemoteDesktopPhase::Connecting
                    || self.offer
                    || outbound != (self.session.target == RemoteDesktopTarget::Computer)
                {
                    return false;
                }
                self.offer = true;
                true
            }
            RemoteDesktopSignal::Answer { .. } => {
                if !self.offer
                    || self.answer
                    || outbound == (self.session.target == RemoteDesktopTarget::Computer)
                {
                    return false;
                }
                self.answer = true;
                true
            }
            RemoteDesktopSignal::Mode { mode, preview } => {
                if self.session.phase != RemoteDesktopPhase::Connected
                    || (*preview && !self.session.screen_allowed)
                    || (*mode == RemoteDesktopMode::Desktop && !self.session.screen_allowed)
                {
                    return false;
                }
                self.session.set_mode(*mode) && self.session.set_preview(*preview)
            }
            RemoteDesktopSignal::Stop { failure } => {
                self.close(*failure);
                true
            }
        }
    }
}
#[derive(Default)]
pub(crate) struct Broker {
    entries: BTreeMap<String, Entry>,
}
impl Broker {
    pub(crate) fn phone_view_connected(&self, peer: &str, id: &str) -> bool {
        self.entries.get(peer).is_some_and(|e| {
            e.session.target == RemoteDesktopTarget::Phone
                && e.session.screen_allowed
                && e.session.session_id == id
                && e.session.phase == RemoteDesktopPhase::Connected
        })
    }

    pub(crate) fn disconnect(&mut self, peer: &str) {
        if let Some(entry) = self.entries.get_mut(peer) {
            entry.close(Some(RemoteDesktopFailure::Disconnected));
        }
    }
    pub(crate) fn forget(&mut self, peer: &str) {
        self.entries.remove(peer);
    }
    fn expire(&mut self) {
        for entry in self.entries.values_mut() {
            if matches!(
                entry.session.phase,
                RemoteDesktopPhase::AwaitingPermission | RemoteDesktopPhase::Connecting
            ) && entry.started.elapsed()
                > Duration::from_secs(if entry.session.phase == RemoteDesktopPhase::Connecting {
                    30
                } else if entry.session.target == RemoteDesktopTarget::Computer {
                    180
                } else {
                    60
                })
            {
                entry.close(Some(RemoteDesktopFailure::TimedOut));
            }
        }
    }
}

impl NativeBackend {
    /// Opens a pending session, not a permission grant or a connected media stream.
    pub fn begin_remote_desktop(
        &self,
        peer: &str,
        target: RemoteDesktopTarget,
        mode: RemoteDesktopMode,
    ) -> Result<RemoteDesktopEndpoint, NativeCommandError> {
        let id = crate::transfer::new_transfer_id().map_err(|_| NativeCommandError::QueueFull)?;
        let endpoint = self.prepare_remote_desktop(peer, id.clone(), target, mode)?;
        if let Err(error) = self.queue_simple(
            peer,
            Message::RemoteDesktopRequest {
                protocol: crate::WIRE_VERSION,
                session_id: id,
                target,
                mode,
            },
        ) {
            self.lock_remote_desktop().disconnect(peer);
            return Err(error);
        }
        Ok(endpoint)
    }
    fn prepare_remote_desktop(
        &self,
        peer: &str,
        id: String,
        target: RemoteDesktopTarget,
        mode: RemoteDesktopMode,
    ) -> Result<RemoteDesktopEndpoint, NativeCommandError> {
        let inner = self.lock_inner();
        if !inner.active.contains_key(peer) {
            return Err(NativeCommandError::Offline);
        }
        let session = RemoteDesktopSession::pending(
            id.clone(),
            DeviceId::new(format!("native:{peer}")),
            target,
            mode,
        )
        .ok_or(NativeCommandError::InvalidResource)?;
        let (sender, signals) = mpsc::channel(8);
        let (closed, stopped) = watch::channel(false);
        {
            let mut broker = self.lock_remote_desktop();
            broker.expire();
            if broker.entries.get(peer).is_some_and(|entry| {
                entry.session.phase != RemoteDesktopPhase::Closed
                    || entry.closed.receiver_count() > 0
                    || entry.session.session_id == id
            }) || broker
                .entries
                .values()
                .filter(|entry| {
                    entry.session.phase != RemoteDesktopPhase::Closed
                        || entry.closed.receiver_count() > 0
                })
                .count()
                >= 2
            {
                return Err(NativeCommandError::QueueFull);
            }
            if broker.entries.len() >= 16 && !broker.entries.contains_key(peer) {
                let oldest = broker
                    .entries
                    .iter()
                    .filter(|(_, entry)| {
                        entry.session.phase == RemoteDesktopPhase::Closed
                            && entry.closed.receiver_count() == 0
                    })
                    .min_by_key(|(_, entry)| entry.started)
                    .map(|(peer, _)| peer.clone());
                if let Some(oldest) = oldest {
                    broker.entries.remove(&oldest);
                }
            }
            broker.entries.insert(
                peer.into(),
                Entry {
                    session: session.clone(),
                    sender,
                    closed,
                    started: Instant::now(),
                    offer: false,
                    answer: false,
                },
            );
        }
        drop(inner);
        Ok(RemoteDesktopEndpoint {
            session,
            signals,
            closed: stopped,
        })
    }
    pub(crate) fn receive_remote_desktop_request(
        &self,
        peer: &str,
        id: String,
        target: RemoteDesktopTarget,
        mode: RemoteDesktopMode,
    ) {
        if target != RemoteDesktopTarget::Computer || !crate::remote_host::available() {
            if RemoteDesktopSession::pending(id.clone(), DeviceId::new("validation"), target, mode)
                .is_some()
            {
                let _ = self.queue_simple(
                    peer,
                    Message::RemoteDesktopSignal {
                        protocol: crate::WIRE_VERSION,
                        session_id: id,
                        signal: RemoteDesktopSignal::Stop {
                            failure: Some(RemoteDesktopFailure::Unsupported),
                        },
                    },
                );
            }
            return;
        }
        match self.prepare_remote_desktop(peer, id.clone(), target, mode) {
            Ok(endpoint) => crate::remote_host::start(self.clone(), peer.into(), endpoint),
            Err(_) => {
                let _ = self.queue_simple(
                    peer,
                    Message::RemoteDesktopSignal {
                        protocol: crate::WIRE_VERSION,
                        session_id: id,
                        signal: RemoteDesktopSignal::Stop { failure: None },
                    },
                );
            }
        }
    }
    pub(crate) fn phone_view_connected(&self, peer: &str, id: &str) -> bool {
        self.lock_remote_desktop().phone_view_connected(peer, id)
    }

    pub fn remote_desktop_input_allowed(&self, peer: &str, id: &str) -> bool {
        self.lock_remote_desktop()
            .entries
            .get(peer)
            .is_some_and(|entry| {
                entry.session.target == RemoteDesktopTarget::Computer
                    && entry
                        .session
                        .accepts_input(&DeviceId::new(format!("native:{peer}")), id)
            })
    }
    pub fn send_remote_desktop_signal(
        &self,
        peer: &str,
        id: &str,
        signal: RemoteDesktopSignal,
    ) -> Result<(), NativeCommandError> {
        {
            let mut broker = self.lock_remote_desktop();
            broker.expire();
            let entry = broker
                .entries
                .get_mut(peer)
                .filter(|entry| entry.session.session_id == id)
                .ok_or(NativeCommandError::InvalidResource)?;
            if !entry.signal(&signal, true) {
                return Err(NativeCommandError::InvalidResource);
            }
        }
        if let Err(error) = self.queue_simple(
            peer,
            Message::RemoteDesktopSignal {
                protocol: crate::WIRE_VERSION,
                session_id: id.into(),
                signal,
            },
        ) {
            self.lock_remote_desktop().disconnect(peer);
            return Err(error);
        }
        Ok(())
    }
    pub(crate) fn receive_remote_desktop_signal(
        &self,
        peer: &str,
        id: &str,
        signal: RemoteDesktopSignal,
    ) {
        let mut broker = self.lock_remote_desktop();
        broker.expire();
        let Some(entry) = broker
            .entries
            .get_mut(peer)
            .filter(|entry| entry.session.session_id == id)
        else {
            return;
        };
        if !entry.signal(&signal, false) {
            return;
        }
        if entry.sender.try_send(signal).is_err() {
            entry.close(Some(RemoteDesktopFailure::TransportFailed));
        }
    }
    /// Media connectivity is established locally; a peer cannot assert it by message.
    pub fn remote_desktop_connected(&self, peer: &str, id: &str) -> bool {
        self.lock_remote_desktop()
            .entries
            .get_mut(peer)
            .filter(|entry| entry.session.session_id == id && entry.offer && entry.answer)
            .is_some_and(|entry| entry.session.connected())
    }
    pub fn remote_desktop_sessions(&self) -> Vec<RemoteDesktopSession> {
        let mut broker = self.lock_remote_desktop();
        broker.expire();
        broker
            .entries
            .values()
            .map(|entry| entry.session.clone())
            .collect()
    }
}

pub(crate) fn new_broker() -> Arc<Mutex<Broker>> {
    Arc::new(Mutex::new(Broker::default()))
}

pub(crate) fn executable_on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|path| executable_file(&path.join(name)))
    })
}

fn executable_file(path: &std::path::Path) -> bool {
    path.is_file()
        && std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).is_ok_and(|path| {
            // Match the effective user's execute permission, including ACLs.
            unsafe {
                libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0
            }
        })
}

pub(crate) fn handover_control_path() -> Option<std::path::PathBuf> {
    let executable = std::env::current_exe().ok();
    let paths = std::env::var_os("PATH");
    find_sibling_or_path_in(
        executable.as_deref().and_then(std::path::Path::parent),
        paths.as_deref(),
        "handover-control",
    )
}

fn find_sibling_or_path_in(
    binary_directory: Option<&std::path::Path>,
    paths: Option<&std::ffi::OsStr>,
    name: &str,
) -> Option<std::path::PathBuf> {
    if let Some(directory) = binary_directory {
        let sibling = directory.join(name);
        if executable_file(&sibling) {
            return Some(sibling);
        }
    }
    let paths = paths?;
    std::env::split_paths(paths)
        .map(|directory| directory.join(name))
        .find(|candidate| executable_file(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(target: RemoteDesktopTarget) -> Entry {
        let (sender, _) = mpsc::channel(8);
        let (closed, _) = watch::channel(false);
        Entry {
            session: RemoteDesktopSession::pending(
                "session".into(),
                DeviceId::new("native:phone"),
                target,
                RemoteDesktopMode::Desktop,
            )
            .unwrap(),
            sender,
            closed,
            started: Instant::now(),
            offer: false,
            answer: false,
        }
    }
    #[test]
    fn extended_phone_inputs_are_bounded_and_round_trip() {
        for command in [
            PhoneInput::Text {
                text: "Hi 😀".into(),
            },
            PhoneInput::Key {
                key: "a".into(),
                ctrl: true,
                alt: false,
                shift: false,
            },
            PhoneInput::LongPress {
                x: 0.5,
                y: 0.5,
                duration_ms: 700,
            },
            PhoneInput::Pinch {
                x: 0.5,
                y: 0.5,
                scale: 2.0,
            },
            PhoneInput::TwoFingerSwipe {
                x: 0.3,
                y: 0.3,
                end_x: 0.6,
                end_y: 0.6,
                duration_ms: 300,
            },
        ] {
            assert!(command.valid());
            assert_eq!(
                serde_json::from_slice::<PhoneInput>(&serde_json::to_vec(&command).unwrap())
                    .unwrap(),
                command
            );
        }
        assert!(
            !PhoneInput::Text {
                text: "😀".repeat(129)
            }
            .valid()
        );
        assert!(
            !PhoneInput::Pinch {
                x: 0.5,
                y: 0.5,
                scale: f32::NAN
            }
            .valid()
        );
        assert!(
            !PhoneInput::Key {
                key: "power".into(),
                ctrl: false,
                alt: false,
                shift: false
            }
            .valid()
        );
    }
    #[test]
    fn phone_input_needs_connected_permission_and_valid_coordinates() {
        for allowed in [false, true] {
            let mut entry = entry(RemoteDesktopTarget::Phone);
            let command = RemoteDesktopSignal::Input {
                command: PhoneInput::Tap { x: 0.5, y: 0.5 },
            };
            assert!(!entry.signal(&command, true));
            assert!(entry.signal(
                &RemoteDesktopSignal::Permission {
                    input: allowed,
                    screen: true
                },
                false
            ));
            assert!(!entry.signal(&command, true));
            assert!(entry.session.connected());
            assert_eq!(entry.signal(&command, true), allowed);
            assert!(!entry.signal(&command, false));
            for x in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
                assert!(!entry.signal(
                    &RemoteDesktopSignal::Input {
                        command: PhoneInput::Tap { x, y: 0.5 }
                    },
                    true
                ));
            }
            entry.close(None);
            assert!(!entry.signal(&command, true));
        }
    }
    #[test]
    fn controlled_device_alone_can_grant_permission_and_negotiate_once() {
        let mut entry = entry(RemoteDesktopTarget::Computer);
        let permission = RemoteDesktopSignal::Permission {
            input: true,
            screen: true,
        };
        let offer = RemoteDesktopSignal::Offer {
            sdp: "v=0\r\n".into(),
        };
        let answer = RemoteDesktopSignal::Answer {
            sdp: "v=0\r\n".into(),
        };
        assert!(!entry.signal(&permission, false));
        assert!(!entry.signal(&offer, true));
        assert!(entry.signal(&permission, true));
        assert!(!entry.signal(&permission, true));
        assert!(!entry.signal(&answer, false));
        assert!(entry.signal(&offer, true));
        assert!(!entry.signal(&offer, true));
        assert!(entry.signal(&answer, false));
        assert!(!entry.signal(&answer, false));
        assert_eq!(entry.session.phase, RemoteDesktopPhase::Connecting);
    }
    #[test]
    fn phone_permission_and_offer_must_come_from_phone() {
        let mut entry = entry(RemoteDesktopTarget::Phone);
        assert!(!entry.signal(
            &RemoteDesktopSignal::Permission {
                input: false,
                screen: true
            },
            true
        ));
        assert!(entry.signal(
            &RemoteDesktopSignal::Permission {
                input: false,
                screen: true
            },
            false
        ));
        assert!(entry.signal(
            &RemoteDesktopSignal::Offer {
                sdp: "v=0\r\n".into()
            },
            false
        ));
    }
    #[test]
    fn description_limit_fits_the_native_frame_even_with_json_escaping() {
        let sdp = format!("v=0{}", "\r\n".repeat((MAX_SDP - 3) / 2));
        assert!(valid_sdp(&sdp));
        let message = Message::RemoteDesktopSignal {
            protocol: crate::WIRE_VERSION,
            session_id: "x".repeat(128),
            signal: RemoteDesktopSignal::Offer { sdp },
        };
        assert!(serde_json::to_vec(&message).unwrap().len() <= crate::MAX_FRAME);
    }
    #[test]
    fn debug_redacts_descriptions_and_closed_sessions_reject_negotiation() {
        let signal = RemoteDesktopSignal::Offer {
            sdp: "v=0\r\ns=private\r\n".into(),
        };
        assert!(!format!("{signal:?}").contains("private"));
        assert!(!valid_sdp("v=0\0"));
        assert!(!valid_sdp(&format!("v=0{}", "x".repeat(MAX_SDP))));
        let mut entry = entry(RemoteDesktopTarget::Phone);
        entry.close(None);
        assert!(!entry.signal(&signal, false));
    }
    #[test]
    fn computer_permission_is_revoked_on_stop_and_cannot_follow_a_replacement() {
        let mut first = entry(RemoteDesktopTarget::Computer);
        let peer = DeviceId::new("native:phone");
        assert!(!first.session.accepts_input(&peer, "session"));
        assert!(first.signal(
            &RemoteDesktopSignal::Permission {
                input: true,
                screen: true
            },
            true
        ));
        assert!(!first.session.accepts_input(&peer, "session"));
        assert!(first.signal(
            &RemoteDesktopSignal::Offer {
                sdp: "v=0\r\n".into()
            },
            true
        ));
        assert!(first.signal(
            &RemoteDesktopSignal::Answer {
                sdp: "v=0\r\n".into()
            },
            false
        ));
        assert!(first.session.connected());
        assert!(first.session.accepts_input(&peer, "session"));
        assert!(!first.session.accepts_input(&peer, "stale"));
        assert!(first.signal(&RemoteDesktopSignal::Stop { failure: None }, false));
        assert!(!first.session.accepts_input(&peer, "session"));
        assert!(!first.signal(
            &RemoteDesktopSignal::Permission {
                input: true,
                screen: true
            },
            true
        ));
        let replacement = entry(RemoteDesktopTarget::Computer);
        assert!(!replacement.session.accepts_input(&peer, "session"));
    }
    #[test]
    fn hidden_preview_keeps_explicit_control_but_cannot_enable_denied_input() {
        for input in [false, true] {
            let mut entry = entry(RemoteDesktopTarget::Computer);
            assert!(entry.signal(
                &RemoteDesktopSignal::Permission {
                    input,
                    screen: true
                },
                true
            ));
            assert!(entry.session.connected());
            assert!(entry.signal(
                &RemoteDesktopSignal::Mode {
                    mode: RemoteDesktopMode::Presentation,
                    preview: false
                },
                false
            ));
            assert!(!entry.session.preview_enabled);
            assert_eq!(
                entry
                    .session
                    .accepts_input(&DeviceId::new("native:phone"), "session"),
                input
            );
            assert!(entry.signal(
                &RemoteDesktopSignal::Mode {
                    mode: RemoteDesktopMode::Desktop,
                    preview: true
                },
                false
            ));
            assert_eq!(entry.session.input_allowed, input);
        }
    }
    #[test]
    fn closing_worker_blocks_replacement_and_last_session_id_cannot_be_replayed() {
        let directory = tempfile::tempdir().unwrap();
        let backend = NativeBackend::open(directory.path().into()).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let socket = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let _peer = listener.accept().unwrap();
        backend
            .inner
            .lock()
            .unwrap()
            .active
            .insert("phone".into(), socket);
        let endpoint = backend
            .prepare_remote_desktop(
                "phone",
                "first".into(),
                RemoteDesktopTarget::Computer,
                RemoteDesktopMode::Desktop,
            )
            .unwrap();
        backend
            .send_remote_desktop_signal(
                "phone",
                "first",
                RemoteDesktopSignal::Stop { failure: None },
            )
            .unwrap();
        assert!(
            backend
                .prepare_remote_desktop(
                    "phone",
                    "second".into(),
                    RemoteDesktopTarget::Computer,
                    RemoteDesktopMode::Desktop
                )
                .is_err()
        );
        drop(endpoint);
        assert!(
            backend
                .prepare_remote_desktop(
                    "phone",
                    "first".into(),
                    RemoteDesktopTarget::Computer,
                    RemoteDesktopMode::Desktop
                )
                .is_err()
        );
        assert!(
            backend
                .prepare_remote_desktop(
                    "phone",
                    "second".into(),
                    RemoteDesktopTarget::Computer,
                    RemoteDesktopMode::Desktop
                )
                .is_ok()
        );
    }

    #[test]
    fn resolves_sibling_binary_before_path_and_falls_back_to_path() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let sibling_dir = root.path().join("bin");
        let path_dir = root.path().join("usr-bin");
        std::fs::create_dir(&sibling_dir).unwrap();
        std::fs::create_dir(&path_dir).unwrap();
        let path_bin = path_dir.join("handover-control");
        std::fs::write(&path_bin, []).unwrap();
        std::fs::set_permissions(&path_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = std::env::join_paths([&path_dir]).unwrap();

        assert_eq!(
            find_sibling_or_path_in(Some(&sibling_dir), Some(&paths), "handover-control"),
            Some(path_bin.clone())
        );

        let sibling_bin = sibling_dir.join("handover-control");
        std::fs::write(&sibling_bin, []).unwrap();
        std::fs::set_permissions(&sibling_bin, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            find_sibling_or_path_in(Some(&sibling_dir), Some(&paths), "handover-control"),
            Some(path_bin.clone())
        );
        assert_eq!(
            find_sibling_or_path_in(Some(&sibling_dir), None, "handover-control"),
            None
        );
        std::fs::set_permissions(&sibling_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            find_sibling_or_path_in(Some(&sibling_dir), Some(&paths), "handover-control"),
            Some(sibling_bin.clone())
        );
        assert_eq!(
            find_sibling_or_path_in(Some(&sibling_dir), None, "handover-control"),
            Some(sibling_bin.clone())
        );
        assert_eq!(
            find_sibling_or_path_in(None, Some(&paths), "missing-binary"),
            None
        );
        let paths = std::env::join_paths([&sibling_dir, &path_dir]).unwrap();
        std::fs::set_permissions(&sibling_bin, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            find_sibling_or_path_in(None, Some(&paths), "handover-control"),
            Some(path_bin)
        );
    }
}
