//! High-level thread-safe APX [`Client`] and cloneable [`ClientHandle`] with O(1)
//! port-ID callback dispatch and automatic teardown on [`Drop`].

use std::collections::HashMap;
#[cfg(unix)]
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::PortType;
use crate::error::{ApxError, ErrorCode, Result};
use crate::model::Node;
use crate::numheader::NumHeaderFormat;
use crate::remotefile::{FileManager, FileManagerEvent};
use crate::runtime::{NodeEvent, NodeManager};
#[cfg(unix)]
use crate::transport::UnixConnection;
use crate::transport::{
    DEFAULT_CONNECT_TIMEOUT, ReconnectConfig, TcpConnection, Transport, TransportEvent,
};
use crate::value::{FromApxValue, ToApxValue, Value};

type PortValueCb = Arc<dyn Fn(&Value) + Send + Sync>;
type PortCountCb = Arc<dyn Fn(u16) + Send + Sync>;
type AnyDataCb = Arc<dyn Fn(&str, &str, &Value) + Send + Sync>;
type AnyCountCb = Arc<dyn Fn(&str, &str, u16) + Send + Sync>;
type ConnectedCb = Arc<dyn Fn(u32) + Send + Sync>;
type DisconnectedCb = Arc<dyn Fn() + Send + Sync>;
type ErrorCb = Arc<dyn Fn(u32, &str) + Send + Sync>;

#[derive(Default)]
struct NodeCallbackTable {
    require_data: Vec<Option<PortValueCb>>,
    require_count: Vec<Option<PortCountCb>>,
    provide_count: Vec<Option<PortCountCb>>,
}

impl NodeCallbackTable {
    fn new(num_require: usize, num_provide: usize) -> Self {
        Self {
            require_data: vec![None; num_require],
            require_count: vec![None; num_require],
            provide_count: vec![None; num_provide],
        }
    }
}

#[derive(Default)]
struct CallbackRegistry {
    per_node: HashMap<String, NodeCallbackTable>,
    on_data: Option<AnyDataCb>,
    on_port_count: Option<AnyCountCb>,
    on_connected: Option<ConnectedCb>,
    on_disconnected: Option<DisconnectedCb>,
    on_error: Option<ErrorCb>,
}

struct ProtocolState {
    file_manager: FileManager,
    node_manager: NodeManager,
    transport: Option<Arc<dyn Transport>>,
    auto_reconnect: bool,
}

struct ClientInner {
    protocol: Mutex<ProtocolState>,
    cond: Condvar,
    callbacks: Mutex<CallbackRegistry>,
}

impl ClientInner {
    fn new(header_format: NumHeaderFormat) -> Self {
        Self {
            protocol: Mutex::new(ProtocolState {
                file_manager: FileManager::new(header_format),
                node_manager: NodeManager::new(),
                transport: None,
                auto_reconnect: false,
            }),
            cond: Condvar::new(),
            callbacks: Mutex::new(CallbackRegistry::default()),
        }
    }

    fn lock_protocol(&self) -> std::sync::MutexGuard<'_, ProtocolState> {
        self.protocol
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_callbacks(&self) -> std::sync::MutexGuard<'_, CallbackRegistry> {
        self.callbacks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn attach_node(&self, node: Node) -> Result<()> {
        let (name, num_req, num_prov, tx_frames, transport) = {
            let mut st = self.lock_protocol();
            let ProtocolState {
                file_manager,
                node_manager,
                transport,
                ..
            } = &mut *st;
            let idx = node_manager.attach_node(node, Some(file_manager))?;
            let inst = &node_manager.nodes()[idx];
            let name = inst.name().to_owned();
            let num_req = inst.require_ports().len();
            let num_prov = inst.provide_ports().len();
            let tx_frames = file_manager.drain_outgoing();
            (name, num_req, num_prov, tx_frames, transport.clone())
        };

        {
            let mut cbs = self.lock_callbacks();
            cbs.per_node
                .insert(name, NodeCallbackTable::new(num_req, num_prov));
        }

        send_frames(transport.as_ref(), tx_frames)?;
        Ok(())
    }

    fn create_node(&self, apx_text: &str) -> Result<()> {
        let node = crate::parser::NodeParser::new().parse_str(apx_text)?;
        self.attach_node(node)
    }

    fn is_connected(&self) -> bool {
        let st = self.lock_protocol();
        st.file_manager.is_connected() && st.transport.as_ref().is_some_and(|t| t.is_connected())
    }

    fn connection_id(&self) -> Option<u32> {
        self.lock_protocol().file_manager.connection_id()
    }

    fn wait_connected(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.lock_protocol();
        loop {
            let connected = st.file_manager.is_connected()
                && st.transport.as_ref().is_some_and(|t| t.is_connected());
            if connected {
                return true;
            }
            if st.transport.is_none() {
                return false;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, result) = self
                .cond
                .wait_timeout(st, remaining)
                .unwrap_or_else(|p| p.into_inner());
            st = guard;
            if result.timed_out() {
                return st.file_manager.is_connected()
                    && st.transport.as_ref().is_some_and(|t| t.is_connected());
            }
        }
    }

