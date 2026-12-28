//! Transport-agnostic (Sans-I/O) RemoteFile v1.1 protocol state machine ([`FileManager`]).
//!
//! Handles the `RMFP/1.1` greeting handshake, file publication/revocation,
//! open/close lifecycle, outgoing chunk fragmentation, incoming frame extraction
//! and `MORE_BIT` fragment reassembly, and protocol error reporting with zero
//! OS socket dependencies.

use std::collections::{HashMap, VecDeque};

use crate::error::{ApxError, ErrorCode, Result};
use crate::numheader::NumHeaderFormat;
use crate::remotefile::file::File;
use crate::remotefile::file_map::FileMap;
use crate::remotefile::protocol::{
    CMD_AREA_SIZE, CMD_AREA_START_ADDRESS, Command, FileInfo, FileType, Greeting, INVALID_ADDRESS,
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
    /// Remote peer accepted or rejected opening a remote `FileStream` (`RMF_CMD_STREAM_OPEN_RSP`).
    RemoteStreamOpened {
        address: u32,
        name: String,
        status: u32,
        block_size: u32,
        window_blocks: u16,
    },
    /// One complete logical block was reassembled from an open remote `FileStream`.
    RemoteStreamBlock {
        address: u32,
        name: String,
        block_index: u64,
        data: Vec<u8>,
    },
    /// Remote peer opened one of our local `FileStream` files (`RMF_CMD_STREAM_OPEN`).
    LocalStreamOpened {
        address: u32,
        name: String,
        block_size: u32,
        window_blocks: u16,
    },
    /// Remote peer reported consumed blocks on one of our local `FileStream` files.
    LocalStreamWindowUpdated {
        address: u32,
        name: String,
        consumed_block_count: u64,
    },
    /// An active local or remote `FileStream` was aborted (`RMF_CMD_STREAM_ABORT`).
    StreamAborted {
        address: u32,
        name: String,
        is_remote: bool,
        status: u32,
    },
    /// Remote peer sent a structured `RMF_CMD_NACK`.
    Nack { error_code: u32, node_name: String },
    /// Non-fatal RemoteFile protocol violation detected on incoming bytes.
    ProtocolError(String),
}

#[derive(Debug, Clone)]
struct RemoteStreamState {
    requested_max_block_size: u32,
    requested_window_blocks: u16,
    opened: bool,
    block_size: u32,
    window_blocks: u16,
    received_blocks: u64,
    consumed_blocks: u64,
    last_sent_consumed_blocks: u64,
    in_progress_active: bool,
    in_progress_block: Vec<u8>,
}

#[derive(Debug, Clone)]
struct LocalStreamState {
    block_size: u32,
    window_blocks: u16,
    transmitted_blocks: u64,
    consumed_blocks: u64,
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
    remote_streams: HashMap<u32, RemoteStreamState>,
    local_streams: HashMap<u32, LocalStreamState>,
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
            remote_streams: HashMap::new(),
            local_streams: HashMap::new(),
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
        self.remote_streams.clear();
        self.local_streams.clear();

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
        self.local_streams.remove(&address);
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
        self.remote_streams.remove(&address);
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

    /// Requests opening a mapped remote `FileStream` (`FileType::Stream`) with
    /// negotiated block size and credit window (`RMF_CMD_STREAM_OPEN`).
    pub fn open_remote_stream(
        &mut self,
        address: u32,
        max_block_size: u32,
        window_blocks: u16,
    ) -> Result<()> {
        if !self.is_connected {
            return Err(ApxError::Code(ErrorCode::NotConnected));
        }
        if max_block_size == 0 || window_blocks == 0 {
            return Err(ApxError::Code(ErrorCode::InvalidArgument));
        }
        let remote = self
            .remote_files
            .find_by_start_address(address)
            .ok_or(ApxError::Code(ErrorCode::FileNotFound))?;
        if remote.file_info().file_type != FileType::Stream {
            return Err(ApxError::protocol(
                ErrorCode::InvalidArgument,
                format!("remote file '{}' is not a FileStream", remote.name()),
            ));
        }
        self.remote_streams.insert(
            address,
            RemoteStreamState {
                requested_max_block_size: max_block_size,
                requested_window_blocks: window_blocks,
                opened: false,
                block_size: 0,
                window_blocks: 0,
                received_blocks: 0,
                consumed_blocks: 0,
                last_sent_consumed_blocks: 0,
                in_progress_active: false,
                in_progress_block: Vec::new(),
            },
        );
        self.queue_command(&Command::StreamOpen {
            address,
            max_block_size,
            window_blocks,
            flags: 0,
        })
    }

