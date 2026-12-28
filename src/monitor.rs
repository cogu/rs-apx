//! Server monitor diagnostic protocol (`apx.diag.v1.*`), structured server event
//! stream (`server.log`), and `.apxlog` v1.0 capture container codecs.
//!
//! All decoded message and event types are owned, `Send + 'static`, and designed to
//! be forwarded cleanly over `std::sync::mpsc` channels into graphical Rust viewer
//! applications (such as `egui`, `iced`, or `slint`).

use std::io::{Read, Seek, SeekFrom, Write};

use crate::error::{ApxError, ErrorCode, Result};
use crate::numheader::{decode32, encode32};
use crate::remotefile::protocol::SHA256_SIZE;

/// Diagnostic request `FileStream` published by a monitor client.
pub const DIAG_REQUEST_FILE: &str = "apx.diag.v1.request";
/// Diagnostic response `FileStream` published by the server.
pub const DIAG_RESPONSE_FILE: &str = "apx.diag.v1.response";
/// Diagnostic port-notification `FileStream` published by the server.
pub const DIAG_NOTIFY_FILE: &str = "apx.diag.v1.notify";
/// Structured server event log `FileStream` published by the server.
pub const SERVER_LOG_FILE: &str = "server.log";

/// Cursor sentinel returned in paged list responses when no more pages remain.
pub const LIST_END_CURSOR: u32 = 0xFFFF_FFFF;

/// Request flag for `SUBSCRIBE_PORTS` asking the server to emit initial port samples.
pub const DIAG_REQ_FLAG_SEND_INITIAL: u16 = 0x0001;
/// Notification flag indicating an initial sample rather than a live update.
pub const DIAG_NOTIFY_FLAG_INITIAL_VALUE: u16 = 0x0001;

/// Log event flag identifying snapshot state emitted at stream start.
pub const LOG_EVENT_FLAG_SNAPSHOT: u16 = 0x0001;
/// Log event flag identifying initial file data inside a snapshot.
pub const LOG_EVENT_FLAG_INITIAL_VALUE: u16 = 0x0002;

/// 8-byte magic prefix of an `.apxlog` v1.0 container (`\x00APXLOG\n`).
pub const APXLOG_MAGIC: [u8; 8] = [0x00, b'A', b'P', b'X', b'L', b'O', b'G', b'\n'];
/// Fixed byte size of an `.apxlog` v1.0 container header.
pub const APXLOG_HEADER_SIZE: usize = 64;
/// `.apxlog` header flag bit 0: container was cleanly finalized.
pub const APXLOG_FLAG_FINALIZED: u32 = 0x0001;
/// `.apxlog` header flag bit 1: optional index trailer is present.
pub const APXLOG_FLAG_INDEX_PRESENT: u32 = 0x0002;

const DIAG_REQUEST_HEADER_SIZE: usize = 8;
const DIAG_RESPONSE_HEADER_SIZE: usize = 12;
const DIAG_NOTIFICATION_HEADER_SIZE: usize = 24;
const LOG_EVENT_HEADER_SIZE: usize = 28;

// ---------------------------------------------------------------------------
// Wire read/write helpers (packed little-endian, String16 = u16 len + bytes)
// ---------------------------------------------------------------------------

struct WireReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> WireReader<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn take_bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(ApxError::Code(ErrorCode::BufferBoundary))?;
        if end > self.buf.len() {
            return Err(ApxError::BufferBoundary {
                needed: len,
                remaining: self.remaining(),
            });
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn take_rest(&mut self) -> &'a [u8] {
        let slice = &self.buf[self.pos..];
        self.pos = self.buf.len();
        slice
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.take_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16> {
        let b = self.take_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32> {
        let b = self.take_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64> {
        let b = self.take_bytes(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_string16(&mut self) -> Result<String> {
        let len = usize::from(self.read_u16()?);
        let raw = self.take_bytes(len)?;
        let s = std::str::from_utf8(raw).map_err(|_| {
            ApxError::protocol(ErrorCode::InvalidMsg, "non-UTF-8 String16 in monitor frame")
        })?;
        Ok(s.to_owned())
    }
}

fn write_string16(out: &mut Vec<u8>, s: &str) -> Result<()> {
    let len = u16::try_from(s.len()).map_err(|_| {
        ApxError::protocol(
            ErrorCode::NameTooLong,
            format!("String16 length {} exceeds u16::MAX", s.len()),
        )
    })?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

// ---------------------------------------------------------------------------
// Diagnostic Protocol (`apx.diag.v1.*`)
// ---------------------------------------------------------------------------

/// Diagnostic request/response opcodes (`apx.diag.v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum DiagOpcode {
    GetServerInfo = 0x0001,
    ListConnections = 0x0002,
    ListNodes = 0x0003,
    ListRoutes = 0x0004,
    ListUnconnectedPorts = 0x0005,
    GetNodeDefinition = 0x0006,
    SnapshotNodeData = 0x0007,
    ListMultiProviders = 0x0008,
    SubscribePorts = 0x0010,
    Unsubscribe = 0x0011,
}

impl DiagOpcode {
    /// Converts a raw wire opcode into a [`DiagOpcode`].
    pub const fn from_u16(val: u16) -> Option<Self> {
        match val {
            0x0001 => Some(Self::GetServerInfo),
            0x0002 => Some(Self::ListConnections),
            0x0003 => Some(Self::ListNodes),
            0x0004 => Some(Self::ListRoutes),
            0x0005 => Some(Self::ListUnconnectedPorts),
            0x0006 => Some(Self::GetNodeDefinition),
            0x0007 => Some(Self::SnapshotNodeData),
            0x0008 => Some(Self::ListMultiProviders),
            0x0010 => Some(Self::SubscribePorts),
            0x0011 => Some(Self::Unsubscribe),
            _ => None,
        }
    }
}

/// Paged list query parameters shared by `LIST_*` diagnostic requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListPageRequest {
    pub snapshot_id: u64,
    pub cursor: u32,
    pub max_items: u16,
}

/// Paged list response wrapper returned by `LIST_*` diagnostic replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPageResponse<T> {
    pub snapshot_id: u64,
    pub next_cursor: u32,
    pub items: Vec<T>,
}

impl<T> ListPageResponse<T> {
    /// Returns `true` if `next_cursor` equals [`LIST_END_CURSOR`].
    pub const fn is_complete(&self) -> bool {
        self.next_cursor == LIST_END_CURSOR
    }
}

/// Node and port selector pair for `SUBSCRIBE_PORTS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortSelector {
    pub node_name: String,
    pub port_name: String,
}

/// Typed diagnostic request payload (`apx.diag.v1.request`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagRequestPayload {
    GetServerInfo,
    ListConnections(ListPageRequest),
    ListNodes(ListPageRequest),
    ListRoutes(ListPageRequest),
    ListUnconnectedPorts(ListPageRequest),
    GetNodeDefinition { node_selector: String },
    SnapshotNodeData { node_selector: String },
    ListMultiProviders(ListPageRequest),
    SubscribePorts(Vec<PortSelector>),
    Unsubscribe { subscription_id: u32 },
}

