//! Canonical APX IDL v1.3 text serializer ([`Writer`]).
//!
//! Formats a [`Node`] into canonical `APX/1.3` text with LF (`\n`) line endings,
//! suitable for saving `.apx` files or publishing `<NodeName>.apx` over RemoteFile.

use std::fmt::Write as _;
use std::io::Write;

use crate::TypeCode;
use crate::error::{ApxError, ErrorCode, Result};
use crate::model::{
    Computation, DataElement, DataType, Limits, Node, Port, PortAttributes, RationalScaling,
    TypeAttributes, TypeRef, ValueTable,
};
use crate::value::Value;

/// Serializer that emits canonical `APX/1.3` IDL text from a [`Node`].
///
/// # Examples
///
/// ```
/// use apx::model::NodeBuilder;
/// use apx::writer::Writer;
///
/// let node = NodeBuilder::new("Sensor")
///     .provide_port("Temperature", "s", Some("=0"))
///     .build()
///     .unwrap();
///
/// let text = Writer::new().write_str(&node).unwrap();
/// assert_eq!(text, "APX/1.3\nN\"Sensor\"\nP\"Temperature\"s:=0\n");
/// ```
#[derive(Debug, Clone, Default)]
pub struct Writer {
    compact: bool,
}

impl Writer {
    /// Creates a new [`Writer`] emitting named type references (`T["TypeName"]`).
    pub const fn new() -> Self {
        Self { compact: false }
    }

    /// Creates a new [`Writer`] emitting compact numeric type references (`T[index]`).
    pub const fn compact() -> Self {
        Self { compact: true }
    }

    /// Configures whether numeric (`T[index]`) type references are emitted.
    pub const fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// Serializes `node` into a canonical `APX/1.3` text string terminated by `\n`.
    pub fn write_str(&self, node: &Node) -> Result<String> {
        let mut out = String::new();
        writeln!(out, "APX/1.3").expect("writing to String cannot fail");
        writeln!(out, "N\"{}\"", node.name).expect("writing to String cannot fail");

        for dt in &node.data_types {
            write_data_type(&mut out, dt, node, self.compact)?;
            out.push('\n');
        }
        for port in &node.provide_ports {
            write_port(&mut out, 'P', port, node, self.compact)?;
            out.push('\n');
        }
        for port in &node.require_ports {
            write_port(&mut out, 'R', port, node, self.compact)?;
            out.push('\n');
        }
        Ok(out)
    }

    /// Serializes `node` into any [`Write`] destination as UTF-8 bytes with LF line endings.
    pub fn write_to<W: Write>(&self, node: &Node, mut dest: W) -> Result<()> {
        let text = self.write_str(node)?;
        dest.write_all(text.as_bytes())?;
        Ok(())
    }
}

fn write_data_type(out: &mut String, dt: &DataType, node: &Node, compact: bool) -> Result<()> {
    let elem = dt
        .data_element()
        .ok_or(ApxError::Code(ErrorCode::DataSignature))?;
    write!(out, "T\"{}\"", dt.name).expect("writing to String cannot fail");
    write_data_element(out, elem, node, compact)?;
    if let Some(attrs) = &dt.attributes
        && !attrs.computations.is_empty()
    {
        out.push(':');
        write_type_attributes(out, attrs)?;
    }
    Ok(())
}

fn write_port(
    out: &mut String,
    specifier: char,
    port: &Port,
    node: &Node,
    compact: bool,
) -> Result<()> {
    let elem = port
        .data_element()
        .ok_or(ApxError::Code(ErrorCode::PortSignature))?;
    write!(out, "{specifier}\"{}\"", port.name).expect("writing to String cannot fail");
    write_data_element(out, elem, node, compact)?;
    if let Some(attrs) = &port.attributes {
        let attr_str = format_port_attributes(attrs)?;
        if !attr_str.is_empty() {
            out.push(':');
            out.push_str(&attr_str);
        }
    }
    Ok(())
}

fn write_data_element(
    out: &mut String,
    elem: &DataElement,
    node: &Node,
    compact: bool,
) -> Result<()> {
    match elem.type_code {
        TypeCode::Record => {
            out.push('{');
            for child in &elem.elements {
                let name = child
                    .name
                    .as_deref()
                    .ok_or(ApxError::Code(ErrorCode::NameMissing))?;
                write!(out, "\"{name}\"").expect("writing to String cannot fail");
                write_data_element(out, child, node, compact)?;
            }
            out.push('}');
        }
        TypeCode::TypeRefId | TypeCode::TypeRefName | TypeCode::TypeRefResolved => {
            write_type_ref(out, elem, node, compact)?;
        }
        tc => {
            let ch = type_code_to_char(tc).ok_or(ApxError::Code(ErrorCode::ElementType))?;
            out.push(ch);
        }
    }

    if let Some(limits) = elem.limits {
        match limits {
            Limits::Signed { lower, upper } => {
                write!(out, "({lower},{upper})").expect("writing to String cannot fail");
            }
            Limits::Unsigned { lower, upper } => {
                write!(out, "({lower},{upper})").expect("writing to String cannot fail");
            }
        }
    }

    if let Some(len) = elem.array_len {
        if elem.is_dynamic_array {
            write!(out, "[{len}*]").expect("writing to String cannot fail");
        } else {
            write!(out, "[{len}]").expect("writing to String cannot fail");
        }
    }

    Ok(())
}

