//! In-process Linux desktop integration (notifications and MPRIS).
mod battery_alerts;
mod call_media;
mod host;
mod media;
mod media_player;
mod messaging_notifications;
mod model;
mod otp;
mod tray;
pub(crate) use battery_alerts::run_battery_alerts;
pub(crate) use call_media::run_call_media;
pub(crate) use host::DesktopHost;
pub(crate) use media::run as run_media;
pub(crate) use messaging_notifications::run_messages;
pub(crate) use tray::run_tray;

use std::collections::HashMap;
use std::time::Duration;

use futures_util::{StreamExt, stream};
use handover_core::{Notification, NotificationEvent, StateEvent};
use model::{Entry, MAX_NOTIFICATIONS, Model};
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;
use tracing::warn;
use zbus::{Connection, Proxy, fdo::DBusProxy, zvariant::Value};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
type Error = Box<dyn std::error::Error + Send + Sync>;

/// Spawns the in-process desktop notification and MPRIS bridge unless disabled
/// via `HANDOVER_DISABLE_DESKTOP=1`. If no D-Bus session bus is reachable, the
/// task retries quietly until shutdown without affecting the daemon.
pub(crate) fn spawn(host: DesktopHost, quit: watch::Sender<bool>) -> tokio::task::JoinHandle<()> {
    let mut shutdown = quit.subscribe();
    tokio::spawn(async move {
        if disabled_from_env(std::env::var_os("HANDOVER_DISABLE_DESKTOP").as_deref()) {
            return;
        }
        let mut bus_unavailable_logged = false;
        while !*shutdown.borrow() {
            let address = match zbus::Address::session() {
                Ok(address) => address.to_string(),
                Err(_) => {
                    if !bus_unavailable_logged {
                        tracing::info!(
                            "desktop session bus unavailable; notifications and MPRIS bridge dormant"
                        );
                        bus_unavailable_logged = true;
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(5)) => continue,
                        changed = shutdown.changed() => {
                            if changed.is_err() || *shutdown.borrow() { break; }
                            continue;
                        }
                    }
                }
            };
            let connection = match zbus::connection::Builder::session().and_then(|builder| {
                builder.name(handover_core::channel::application_id(
                    "org.handover.Desktop1",
                    "org.handover.Desktop1Dev",
                ))
            }) {
                Ok(builder) => match builder.build().await {
                    Ok(connection) => connection,
                    Err(_) => {
                        if !bus_unavailable_logged {
                            tracing::info!(
                                "desktop session bus unavailable; notifications and MPRIS bridge dormant"
                            );
                            bus_unavailable_logged = true;
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(5)) => continue,
                            changed = shutdown.changed() => {
                                if changed.is_err() || *shutdown.borrow() { break; }
                                continue;
                            }
                        }
                    }
                },
                Err(_) => break,
            };
            bus_unavailable_logged = false;
            let (session_stop, session_rx) = watch::channel(false);
            let mut bus_messages = zbus::MessageStream::from(&connection);
            let run_host = host.clone();
            let run_conn = connection.clone();
            let run_rx = session_rx.clone();
            let media_host = host.clone();
            let media_rx = session_rx.clone();
            let msg_host = host.clone();
            let msg_conn = connection.clone();
            let msg_rx = session_rx.clone();
            let tray_host = host.clone();
            let tray_conn = connection.clone();
            let tray_rx = session_rx.clone();
            let call_host = host.clone();
            let call_conn = connection.clone();
            let call_rx = session_rx.clone();
            let battery_host = host.clone();
            let battery_conn = connection.clone();
            let workers = async {
                tokio::join!(
                    run(run_host, run_conn, run_rx),
                    run_media(media_host, address, media_rx),
                    run_messages(msg_host, msg_conn, msg_rx),
                    run_tray(tray_host, tray_conn, tray_rx, quit.clone()),
                    run_call_media(call_host, call_conn, call_rx),
                    run_battery_alerts(battery_host, battery_conn, session_rx),
                );
            };
            tokio::select! {
                _ = workers => {}
                _ = async { while let Some(Ok(_)) = bus_messages.next().await {} } => {
                    let _ = session_stop.send(true);
                    warn!("desktop session bus disconnected; reconnecting");
                }
                changed = shutdown.changed() => {
                    let _ = session_stop.send(true);
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() { break; }
                }
            }
        }
    })
}