impl DiagRequestPayload {
    /// Returns the wire [`DiagOpcode`] for this request payload.
    pub const fn opcode(&self) -> DiagOpcode {
        match self {
            Self::GetServerInfo => DiagOpcode::GetServerInfo,
            Self::ListConnections(_) => DiagOpcode::ListConnections,
            Self::ListNodes(_) => DiagOpcode::ListNodes,
            Self::ListRoutes(_) => DiagOpcode::ListRoutes,
            Self::ListUnconnectedPorts(_) => DiagOpcode::ListUnconnectedPorts,
            Self::GetNodeDefinition { .. } => DiagOpcode::GetNodeDefinition,
            Self::SnapshotNodeData { .. } => DiagOpcode::SnapshotNodeData,
            Self::ListMultiProviders(_) => DiagOpcode::ListMultiProviders,
            Self::SubscribePorts(_) => DiagOpcode::SubscribePorts,
            Self::Unsubscribe { .. } => DiagOpcode::Unsubscribe,
        }
    }
}

/// Complete diagnostic request message sent as one `FileStream` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagRequest {
    pub request_id: u32,
    pub flags: u16,
    pub payload: DiagRequestPayload,
}

impl DiagRequest {
    /// Creates a new diagnostic request with zero flags.
    pub const fn new(request_id: u32, payload: DiagRequestPayload) -> Self {
        Self {
            request_id,
            flags: 0,
            payload,
        }
    }

    /// Sets request flags (for example [`DIAG_REQ_FLAG_SEND_INITIAL`]).
    pub const fn with_flags(mut self, flags: u16) -> Self {
        self.flags = flags;
        self
    }

    /// Encodes this request into packed little-endian wire bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.request_id == 0 {
            return Err(ApxError::protocol(
                ErrorCode::InvalidArgument,
                "diagnostic request_id must be non-zero",
            ));
        }
        let mut out = Vec::with_capacity(32);
        out.extend_from_slice(&self.request_id.to_le_bytes());
        out.extend_from_slice(&(self.payload.opcode() as u16).to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());

        match &self.payload {
            DiagRequestPayload::GetServerInfo => {}
            DiagRequestPayload::ListConnections(p)
            | DiagRequestPayload::ListNodes(p)
            | DiagRequestPayload::ListRoutes(p)
            | DiagRequestPayload::ListUnconnectedPorts(p)
            | DiagRequestPayload::ListMultiProviders(p) => {
                out.extend_from_slice(&p.snapshot_id.to_le_bytes());
                out.extend_from_slice(&p.cursor.to_le_bytes());
                out.extend_from_slice(&p.max_items.to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
            }
            DiagRequestPayload::GetNodeDefinition { node_selector }
            | DiagRequestPayload::SnapshotNodeData { node_selector } => {
                write_string16(&mut out, node_selector)?;
            }
            DiagRequestPayload::SubscribePorts(selectors) => {
                if selectors.is_empty() || selectors.len() > 256 {
                    return Err(ApxError::protocol(
                        ErrorCode::InvalidArgument,
                        "SubscribePorts requires 1..=256 selectors",
                    ));
                }
                out.extend_from_slice(&(selectors.len() as u16).to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                for sel in selectors {
                    write_string16(&mut out, &sel.node_name)?;
                    write_string16(&mut out, &sel.port_name)?;
                }
            }
            DiagRequestPayload::Unsubscribe { subscription_id } => {
                out.extend_from_slice(&subscription_id.to_le_bytes());
            }
        }
        Ok(out)
    }

    /// Decodes a packed diagnostic request block.
    pub fn decode(data: &[u8]) -> Result<Self> {
        if data.len() < DIAG_REQUEST_HEADER_SIZE {
            return Err(ApxError::protocol(
                ErrorCode::InvalidMsg,
                "truncated diagnostic request header",
            ));
        }
        let mut r = WireReader::new(data);
        let request_id = r.read_u32()?;
        let raw_opcode = r.read_u16()?;
        let flags = r.read_u16()?;
        let opcode = DiagOpcode::from_u16(raw_opcode).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::Unsupported,
                format!("unknown diagnostic opcode 0x{raw_opcode:04X}"),
            )
        })?;

        let read_page = |r: &mut WireReader<'_>| -> Result<ListPageRequest> {
            let snapshot_id = r.read_u64()?;
            let cursor = r.read_u32()?;
            let max_items = r.read_u16()?;
            let _reserved = r.read_u16()?;
            Ok(ListPageRequest {
                snapshot_id,
                cursor,
                max_items,
            })
        };

        let payload = match opcode {
            DiagOpcode::GetServerInfo => DiagRequestPayload::GetServerInfo,
            DiagOpcode::ListConnections => DiagRequestPayload::ListConnections(read_page(&mut r)?),
            DiagOpcode::ListNodes => DiagRequestPayload::ListNodes(read_page(&mut r)?),
            DiagOpcode::ListRoutes => DiagRequestPayload::ListRoutes(read_page(&mut r)?),
            DiagOpcode::ListUnconnectedPorts => {
                DiagRequestPayload::ListUnconnectedPorts(read_page(&mut r)?)
            }
            DiagOpcode::GetNodeDefinition => DiagRequestPayload::GetNodeDefinition {
                node_selector: r.read_string16()?,
            },
            DiagOpcode::SnapshotNodeData => DiagRequestPayload::SnapshotNodeData {
                node_selector: r.read_string16()?,
            },
            DiagOpcode::ListMultiProviders => {
                DiagRequestPayload::ListMultiProviders(read_page(&mut r)?)
            }
            DiagOpcode::SubscribePorts => {
                let count = usize::from(r.read_u16()?);
                let _reserved = r.read_u16()?;
                let mut selectors = Vec::with_capacity(count);
                for _ in 0..count {
                    let node_name = r.read_string16()?;
                    let port_name = r.read_string16()?;
                    selectors.push(PortSelector {
                        node_name,
                        port_name,
                    });
                }
                DiagRequestPayload::SubscribePorts(selectors)
            }
            DiagOpcode::Unsubscribe => DiagRequestPayload::Unsubscribe {
                subscription_id: r.read_u32()?,
            },
        };

        Ok(Self {
            request_id,
            flags,
            payload,
        })
    }
}

