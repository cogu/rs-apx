//! Transport-agnostic (Sans-I/O) RemoteFile v1.1 protocol state machine ([`FileManager`]).
//!
//! Handles the `RMFP/1.1` greeting handshake, file publication/revocation,
//! open/close lifecycle, outgoing chunk fragmentation, incoming frame extraction
//! and `MORE_BIT` fragment reassembly, and protocol error reporting with zero
//! OS socket dependencies.

use std::collections::VecDeque;

use crate::error::{ApxError, ErrorCode, Result};
use crate::numheader::NumHeaderFormat;
use crate::remotefile::file::File;
use crate::remotefile::file_map::FileMap;
use crate::remotefile::protocol::{
    CMD_AREA_SIZE, CMD_AREA_START_ADDRESS, Command, FileInfo, Greeting, INVALID_ADDRESS,
    decode_command, decode_data_message, encode_command_message, encode_greeting_message,
    encode_message,
};

/// Default maximum payload chunk size for outgoing fragmented file writes.
pub const DEFAULT_MAX_CHUNK_SIZE: usize = 1024;
/// Default maximum reassembled receive payload size (16 MiB).
pub const DEFAULT_MAX_RECEIVE_SIZE: usize = 16 * 1024 * 1024;

/// Events emitted by [`FileManager::feed`] and [`FileManager::reset_session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileManagerEvent {
    /// Server accepted the `RMFP/1.1` greeting and assigned a 32-bit `connection_id`.
    Connected { connection_id: u32 },
    /// Remote peer opened one of our local virtual files (caller should transmit initial data).
    LocalFileOpened { address: u32, name: String },
    /// Remote peer closed one of our local virtual files.
    LocalFileClosed { address: u32, name: String },
    /// Remote peer announced a new virtual file.
    RemoteFilePublished(FileInfo),
    /// Remote peer revoked a previously announced virtual file (or session reset cleared it).
    RemoteFileRevoked { address: u32, name: String },
    /// Remote peer completed writing `data` into an open remote file at `offset`.
    RemoteFileWritten {
        address: u32,
        name: String,
        offset: u32,
        data: Vec<u8>,
    },
    /// Remote peer sent a structured `RMF_CMD_NACK`.
    Nack { error_code: u32, node_name: String },
    /// Non-fatal RemoteFile protocol violation detected on incoming bytes.
    ProtocolError(String),
}

#[derive(Debug)]
struct FragmentReceiver {
    max_receive_size: usize,
    start_address: u32,
    buffer: Vec<u8>,
}

