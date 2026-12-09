use super::host::{DesktopHost, TestHooks};
use super::media_player::{PATH, PLAYER, Player, ROOT, Root, State};
use super::{CALL_TIMEOUT, integration::private_bus, run_media};
use crate::state::StateStore;
use futures_util::StreamExt;
use handover_core::{
    Capability, Device, DeviceEvent, DeviceId, MediaCommand, MediaControl, MediaEvent,
    MediaSession, MediaSessionId, PlaybackState, StateEvent,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::{Semaphore, broadcast, mpsc, watch};
use tokio::time::timeout;
use zbus::{Connection, Proxy, proxy::SignalStream, zvariant::OwnedValue};

fn device() -> Device {
    Device {
        id: DeviceId::new("fixture"),
        name: "Fixture phone".into(),
        connected: true,
        paired: true,
        battery: None,
        connectivity: None,
        capabilities: BTreeSet::from([Capability::Media]),
    }
}

fn session() -> MediaSession {
    MediaSession {
        id: MediaSessionId::new(DeviceId::new("fixture"), "player"),
        application: "Fixture app".into(),
        title: Some("Track".into()),
        artist: Some("Artist".into()),
        album: None,
        playback: PlaybackState::Playing,
        position_ms: Some(1234),
        duration_ms: Some(60_000),
        volume_percent: None,
        controls: BTreeSet::from([
            MediaControl::Play,
            MediaControl::Pause,
            MediaControl::PlayPause,
            MediaControl::Next,
        ]),
    }
}

fn test_host(
    devices: Vec<Device>,
    media: Vec<MediaSession>,
) -> (
    DesktopHost,
    Arc<RwLock<StateStore>>,
    broadcast::Sender<StateEvent>,
    mpsc::Receiver<MediaCommand>,
) {
    let mut store = StateStore::default();
    for item in devices {
        store.apply(StateEvent::Device(DeviceEvent::Added(item)));
    }
    for item in media {
        store.apply(StateEvent::Media(MediaEvent::Added(item)));
    }
    let state = Arc::new(RwLock::new(store));
    let (events, _) = broadcast::channel(64);
    let (cmd_tx, cmd_rx) = mpsc::channel(16);
    let host = DesktopHost::with_hooks(
        Arc::clone(&state),
        events.clone(),
        TestHooks {
            on_media: Some(Arc::new(move |command| {
                let cmd_tx = cmd_tx.clone();
                Box::pin(async move {
                    let _ = cmd_tx.send(command).await;
                    Ok(())
                })
            })),
            ..Default::default()
        },
    );
    (host, state, events, cmd_rx)
}

fn emit(
    state: &Arc<RwLock<StateStore>>,
    events: &broadcast::Sender<StateEvent>,
    event: StateEvent,
) {
    state.write().unwrap().apply(event.clone());
    let _ = events.send(event);
}

async fn owner(stream: &mut SignalStream<'_>, expected: &str, present: bool) {
    timeout(Duration::from_secs(6), async {
        loop {
            let signal = stream.next().await.unwrap();
            let (name, _old, new): (String, String, String) = signal.body().deserialize().unwrap();
            if name == expected && new.is_empty() != present {
                return;
            }
        }
    })
    .await
    .unwrap();
}

async fn command(commands: &mut mpsc::Receiver<MediaCommand>, expected: MediaCommand) {
    let actual = timeout(CALL_TIMEOUT, commands.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actual, expected);
}

async fn client(address: &str) -> Connection {
    zbus::connection::Builder::address(address)
        .unwrap()
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn mpris_discovery_commands_updates_and_recovery_use_reported_state() {
    let (_bus, address) = private_bus().await;
    let connection = client(&address).await;
    let bus = Proxy::new(
        &connection,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
    .unwrap();
    let mut owners = bus.receive_signal("NameOwnerChanged").await.unwrap();
    let initial = session();
    let (host, state, bus_events, mut commands) = test_host(vec![device()], vec![initial.clone()]);
    let (shutdown, receiver) = watch::channel(false);
    // The notification service is deliberately absent. Its independent runner
    // must neither hold up the media subscription nor prevent clean shutdown.
    let notification_worker = tokio::spawn(super::run(
        host.clone(),
        connection.clone(),
        receiver.clone(),
    ));
    let worker = tokio::spawn(run_media(host, address.clone(), receiver));
    let name = "org.mpris.MediaPlayer2.handover.player1";
    owner(&mut owners, name, true).await;
    let proxy = Proxy::new(&connection, name, PATH, PLAYER).await.unwrap();
    let root = Proxy::new(&connection, name, PATH, ROOT).await.unwrap();
    assert_eq!(
        root.get_property::<String>("Identity").await.unwrap(),
        "Fixture app on Fixture phone"
    );
    assert_eq!(
        proxy
            .get_property::<String>("PlaybackStatus")
            .await
            .unwrap(),
        "Playing"
    );
    assert_eq!(
        proxy.get_property::<i64>("Position").await.unwrap(),
        1_234_000
    );
    let metadata: HashMap<String, OwnedValue> = proxy.get_property("Metadata").await.unwrap();
    assert_eq!(
        i64::try_from(&metadata["mpris:length"]).unwrap(),
        60_000_000
    );
    assert_eq!(<&str>::try_from(&metadata["xesam:title"]).unwrap(), "Track");
    assert!(!proxy.get_property::<bool>("CanSeek").await.unwrap());
    assert!(!proxy.get_property::<bool>("CanGoPrevious").await.unwrap());
    assert!(proxy.get_property::<f64>("Volume").await.is_err());
    let props = Proxy::new(&connection, name, PATH, "org.freedesktop.DBus.Properties")
        .await
        .unwrap();
    let mut changed = props.receive_signal("PropertiesChanged").await.unwrap();

    // Command acceptance must not manufacture a paused state.
    let (result, ()) = tokio::join!(
        proxy.call::<_, _, ()>("Pause", &()),
        command(
            &mut commands,
            MediaCommand::Pause {
                id: initial.id.clone()
            }
        )
    );
    result.unwrap();
    assert_eq!(
        proxy
            .get_property::<String>("PlaybackStatus")
            .await
            .unwrap(),
        "Playing"
    );
    let mut paused = initial.clone();
    paused.playback = PlaybackState::Paused;
    paused.title = Some("Next track".into());
    emit(
        &state,
        &bus_events,
        StateEvent::Media(MediaEvent::Updated(paused.clone())),
    );
    let update = timeout(CALL_TIMEOUT, changed.next())
        .await
        .unwrap()
        .unwrap();
    let (interface, values, invalidated): (String, HashMap<String, OwnedValue>, Vec<String>) =
        update.body().deserialize().unwrap();
    assert_eq!(interface, PLAYER);
    assert!(!values.contains_key("Position"));
    assert!(invalidated.is_empty());
    assert_eq!(
        <&str>::try_from(&values["PlaybackStatus"]).unwrap(),
        "Paused"
    );
    assert_eq!(
        proxy
            .get_property::<String>("PlaybackStatus")
            .await
            .unwrap(),
        "Paused"
    );
    let updated: HashMap<String, OwnedValue> = proxy.get_property("Metadata").await.unwrap();
    assert_ne!(updated["mpris:trackid"], metadata["mpris:trackid"]);
    assert!(proxy.call::<_, _, ()>("Previous", &()).await.is_err());
    assert!(
        proxy
            .call::<_, _, ()>("Seek", &(1_000_000i64,))
            .await
            .is_err()
    );
    assert!(proxy.set_property("Volume", 0.5f64).await.is_err());
    assert!(
        timeout(Duration::from_millis(80), commands.recv())
            .await
            .is_err(),
        "unsupported commands must not reach host"
    );

    // Position samples must remain queryable without false metadata or status
    // changes. A subsequent capability update provides an event barrier.
    paused.position_ms = Some(5000);
    emit(
        &state,
        &bus_events,
        StateEvent::Media(MediaEvent::Updated(paused.clone())),
    );
    paused.controls.insert(MediaControl::Previous);
    emit(
        &state,
        &bus_events,
        StateEvent::Media(MediaEvent::Updated(paused.clone())),
    );
    let update = timeout(CALL_TIMEOUT, changed.next())
        .await
        .unwrap()
        .unwrap();
    let (_interface, values, _invalidated): (String, HashMap<String, OwnedValue>, Vec<String>) =
        update.body().deserialize().unwrap();
    assert_eq!(values.len(), 1);
    assert!(bool::try_from(&values["CanGoPrevious"]).unwrap());
    // Position deliberately has no PropertiesChanged signal. Read it afresh
    // rather than using the generic proxy's cached GetAll value.
    let position: OwnedValue = props.call("Get", &(PLAYER, "Position")).await.unwrap();
    assert_eq!(i64::try_from(position).unwrap(), 5_000_000);
    let output = Command::new("playerctl")
        .env("DBUS_SESSION_BUS_ADDRESS", &address)
        .args(["--player=handover.player1", "position"])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse::<f64>()
            .unwrap(),
        5.0
    );

    // Unknown state cannot be projected as Playing, Paused, or Stopped.
    let mut unknown = paused.clone();
    unknown.playback = PlaybackState::Unknown;
    emit(
        &state,
        &bus_events,
        StateEvent::Media(MediaEvent::Updated(unknown)),
    );
    owner(&mut owners, name, false).await;
    emit(
        &state,
        &bus_events,
        StateEvent::Media(MediaEvent::Updated(paused.clone())),
    );
    let second = "org.mpris.MediaPlayer2.handover.player2";
    owner(&mut owners, second, true).await;
    let mut offline = device();
    offline.connected = false;
    emit(
        &state,
        &bus_events,
        StateEvent::Device(DeviceEvent::Updated(offline)),
    );
    owner(&mut owners, second, false).await;
    emit(
        &state,
        &bus_events,
        StateEvent::Device(DeviceEvent::Updated(device())),
    );
    let third = "org.mpris.MediaPlayer2.handover.player3";
    owner(&mut owners, third, true).await;
    shutdown.send(true).unwrap();
    owner(&mut owners, third, false).await;
    timeout(CALL_TIMEOUT, worker).await.unwrap().unwrap();
    timeout(CALL_TIMEOUT, notification_worker)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn playerctl_pause_excludes_the_handover_namespace() {
    let (_bus, address) = private_bus().await;
    let (host, _state, _bus_events, mut commands) = test_host(vec![device()], vec![session()]);
    let (shutdown, receiver) = watch::channel(false);
    let connection = client(&address).await;
    let bus = Proxy::new(
        &connection,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
    .unwrap();
    let mut owners = bus.receive_signal("NameOwnerChanged").await.unwrap();
    let worker = tokio::spawn(run_media(host.clone(), address.clone(), receiver));
    owner(&mut owners, "org.mpris.MediaPlayer2.handover.player1", true).await;
    // A normal Linux player shares the test command sink, making the selected
    // target observable without launching or controlling a real player.
    let mut local = session();
    local.id.device_id = DeviceId::new("linux-fixture");
    let state = Arc::new(RwLock::new(State {
        session: local.clone(),
        device_name: "Linux".into(),
        active: true,
        revision: 1,
    }));
    let _local_player = zbus::connection::Builder::address(address.as_str())
        .unwrap()
        .name("org.mpris.MediaPlayer2.linuxfixture")
        .unwrap()
        .serve_at(PATH, Root(Arc::clone(&state)))
        .unwrap()
        .serve_at(
            PATH,
            Player {
                state,
                host,
                commands: Arc::new(Semaphore::new(1)),
            },
        )
        .unwrap()
        .build()
        .await
        .unwrap();
    let (output, ()) = tokio::join!(
        Command::new("playerctl")
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .args(["--all-players", "--ignore-player=handover", "pause"])
            .output(),
        command(&mut commands, MediaCommand::Pause { id: local.id }),
    );
    let output = output.expect("playerctl is required for MPRIS integration tests");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        timeout(Duration::from_millis(80), commands.recv())
            .await
            .is_err(),
        "the phone player must not be paused"
    );
    shutdown.send(true).unwrap();
    timeout(CALL_TIMEOUT, worker).await.unwrap().unwrap();
}

mod scoping;
