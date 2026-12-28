//! Thread-safe runtime data buffers (`.apx`, `.out`, `.in`, `.cout`, `.cin`) and
//! VM pack/unpack helpers ([`NodeData`]).

use std::sync::Mutex;

use crate::error::{ApxError, ErrorCode, Result};
use crate::runtime::node_instance::PortInstance;
use crate::value::Value;
use crate::vm::VirtualMachine;

/// Size in bytes of each per-port connection count entry in `.cout` and `.cin` (`u16` LE).
pub const PORT_COUNT_ENTRY_SIZE: usize = 2;

#[derive(Debug)]
struct NodeBuffers {
    out_buf: Vec<u8>,
    in_buf: Vec<u8>,
    cout_buf: Vec<u8>,
    cin_buf: Vec<u8>,
}

/// Thread-safe owner of a live node's `.apx`, `.out`, `.in`, `.cout`, and `.cin` buffers.
#[derive(Debug)]
pub struct NodeData {
    definition_bytes: Vec<u8>,
    num_provide_ports: usize,
    num_require_ports: usize,
    vm: VirtualMachine,
    buffers: Mutex<NodeBuffers>,
}

impl NodeData {
    /// Allocates zero-initialized runtime buffers for a compiled APX node.
    pub fn new(
        definition_bytes: Vec<u8>,
        out_size: usize,
        in_size: usize,
        num_provide_ports: usize,
        num_require_ports: usize,
    ) -> Self {
        Self {
            definition_bytes,
            num_provide_ports,
            num_require_ports,
            vm: VirtualMachine::new(),
            buffers: Mutex::new(NodeBuffers {
                out_buf: vec![0u8; out_size],
                in_buf: vec![0u8; in_size],
                cout_buf: vec![0u8; num_provide_ports * PORT_COUNT_ENTRY_SIZE],
                cin_buf: vec![0u8; num_require_ports * PORT_COUNT_ENTRY_SIZE],
            }),
        }
    }

    /// Returns the canonical UTF-8 `APX/1.3` definition bytes (`.apx`).
    pub fn definition_bytes(&self) -> &[u8] {
        &self.definition_bytes
    }

    /// Returns the size in bytes of the `.out` buffer.
    pub fn out_size(&self) -> usize {
        self.lock_buffers().out_buf.len()
    }

    /// Returns the size in bytes of the `.in` buffer.
    pub fn in_size(&self) -> usize {
        self.lock_buffers().in_buf.len()
    }

    /// Returns the size in bytes of the `.cout` buffer.
    pub const fn cout_size(&self) -> usize {
        self.num_provide_ports * PORT_COUNT_ENTRY_SIZE
    }

    /// Returns the size in bytes of the `.cin` buffer.
    pub const fn cin_size(&self) -> usize {
        self.num_require_ports * PORT_COUNT_ENTRY_SIZE
    }

    fn lock_buffers(&self) -> std::sync::MutexGuard<'_, NodeBuffers> {
        self.buffers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Packs `value` into a zero-initialized scratch slice of `port.data_size` bytes
    /// and writes it into `.out`, returning the packed bytes.
    pub fn write_provide_port(&self, port: &PortInstance, value: &Value) -> Result<Vec<u8>> {
        if !port.is_provide() {
            return Err(ApxError::protocol(
                ErrorCode::InvalidWrite,
                format!("cannot write provide data to require port '{}'", port.name),
            ));
        }
        let mut scratch = vec![0u8; port.data_size];
        self.vm.pack(&port.pack_program, value, &mut scratch)?;
        let end = port.data_offset + port.data_size;
        let mut bufs = self.lock_buffers();
        if end > bufs.out_buf.len() {
            return Err(ApxError::BufferBoundary {
                needed: port.data_size,
                remaining: bufs.out_buf.len().saturating_sub(port.data_offset),
            });
        }
        bufs.out_buf[port.data_offset..end].copy_from_slice(&scratch);
        Ok(scratch)
    }

