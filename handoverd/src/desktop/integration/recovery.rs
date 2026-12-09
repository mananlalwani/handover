use super::*;

#[tokio::test]
async fn notification_service_replacement_does_not_reuse_old_desktop_ids() {
    let (_bus, address) = private_bus().await;
    let (first_events, mut received) = mpsc::channel(32);
    let first_owner = zbus::connection::Builder::address(address.as_str())
        .unwrap()
        .name(SERVICE)
        .unwrap()
        .serve_at(
            PATH,
            Notifications {
                next_id: AtomicU32::new(1),
                events: first_events,
            },
        )
        .unwrap()
        .build()
        .await
        .unwrap();
    let connection = zbus::connection::Builder::address(address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    let (host, state, bus_events, mut commands) = test_host(vec![]);
    let (shutdown, receiver) = watch::channel(false);
    let client = tokio::spawn(run(host, connection, receiver));
    wait_for_subscriber(&bus_events).await;

    let old = notification("old", "old owner popup");
    emit(
        &state,
        &bus_events,
        StateEvent::Notification(NotificationEvent::Added(old.clone())),
    );
    let old_id = match next(&mut received).await {
        DesktopEvent::Posted { id, .. } => id,
        other => panic!("expected old owner popup, received {other:?}"),
    };

    first_owner.close().await.unwrap();
    let (second_events, mut second_received) = mpsc::channel(32);
    let second_owner = zbus::connection::Builder::address(address.as_str())
        .unwrap()
        .name(SERVICE)
        .unwrap()
        .serve_at(
            PATH,
            Notifications {
                next_id: AtomicU32::new(old_id),
                events: second_events,
            },
        )
        .unwrap()
        .build()
        .await
        .unwrap();

    // Wait for the bridge to disconnect and re-subscribe after the owner change.
    tokio::time::sleep(Duration::from_millis(100)).await;
    wait_for_subscriber(&bus_events).await;
    let emitter = second_owner
        .object_server()
        .interface::<_, Notifications>(PATH)
        .await
        .unwrap();

    // A replacement service can reuse the previous server's numeric ID. Its
    // stale action signal must not map to the old daemon notification.
    Notifications::action_invoked(emitter.signal_emitter(), old_id, "action:open")
        .await
        .unwrap();
    assert!(
        timeout(Duration::from_millis(150), commands.recv())
            .await
            .is_err()
    );

    let fresh = notification("fresh", "fresh owner popup");
    emit(
        &state,
        &bus_events,
        StateEvent::Notification(NotificationEvent::Added(fresh.clone())),
    );
    let fresh_id = match next(&mut second_received).await {
        DesktopEvent::Posted { id, .. } => id,
        other => panic!("expected popup from replacement service, received {other:?}"),
    };
    assert_eq!(fresh_id, old_id, "fixture must exercise numeric ID reuse");
    Notifications::action_invoked(emitter.signal_emitter(), fresh_id, "action:open")
        .await
        .unwrap();
    assert_eq!(
        timeout(CALL_TIMEOUT, commands.recv())
            .await
            .unwrap()
            .unwrap(),
        NotificationCommand::InvokeAction {
            notification_id: fresh.id.clone(),
            action_id: "open".into(),
        }
    );

    shutdown.send(true).unwrap();
    timeout(CALL_TIMEOUT, client).await.unwrap().unwrap();
}