/// Server metadata returned by `GET_SERVER_INFO` (`0x0001`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub protocol_minor: u16,
    pub server_start_unix_ns: u64,
    pub uptime_ns: u64,
    pub connection_count: u32,
    pub node_count: u32,
    pub route_count: u32,
    pub server_version: String,
}

/// Row returned by `LIST_CONNECTIONS` (`0x0002`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionRow {
    pub connection_id: u32,
    pub connection_type: u8,
    pub connection_state: u8,
    pub connected_at_ns: u64,
    pub tag: String,
    pub endpoint: String,
}

/// Row returned by `LIST_NODES` (`0x0003`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRow {
    pub node_id: u32,
    pub connection_id: u32,
    pub provide_port_count: u32,
    pub require_port_count: u32,
    pub node_name: String,
}

/// Row returned by `LIST_ROUTES` (`0x0004`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRow {
    pub provide_node_id: u32,
    pub provide_port_id: u32,
    pub require_node_id: u32,
    pub require_port_id: u32,
    pub port_name: String,
}

/// Row returned by `LIST_UNCONNECTED_PORTS` (`0x0005`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnconnectedPortRow {
    pub node_id: u32,
    pub port_id: u32,
    /// `0` = require, `1` = provide.
    pub direction: u8,
    /// `0` = no provider, `1` = no consumer, `2` = shadowed.
    pub reason: u8,
    pub port_name: String,
}

/// Row returned by `LIST_MULTI_PROVIDERS` (`0x0008`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiProviderRow {
    pub node_id: u32,
    pub port_id: u32,
    /// `0` = shadowed, `1` = active.
    pub status: u8,
    pub port_name: String,
}

/// Per-selector status returned by `SUBSCRIBE_PORTS` (`0x0010`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscribeSelectorResult {
    pub selector_index: u16,
    pub status: u32,
    pub node_id: u32,
    pub port_id: u32,
    pub value_size: u32,
}

/// Typed diagnostic response payload (`apx.diag.v1.response`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagResponsePayload {
    /// Non-zero error status (no payload bytes) or empty success (`UNSUBSCRIBE`).
    Empty,
    ServerInfo(ServerInfo),
    Connections(ListPageResponse<ConnectionRow>),
    Nodes(ListPageResponse<NodeRow>),
    Routes(ListPageResponse<RouteRow>),
    UnconnectedPorts(ListPageResponse<UnconnectedPortRow>),
    NodeDefinitionAddress(u32),
    NodeDataSnapshot {
        provide_address: u32,
        require_address: u32,
    },
    MultiProviders(ListPageResponse<MultiProviderRow>),
    Subscribed {
        subscription_id: u32,
        results: Vec<SubscribeSelectorResult>,
    },
    Unknown(Vec<u8>),
}

/// Complete diagnostic response message decoded from one `apx.diag.v1.response` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagResponse {
    pub request_id: u32,
    pub opcode: u16,
    pub flags: u16,
    pub status: u32,
    pub payload: DiagResponsePayload,
}

impl DiagResponse {
    /// Decodes one complete `apx.diag.v1.response` block.
    pub fn decode(data: &[u8]) -> Result<Self> {
        if data.len() < DIAG_RESPONSE_HEADER_SIZE {
            return Err(ApxError::protocol(
                ErrorCode::InvalidMsg,
                "truncated diagnostic response header",
            ));
        }
        let mut r = WireReader::new(data);
        let request_id = r.read_u32()?;
        let opcode = r.read_u16()?;
        let flags = r.read_u16()?;
        let status = r.read_u32()?;

        if status != 0 {
            return Ok(Self {
                request_id,
                opcode,
                flags,
                status,
                payload: DiagResponsePayload::Empty,
            });
        }

        let payload = match DiagOpcode::from_u16(opcode) {
            Some(DiagOpcode::GetServerInfo) => {
                let protocol_minor = r.read_u16()?;
                let _reserved = r.read_u16()?;
                let server_start_unix_ns = r.read_u64()?;
                let uptime_ns = r.read_u64()?;
                let connection_count = r.read_u32()?;
                let node_count = r.read_u32()?;
                let route_count = r.read_u32()?;
                let server_version = r.read_string16()?;
                DiagResponsePayload::ServerInfo(ServerInfo {
                    protocol_minor,
                    server_start_unix_ns,
                    uptime_ns,
                    connection_count,
                    node_count,
                    route_count,
                    server_version,
                })
            }
            Some(DiagOpcode::ListConnections) => {
                DiagResponsePayload::Connections(decode_list_page(&mut r, |r| {
                    let connection_id = r.read_u32()?;
                    let connection_type = r.read_u8()?;
                    let connection_state = r.read_u8()?;
                    let _reserved = r.read_u16()?;
                    let connected_at_ns = r.read_u64()?;
                    let tag = r.read_string16()?;
                    let endpoint = r.read_string16()?;
                    Ok(ConnectionRow {
                        connection_id,
                        connection_type,
                        connection_state,
                        connected_at_ns,
                        tag,
                        endpoint,
                    })
                })?)
            }
            Some(DiagOpcode::ListNodes) => {
                DiagResponsePayload::Nodes(decode_list_page(&mut r, |r| {
                    let node_id = r.read_u32()?;
                    let connection_id = r.read_u32()?;
                    let provide_port_count = r.read_u32()?;
                    let require_port_count = r.read_u32()?;
                    let node_name = r.read_string16()?;
                    Ok(NodeRow {
                        node_id,
                        connection_id,
                        provide_port_count,
                        require_port_count,
                        node_name,
                    })
                })?)
            }
            Some(DiagOpcode::ListRoutes) => {
                DiagResponsePayload::Routes(decode_list_page(&mut r, |r| {
                    let provide_node_id = r.read_u32()?;
                    let provide_port_id = r.read_u32()?;
                    let require_node_id = r.read_u32()?;
                    let require_port_id = r.read_u32()?;
                    let port_name = r.read_string16()?;
                    Ok(RouteRow {
                        provide_node_id,
                        provide_port_id,
                        require_node_id,
                        require_port_id,
                        port_name,
                    })
                })?)
            }
            Some(DiagOpcode::ListUnconnectedPorts) => {
                DiagResponsePayload::UnconnectedPorts(decode_list_page(&mut r, |r| {
                    let node_id = r.read_u32()?;
                    let port_id = r.read_u32()?;
                    let direction = r.read_u8()?;
                    let reason = r.read_u8()?;
                    let _reserved = r.read_u16()?;
                    let port_name = r.read_string16()?;
                    Ok(UnconnectedPortRow {
                        node_id,
                        port_id,
                        direction,
                        reason,
                        port_name,
                    })
                })?)
            }
            Some(DiagOpcode::GetNodeDefinition) => {
                DiagResponsePayload::NodeDefinitionAddress(r.read_u32()?)
            }
            Some(DiagOpcode::SnapshotNodeData) => DiagResponsePayload::NodeDataSnapshot {
                provide_address: r.read_u32()?,
                require_address: r.read_u32()?,
            },
            Some(DiagOpcode::ListMultiProviders) => {
                DiagResponsePayload::MultiProviders(decode_list_page(&mut r, |r| {
                    let node_id = r.read_u32()?;
                    let port_id = r.read_u32()?;
                    let status = r.read_u8()?;
                    let _reserved = r.take_bytes(3)?;
                    let port_name = r.read_string16()?;
                    Ok(MultiProviderRow {
                        node_id,
                        port_id,
                        status,
                        port_name,
                    })
                })?)
            }
            Some(DiagOpcode::SubscribePorts) => {
                let subscription_id = r.read_u32()?;
                let count = usize::from(r.read_u16()?);
                let _reserved = r.read_u16()?;
                let mut results = Vec::with_capacity(count);
                for _ in 0..count {
                    let selector_index = r.read_u16()?;
                    let _reserved = r.read_u16()?;
                    let item_status = r.read_u32()?;
                    let node_id = r.read_u32()?;
                    let port_id = r.read_u32()?;
                    let value_size = r.read_u32()?;
                    results.push(SubscribeSelectorResult {
                        selector_index,
                        status: item_status,
                        node_id,
                        port_id,
                        value_size,
                    });
                }
                DiagResponsePayload::Subscribed {
                    subscription_id,
                    results,
                }
            }
            Some(DiagOpcode::Unsubscribe) => DiagResponsePayload::Empty,
            None => DiagResponsePayload::Unknown(r.take_rest().to_vec()),
        };

        Ok(Self {
            request_id,
            opcode,
            flags,
            status,
            payload,
        })
    }
}

