//! APX Virtual Machine v2.1 execution engine ([`VirtualMachine`]).
//!
//! Executes compiled APX VM v2.1 bytecode programs to pack [`Value`] trees into
//! binary buffers and unpack binary buffers back into [`Value`] trees.

use crate::error::{ApxError, ErrorCode, Result};
use crate::value::Value;
use crate::vm::deserializer::Deserializer;
use crate::vm::program::{Operation, ProgramDecoder, ProgramHeader, ProgramType};
use crate::vm::serializer::Serializer;
use crate::{SizeType, TypeCode};

/// APX VM v2.1 execution engine.
///
/// # Examples
///
/// ```
/// use apx::parser::NodeParser;
/// use apx::vm::{Compiler, ProgramType, VirtualMachine};
/// use apx::Value;
///
/// let node = NodeParser::new()
///     .parse_str("APX/1.3\nN\"Demo\"\nP\"Point\"{\"X\"s\"Y\"s}:={0, 0}\n")
///     .unwrap();
/// let port = node.find_port("Point").unwrap();
///
/// let compiler = Compiler::new();
/// let pack_prog = compiler.compile_port(port, ProgramType::Pack).unwrap();
/// let unpack_prog = compiler.compile_port(port, ProgramType::Unpack).unwrap();
///
/// let vm = VirtualMachine::new();
/// let input = Value::record([("X", -10i16), ("Y", 250i16)]);
/// let mut buf = [0u8; 4];
/// let written = vm.pack(&pack_prog, &input, &mut buf).unwrap();
/// assert_eq!(written, 4);
///
/// let unpacked = vm.unpack(&unpack_prog, &buf).unwrap();
/// assert_eq!(unpacked, input);
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct VirtualMachine;

impl VirtualMachine {
    /// Creates a new [`VirtualMachine`].
    pub const fn new() -> Self {
        Self
    }

    /// Parses and returns the [`ProgramHeader`] of a compiled VM v2.1 bytecode program.
    pub fn inspect_header(&self, program: &[u8]) -> Result<ProgramHeader> {
        ProgramDecoder::new(program).parse_header()
    }

    /// Executes a compiled `PACK` program, writing the serialized representation of
    /// `value` into `out` and returning the number of bytes written.
    pub fn pack(&self, program: &[u8], value: &Value, out: &mut [u8]) -> Result<usize> {
        let mut decoder = ProgramDecoder::new(program);
        let header = decoder.parse_header()?;
        if header.program_type != ProgramType::Pack {
            return Err(ApxError::Code(ErrorCode::InvalidProgram));
        }

        let mut sr = Serializer::new(out);
        sr.set_value(value);

        loop {
            match decoder.next_operation()? {
                Operation::ProgramEnd => break,
                Operation::Pack {
                    type_code,
                    array_len,
                    is_dynamic,
                } => {
                    let dyn_st = if is_dynamic {
                        Some(SizeType::from_max_len(array_len))
                    } else {
                        None
                    };
                    run_pack_op(&mut sr, type_code, array_len, dyn_st)?;
                    if type_code == TypeCode::Record && array_len > 0 {
                        if sr.is_empty_dynamic_array() {
                            skip_record_array_body(&mut decoder)?;
                        } else {
                            decoder.push_mark();
                        }
                    }
                }
                Operation::LimitCheckUnsigned {
                    lower,
                    upper,
                    is_array,
                } => {
                    sr.check_value_range_unsigned(lower, upper, is_array)?;
                }
                Operation::LimitCheckSigned {
                    lower,
                    upper,
                    is_array,
                } => {
                    sr.check_value_range_signed(lower, upper, is_array)?;
                }
                Operation::RecordSelect {
                    field_name,
                    is_first_field,
                } => {
                    sr.record_select(&field_name, is_first_field)?;
                }
                Operation::RecordEnd => {
                    sr.record_end()?;
                }
                Operation::ArrayNext => {
                    let is_last = sr.array_next()?;
                    if is_last {
                        decoder.pop_mark()?;
                    } else {
                        decoder.jump_to_mark()?;
                    }
                }
                Operation::Unpack { .. } => {
                    return Err(ApxError::Code(ErrorCode::InvalidInstruction));
                }
            }
        }

        Ok(sr.bytes_written())
    }

