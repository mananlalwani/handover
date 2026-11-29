use thiserror::Error;

#[derive(Debug, Error)]
pub enum NativeCommandError {
    #[error("screen viewing needs a compatible phone app, GStreamer tools, and a desktop session")]
    RemoteDesktopUnavailable,
    #[error("device does not support requested downloads; update the phone app")]
    Unsupported,
    #[error("invalid shared file path")]
    InvalidResource,
    #[error("native device is disconnected")]
    Offline,
    #[error("native command queue is full")]
    QueueFull,
}

#[derive(Debug, Error)]
pub enum NativeError {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("TLS: {0}")]
    Tls(#[from] openssl::error::ErrorStack),
    #[error("invalid JSON at line {line}, column {column}")]
    Json { line: usize, column: usize },
    #[error("invalid peer frame")]
    InvalidFrame,
    #[error("received-share quota exceeded")]
    QuotaExceeded,
    #[error("unknown pending peer or comparison code")]
    UnknownPending,
    #[error("device names must have at most 80 characters and no control characters")]
    InvalidDeviceName,
    #[error("unknown paired device")]
    UnknownPeer,
    #[error("discovery: {0}")]
    Discovery(String),
}

impl From<serde_json::Error> for NativeError {
    fn from(error: serde_json::Error) -> Self {
        // Serde error strings can include the rejected wire value.
        Self::Json {
            line: error.line(),
            column: error.column(),
        }
    }
}
