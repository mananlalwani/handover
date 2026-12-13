//! Auto-pause local Linux MPRIS media players during incoming or active phone calls.

use std::collections::BTreeSet;

use handover_core::{CallEvent, CallPhase, CallState, DeviceId, StateEvent};
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;
use tracing::{debug, warn};
use zbus::{Connection, Proxy, fdo::DBusProxy};

use super::host::DesktopHost;
use super::media_player::{PATH, PLAYER};
use super::{CALL_TIMEOUT, disabled_from_env};

const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";
const HANDOVER_MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.handover.";

#[derive(Debug, Eq, PartialEq)]
enum Transition {
    None,
    PauseLocalMedia,
    ResumePausedMedia,
}

#[derive(Debug, Default)]
struct CallMediaPolicy {
    active_calls: BTreeSet<DeviceId>,
}

impl CallMediaPolicy {
    fn sync_snapshot(&mut self, calls: &[CallState]) -> Transition {
        let was_active = !self.active_calls.is_empty();
        self.active_calls.clear();
        for call in calls {
            if is_active_phase(call.phase) {
                self.active_calls.insert(call.device_id.clone());
            }
        }
        self.transition(was_active)
    }

    fn apply(&mut self, event: &CallEvent) -> Transition {
        let was_active = !self.active_calls.is_empty();
        match event {
            CallEvent::Updated(call) => {
                if is_active_phase(call.phase) {
                    self.active_calls.insert(call.device_id.clone());
                } else {
                    self.active_calls.remove(&call.device_id);
                }
            }
            CallEvent::Removed(device_id) => {
                self.active_calls.remove(device_id);
            }
        }
        self.transition(was_active)
    }

    fn transition(&self, was_active: bool) -> Transition {
        let is_active = !self.active_calls.is_empty();
        match (was_active, is_active) {
            (false, true) => Transition::PauseLocalMedia,
            (true, false) => Transition::ResumePausedMedia,
            _ => Transition::None,
        }
    }
}

fn is_active_phase(phase: CallPhase) -> bool {
    matches!(phase, CallPhase::Ringing | CallPhase::OffHook)
}

fn is_local_mpris_player(bus_name: &str) -> bool {
    bus_name.starts_with(MPRIS_PREFIX) && !bus_name.starts_with(HANDOVER_MPRIS_PREFIX)
}

pub(crate) async fn run_call_media(
    host: DesktopHost,
    connection: Connection,
    mut shutdown: watch::Receiver<bool>,
) {
    if disabled_from_env(std::env::var_os("HANDOVER_DISABLE_CALL_PAUSE").as_deref()) {
        return;
    }

    let mut events = host.subscribe();
    let mut policy = CallMediaPolicy::default();
    let mut paused_players: Vec<String> = Vec::new();

    // Seed from current call snapshot without spuriously pausing/resuming
    // if a call was already active before the desktop bridge started.
    let _ = policy.sync_snapshot(&host.read_state(crate::state::StateStore::calls));

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            received = events.recv() => {
                let transition = match received {
                    Ok(StateEvent::Call(event)) => policy.apply(&event),
                    Ok(_) => Transition::None,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        policy.sync_snapshot(&host.read_state(crate::state::StateStore::calls))
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                match transition {
                    Transition::None => {}
                    Transition::PauseLocalMedia => {
                        if handover_core::DesktopSettings::load().auto_pause_media_on_call {
                            paused_players = pause_playing_mpris(&connection).await;
                        }
                    }
                    Transition::ResumePausedMedia => {
                        resume_paused_mpris(&connection, &mut paused_players).await;
                    }
                }
            }
        }
    }
}