    /// Executes a compiled `UNPACK` program, reading from `input` and returning
    /// the deserialized [`Value`].
    pub fn unpack(&self, program: &[u8], input: &[u8]) -> Result<Value> {
        let mut decoder = ProgramDecoder::new(program);
        let header = decoder.parse_header()?;
        if header.program_type != ProgramType::Unpack {
            return Err(ApxError::Code(ErrorCode::InvalidProgram));
        }

        let mut dsr = Deserializer::new(input);

        loop {
            match decoder.next_operation()? {
                Operation::ProgramEnd => break,
                Operation::Unpack {
                    type_code,
                    array_len,
                    is_dynamic,
                } => {
                    let dyn_st = if is_dynamic {
                        Some(SizeType::from_max_len(array_len))
                    } else {
                        None
                    };
                    run_unpack_op(&mut dsr, type_code, array_len, dyn_st)?;
                    if type_code == TypeCode::Record && array_len > 0 {
                        if dsr.is_empty_dynamic_array() {
                            skip_record_array_body(&mut decoder)?;
                        } else {
                            decoder.push_mark();
                        }
                    }
                }
                Operation::LimitCheckUnsigned {
                    lower,
                    upper,
                    is_array,
                } => {
                    dsr.check_value_range_unsigned(lower, upper, is_array)?;
                }
                Operation::LimitCheckSigned {
                    lower,
                    upper,
                    is_array,
                } => {
                    dsr.check_value_range_signed(lower, upper, is_array)?;
                }
                Operation::RecordSelect {
                    field_name,
                    is_first_field,
                } => {
                    dsr.record_select(&field_name, is_first_field)?;
                }
                Operation::RecordEnd => {
                    dsr.record_end()?;
                }
                Operation::ArrayNext => {
                    let is_last = dsr.array_next()?;
                    if is_last {
                        decoder.pop_mark()?;
                    } else {
                        decoder.jump_to_mark()?;
                    }
                }
                Operation::Pack { .. } => {
                    return Err(ApxError::Code(ErrorCode::InvalidInstruction));
                }
            }
        }

        Ok(dsr.into_value())
    }
}

fn run_pack_op(
    sr: &mut Serializer<'_, '_>,
    type_code: TypeCode,
    array_len: u32,
    dyn_st: Option<SizeType>,
) -> Result<()> {
    match type_code {
        TypeCode::UInt8 => sr.pack_uint8(array_len, dyn_st),
        TypeCode::UInt16 => sr.pack_uint16(array_len, dyn_st),
        TypeCode::UInt32 => sr.pack_uint32(array_len, dyn_st),
        TypeCode::UInt64 => sr.pack_uint64(array_len, dyn_st),
        TypeCode::Int8 => sr.pack_int8(array_len, dyn_st),
        TypeCode::Int16 => sr.pack_int16(array_len, dyn_st),
        TypeCode::Int32 => sr.pack_int32(array_len, dyn_st),
        TypeCode::Int64 => sr.pack_int64(array_len, dyn_st),
        TypeCode::Bool => sr.pack_bool(array_len, dyn_st),
        TypeCode::Byte => sr.pack_byte(array_len, dyn_st),
        TypeCode::Char => sr.pack_char(array_len, dyn_st),
        TypeCode::Char8 => sr.pack_char8(array_len, dyn_st),
        TypeCode::Record => sr.pack_record(array_len, dyn_st),
        _ => Err(ApxError::Code(ErrorCode::ElementType)),
    }
}