    /// Packs an initial `value` into `.in` for a require port before server data arrives.
    pub fn init_require_port(&self, port: &PortInstance, value: &Value) -> Result<Vec<u8>> {
        if !port.is_require() {
            return Err(ApxError::protocol(
                ErrorCode::InvalidWrite,
                format!(
                    "cannot initialize require data on provide port '{}'",
                    port.name
                ),
            ));
        }
        let mut scratch = vec![0u8; port.data_size];
        self.vm.pack(&port.pack_program, value, &mut scratch)?;
        let end = port.data_offset + port.data_size;
        let mut bufs = self.lock_buffers();
        if end > bufs.in_buf.len() {
            return Err(ApxError::BufferBoundary {
                needed: port.data_size,
                remaining: bufs.in_buf.len().saturating_sub(port.data_offset),
            });
        }
        bufs.in_buf[port.data_offset..end].copy_from_slice(&scratch);
        Ok(scratch)
    }

    /// Reads and unpacks the current [`Value`] of a provide or require port.
    pub fn read_port(&self, port: &PortInstance) -> Result<Value> {
        let end = port.data_offset + port.data_size;
        let raw = {
            let bufs = self.lock_buffers();
            let src = if port.is_provide() {
                &bufs.out_buf
            } else {
                &bufs.in_buf
            };
            if end > src.len() {
                return Err(ApxError::BufferBoundary {
                    needed: port.data_size,
                    remaining: src.len().saturating_sub(port.data_offset),
                });
            }
            src[port.data_offset..end].to_vec()
        };
        self.vm.unpack(&port.unpack_program, &raw)
    }

    /// Returns a thread-safe snapshot copy of the entire `.out` buffer.
    pub fn read_out_snapshot(&self) -> Vec<u8> {
        self.lock_buffers().out_buf.clone()
    }

    /// Returns a thread-safe snapshot copy of the entire `.in` buffer.
    pub fn read_in_snapshot(&self) -> Vec<u8> {
        self.lock_buffers().in_buf.clone()
    }

    /// Writes raw bytes received from `<Node>.in` into the `.in` buffer.
    pub fn write_in_data(&self, offset: usize, data: &[u8]) -> Result<()> {
        let mut bufs = self.lock_buffers();
        let end = offset
            .checked_add(data.len())
            .ok_or(ApxError::Code(ErrorCode::BufferBoundary))?;
        if end > bufs.in_buf.len() {
            return Err(ApxError::BufferBoundary {
                needed: data.len(),
                remaining: bufs.in_buf.len().saturating_sub(offset),
            });
        }
        bufs.in_buf[offset..end].copy_from_slice(data);
        Ok(())
    }

    /// Applies an incoming `<Node>.cout` write and returns `(provide_port_id, new_count)`
    /// pairs for every provide port whose count changed.
    pub fn update_cout_data(&self, offset: usize, data: &[u8]) -> Result<Vec<(usize, u16)>> {
        let mut bufs = self.lock_buffers();
        update_count_buffer(&mut bufs.cout_buf, self.num_provide_ports, offset, data)
    }

    /// Applies an incoming `<Node>.cin` write and returns `(require_port_id, new_count)`
    /// pairs for every require port whose count changed.
    pub fn update_cin_data(&self, offset: usize, data: &[u8]) -> Result<Vec<(usize, u16)>> {
        let mut bufs = self.lock_buffers();
        update_count_buffer(&mut bufs.cin_buf, self.num_require_ports, offset, data)
    }

    /// Resets all non-zero provide-port counts in `.cout` to `0`, returning changed entries.
    pub fn reset_cout_counts(&self) -> Vec<(usize, u16)> {
        let mut bufs = self.lock_buffers();
        reset_count_buffer(&mut bufs.cout_buf, self.num_provide_ports)
    }

    /// Resets all non-zero require-port counts in `.cin` to `0`, returning changed entries.
    pub fn reset_cin_counts(&self) -> Vec<(usize, u16)> {
        let mut bufs = self.lock_buffers();
        reset_count_buffer(&mut bufs.cin_buf, self.num_require_ports)
    }

