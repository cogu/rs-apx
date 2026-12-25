//! APX IDL v1.3 document and node parser (`NodeParser`).

use std::io::Read;

use crate::PortType;
use crate::error::{ApxError, ErrorCode, Result};
use crate::model::{DataType, Node, Port};
use crate::parser::attribute::AttributeParser;
use crate::parser::base::{
    Cursor, is_valid_name, is_valid_scoped_name, parse_name_literal, parse_scoped_name_literal,
    split_colon_outside_quotes, strip_comment, validate_no_nul,
};
use crate::parser::signature::SignatureParser;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Version,
    Node,
    TypeOrPort,
    Port,
}

/// Parser for APX IDL v1.3 definition documents (`.apx` files or strings).
///
/// # Examples
///
/// ```
/// use apx::parser::NodeParser;
///
/// let apx_text = r#"APX/1.3
/// N"Dashboard"
/// T"Speed_T"S(0,300)
/// R"VehicleSpeed"T["Speed_T"]:=0
/// P"WarningLamp"b:=0
/// "#;
///
/// let node = NodeParser::new().parse_str(apx_text).unwrap();
/// assert_eq!(node.name, "Dashboard");
/// assert_eq!(node.data_types.len(), 1);
/// assert_eq!(node.require_ports.len(), 1);
/// assert_eq!(node.provide_ports.len(), 1);
/// ```
#[derive(Debug, Default)]
pub struct NodeParser {
    sig_parser: SignatureParser,
    attr_parser: AttributeParser,
}

impl NodeParser {
    /// Creates a new [`NodeParser`].
    pub const fn new() -> Self {
        Self {
            sig_parser: SignatureParser::new(),
            attr_parser: AttributeParser::new(),
        }
    }

    /// Parses an `APX/1.3` document string into a finalized, canonically sorted [`Node`].
    pub fn parse_str(&self, apx_text: &str) -> Result<Node> {
        self.parse_str_with_sort(apx_text, true)
    }

    /// Parses an `APX/1.3` document string into a finalized [`Node`], optionally
    /// keeping declaration order (`sort = false`).
    pub fn parse_str_with_sort(&self, apx_text: &str, sort: bool) -> Result<Node> {
        validate_no_nul(apx_text)?;

        let mut section = Section::Version;
        let mut node: Option<Node> = None;

        for (idx, raw_line) in apx_text.lines().enumerate() {
            let line_no = idx + 1;
            let line = strip_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }

            match section {
                Section::Version => {
                    parse_version_header(line, line_no)?;
                    section = Section::Node;
                }
                Section::Node => {
                    let parsed_node = parse_node_line(line, line_no)?;
                    node = Some(parsed_node);
                    section = Section::TypeOrPort;
                }
                Section::TypeOrPort => {
                    let target = node.as_mut().ok_or_else(|| {
                        ApxError::parse_at(
                            ErrorCode::NodeMissing,
                            "missing node declaration",
                            line_no,
                            None,
                        )
                    })?;
                    if line.starts_with("T\"") {
                        let dt = self.parse_type_line(line, line_no)?;
                        target
                            .add_data_type(dt)
                            .map_err(|e| attach_line(e, line_no))?;
                    } else if line.starts_with("P\"") || line.starts_with("R\"") {
                        let port = self.parse_port_line(line, line_no)?;
                        target.add_port(port).map_err(|e| attach_line(e, line_no))?;
                        section = Section::Port;
                    } else {
                        return Err(ApxError::parse_at(
                            ErrorCode::Parse,
                            format!(
                                "expected type ('T') or port ('P'/'R') declaration, found '{line}'"
                            ),
                            line_no,
                            None,
                        ));
                    }
                }
                Section::Port => {
                    let target = node.as_mut().ok_or_else(|| {
                        ApxError::parse_at(
                            ErrorCode::NodeMissing,
                            "missing node declaration",
                            line_no,
                            None,
                        )
                    })?;
                    if line.starts_with("P\"") || line.starts_with("R\"") {
                        let port = self.parse_port_line(line, line_no)?;
                        target.add_port(port).map_err(|e| attach_line(e, line_no))?;
                    } else {
                        return Err(ApxError::parse_at(
                            ErrorCode::Parse,
                            format!(
                                "expected port ('P'/'R') declaration after ports began, found '{line}'"
                            ),
                            line_no,
                            None,
                        ));
                    }
                }
            }
        }

