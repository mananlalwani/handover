use crate::state::StateStore;
use handover_core::{
    DeviceId, FileDownloadState, SharedResource, StateEvent, TransferActivity,
    TransferActivityEvent,
};
use std::{
    collections::VecDeque,
    sync::{Arc, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

use tokio::sync::broadcast;

const PAGE_TTL_MS: u64 = 15 * 60 * 1000;
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn page(event: &TransferActivityEvent) -> Option<(&DeviceId, &str, &str, &str)> {
    if let TransferActivityEvent::Received { share } = event
        && let SharedResource::Page {
            id, url, origin, ..
        } = &share.resource
    {
        Some((&share.device_id, id, url, origin))
    } else {
        None
    }
}
fn live(entry: &TransferActivity, now: u64) -> bool {
    page(&entry.event).is_none()
        || now
            .checked_sub(entry.observed_at_ms)
            .is_some_and(|age| age < PAGE_TTL_MS)
}

pub(crate) fn page_action(
    state: &RwLock<StateStore>,
    events: &broadcast::Sender<StateEvent>,
    id: &str,
    open: bool,
) -> bool {
    let Some(url) = state
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .transfer_activity
        .take_page(id)
    else {
        return false;
    };
    let _ = events.send(StateEvent::PagesChanged);
    if open {
        let Ok(mut child) = tokio::process::Command::new("xdg-open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return false;
        };
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
    }
    true
}

pub(crate) async fn expire_pages(
    state: Arc<RwLock<StateStore>>,
    events: broadcast::Sender<StateEvent>,
) {
    let mut rx = events.subscribe();
    loop {
        let delay = {
            let mut store = state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entries = &mut store.transfer_activity.entries;
            let before = entries.len();
            let now = now_ms();
            entries.retain(|e| live(e, now));
            if entries.len() != before {
                let _ = events.send(StateEvent::PagesChanged);
            }
            entries
                .iter()
                .filter(|e| page(&e.event).is_some())
                .map(|e| PAGE_TTL_MS - (now - e.observed_at_ms))
                .min()
        };
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(delay.unwrap_or_default())), if delay.is_some() => {},
            _ = async {
                // Battery, media and progress events do not change page deadlines.
                loop {
                    match rx.recv().await {
                        Ok(StateEvent::ShareReceived(share)) if matches!(share.resource, SharedResource::Page { .. }) => break,
                        Ok(StateEvent::PagesChanged) | Err(_) => break,
                        _ => {}
                    }
                }
            } => {}
        }
    }
}

#[derive(Default)]
pub(crate) struct ActivityLog {
    sequence: u64,
    entries: VecDeque<TransferActivity>,
}

