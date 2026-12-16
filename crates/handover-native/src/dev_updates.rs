//! Explicit Dev update pulls reuse paired TLS and the ordinary bounded file transfer.
use crate::{NativeBackend, protocol::Message};
use serde::Deserialize;
use std::io::Read;

#[derive(Deserialize)]
struct Build {
    version_code: u32,
    commit: String,
    built_at: String,
}
impl Build {
    fn valid(&self) -> bool {
        self.version_code > 0
            && self.version_code <= i32::MAX as u32
            && self.commit.len() <= 64
            && !self.commit.is_empty()
            && self
                .commit
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && self.built_at.len() <= 32
            && self.built_at.is_ascii()
    }
}
impl NativeBackend {
    pub(crate) fn dev_update(&self, peer: &str, request_id: String, installed: u32) {
        if !handover_core::channel::is_dev() {
            return;
        }
        let build = std::env::var_os("HANDOVER_DEV_BUILD_DIR").and_then(|directory| {
            // Resolve once: a concurrent build may atomically replace the current symlink.
            let directory = std::fs::canonicalize(directory).ok()?;
            let mut raw = Vec::new();
            std::fs::File::open(directory.join("build.json"))
                .ok()?
                .take(4097)
                .read_to_end(&mut raw)
                .ok()?;
            if raw.len() > 4096 {
                return None;
            }
            let build: Build = serde_json::from_slice(&raw).ok()?;
            build.valid().then_some((directory, build))
        });
        let (status, version_code, commit, built_at) = match build {
            Some((directory, build)) => {
                let status = if build.version_code <= installed {
                    "current"
                } else if self
                    .share_file(peer, directory.join("handover-dev.apk"))
                    .is_ok()
                {
                    "queued"
                } else {
                    "unavailable"
                };
                (status, build.version_code, build.commit, build.built_at)
            }
            None => ("unavailable", 0, String::new(), String::new()),
        };
        // Acknowledge the accepted request before the bulk APK transfer. A slow
        // download must not look like an unanswered build check on the phone.
        let reply = Message::DevUpdateResult {
            protocol: crate::WIRE_VERSION,
            request_id,
            status: status.into(),
            version_code,
            commit,
            built_at,
        };
        let mut inner = self.lock_inner();
        if inner.active.contains_key(peer) {
            let queue = inner.outbox.entry(peer.to_owned()).or_default();
            if queue.len() < crate::limits::MAX_OUTBOX_PER_PEER {
                queue.insert(0, reply);
                inner.wake_peer(peer);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_build_identity_without_accepting_unbounded_metadata() {
        let mut build = Build {
            version_code: 123,
            commit: "abc123-dirty".into(),
            built_at: "2026-11-22T00:00:00Z".into(),
        };
        assert!(build.valid());
        build.commit = "../other".into();
        assert!(!build.valid());
        build.commit = "abc123".into();
        build.version_code = u32::MAX;
        assert!(!build.valid());
    }
}