fn write_type_ref(out: &mut String, elem: &DataElement, node: &Node, compact: bool) -> Result<()> {
    match &elem.type_ref {
        Some(TypeRef::Resolved { id, name }) => {
            if compact {
                write!(out, "T[{id}]").expect("writing to String cannot fail");
            } else {
                write!(out, "T[\"{name}\"]").expect("writing to String cannot fail");
            }
        }
        Some(TypeRef::Name(name)) => {
            if compact {
                let idx = node
                    .data_types
                    .iter()
                    .position(|dt| dt.name == *name)
                    .ok_or(ApxError::Code(ErrorCode::InvalidTypeRef))?;
                write!(out, "T[{idx}]").expect("writing to String cannot fail");
            } else {
                write!(out, "T[\"{name}\"]").expect("writing to String cannot fail");
            }
        }
        Some(TypeRef::Id(idx)) => {
            if !compact && let Some(dt) = node.data_types.get(*idx) {
                write!(out, "T[\"{}\"]", dt.name).expect("writing to String cannot fail");
            } else {
                write!(out, "T[{idx}]").expect("writing to String cannot fail");
            }
        }
        None => return Err(ApxError::Code(ErrorCode::InvalidTypeRef)),
    }
    Ok(())
}

const fn type_code_to_char(tc: TypeCode) -> Option<char> {
    match tc {
        TypeCode::Int8 => Some('c'),
        TypeCode::UInt8 => Some('C'),
        TypeCode::Int16 => Some('s'),
        TypeCode::UInt16 => Some('S'),
        TypeCode::Int32 => Some('l'),
        TypeCode::UInt32 => Some('L'),
        TypeCode::Int64 => Some('q'),
        TypeCode::UInt64 => Some('Q'),
        TypeCode::Char => Some('a'),
        TypeCode::Char8 => Some('A'),
        TypeCode::Char16 => Some('u'),
        TypeCode::Char32 => Some('U'),
        TypeCode::Bool => Some('b'),
        TypeCode::Byte => Some('B'),
        _ => None,
    }
}

fn write_type_attributes(out: &mut String, attrs: &TypeAttributes) -> Result<()> {
    for (i, comp) in attrs.computations.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        match comp {
            Computation::ValueTable(vt) => write_value_table(out, vt),
            Computation::RationalScaling(rs) => write_rational_scaling(out, rs),
        }
    }
    Ok(())
}

fn write_value_table(out: &mut String, vt: &ValueTable) {
    out.push_str("VT(");
    let count_minus_one = vt.values.len().saturating_sub(1) as i64;
    let is_zero_indexed_seq = vt.lower_limit == 0 && vt.upper_limit == count_minus_one;
    let is_offset_seq = vt.upper_limit == vt.lower_limit.saturating_add(count_minus_one);

    if !is_zero_indexed_seq {
        if is_offset_seq {
            write!(out, "{}, ", vt.lower_limit).expect("writing to String cannot fail");
        } else {
            write!(out, "{}, {}, ", vt.lower_limit, vt.upper_limit)
                .expect("writing to String cannot fail");
        }
    }

    for (i, label) in vt.values.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write!(out, "\"{label}\"").expect("writing to String cannot fail");
    }
    out.push(')');
}

fn write_rational_scaling(out: &mut String, rs: &RationalScaling) {
    let unit_escaped = format_json_string(&rs.unit);
    if rs.offset.fract() == 0.0 && rs.offset.abs() < (i64::MAX as f64) {
        let offset_int = rs.offset as i64;
        write!(
            out,
            "RS({}, {}, {}, {}, {}, {})",
            rs.lower_limit, rs.upper_limit, offset_int, rs.numerator, rs.denominator, unit_escaped
        )
        .expect("writing to String cannot fail");
    } else {
        write!(
            out,
            "RS({}, {}, {}, {}, {}, {})",
            rs.lower_limit, rs.upper_limit, rs.offset, rs.numerator, rs.denominator, unit_escaped
        )
        .expect("writing to String cannot fail");
    }
}

