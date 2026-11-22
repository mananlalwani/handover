use mdns_sd::{ServiceDaemon, ServiceInfo};

use crate::errors::NativeError;

/// Registers the `_handover._tcp.local.` advertisement for a bound port and
/// returns the daemon handle, which keeps the record alive while it is held.
pub(crate) fn advertise(port: u16, id: &str) -> Result<ServiceDaemon, NativeError> {
    let mdns = ServiceDaemon::new().map_err(|e| NativeError::Discovery(e.to_string()))?;
    // The TCP listener binds IPv4, so discovery must not advertise IPv6.
    mdns.disable_interface(mdns_sd::IfKind::IPv6)
        .map_err(|e| NativeError::Discovery(e.to_string()))?;
    mdns.register(discovery_service(port, id)?)
        .map_err(|e| NativeError::Discovery(e.to_string()))?;
    Ok(mdns)
}

/// Builds the DNS-SD record advertised by [`NativeBackend::run`]. Discovery
/// addresses and TXT values are untrusted hints; trust comes from the TLS
/// certificate fingerprint pinned at pairing time.
pub(crate) fn discovery_service(port: u16, id: &str) -> Result<ServiceInfo, NativeError> {
    let name = format!("Handover-{}", &id[..12]);
    let mut hostname = [0u8; 256];
    // SAFETY: the buffer is writable for the supplied length. Termination is bounded below.
    let display_name =
        if unsafe { libc::gethostname(hostname.as_mut_ptr().cast(), hostname.len()) } == 0 {
            String::from_utf8_lossy(&hostname)
                .split('\0')
                .next()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(100)
                .collect::<String>()
        } else {
            String::new()
        };
    let display_name = if display_name.trim().is_empty() {
        "Linux computer"
    } else {
        &display_name
    };
    Ok(ServiceInfo::new(
        if handover_core::channel::is_dev() {
            "_handover-dev._tcp.local."
        } else {
            "_handover._tcp.local."
        },
        &name,
        &format!("{}.local.", name.to_lowercase()),
        "",
        port,
        &[("v", "1"), ("identity", id), ("name", display_name)][..],
    )
    .map_err(|e| NativeError::Discovery(e.to_string()))?
    .enable_addr_auto())
}
