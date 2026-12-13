//! Desktop alerts when a connected phone reaches low battery or full charge.

use std::collections::HashMap;

use handover_core::{Device, DeviceEvent, DeviceId, StateEvent};
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;
use tracing::warn;
use zbus::{Connection, Proxy, zvariant::Value};

use super::host::DesktopHost;
use super::{CALL_TIMEOUT, PATH, SERVICE, disabled_from_env};

const LOW_THRESHOLD: u8 = 15;
const FULL_THRESHOLD: u8 = 100;
const FULL_RESET_THRESHOLD: u8 = 95;

#[derive(Clone, Debug, Eq, PartialEq)]
enum BatteryAlert {
    Low { device_name: String, percentage: u8 },
    Full { device_name: String },
}

#[derive(Clone, Copy, Debug, Default)]
struct DeviceAlertState {
    low_alerted: bool,
    full_alerted: bool,
}

#[derive(Default)]
struct BatteryAlertTracker {
    states: HashMap<DeviceId, DeviceAlertState>,
}

impl BatteryAlertTracker {
    fn seed(&mut self, devices: &[Device]) {
        self.states.clear();
        for device in devices {
            if !device.connected || !device.paired {
                continue;
            }
            if let Some(battery) = device.battery {
                self.states.insert(
                    device.id.clone(),
                    DeviceAlertState {
                        low_alerted: !battery.charging && battery.percentage() <= LOW_THRESHOLD,
                        full_alerted: battery.charging && battery.percentage() >= FULL_THRESHOLD,
                    },
                );
            }
        }
    }

    fn apply_with_threshold(
        &mut self,
        event: &DeviceEvent,
        low_threshold: u8,
    ) -> Option<BatteryAlert> {
        let low_reset = low_threshold.saturating_add(5);
        match event {
            DeviceEvent::Removed(id) => {
                self.states.remove(id);
                None
            }
            DeviceEvent::Added(device) | DeviceEvent::Updated(device) => {
                if !device.connected || !device.paired {
                    return None;
                }
                let battery = device.battery?;
                let pct = battery.percentage();
                let entry = self.states.entry(device.id.clone()).or_default();

                if battery.charging || pct >= low_reset {
                    entry.low_alerted = false;
                }
                if !battery.charging || pct <= FULL_RESET_THRESHOLD {
                    entry.full_alerted = false;
                }

                if !battery.charging && pct <= low_threshold && !entry.low_alerted {
                    entry.low_alerted = true;
                    return Some(BatteryAlert::Low {
                        device_name: device.name.clone(),
                        percentage: pct,
                    });
                }
                if battery.charging && pct >= FULL_THRESHOLD && !entry.full_alerted {
                    entry.full_alerted = true;
                    return Some(BatteryAlert::Full {
                        device_name: device.name.clone(),
                    });
                }
                None
            }
        }
    }

    #[cfg(test)]
    fn apply(&mut self, event: &DeviceEvent) -> Option<BatteryAlert> {
        self.apply_with_threshold(event, LOW_THRESHOLD)
    }
}

pub(crate) async fn run_battery_alerts(
    host: DesktopHost,
    connection: Connection,
    mut shutdown: watch::Receiver<bool>,
) {
    if disabled_from_env(std::env::var_os("HANDOVER_DISABLE_BATTERY_ALERTS").as_deref()) {
        return;
    }

    let mut events = host.subscribe();
    let mut tracker = BatteryAlertTracker::default();
    tracker.seed(&host.read_state(crate::state::StateStore::devices));

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            received = events.recv() => {
                match received {
                    Ok(StateEvent::Device(event)) => {
                        let prefs = handover_core::DesktopSettings::load();
                        if let Some(alert) =
                            tracker.apply_with_threshold(&event, prefs.low_battery_threshold)
                            && prefs.battery_alerts && !prefs.focus
                        {
                            post_alert(&connection, &alert).await;
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        tracker.seed(&host.read_state(crate::state::StateStore::devices));
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn post_alert(connection: &Connection, alert: &BatteryAlert) {
    let Ok(proxy) = Proxy::new(connection, SERVICE, PATH, SERVICE).await else {
        return;
    };
    let (summary, body, icon, urgency): (String, String, &str, u8) = match alert {
        BatteryAlert::Low {
            device_name,
            percentage,
        } => (
            format!("{device_name} battery low"),
            format!("{percentage}% remaining"),
            "battery-caution-symbolic",
            if *percentage <= 10 { 2 } else { 1 },
        ),
        BatteryAlert::Full { device_name } => (
            format!("{device_name} fully charged"),
            "Battery is at 100%".to_owned(),
            "battery-full-charged-symbolic",
            0,
        ),
    };
    let mut hints = HashMap::<&str, Value<'_>>::new();
    hints.insert("desktop-entry", "handover-control".into());
    hints.insert("category", "device".into());
    hints.insert("urgency", Value::U8(urgency));

    let actions: Vec<&str> = Vec::new();
    match timeout(
        CALL_TIMEOUT,
        proxy.call::<_, _, u32>(
            "Notify",
            &("Handover", 0u32, icon, summary, body, actions, hints, -1i32),
        ),
    )
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => warn!(%error, "failed to send phone battery desktop alert"),
        Err(_) => warn!("timed out sending phone battery desktop alert"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use handover_core::BatteryState;

    use super::*;

    fn phone(pct: u8, charging: bool) -> Device {
        Device {
            id: DeviceId::new("native:phone-1"),
            name: "Pixel".into(),
            connected: true,
            paired: true,
            battery: Some(BatteryState::new(pct, charging).expect("valid battery")),
            connectivity: None,
            capabilities: BTreeSet::new(),
        }
    }

    #[test]
    fn fires_low_battery_once_with_hysteresis_and_resets_on_charge() {
        let mut tracker = BatteryAlertTracker::default();
        tracker.seed(&[phone(50, false)]);

        assert_eq!(tracker.apply(&DeviceEvent::Updated(phone(16, false))), None);
        assert_eq!(
            tracker.apply(&DeviceEvent::Updated(phone(15, false))),
            Some(BatteryAlert::Low {
                device_name: "Pixel".into(),
                percentage: 15,
            })
        );
        // Dropping further or bouncing below 20% must not spam.
        assert_eq!(tracker.apply(&DeviceEvent::Updated(phone(14, false))), None);
        assert_eq!(tracker.apply(&DeviceEvent::Updated(phone(18, false))), None);
        // Plugging in resets the low-battery latch.
        assert_eq!(tracker.apply(&DeviceEvent::Updated(phone(18, true))), None);
        assert_eq!(
            tracker.apply(&DeviceEvent::Updated(phone(15, false))),
            Some(BatteryAlert::Low {
                device_name: "Pixel".into(),
                percentage: 15,
            })
        );
    }

    #[test]
    fn fires_full_charge_once_and_does_not_alert_on_seed() {
        let mut tracker = BatteryAlertTracker::default();
        tracker.seed(&[phone(100, true)]);
        assert_eq!(tracker.apply(&DeviceEvent::Updated(phone(100, true))), None);

        // Discharging below 95% resets the full-charge latch.
        assert_eq!(tracker.apply(&DeviceEvent::Updated(phone(94, false))), None);
        assert_eq!(
            tracker.apply(&DeviceEvent::Updated(phone(100, true))),
            Some(BatteryAlert::Full {
                device_name: "Pixel".into(),
            })
        );
        assert_eq!(tracker.apply(&DeviceEvent::Updated(phone(100, true))), None);
    }
}
