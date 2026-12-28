//! Pure-`std` threaded TCP and UNIX domain socket transports ([`TcpConnection`] and
//! [`UnixConnection`]) with optional auto-reconnect and clean `Shutdown::Both` teardown.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::error::{ApxError, ErrorCode, Result};
use crate::transport::{ReconnectConfig, Transport, TransportEvent, TransportEventHandler};

/// Default socket connect timeout (`5` seconds).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

const RECV_BUF_SIZE: usize = 4096;

trait SocketStream: Read + Write + Send + 'static {
    fn try_clone_stream(&self) -> io::Result<Self>
    where
        Self: Sized;
    fn shutdown_both(&self);
}

impl SocketStream for TcpStream {
    fn try_clone_stream(&self) -> io::Result<Self> {
        self.try_clone()
    }

    fn shutdown_both(&self) {
        let _ = self.shutdown(Shutdown::Both);
    }
}

#[cfg(unix)]
impl SocketStream for UnixStream {
    fn try_clone_stream(&self) -> io::Result<Self> {
        self.try_clone()
    }

    fn shutdown_both(&self) {
        let _ = self.shutdown(Shutdown::Both);
    }
}

trait StreamDialer: Send + Sync + 'static {
    type Stream: SocketStream;
    fn dial(&self) -> io::Result<Self::Stream>;
}

struct SharedState<S: SocketStream> {
    connected: bool,
    closed: bool,
    tx: Option<Sender<Vec<u8>>>,
    active_stream: Option<S>,
    handler: Option<TransportEventHandler>,
}

struct SocketTransportInner<D: StreamDialer> {
    dialer: D,
    reconnect: ReconnectConfig,
    state: Mutex<SharedState<D::Stream>>,
    stop_cond: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl<D: StreamDialer> SocketTransportInner<D> {
    fn new(dialer: D, reconnect: ReconnectConfig) -> Self {
        Self {
            dialer,
            reconnect,
            state: Mutex::new(SharedState {
                connected: false,
                closed: false,
                tx: None,
                active_stream: None,
                handler: None,
            }),
            stop_cond: Condvar::new(),
            worker: Mutex::new(None),
        }
    }

    fn set_event_handler(&self, handler: Option<TransportEventHandler>) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.handler = handler;
    }

    fn is_connected(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.connected && !st.closed
    }

    fn send(&self, data: Vec<u8>) -> Result<()> {
        let tx = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if !st.connected || st.closed {
                return Err(ApxError::Code(ErrorCode::NotConnected));
            }
            st.tx.clone()
        };
        match tx {
            Some(sender) => sender
                .send(data)
                .map_err(|_| ApxError::Code(ErrorCode::Transmit)),
            None => Err(ApxError::Code(ErrorCode::NotConnected)),
        }
    }

    fn start(self: &Arc<Self>) -> Result<()> {
        let initial_stream = self.dialer.dial()?;
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.closed = false;
        }

        let inner = Arc::clone(self);
        let handle = thread::Builder::new()
            .name("apx-socket-io".into())
            .spawn(move || inner.run_io_loop(initial_stream))
            .map_err(|_| ApxError::Code(ErrorCode::ThreadCreate))?;

        let mut worker = self.worker.lock().unwrap_or_else(|p| p.into_inner());
        *worker = Some(handle);
        Ok(())
    }

    fn close(&self) {
        let stream_to_shutdown = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.closed = true;
            st.connected = false;
            st.tx = None;
            st.handler = None;
            st.active_stream.take()
        };
        if let Some(stream) = stream_to_shutdown {
            stream.shutdown_both();
        }
        self.stop_cond.notify_all();

        let handle = {
            let mut worker = self.worker.lock().unwrap_or_else(|p| p.into_inner());
            worker.take()
        };
        if let Some(h) = handle
            && h.thread().id() != thread::current().id()
        {
            let _ = h.join();
        }
    }

    fn run_io_loop(&self, mut current_stream: D::Stream) {
        loop {
            self.run_single_session(current_stream);

            // Check if closed or auto-reconnect disabled
            {
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if st.closed || !self.reconnect.enabled {
                    break;
                }
            }

            // Reconnect loop with optional exponential backoff
            let mut attempt: u32 = 0;
            let mut delay = self.reconnect.interval;

            let next_stream = loop {
                if let Some(max_attempts) = self.reconnect.max_attempts
                    && attempt >= max_attempts
                {
                    return;
                }

                if self.wait_for_reconnect_delay(delay) {
                    return;
                }
                attempt = attempt.saturating_add(1);

                match self.dialer.dial() {
                    Ok(stream) => break stream,
                    Err(_) => {
                        if let Some(max_delay) = self.reconnect.max_delay {
                            delay = delay.saturating_mul(2).min(max_delay);
                        }
                    }
                }
            };

            current_stream = next_stream;
        }
    }

    fn wait_for_reconnect_delay(&self, delay: Duration) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.closed {
            return true;
        }
        if delay.is_zero() {
            return false;
        }
        let (guard, _) = self
            .stop_cond
            .wait_timeout_while(st, delay, |s| !s.closed)
            .unwrap_or_else(|p| p.into_inner());
        st = guard;
        st.closed
    }

    fn run_single_session(&self, mut reader_stream: D::Stream) {
        let Ok(mut writer_stream) = reader_stream.try_clone_stream() else {
            return;
        };
        let Ok(control_clone) = reader_stream.try_clone_stream() else {
            return;
        };

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let writer_handle = thread::Builder::new()
            .name("apx-socket-tx".into())
            .spawn(move || {
                while let Ok(chunk) = rx.recv() {
                    if writer_stream.write_all(&chunk).is_err() {
                        writer_stream.shutdown_both();
                        break;
                    }
                }
            });
        let Ok(writer_handle) = writer_handle else {
            return;
        };

        // Install sender & mark connected BEFORE emitting Connected so greeting writes succeed immediately.
        let connect_handler = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.closed {
                drop(tx);
                control_clone.shutdown_both();
                let _ = writer_handle.join();
                return;
            }
            st.tx = Some(tx);
            st.active_stream = Some(control_clone);
            st.connected = true;
            st.handler.clone()
        };

        if let Some(cb) = connect_handler {
            cb(TransportEvent::Connected);
        }

        let mut buf = [0u8; RECV_BUF_SIZE];
        loop {
            match reader_stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let handler = {
                        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                        if st.closed {
                            break;
                        }
                        st.handler.clone()
                    };
                    if let Some(cb) = handler {
                        cb(TransportEvent::Data(buf[..n].to_vec()));
                    }
                }
            }
        }

        // Tear down session cleanly
        let (was_closed, disconnect_handler, stream) = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.connected = false;
            st.tx = None;
            (st.closed, st.handler.clone(), st.active_stream.take())
        };
        if let Some(s) = stream {
            s.shutdown_both();
        }
        let _ = writer_handle.join();

        if !was_closed && let Some(cb) = disconnect_handler {
            cb(TransportEvent::Disconnected);
        }
    }
}