    /// Returns the current consumer count for provide port `port_id`.
    pub fn get_provide_port_count(&self, port_id: usize) -> Result<u16> {
        if port_id >= self.num_provide_ports {
            return Err(ApxError::Code(ErrorCode::InvalidPortHandle));
        }
        let bufs = self.lock_buffers();
        let off = port_id * PORT_COUNT_ENTRY_SIZE;
        Ok(u16::from_le_bytes([
            bufs.cout_buf[off],
            bufs.cout_buf[off + 1],
        ]))
    }

    /// Returns the current provider count for require port `port_id`.
    pub fn get_require_port_count(&self, port_id: usize) -> Result<u16> {
        if port_id >= self.num_require_ports {
            return Err(ApxError::Code(ErrorCode::InvalidPortHandle));
        }
        let bufs = self.lock_buffers();
        let off = port_id * PORT_COUNT_ENTRY_SIZE;
        Ok(u16::from_le_bytes([
            bufs.cin_buf[off],
            bufs.cin_buf[off + 1],
        ]))
    }
}

fn update_count_buffer(
    buf: &mut [u8],
    num_ports: usize,
    offset: usize,
    data: &[u8],
) -> Result<Vec<(usize, u16)>> {
    let end = offset
        .checked_add(data.len())
        .ok_or(ApxError::Code(ErrorCode::BufferBoundary))?;
    if end > buf.len() {
        return Err(ApxError::BufferBoundary {
            needed: data.len(),
            remaining: buf.len().saturating_sub(offset),
        });
    }
    if data.is_empty() || num_ports == 0 {
        return Ok(Vec::new());
    }

    let first_port = offset / PORT_COUNT_ENTRY_SIZE;
    let last_port = ((end - 1) / PORT_COUNT_ENTRY_SIZE).min(num_ports - 1);

    let old_counts: Vec<u16> = (first_port..=last_port)
        .map(|pid| {
            let off = pid * PORT_COUNT_ENTRY_SIZE;
            u16::from_le_bytes([buf[off], buf[off + 1]])
        })
        .collect();

    buf[offset..end].copy_from_slice(data);

    let mut changes = Vec::new();
    for (idx, pid) in (first_port..=last_port).enumerate() {
        let off = pid * PORT_COUNT_ENTRY_SIZE;
        let new_count = u16::from_le_bytes([buf[off], buf[off + 1]]);
        if new_count != old_counts[idx] {
            changes.push((pid, new_count));
        }
    }
    Ok(changes)
}

fn reset_count_buffer(buf: &mut [u8], num_ports: usize) -> Vec<(usize, u16)> {
    let mut changes = Vec::new();
    for pid in 0..num_ports {
        let off = pid * PORT_COUNT_ENTRY_SIZE;
        let old = u16::from_le_bytes([buf[off], buf[off + 1]]);
        if old != 0 {
            buf[off] = 0;
            buf[off + 1] = 0;
            changes.push((pid, 0));
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_cout_and_cin_diffs_and_resets() {
        let nd = NodeData::new(b"APX/1.3\nN\"T\"\n".to_vec(), 4, 4, 2, 3);
        assert_eq!(nd.cout_size(), 4);
        assert_eq!(nd.cin_size(), 6);

        let changes = nd.update_cout_data(0, &[1, 0, 0, 0]).unwrap();
        assert_eq!(changes, vec![(0, 1)]);
        assert_eq!(nd.get_provide_port_count(0).unwrap(), 1);
        assert_eq!(nd.get_provide_port_count(1).unwrap(), 0);

        // Writing same value produces no diff
        assert!(nd.update_cout_data(0, &[1, 0]).unwrap().is_empty());

        // Reset clears only non-zero entries
        assert_eq!(nd.reset_cout_counts(), vec![(0, 0)]);
        assert_eq!(nd.get_provide_port_count(0).unwrap(), 0);
    }
}