fn decode_list_page<T, F>(r: &mut WireReader<'_>, mut decode_row: F) -> Result<ListPageResponse<T>>
where
    F: FnMut(&mut WireReader<'_>) -> Result<T>,
{
    let snapshot_id = r.read_u64()?;
    let next_cursor = r.read_u32()?;
    let count = usize::from(r.read_u16()?);
    let _reserved = r.read_u16()?;
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        items.push(decode_row(r)?);
    }
    Ok(ListPageResponse {
        snapshot_id,
        next_cursor,
        items,
    })
}

/// Typed payload of a server diagnostic notification (`apx.diag.v1.notify`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagNotificationPayload {
    /// Live or initial port sample (`0x0001`).
    PortValue {
        node_id: u32,
        port_id: u32,
        raw_value: Vec<u8>,
    },
    /// Subscription invalidated (`0x0002`).
    SubscriptionInvalidated(Vec<u8>),
    /// Notification drop marker (`0x00FE`).
    NotificationsDropped(Vec<u8>),
    /// Unknown future notification type preserved verbatim.
    Unknown { event_type: u16, payload: Vec<u8> },
}

/// Complete diagnostic notification message decoded from one `apx.diag.v1.notify` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagNotification {
    pub subscription_id: u32,
    pub flags: u16,
    pub sequence: u64,
    pub timestamp_ns: u64,
    pub payload: DiagNotificationPayload,
}

impl DiagNotification {
    /// Returns `true` if the `INITIAL_VALUE` flag (`0x0001`) is set.
    pub const fn is_initial_value(&self) -> bool {
        (self.flags & DIAG_NOTIFY_FLAG_INITIAL_VALUE) != 0
    }

    /// Decodes one complete `apx.diag.v1.notify` block.
    pub fn decode(data: &[u8]) -> Result<Self> {
        if data.len() < DIAG_NOTIFICATION_HEADER_SIZE {
            return Err(ApxError::protocol(
                ErrorCode::InvalidMsg,
                "truncated diagnostic notification header",
            ));
        }
        let mut r = WireReader::new(data);
        let subscription_id = r.read_u32()?;
        let event_type = r.read_u16()?;
        let flags = r.read_u16()?;
        let sequence = r.read_u64()?;
        let timestamp_ns = r.read_u64()?;

        let payload = match event_type {
            0x0001 => {
                let node_id = r.read_u32()?;
                let port_id = r.read_u32()?;
                let raw_value = r.take_rest().to_vec();
                DiagNotificationPayload::PortValue {
                    node_id,
                    port_id,
                    raw_value,
                }
            }
            0x0002 => DiagNotificationPayload::SubscriptionInvalidated(r.take_rest().to_vec()),
            0x00FE => DiagNotificationPayload::NotificationsDropped(r.take_rest().to_vec()),
            other => DiagNotificationPayload::Unknown {
                event_type: other,
                payload: r.take_rest().to_vec(),
            },
        };

        Ok(Self {
            subscription_id,
            flags,
            sequence,
            timestamp_ns,
            payload,
        })
    }
}

// ---------------------------------------------------------------------------
// Structured Server Event Log (`server.log` & `.apxlog` v1.0)
// ---------------------------------------------------------------------------

/// Common 28-byte header shared by every `server.log` / `.apxlog` event record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogEventHeader {
    pub event_type: u16,
    pub flags: u16,
    pub sequence: u64,
    pub timestamp_ns: u64,
    pub connection_id: u32,
    pub object_id: u32,
}

impl LogEventHeader {
    /// Returns `true` if this event belongs to the initial stream snapshot.
    pub const fn is_snapshot(&self) -> bool {
        (self.flags & LOG_EVENT_FLAG_SNAPSHOT) != 0
    }

    /// Returns `true` if this event carries initial file data.
    pub const fn is_initial_value(&self) -> bool {
        (self.flags & LOG_EVENT_FLAG_INITIAL_VALUE) != 0
    }
}

