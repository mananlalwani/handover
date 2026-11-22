//! Public connection hints for local QR onboarding; these never grant trust.
use crate::NativeBackend;
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddrV4};

impl NativeBackend {
    pub fn pairing_endpoints(&self) -> Vec<String> {
        let Some(port) = self.inner.lock().unwrap().listen_port else {
            return Vec::new();
        };
        let mut head = std::ptr::null_mut();
        // SAFETY: getifaddrs initializes a list owned until freeifaddrs below.
        if unsafe { libc::getifaddrs(&mut head) } != 0 {
            return Vec::new();
        }
        struct Addresses(*mut libc::ifaddrs);
        impl Drop for Addresses {
            fn drop(&mut self) {
                unsafe { libc::freeifaddrs(self.0) };
            }
        }
        let _owned = Addresses(head);
        let mut addresses = BTreeSet::new();
        let mut item = head;
        // SAFETY: list and socket addresses remain valid while _owned is alive.
        unsafe {
            while let Some(interface) = item.as_ref() {
                item = interface.ifa_next;
                if interface.ifa_name.is_null()
                    || interface.ifa_addr.is_null()
                    || (*interface.ifa_addr).sa_family != libc::AF_INET as u16
                    || interface.ifa_flags & libc::IFF_UP as u32 == 0
                {
                    continue;
                }
                let name = std::ffi::CStr::from_ptr(interface.ifa_name).to_string_lossy();
                if ["lo", "docker", "br-", "veth", "virbr"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
                {
                    continue;
                }
                let address = &*interface.ifa_addr.cast::<libc::sockaddr_in>();
                let ip = Ipv4Addr::from(address.sin_addr.s_addr.to_ne_bytes());
                if ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_link_local()
                    || ip.is_multicast()
                    || ip.is_broadcast()
                {
                    continue;
                }
                addresses.insert(SocketAddrV4::new(ip, port).to_string());
            }
        }
        addresses.into_iter().take(8).collect()
    }
}