        let mut node = node.ok_or_else(|| {
            ApxError::parse(
                ErrorCode::NodeMissing,
                "no APX node declaration found in input",
            )
        })?;
        node.finalize(sort)?;
        Ok(node)
    }

    /// Reads an `APX/1.3` document from any [`Read`] source and parses it into a finalized [`Node`].
    pub fn parse_reader<R: Read>(&self, mut reader: R) -> Result<Node> {
        let mut text = String::new();
        reader.read_to_string(&mut text)?;
        self.parse_str(&text)
    }

    /// Builds a finalized [`Node`] from programmatic specs (used by [`crate::model::NodeBuilder`]).
    pub(crate) fn build_from_specs(
        node_name: &str,
        data_types: &[(String, String, Option<String>)],
        provide_ports: &[(String, String, Option<String>)],
        require_ports: &[(String, String, Option<String>)],
        sort: bool,
    ) -> Result<Node> {
        if !is_valid_name(node_name) {
            return Err(ApxError::parse(
                ErrorCode::InvalidName,
                format!("invalid node name '{node_name}'"),
            ));
        }

        let parser = Self::new();
        let mut node = Node::new(node_name, None);

        for (name, sig, attrs) in data_types {
            if !is_valid_scoped_name(name) {
                return Err(ApxError::parse(
                    ErrorCode::InvalidName,
                    format!("invalid data type name '{name}'"),
                ));
            }
            let mut dt = DataType::new(name, None);
            dt.dsg.element = Some(parser.sig_parser.parse(sig)?);
            if let Some(attr_str) = attrs {
                dt.attributes = Some(parser.attr_parser.parse_type_attributes(attr_str)?);
            }
            node.add_data_type(dt)?;
        }

        for (name, sig, attrs) in provide_ports {
            let port = parser.build_port(PortType::Provide, name, sig, attrs.as_deref(), None)?;
            node.add_port(port)?;
        }

        for (name, sig, attrs) in require_ports {
            let port = parser.build_port(PortType::Require, name, sig, attrs.as_deref(), None)?;
            node.add_port(port)?;
        }

        node.finalize(sort)?;
        Ok(node)
    }

    fn build_port(
        &self,
        port_type: PortType,
        name: &str,
        sig: &str,
        attrs: Option<&str>,
        line_no: Option<usize>,
    ) -> Result<Port> {
        if !is_valid_scoped_name(name) {
            return Err(ApxError::parse(
                ErrorCode::InvalidName,
                format!("invalid port name '{name}'"),
            ));
        }
        let mut port = Port::new(port_type, name, line_no);
        port.dsg.element = Some(self.sig_parser.parse(sig)?);
        if let Some(attr_str) = attrs {
            port.attributes = Some(self.attr_parser.parse_port_attributes(attr_str)?);
        }
        Ok(port)
    }

    fn parse_type_line(&self, line: &str, line_no: usize) -> Result<DataType> {
        let mut cursor = Cursor::new(line);
        if !cursor.eat_char('T') {
            return Err(ApxError::parse_at(
                ErrorCode::Parse,
                "expected 'T' type declaration",
                line_no,
                None,
            ));
        }
        let name = parse_scoped_name_literal(&mut cursor).map_err(|e| attach_line(e, line_no))?;
        let (sig_str, attr_str) =
            split_colon_outside_quotes(cursor.remaining()).map_err(|e| attach_line(e, line_no))?;

        let elem = self
            .sig_parser
            .parse(sig_str)
            .map_err(|e| attach_line(e, line_no))?;
        let attributes = match attr_str {
            Some(a) => Some(
                self.attr_parser
                    .parse_type_attributes(a)
                    .map_err(|e| attach_line(e, line_no))?,
            ),
            None => None,
        };

        let mut dt = DataType::new(name, Some(line_no));
        dt.dsg.element = Some(elem);
        dt.attributes = attributes;
        Ok(dt)
    }

    fn parse_port_line(&self, line: &str, line_no: usize) -> Result<Port> {
        let mut cursor = Cursor::new(line);
        let port_type = match cursor.next_char() {
            Some('P') => PortType::Provide,
            Some('R') => PortType::Require,
            _ => {
                return Err(ApxError::parse_at(
                    ErrorCode::Parse,
                    "expected 'P' or 'R' port declaration",
                    line_no,
                    None,
                ));
            }
        };

        let name = parse_scoped_name_literal(&mut cursor).map_err(|e| attach_line(e, line_no))?;
        let (sig_str, attr_str) =
            split_colon_outside_quotes(cursor.remaining()).map_err(|e| attach_line(e, line_no))?;

        self.build_port(port_type, &name, sig_str, attr_str, Some(line_no))
            .map_err(|e| attach_line(e, line_no))
    }
}