impl FragmentReceiver {
    fn new(max_receive_size: usize) -> Self {
        Self {
            max_receive_size,
            start_address: INVALID_ADDRESS,
            buffer: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.start_address = INVALID_ADDRESS;
        self.buffer.clear();
    }

    /// Processes one incoming binary write fragment.
    ///
    /// Returns `Ok(Some((start_address, assembled_bytes)))` on final packet (`more_bit == false`),
    /// or `Ok(None)` while accumulating fragments (`more_bit == true`).
    fn write(
        &mut self,
        address: u32,
        data: &[u8],
        more_bit: bool,
    ) -> Result<Option<(u32, Vec<u8>)>> {
        if self.start_address == INVALID_ADDRESS {
            if data.len() > self.max_receive_size {
                return Err(ApxError::protocol(
                    ErrorCode::MsgTooLarge,
                    format!(
                        "write size {} exceeds max receive size {}",
                        data.len(),
                        self.max_receive_size
                    ),
                ));
            }
            if !more_bit {
                return Ok(Some((address, data.to_vec())));
            }
            self.start_address = address;
            self.buffer.clear();
            self.buffer.extend_from_slice(data);
            return Ok(None);
        }

        let expected_address = self
            .start_address
            .checked_add(self.buffer.len() as u32)
            .ok_or(ApxError::Code(ErrorCode::InvalidAddress))?;
        if address != expected_address {
            self.reset();
            return Err(ApxError::protocol(
                ErrorCode::InvalidAddress,
                format!(
                    "non-contiguous fragment address: expected 0x{expected_address:X}, got 0x{address:X}"
                ),
            ));
        }

        if self.buffer.len() + data.len() > self.max_receive_size {
            self.reset();
            return Err(ApxError::protocol(
                ErrorCode::MsgTooLarge,
                format!(
                    "reassembled write exceeds max receive size {}",
                    self.max_receive_size
                ),
            ));
        }

        self.buffer.extend_from_slice(data);
        if more_bit {
            return Ok(None);
        }

        let start = self.start_address;
        let assembled = std::mem::take(&mut self.buffer);
        self.start_address = INVALID_ADDRESS;
        Ok(Some((start, assembled)))
    }
}

/// Decoupled, Sans-I/O RemoteFile v1.1 protocol state machine.
///
/// Outgoing framed wire packets are queued internally and retrieved with
/// [`FileManager::drain_outgoing`]; incoming wire bytes are fed into
/// [`FileManager::feed`], which returns structured [`FileManagerEvent`]s.
#[derive(Debug)]
pub struct FileManager {
    header_format: NumHeaderFormat,
    max_chunk_size: usize,
    local_files: FileMap,
    remote_files: FileMap,
    rx_stream: Vec<u8>,
    rx_fragments: FragmentReceiver,
    tx_queue: VecDeque<Vec<u8>>,
    connection_id: Option<u32>,
    is_connected: bool,
}

impl FileManager {
    /// Creates a new [`FileManager`] with the given [`NumHeaderFormat`].
    pub fn new(header_format: NumHeaderFormat) -> Self {
        Self {
            header_format,
            max_chunk_size: DEFAULT_MAX_CHUNK_SIZE,
            local_files: FileMap::new(false),
            remote_files: FileMap::new(true),
            rx_stream: Vec::new(),
            rx_fragments: FragmentReceiver::new(DEFAULT_MAX_RECEIVE_SIZE),
            tx_queue: VecDeque::new(),
            connection_id: None,
            is_connected: false,
        }
    }

    /// Configures the maximum payload size per outgoing fragmented write chunk.
    pub fn with_max_chunk_size(mut self, max_chunk_size: usize) -> Result<Self> {
        if max_chunk_size == 0 {
            return Err(ApxError::Code(ErrorCode::InvalidArgument));
        }
        self.max_chunk_size = max_chunk_size;
        Ok(self)
    }

    /// Configures the maximum reassembled receive payload size.
    pub fn with_max_receive_size(mut self, max_receive_size: usize) -> Result<Self> {
        if max_receive_size == 0 {
            return Err(ApxError::Code(ErrorCode::InvalidArgument));
        }
        self.rx_fragments = FragmentReceiver::new(max_receive_size);
        Ok(self)
    }

    /// Returns the configured [`NumHeaderFormat`].
    pub const fn header_format(&self) -> NumHeaderFormat {
        self.header_format
    }

    /// Returns `true` once the server has accepted the `RMFP/1.1` handshake.
    pub const fn is_connected(&self) -> bool {
        self.is_connected
    }

    /// Returns the server-assigned 32-bit connection ID, or `None` before handshake.
    pub const fn connection_id(&self) -> Option<u32> {
        self.connection_id
    }

    /// Returns the local [`FileMap`].
    pub const fn local_files(&self) -> &FileMap {
        &self.local_files
    }

    /// Returns the remote [`FileMap`].
    pub const fn remote_files(&self) -> &FileMap {
        &self.remote_files
    }

    /// Drains all queued outgoing wire frames ready to transmit over a transport.
    pub fn drain_outgoing(&mut self) -> Vec<Vec<u8>> {
        self.tx_queue.drain(..).collect()
    }

    /// Returns `true` if there are queued outgoing wire frames waiting to be sent.
    pub fn has_outgoing(&self) -> bool {
        !self.tx_queue.is_empty()
    }

    /// Resets per-session state and queues the `RMFP/1.1` greeting frame.
    pub fn start_handshake(&mut self) -> Result<Vec<FileManagerEvent>> {
        let events = self.reset_session();
        let greeting = Greeting::new(self.header_format);
        let frame = encode_greeting_message(&greeting, self.header_format)?;
        self.tx_queue.push_back(frame);
        Ok(events)
    }

