//! Compiled runtime handles ([`PortInstance`] and [`NodeInstance`]) binding
//! APX nodes to RemoteFile virtual files.

use std::collections::HashMap;

use crate::PortType;
use crate::error::{ApxError, ErrorCode, Result};
use crate::model::{Node, Port};
use crate::remotefile::{ApxFileType, FileInfo, FileManager, infer_apx_file_type};
use crate::runtime::byte_port_map::BytePortMap;
use crate::runtime::node_data::{NodeData, PORT_COUNT_ENTRY_SIZE};
use crate::value::Value;
use crate::vm::{Compiler, ProgramType, VirtualMachine};
use crate::writer::Writer;

/// Runtime notification produced when incoming `.in`, `.cin`, or `.cout` bytes are processed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeEvent {
    /// A require port received updated data from `<Node>.in`.
    RequirePortData {
        node_name: String,
        port_id: usize,
        port_name: String,
        value: Value,
    },
    /// A provide or require port's connection count changed in `<Node>.cout` or `<Node>.cin`.
    PortCountChanged {
        node_name: String,
        port_type: PortType,
        port_id: usize,
        port_name: String,
        count: u16,
    },
}

/// Compiled runtime descriptor for a single provide or require port.
#[derive(Debug, Clone)]
pub struct PortInstance {
    pub port_id: usize,
    pub port_type: PortType,
    pub name: String,
    pub data_offset: usize,
    pub data_size: usize,
    pub pack_program: Vec<u8>,
    pub unpack_program: Vec<u8>,
    pub is_dynamic: bool,
    pub is_queued: bool,
    /// Queue capacity (`Q[n]`) when `is_queued == true`, otherwise `0`.
    pub queue_length: u32,
    /// Serialized byte size of one element when `is_queued == true`, otherwise `data_size`.
    pub element_size: usize,
}

impl PortInstance {
    /// Returns `true` if this is a provide port (`P"..."`).
    pub const fn is_provide(&self) -> bool {
        matches!(self.port_type, PortType::Provide)
    }

    /// Returns `true` if this is a require port (`R"..."`).
    pub const fn is_require(&self) -> bool {
        matches!(self.port_type, PortType::Require)
    }

    /// Returns this port's byte offset in `.cout` or `.cin`.
    pub const fn count_offset(&self) -> usize {
        self.port_id * PORT_COUNT_ENTRY_SIZE
    }
}

/// Live runtime instance of a compiled APX node with `.apx`, `.out`, `.in`, `.cout`, `.cin` state.
#[derive(Debug)]
pub struct NodeInstance {
    model_node: Node,
    provide_ports: Vec<PortInstance>,
    require_ports: Vec<PortInstance>,
    provide_byte_map: BytePortMap,
    require_byte_map: BytePortMap,
    port_lookup: HashMap<String, (PortType, usize)>,
    node_data: NodeData,
    definition_address: Option<u32>,
    out_address: Option<u32>,
    in_address: Option<u32>,
    cout_address: Option<u32>,
    cin_address: Option<u32>,
}

impl NodeInstance {
    /// Compiles `model_node` (finalizing it if not yet finalized), computes byte offsets,
    /// serializes canonical `APX/1.3` definition bytes, and initializes port buffers.
    pub fn new(mut model_node: Node) -> Result<Self> {
        if !model_node.is_finalized {
            model_node.finalize(true)?;
        }

        let (provide_ports, provide_byte_map) = compile_port_list(&model_node.provide_ports)?;
        let (require_ports, require_byte_map) = compile_port_list(&model_node.require_ports)?;

        let mut port_lookup = HashMap::with_capacity(provide_ports.len() + require_ports.len());
        for p in &provide_ports {
            port_lookup.insert(p.name.clone(), (PortType::Provide, p.port_id));
        }
        for p in &require_ports {
            port_lookup.insert(p.name.clone(), (PortType::Require, p.port_id));
        }

        let definition_text = Writer::new().write_str(&model_node)?;
        let node_data = NodeData::new(
            definition_text.into_bytes(),
            provide_byte_map.total_size(),
            require_byte_map.total_size(),
            provide_ports.len(),
            require_ports.len(),
        );

        // Populate initial port values into `.out` and `.in` (queued ports start empty with count = 0).
        for (inst, model_port) in provide_ports.iter().zip(model_node.provide_ports.iter()) {
            if !inst.is_queued
                && let Some(init_val) = &model_port.proper_init_value
            {
                node_data.write_provide_port(inst, init_val)?;
            }
        }
        for (inst, model_port) in require_ports.iter().zip(model_node.require_ports.iter()) {
            if !inst.is_queued
                && let Some(init_val) = &model_port.proper_init_value
            {
                node_data.init_require_port(inst, init_val)?;
            }
        }

        Ok(Self {
            model_node,
            provide_ports,
            require_ports,
            provide_byte_map,
            require_byte_map,
            port_lookup,
            node_data,
            definition_address: None,
            out_address: None,
            in_address: None,
            cout_address: None,
            cin_address: None,
        })
    }