    /// Marks `count` delivered blocks on an open remote `FileStream` as consumed by the
    /// application layer, automatically batching `RMF_CMD_STREAM_WINDOW_UPDATE` at >= 50%
    /// of the negotiated window (or when the window limit is reached).
    pub fn consume_remote_stream_blocks(&mut self, address: u32, count: u64) -> Result<bool> {
        let Some(state) = self.remote_streams.get_mut(&address) else {
            return Err(ApxError::Code(ErrorCode::FileNotFound));
        };
        if !state.opened {
            return Err(ApxError::Code(ErrorCode::InvalidState));
        }
        let new_consumed = state
            .consumed_blocks
            .checked_add(count)
            .ok_or(ApxError::Code(ErrorCode::InvalidArgument))?;
        if new_consumed > state.received_blocks {
            return Err(ApxError::protocol(
                ErrorCode::InvalidArgument,
                "cannot consume more stream blocks than received",
            ));
        }
        state.consumed_blocks = new_consumed;

        let threshold = (u64::from(state.window_blocks) / 2).max(1);
        let unacked = state.consumed_blocks - state.last_sent_consumed_blocks;
        let window_exhausted = state.received_blocks - state.last_sent_consumed_blocks
            >= u64::from(state.window_blocks);

        if self.is_connected && unacked > 0 && (unacked >= threshold || window_exhausted) {
            state.last_sent_consumed_blocks = state.consumed_blocks;
            let consumed = state.consumed_blocks;
            self.queue_command(&Command::StreamWindowUpdate {
                address,
                consumed_block_count: consumed,
            })?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Immediately queues an `RMF_CMD_STREAM_WINDOW_UPDATE` if any consumed blocks on the
    /// remote stream have not yet been acknowledged to the publisher.
    pub fn flush_remote_stream_window(&mut self, address: u32) -> Result<bool> {
        let Some(state) = self.remote_streams.get_mut(&address) else {
            return Err(ApxError::Code(ErrorCode::FileNotFound));
        };
        if !state.opened || !self.is_connected {
            return Ok(false);
        }
        if state.consumed_blocks > state.last_sent_consumed_blocks {
            state.last_sent_consumed_blocks = state.consumed_blocks;
            let consumed = state.consumed_blocks;
            self.queue_command(&Command::StreamWindowUpdate {
                address,
                consumed_block_count: consumed,
            })?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Aborts an active remote or local `FileStream` with a non-zero error `status`,
    /// discarding any partial block and resetting flow-control state (`RMF_CMD_STREAM_ABORT`).
    pub fn abort_stream(&mut self, address: u32, status: u32) -> Result<()> {
        if status == 0 {
            return Err(ApxError::Code(ErrorCode::InvalidArgument));
        }
        let mut found = false;
        if self.remote_streams.remove(&address).is_some() {
            if let Some(remote) = self.remote_files.find_by_start_address_mut(address) {
                remote.close();
            }
            found = true;
        }
        if self.local_streams.remove(&address).is_some() {
            if let Some(local) = self.local_files.find_by_start_address_mut(address) {
                local.close();
            }
            found = true;
        }
        if !found {
            return Err(ApxError::Code(ErrorCode::FileNotFound));
        }
        if self.is_connected {
            self.queue_command(&Command::StreamAbort { address, status })?;
        }
        Ok(())
    }

    /// Queues one complete logical block on an open local `FileStream`, enforcing both
    /// negotiated `block_size` and the credit window invariant
    /// `transmitted_blocks - consumed_blocks < window_blocks`.
    ///
    /// Returns `Ok(true)` if the block was queued, or `Ok(false)` if disconnected,
    /// not open, or the peer's receive credit window is currently full.
    pub fn write_local_stream_block(&mut self, address: u32, block: &[u8]) -> Result<bool> {
        let local_addr = {
            let local = self
                .local_files
                .find_by_start_address(address)
                .ok_or(ApxError::Code(ErrorCode::FileNotFound))?;
            if local.file_info().file_type != FileType::Stream {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidArgument,
                    format!("local file '{}' is not a FileStream", local.name()),
                ));
            }
            if !self.is_connected || !local.is_open() {
                return Ok(false);
            }
            local.address()
        };

        let Some(state) = self.local_streams.get(&address) else {
            return Ok(false);
        };
        if block.len() > state.block_size as usize {
            return Err(ApxError::BufferBoundary {
                needed: block.len(),
                remaining: state.block_size as usize,
            });
        }
        let in_flight = state
            .transmitted_blocks
            .saturating_sub(state.consumed_blocks);
        if in_flight >= u64::from(state.window_blocks) {
            return Ok(false);
        }

        if block.is_empty() {
            let frame = encode_message(local_addr, &[], false, self.header_format)?;
            self.tx_queue.push_back(frame);
        } else {
            let mut pos = 0usize;
            while pos < block.len() {
                let end_pos = (pos + self.max_chunk_size).min(block.len());
                let more_bit = end_pos < block.len();
                let frame = encode_message(
                    local_addr + pos as u32,
                    &block[pos..end_pos],
                    more_bit,
                    self.header_format,
                )?;
                self.tx_queue.push_back(frame);
                pos = end_pos;
            }
        }

        if let Some(state) = self.local_streams.get_mut(&address) {
            state.transmitted_blocks += 1;
        }
        Ok(true)
    }

    /// Returns the number of remaining transmit credits on an open local `FileStream`,
    /// or `None` if no local stream is open at `address`.
    pub fn local_stream_available_credits(&self, address: u32) -> Option<u64> {
        let state = self.local_streams.get(&address)?;
        let in_flight = state
            .transmitted_blocks
            .saturating_sub(state.consumed_blocks);
        Some(u64::from(state.window_blocks).saturating_sub(in_flight))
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
                    self.remote_streams.remove(&address);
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
                self.local_streams.remove(&address);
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
            Command::StreamOpen {
                address,
                max_block_size,
                window_blocks,
                ..
            } => {
                self.handle_stream_open(address, max_block_size, window_blocks, events);
            }
            Command::StreamOpenResponse {
                address,
                status,
                block_size,
                window_blocks,
                ..
            } => {
                self.handle_stream_open_response(
                    address,
                    status,
                    block_size,
                    window_blocks,
                    events,
                );
            }
            Command::StreamWindowUpdate {
                address,
                consumed_block_count,
            } => {
                self.handle_stream_window_update(address, consumed_block_count, events);
            }
            Command::StreamAbort { address, status } => {
                self.handle_stream_abort(address, status, events);
            }
        }
    }

    fn handle_stream_open(
        &mut self,
        address: u32,
        max_block_size: u32,
        window_blocks: u16,
        events: &mut Vec<FileManagerEvent>,
    ) {
        let Some(local) = self.local_files.find_by_start_address_mut(address) else {
            let _ = self.queue_command(&Command::StreamOpenResponse {
                address,
                status: ErrorCode::FileNotFound as u32,
                block_size: 0,
                window_blocks: 0,
                flags: 0,
            });
            return;
        };
        if local.file_info().file_type != FileType::Stream || local.size() == 0 {
            let _ = self.queue_command(&Command::StreamOpenResponse {
                address,
                status: ErrorCode::InvalidArgument as u32,
                block_size: 0,
                window_blocks: 0,
                flags: 0,
            });
            return;
        }
        let negotiated_block_size = local.size().min(max_block_size);
        let name = local.name().to_owned();
        local.open();
        self.local_streams.insert(
            address,
            LocalStreamState {
                block_size: negotiated_block_size,
                window_blocks,
                transmitted_blocks: 0,
                consumed_blocks: 0,
            },
        );
        let _ = self.queue_command(&Command::StreamOpenResponse {
            address,
            status: 0,
            block_size: negotiated_block_size,
            window_blocks,
            flags: 0,
        });
        events.push(FileManagerEvent::LocalStreamOpened {
            address,
            name,
            block_size: negotiated_block_size,
            window_blocks,
        });
    }

    fn handle_stream_open_response(
        &mut self,
        address: u32,
        status: u32,
        block_size: u32,
        window_blocks: u16,
        events: &mut Vec<FileManagerEvent>,
    ) {
        let Some(remote_info) = self
            .remote_files
            .find_by_start_address(address)
            .map(|f| (f.name().to_owned(), f.size()))
        else {
            events.push(FileManagerEvent::ProtocolError(format!(
                "StreamOpenResponse for unknown remote stream at 0x{address:X}"
            )));
            return;
        };
        let (name, file_size) = remote_info;

        let Some(state) = self.remote_streams.get_mut(&address) else {
            events.push(FileManagerEvent::ProtocolError(format!(
                "unexpected StreamOpenResponse for '{name}'"
            )));
            return;
        };

        if status != 0 {
            self.remote_streams.remove(&address);
            if let Some(remote) = self.remote_files.find_by_start_address_mut(address) {
                remote.close();
            }
            events.push(FileManagerEvent::RemoteStreamOpened {
                address,
                name,
                status,
                block_size: 0,
                window_blocks: 0,
            });
            return;
        }

        let max_allowed = file_size.min(state.requested_max_block_size);
        if block_size == 0
            || block_size > max_allowed
            || window_blocks == 0
            || window_blocks > state.requested_window_blocks
        {
            self.remote_streams.remove(&address);
            events.push(FileManagerEvent::ProtocolError(format!(
                "invalid negotiated FileStream parameters for '{name}' (block_size={block_size}, window={window_blocks})"
            )));
            return;
        }

        state.opened = true;
        state.block_size = block_size;
        state.window_blocks = window_blocks;
        if let Some(remote) = self.remote_files.find_by_start_address_mut(address) {
            remote.open();
        }
        events.push(FileManagerEvent::RemoteStreamOpened {
            address,
            name,
            status: 0,
            block_size,
            window_blocks,
        });
    }

    fn handle_stream_window_update(
        &mut self,
        address: u32,
        consumed_block_count: u64,
        events: &mut Vec<FileManagerEvent>,
    ) {
        let Some(state) = self.local_streams.get_mut(&address) else {
            events.push(FileManagerEvent::ProtocolError(format!(
                "StreamWindowUpdate for unknown local stream at 0x{address:X}"
            )));
            return;
        };
        if consumed_block_count < state.consumed_blocks
            || consumed_block_count > state.transmitted_blocks
        {
            events.push(FileManagerEvent::ProtocolError(format!(
                "invalid StreamWindowUpdate count {consumed_block_count} (consumed={}, transmitted={})",
                state.consumed_blocks, state.transmitted_blocks
            )));
            return;
        }
        state.consumed_blocks = consumed_block_count;
        if let Some(local) = self.local_files.find_by_start_address(address) {
            events.push(FileManagerEvent::LocalStreamWindowUpdated {
                address,
                name: local.name().to_owned(),
                consumed_block_count,
            });
        }
    }

    fn handle_stream_abort(
        &mut self,
        address: u32,
        status: u32,
        events: &mut Vec<FileManagerEvent>,
    ) {
        if self.remote_streams.remove(&address).is_some()
            && let Some(remote) = self.remote_files.find_by_start_address_mut(address)
        {
            let name = remote.name().to_owned();
            remote.close();
            events.push(FileManagerEvent::StreamAborted {
                address,
                name,
                is_remote: true,
                status,
            });
            return;
        }
        if self.local_streams.remove(&address).is_some()
            && let Some(local) = self.local_files.find_by_start_address_mut(address)
        {
            let name = local.name().to_owned();
            local.close();
            events.push(FileManagerEvent::StreamAborted {
                address,
                name,
                is_remote: false,
                status,
            });
            return;
        }
        events.push(FileManagerEvent::ProtocolError(format!(
            "StreamAbort for inactive stream at 0x{address:X}"
        )));
    }

    fn process_stream_write(
        &mut self,
        stream_start: u32,
        stream_name: String,
        address: u32,
        body: &[u8],
        more_bit: bool,
        events: &mut Vec<FileManagerEvent>,
    ) {
        let Some(state) = self.remote_streams.get_mut(&stream_start) else {
            events.push(FileManagerEvent::ProtocolError(format!(
                "write to unopened remote FileStream '{stream_name}'"
            )));
            return;
        };
        if !state.opened {
            events.push(FileManagerEvent::ProtocolError(format!(
                "write before StreamOpenResponse on '{stream_name}'"
            )));
            return;
        }

        let offset = (address - stream_start) as usize;
        let block_limit = state.block_size as usize;

        // Normative FileStream bounds rule: O <= BlockSize and L <= BlockSize - O.
        if offset > block_limit || body.len() > block_limit - offset {
            state.in_progress_active = false;
            state.in_progress_block.clear();
            events.push(FileManagerEvent::ProtocolError(format!(
                "oversized FileStream fragment on '{stream_name}' (offset={offset}, len={}, block_size={block_limit})",
                body.len()
            )));
            return;
        }

        let expected_offset = if state.in_progress_active {
            state.in_progress_block.len()
        } else {
            0
        };
        if offset != expected_offset {
            state.in_progress_active = false;
            state.in_progress_block.clear();
            events.push(FileManagerEvent::ProtocolError(format!(
                "non-contiguous FileStream fragment on '{stream_name}' (expected offset {expected_offset}, got {offset})"
            )));
            return;
        }

        state.in_progress_block.extend_from_slice(body);
        if more_bit {
            state.in_progress_active = true;
            return;
        }

        let data = std::mem::take(&mut state.in_progress_block);
        state.in_progress_active = false;
        let block_index = state.received_blocks;
        state.received_blocks += 1;
        events.push(FileManagerEvent::RemoteStreamBlock {
            address: stream_start,
            name: stream_name,
            block_index,
            data,
        });
    }

    fn process_data_write(
        &mut self,
        address: u32,
        body: &[u8],
        more_bit: bool,
        events: &mut Vec<FileManagerEvent>,
    ) {
        if let Some(remote) = self.remote_files.find_by_address(address)
            && remote.file_info().file_type == FileType::Stream
        {
            let stream_start = remote.address();
            let stream_name = remote.name().to_owned();
            self.process_stream_write(stream_start, stream_name, address, body, more_bit, events);
            return;
        }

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

    #[test]
    fn filestream_open_block_reassembly_flow_control_and_abort() {
        let mut server = FileManager::new(NumHeaderFormat::Bits32)
            .with_max_chunk_size(4)
            .unwrap();
        let mut client = FileManager::new(NumHeaderFormat::Bits32)
            .with_max_chunk_size(4)
            .unwrap();

        // Publish a 12-byte FileStream on the server side.
        let stream_info = server
            .create_local_file(
                FileInfo::new("server.log", 12)
                    .unwrap()
                    .with_file_type(FileType::Stream),
            )
            .unwrap();

        // Connect both sides.
        let accept = encode_command_message(
            &Command::AcceptHeader { connection_id: 1 },
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        server.feed(&accept);
        let pub_frames = server.drain_outgoing();
        client.feed(&accept);
        for f in pub_frames {
            client.feed(&f);
        }

        // Client opens stream with max_block_size=16, window=2 -> server negotiates block_size=12.
        client
            .open_remote_stream(stream_info.address, 16, 2)
            .unwrap();
        let mut srv_events = Vec::new();
        for f in client.drain_outgoing() {
            srv_events.extend(server.feed(&f));
        }
        assert_eq!(
            srv_events,
            vec![FileManagerEvent::LocalStreamOpened {
                address: stream_info.address,
                name: "server.log".into(),
                block_size: 12,
                window_blocks: 2,
            }]
        );

        let mut cli_events = Vec::new();
        for f in server.drain_outgoing() {
            cli_events.extend(client.feed(&f));
        }
        assert_eq!(
            cli_events,
            vec![FileManagerEvent::RemoteStreamOpened {
                address: stream_info.address,
                name: "server.log".into(),
                status: 0,
                block_size: 12,
                window_blocks: 2,
            }]
        );

        // Server sends 2 blocks (fills window=2); 3rd block must be throttled!
        assert!(
            server
                .write_local_stream_block(stream_info.address, b"BLOCK_ONE!")
                .unwrap()
        );
        assert!(
            server
                .write_local_stream_block(stream_info.address, b"TWO")
                .unwrap()
        );
        assert_eq!(
            server.local_stream_available_credits(stream_info.address),
            Some(0)
        );
        assert!(
            !server
                .write_local_stream_block(stream_info.address, b"THREE")
                .unwrap()
        );

        // Oversized block (> negotiated 12 bytes) fails with BufferBoundary.
        assert_eq!(
            server
                .write_local_stream_block(stream_info.address, &[0u8; 13])
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::BufferBoundary)
        );

        // Deliver fragmented blocks to client (block 1 = 10B -> 3 fragments; block 2 = 3B -> 1 fragment).
        let mut delivered = Vec::new();
        for f in server.drain_outgoing() {
            delivered.extend(client.feed(&f));
        }
        assert_eq!(
            delivered,
            vec![
                FileManagerEvent::RemoteStreamBlock {
                    address: stream_info.address,
                    name: "server.log".into(),
                    block_index: 0,
                    data: b"BLOCK_ONE!".to_vec(),
                },
                FileManagerEvent::RemoteStreamBlock {
                    address: stream_info.address,
                    name: "server.log".into(),
                    block_index: 1,
                    data: b"TWO".to_vec(),
                },
            ]
        );

        // Client consumes 1 block (>= 50% of window=2) -> automatic StreamWindowUpdate!
        assert!(
            client
                .consume_remote_stream_blocks(stream_info.address, 1)
                .unwrap()
        );
        let mut win_events = Vec::new();
        for f in client.drain_outgoing() {
            win_events.extend(server.feed(&f));
        }
        assert_eq!(
            win_events,
            vec![FileManagerEvent::LocalStreamWindowUpdated {
                address: stream_info.address,
                name: "server.log".into(),
                consumed_block_count: 1,
            }]
        );
        assert_eq!(
            server.local_stream_available_credits(stream_info.address),
            Some(1)
        );
        // Server can now send the 3rd block!
        assert!(
            server
                .write_local_stream_block(stream_info.address, b"THREE")
                .unwrap()
        );

        // Abort stream from client -> server sees StreamAborted.
        client
            .abort_stream(stream_info.address, ErrorCode::InvalidState as u32)
            .unwrap();
        let mut abort_events = Vec::new();
        for f in client.drain_outgoing() {
            abort_events.extend(server.feed(&f));
        }
        assert_eq!(
            abort_events,
            vec![FileManagerEvent::StreamAborted {
                address: stream_info.address,
                name: "server.log".into(),
                is_remote: false,
                status: ErrorCode::InvalidState as u32,
            }]
        );
    }
}