fn run_unpack_op(
    dsr: &mut Deserializer<'_>,
    type_code: TypeCode,
    array_len: u32,
    dyn_st: Option<SizeType>,
) -> Result<()> {
    match type_code {
        TypeCode::UInt8 => dsr.unpack_uint8(array_len, dyn_st),
        TypeCode::UInt16 => dsr.unpack_uint16(array_len, dyn_st),
        TypeCode::UInt32 => dsr.unpack_uint32(array_len, dyn_st),
        TypeCode::UInt64 => dsr.unpack_uint64(array_len, dyn_st),
        TypeCode::Int8 => dsr.unpack_int8(array_len, dyn_st),
        TypeCode::Int16 => dsr.unpack_int16(array_len, dyn_st),
        TypeCode::Int32 => dsr.unpack_int32(array_len, dyn_st),
        TypeCode::Int64 => dsr.unpack_int64(array_len, dyn_st),
        TypeCode::Bool => dsr.unpack_bool(array_len, dyn_st),
        TypeCode::Byte => dsr.unpack_byte(array_len, dyn_st),
        TypeCode::Char => dsr.unpack_char(array_len, dyn_st),
        TypeCode::Char8 => dsr.unpack_char8(array_len, dyn_st),
        TypeCode::Record => dsr.unpack_record(array_len, dyn_st),
        _ => Err(ApxError::Code(ErrorCode::ElementType)),
    }
}