    /// Resets per-session state while preserving registered local files.
    ///
    /// Local files are marked closed (ready for re-publication on reconnect),
    /// remote files are cleared and reported as [`FileManagerEvent::RemoteFileRevoked`],
    /// and receive/transmit buffers are flushed.
    pub fn reset_session(&mut self) -> Vec<FileManagerEvent> {
        self.is_connected = false;
        self.connection_id = None;
        self.rx_stream.clear();
        self.rx_fragments.reset();
        self.tx_queue.clear();

        let mut events = Vec::new();
        for local_file in self.local_files.iter_mut() {
            if local_file.close() {
                events.push(FileManagerEvent::LocalFileClosed {
                    address: local_file.address(),
                    name: local_file.name().to_owned(),
                });
            }
        }
        for mut remote_file in self.remote_files.clear() {
            remote_file.close();
            events.push(FileManagerEvent::RemoteFileRevoked {
                address: remote_file.address(),
                name: remote_file.name().to_owned(),
            });
        }
        events
    }

    /// Registers a local virtual file and queues `PublishFile` immediately if connected.
    pub fn create_local_file(&mut self, file_info: FileInfo) -> Result<FileInfo> {
        let resolved = self.local_files.add(file_info)?.file_info().clone();
        if self.is_connected {
            self.queue_command(&Command::PublishFile(resolved.clone()))?;
        }
        Ok(resolved)
    }

    /// Removes a local virtual file and queues `RevokeFile` if connected.
    pub fn revoke_local_file(&mut self, address: u32) -> Result<Option<File>> {
        let removed = self.local_files.remove(address);
        if let Some(ref f) = removed
            && self.is_connected
        {
            self.queue_command(&Command::RevokeFile {
                address: f.address(),
            })?;
        }
        Ok(removed)
    }

    /// Marks a mapped remote file open and queues `OpenFile` to the peer.
    pub fn open_remote_file(&mut self, address: u32) -> Result<()> {
        if !self.is_connected {
            return Err(ApxError::Code(ErrorCode::NotConnected));
        }
        let remote = self
            .remote_files
            .find_by_start_address_mut(address)
            .ok_or(ApxError::Code(ErrorCode::FileNotFound))?;
        remote.open();
        self.queue_command(&Command::OpenFile { address })
    }

    /// Marks a mapped remote file closed and queues `CloseFile` if connected.
    pub fn close_remote_file(&mut self, address: u32) -> Result<()> {
        let remote = self
            .remote_files
            .find_by_start_address_mut(address)
            .ok_or(ApxError::Code(ErrorCode::FileNotFound))?;
        remote.close();
        if self.is_connected {
            self.queue_command(&Command::CloseFile { address })?;
        }
        Ok(())
    }

    /// Queues a write to an open local file, fragmenting payloads larger than `max_chunk_size`.
    ///
    /// Returns `Ok(true)` if frames were queued, or `Ok(false)` if disconnected
    /// or the remote peer has not opened the local file.
    pub fn write_local_file(&mut self, address: u32, offset: u32, data: &[u8]) -> Result<bool> {
        let local = self
            .local_files
            .find_by_start_address(address)
            .ok_or(ApxError::Code(ErrorCode::FileNotFound))?;

        let end = u64::from(offset) + data.len() as u64;
        if end > u64::from(local.size()) {
            return Err(ApxError::BufferBoundary {
                needed: data.len(),
                remaining: local.size().saturating_sub(offset) as usize,
            });
        }

        if !self.is_connected || !local.is_open() {
            return Ok(false);
        }

        let base_addr = local.address() + offset;
        if data.is_empty() {
            let frame = encode_message(base_addr, &[], false, self.header_format)?;
            self.tx_queue.push_back(frame);
            return Ok(true);
        }

        let mut pos = 0usize;
        while pos < data.len() {
            let end_pos = (pos + self.max_chunk_size).min(data.len());
            let more_bit = end_pos < data.len();
            let frame = encode_message(
                base_addr + pos as u32,
                &data[pos..end_pos],
                more_bit,
                self.header_format,
            )?;
            self.tx_queue.push_back(frame);
            pos = end_pos;
        }
        Ok(true)
    }

