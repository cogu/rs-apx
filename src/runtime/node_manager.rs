//! Multi-node runtime manager ([`NodeManager`]) routing RemoteFile events to [`NodeInstance`]s.

use std::collections::HashMap;

use crate::error::{ApxError, ErrorCode, Result};
use crate::model::Node;
use crate::parser::NodeParser;
use crate::remotefile::{FileManager, FileManagerEvent};
use crate::runtime::node_instance::{NodeEvent, NodeInstance, PortInstance};

/// Manages one or more attached [`NodeInstance`]s and routes [`FileManagerEvent`]s to them.
#[derive(Debug, Default)]
pub struct NodeManager {
    nodes: Vec<NodeInstance>,
    name_to_idx: HashMap<String, usize>,
}

impl NodeManager {
    /// Creates an empty [`NodeManager`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of attached nodes.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns `true` if no nodes are attached.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Returns all attached [`NodeInstance`]s.
    pub fn nodes(&self) -> &[NodeInstance] {
        &self.nodes
    }

    /// Returns the most recently attached [`NodeInstance`], if any.
    pub fn last_attached_node(&self) -> Option<&NodeInstance> {
        self.nodes.last()
    }

    /// Returns a mutable reference to the most recently attached [`NodeInstance`], if any.
    pub fn last_attached_node_mut(&mut self) -> Option<&mut NodeInstance> {
        self.nodes.last_mut()
    }

    /// Compiles and attaches a [`Node`], optionally registering its `.apx`/`.out` files
    /// with `file_manager`. Returns the node's index.
    pub fn attach_node(
        &mut self,
        node: Node,
        file_manager: Option<&mut FileManager>,
    ) -> Result<usize> {
        if self.name_to_idx.contains_key(&node.name) {
            return Err(ApxError::protocol(
                ErrorCode::NodeAlreadyExists,
                format!("node '{}' is already attached", node.name),
            ));
        }

        let mut instance = NodeInstance::new(node)?;
        if let Some(fm) = file_manager {
            instance.attach_to_file_manager(fm)?;
        }

        let idx = self.nodes.len();
        self.name_to_idx.insert(instance.name().to_owned(), idx);
        self.nodes.push(instance);
        Ok(idx)
    }

    /// Parses an `APX/1.3` definition string and attaches the resulting node.
    pub fn build_node(
        &mut self,
        apx_text: &str,
        file_manager: Option<&mut FileManager>,
    ) -> Result<usize> {
        let model_node = NodeParser::new().parse_str(apx_text)?;
        self.attach_node(model_node, file_manager)
    }

    /// Registers all currently attached nodes with `file_manager`.
    pub fn attach_all_to_file_manager(&mut self, file_manager: &mut FileManager) -> Result<()> {
        for node in &mut self.nodes {
            node.attach_to_file_manager(file_manager)?;
        }
        Ok(())
    }

    /// Looks up an attached [`NodeInstance`] by name.
    pub fn find_node(&self, name: &str) -> Option<&NodeInstance> {
        let &idx = self.name_to_idx.get(name)?;
        self.nodes.get(idx)
    }

    /// Looks up a mutable [`NodeInstance`] by name.
    pub fn find_node_mut(&mut self, name: &str) -> Option<&mut NodeInstance> {
        let &idx = self.name_to_idx.get(name)?;
        self.nodes.get_mut(idx)
    }

    /// Looks up a [`PortInstance`] by node name and port name.
    pub fn find_port(&self, node_name: &str, port_name: &str) -> Option<&PortInstance> {
        self.find_node(node_name)?.find_port(port_name)
    }

    /// Processes a batch of [`FileManagerEvent`]s, driving local file uploads,
    /// opening remote `.in`/`.cout`/`.cin` files, and collecting resulting [`NodeEvent`]s.
    pub fn process_file_manager_events(
        &mut self,
        events: &[FileManagerEvent],
        file_manager: &mut FileManager,
    ) -> Result<Vec<NodeEvent>> {
        let mut node_events = Vec::new();

        for event in events {
            match event {
                FileManagerEvent::LocalFileOpened { address, name } => {
                    if let Some(stem) = split_node_stem(name)
                        && let Some(node) = self.find_node(stem)
                    {
                        node.handle_local_file_opened(*address, file_manager)?;
                    }
                }
                FileManagerEvent::RemoteFilePublished(info) => {
                    if let Some(stem) = split_node_stem(&info.name)
                        && let Some(node) = self.find_node_mut(stem)
                    {
                        node.handle_remote_file_published(info, file_manager)?;
                    }
                }
                FileManagerEvent::RemoteFileWritten {
                    address,
                    name,
                    offset,
                    data,
                } => {
                    if let Some(stem) = split_node_stem(name)
                        && let Some(node) = self.find_node(stem)
                    {
                        let produced = node.handle_remote_file_written(*address, *offset, data)?;
                        node_events.extend(produced);
                    }
                }
                FileManagerEvent::RemoteFileRevoked { address, name } => {
                    if let Some(stem) = split_node_stem(name)
                        && let Some(node) = self.find_node_mut(stem)
                    {
                        node_events.extend(node.handle_remote_file_revoked(*address));
                    }
                }
                FileManagerEvent::Connected { .. }
                | FileManagerEvent::LocalFileClosed { .. }
                | FileManagerEvent::RemoteStreamOpened { .. }
                | FileManagerEvent::RemoteStreamBlock { .. }
                | FileManagerEvent::LocalStreamOpened { .. }
                | FileManagerEvent::LocalStreamWindowUpdated { .. }
                | FileManagerEvent::StreamAborted { .. }
                | FileManagerEvent::Nack { .. }
                | FileManagerEvent::ProtocolError(_) => {}
            }
        }

        Ok(node_events)
    }

