//! Backend-independent descriptions of an explicitly approved remote session.
use serde::{Deserialize, Serialize};

use crate::DeviceId;

/// The device whose screen and input are being shared.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteDesktopTarget {
    Computer,
    Phone,
}

/// Presentation is input-only until the user explicitly enables the preview.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteDesktopMode {
    Desktop,
    Presentation,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteDesktopPhase {
    AwaitingPermission,
    Connecting,
    Connected,
    Closed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteDesktopFailure {
    PermissionDenied,
    Unsupported,
    Disconnected,
    TransportFailed,
    TimedOut,
}

/// Runtime state belongs to the daemon, never to a disposable viewer window.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteDesktopSession {
    pub session_id: String,
    pub device_id: DeviceId,
    pub target: RemoteDesktopTarget,
    pub mode: RemoteDesktopMode,
    pub phase: RemoteDesktopPhase,
    /// Approved on the device being controlled; pairing alone is insufficient.
    pub input_allowed: bool,
    /// Screen capture permission is separate from input permission.
    pub screen_allowed: bool,
    /// Requested preview state, not evidence that frames have arrived.
    pub preview_enabled: bool,
    pub failure: Option<RemoteDesktopFailure>,
}

impl RemoteDesktopSession {
    pub fn pending(
        session_id: String,
        device_id: DeviceId,
        target: RemoteDesktopTarget,
        mode: RemoteDesktopMode,
    ) -> Option<Self> {
        if session_id.is_empty()
            || session_id.len() > 128
            || !session_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return None;
        }
        Some(Self {
            session_id,
            device_id,
            target,
            mode,
            phase: RemoteDesktopPhase::AwaitingPermission,
            input_allowed: false,
            screen_allowed: false,
            preview_enabled: false,
            failure: None,
        })
    }

    /// Called only after approval on the device being shared.
    pub fn approve(&mut self, input: bool, screen: bool) -> bool {
        if self.phase != RemoteDesktopPhase::AwaitingPermission
            || (!screen && self.mode == RemoteDesktopMode::Desktop)
            || (!input && !screen)
        {
            return false;
        }
        self.input_allowed = input;
        self.screen_allowed = screen;
        self.preview_enabled = screen && self.mode == RemoteDesktopMode::Desktop;
        self.phase = RemoteDesktopPhase::Connecting;
        true
    }

    /// Only the media transport's connected event establishes this state.
    pub fn connected(&mut self) -> bool {
        if self.phase != RemoteDesktopPhase::Connecting {
            return false;
        }
        self.phase = RemoteDesktopPhase::Connected;
        true
    }

    pub fn set_mode(&mut self, mode: RemoteDesktopMode) -> bool {
        if self.phase == RemoteDesktopPhase::Closed
            || (mode == RemoteDesktopMode::Desktop && !self.screen_allowed)
        {
            return false;
        }
        self.mode = mode;
        self.preview_enabled = mode == RemoteDesktopMode::Desktop && self.screen_allowed;
        true
    }

    pub fn set_preview(&mut self, enabled: bool) -> bool {
        if self.phase == RemoteDesktopPhase::Closed || (enabled && !self.screen_allowed) {
            return false;
        }
        self.preview_enabled = enabled;
        true
    }

    pub fn accepts_input(&self, peer: &DeviceId, session_id: &str) -> bool {
        self.phase == RemoteDesktopPhase::Connected
            && self.input_allowed
            && &self.device_id == peer
            && self.session_id == session_id
    }

    pub fn close(&mut self, failure: Option<RemoteDesktopFailure>) {
        self.phase = RemoteDesktopPhase::Closed;
        self.input_allowed = false;
        self.screen_allowed = false;
        self.preview_enabled = false;
        self.failure = failure;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn session(mode: RemoteDesktopMode) -> RemoteDesktopSession {
        RemoteDesktopSession::pending(
            "fixture-session".into(),
            DeviceId::new("phone"),
            RemoteDesktopTarget::Computer,
            mode,
        )
        .unwrap()
    }
    #[test]
    fn input_requires_local_permission_and_connected_transport_for_exact_peer_and_session() {
        let mut session = session(RemoteDesktopMode::Desktop);
        let peer = DeviceId::new("phone");
        assert!(!session.accepts_input(&peer, "fixture-session"));
        assert!(!session.connected());
        assert!(session.approve(true, true));
        assert!(!session.accepts_input(&peer, "fixture-session"));
        assert!(session.connected());
        assert!(session.accepts_input(&peer, "fixture-session"));
        assert!(!session.accepts_input(&DeviceId::new("other-phone"), "fixture-session"));
        assert!(!session.accepts_input(&peer, "stale-session"));
        session.close(Some(RemoteDesktopFailure::Disconnected));
        assert!(!session.accepts_input(&peer, "fixture-session"));
        assert!(!session.approve(true, true));
        assert!(!session.connected());
        assert!(!session.set_preview(true));
    }
    #[test]
    fn presentation_can_use_input_without_capture_but_cannot_enable_unapproved_screen() {
        let mut session = session(RemoteDesktopMode::Presentation);
        assert!(session.approve(true, false));
        assert!(session.connected());
        assert!(!session.preview_enabled);
        assert!(!session.set_preview(true));
        assert!(!session.set_mode(RemoteDesktopMode::Desktop));
    }
    #[test]
    fn modes_share_session_and_permissions_while_video_is_optional() {
        let mut session = session(RemoteDesktopMode::Desktop);
        assert!(session.approve(true, true));
        assert!(session.connected());
        assert!(session.set_mode(RemoteDesktopMode::Presentation));
        assert!(!session.preview_enabled);
        assert!(session.set_preview(true));
        assert!(session.set_mode(RemoteDesktopMode::Desktop));
        assert_eq!(session.session_id, "fixture-session");
        assert_eq!(session.phase, RemoteDesktopPhase::Connected);
        assert!(session.input_allowed);
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteDesktopAction {
    Input(crate::RemoteInputCommand),
    Presentation(crate::PresentationCommand),
}
impl RemoteDesktopAction {
    pub fn device_id(&self) -> &DeviceId {
        match self {
            Self::Input(command) => &command.device_id,
            Self::Presentation(command) => &command.device_id,
        }
    }
}