    /// Queues an `RMF_CMD_NACK` command.
    pub fn send_nack(&mut self, error_code: u32, name: impl Into<String>) -> Result<()> {
        self.queue_command(&Command::Nack {
            error_code,
            name: name.into(),
        })
    }

    /// Feeds raw incoming wire bytes into the state machine and returns all resulting events.
    pub fn feed(&mut self, data: &[u8]) -> Vec<FileManagerEvent> {
        if !data.is_empty() {
            self.rx_stream.extend_from_slice(data);
        }

        let mut events = Vec::new();
        let mut consumed_total = 0usize;

        while consumed_total < self.rx_stream.len() {
            let slice = &self.rx_stream[consumed_total..];
            let Some((frame_len, payload)) = self.header_format.decode_frame(slice) else {
                break;
            };
            let payload_owned = payload.to_vec();
            consumed_total += frame_len;
            self.process_frame(&payload_owned, &mut events);
        }

        if consumed_total > 0 {
            self.rx_stream.drain(..consumed_total);
        }
        events
    }

    fn queue_command(&mut self, cmd: &Command) -> Result<()> {
        let frame = encode_command_message(cmd, self.header_format)?;
        self.tx_queue.push_back(frame);
        Ok(())
    }

    fn publish_local_files(&mut self, events: &mut Vec<FileManagerEvent>) {
        let infos: Vec<FileInfo> = self
            .local_files
            .iter()
            .map(|f| f.file_info().clone())
            .collect();
        for info in infos {
            if let Err(err) = self.queue_command(&Command::PublishFile(info)) {
                events.push(FileManagerEvent::ProtocolError(format!(
                    "failed to encode PublishFile: {err}"
                )));
            }
        }
    }

    fn process_frame(&mut self, payload: &[u8], events: &mut Vec<FileManagerEvent>) {
        let (addr_hdr, body) = match decode_data_message(payload) {
            Ok(parts) => parts,
            Err(err) => {
                events.push(FileManagerEvent::ProtocolError(format!(
                    "invalid binary message header: {err}"
                )));
                return;
            }
        };

        // Normative Rule 2: Control Area writes must target exact base 0x3FFFFC00, <= 1024 B.
        if addr_hdr.address == CMD_AREA_START_ADDRESS {
            if addr_hdr.more_bit {
                events.push(FileManagerEvent::ProtocolError(
                    "fragmented Control Area command is not permitted".into(),
                ));
                return;
            }
            if body.len() > CMD_AREA_SIZE {
                events.push(FileManagerEvent::ProtocolError(format!(
                    "Control Area write exceeds {CMD_AREA_SIZE} bytes"
                )));
                return;
            }
            self.process_command(body, events);
            return;
        }

        if addr_hdr.address > CMD_AREA_START_ADDRESS {
            events.push(FileManagerEvent::ProtocolError(format!(
                "illegal Control Area write at non-base address 0x{:X}",
                addr_hdr.address
            )));
            return;
        }

        // Normative Rule 1: Data Area writes must target an open mapped remote file within bounds.
        self.process_data_write(addr_hdr.address, body, addr_hdr.more_bit, events);
    }