    fn resolve_single_node_name(st: &ProtocolState, node_name: Option<&str>) -> Result<String> {
        if let Some(name) = node_name {
            if st.node_manager.find_node(name).is_some() {
                return Ok(name.to_owned());
            }
            return Err(ApxError::protocol(
                ErrorCode::NodeMissing,
                format!("node '{name}' is not attached"),
            ));
        }
        let nodes = st.node_manager.nodes();
        match nodes.len() {
            0 => Err(ApxError::protocol(
                ErrorCode::NodeMissing,
                "no APX node is attached to this client",
            )),
            1 => Ok(nodes[0].name().to_owned()),
            _ => Err(ApxError::protocol(
                ErrorCode::AmbiguousNode,
                "multiple nodes attached; specify node name explicitly",
            )),
        }
    }

    fn read(&self, node_name: Option<&str>, port_name: &str) -> Result<Value> {
        let st = self.lock_protocol();
        let resolved_node = Self::resolve_single_node_name(&st, node_name)?;
        let node = st
            .node_manager
            .find_node(&resolved_node)
            .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
        node.read_port(port_name)
    }

    fn write(&self, node_name: Option<&str>, port_name: &str, value: &Value) -> Result<()> {
        let (tx_frames, transport) = {
            let mut st = self.lock_protocol();
            let resolved_node = Self::resolve_single_node_name(&st, node_name)?;
            let ProtocolState {
                file_manager,
                node_manager,
                transport,
                ..
            } = &mut *st;
            let node = node_manager
                .find_node(&resolved_node)
                .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
            node.write_port(port_name, value, Some(file_manager))?;
            let tx_frames = file_manager.drain_outgoing();
            (tx_frames, transport.clone())
        };
        send_frames(transport.as_ref(), tx_frames)
    }

    fn push_queued(&self, node_name: Option<&str>, port_name: &str, value: &Value) -> Result<()> {
        let (tx_frames, transport) = {
            let mut st = self.lock_protocol();
            let resolved_node = Self::resolve_single_node_name(&st, node_name)?;
            let ProtocolState {
                file_manager,
                node_manager,
                transport,
                ..
            } = &mut *st;
            let node = node_manager
                .find_node(&resolved_node)
                .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
            node.push_queued_port(port_name, value, Some(file_manager))?;
            let tx_frames = file_manager.drain_outgoing();
            (tx_frames, transport.clone())
        };
        send_frames(transport.as_ref(), tx_frames)
    }

    fn clear_queue(&self, node_name: Option<&str>, port_name: &str) -> Result<()> {
        let (tx_frames, transport) = {
            let mut st = self.lock_protocol();
            let resolved_node = Self::resolve_single_node_name(&st, node_name)?;
            let ProtocolState {
                file_manager,
                node_manager,
                transport,
                ..
            } = &mut *st;
            let node = node_manager
                .find_node(&resolved_node)
                .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
            node.clear_queued_port(port_name, Some(file_manager))?;
            let tx_frames = file_manager.drain_outgoing();
            (tx_frames, transport.clone())
        };
        send_frames(transport.as_ref(), tx_frames)
    }

    fn read_queued(&self, node_name: Option<&str>, port_name: &str) -> Result<Vec<Value>> {
        let st = self.lock_protocol();
        let resolved_node = Self::resolve_single_node_name(&st, node_name)?;
        let node = st
            .node_manager
            .find_node(&resolved_node)
            .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
        node.read_queued_port(port_name)
    }

    fn pop_queued(&self, node_name: Option<&str>, port_name: &str) -> Result<Option<Value>> {
        let st = self.lock_protocol();
        let resolved_node = Self::resolve_single_node_name(&st, node_name)?;
        let node = st
            .node_manager
            .find_node(&resolved_node)
            .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
        node.pop_queued_port(port_name)
    }

    fn get_port_count(&self, node_name: Option<&str>, port_name: &str) -> Result<u16> {
        let st = self.lock_protocol();
        let resolved_node = Self::resolve_single_node_name(&st, node_name)?;
        let node = st
            .node_manager
            .find_node(&resolved_node)
            .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
        node.get_port_count(port_name)
    }

