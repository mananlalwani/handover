use super::*;

#[tokio::test]
async fn identical_player_ids_remain_device_scoped_through_removal_and_lag_recovery() {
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
    let (host, state, bus_events, mut commands) = test_host(vec![device()], vec![]);
    let (shutdown, receiver) = watch::channel(false);
    let worker = tokio::spawn(run_media(host, address, receiver));
    timeout(Duration::from_secs(6), async {
        while bus_events.receiver_count() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let first = session();
    let mut second = session();
    second.id.device_id = DeviceId::new("phone-b");
    let mut second_device = device();
    second_device.id = second.id.device_id.clone();
    second_device.name = "Phone B".into();

    emit(
        &state,
        &bus_events,
        StateEvent::Device(DeviceEvent::Added(second_device.clone())),
    );
    emit(
        &state,
        &bus_events,
        StateEvent::Media(MediaEvent::Added(first.clone())),
    );
    let first_name = "org.mpris.MediaPlayer2.handover.player1";
    owner(&mut owners, first_name, true).await;
    emit(
        &state,
        &bus_events,
        StateEvent::Media(MediaEvent::Added(second.clone())),
    );
    let second_name = "org.mpris.MediaPlayer2.handover.player2";
    owner(&mut owners, second_name, true).await;

    let second_player = Proxy::new(&connection, second_name, PATH, PLAYER)
        .await
        .unwrap();
    let (result, ()) = tokio::join!(
        second_player.call::<_, _, ()>("Pause", &()),
        command(
            &mut commands,
            MediaCommand::Pause {
                id: second.id.clone(),
            },
        )
    );
    result.unwrap();

    emit(
        &state,
        &bus_events,
        StateEvent::Device(DeviceEvent::Removed(first.id.device_id.clone())),
    );
    owner(&mut owners, first_name, false).await;

    let (result, ()) = tokio::join!(
        second_player.call::<_, _, ()>("Next", &()),
        command(
            &mut commands,
            MediaCommand::Next {
                id: second.id.clone(),
            },
        )
    );
    result.unwrap();

    emit(
        &state,
        &bus_events,
        StateEvent::Media(MediaEvent::Removed(second.id.clone())),
    );
    owner(&mut owners, second_name, false).await;
    assert!(
        timeout(Duration::from_millis(150), commands.recv())
            .await
            .is_err(),
        "session withdrawal must not issue a phone command"
    );

    shutdown.send(true).unwrap();
    timeout(CALL_TIMEOUT, worker).await.unwrap().unwrap();
}