/// Strongly-typed structured server event payload (`server.log` / `.apxlog`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogEventPayload {
    /// `0x0001`: Stream header with wall-clock anchor and server version.
    StreamBegin {
        format_major: u16,
        format_minor: u16,
        clock_id: u16,
        start_unix_ns: u64,
        stream_id: [u8; 16],
        server_version: String,
    },
    /// `0x0002`: End of initial state snapshot.
    SnapshotEnd,
    /// `0x0010`: Client or monitor connection created.
    ConnectionCreate {
        connection_type: u8,
        state: u8,
        tag: String,
        endpoint: String,
    },
    /// `0x0011`: Connection closed.
    ConnectionClose { reason: u32 },
    /// `0x0020`: Validated APX node attached (`object_id` is node ID).
    NodeAttach { node_name: String },
    /// `0x0021`: APX node detached (`object_id` is node ID).
    NodeDetach,
    /// `0x0022`: Definition loading rejected before attachment.
    NodeDefinitionRejected {
        address: u32,
        encoded_size: u32,
        logical_size: u32,
        encoding: u16,
        stage: u16,
        detected_error: u32,
        intended_nack: u32,
        file_name: String,
    },
    /// `0x0030`: RemoteFile published (`object_id` is stream-scoped file ID).
    FilePublish {
        address: u32,
        size: u32,
        file_type: u16,
        digest_type: u16,
        digest: [u8; SHA256_SIZE],
        file_name: String,
    },
    /// `0x0031`: RemoteFile revoked (`object_id` is file ID).
    FileRevoke,
    /// `0x0032`: RemoteFile opened (`object_id` is file ID).
    FileOpen,
    /// `0x0033`: RemoteFile closed (`object_id` is file ID).
    FileClose,
    /// `0x0034`: RemoteFile data written (`object_id` is file ID).
    FileWrite { offset: u32, data: Vec<u8> },
    /// `0x0050`: Active provider changed during arbitration.
    ProviderChange {
        old_connection_id: u32,
        old_port_id: u32,
        reason: u8,
        policy: u8,
        old_node_name: String,
        new_node_name: String,
        port_name: String,
    },
    /// `0x00FE`: Server event queue overflow drop marker.
    EventsDropped {
        first_dropped_sequence: u64,
        dropped_count: u64,
    },
    /// `0x00FF`: Graceful stream termination.
    StreamEnd { status: u32 },
    /// Any unrecognized future event type preserved verbatim.
    Unknown {
        event_type: u16,
        raw_payload: Vec<u8>,
    },
}

/// Complete decoded structured server event record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEvent {
    pub header: LogEventHeader,
    pub payload: LogEventPayload,
}

impl LogEvent {
    /// Encodes this [`LogEvent`] into its packed binary wire representation
    /// (28-byte header + payload, without NumHeader framing).
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(LOG_EVENT_HEADER_SIZE + 32);
        out.extend_from_slice(&self.header.event_type.to_le_bytes());
        out.extend_from_slice(&self.header.flags.to_le_bytes());
        out.extend_from_slice(&self.header.sequence.to_le_bytes());
        out.extend_from_slice(&self.header.timestamp_ns.to_le_bytes());
        out.extend_from_slice(&self.header.connection_id.to_le_bytes());
        out.extend_from_slice(&self.header.object_id.to_le_bytes());

