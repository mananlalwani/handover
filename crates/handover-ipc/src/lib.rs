//! Versioned newline-delimited JSON protocol shared by `handoverd` and clients.

mod client;
mod protocol;

pub use client::{Client, Subscription, SubscriptionReader, wait_reconnect_rejecting};
pub use protocol::{
    CONTACT_PAGE_SIZE, ClipboardHistoryEntry, ErrorCode, IpcError, JsonPositionError,
    MAX_LINE_BYTES, Method, NativePairingInfo, NativePeer, NativePendingPeer, PROTOCOL_VERSION,
    Request, ServerMessage, ServerPayload, read_json_line, runtime_directory, socket_path,
    write_json_line,
};

#[cfg(test)]
use handover_core::{
    ConversationId, Device, DeviceEvent, DeviceId, MediaCommand, MediaEvent, MediaSession,
    MediaSessionId, MessagingAccountId, MessagingEvent, Notification, NotificationEvent,
    NotificationId, OutgoingOperation, ReceivedShare, TypingState,
};
#[cfg(test)]
use tokio::io::BufReader;

#[cfg(test)]
mod tests;