    /// Returns the node name.
    pub fn name(&self) -> &str {
        &self.model_node.name
    }

    /// Returns the underlying finalized semantic [`Node`].
    pub const fn model_node(&self) -> &Node {
        &self.model_node
    }

    /// Returns the backing thread-safe [`NodeData`].
    pub const fn node_data(&self) -> &NodeData {
        &self.node_data
    }

    /// Returns compiled provide ports indexed by `port_id`.
    pub fn provide_ports(&self) -> &[PortInstance] {
        &self.provide_ports
    }

    /// Returns compiled require ports indexed by `port_id`.
    pub fn require_ports(&self) -> &[PortInstance] {
        &self.require_ports
    }

    /// Returns the `.out` [`BytePortMap`].
    pub const fn provide_byte_map(&self) -> &BytePortMap {
        &self.provide_byte_map
    }

    /// Returns the `.in` [`BytePortMap`].
    pub const fn require_byte_map(&self) -> &BytePortMap {
        &self.require_byte_map
    }

    /// Returns the local `<Node>.apx` address once attached to a [`FileManager`].
    pub const fn definition_address(&self) -> Option<u32> {
        self.definition_address
    }

    /// Returns the local `<Node>.out` address once attached (if provide ports exist).
    pub const fn out_address(&self) -> Option<u32> {
        self.out_address
    }

    /// Looks up a port (provide or require) by name.
    pub fn find_port(&self, name: &str) -> Option<&PortInstance> {
        let &(port_type, port_id) = self.port_lookup.get(name)?;
        match port_type {
            PortType::Provide => self.provide_ports.get(port_id),
            PortType::Require => self.require_ports.get(port_id),
        }
    }

    /// Registers `<Node>.apx` and (if non-empty) `<Node>.out` with `file_manager`.
    pub fn attach_to_file_manager(&mut self, file_manager: &mut FileManager) -> Result<()> {
        let apx_size = u32::try_from(self.node_data.definition_bytes().len())
            .map_err(|_| ApxError::Code(ErrorCode::FileTooLarge))?;
        let apx_info = FileInfo::new(format!("{}.apx", self.name()), apx_size)?;
        let assigned_apx = file_manager.create_local_file(apx_info)?;
        self.definition_address = Some(assigned_apx.address);

        let out_size = self.node_data.out_size();
        if out_size > 0 {
            let out_size_u32 =
                u32::try_from(out_size).map_err(|_| ApxError::Code(ErrorCode::FileTooLarge))?;
            let out_info = FileInfo::new(format!("{}.out", self.name()), out_size_u32)?;
            let assigned_out = file_manager.create_local_file(out_info)?;
            self.out_address = Some(assigned_out.address);
        }
        Ok(())
    }

