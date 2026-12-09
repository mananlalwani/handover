use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use handover_core::{
    Capability, Device, DeviceEvent, DeviceId, MediaEvent, MediaSession, MediaSessionId,
    PlaybackState, StateEvent,
};
use tokio::sync::{Semaphore, broadcast, watch};
use tokio::time::timeout;
use tracing::warn;
use zbus::{Connection, zvariant::Value};

use super::host::DesktopHost;
use super::media_player::{PATH, PLAYER, Player, ROOT, Root, State};
use super::{CALL_TIMEOUT, Error};

const MAX_PLAYERS: usize = 32;
const MAX_DEVICES: usize = 64;

/// Export phone media on the supplied session bus, independently of notifications.
pub(crate) async fn run(host: DesktopHost, address: String, mut shutdown: watch::Receiver<bool>) {
    let mut serial = 0u64;
    while !*shutdown.borrow() {
        if session(host.clone(), &address, &mut shutdown, &mut serial)
            .await
            .is_err()
        {
            warn!("desktop media session ended; reconnecting");
        }
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            changed = shutdown.changed() => { if changed.is_err() || *shutdown.borrow() { break; } }
        }
    }
}

struct Export {
    connection: Connection,
    state: Arc<RwLock<State>>,
}

impl Export {
    async fn update(&self, session: MediaSession, device_name: String) -> Result<(), Error> {
        let (changed, invalidated, identity) = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let old = &state.session;
            let metadata_changed = old.title != session.title
                || old.artist != session.artist
                || old.album != session.album
                || old.duration_ms != session.duration_ms;
            let status_changed = old.playback != session.playback;
            let volume_changed = old.volume_percent != session.volume_percent;
            let old_controls = old.controls.clone();
            if metadata_changed {
                state.revision = state
                    .revision
                    .checked_add(1)
                    .ok_or("metadata revision exhausted")?;
            }
            let identity_changed = state.device_name != device_name
                || state.session.application != session.application;
            state.session = session;
            state.device_name = device_name;
            let mut changed = HashMap::<&str, Value<'static>>::new();
            let mut invalidated = Vec::new();
            if status_changed {
                changed.insert("PlaybackStatus", state.status()?.into());
            }
            if metadata_changed {
                changed.insert("Metadata", state.metadata().into());
            }
            if volume_changed {
                if let Some(volume) = state.session.volume_percent.filter(|value| *value <= 100) {
                    changed.insert("Volume", (f64::from(volume) / 100.0).into());
                } else {
                    invalidated.push("Volume");
                }
            }
            for (name, control) in [
                ("CanPlay", handover_core::MediaControl::Play),
                ("CanPause", handover_core::MediaControl::Pause),
                ("CanGoNext", handover_core::MediaControl::Next),
                ("CanGoPrevious", handover_core::MediaControl::Previous),
            ] {
                if old_controls.contains(&control) != state.supports(control) {
                    changed.insert(name, state.supports(control).into());
                }
            }
            (
                changed,
                invalidated,
                identity_changed.then(|| state.identity()),
            )
        };
        if !changed.is_empty() || !invalidated.is_empty() {
            timeout(
                CALL_TIMEOUT,
                self.connection.emit_signal(
                    None::<&str>,
                    PATH,
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                    &(PLAYER, changed, invalidated),
                ),
            )
            .await??;
        }
        if let Some(identity) = identity {
            let changed = HashMap::from([("Identity", Value::from(identity))]);
            timeout(
                CALL_TIMEOUT,
                self.connection.emit_signal(
                    None::<&str>,
                    PATH,
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                    &(ROOT, changed, Vec::<String>::new()),
                ),
            )
            .await??;
        }
        Ok(())
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        // In-flight object-server handlers may retain a connection clone. Deny
        // commands immediately, before async connection closure finishes.
        self.state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active = false;
    }
}

struct Registry {
    host: DesktopHost,
    address: String,
    devices: BTreeMap<DeviceId, Device>,
    sessions: BTreeMap<MediaSessionId, MediaSession>,
    exports: BTreeMap<MediaSessionId, Export>,
    commands: Arc<Semaphore>,
}

