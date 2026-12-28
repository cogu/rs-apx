//! Deterministic in-memory transport ([`TestConnection`]) for unit testing [`crate::Client`]
//! without OS sockets or sleeps.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::error::{ApxError, ErrorCode, Result};
use crate::numheader::NumHeaderFormat;
use crate::remotefile::protocol::{
    AddressHeader, Command, Greeting, decode_command, decode_data_message, encode_command_message,
    encode_message,
};
use crate::transport::{Transport, TransportEvent, TransportEventHandler};

#[derive(Default)]
struct TestConnState {
    connected: bool,
    handler: Option<TransportEventHandler>,
    sent_stream: Vec<u8>,
    sent_chunks: VecDeque<Vec<u8>>,
}

/// In-memory byte-pipe [`Transport`] for deterministic end-to-end client tests.
pub struct TestConnection {
    header_format: NumHeaderFormat,
    state: Mutex<TestConnState>,
}

impl std::fmt::Debug for TestConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestConnection")
            .field("header_format", &self.header_format)
            .field("connected", &self.is_connected())
            .finish()
    }
}

impl Default for TestConnection {
    fn default() -> Self {
        Self::new(NumHeaderFormat::Bits32)
    }
}

impl TestConnection {
    /// Creates a new [`TestConnection`] ready to connect using `header_format`.
    pub fn new(header_format: NumHeaderFormat) -> Self {
        Self {
            header_format,
            state: Mutex::new(TestConnState {
                connected: true,
                ..TestConnState::default()
            }),
        }
    }

    /// Wraps a new [`TestConnection`] in an [`Arc`] for passing directly to [`crate::Client::connect`].
    pub fn shared(header_format: NumHeaderFormat) -> Arc<Self> {
        Arc::new(Self::new(header_format))
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, TestConnState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Feeds raw bytes into the attached client as if received from a socket.
    pub fn receive_raw(&self, bytes: &[u8]) {
        let handler = self.lock_state().handler.clone();
        if let Some(cb) = handler {
            cb(TransportEvent::Data(bytes.to_vec()));
        }
    }

    /// Encodes and delivers a RemoteFile v1.1 control [`Command`] to the attached client.
    pub fn receive_command(&self, cmd: &Command) -> Result<()> {
        let frame = encode_command_message(cmd, self.header_format)?;
        self.receive_raw(&frame);
        Ok(())
    }

    /// Encodes and delivers a RemoteFile binary data write to the attached client.
    pub fn receive_data(&self, address: u32, payload: &[u8]) -> Result<()> {
        let frame = encode_message(address, payload, false, self.header_format)?;
        self.receive_raw(&frame);
        Ok(())
    }

    /// Simulates an unexpected disconnect event from the remote peer.
    pub fn simulate_disconnect(&self) {
        let handler = {
            let mut st = self.lock_state();
            st.connected = false;
            st.handler.clone()
        };
        if let Some(cb) = handler {
            cb(TransportEvent::Disconnected);
        }
    }

    /// Simulates a transport reconnect event.
    pub fn simulate_connect(&self) {
        let handler = {
            let mut st = self.lock_state();
            st.connected = true;
            st.handler.clone()
        };
        if let Some(cb) = handler {
            cb(TransportEvent::Connected);
        }
    }

    /// Pops the next raw chunk sent by the client, if any.
    pub fn pop_sent_chunk(&self) -> Option<Vec<u8>> {
        self.lock_state().sent_chunks.pop_front()
    }

    /// Pops and decodes the next complete NumHeader-framed payload sent by the client.
    pub fn pop_next_frame(&self) -> Option<Vec<u8>> {
        let mut st = self.lock_state();
        let (consumed, payload) = self.header_format.decode_frame(&st.sent_stream)?;
        let out = payload.to_vec();
        st.sent_stream.drain(..consumed);
        Some(out)
    }

    /// Pops and decodes the `RMFP/1.1` [`Greeting`] sent by the client.
    pub fn pop_sent_greeting(&self) -> Result<Greeting> {
        let payload = self
            .pop_next_frame()
            .ok_or_else(|| ApxError::protocol(ErrorCode::DataNotComplete, "no greeting sent"))?;
        Greeting::decode(&payload)
    }

    /// Pops and decodes the next binary message `(AddressHeader, data)` sent by the client.
    pub fn pop_next_message(&self) -> Result<(AddressHeader, Vec<u8>)> {
        let payload = self
            .pop_next_frame()
            .ok_or_else(|| ApxError::protocol(ErrorCode::DataNotComplete, "no message sent"))?;
        let (hdr, body) = decode_data_message(&payload)?;
        Ok((hdr, body.to_vec()))
    }

    /// Pops and decodes the next Control Area [`Command`] sent by the client.
    pub fn pop_next_command(&self) -> Result<Command> {
        let (_hdr, body) = self.pop_next_message()?;
        decode_command(&body)
    }
}

impl Transport for TestConnection {
    fn set_event_handler(&self, handler: Option<TransportEventHandler>) {
        self.lock_state().handler = handler;
    }

    fn start(&self) -> Result<()> {
        let handler = {
            let mut st = self.lock_state();
            st.connected = true;
            st.handler.clone()
        };
        if let Some(cb) = handler {
            cb(TransportEvent::Connected);
        }
        Ok(())
    }

    fn send(&self, data: Vec<u8>) -> Result<()> {
        let mut st = self.lock_state();
        if !st.connected {
            return Err(ApxError::Code(ErrorCode::NotConnected));
        }
        st.sent_stream.extend_from_slice(&data);
        st.sent_chunks.push_back(data);
        Ok(())
    }

    fn close(&self) {
        let mut st = self.lock_state();
        st.connected = false;
        st.handler = None;
    }

    fn is_connected(&self) -> bool {
        self.lock_state().connected
    }
}