    fn wait_for_port(
        &self,
        node_name: Option<&str>,
        port_name: &str,
        timeout: Duration,
    ) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        let mut st = self.lock_protocol();
        let resolved_node = Self::resolve_single_node_name(&st, node_name)?;
        loop {
            let count = st
                .node_manager
                .find_node(&resolved_node)
                .ok_or(ApxError::Code(ErrorCode::NodeMissing))?
                .get_port_count(port_name)?;
            if count > 0 {
                return Ok(true);
            }
            if st.transport.is_none() {
                return Ok(false);
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(false);
            };
            let (guard, result) = self
                .cond
                .wait_timeout(st, remaining)
                .unwrap_or_else(|p| p.into_inner());
            st = guard;
            if result.timed_out() {
                let final_count = st
                    .node_manager
                    .find_node(&resolved_node)
                    .ok_or(ApxError::Code(ErrorCode::NodeMissing))?
                    .get_port_count(port_name)?;
                return Ok(final_count > 0);
            }
        }
    }

    fn handle_transport_event(&self, event: TransportEvent) {
        match event {
            TransportEvent::Connected => self.handle_transport_connected(),
            TransportEvent::Data(bytes) => self.handle_transport_data(&bytes),
            TransportEvent::Disconnected => self.handle_transport_disconnected(),
        }
    }

    fn handle_transport_connected(&self) {
        let (tx_frames, transport, reset_events) = {
            let mut st = self.lock_protocol();
            let ProtocolState {
                file_manager,
                node_manager,
                transport,
                ..
            } = &mut *st;
            let _ = file_manager.start_handshake();
            let reset_events = node_manager.reset_connection_counts();
            let tx_frames = file_manager.drain_outgoing();
            (tx_frames, transport.clone(), reset_events)
        };
        let _ = send_frames(transport.as_ref(), tx_frames);
        self.dispatch_node_events(&reset_events);
    }

    fn handle_transport_data(&self, bytes: &[u8]) {
        let (fm_events, node_events, tx_frames, transport) = {
            let mut st = self.lock_protocol();
            let ProtocolState {
                file_manager,
                node_manager,
                transport,
                ..
            } = &mut *st;
            let fm_events = file_manager.feed(bytes);
            let node_events = node_manager
                .process_file_manager_events(&fm_events, file_manager)
                .unwrap_or_default();
            let tx_frames = file_manager.drain_outgoing();
            (fm_events, node_events, tx_frames, transport.clone())
        };

        // Wake waiters after state updates and BEFORE invoking callbacks.
        self.cond.notify_all();

        // Send all queued replies outside lock.
        let _ = send_frames(transport.as_ref(), tx_frames);

        // Dispatch callbacks completely outside all locks (prevents deadlocks!).
        self.dispatch_file_manager_events(&fm_events);
        self.dispatch_node_events(&node_events);
    }

    fn handle_transport_disconnected(&self) {
        let reset_events = {
            let mut st = self.lock_protocol();
            let ProtocolState {
                file_manager,
                node_manager,
                transport,
                auto_reconnect,
            } = &mut *st;
            let _ = file_manager.reset_session();
            let reset_events = node_manager.reset_connection_counts();
            if !*auto_reconnect {
                *transport = None;
            }
            reset_events
        };

        self.cond.notify_all();
        self.dispatch_node_events(&reset_events);

        let disconnected_cb = self.lock_callbacks().on_disconnected.clone();
        if let Some(cb) = disconnected_cb {
            cb();
        }
    }

    fn dispatch_file_manager_events(&self, events: &[FileManagerEvent]) {
        let (on_connected, on_error) = {
            let cbs = self.lock_callbacks();
            (cbs.on_connected.clone(), cbs.on_error.clone())
        };

        for event in events {
            match event {
                FileManagerEvent::Connected { connection_id } => {
                    if let Some(cb) = &on_connected {
                        cb(*connection_id);
                    }
                }
                FileManagerEvent::Nack {
                    error_code,
                    node_name,
                } => {
                    if let Some(cb) = &on_error {
                        cb(*error_code, node_name);
                    }
                }
                _ => {}
            }
        }
    }

    fn dispatch_node_events(&self, events: &[NodeEvent]) {
        if events.is_empty() {
            return;
        }
        // Snapshot matching Arc callbacks under lock, then drop lock before invoking.
        enum PendingCall {
            PortData {
                per_port: Option<PortValueCb>,
                global: Option<AnyDataCb>,
                node_name: String,
                port_name: String,
                value: Value,
            },
            PortCount {
                per_port: Option<PortCountCb>,
                global: Option<AnyCountCb>,
                node_name: String,
                port_name: String,
                count: u16,
            },
        }

        let pending: Vec<PendingCall> = {
            let cbs = self.lock_callbacks();
            events
                .iter()
                .map(|ev| match ev {
                    NodeEvent::RequirePortData {
                        node_name,
                        port_id,
                        port_name,
                        value,
                    } => {
                        let per_port = cbs
                            .per_node
                            .get(node_name)
                            .and_then(|t| t.require_data.get(*port_id))
                            .and_then(Option::clone);
                        PendingCall::PortData {
                            per_port,
                            global: cbs.on_data.clone(),
                            node_name: node_name.clone(),
                            port_name: port_name.clone(),
                            value: value.clone(),
                        }
                    }
                    NodeEvent::PortCountChanged {
                        node_name,
                        port_type,
                        port_id,
                        port_name,
                        count,
                    } => {
                        let per_port = cbs.per_node.get(node_name).and_then(|t| match port_type {
                            PortType::Require => {
                                t.require_count.get(*port_id).and_then(Option::clone)
                            }
                            PortType::Provide => {
                                t.provide_count.get(*port_id).and_then(Option::clone)
                            }
                        });
                        PendingCall::PortCount {
                            per_port,
                            global: cbs.on_port_count.clone(),
                            node_name: node_name.clone(),
                            port_name: port_name.clone(),
                            count: *count,
                        }
                    }
                })
                .collect()
        };

        for call in pending {
            match call {
                PendingCall::PortData {
                    per_port,
                    global,
                    node_name,
                    port_name,
                    value,
                } => {
                    if let Some(cb) = per_port {
                        cb(&value);
                    }
                    if let Some(cb) = global {
                        cb(&node_name, &port_name, &value);
                    }
                }
                PendingCall::PortCount {
                    per_port,
                    global,
                    node_name,
                    port_name,
                    count,
                } => {
                    if let Some(cb) = per_port {
                        cb(count);
                    }
                    if let Some(cb) = global {
                        cb(&node_name, &port_name, count);
                    }
                }
            }
        }
    }

    fn disconnect(&self) {
        let transport_to_close = {
            let mut st = self.lock_protocol();
            st.auto_reconnect = false;
            let t = st.transport.take();
            let _ = st.file_manager.reset_session();
            let _ = st.node_manager.reset_connection_counts();
            t
        };

        if let Some(transport) = transport_to_close {
            transport.set_event_handler(None);
            transport.close();
        }
        self.cond.notify_all();
    }
}