        match &self.payload {
            LogEventPayload::StreamBegin {
                format_major,
                format_minor,
                clock_id,
                start_unix_ns,
                stream_id,
                server_version,
            } => {
                out.extend_from_slice(&format_major.to_le_bytes());
                out.extend_from_slice(&format_minor.to_le_bytes());
                out.extend_from_slice(&clock_id.to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&start_unix_ns.to_le_bytes());
                out.extend_from_slice(stream_id);
                write_string16(&mut out, server_version)?;
            }
            LogEventPayload::SnapshotEnd
            | LogEventPayload::NodeDetach
            | LogEventPayload::FileRevoke
            | LogEventPayload::FileOpen
            | LogEventPayload::FileClose => {}
            LogEventPayload::ConnectionCreate {
                connection_type,
                state,
                tag,
                endpoint,
            } => {
                out.push(*connection_type);
                out.push(*state);
                out.extend_from_slice(&0u16.to_le_bytes());
                write_string16(&mut out, tag)?;
                write_string16(&mut out, endpoint)?;
            }
            LogEventPayload::ConnectionClose { reason } => {
                out.extend_from_slice(&reason.to_le_bytes());
            }
            LogEventPayload::NodeAttach { node_name } => {
                write_string16(&mut out, node_name)?;
            }
            LogEventPayload::NodeDefinitionRejected {
                address,
                encoded_size,
                logical_size,
                encoding,
                stage,
                detected_error,
                intended_nack,
                file_name,
            } => {
                out.extend_from_slice(&address.to_le_bytes());
                out.extend_from_slice(&encoded_size.to_le_bytes());
                out.extend_from_slice(&logical_size.to_le_bytes());
                out.extend_from_slice(&encoding.to_le_bytes());
                out.extend_from_slice(&stage.to_le_bytes());
                out.extend_from_slice(&detected_error.to_le_bytes());
                out.extend_from_slice(&intended_nack.to_le_bytes());
                write_string16(&mut out, file_name)?;
            }
            LogEventPayload::FilePublish {
                address,
                size,
                file_type,
                digest_type,
                digest,
                file_name,
            } => {
                out.extend_from_slice(&address.to_le_bytes());
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(&file_type.to_le_bytes());
                out.extend_from_slice(&digest_type.to_le_bytes());
                out.extend_from_slice(digest);
                write_string16(&mut out, file_name)?;
            }
            LogEventPayload::FileWrite { offset, data } => {
                out.extend_from_slice(&offset.to_le_bytes());
                out.extend_from_slice(data);
            }
            LogEventPayload::ProviderChange {
                old_connection_id,
                old_port_id,
                reason,
                policy,
                old_node_name,
                new_node_name,
                port_name,
            } => {
                out.extend_from_slice(&old_connection_id.to_le_bytes());
                out.extend_from_slice(&old_port_id.to_le_bytes());
                out.push(*reason);
                out.push(*policy);
                out.extend_from_slice(&0u16.to_le_bytes());
                write_string16(&mut out, old_node_name)?;
                write_string16(&mut out, new_node_name)?;
                write_string16(&mut out, port_name)?;
            }
            LogEventPayload::EventsDropped {
                first_dropped_sequence,
                dropped_count,
            } => {
                out.extend_from_slice(&first_dropped_sequence.to_le_bytes());
                out.extend_from_slice(&dropped_count.to_le_bytes());
            }
            LogEventPayload::StreamEnd { status } => {
                out.extend_from_slice(&status.to_le_bytes());
            }
            LogEventPayload::Unknown { raw_payload, .. } => {
                out.extend_from_slice(raw_payload);
            }
        }
        Ok(out)
    }

    /// Decodes one complete `server.log` `FileStream` block or `.apxlog` record.
    pub fn decode(data: &[u8]) -> Result<Self> {
        if data.len() < LOG_EVENT_HEADER_SIZE {
            return Err(ApxError::protocol(
                ErrorCode::InvalidMsg,
                format!(
                    "truncated log event header ({} bytes, need {LOG_EVENT_HEADER_SIZE})",
                    data.len()
                ),
            ));
        }

        let mut r = WireReader::new(data);
        let event_type = r.read_u16()?;
        let flags = r.read_u16()?;
        let sequence = r.read_u64()?;
        let timestamp_ns = r.read_u64()?;
        let connection_id = r.read_u32()?;
        let object_id = r.read_u32()?;

        let header = LogEventHeader {
            event_type,
            flags,
            sequence,
            timestamp_ns,
            connection_id,
            object_id,
        };

        let payload = match event_type {
            0x0001 => {
                let format_major = r.read_u16()?;
                let format_minor = r.read_u16()?;
                let clock_id = r.read_u16()?;
                let _reserved = r.read_u16()?;
                let start_unix_ns = r.read_u64()?;
                let mut stream_id = [0u8; 16];
                stream_id.copy_from_slice(r.take_bytes(16)?);
                let server_version = r.read_string16()?;
                LogEventPayload::StreamBegin {
                    format_major,
                    format_minor,
                    clock_id,
                    start_unix_ns,
                    stream_id,
                    server_version,
                }
            }
            0x0002 => LogEventPayload::SnapshotEnd,
            0x0010 => {
                let connection_type = r.read_u8()?;
                let state = r.read_u8()?;
                let _reserved = r.read_u16()?;
                let tag = r.read_string16()?;
                let endpoint = r.read_string16()?;
                LogEventPayload::ConnectionCreate {
                    connection_type,
                    state,
                    tag,
                    endpoint,
                }
            }
            0x0011 => LogEventPayload::ConnectionClose {
                reason: r.read_u32()?,
            },
            0x0020 => LogEventPayload::NodeAttach {
                node_name: r.read_string16()?,
            },
            0x0021 => LogEventPayload::NodeDetach,
            0x0022 => {
                let address = r.read_u32()?;
                let encoded_size = r.read_u32()?;
                let logical_size = r.read_u32()?;
                let encoding = r.read_u16()?;
                let stage = r.read_u16()?;
                let detected_error = r.read_u32()?;
                let intended_nack = r.read_u32()?;
                let file_name = r.read_string16()?;
                LogEventPayload::NodeDefinitionRejected {
                    address,
                    encoded_size,
                    logical_size,
                    encoding,
                    stage,
                    detected_error,
                    intended_nack,
                    file_name,
                }
            }
            0x0030 => {
                let address = r.read_u32()?;
                let size = r.read_u32()?;
                let file_type = r.read_u16()?;
                let digest_type = r.read_u16()?;
                let mut digest = [0u8; SHA256_SIZE];
                digest.copy_from_slice(r.take_bytes(SHA256_SIZE)?);
                let file_name = r.read_string16()?;
                LogEventPayload::FilePublish {
                    address,
                    size,
                    file_type,
                    digest_type,
                    digest,
                    file_name,
                }
            }
            0x0031 => LogEventPayload::FileRevoke,
            0x0032 => LogEventPayload::FileOpen,
            0x0033 => LogEventPayload::FileClose,
            0x0034 => {
                let offset = r.read_u32()?;
                let data = r.take_rest().to_vec();
                LogEventPayload::FileWrite { offset, data }
            }
            0x0050 => {
                let old_connection_id = r.read_u32()?;
                let old_port_id = r.read_u32()?;
                let reason = r.read_u8()?;
                let policy = r.read_u8()?;
                let _reserved = r.read_u16()?;
                let old_node_name = r.read_string16()?;
                let new_node_name = r.read_string16()?;
                let port_name = r.read_string16()?;
                LogEventPayload::ProviderChange {
                    old_connection_id,
                    old_port_id,
                    reason,
                    policy,
                    old_node_name,
                    new_node_name,
                    port_name,
                }
            }
            0x00FE => LogEventPayload::EventsDropped {
                first_dropped_sequence: r.read_u64()?,
                dropped_count: r.read_u64()?,
            },
            0x00FF => LogEventPayload::StreamEnd {
                status: r.read_u32()?,
            },
            other => LogEventPayload::Unknown {
                event_type: other,
                raw_payload: r.take_rest().to_vec(),
            },
        };

        Ok(Self { header, payload })
    }
}

/// 64-byte header of an `.apxlog` v1.0 binary capture container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApxLogHeader {
    pub major_version: u16,
    pub minor_version: u16,
    pub header_size: u32,
    pub flags: u32,
    pub capture_start_unix_ns: u64,
    pub capture_end_unix_ns: u64,
    pub record_count: u64,
    pub index_offset: u64,
    pub data_offset: u64,
}

impl Default for ApxLogHeader {
    fn default() -> Self {
        Self {
            major_version: 1,
            minor_version: 0,
            header_size: APXLOG_HEADER_SIZE as u32,
            flags: 0,
            capture_start_unix_ns: 0,
            capture_end_unix_ns: 0,
            record_count: 0,
            index_offset: 0,
            data_offset: APXLOG_HEADER_SIZE as u64,
        }
    }
}

impl ApxLogHeader {
    /// Returns `true` if bit 0 (`FINALIZED`) is set in `flags`.
    pub const fn is_finalized(&self) -> bool {
        (self.flags & APXLOG_FLAG_FINALIZED) != 0
    }

    /// Serializes this header into its 64-byte little-endian binary layout.
    pub fn encode(&self) -> [u8; APXLOG_HEADER_SIZE] {
        let mut out = [0u8; APXLOG_HEADER_SIZE];
        out[0..8].copy_from_slice(&APXLOG_MAGIC);
        out[8..10].copy_from_slice(&self.major_version.to_le_bytes());
        out[10..12].copy_from_slice(&self.minor_version.to_le_bytes());
        out[12..16].copy_from_slice(&self.header_size.to_le_bytes());
        out[16..20].copy_from_slice(&self.flags.to_le_bytes());
        // bytes 20..24 reserved zero
        out[24..32].copy_from_slice(&self.capture_start_unix_ns.to_le_bytes());
        out[32..40].copy_from_slice(&self.capture_end_unix_ns.to_le_bytes());
        out[40..48].copy_from_slice(&self.record_count.to_le_bytes());
        out[48..56].copy_from_slice(&self.index_offset.to_le_bytes());
        out[56..64].copy_from_slice(&self.data_offset.to_le_bytes());
        out
    }