    /// Transmits initial `.apx` or `.out` contents when the server opens one of this node's
    /// local files. Returns `Ok(true)` if `address` belonged to this node.
    pub fn handle_local_file_opened(
        &self,
        address: u32,
        file_manager: &mut FileManager,
    ) -> Result<bool> {
        if self.definition_address == Some(address) {
            file_manager.write_local_file(address, 0, self.node_data.definition_bytes())?;
            return Ok(true);
        }
        if self.out_address == Some(address) {
            let snapshot = self.node_data.read_out_snapshot();
            file_manager.write_local_file(address, 0, &snapshot)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Binds and opens a server-published `.in`, `.cout`, or `.cin` file belonging to this node.
    pub fn handle_remote_file_published(
        &mut self,
        file_info: &FileInfo,
        file_manager: &mut FileManager,
    ) -> Result<bool> {
        let size = file_info.size as usize;
        match infer_apx_file_type(&file_info.name) {
            ApxFileType::ProvidePortCount if size == self.node_data.cout_size() => {
                self.cout_address = Some(file_info.address);
                file_manager.open_remote_file(file_info.address)?;
                Ok(true)
            }
            ApxFileType::RequirePortCount if size == self.node_data.cin_size() => {
                self.cin_address = Some(file_info.address);
                file_manager.open_remote_file(file_info.address)?;
                Ok(true)
            }
            ApxFileType::RequirePortData if size == self.node_data.in_size() => {
                self.in_address = Some(file_info.address);
                file_manager.open_remote_file(file_info.address)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Processes a completed remote write to `<Node>.in`, `<Node>.cout`, or `<Node>.cin`,
    /// returning any resulting [`NodeEvent`]s.
    pub fn handle_remote_file_written(
        &self,
        address: u32,
        offset: u32,
        data: &[u8],
    ) -> Result<Vec<NodeEvent>> {
        let offset_usize = offset as usize;

        if self.in_address == Some(address) {
            self.node_data.write_in_data(offset_usize, data)?;
            let affected = self.require_byte_map.lookup_range(offset_usize, data.len());
            let mut events = Vec::with_capacity(affected.len());
            for port_id in affected {
                let port = &self.require_ports[port_id];
                let value = self.node_data.read_port(port)?;
                events.push(NodeEvent::RequirePortData {
                    node_name: self.name().to_owned(),
                    port_id,
                    port_name: port.name.clone(),
                    value,
                });
            }
            return Ok(events);
        }

        if self.cout_address == Some(address) {
            let changes = self.node_data.update_cout_data(offset_usize, data)?;
            return Ok(changes
                .into_iter()
                .map(|(port_id, count)| NodeEvent::PortCountChanged {
                    node_name: self.name().to_owned(),
                    port_type: PortType::Provide,
                    port_id,
                    port_name: self.provide_ports[port_id].name.clone(),
                    count,
                })
                .collect());
        }

        if self.cin_address == Some(address) {
            let changes = self.node_data.update_cin_data(offset_usize, data)?;
            return Ok(changes
                .into_iter()
                .map(|(port_id, count)| NodeEvent::PortCountChanged {
                    node_name: self.name().to_owned(),
                    port_type: PortType::Require,
                    port_id,
                    port_name: self.require_ports[port_id].name.clone(),
                    count,
                })
                .collect());
        }

        Ok(Vec::new())
    }

    /// Clears a revoked remote file handle and resets `.cout`/`.cin` counts if applicable.
    pub fn handle_remote_file_revoked(&mut self, address: u32) -> Vec<NodeEvent> {
        if self.in_address == Some(address) {
            self.in_address = None;
            return Vec::new();
        }
        if self.cout_address == Some(address) {
            self.cout_address = None;
            return self
                .node_data
                .reset_cout_counts()
                .into_iter()
                .map(|(port_id, count)| NodeEvent::PortCountChanged {
                    node_name: self.name().to_owned(),
                    port_type: PortType::Provide,
                    port_id,
                    port_name: self.provide_ports[port_id].name.clone(),
                    count,
                })
                .collect();
        }
        if self.cin_address == Some(address) {
            self.cin_address = None;
            return self
                .node_data
                .reset_cin_counts()
                .into_iter()
                .map(|(port_id, count)| NodeEvent::PortCountChanged {
                    node_name: self.name().to_owned(),
                    port_type: PortType::Require,
                    port_id,
                    port_name: self.require_ports[port_id].name.clone(),
                    count,
                })
                .collect();
        }
        Vec::new()
    }

    /// Resets all `.cin` and `.cout` connection counts to `0`, returning events for changed ports.
    pub fn reset_connection_counts(&self) -> Vec<NodeEvent> {
        let mut events = Vec::new();
        for (port_id, count) in self.node_data.reset_cin_counts() {
            events.push(NodeEvent::PortCountChanged {
                node_name: self.name().to_owned(),
                port_type: PortType::Require,
                port_id,
                port_name: self.require_ports[port_id].name.clone(),
                count,
            });
        }
        for (port_id, count) in self.node_data.reset_cout_counts() {
            events.push(NodeEvent::PortCountChanged {
                node_name: self.name().to_owned(),
                port_type: PortType::Provide,
                port_id,
                port_name: self.provide_ports[port_id].name.clone(),
                count,
            });
        }
        events
    }

    /// Reads and unpacks the current value of a port by name.
    pub fn read_port(&self, port_name: &str) -> Result<Value> {
        let port = self.find_port(port_name).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::NotFound,
                format!("port '{port_name}' not found in node '{}'", self.name()),
            )
        })?;
        self.node_data.read_port(port)
    }

    /// Reads and unpacks a port by direction and integer `port_id`.
    pub fn read_port_by_id(&self, port_type: PortType, port_id: usize) -> Result<Value> {
        let port = match port_type {
            PortType::Provide => self.provide_ports.get(port_id),
            PortType::Require => self.require_ports.get(port_id),
        }
        .ok_or(ApxError::Code(ErrorCode::InvalidPortHandle))?;
        self.node_data.read_port(port)
    }

    /// Packs `value` into a provide port by name and queues a delta write if attached and open.
    pub fn write_port(
        &self,
        port_name: &str,
        value: &Value,
        file_manager: Option<&mut FileManager>,
    ) -> Result<Vec<u8>> {
        let port = self.find_port(port_name).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::NotFound,
                format!("port '{port_name}' not found in node '{}'", self.name()),
            )
        })?;
        self.write_port_instance(port, value, file_manager)
    }

    /// Packs `value` into a provide port by integer `port_id` and queues a delta write if open.
    pub fn write_provide_port_by_id(
        &self,
        port_id: usize,
        value: &Value,
        file_manager: Option<&mut FileManager>,
    ) -> Result<Vec<u8>> {
        let port = self
            .provide_ports
            .get(port_id)
            .ok_or(ApxError::Code(ErrorCode::InvalidPortHandle))?;
        self.write_port_instance(port, value, file_manager)
    }

    fn write_port_instance(
        &self,
        port: &PortInstance,
        value: &Value,
        file_manager: Option<&mut FileManager>,
    ) -> Result<Vec<u8>> {
        let packed = self.node_data.write_provide_port(port, value)?;
        if let (Some(fm), Some(out_addr)) = (file_manager, self.out_address) {
            fm.write_local_file(out_addr, port.data_offset as u32, &packed)?;
        }
        Ok(packed)
    }

    /// Appends one element to a queued provide port (`Q[n]`) and queues a delta write if open.
    pub fn push_queued_port(
        &self,
        port_name: &str,
        value: &Value,
        file_manager: Option<&mut FileManager>,
    ) -> Result<Vec<u8>> {
        let port = self.find_port(port_name).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::NotFound,
                format!("port '{port_name}' not found in node '{}'", self.name()),
            )
        })?;
        let packed = self.node_data.push_queued_provide_port(port, value)?;
        if let (Some(fm), Some(out_addr)) = (file_manager, self.out_address) {
            fm.write_local_file(out_addr, port.data_offset as u32, &packed)?;
        }
        Ok(packed)
    }

    /// Clears a queued provide port (`Q[n]`) and queues a delta write if open.
    pub fn clear_queued_port(
        &self,
        port_name: &str,
        file_manager: Option<&mut FileManager>,
    ) -> Result<Vec<u8>> {
        let port = self.find_port(port_name).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::NotFound,
                format!("port '{port_name}' not found in node '{}'", self.name()),
            )
        })?;
        let packed = self.node_data.clear_queued_provide_port(port)?;
        if let (Some(fm), Some(out_addr)) = (file_manager, self.out_address) {
            fm.write_local_file(out_addr, port.data_offset as u32, &packed)?;
        }
        Ok(packed)
    }

    /// Reads all queued elements from a queued provide or require port (`Q[n]`).
    pub fn read_queued_port(&self, port_name: &str) -> Result<Vec<Value>> {
        let port = self.find_port(port_name).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::NotFound,
                format!("port '{port_name}' not found in node '{}'", self.name()),
            )
        })?;
        self.node_data.read_queued_port(port)
    }

    /// Pops the oldest (FIFO) element from a queued port (`Q[n]`), returning `Ok(None)` if empty.
    pub fn pop_queued_port(&self, port_name: &str) -> Result<Option<Value>> {
        let port = self.find_port(port_name).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::NotFound,
                format!("port '{port_name}' not found in node '{}'", self.name()),
            )
        })?;
        self.node_data.pop_queued_port(port)
    }

    /// Returns the current connection count for `port_name` from `.cout` or `.cin`.
    pub fn get_port_count(&self, port_name: &str) -> Result<u16> {
        let port = self.find_port(port_name).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::NotFound,
                format!("port '{port_name}' not found in node '{}'", self.name()),
            )
        })?;
        if port.is_provide() {
            self.node_data.get_provide_port_count(port.port_id)
        } else {
            self.node_data.get_require_port_count(port.port_id)
        }
    }

    /// Returns `true` if at least one remote peer is connected to `port_name`.
    pub fn is_port_connected(&self, port_name: &str) -> Result<bool> {
        Ok(self.get_port_count(port_name)? > 0)
    }
}

fn compile_port_list(ports: &[Port]) -> Result<(Vec<PortInstance>, BytePortMap)> {
    let compiler = Compiler::new();
    let vm = VirtualMachine::new();
    let mut instances = Vec::with_capacity(ports.len());
    let mut sizes = Vec::with_capacity(ports.len());
    let mut offset = 0usize;

    for (port_id, model_port) in ports.iter().enumerate() {
        let pack_program = compiler.compile_port(model_port, ProgramType::Pack)?;
        let unpack_program = compiler.compile_port(model_port, ProgramType::Unpack)?;
        let header = vm.inspect_header(&pack_program)?;
        let data_size = header.max_data_size as usize;

        instances.push(PortInstance {
            port_id,
            port_type: model_port.port_type,
            name: model_port.name.clone(),
            data_offset: offset,
            data_size,
            pack_program,
            unpack_program,
            is_dynamic: header.is_dynamic,
            is_queued: header.is_queued,
            queue_length: header.queue_length,
            element_size: if header.is_queued {
                header.element_size as usize
            } else {
                data_size
            },
        });
        sizes.push(data_size);
        offset += data_size;
    }

    Ok((instances, BytePortMap::new(&sizes)))
}