fn send_frames(transport: Option<&Arc<dyn Transport>>, frames: Vec<Vec<u8>>) -> Result<()> {
    if frames.is_empty() {
        return Ok(());
    }
    let Some(t) = transport else {
        return Ok(());
    };
    for frame in frames {
        t.send(frame)?;
    }
    Ok(())
}

/// Cloneable, thread-safe handle to a [`Client`] suitable for moving into port callbacks
/// or worker threads without owning the client's disconnect-on-drop lifecycle.
#[derive(Clone)]
pub struct ClientHandle {
    inner: Arc<ClientInner>,
}

impl std::fmt::Debug for ClientHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientHandle")
            .field("connected", &self.is_connected())
            .field("connection_id", &self.connection_id())
            .finish()
    }
}

impl ClientHandle {
    /// Returns `true` if connected and the `RMFP/1.1` handshake completed.
    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    /// Returns the server-assigned 32-bit connection ID, if connected.
    pub fn connection_id(&self) -> Option<u32> {
        self.inner.connection_id()
    }

    /// Reads and unpacks a port value from the sole attached node.
    pub fn read(&self, port_name: &str) -> Result<Value> {
        self.inner.read(None, port_name)
    }

    /// Reads and unpacks a port value from a specific named node.
    pub fn read_node(&self, node_name: &str, port_name: &str) -> Result<Value> {
        self.inner.read(Some(node_name), port_name)
    }

    /// Reads a port value and converts it directly into a strongly-typed Rust value.
    pub fn read_as<T>(&self, port_name: &str) -> Result<T>
    where
        T: TryFrom<Value, Error = ApxError>,
    {
        T::try_from(self.read(port_name)?)
    }

    /// Reads a port value and decodes it via [`FromApxValue`] (supports custom user structs).
    pub fn read_typed<T: FromApxValue>(&self, port_name: &str) -> Result<T> {
        let val = self.read(port_name)?;
        T::from_apx_value(&val)
    }

    /// Packs and writes `value` to a provide port on the sole attached node.
    pub fn write(&self, port_name: &str, value: impl Into<Value>) -> Result<()> {
        let val = value.into();
        self.inner.write(None, port_name, &val)
    }

    /// Converts `value` via [`ToApxValue`] and writes it to a provide port on the sole node.
    pub fn write_typed<T: ToApxValue>(&self, port_name: &str, value: &T) -> Result<()> {
        let val = value.to_apx_value();
        self.inner.write(None, port_name, &val)
    }

    /// Appends one element to a queued provide port (`Q[n]`) on the sole attached node.
    pub fn push_queued(&self, port_name: &str, value: impl Into<Value>) -> Result<()> {
        let val = value.into();
        self.inner.push_queued(None, port_name, &val)
    }

    /// Clears a queued provide port (`Q[n]`) on the sole attached node.
    pub fn clear_queue(&self, port_name: &str) -> Result<()> {
        self.inner.clear_queue(None, port_name)
    }

    /// Reads all queued elements from a queued port (`Q[n]`) on the sole attached node.
    pub fn read_queued(&self, port_name: &str) -> Result<Vec<Value>> {
        self.inner.read_queued(None, port_name)
    }

    /// Pops the oldest (FIFO) element from a queued port (`Q[n]`) on the sole attached node.
    pub fn pop_queued(&self, port_name: &str) -> Result<Option<Value>> {
        self.inner.pop_queued(None, port_name)
    }

    /// Packs and writes `value` to a provide port on a specific named node.
    pub fn write_node(
        &self,
        node_name: &str,
        port_name: &str,
        value: impl Into<Value>,
    ) -> Result<()> {
        let val = value.into();
        self.inner.write(Some(node_name), port_name, &val)
    }

    /// Returns the current connection count (`.cin`/`.cout`) for `port_name`.
    pub fn get_port_count(&self, port_name: &str) -> Result<u16> {
        self.inner.get_port_count(None, port_name)
    }