fn format_port_attributes(attrs: &PortAttributes) -> Result<String> {
    let mut parts = Vec::new();
    if let Some(init) = &attrs.init_value {
        let mut s = String::from("=");
        format_init_value(&mut s, init)?;
        parts.push(s);
    }
    if attrs.is_parameter {
        parts.push("P".to_owned());
    }
    if attrs.is_queued() {
        parts.push(format!("Q[{}]", attrs.queue_length));
    }
    Ok(parts.join(", "))
}

fn format_init_value(out: &mut String, val: &Value) -> Result<()> {
    match val {
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(v) => write!(out, "{v}").expect("writing to String cannot fail"),
        Value::UInt(v) => write!(out, "{v}").expect("writing to String cannot fail"),
        Value::String(s) => out.push_str(&format_json_string(s)),
        Value::Bytes(bytes) => {
            out.push('{');
            for (i, b) in bytes.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write!(out, "{b}").expect("writing to String cannot fail");
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('{');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                format_init_value(out, item)?;
            }
            out.push('}');
        }
        Value::Record(fields) => {
            out.push('{');
            for (i, v) in fields.values().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                format_init_value(out, v)?;
            }
            out.push('}');
        }
        Value::None => return Err(ApxError::Code(ErrorCode::InitValue)),
    }
    Ok(())
}