/// Skips all bytecode instructions belonging to an empty dynamic array of records,
/// tracking nested record-array depth until the matching `ARRAY_NEXT`.
fn skip_record_array_body(decoder: &mut ProgramDecoder<'_>) -> Result<()> {
    let mut depth = 1usize;
    while depth > 0 {
        match decoder.next_operation()? {
            Operation::Pack {
                type_code: TypeCode::Record,
                array_len,
                ..
            }
            | Operation::Unpack {
                type_code: TypeCode::Record,
                array_len,
                ..
            } if array_len > 0 => {
                depth += 1;
            }
            Operation::ArrayNext => {
                depth -= 1;
            }
            Operation::ProgramEnd => {
                return Err(ApxError::Code(ErrorCode::UnexpectedEnd));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::NodeParser;
    use crate::vm::Compiler;

    #[test]
    fn executes_full_ref_provider_type_matrix_round_trip() {
        let doc = r#"APX/1.3
N"RefProvider"
T"AmbientTemp_t"c(-40,125)
T"EngineRpm_t"S(0,20000)
T"EnergyDelta_t"q(-5000000000,5000000000)
T"TimestampNs_t"Q
T"FaultActive_t"b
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
P"EngineRpm"T["EngineRpm_t"]:=800
P"EnergyDelta"T["EnergyDelta_t"]:=0
P"TimestampNs"T["TimestampNs_t"]:=0
P"FaultActive"T["FaultActive_t"]:=0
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
"#;

        let node = NodeParser::new().parse_str(doc).unwrap();
        let compiler = Compiler::new();
        let vm = VirtualMachine::new();

        let cases: &[(&str, Value)] = &[
            ("AmbientTemp", Value::from(-15i8)),
            ("EngineRpm", Value::from(4500u16)),
            ("EnergyDelta", Value::from(-3_000_000_000i64)),
            ("TimestampNs", Value::from(u64::MAX - 7)),
            ("FaultActive", Value::from(true)),
            ("CanFrameIdBytes", Value::from([0x12, 0x34, 0x56, 0x78])),
            ("PayloadBlob", Value::from([0xAA, 0xBB, 0xCC])),
            ("VinPrefix", Value::from("YV100000")),
            ("StationName", Value::from("Malmö")),
            ("DriverTag", Value::from("Kalle")),
            ("StatusText", Value::from("Örebro OK")),
            ("WheelSpeeds", Value::array([100u16, 102, 99, 101])),
            ("SampleHistory", Value::array([-250i16, 0, 250])),
            (
                "DiagEvent",
                Value::record([
                    ("Code", Value::from(404u16)),
                    ("Label", Value::from("Warn")),
                    ("Severity", Value::from(2u8)),
                    ("Active", Value::from(true)),
                ]),
            ),
            (
                "VehiclePosition",
                Value::record([
                    ("Coord", Value::record([("X", -123i16), ("Y", 456i16)])),
                    ("Heading", Value::from(1800u16)),
                ]),
            ),
        ];

        for (port_name, val) in cases {
            let port = node.find_port(port_name).unwrap();
            let pack_prog = compiler.compile_port(port, ProgramType::Pack).unwrap();
            let unpack_prog = compiler.compile_port(port, ProgramType::Unpack).unwrap();
            let hdr = vm.inspect_header(&pack_prog).unwrap();

            let mut buf = vec![0u8; hdr.max_data_size as usize];
            vm.pack(&pack_prog, val, &mut buf).unwrap();
            let unpacked = vm.unpack(&unpack_prog, &buf).unwrap();
            assert_eq!(&unpacked, val, "round-trip mismatch on port {port_name}");
        }
    }

    #[test]
    fn executes_dynamic_array_of_records_both_populated_and_empty() {
        let doc = r#"APX/1.3
N"RecArray"
P"Events"{"Label"a[4*]"Id"C}[3*]:={}
"#;
        let node = NodeParser::new().parse_str(doc).unwrap();
        let port = node.find_port("Events").unwrap();
        let compiler = Compiler::new();
        let pack_prog = compiler.compile_port(port, ProgramType::Pack).unwrap();
        let unpack_prog = compiler.compile_port(port, ProgramType::Unpack).unwrap();
        let vm = VirtualMachine::new();
        let hdr = vm.inspect_header(&pack_prog).unwrap();
        // 1 (dyn array len) + 3 * (1 + 4 + 1) = 19 bytes
        assert_eq!(hdr.max_data_size, 19);

        // Populated with 2 records
        let two = Value::Array(vec![
            Value::record([("Label", Value::from("Cat")), ("Id", Value::from(10u8))]),
            Value::record([("Label", Value::from("A")), ("Id", Value::from(20u8))]),
        ]);
        let mut buf = vec![0u8; hdr.max_data_size as usize];
        vm.pack(&pack_prog, &two, &mut buf).unwrap();
        assert_eq!(
            &buf[..13],
            &[
                2, // dynamic array length = 2
                3, b'C', b'a', b't', 0, 10, // Record 0
                1, b'A', 0, 0, 0, 20, // Record 1
            ]
        );
        assert_eq!(vm.unpack(&unpack_prog, &buf).unwrap(), two);

        // Empty dynamic array of records []
        let empty = Value::Array(vec![]);
        buf.fill(0xAA);
        let written = vm.pack(&pack_prog, &empty, &mut buf).unwrap();
        assert_eq!(written, 1);
        assert_eq!(buf[0], 0);
        assert_eq!(vm.unpack(&unpack_prog, &buf).unwrap(), empty);
    }

    #[test]
    fn enforces_limits_on_both_pack_and_unpack() {
        let doc = "APX/1.3\nN\"Lim\"\nP\"Percent\"C(0,100)[2]:={0, 0}\n";
        let node = NodeParser::new().parse_str(doc).unwrap();
        let port = node.find_port("Percent").unwrap();
        let compiler = Compiler::new();
        let pack_prog = compiler.compile_port(port, ProgramType::Pack).unwrap();
        let unpack_prog = compiler.compile_port(port, ProgramType::Unpack).unwrap();
        let vm = VirtualMachine::new();

        // Out-of-range pack fails before writing
        let mut buf = [0u8; 2];
        let bad = Value::array([50u8, 101u8]);
        assert_eq!(
            vm.pack(&pack_prog, &bad, &mut buf)
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::ValueRange)
        );

        // Out-of-range unpack fails after reading
        assert_eq!(
            vm.unpack(&unpack_prog, &[50, 101])
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::ValueRange)
        );

        // Wrong program direction rejected
        assert_eq!(
            vm.pack(&unpack_prog, &Value::array([1u8, 2u8]), &mut buf)
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::InvalidProgram)
        );
    }
}