    /// Returns `true` if at least one remote peer is connected to `port_name`.
    pub fn is_port_connected(&self, port_name: &str) -> Result<bool> {
        Ok(self.get_port_count(port_name)? > 0)
    }
}

/// High-level APX v1.3 / RemoteFile v1.1 client with threaded socket transport support.
///
/// Automatically disconnects and stops background I/O threads when dropped.
pub struct Client {
    inner: Arc<ClientInner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("connected", &self.is_connected())
            .field("connection_id", &self.connection_id())
            .finish()
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    /// Creates a new [`Client`] configured with `NumHeader32` framing.
    pub fn new() -> Self {
        Self::with_header_format(NumHeaderFormat::Bits32)
    }

    /// Creates a new [`Client`] with an explicit [`NumHeaderFormat`].
    pub fn with_header_format(header_format: NumHeaderFormat) -> Self {
        Self {
            inner: Arc::new(ClientInner::new(header_format)),
        }
    }

    /// Returns a cloneable [`ClientHandle`] for calling `read`/`write` inside callbacks or threads.
    pub fn handle(&self) -> ClientHandle {
        ClientHandle {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Compiles and attaches a [`Node`] to this client.
    pub fn attach_node(&self, node: Node) -> Result<()> {
        self.inner.attach_node(node)
    }

    /// Parses an `APX/1.3` definition string and attaches the resulting node.
    pub fn create_node(&self, apx_text: &str) -> Result<()> {
        self.inner.create_node(apx_text)
    }

    /// Attaches a [`Transport`] and starts the `RMFP/1.1` handshake.
    pub fn connect(&self, transport: Arc<dyn Transport>) -> Result<()> {
        self.disconnect();

        let inner_weak = Arc::downgrade(&self.inner);
        transport.set_event_handler(Some(Arc::new(move |event| {
            if let Some(inner) = inner_weak.upgrade() {
                inner.handle_transport_event(event);
            }
        })));

        {
            let mut st = self.inner.lock_protocol();
            st.auto_reconnect = transport.auto_reconnect();
            st.transport = Some(Arc::clone(&transport));
        }

        if let Err(err) = transport.start() {
            self.disconnect();
            return Err(err);
        }
        Ok(())
    }

    /// Connects to an APX server over TCP/IP with default settings (`TCP_NODELAY = true`,
    /// 5-second timeout, auto-reconnect disabled).
    pub fn connect_tcp(&self, host: &str, port: u16) -> Result<()> {
        self.connect_tcp_with_config(
            host,
            port,
            DEFAULT_CONNECT_TIMEOUT,
            true,
            ReconnectConfig::disabled(),
        )
    }

    /// Connects to an APX server over TCP/IP with explicit timeout, `TCP_NODELAY`, and reconnect config.
    pub fn connect_tcp_with_config(
        &self,
        host: &str,
        port: u16,
        connect_timeout: Duration,
        tcp_nodelay: bool,
        reconnect: ReconnectConfig,
    ) -> Result<()> {
        let conn = Arc::new(TcpConnection::new(
            host,
            port,
            connect_timeout,
            tcp_nodelay,
            reconnect,
        ));
        self.connect(conn)
    }

    /// Connects to an APX server over a POSIX UNIX domain socket (auto-reconnect disabled).
    #[cfg(unix)]
    pub fn connect_unix(&self, socket_path: impl AsRef<Path>) -> Result<()> {
        self.connect_unix_with_config(socket_path, ReconnectConfig::disabled())
    }

    /// Connects to an APX server over a POSIX UNIX domain socket with explicit reconnect config.
    #[cfg(unix)]
    pub fn connect_unix_with_config(
        &self,
        socket_path: impl AsRef<Path>,
        reconnect: ReconnectConfig,
    ) -> Result<()> {
        let conn = Arc::new(UnixConnection::new(socket_path, reconnect));
        self.connect(conn)
    }

    /// Disconnects cleanly, stopping background threads and waking any blocked waiters.
    pub fn disconnect(&self) {
        self.inner.disconnect();
    }

    /// Returns `true` if the transport is connected and the `RMFP/1.1` handshake completed.
    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    /// Returns the server-assigned 32-bit connection ID, or `None` if disconnected.
    pub fn connection_id(&self) -> Option<u32> {
        self.inner.connection_id()
    }

    /// Blocks up to `timeout` until the `RMFP/1.1` handshake completes.
    pub fn wait_connected(&self, timeout: Duration) -> bool {
        self.inner.wait_connected(timeout)
    }

    /// Reads and unpacks a port value from the sole attached node.
    pub fn read(&self, port_name: &str) -> Result<Value> {
        self.inner.read(None, port_name)
    }

    /// Reads and unpacks a port value from a specific named node.
    pub fn read_node(&self, node_name: &str, port_name: &str) -> Result<Value> {
        self.inner.read(Some(node_name), port_name)
    }

    /// Reads a port value and converts it directly into `T`.
    pub fn read_as<T>(&self, port_name: &str) -> Result<T>
    where
        T: TryFrom<Value, Error = ApxError>,
    {
        T::try_from(self.read(port_name)?)
    }

    /// Reads a port value and decodes it via [`FromApxValue`] (supports custom user structs).
    pub fn read_typed<T: FromApxValue>(&self, port_name: &str) -> Result<T> {
        let val = self.read(port_name)?;
        T::from_apx_value(&val)
    }

    /// Packs and writes `value` to a provide port on the sole attached node.
    pub fn write(&self, port_name: &str, value: impl Into<Value>) -> Result<()> {
        let val = value.into();
        self.inner.write(None, port_name, &val)
    }

    /// Converts `value` via [`ToApxValue`] and writes it to a provide port on the sole node.
    pub fn write_typed<T: ToApxValue>(&self, port_name: &str, value: &T) -> Result<()> {
        let val = value.to_apx_value();
        self.inner.write(None, port_name, &val)
    }

    /// Appends one element to a queued provide port (`Q[n]`) on the sole attached node.
    pub fn push_queued(&self, port_name: &str, value: impl Into<Value>) -> Result<()> {
        let val = value.into();
        self.inner.push_queued(None, port_name, &val)
    }

    /// Clears a queued provide port (`Q[n]`) on the sole attached node.
    pub fn clear_queue(&self, port_name: &str) -> Result<()> {
        self.inner.clear_queue(None, port_name)
    }

    /// Reads all queued elements from a queued port (`Q[n]`) on the sole attached node.
    pub fn read_queued(&self, port_name: &str) -> Result<Vec<Value>> {
        self.inner.read_queued(None, port_name)
    }

    /// Pops the oldest (FIFO) element from a queued port (`Q[n]`) on the sole attached node.
    pub fn pop_queued(&self, port_name: &str) -> Result<Option<Value>> {
        self.inner.pop_queued(None, port_name)
    }

    /// Packs and writes `value` to a provide port on a specific named node.
    pub fn write_node(
        &self,
        node_name: &str,
        port_name: &str,
        value: impl Into<Value>,
    ) -> Result<()> {
        let val = value.into();
        self.inner.write(Some(node_name), port_name, &val)
    }

    /// Returns the current remote connection count (`.cin`/`.cout`) for `port_name`.
    pub fn get_port_count(&self, port_name: &str) -> Result<u16> {
        self.inner.get_port_count(None, port_name)
    }

    /// Returns `true` if at least one remote peer is connected to `port_name`.
    pub fn is_port_connected(&self, port_name: &str) -> Result<bool> {
        Ok(self.get_port_count(port_name)? > 0)
    }

    /// Blocks up to `timeout` until at least one remote peer connects to `port_name`.
    pub fn wait_for_port(&self, port_name: &str, timeout: Duration) -> Result<bool> {
        self.inner.wait_for_port(None, port_name, timeout)
    }

    /// Registers an O(1) port-ID callback invoked whenever require port `port_name` receives data.
    pub fn on_port<F>(&self, port_name: &str, callback: F) -> Result<()>
    where
        F: Fn(&Value) + Send + Sync + 'static,
    {
        self.on_node_port(None, port_name, callback)
    }

    /// Registers a require-port data callback on a specific node (or sole node when `None`).
    pub fn on_node_port<F>(
        &self,
        node_name: Option<&str>,
        port_name: &str,
        callback: F,
    ) -> Result<()>
    where
        F: Fn(&Value) + Send + Sync + 'static,
    {
        let (resolved_node, port_id) = {
            let st = self.inner.lock_protocol();
            let resolved_node = ClientInner::resolve_single_node_name(&st, node_name)?;
            let node = st
                .node_manager
                .find_node(&resolved_node)
                .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
            let port = node.find_port(port_name).ok_or_else(|| {
                ApxError::protocol(
                    ErrorCode::NotFound,
                    format!("port '{port_name}' not found in node '{resolved_node}'"),
                )
            })?;
            if !port.is_require() {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidPortHandle,
                    format!("on_port callback requires a require port ('{port_name}' is provide)"),
                ));
            }
            (resolved_node, port.port_id)
        };

        let mut cbs = self.inner.lock_callbacks();
        if let Some(table) = cbs.per_node.get_mut(&resolved_node)
            && let Some(slot) = table.require_data.get_mut(port_id)
        {
            *slot = Some(Arc::new(callback));
            return Ok(());
        }
        Err(ApxError::Code(ErrorCode::InvalidPortHandle))
    }

