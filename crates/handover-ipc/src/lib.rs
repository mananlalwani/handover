//! Versioned newline-delimited JSON protocol shared by `handoverd` and clients.

mod client;
mod protocol;

pub use client::{Client, Subscription, SubscriptionReader, wait_reconnect_rejecting};
pub use protocol::{
    ClipboardHistoryEntry, ErrorCode, IpcError, JsonPositionError, MAX_LINE_BYTES,
    MAX_SNAPSHOT_BYTES, MAX_SNAPSHOT_CHUNKS, Method, NativePairingInfo, NativePeer,
    NativePendingPeer, PREFERRED_LINE_BYTES, PROTOCOL_VERSION, Request, ServerMessage,
    ServerPayload, read_json_line, runtime_directory, socket_path, write_json_line,
};

#[cfg(test)]
use client::unexpected;
#[cfg(test)]
use handover_core::{
    ConversationId, Device, DeviceEvent, DeviceId, MediaCommand, MediaEvent, MediaSession,
    MediaSessionId, MessagingAccountId, MessagingEvent, Notification, NotificationEvent,
    NotificationId, OutgoingOperation, ReceivedShare, TypingState,
};
#[cfg(test)]
use tokio::io::{AsyncWriteExt, BufReader};
#[cfg(test)]
use tokio::net::UnixStream;
#[cfg(test)]
use tokio::net::unix::OwnedWriteHalf;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod snapshot_tests;

#[cfg(test)]
mod hardening_tests;