impl ActivityLog {
    pub(crate) fn snapshot(&self) -> Vec<TransferActivity> {
        let now = now_ms();
        self.entries
            .iter()
            .filter(|e| live(e, now))
            .cloned()
            .collect()
    }
    pub(crate) fn latest_page(&self) -> Option<(String, String)> {
        let now = now_ms();
        self.entries
            .iter()
            .filter(|e| live(e, now))
            .find_map(|e| page(&e.event).map(|(_, id, _, origin)| (id.into(), origin.into())))
    }
    fn take_page(&mut self, id: &str) -> Option<String> {
        let now = now_ms();
        let index = self
            .entries
            .iter()
            .position(|e| live(e, now) && page(&e.event).is_some_and(|(_, key, _, _)| key == id))?;
        let entry = self.entries.remove(index)?;
        Some(page(&entry.event)?.2.to_owned())
    }
    pub(crate) fn remove_device(&mut self, device: &DeviceId) {
        self.entries
            .retain(|entry| device_id(&entry.event) != device);
    }
    pub(crate) fn record(&mut self, event: TransferActivityEvent) -> bool {
        if let Some((device, ..)) = page(&event) {
            self.entries
                .retain(|e| !page(&e.event).is_some_and(|(other, ..)| other == device));
        }
        if let TransferActivityEvent::Download { download } = &event {
            let key = (&download.device_id, download.transfer_id.as_str());
            if let Some(old) = self
                .entries
                .iter()
                .find(|old| download_key(&old.event) == Some(key))
            {
                if old.event == event {
                    return false;
                }
                if let TransferActivityEvent::Download { download: previous } = &old.event {
                    if download.revision < previous.revision {
                        return false;
                    }
                    if previous.state.is_terminal() {
                        return false;
                    }
                    if download.revision == previous.revision
                        && matches!(previous.state, FileDownloadState::Receiving)
                        && matches!(download.state, FileDownloadState::Queued)
                    {
                        return false;
                    }
                }
            }
            self.entries
                .retain(|old| download_key(&old.event) != Some(key));
        }
        if let Some((device, id)) = outgoing(&event) {
            if matches!(event, TransferActivityEvent::Progress { .. })
                && self.entries.iter().any(|old| {
                    matches!(old.event, TransferActivityEvent::Result { .. })
                        && outgoing(&old.event) == Some((device, id))
                })
            {
                return false;
            }
            self.entries
                .retain(|old| outgoing(&old.event) != Some((device, id)));
        }
        let Some(sequence) = self.sequence.checked_add(1) else {
            return false;
        };
        self.sequence = sequence;
        self.entries.push_front(TransferActivity {
            sequence,
            observed_at_ms: now_ms(),
            event,
        });
        while self.entries.len() > 128 {
            let removable = self.entries.iter().rposition(|entry| match &entry.event {
                TransferActivityEvent::Download { download } => download.state.is_terminal(),
                _ => true,
            });
            if let Some(index) = removable {
                self.entries.remove(index);
            } else {
                self.entries.pop_back();
            }
        }
        true
    }
}
fn device_id(event: &TransferActivityEvent) -> &DeviceId {
    match event {
        TransferActivityEvent::Received { share } => &share.device_id,
        TransferActivityEvent::Progress { progress } => &progress.device_id,
        TransferActivityEvent::Result { result } => &result.device_id,
        TransferActivityEvent::Download { download } => &download.device_id,
    }
}
fn outgoing(event: &TransferActivityEvent) -> Option<(&DeviceId, &str)> {
    match event {
        TransferActivityEvent::Received { .. } => None,
        TransferActivityEvent::Progress { progress } => {
            Some((&progress.device_id, &progress.transfer_id))
        }
        TransferActivityEvent::Result { result } => Some((&result.device_id, &result.transfer_id)),
        TransferActivityEvent::Download { .. } => None,
    }
}
fn download_key(event: &TransferActivityEvent) -> Option<(&DeviceId, &str)> {
    match event {
        TransferActivityEvent::Download { download } => {
            Some((&download.device_id, &download.transfer_id))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handover_core::{FileDownload, FileDownloadState, ShareProgress, ShareResult, ShareStatus};

    #[test]
    fn pages_replace_per_device_expire_and_require_the_current_key() {
        let mut log = ActivityLog::default();
        let make = |peer: &str, key: &str| TransferActivityEvent::Received {
            share: handover_core::ReceivedShare {
                device_id: DeviceId::new(peer),
                resource: SharedResource::Page {
                    id: key.into(),
                    title: "Title".into(),
                    origin: "https://example.org".into(),
                    url: "https://example.org/#here".into(),
                },
            },
        };
        log.record(make("a", "old"));
        log.record(make("b", "second"));
        log.record(make("a", "new"));
        assert_eq!(log.snapshot().len(), 2);
        assert!(log.take_page("old").is_none());
        assert_eq!(
            log.take_page("new").as_deref(),
            Some("https://example.org/#here")
        );
        assert!(log.take_page("new").is_none());
        log.entries[0].observed_at_ms -= PAGE_TTL_MS;
        assert!(log.snapshot().is_empty());
        assert!(log.take_page("second").is_none());
        log.record(make("a", "latest"));
        log.remove_device(&DeviceId::new("a"));
        assert!(log.latest_page().is_none());
    }

    #[test]
    fn file_download_status_coalesces_and_never_regresses() {
        let mut log = ActivityLog::default();
        let device_id = DeviceId::new("native:phone");
        let make = |state| TransferActivityEvent::Download {
            download: FileDownload {
                device_id: device_id.clone(),
                transfer_id: "download-1".into(),
                source_path: "DCIM/photo.jpg".into(),
                revision: 0,
                kind: handover_core::FileDownloadKind::File,
                progress: Default::default(),
                controls: Default::default(),
                state,
            },
        };
        log.record(make(FileDownloadState::Queued));
        log.record(make(FileDownloadState::Receiving));
        log.record(make(FileDownloadState::Queued));
        assert!(
            matches!(&log.snapshot()[0].event, TransferActivityEvent::Download { download } if matches!(download.state, FileDownloadState::Receiving))
        );
        log.record(make(FileDownloadState::Completed {
            path: "/home/user/Downloads/photo.jpg".into(),
        }));
        log.record(make(FileDownloadState::Receiving));
        assert_eq!(log.snapshot().len(), 1);
        assert!(
            matches!(&log.snapshot()[0].event, TransferActivityEvent::Download { download } if matches!(download.state, FileDownloadState::Completed { .. }))
        );
    }
    #[test]
    fn newer_download_revisions_win_over_late_receipts() {
        let mut log = ActivityLog::default();
        let make = |revision, state| TransferActivityEvent::Download {
            download: FileDownload {
                device_id: DeviceId::new("native:phone"),
                transfer_id: "versioned".into(),
                source_path: "photo.jpg".into(),
                revision,
                kind: Default::default(),
                progress: Default::default(),
                controls: Default::default(),
                state,
            },
        };
        assert!(log.record(make(3, FileDownloadState::Receiving)));
        assert!(!log.record(make(1, FileDownloadState::Queued)));
        assert!(log.record(make(
            4,
            FileDownloadState::Paused {
                reason: handover_core::FileDownloadFailure::Disconnected
            }
        )));
        assert!(!log.record(make(
            2,
            FileDownloadState::Preparing {
                processed_bytes: 0,
                total_bytes: None
            }
        )));
        assert!(log.record(make(5, FileDownloadState::Queued)));
        assert_eq!(log.snapshot().len(), 1);
        assert!(
            matches!(&log.snapshot()[0].event, TransferActivityEvent::Download { download } if download.revision == 5)
        );
    }
    #[test]
    fn progress_is_coalesced_terminal_evidence_wins_and_history_is_bounded() {
        let mut log = ActivityLog::default();
        let device = DeviceId::new("fixture");
        let progress = ShareProgress {
            device_id: device.clone(),
            transfer_id: "transfer".into(),
            bytes_sent: 5,
            total_bytes: 10,
        };
        log.record(TransferActivityEvent::Progress {
            progress: progress.clone(),
        });
        log.record(TransferActivityEvent::Result {
            result: ShareResult {
                device_id: device.clone(),
                transfer_id: "transfer".into(),
                status: ShareStatus::Completed,
                reason: None,
            },
        });
        log.record(TransferActivityEvent::Progress { progress });
        assert_eq!(log.snapshot().len(), 1);
        assert!(matches!(
            log.snapshot()[0].event,
            TransferActivityEvent::Result { .. }
        ));
        for n in 0..200 {
            log.record(TransferActivityEvent::Result {
                result: ShareResult {
                    device_id: device.clone(),
                    transfer_id: n.to_string(),
                    status: ShareStatus::Failed,
                    reason: None,
                },
            });
        }
        assert_eq!(log.snapshot().len(), 128);
        log.remove_device(&device);
        assert!(log.snapshot().is_empty());
    }
}