fn parse_version_header(line: &str, line_no: usize) -> Result<()> {
    let rest = line.strip_prefix("APX/").ok_or_else(|| {
        ApxError::parse_at(
            ErrorCode::InvalidHeader,
            format!("expected 'APX/1.3' header, found '{line}'"),
            line_no,
            None,
        )
    })?;
    let (major_str, minor_str) = rest.split_once('.').ok_or_else(|| {
        ApxError::parse_at(
            ErrorCode::InvalidHeader,
            format!("malformed APX header '{line}'"),
            line_no,
            None,
        )
    })?;
    let major: u32 = major_str.parse().map_err(|_| {
        ApxError::parse_at(
            ErrorCode::InvalidHeader,
            format!("malformed APX major version in '{line}'"),
            line_no,
            None,
        )
    })?;
    let minor: u32 = minor_str.parse().map_err(|_| {
        ApxError::parse_at(
            ErrorCode::InvalidHeader,
            format!("malformed APX minor version in '{line}'"),
            line_no,
            None,
        )
    })?;

    if major == 1 && minor == 3 {
        Ok(())
    } else {
        Err(ApxError::Version {
            found: line.to_owned(),
            expected: "APX/1.3".to_owned(),
        })
    }
}

fn parse_node_line(line: &str, line_no: usize) -> Result<Node> {
    let mut cursor = Cursor::new(line);
    if !cursor.eat_char('N') {
        return Err(ApxError::parse_at(
            ErrorCode::NodeMissing,
            format!("expected node declaration N\"...\", found '{line}'"),
            line_no,
            None,
        ));
    }
    let name = parse_name_literal(&mut cursor).map_err(|e| attach_line(e, line_no))?;
    cursor.skip_ws();
    if !cursor.is_eof() {
        return Err(ApxError::parse_at(
            ErrorCode::StrayCharactersAfterParse,
            format!(
                "unexpected trailing characters '{}' in node declaration",
                cursor.remaining()
            ),
            line_no,
            Some(cursor.column()),
        ));
    }
    Ok(Node::new(name, Some(line_no)))
}