/// Formats `s` as an RFC-8259 JSON string literal per APX IDL v1.3.
pub fn format_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) <= 0x1F || (c as u32) == 0x7F => {
                write!(out, "\\u{:04X}", c as u32).expect("writing to String cannot fail");
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::NodeParser;

    #[test]
    fn round_trips_full_apx_13_document() {
        let src = r#"APX/1.3
N"VehicleNode"
T"Date_T"{"Year"C"Month"C(1,12)"Day"C(1,31)}
T"LampState_T"C(0,3):VT("Off", "On", "Error", "NotAvailable")
T"VehicleSpeed_T"S:RS(0, 65279, 0, 1, 64, "km/h"), VT(65024, 65279, "Error"), VT(65280, "NotAvailable")
P"VehicleSpeed"T["VehicleSpeed_T"]:=65535
P"WheelCircumference"S:=1850, P
R"CurrentDate"T["Date_T"]:={26, 12, 25}
R"EventQueue"T["LampState_T"]:=0, Q[16]
R"Greeting"A[32]:="Line 1\n\"Malmö\""
R"RawBlob"B[128*]:={}
"#;

        let parser = NodeParser::new();
        let node1 = parser.parse_str(src).unwrap();
        let emitted = Writer::new().write_str(&node1).unwrap();
        let node2 = parser.parse_str(&emitted).unwrap();
        assert_eq!(node1, node2);

        // Compact numeric T[index] mode must also round-trip identically!
        let compact_text = Writer::compact().write_str(&node1).unwrap();
        assert!(compact_text.contains(r#"P"VehicleSpeed"T[2]:=65535"#));
        let node3 = parser.parse_str(&compact_text).unwrap();
        assert_eq!(node1, node3);
    }

    #[test]
    fn preserves_vt_range_at_zero() {
        // VT(0, 2, "Reserved") must NOT collapse to VT("Reserved")
        let src =
            "APX/1.3\nN\"Range\"\nT\"Code_T\"C:VT(0, 2, \"Reserved\")\nP\"Code\"T[\"Code_T\"]\n";
        let parser = NodeParser::new();
        let node = parser.parse_str(src).unwrap();
        let emitted = Writer::new().write_str(&node).unwrap();
        assert!(emitted.contains(r#"VT(0, 2, "Reserved")"#));
        assert_eq!(parser.parse_str(&emitted).unwrap(), node);
    }

    #[test]
    fn round_trips_full_type_matrix_with_nested_records_and_type_refs() {
        let doc = r#"APX/1.3
N"RefProvider"
T"AmbientTemp_t"c(-40,125)
T"GearMode_t"C(0,3):VT("Park","Reverse","Neutral","Drive")
T"SteeringAngle_t"s(-1000,1000)
T"EngineRpm_t"S(0,20000)
T"TorqueNm_t"l(-100000,100000)
T"OdometerKm_t"L(0,1000000)
T"EnergyDelta_t"q(-5000000000,5000000000)
T"TimestampNs_t"Q
T"FaultActive_t"b
T"ControlByte_t"B
T"CanFrameIdBytes_t"B[4]
T"PayloadBlob_t"B[8*]
T"VinPrefix_t"a[8]
T"StationName_t"A[12]
T"DriverTag_t"a[10*]
T"StatusText_t"A[16*]
T"WheelSpeeds_t"S(0,5000)[4]
T"SampleHistory_t"s(-500,500)[6*]
T"DiagEvent_t"{"Code"S(0,9999)"Label"A[8*]"Severity"C(0,3)"Active"b}
T"Coord2D_t"{"X"s(-1000,1000)"Y"s(-1000,1000)}
T"VehiclePosition_t"{"Coord"T["Coord2D_t"]"Heading"S(0,3599)}
P"AmbientTemp"T["AmbientTemp_t"]:=20
P"GearMode"T["GearMode_t"]:=0
P"SteeringAngle"T["SteeringAngle_t"]:=0
P"EngineRpm"T["EngineRpm_t"]:=800
P"TorqueNm"T["TorqueNm_t"]:=0
P"OdometerKm"T["OdometerKm_t"]:=0
P"EnergyDelta"T["EnergyDelta_t"]:=0
P"TimestampNs"T["TimestampNs_t"]:=0
P"FaultActive"T["FaultActive_t"]:=0
P"ControlByte"T["ControlByte_t"]
P"CanFrameIdBytes"T["CanFrameIdBytes_t"]
P"PayloadBlob"T["PayloadBlob_t"]:={}
P"VinPrefix"T["VinPrefix_t"]:="YV100000"
P"StationName"T["StationName_t"]:="Idle"
P"DriverTag"T["DriverTag_t"]:=""
P"StatusText"T["StatusText_t"]:=""
P"WheelSpeeds"T["WheelSpeeds_t"]:={0,0,0,0}
P"SampleHistory"T["SampleHistory_t"]:={}
P"DiagEvent"T["DiagEvent_t"]:={0,"",0,0}
P"VehiclePosition"T["VehiclePosition_t"]:={{0,0},0}
R"ConsumerAck"L:=0
"#;

        let parser = NodeParser::new();
        let node = parser.parse_str(doc).unwrap();
        assert_eq!(node.data_types.len(), 21);
        assert_eq!(node.provide_ports.len(), 20);
        assert_eq!(node.require_ports.len(), 1);

        let pos = node.find_port("VehiclePosition").unwrap();
        assert_eq!(
            pos.proper_init_value,
            Some(Value::record([
                ("Coord", Value::record([("X", 0i16), ("Y", 0i16)])),
                ("Heading", Value::from(0u16)),
            ]))
        );

        let written = Writer::new().write_str(&node).unwrap();
        assert_eq!(parser.parse_str(&written).unwrap(), node);
    }

    #[test]
    fn round_trips_boolean_literals_and_rejects_bool_on_non_bool_ports() {
        let doc = r#"APX/1.3
N"BoolNode"
P"FlagFalse"b:=false
P"FlagTrue"b:=true
P"FlagArray"b[2]:={false, true}
P"RecFlag"{"Active"b"Count"C}:={true, 5}
"#;
        let parser = NodeParser::new();
        let node = parser.parse_str(doc).unwrap();
        assert_eq!(
            node.find_port("FlagFalse").unwrap().proper_init_value,
            Some(Value::Bool(false))
        );
        assert_eq!(
            node.find_port("FlagTrue").unwrap().proper_init_value,
            Some(Value::Bool(true))
        );
        assert_eq!(
            node.find_port("FlagArray").unwrap().proper_init_value,
            Some(Value::Array(vec![Value::Bool(false), Value::Bool(true)]))
        );

        let emitted = Writer::new().write_str(&node).unwrap();
        assert!(emitted.contains("P\"FlagFalse\"b:=false\n"));
        assert!(emitted.contains("P\"FlagTrue\"b:=true\n"));
        assert!(emitted.contains("P\"FlagArray\"b[2]:={false, true}\n"));
        assert!(emitted.contains("P\"RecFlag\"{\"Active\"b\"Count\"C}:={true, 5}\n"));
        assert_eq!(parser.parse_str(&emitted).unwrap(), node);

        // Boolean literal must be rejected on integer, byte, char, and string ports.
        for bad in [
            "APX/1.3\nN\"Bad\"\nP\"U\"C:=true\n",
            "APX/1.3\nN\"Bad\"\nP\"I\"s:=false\n",
            "APX/1.3\nN\"Bad\"\nP\"B\"B:=true\n",
            "APX/1.3\nN\"Bad\"\nP\"Arr\"C[2]:={true, 0}\n",
            "APX/1.3\nN\"Bad\"\nP\"Str\"A[8]:=false\n",
        ] {
            let err = parser.parse_str(bad).unwrap_err();
            assert_eq!(
                err.error_code(),
                Some(ErrorCode::ValueType),
                "expected ValueType error for: {bad}"
            );
        }
    }
}