fn disabled_from_env(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// Runs until shutdown. Reconnects from current state, never replaying commands.
pub(crate) async fn run(
    host: DesktopHost,
    connection: Connection,
    mut shutdown: watch::Receiver<bool>,
) {
    while !*shutdown.borrow() {
        if session(&host, &connection, &mut shutdown).await.is_err() {
            // Transport errors can contain private notification fields. Keep diagnostics fixed.
            warn!("desktop notification session ended; reconnecting");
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

async fn apply_notification_snapshot(
    proxy: &Proxy<'_>,
    model: &mut Model,
    notifications: Vec<Notification>,
    markup: bool,
) -> Result<(), Error> {
    // Refresh existing visible entries quietly. New baseline entries
    // are remembered without generating a backlog of old alerts.
    for notification in &notifications {
        if model
            .entries
            .get(&notification.id)
            .is_some_and(|entry| entry.desktop_id.is_some() && entry.notification != *notification)
        {
            post(proxy, model, notification.clone(), markup, true).await?;
        }
    }
    for id in model.snapshot(notifications) {
        close(proxy, id).await;
    }
    Ok(())
}

async fn session(
    host: &DesktopHost,
    connection: &Connection,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<(), Error> {
    let bus = DBusProxy::new(connection).await?;
    let mut owner_changes = bus
        .receive_name_owner_changed_with_args(&[(0, SERVICE)])
        .await?;
    let owner = loop {
        match timeout(CALL_TIMEOUT, bus.get_name_owner(SERVICE.try_into()?)).await? {
            Ok(owner) => break owner,
            Err(zbus::fdo::Error::NameHasNoOwner(_)) => {
                // Media integration also runs on desktops without a notification
                // service. Wait for an owner instead of repeatedly reconnecting.
                tokio::select! {
                    change = owner_changes.next() => { change.ok_or("session bus disconnected")?; }
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() { return Ok(()); }
                    }
                }
            }
            Err(error) => return Err(error.into()),
        }
    };
    // Pin the unique owner. IDs from a previous notification service must never
    // be sent to its replacement, where those IDs could identify unrelated apps.
    let proxy = Proxy::new(connection, owner, PATH, SERVICE).await?;
    let mut signals = proxy.receive_all_signals().await?;
    let capabilities: Vec<String> =
        timeout(CALL_TIMEOUT, proxy.call("GetCapabilities", &())).await??;
    let markup = capabilities.iter().any(|item| item == "body-markup");
    // Subscribe before taking the initial snapshot so no live event is missed.
    let mut events = host.subscribe();
    let mut model = Model::default();
    let outcome = async {
        apply_notification_snapshot(&proxy, &mut model, host.read_state(crate::state::StateStore::notifications), markup)
            .await?;
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(StateEvent::Notification(
                        NotificationEvent::Added(notification)
                        | NotificationEvent::Updated(notification),
                    )) => post(&proxy, &mut model, notification, markup, false).await?,
                    Ok(StateEvent::Notification(NotificationEvent::Removed(id))) => {
                        if let Some(desktop_id) = model.remove(&id) { close(&proxy, desktop_id).await; }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        events = host.subscribe();
                        apply_notification_snapshot(
                            &proxy,
                            &mut model,
                            host.read_state(crate::state::StateStore::notifications),
                            markup,
                        )
                        .await?;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err::<(), Error>("daemon event bus closed".into());
                    }
                },
                signal = signals.next() => {
                    let signal = signal.ok_or("notification service disconnected")?;
                    match signal.header().member().map(|member| member.as_str()) {
                        Some("NotificationClosed") => {
                            let (id, _reason): (u32, u32) = signal.body().deserialize()?;
                            model.closed(id);
                        }
                        Some("ActionInvoked") => {
                            let (id, key): (u32, String) = signal.body().deserialize()?;
                            if key == model::COPY_OTP {
                                if let Some(code) = model.otp_code(id) {
                                    let _ = tokio::task::spawn_blocking(move || {
                                        let _ = crate::clipboard::apply_plain(&code);
                                    })
                                    .await;
                                }
                            } else if let Some(command) = model.action(id, &key) {
                                // A timeout is ambiguous. Do not retry a remote action.
                                if !matches!(timeout(CALL_TIMEOUT, host.execute_notification(command)).await, Ok(Ok(()))) {
                                    warn!("desktop notification action was not confirmed by the daemon");
                                }
                            }
                        }
                        _ => {}
                    }
                }
                _ = owner_changes.next() => return Err("notification service owner changed".into()),
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() { return Ok(()); }
                }
            }
        }
    }.await;
    // Bound shutdown time, including when the notification service is wedged.
    let ids: Vec<_> = model
        .entries
        .values()
        .filter_map(|entry| entry.desktop_id)
        .collect();
    let _ = timeout(
        Duration::from_secs(2),
        stream::iter(ids).for_each_concurrent(8, |id| close(&proxy, id)),
    )
    .await;
    outcome
}

async fn post(
    proxy: &Proxy<'_>,
    model: &mut Model,
    notification: Notification,
    markup: bool,
    quiet: bool,
) -> Result<(), Error> {
    let previous = model.entries.get(&notification.id);
    if previous.is_some_and(|entry| entry.notification == notification) {
        return Ok(());
    }
    if previous.is_none() && model.entries.len() >= MAX_NOTIFICATIONS {
        return Ok(());
    }
    let replaces_id = previous.and_then(|entry| entry.desktop_id).unwrap_or(0);
    if handover_core::DesktopSettings::load().focus {
        if replaces_id != 0 {
            close(proxy, replaces_id).await;
        }
        model.entries.insert(
            notification.id.clone(),
            Entry {
                notification,
                desktop_id: None,
            },
        );
        return Ok(());
    }
    let mut hints = HashMap::<&str, Value<'_>>::new();
    hints.insert("desktop-entry", "handover".into());
    hints.insert("resident", true.into());
    let progress_update = previous.is_some() && notification.progress.is_some();
    hints.insert("suppress-sound", (quiet || progress_update).into());
    if let Some(handover_core::NotificationProgress::Measured { current, total }) =
        notification.progress
        && total > 0
    {
        let percent = (100 * u64::from(current) / u64::from(total)).min(100) as i32;
        hints.insert("value", percent.into());
    }
    let desktop_id: u32 = timeout(
        CALL_TIMEOUT,
        proxy.call(
            "Notify",
            &(
                format!("Handover · {}", notification.app_name),
                replaces_id,
                "network-wireless",
                &notification.title,
                model::body(&notification.body, markup),
                model::actions(&notification),
                hints,
                -1i32,
            ),
        ),
    )
    .await??;
    if desktop_id == 0 {
        return Err("notification service returned an invalid ID".into());
    }
    model.entries.insert(
        notification.id.clone(),
        Entry {
            notification,
            desktop_id: Some(desktop_id),
        },
    );
    Ok(())
}

async fn close(proxy: &Proxy<'_>, id: u32) {
    let _ = timeout(
        CALL_TIMEOUT,
        proxy.call::<_, _, ()>("CloseNotification", &(id,)),
    )
    .await;
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod integration;

#[cfg(test)]
mod media_integration;