    /// Parses and validates a 64-byte `.apxlog` container header.
    pub fn decode(data: &[u8]) -> Result<Self> {
        if data.len() < APXLOG_HEADER_SIZE {
            return Err(ApxError::protocol(
                ErrorCode::InvalidHeader,
                format!("truncated .apxlog header ({} bytes)", data.len()),
            ));
        }
        if data[0..8] != APXLOG_MAGIC {
            return Err(ApxError::protocol(
                ErrorCode::InvalidHeader,
                "invalid .apxlog magic bytes",
            ));
        }
        let mut r = WireReader::new(&data[8..APXLOG_HEADER_SIZE]);
        let major_version = r.read_u16()?;
        let minor_version = r.read_u16()?;
        let header_size = r.read_u32()?;
        let flags = r.read_u32()?;
        let _reserved = r.read_u32()?;
        let capture_start_unix_ns = r.read_u64()?;
        let capture_end_unix_ns = r.read_u64()?;
        let record_count = r.read_u64()?;
        let index_offset = r.read_u64()?;
        let data_offset = r.read_u64()?;

        if major_version != 1 {
            return Err(ApxError::Version {
                found: format!("{major_version}.{minor_version}"),
                expected: "1.x".into(),
            });
        }
        if (header_size as usize) < APXLOG_HEADER_SIZE
            || (data_offset as usize) < APXLOG_HEADER_SIZE
        {
            return Err(ApxError::protocol(
                ErrorCode::InvalidHeader,
                "invalid .apxlog header_size or data_offset",
            ));
        }

        Ok(Self {
            major_version,
            minor_version,
            header_size,
            flags,
            capture_start_unix_ns,
            capture_end_unix_ns,
            record_count,
            index_offset,
            data_offset,
        })
    }
}

/// Streaming sequential reader for `.apxlog` v1.0 capture containers.
///
/// Reads the 64-byte container header on creation and then decodes each
/// canonical `NumHeader32`-framed [`LogEvent`] record on demand.
#[derive(Debug)]
pub struct ApxLogReader<R> {
    inner: R,
    header: ApxLogHeader,
    position: u64,
    records_read: u64,
}

impl<R: Read> ApxLogReader<R> {
    /// Opens an `.apxlog` container by reading and validating its 64-byte header.
    pub fn new(mut inner: R) -> Result<Self> {
        let mut hdr_bytes = [0u8; APXLOG_HEADER_SIZE];
        inner.read_exact(&mut hdr_bytes)?;
        let header = ApxLogHeader::decode(&hdr_bytes)?;
        let mut position = APXLOG_HEADER_SIZE as u64;
        if header.data_offset > position {
            let skip = usize::try_from(header.data_offset - position)
                .map_err(|_| ApxError::Code(ErrorCode::InvalidHeader))?;
            let mut pad = vec![0u8; skip];
            inner.read_exact(&mut pad)?;
            position = header.data_offset;
        }
        Ok(Self {
            inner,
            header,
            position,
            records_read: 0,
        })
    }

    /// Returns the parsed `.apxlog` container header.
    pub const fn header(&self) -> &ApxLogHeader {
        &self.header
    }

    /// Returns the number of records read so far.
    pub const fn records_read(&self) -> u64 {
        self.records_read
    }

    /// Reads the next raw `NumHeader32`-framed event record, returning `Ok(None)` at EOF
    /// (or at `index_offset` when an index trailer is present).
    pub fn next_raw_record(&mut self) -> Result<Option<Vec<u8>>> {
        if self.header.index_offset > 0 && self.position >= self.header.index_offset {
            return Ok(None);
        }

        let mut first = [0u8; 1];
        match self.inner.read(&mut first)? {
            0 => return Ok(None),
            1 => {}
            _ => unreachable!(),
        }

        let record_len = if (first[0] & 0x80) == 0 {
            self.position += 1;
            let (_, val) = decode32(&first).ok_or_else(|| {
                ApxError::protocol(ErrorCode::InvalidHeader, "invalid short NumHeader32")
            })?;
            val as usize
        } else {
            let mut rest = [0u8; 3];
            self.inner.read_exact(&mut rest)?;
            let hdr = [first[0], rest[0], rest[1], rest[2]];
            self.position += 4;
            let (_, val) = decode32(&hdr).ok_or_else(|| {
                ApxError::protocol(ErrorCode::InvalidHeader, "invalid long NumHeader32")
            })?;
            val as usize
        };

        let mut payload = vec![0u8; record_len];
        self.inner.read_exact(&mut payload)?;
        self.position += record_len as u64;
        self.records_read += 1;
        Ok(Some(payload))
    }

    /// Reads and decodes the next [`LogEvent`] from the capture container.
    pub fn next_event(&mut self) -> Result<Option<LogEvent>> {
        match self.next_raw_record()? {
            Some(raw) => Ok(Some(LogEvent::decode(&raw)?)),
            None => Ok(None),
        }
    }
}

/// Writer for creating `.apxlog` v1.0 binary capture containers.
#[derive(Debug)]
pub struct ApxLogWriter<W> {
    inner: W,
    header: ApxLogHeader,
}

impl<W: Write + Seek> ApxLogWriter<W> {
    /// Creates a new `.apxlog` v1.0 writer and writes the initial 64-byte header.
    pub fn new(mut inner: W, capture_start_unix_ns: u64) -> Result<Self> {
        let header = ApxLogHeader {
            capture_start_unix_ns,
            ..ApxLogHeader::default()
        };
        inner.write_all(&header.encode())?;
        Ok(Self { inner, header })
    }

    /// Appends one raw event payload prefixed with a canonical `NumHeader32` length.
    pub fn write_raw_record(&mut self, event_bytes: &[u8]) -> Result<()> {
        let len =
            u32::try_from(event_bytes.len()).map_err(|_| ApxError::Code(ErrorCode::MsgTooLarge))?;
        let hdr = encode32(len)?;
        self.inner.write_all(&hdr)?;
        self.inner.write_all(event_bytes)?;
        self.header.record_count += 1;
        Ok(())
    }

    /// Encodes and appends one [`LogEvent`].
    pub fn write_event(&mut self, event: &LogEvent) -> Result<()> {
        let raw = event.encode()?;
        self.write_raw_record(&raw)
    }