    /// Registers a per-port `.cin`/`.cout` connection-count callback for `port_name`.
    pub fn on_port_count<F>(&self, port_name: &str, callback: F) -> Result<()>
    where
        F: Fn(u16) + Send + Sync + 'static,
    {
        let (resolved_node, port_type, port_id) = {
            let st = self.inner.lock_protocol();
            let resolved_node = ClientInner::resolve_single_node_name(&st, None)?;
            let node = st
                .node_manager
                .find_node(&resolved_node)
                .ok_or(ApxError::Code(ErrorCode::NodeMissing))?;
            let port = node.find_port(port_name).ok_or_else(|| {
                ApxError::protocol(
                    ErrorCode::NotFound,
                    format!("port '{port_name}' not found in node '{resolved_node}'"),
                )
            })?;
            (resolved_node, port.port_type, port.port_id)
        };

        let mut cbs = self.inner.lock_callbacks();
        if let Some(table) = cbs.per_node.get_mut(&resolved_node) {
            let slot = match port_type {
                PortType::Require => table.require_count.get_mut(port_id),
                PortType::Provide => table.provide_count.get_mut(port_id),
            };
            if let Some(s) = slot {
                *s = Some(Arc::new(callback));
                return Ok(());
            }
        }
        Err(ApxError::Code(ErrorCode::InvalidPortHandle))
    }