async fn pause_playing_mpris(connection: &Connection) -> Vec<String> {
    let Ok(dbus) = DBusProxy::new(connection).await else {
        return Vec::new();
    };
    let Ok(Ok(names)) = timeout(CALL_TIMEOUT, dbus.list_names()).await else {
        return Vec::new();
    };

    let mut paused = Vec::new();
    for owned_name in names {
        let name = owned_name.as_str();
        if !is_local_mpris_player(name) {
            continue;
        }
        let Ok(proxy) = Proxy::new(connection, name, PATH, PLAYER).await else {
            continue;
        };
        let status: Result<String, _> =
            match timeout(CALL_TIMEOUT, proxy.get_property("PlaybackStatus")).await {
                Ok(result) => result,
                Err(_) => continue,
            };
        if status.as_deref() != Ok("Playing") {
            continue;
        }
        match timeout(CALL_TIMEOUT, proxy.call_noreply("Pause", &())).await {
            Ok(Ok(())) => {
                debug!(player = name, "paused local MPRIS player for phone call");
                paused.push(name.to_owned());
            }
            Ok(Err(error)) => {
                warn!(player = name, %error, "failed to pause local MPRIS player for phone call");
            }
            Err(_) => {
                warn!(
                    player = name,
                    "timed out pausing local MPRIS player for phone call"
                );
            }
        }
    }
    paused
}

async fn resume_paused_mpris(connection: &Connection, paused_players: &mut Vec<String>) {
    for name in paused_players.drain(..) {
        let Ok(proxy) = Proxy::new(connection, name.as_str(), PATH, PLAYER).await else {
            continue;
        };
        let status: Result<String, _> =
            match timeout(CALL_TIMEOUT, proxy.get_property("PlaybackStatus")).await {
                Ok(result) => result,
                Err(_) => continue,
            };
        if status.as_deref() != Ok("Paused") {
            continue;
        }
        match timeout(CALL_TIMEOUT, proxy.call_noreply("Play", &())).await {
            Ok(Ok(())) => {
                debug!(
                    player = name.as_str(),
                    "resumed local MPRIS player after phone call"
                );
            }
            Ok(Err(error)) => {
                warn!(player = name.as_str(), %error, "failed to resume local MPRIS player");
            }
            Err(_) => {
                warn!(
                    player = name.as_str(),
                    "timed out resuming local MPRIS player"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn call(device: &str, phase: CallPhase) -> CallState {
        CallState {
            recent: Vec::new(),
            device_id: DeviceId::new(device),
            phase,
            controls: BTreeSet::new(),
            generation: 1,
        }
    }

    #[test]
    fn filters_handover_mirrored_players_and_non_mpris_names() {
        assert!(is_local_mpris_player("org.mpris.MediaPlayer2.spotify"));
        assert!(is_local_mpris_player(
            "org.mpris.MediaPlayer2.firefox.instance_1_2"
        ));
        assert!(!is_local_mpris_player(
            "org.mpris.MediaPlayer2.handover.player1"
        ));
        assert!(!is_local_mpris_player("org.freedesktop.Notifications"));
    }

    #[test]
    fn pauses_once_on_call_start_and_resumes_when_all_calls_end() {
        let mut policy = CallMediaPolicy::default();
        assert_eq!(
            policy.apply(&CallEvent::Updated(call("phone-a", CallPhase::Ringing))),
            Transition::PauseLocalMedia
        );
        // Transitioning Ringing -> OffHook must not pause again.
        assert_eq!(
            policy.apply(&CallEvent::Updated(call("phone-a", CallPhase::OffHook))),
            Transition::None
        );
        // Second device ringing does not re-trigger pause.
        assert_eq!(
            policy.apply(&CallEvent::Updated(call("phone-b", CallPhase::Ringing))),
            Transition::None
        );
        // Ending first call while second is active must not resume yet.
        assert_eq!(
            policy.apply(&CallEvent::Updated(call("phone-a", CallPhase::Idle))),
            Transition::None
        );
        // Ending last active call resumes.
        assert_eq!(
            policy.apply(&CallEvent::Removed(DeviceId::new("phone-b"))),
            Transition::ResumePausedMedia
        );
        // Idle updates when already idle do nothing.
        assert_eq!(
            policy.apply(&CallEvent::Updated(call("phone-a", CallPhase::Idle))),
            Transition::None
        );
    }
}