    fn process_command(&mut self, body: &[u8], events: &mut Vec<FileManagerEvent>) {
        let cmd = match decode_command(body) {
            Ok(c) => c,
            Err(err) => {
                events.push(FileManagerEvent::ProtocolError(format!(
                    "invalid control command: {err}"
                )));
                return;
            }
        };

        match cmd {
            Command::AcceptHeader { connection_id } => {
                self.connection_id = Some(connection_id);
                self.is_connected = true;
                self.publish_local_files(events);
                events.push(FileManagerEvent::Connected { connection_id });
            }
            Command::PublishFile(info) => match self.remote_files.add(info) {
                Ok(remote) => {
                    events.push(FileManagerEvent::RemoteFilePublished(
                        remote.file_info().clone(),
                    ));
                }
                Err(err) => {
                    events.push(FileManagerEvent::ProtocolError(format!(
                        "failed to map remote file: {err}"
                    )));
                }
            },
            Command::RevokeFile { address } => match self.remote_files.remove(address) {
                Some(mut removed) => {
                    removed.close();
                    events.push(FileManagerEvent::RemoteFileRevoked {
                        address: removed.address(),
                        name: removed.name().to_owned(),
                    });
                }
                None => {
                    events.push(FileManagerEvent::ProtocolError(format!(
                        "revoke for unknown remote file at 0x{address:X}"
                    )));
                }
            },
            Command::OpenFile { address } => {
                match self.local_files.find_by_start_address_mut(address) {
                    Some(local) => {
                        if local.open() {
                            events.push(FileManagerEvent::LocalFileOpened {
                                address: local.address(),
                                name: local.name().to_owned(),
                            });
                        }
                    }
                    None => {
                        events.push(FileManagerEvent::ProtocolError(format!(
                            "open request for unknown local file at 0x{address:X}"
                        )));
                    }
                }
            }
            Command::CloseFile { address } => {
                match self.local_files.find_by_start_address_mut(address) {
                    Some(local) => {
                        if local.close() {
                            events.push(FileManagerEvent::LocalFileClosed {
                                address: local.address(),
                                name: local.name().to_owned(),
                            });
                        }
                    }
                    None => {
                        events.push(FileManagerEvent::ProtocolError(format!(
                            "close request for unknown local file at 0x{address:X}"
                        )));
                    }
                }
            }
            Command::Nack { error_code, name } => {
                events.push(FileManagerEvent::Nack {
                    error_code,
                    node_name: name,
                });
            }
            Command::HeartbeatRequest => {
                let _ = self.queue_command(&Command::HeartbeatResponse);
            }
            Command::PingRequest {
                address,
                timestamp_sec,
                timestamp_msec,
            } => {
                let _ = self.queue_command(&Command::PingResponse {
                    address,
                    timestamp_sec,
                    timestamp_msec,
                });
            }
            Command::Ack | Command::HeartbeatResponse | Command::PingResponse { .. } => {}
        }
    }