fn attach_line(err: ApxError, line_no: usize) -> ApxError {
    match err {
        ApxError::Parse {
            code,
            message,
            line: None,
            column,
        } => ApxError::Parse {
            code,
            message,
            line: Some(line_no),
            column,
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TypeCode;
    use crate::model::{Limits, NodeBuilder, TypeRef};
    use crate::value::Value;

    #[test]
    fn parses_complete_apx_13_document() {
        let doc = r#"
# Example APX/1.3 definition
APX/1.3
N"Example"
T"VehicleSpeed_T"S(0,65280):RS(0, 65280, 0, 1, 64, "km/h")
T"audio/Volume_T"C(0,100)
T"Date_T"{"Year"C"Month"C(1,12)"Day"C(1,31)}
P"VehicleSpeed"T[0]:=65280
P"audio/volume"T["audio/Volume_T"]:=50, P
R"CurrentDate"T["Date_T"]:={26, 12, 25}
R"DynamicBytes"B[256*]:={}
R"Greeting"A[32]:="Malmö #1: ok" # trailing comment
R"EventQueue"S:=0, Q[8]
"#;

        let node = NodeParser::new().parse_str(doc).unwrap();
        assert_eq!(node.name, "Example");
        assert!(node.is_finalized);
        // Sorted alphabetically
        assert_eq!(
            node.data_types
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Date_T", "VehicleSpeed_T", "audio/Volume_T"]
        );

        // T[0] originally pointed to "VehicleSpeed_T", which moved to index 1 after sorting!
        let speed_port = node.find_port("VehicleSpeed").unwrap();
        assert_eq!(
            speed_port.data_element().unwrap().type_ref,
            Some(TypeRef::Resolved {
                id: 1,
                name: "VehicleSpeed_T".into()
            })
        );
        let eff = speed_port.effective_element().unwrap();
        assert_eq!(eff.type_code, TypeCode::UInt16);
        assert_eq!(
            eff.limits,
            Some(Limits::Unsigned {
                lower: 0,
                upper: 65280
            })
        );
        assert_eq!(speed_port.proper_init_value, Some(Value::UInt(65280)));

        let date_port = node.find_port("CurrentDate").unwrap();
        assert_eq!(
            date_port.proper_init_value,
            Some(Value::record([
                ("Year", 26u8),
                ("Month", 12u8),
                ("Day", 25u8),
            ]))
        );

        let greeting = node.find_port("Greeting").unwrap();
        assert_eq!(
            greeting.proper_init_value,
            Some(Value::from("Malmö #1: ok"))
        );

        let dyn_bytes = node.find_port("DynamicBytes").unwrap();
        assert_eq!(dyn_bytes.proper_init_value, Some(Value::Bytes(vec![])));

        let queue_port = node.find_port("EventQueue").unwrap();
        assert_eq!(queue_port.queue_len(), 8);
    }

    #[test]
    fn rejects_apx_12_and_malformed_documents() {
        let p = NodeParser::new();

        // APX/1.2 produces Version error
        let v12 = "APX/1.2\nN\"Old\"\nP\"X\"S\n";
        assert_eq!(
            p.parse_str(v12).unwrap_err().error_code(),
            Some(ErrorCode::Version)
        );

        // Node name cannot contain '/' or '.'
        let bad_node = "APX/1.3\nN\"Bad/Node\"\n";
        assert_eq!(
            p.parse_str(bad_node).unwrap_err().error_code(),
            Some(ErrorCode::InvalidName)
        );

        // Type declaration after port declaration is forbidden
        let out_of_order = "APX/1.3\nN\"Bad\"\nP\"X\"C\nT\"Late_T\"C\n";
        assert_eq!(
            p.parse_str(out_of_order).unwrap_err().error_code(),
            Some(ErrorCode::Parse)
        );

        // Cyclic type reference
        let cyclic = "APX/1.3\nN\"Cycle\"\nT\"A\"T[\"B\"]\nT\"B\"T[\"A\"]\nP\"X\"T[\"A\"]\n";
        assert_eq!(
            p.parse_str(cyclic).unwrap_err().error_code(),
            Some(ErrorCode::InvalidTypeRef)
        );

        // Array of array via type ref
        let arr_of_arr = "APX/1.3\nN\"Bad\"\nT\"Arr\"C[4]\nP\"X\"T[\"Arr\"][2]\n";
        assert_eq!(
            p.parse_str(arr_of_arr).unwrap_err().error_code(),
            Some(ErrorCode::Unsupported)
        );

        // Latin-1 ('a') rejects non-Latin-1 Unicode code points (> U+00FF)
        let bad_latin1 = "APX/1.3\nN\"Bad\"\nP\"Text\"a[8]:=\"€\"\n";
        assert_eq!(
            p.parse_str(bad_latin1).unwrap_err().error_code(),
            Some(ErrorCode::InitValue)
        );

        // UTF-8 ('A') checks byte length, not char count ('ö' is 2 bytes)
        let bad_utf8_len = "APX/1.3\nN\"Bad\"\nP\"Text\"A[5]:=\"Malmö\"\n";
        assert_eq!(
            p.parse_str(bad_utf8_len).unwrap_err().error_code(),
            Some(ErrorCode::ValueLength)
        );

        // Embedded NUL forbidden
        assert!(p.parse_str("APX/1.3\nN\"Bad\"\0\n").is_err());
    }

    #[test]
    fn builder_constructs_equivalent_node() {
        let node = NodeBuilder::new("Sensor")
            .data_type("Temp_T", "s(-40,125)", None)
            .provide_port("Temperature", r#"T["Temp_T"]"#, Some("=20"))
            .require_port("Enable", "b", Some("=1"))
            .build()
            .unwrap();

        assert_eq!(node.name, "Sensor");
        assert_eq!(
            node.find_port("Temperature").unwrap().proper_init_value,
            Some(Value::Int(20))
        );
        assert_eq!(
            node.find_port("Enable").unwrap().proper_init_value,
            Some(Value::Bool(true))
        );
    }
}