    /// Resets `.cin` and `.cout` connection counts to `0` across all attached nodes.
    pub fn reset_connection_counts(&self) -> Vec<NodeEvent> {
        let mut events = Vec::new();
        for node in &self.nodes {
            events.extend(node.reset_connection_counts());
        }
        events
    }
}

fn split_node_stem(filename: &str) -> Option<&str> {
    let dot_idx = filename.rfind('.')?;
    if dot_idx == 0 {
        return None;
    }
    Some(&filename[..dot_idx])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PortType;
    use crate::numheader::NumHeaderFormat;
    use crate::remotefile::protocol::{Command, FileInfo, encode_command_message, encode_message};
    use crate::value::Value;

    #[test]
    fn full_runtime_handshake_data_and_count_lifecycle() {
        let apx_text = r#"APX/1.3
N"SimpleClient"
P"IsVehicleMoving"b:=0
R"VehicleSpeed"S:=0
"#;

        let mut fm = FileManager::new(NumHeaderFormat::Bits32);
        let mut nm = NodeManager::new();
        nm.build_node(apx_text, Some(&mut fm)).unwrap();

        // Handshake
        fm.start_handshake().unwrap();
        let _greeting = fm.drain_outgoing();
        let accept = encode_command_message(
            &Command::AcceptHeader { connection_id: 1 },
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        let ev = fm.feed(&accept);
        nm.process_file_manager_events(&ev, &mut fm).unwrap();
        let published = fm.drain_outgoing();
        assert_eq!(published.len(), 2); // SimpleClient.apx + SimpleClient.out

        // Server opens .apx and .out
        let node = nm.find_node("SimpleClient").unwrap();
        let apx_addr = node.definition_address().unwrap();
        let out_addr = node.out_address().unwrap();

        let open_apx = encode_command_message(
            &Command::OpenFile { address: apx_addr },
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        let open_out = encode_command_message(
            &Command::OpenFile { address: out_addr },
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        let mut open_stream = open_apx;
        open_stream.extend_from_slice(&open_out);
        let ev = fm.feed(&open_stream);
        nm.process_file_manager_events(&ev, &mut fm).unwrap();
        let initial_uploads = fm.drain_outgoing();
        assert_eq!(initial_uploads.len(), 2); // .apx text + initial .out byte (0x00)

        // Server publishes SimpleClient.in (2 bytes) and SimpleClient.cin (2 bytes)
        let in_info = FileInfo::new("SimpleClient.in", 2)
            .unwrap()
            .with_address(0x0000)
            .unwrap();
        let cin_info = FileInfo::new("SimpleClient.cin", 2)
            .unwrap()
            .with_address(0x0800_0000)
            .unwrap();
        let mut pub_stream = encode_command_message(
            &Command::PublishFile(in_info.clone()),
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        pub_stream.extend_from_slice(
            &encode_command_message(
                &Command::PublishFile(cin_info.clone()),
                NumHeaderFormat::Bits32,
            )
            .unwrap(),
        );
        let ev = fm.feed(&pub_stream);
        nm.process_file_manager_events(&ev, &mut fm).unwrap();
        // Client automatically queued OpenFile for both .in and .cin
        assert_eq!(fm.drain_outgoing().len(), 2);

        // Server writes VehicleSpeed = 120 (0x0078 LE) into .in and provider count = 1 into .cin
        let mut writes = encode_message(
            in_info.address,
            &[0x78, 0x00],
            false,
            NumHeaderFormat::Bits32,
        )
        .unwrap();
        writes.extend_from_slice(
            &encode_message(
                cin_info.address,
                &[0x01, 0x00],
                false,
                NumHeaderFormat::Bits32,
            )
            .unwrap(),
        );
        let ev = fm.feed(&writes);
        let node_events = nm.process_file_manager_events(&ev, &mut fm).unwrap();
        assert_eq!(
            node_events,
            vec![
                NodeEvent::RequirePortData {
                    node_name: "SimpleClient".into(),
                    port_id: 0,
                    port_name: "VehicleSpeed".into(),
                    value: Value::UInt(120),
                },
                NodeEvent::PortCountChanged {
                    node_name: "SimpleClient".into(),
                    port_type: PortType::Require,
                    port_id: 0,
                    port_name: "VehicleSpeed".into(),
                    count: 1,
                },
            ]
        );

        let node = nm.find_node("SimpleClient").unwrap();
        assert_eq!(node.read_port("VehicleSpeed").unwrap(), Value::UInt(120));
        assert!(node.is_port_connected("VehicleSpeed").unwrap());

        // Client writes provide port IsVehicleMoving = true -> queued to .out
        node.write_port("IsVehicleMoving", &Value::Bool(true), Some(&mut fm))
            .unwrap();
        assert_eq!(
            node.read_port("IsVehicleMoving").unwrap(),
            Value::Bool(true)
        );
        assert_eq!(fm.drain_outgoing().len(), 1);
    }
}
