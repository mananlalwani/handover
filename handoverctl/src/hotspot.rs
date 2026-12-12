use std::io::{self, Error};
use std::process::{Command, Stdio};

fn network_manager(args: &[&str]) -> io::Result<String> {
    let result = Command::new("nmcli")
        .env("LC_ALL", "C")
        .args(["--wait", "30", "--terse", "--escape", "no"])
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if !result.status.success() {
        return Err(Error::other(
            "NetworkManager could not use the saved profile. Check the UUID, saved credentials and phone hotspot.",
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_string())
}

fn valid_uuid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn route_matches(route: &[u8], device: &str) -> bool {
    !device.is_empty()
        && serde_json::from_slice::<serde_json::Value>(route)
            .is_ok_and(|rows| rows[0]["dev"].as_str() == Some(device))
}

pub(super) fn join(uuid: &str) -> io::Result<()> {
    if !valid_uuid(uuid) {
        return Err(Error::other(
            "Supply the UUID of a saved Wi-Fi profile from nmcli connection show.",
        ));
    }
    let kind = network_manager(&["-g", "connection.type", "connection", "show", "uuid", uuid])?;
    if kind != "802-11-wireless" {
        return Err(Error::other("Select a Wi-Fi profile."));
    }
    let mode = network_manager(&[
        "-g",
        "802-11-wireless.mode",
        "connection",
        "show",
        "uuid",
        uuid,
    ])?;
    if !matches!(mode.as_str(), "" | "infrastructure") {
        return Err(Error::other("Select a Wi-Fi client profile."));
    }
    network_manager(&["connection", "up", "uuid", uuid])?;
    let device = network_manager(&[
        "-g",
        "GENERAL.DEVICES",
        "connection",
        "show",
        "--active",
        "uuid",
        uuid,
    ])?;
    if device.is_empty() || device == "--" {
        return Err(Error::other("No active hotspot interface was observed."));
    }
    println!("Saved Wi-Fi profile active.");
    // Query the kernel routing table without sending a probe to the internet.
    let via_hotspot = Command::new("ip")
        .args(["-j", "-4", "route", "get", "1.1.1.1"])
        .output()
        .is_ok_and(|result| result.status.success() && route_matches(&result.stdout, &device));
    if via_hotspot {
        println!(
            "The IPv4 route to 1.1.1.1 uses this Wi-Fi connection. Internet access is unverified."
        );
    } else {
        println!(
            "No IPv4 route through this hotspot was confirmed. Internet access is unverified."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_profile_identity_and_matching_route() {
        assert!(valid_uuid("12345678-aaaa-bbbb-cccc-123456789012"));
        assert!(!valid_uuid("--ask"));
        assert!(!valid_uuid("12345678-aaaa-bbbb-cccc-12345678901g"));
        let route = br#"[{"dev":"wlan0"}]"#;
        assert!(route_matches(route, "wlan0"));
        assert!(!route_matches(route, "eth0"));
        assert!(!route_matches(b"[]", "wlan0"));
    }
}