impl Registry {
    async fn refresh(&mut self, serial: &mut u64) -> Result<(), Error> {
        let wanted: BTreeSet<_> = self
            .sessions
            .values()
            .filter(|session| {
                session.playback != PlaybackState::Unknown
                    && self
                        .devices
                        .get(&session.id.device_id)
                        .is_some_and(|device| {
                            device.connected
                                && device.paired
                                && device.capabilities.contains(&Capability::Media)
                        })
            })
            .map(|session| session.id.clone())
            .collect();
        let removed: Vec<_> = self
            .exports
            .keys()
            .filter(|id| !wanted.contains(*id))
            .cloned()
            .collect();
        for id in removed {
            if let Some(export) = self.exports.remove(&id) {
                export
                    .state
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .active = false;
                let _ = timeout(CALL_TIMEOUT, export.connection.clone().close()).await;
            }
        }
        for id in wanted {
            let session = self.sessions[&id].clone();
            let name = self.devices[&id.device_id].name.clone();
            if let Some(export) = self.exports.get(&id) {
                let unchanged = {
                    let state = export
                        .state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state.session == session && state.device_name == name
                };
                if !unchanged {
                    export.update(session, name).await?;
                }
            } else {
                *serial = serial.checked_add(1).ok_or("media player ID exhausted")?;
                let state = Arc::new(RwLock::new(State {
                    session,
                    device_name: name,
                    active: true,
                    revision: 1,
                }));
                let player = Player {
                    state: Arc::clone(&state),
                    host: self.host.clone(),
                    commands: Arc::clone(&self.commands),
                };
                let connection = timeout(
                    CALL_TIMEOUT,
                    zbus::connection::Builder::address(self.address.as_str())?
                        .name(format!("org.mpris.MediaPlayer2.handover.player{serial}"))?
                        .serve_at(PATH, Root(Arc::clone(&state)))?
                        .serve_at(PATH, player)?
                        .build(),
                )
                .await??;
                self.exports.insert(id, Export { connection, state });
            }
        }
        Ok(())
    }

    async fn close(&mut self) {
        for export in self.exports.values() {
            export
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active = false;
        }
        let exports = std::mem::take(&mut self.exports);
        let _ = timeout(
            Duration::from_secs(2),
            stream::iter(exports.into_values()).for_each_concurrent(8, |export| async move {
                let _ = export.connection.clone().close().await;
            }),
        )
        .await;
    }
}

async fn session(
    host: DesktopHost,
    address: &str,
    shutdown: &mut watch::Receiver<bool>,
    serial: &mut u64,
) -> Result<(), Error> {
    let mut events = host.subscribe();
    let mut registry = Registry {
        host: host.clone(),
        address: address.into(),
        devices: BTreeMap::new(),
        sessions: BTreeMap::new(),
        exports: BTreeMap::new(),
        commands: Arc::new(Semaphore::new(1)),
    };
    let apply_snapshot = |registry: &mut Registry, snapshot: crate::state::StateSnapshot| {
        registry.devices = snapshot
            .devices
            .into_iter()
            .take(MAX_DEVICES)
            .map(|device| (device.id.clone(), device))
            .collect();
        registry.sessions = snapshot
            .media_sessions
            .into_iter()
            .take(MAX_PLAYERS)
            .map(|session| (session.id.clone(), session))
            .collect();
    };
    let outcome = async {
        apply_snapshot(&mut registry, host.snapshot());
        timeout(CALL_TIMEOUT, registry.refresh(serial)).await??;
        loop {
            tokio::select! {
                event = events.recv() => {
                    let changed = match event {
                        Ok(StateEvent::Device(DeviceEvent::Added(device) | DeviceEvent::Updated(device))) => {
                            if registry.devices.contains_key(&device.id) || registry.devices.len() < MAX_DEVICES {
                                registry.devices.insert(device.id.clone(), device);
                            }
                            true
                        }
                        Ok(StateEvent::Device(DeviceEvent::Removed(device_id))) => {
                            registry.devices.remove(&device_id);
                            registry.sessions.retain(|id, _| id.device_id != device_id);
                            true
                        }
                        Ok(StateEvent::Media(MediaEvent::Added(media_session) | MediaEvent::Updated(media_session))) => {
                            if registry.sessions.contains_key(&media_session.id) || registry.sessions.len() < MAX_PLAYERS {
                                registry.sessions.insert(media_session.id.clone(), media_session);
                            }
                            true
                        }
                        Ok(StateEvent::Media(MediaEvent::Removed(media_session_id))) => {
                            registry.sessions.remove(&media_session_id);
                            true
                        }
                        Ok(_) => false,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            events = host.subscribe();
                            apply_snapshot(&mut registry, host.snapshot());
                            true
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            return Err::<(), Error>("daemon event bus closed".into());
                        }
                    };
                    if changed {
                        timeout(CALL_TIMEOUT, registry.refresh(serial)).await??;
                    }
                }
                changed = shutdown.changed() => { if changed.is_err() || *shutdown.borrow() { return Ok::<(), Error>(()); } }
            }
        }
    }.await;
    registry.close().await;
    outcome
}