    fn process_data_write(
        &mut self,
        address: u32,
        body: &[u8],
        more_bit: bool,
        events: &mut Vec<FileManagerEvent>,
    ) {
        let assembled = match self.rx_fragments.write(address, body, more_bit) {
            Ok(Some(pair)) => pair,
            Ok(None) => return,
            Err(err) => {
                events.push(FileManagerEvent::ProtocolError(err.to_string()));
                return;
            }
        };

        let (start_addr, full_data) = assembled;
        let Some(remote) = self.remote_files.find_by_address(start_addr) else {
            events.push(FileManagerEvent::ProtocolError(format!(
                "write to unmapped remote address 0x{start_addr:X}"
            )));
            return;
        };
        if !remote.is_open() {
            events.push(FileManagerEvent::ProtocolError(format!(
                "write to unopened remote file '{}'",
                remote.name()
            )));
            return;
        }
        if !remote.address_in_range(start_addr, full_data.len()) {
            events.push(FileManagerEvent::ProtocolError(format!(
                "write at 0x{start_addr:X} ({} bytes) exceeds bounds of '{}'",
                full_data.len(),
                remote.name()
            )));
            return;
        }

        let offset = start_addr - remote.address();
        events.push(FileManagerEvent::RemoteFileWritten {
            address: remote.address(),
            name: remote.name().to_owned(),
            offset,
            data: full_data,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_publishes_local_files_and_handles_open_and_fragmented_writes() {
        let mut fm = FileManager::new(NumHeaderFormat::Bits32)
            .with_max_chunk_size(4)
            .unwrap();
        let out_info = fm
            .create_local_file(FileInfo::new("Demo.out", 10).unwrap())
            .unwrap();
        assert!(!fm.has_outgoing());

        // Start handshake -> greeting frame queued
        fm.start_handshake().unwrap();
        let tx = fm.drain_outgoing();
        assert_eq!(tx.len(), 1);
        let (_, greeting_payload) = NumHeaderFormat::Bits32.decode_frame(&tx[0]).unwrap();
        assert_eq!(
            Greeting::decode(greeting_payload).unwrap(),
            Greeting::new(NumHeaderFormat::Bits32)
        );

        // Server responds with ACCEPT_HEADER(connection_id = 7)
        let accept = encode_command_message(
            &Command::AcceptHeader { connection_id: 7 },
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        let events = fm.feed(&accept);
        assert_eq!(
            events,
            vec![FileManagerEvent::Connected { connection_id: 7 }]
        );
        assert!(fm.is_connected());
        assert_eq!(fm.connection_id(), Some(7));

        // Client automatically queued PublishFile for Demo.out
        let tx = fm.drain_outgoing();
        assert_eq!(tx.len(), 1);

        // Writes before server opens Demo.out return Ok(false)
        assert!(!fm.write_local_file(out_info.address, 0, b"123456").unwrap());

        // Server opens Demo.out
        let open_cmd = encode_command_message(
            &Command::OpenFile {
                address: out_info.address,
            },
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        let events = fm.feed(&open_cmd);
        assert_eq!(
            events,
            vec![FileManagerEvent::LocalFileOpened {
                address: out_info.address,
                name: "Demo.out".into(),
            }]
        );

        // Write 10 bytes with max_chunk_size=4 -> 3 fragmented frames (4, 4, 2)
        assert!(
            fm.write_local_file(out_info.address, 0, b"0123456789")
                .unwrap()
        );
        let tx = fm.drain_outgoing();
        assert_eq!(tx.len(), 3);

        // Feed those 3 fragments into a second FileManager with Demo.out mapped as remote & open!
        let mut peer = FileManager::new(NumHeaderFormat::Bits32);
        peer.feed(&accept);
        let pub_cmd = encode_command_message(
            &Command::PublishFile(out_info.clone()),
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        let pub_events = peer.feed(&pub_cmd);
        assert_eq!(
            pub_events,
            vec![FileManagerEvent::RemoteFilePublished(out_info.clone())]
        );
        peer.open_remote_file(out_info.address).unwrap();

        // Feed fragments byte-by-byte to stress stream framing + fragment reassembly
        let mut stream = Vec::new();
        for frame in tx {
            stream.extend_from_slice(&frame);
        }
        let mut collected = Vec::new();
        for b in stream {
            collected.extend(peer.feed(&[b]));
        }
        assert_eq!(
            collected,
            vec![FileManagerEvent::RemoteFileWritten {
                address: out_info.address,
                name: "Demo.out".into(),
                offset: 0,
                data: b"0123456789".to_vec(),
            }]
        );
    }

    #[test]
    fn enforces_normative_control_and_data_area_rules() {
        let mut fm = FileManager::new(NumHeaderFormat::Bits32);

        // Rule 1: write to unmapped data address rejected
        let bad_data = encode_message(0x0010, b"hi", false, NumHeaderFormat::Bits32).unwrap();
        let events = fm.feed(&bad_data);
        assert!(matches!(
            events.as_slice(),
            [FileManagerEvent::ProtocolError(_)]
        ));

        // Rule 2: write to non-base Control Area address rejected
        let bad_ctrl = encode_message(
            CMD_AREA_START_ADDRESS + 4,
            b"1234",
            false,
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        let events = fm.feed(&bad_ctrl);
        assert!(matches!(
            events.as_slice(),
            [FileManagerEvent::ProtocolError(_)]
        ));

        // Structured NACK reported cleanly
        let nack = encode_command_message(
            &Command::Nack {
                error_code: 61,
                name: "Mismatch".into(),
            },
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        let events = fm.feed(&nack);
        assert_eq!(
            events,
            vec![FileManagerEvent::Nack {
                error_code: 61,
                node_name: "Mismatch".into(),
            }]
        );

        // Heartbeat & Ping automatically reply
        let hb =
            encode_command_message(&Command::HeartbeatRequest, NumHeaderFormat::Bits32).unwrap();
        fm.feed(&hb);
        let tx = fm.drain_outgoing();
        assert_eq!(tx.len(), 1);
        let (_, payload) = NumHeaderFormat::Bits32.decode_frame(&tx[0]).unwrap();
        let (_, body) = decode_data_message(payload).unwrap();
        assert_eq!(decode_command(body).unwrap(), Command::HeartbeatResponse);
    }
}