    /// Registers a global callback invoked for every incoming require-port update `(node, port, value)`.
    pub fn on_data<F>(&self, callback: F)
    where
        F: Fn(&str, &str, &Value) + Send + Sync + 'static,
    {
        self.inner.lock_callbacks().on_data = Some(Arc::new(callback));
    }

    /// Registers a callback invoked once the `RMFP/1.1` handshake succeeds with the `connection_id`.
    pub fn on_connected<F>(&self, callback: F)
    where
        F: Fn(u32) + Send + Sync + 'static,
    {
        self.inner.lock_callbacks().on_connected = Some(Arc::new(callback));
    }

    /// Registers a callback invoked whenever the transport disconnects unexpectedly.
    pub fn on_disconnected<F>(&self, callback: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.inner.lock_callbacks().on_disconnected = Some(Arc::new(callback));
    }

    /// Registers a callback invoked on incoming `RMF_CMD_NACK` errors `(error_code, node_name)`.
    pub fn on_error<F>(&self, callback: F)
    where
        F: Fn(u32, &str) + Send + Sync + 'static,
    {
        self.inner.lock_callbacks().on_error = Some(Arc::new(callback));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remotefile::protocol::{Command, FileInfo, PORT_COUNT_AREA_START_ADDRESS};
    use crate::transport::TestConnection;
    use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};

    #[test]
    fn deterministic_test_connection_client_workflow_and_callback_write_back() {
        let def = r#"APX/1.3
N"SimpleClient"
P"IsVehicleMoving"b:=0
R"VehicleSpeed"S:=0
"#;
        let client = Client::new();
        client.create_node(def).unwrap();

        let last_speed = Arc::new(AtomicU16::new(0));
        let last_count = Arc::new(AtomicU16::new(0));
        let connected = Arc::new(AtomicBool::new(false));

        let speed_ref = Arc::clone(&last_speed);
        let writer = client.handle();
        client
            .on_port("VehicleSpeed", move |val| {
                let speed = val.as_u16().unwrap_or(0);
                speed_ref.store(speed, Ordering::SeqCst);
                // Calling write() from inside a callback must never deadlock!
                writer.write("IsVehicleMoving", speed > 0).unwrap();
            })
            .unwrap();

        let count_ref = Arc::clone(&last_count);
        client
            .on_port_count("VehicleSpeed", move |count| {
                count_ref.store(count, Ordering::SeqCst);
            })
            .unwrap();

        let conn_ref = Arc::clone(&connected);
        client.on_connected(move |_| {
            conn_ref.store(true, Ordering::SeqCst);
        });

        let conn = TestConnection::shared(NumHeaderFormat::Bits32);
        client
            .connect(Arc::clone(&conn) as Arc<dyn Transport>)
            .unwrap();

        // 1. Greeting sent
        let greeting = conn.pop_sent_greeting().unwrap();
        assert_eq!(greeting.message_size, NumHeaderFormat::Bits32);

        // 2. Server accepts handshake -> client publishes .apx and .out
        conn.receive_command(&Command::AcceptHeader { connection_id: 99 })
            .unwrap();
        assert!(connected.load(Ordering::SeqCst));
        assert!(client.is_connected());
        assert_eq!(client.connection_id(), Some(99));

        let pub_cmds = [
            conn.pop_next_command().unwrap(),
            conn.pop_next_command().unwrap(),
        ];
        for cmd in pub_cmds {
            if let Command::PublishFile(info) = cmd {
                conn.receive_command(&Command::OpenFile {
                    address: info.address,
                })
                .unwrap();
                let (_hdr, _initial_bytes) = conn.pop_next_message().unwrap();
            } else {
                panic!("expected PublishFile, got {cmd:?}");
            }
        }

        // 3. Server publishes .cin and .in
        let cin_info = FileInfo::new("SimpleClient.cin", 2)
            .unwrap()
            .with_address(PORT_COUNT_AREA_START_ADDRESS)
            .unwrap();
        let in_info = FileInfo::new("SimpleClient.in", 2)
            .unwrap()
            .with_address(0)
            .unwrap();
        conn.receive_command(&Command::PublishFile(cin_info))
            .unwrap();
        assert!(matches!(
            conn.pop_next_command().unwrap(),
            Command::OpenFile { .. }
        ));
        conn.receive_command(&Command::PublishFile(in_info))
            .unwrap();
        assert!(matches!(
            conn.pop_next_command().unwrap(),
            Command::OpenFile { .. }
        ));

        // 4. Server updates .cin (count=1) and .in (VehicleSpeed = 75)
        conn.receive_data(PORT_COUNT_AREA_START_ADDRESS, &1u16.to_le_bytes())
            .unwrap();
        assert_eq!(last_count.load(Ordering::SeqCst), 1);
        assert!(client.is_port_connected("VehicleSpeed").unwrap());

        conn.receive_data(0, &75u16.to_le_bytes()).unwrap();
        assert_eq!(last_speed.load(Ordering::SeqCst), 75);
        assert_eq!(client.read_as::<u16>("VehicleSpeed").unwrap(), 75);
        assert!(client.read_as::<bool>("IsVehicleMoving").unwrap());

        // Callback transmitted updated IsVehicleMoving = 1 over .out
        let (_hdr, out_bytes) = conn.pop_next_message().unwrap();
        assert_eq!(out_bytes, vec![1]);
    }