struct TcpDialer {
    host: String,
    port: u16,
    connect_timeout: Duration,
    tcp_nodelay: bool,
}

impl StreamDialer for TcpDialer {
    type Stream = TcpStream;

    fn dial(&self) -> io::Result<TcpStream> {
        let addrs: Vec<_> = (self.host.as_str(), self.port).to_socket_addrs()?.collect();
        let mut last_err = io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!(
                "no socket addresses resolved for {}:{}",
                self.host, self.port
            ),
        );
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, self.connect_timeout) {
                Ok(stream) => {
                    let _ = stream.set_nodelay(self.tcp_nodelay);
                    return Ok(stream);
                }
                Err(err) => last_err = err,
            }
        }
        Err(last_err)
    }
}

/// Pure-`std` TCP/IP [`Transport`] with dedicated reader/writer threads and optional auto-reconnect.
pub struct TcpConnection {
    inner: Arc<SocketTransportInner<TcpDialer>>,
}

impl std::fmt::Debug for TcpConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TcpConnection")
            .field("host", &self.inner.dialer.host)
            .field("port", &self.inner.dialer.port)
            .field("connected", &self.is_connected())
            .finish()
    }
}

impl TcpConnection {
    /// Creates a new [`TcpConnection`] targeting `host:port`.
    pub fn new(
        host: impl Into<String>,
        port: u16,
        connect_timeout: Duration,
        tcp_nodelay: bool,
        reconnect: ReconnectConfig,
    ) -> Self {
        let dialer = TcpDialer {
            host: host.into(),
            port,
            connect_timeout,
            tcp_nodelay,
        };
        Self {
            inner: Arc::new(SocketTransportInner::new(dialer, reconnect)),
        }
    }
}

impl Transport for TcpConnection {
    fn set_event_handler(&self, handler: Option<TransportEventHandler>) {
        self.inner.set_event_handler(handler);
    }

    fn start(&self) -> Result<()> {
        self.inner.start()
    }

    fn send(&self, data: Vec<u8>) -> Result<()> {
        self.inner.send(data)
    }

    fn close(&self) {
        self.inner.close();
    }

    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    fn auto_reconnect(&self) -> bool {
        self.inner.reconnect.enabled
    }
}

impl Drop for TcpConnection {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(unix)]
struct UnixDialer {
    path: PathBuf,
}

#[cfg(unix)]
impl StreamDialer for UnixDialer {
    type Stream = UnixStream;

    fn dial(&self) -> io::Result<UnixStream> {
        UnixStream::connect(&self.path)
    }
}

/// Pure-`std` POSIX UNIX domain socket [`Transport`] with optional auto-reconnect.
#[cfg(unix)]
pub struct UnixConnection {
    inner: Arc<SocketTransportInner<UnixDialer>>,
}

#[cfg(unix)]
impl std::fmt::Debug for UnixConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnixConnection")
            .field("path", &self.inner.dialer.path)
            .field("connected", &self.is_connected())
            .finish()
    }
}

#[cfg(unix)]
impl UnixConnection {
    /// Creates a new [`UnixConnection`] targeting `socket_path`.
    pub fn new(socket_path: impl AsRef<Path>, reconnect: ReconnectConfig) -> Self {
        let dialer = UnixDialer {
            path: socket_path.as_ref().to_path_buf(),
        };
        Self {
            inner: Arc::new(SocketTransportInner::new(dialer, reconnect)),
        }
    }
}

#[cfg(unix)]
impl Transport for UnixConnection {
    fn set_event_handler(&self, handler: Option<TransportEventHandler>) {
        self.inner.set_event_handler(handler);
    }

    fn start(&self) -> Result<()> {
        self.inner.start()
    }

    fn send(&self, data: Vec<u8>) -> Result<()> {
        self.inner.send(data)
    }

    fn close(&self) {
        self.inner.close();
    }

    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    fn auto_reconnect(&self) -> bool {
        self.inner.reconnect.enabled
    }
}

#[cfg(unix)]
impl Drop for UnixConnection {
    fn drop(&mut self) {
        self.close();
    }
}
