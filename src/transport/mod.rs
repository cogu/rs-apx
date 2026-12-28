//! Transport abstraction ([`Transport`]), in-memory [`TestConnection`], and
//! `std`-based TCP / UNIX domain socket connections.

pub mod socket;
pub mod test_connection;

use std::sync::Arc;
use std::time::Duration;

use crate::error::Result;

#[cfg(unix)]
pub use socket::UnixConnection;
pub use socket::{DEFAULT_CONNECT_TIMEOUT, TcpConnection};
pub use test_connection::TestConnection;

/// Events delivered from a [`Transport`] to its registered event handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportEvent {
    /// Physical connection established (initial connect or reconnect).
    Connected,
    /// Raw incoming bytes read from the stream.
    Data(Vec<u8>),
    /// Connection dropped unexpectedly.
    Disconnected,
}

/// Thread-safe callback invoked by a [`Transport`] on lifecycle and data events.
pub type TransportEventHandler = Arc<dyn Fn(TransportEvent) + Send + Sync>;

/// Automatic reconnection settings for socket transports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectConfig {
    /// Whether automatic reconnection is enabled after unexpected disconnects.
    pub enabled: bool,
    /// Initial wait duration before retrying.
    pub interval: Duration,
    /// Optional upper bound for exponential backoff (`None` keeps constant `interval`).
    pub max_delay: Option<Duration>,
    /// Optional maximum number of reconnect attempts (`None` retries indefinitely).
    pub max_attempts: Option<u32>,
}

impl Default for ReconnectConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval: Duration::from_secs(1),
            max_delay: None,
            max_attempts: None,
        }
    }
}

impl ReconnectConfig {
    /// Returns a config with auto-reconnect disabled.
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            interval: Duration::from_secs(1),
            max_delay: None,
            max_attempts: None,
        }
    }

    /// Returns a config with auto-reconnect enabled using a fixed `interval`.
    pub const fn enabled(interval: Duration) -> Self {
        Self {
            enabled: true,
            interval,
            max_delay: None,
            max_attempts: None,
        }
    }

    /// Configures exponential backoff up to `max_delay`.
    pub const fn with_max_delay(mut self, max_delay: Duration) -> Self {
        self.max_delay = Some(max_delay);
        self
    }

    /// Limits the number of reconnect attempts before giving up.
    pub const fn with_max_attempts(mut self, max_attempts: u32) -> Self {
        self.max_attempts = Some(max_attempts);
        self
    }
}

/// Abstract point-to-point byte-stream transport consumed by [`crate::Client`].
pub trait Transport: Send + Sync {
    /// Registers or clears the callback receiving [`TransportEvent`]s.
    fn set_event_handler(&self, handler: Option<TransportEventHandler>);

    /// Opens the underlying connection and starts I/O processing.
    fn start(&self) -> Result<()>;

    /// Queues raw framed bytes for transmission to the remote peer.
    fn send(&self, data: Vec<u8>) -> Result<()>;

    /// Closes the transport and stops any background I/O threads cleanly.
    fn close(&self);

    /// Returns `true` if the underlying transport is currently connected.
    fn is_connected(&self) -> bool;

    /// Returns `true` if the transport is configured to automatically reconnect.
    fn auto_reconnect(&self) -> bool {
        false
    }
}