    #[test]
    fn queued_ports_and_typed_user_structs_work_end_to_end() {
        use crate::value::{FromApxValue, RecordBuilder, RecordReader, ToApxValue};

        #[derive(Debug, PartialEq)]
        struct DiagSample {
            code: u16,
            active: bool,
            payload: Vec<u8>,
        }

        impl ToApxValue for DiagSample {
            fn to_apx_value(&self) -> Value {
                RecordBuilder::new()
                    .field("Code", self.code)
                    .field("Active", self.active)
                    .bytes("Payload", self.payload.clone())
                    .build()
            }
        }

        impl FromApxValue for DiagSample {
            fn from_apx_value(value: &Value) -> Result<Self> {
                let r = RecordReader::new(value)?;
                Ok(Self {
                    code: r.field("Code")?,
                    active: r.field("Active")?,
                    payload: r.bytes("Payload")?,
                })
            }
        }

        let def = r#"APX/1.3
N"QueuedDemo"
P"Sample"{"Code"S"Active"b"Payload"B[4*]}:={0, false, {}}
P"EventOut"S:=0, Q[3]
R"EventIn"S:=0, Q[3]
"#;

        let client = Client::new();
        client.create_node(def).unwrap();

        // Typed struct write/read
        let sample = DiagSample {
            code: 512,
            active: true,
            payload: vec![0xDE, 0xAD, 0xBE],
        };
        client.write_typed("Sample", &sample).unwrap();
        assert_eq!(client.read_typed::<DiagSample>("Sample").unwrap(), sample);

        // Queued provide port push, overflow check, pop, and clear
        assert!(client.read_queued("EventOut").unwrap().is_empty());
        client.push_queued("EventOut", 10u16).unwrap();
        client.push_queued("EventOut", 20u16).unwrap();
        client.push_queued("EventOut", 30u16).unwrap();
        assert_eq!(
            client
                .push_queued("EventOut", 40u16)
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::QueueFull)
        );
        assert_eq!(
            client.read_queued("EventOut").unwrap(),
            vec![Value::from(10u16), Value::from(20u16), Value::from(30u16)]
        );
        assert_eq!(
            client.pop_queued("EventOut").unwrap(),
            Some(Value::from(10u16))
        );
        assert_eq!(
            client.read_queued("EventOut").unwrap(),
            vec![Value::from(20u16), Value::from(30u16)]
        );
        client.clear_queue("EventOut").unwrap();
        assert!(client.read_queued("EventOut").unwrap().is_empty());
        assert_eq!(client.pop_queued("EventOut").unwrap(), None);

        // Queued require port receiving wire bytes via TestConnection (count=2, [100, 200])
        let conn = TestConnection::shared(NumHeaderFormat::Bits32);
        client
            .connect(Arc::clone(&conn) as Arc<dyn Transport>)
            .unwrap();
        let _ = conn.pop_sent_greeting().unwrap();
        conn.receive_command(&Command::AcceptHeader { connection_id: 1 })
            .unwrap();
        let _ = conn.pop_next_command().unwrap(); // .apx
        let _ = conn.pop_next_command().unwrap(); // .out

        // Queue port size: 1 (u8 len) + 3 * 2 (u16) = 7 bytes
        let in_info = FileInfo::new("QueuedDemo.in", 7)
            .unwrap()
            .with_address(0)
            .unwrap();
        conn.receive_command(&Command::PublishFile(in_info))
            .unwrap();
        let _ = conn.pop_next_command().unwrap(); // OpenFile

        let mut wire = [0u8; 7];
        wire[0] = 2; // 2 items queued
        wire[1..3].copy_from_slice(&100u16.to_le_bytes());
        wire[3..5].copy_from_slice(&200u16.to_le_bytes());
        conn.receive_data(0, &wire).unwrap();

        assert_eq!(
            client.read_queued("EventIn").unwrap(),
            vec![Value::from(100u16), Value::from(200u16)]
        );
        assert_eq!(
            client.pop_queued("EventIn").unwrap(),
            Some(Value::from(100u16))
        );
        assert_eq!(
            client.pop_queued("EventIn").unwrap(),
            Some(Value::from(200u16))
        );
        assert_eq!(client.pop_queued("EventIn").unwrap(), None);
    }
}