    /// Rewrites the 64-byte header with `capture_end_unix_ns`, final `record_count`,
    /// and [`APXLOG_FLAG_FINALIZED`], returning the underlying writer.
    pub fn finalize(mut self, capture_end_unix_ns: u64) -> Result<W> {
        self.header.capture_end_unix_ns = capture_end_unix_ns;
        self.header.flags |= APXLOG_FLAG_FINALIZED;
        self.inner.seek(SeekFrom::Start(0))?;
        self.inner.write_all(&self.header.encode())?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn diag_requests_and_responses_round_trip() {
        let req = DiagRequest::new(
            42,
            DiagRequestPayload::SubscribePorts(vec![
                PortSelector {
                    node_name: "Engine".into(),
                    port_name: "Rpm".into(),
                },
                PortSelector {
                    node_name: "Body".into(),
                    port_name: "DoorOpen".into(),
                },
            ]),
        )
        .with_flags(DIAG_REQ_FLAG_SEND_INITIAL);

        let encoded = req.encode().unwrap();
        let decoded = DiagRequest::decode(&encoded).unwrap();
        assert_eq!(decoded, req);

        // Build a synthetic GET_SERVER_INFO response matching monitor.rst wire layout.
        let mut resp_bytes = Vec::new();
        resp_bytes.extend_from_slice(&1u32.to_le_bytes()); // request_id
        resp_bytes.extend_from_slice(&(DiagOpcode::GetServerInfo as u16).to_le_bytes());
        resp_bytes.extend_from_slice(&0u16.to_le_bytes()); // flags
        resp_bytes.extend_from_slice(&0u32.to_le_bytes()); // status = OK
        resp_bytes.extend_from_slice(&0u16.to_le_bytes()); // protocol_minor
        resp_bytes.extend_from_slice(&0u16.to_le_bytes()); // reserved
        resp_bytes.extend_from_slice(&1_700_000_000_000_000_000u64.to_le_bytes());
        resp_bytes.extend_from_slice(&5_000_000_000u64.to_le_bytes());
        resp_bytes.extend_from_slice(&3u32.to_le_bytes()); // connections
        resp_bytes.extend_from_slice(&2u32.to_le_bytes()); // nodes
        resp_bytes.extend_from_slice(&4u32.to_le_bytes()); // routes
        write_string16(&mut resp_bytes, "0.5.0").unwrap();

        let resp = DiagResponse::decode(&resp_bytes).unwrap();
        assert_eq!(
            resp.payload,
            DiagResponsePayload::ServerInfo(ServerInfo {
                protocol_minor: 0,
                server_start_unix_ns: 1_700_000_000_000_000_000,
                uptime_ns: 5_000_000_000,
                connection_count: 3,
                node_count: 2,
                route_count: 4,
                server_version: "0.5.0".into(),
            })
        );

        // Notification PORT_VALUE decoding
        let mut notif_bytes = Vec::new();
        notif_bytes.extend_from_slice(&7u32.to_le_bytes()); // subscription_id
        notif_bytes.extend_from_slice(&0x0001u16.to_le_bytes()); // PORT_VALUE
        notif_bytes.extend_from_slice(&DIAG_NOTIFY_FLAG_INITIAL_VALUE.to_le_bytes());
        notif_bytes.extend_from_slice(&99u64.to_le_bytes()); // sequence
        notif_bytes.extend_from_slice(&123_456u64.to_le_bytes()); // timestamp_ns
        notif_bytes.extend_from_slice(&10u32.to_le_bytes()); // node_id
        notif_bytes.extend_from_slice(&2u32.to_le_bytes()); // port_id
        notif_bytes.extend_from_slice(&[0x34, 0x12]); // serialized u16 value

        let notif = DiagNotification::decode(&notif_bytes).unwrap();
        assert!(notif.is_initial_value());
        assert_eq!(notif.subscription_id, 7);
        assert_eq!(notif.sequence, 99);
        assert_eq!(
            notif.payload,
            DiagNotificationPayload::PortValue {
                node_id: 10,
                port_id: 2,
                raw_value: vec![0x34, 0x12],
            }
        );
    }

    #[test]
    fn apxlog_container_and_structured_log_events_round_trip() {
        let events = vec![
            LogEvent {
                header: LogEventHeader {
                    event_type: 0x0001,
                    flags: 0,
                    sequence: 0,
                    timestamp_ns: 0,
                    connection_id: 0,
                    object_id: 0,
                },
                payload: LogEventPayload::StreamBegin {
                    format_major: 1,
                    format_minor: 0,
                    clock_id: 1,
                    start_unix_ns: 1_700_000_000_000_000_000,
                    stream_id: [0xAB; 16],
                    server_version: "0.5.0".into(),
                },
            },
            LogEvent {
                header: LogEventHeader {
                    event_type: 0x0020,
                    flags: LOG_EVENT_FLAG_SNAPSHOT,
                    sequence: 1,
                    timestamp_ns: 1_000,
                    connection_id: 5,
                    object_id: 12,
                },
                payload: LogEventPayload::NodeAttach {
                    node_name: "VehicleSpeed".into(),
                },
            },
            LogEvent {
                header: LogEventHeader {
                    event_type: 0x0034,
                    flags: LOG_EVENT_FLAG_SNAPSHOT | LOG_EVENT_FLAG_INITIAL_VALUE,
                    sequence: 2,
                    timestamp_ns: 2_000,
                    connection_id: 5,
                    object_id: 42,
                },
                payload: LogEventPayload::FileWrite {
                    offset: 0,
                    data: vec![1, 2, 3, 4],
                },
            },
            LogEvent {
                header: LogEventHeader {
                    event_type: 0x0002,
                    flags: 0,
                    sequence: 3,
                    timestamp_ns: 3_000,
                    connection_id: 0,
                    object_id: 0,
                },
                payload: LogEventPayload::SnapshotEnd,
            },
            LogEvent {
                header: LogEventHeader {
                    event_type: 0x00FE,
                    flags: 0,
                    sequence: 10,
                    timestamp_ns: 50_000,
                    connection_id: 0,
                    object_id: 0,
                },
                payload: LogEventPayload::EventsDropped {
                    first_dropped_sequence: 4,
                    dropped_count: 6,
                },
            },
            LogEvent {
                header: LogEventHeader {
                    event_type: 0x00FF,
                    flags: 0,
                    sequence: 11,
                    timestamp_ns: 60_000,
                    connection_id: 0,
                    object_id: 0,
                },
                payload: LogEventPayload::StreamEnd { status: 0 },
            },
        ];

        let mut writer =
            ApxLogWriter::new(Cursor::new(Vec::new()), 1_700_000_000_000_000_000).unwrap();
        for ev in &events {
            writer.write_event(ev).unwrap();
        }
        let buf = writer
            .finalize(1_700_000_001_000_000_000)
            .unwrap()
            .into_inner();

        let mut reader = ApxLogReader::new(Cursor::new(buf)).unwrap();
        assert!(reader.header().is_finalized());
        assert_eq!(reader.header().record_count, events.len() as u64);

        let mut decoded = Vec::new();
        while let Some(ev) = reader.next_event().unwrap() {
            decoded.push(ev);
        }
        assert_eq!(decoded, events);
    }
}
