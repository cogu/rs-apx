//! APX VM v2.1 bytecode compiler ([`Compiler`]).
//!
//! Compiles finalized [`Port`] and [`DataElement`] definitions into binary
//! APX VM v2.1 `PACK` and `UNPACK` programs per
//! [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html).

use crate::error::{ApxError, ErrorCode, Result};
use crate::model::{DataElement, Port};
use crate::vm::program::{ProgramEncoder, ProgramType};
use crate::{SizeType, TypeCode};

/// Compiles finalized APX ports and data elements into VM v2.1 bytecode programs.
#[derive(Debug, Default)]
pub struct Compiler;

impl Compiler {
    /// Creates a new [`Compiler`].
    pub const fn new() -> Self {
        Self
    }

    /// Compiles a finalized [`Port`] into a VM v2.1 `PACK` or `UNPACK` bytecode program.
    pub fn compile_port(&self, port: &Port, program_type: ProgramType) -> Result<Vec<u8>> {
        let effective = port
            .effective_element()
            .ok_or(ApxError::Code(ErrorCode::PortSignature))?;
        self.compile_data_element(effective, program_type, port.queue_len())
    }

    /// Compiles an effective [`DataElement`] into a VM v2.1 bytecode program.
    pub fn compile_data_element(
        &self,
        element: &DataElement,
        program_type: ProgramType,
        queue_len: u32,
    ) -> Result<Vec<u8>> {
        let mut encoder = ProgramEncoder::new();
        let mut is_dynamic = false;
        let data_size = compile_element(element, program_type, &mut encoder, &mut is_dynamic)?;
        encoder.encode_program_header(program_type, data_size, queue_len, is_dynamic)?;
        Ok(encoder.finish())
    }
}

fn compile_element(
    element: &DataElement,
    program_type: ProgramType,
    encoder: &mut ProgramEncoder,
    is_dynamic_any: &mut bool,
) -> Result<u32> {
    if element.type_code == TypeCode::None || element.type_code.is_type_ref() {
        return Err(ApxError::Code(ErrorCode::InvalidTypeRef));
    }

    let elem_size = if element.type_code == TypeCode::Record {
        compile_record(element, program_type, encoder, is_dynamic_any)?
    } else {
        compile_primitive(element, program_type, encoder, is_dynamic_any)?
    };

    if let Some(array_len) = element.array_len {
        let mut total = elem_size
            .checked_mul(array_len)
            .ok_or(ApxError::Code(ErrorCode::Length))?;
        if element.is_dynamic_array {
            let prefix = SizeType::from_max_len(array_len).byte_size() as u32;
            total = total
                .checked_add(prefix)
                .ok_or(ApxError::Code(ErrorCode::Length))?;
        }
        Ok(total)
    } else {
        Ok(elem_size)
    }
}

fn compile_record(
    element: &DataElement,
    program_type: ProgramType,
    encoder: &mut ProgramEncoder,
    is_dynamic_any: &mut bool,
) -> Result<u32> {
    if element.elements.is_empty() {
        return Err(ApxError::Code(ErrorCode::EmptyRecord));
    }

    let is_array = element.is_array();
    encoder.encode_pack_unpack(program_type, TypeCode::Record, is_array)?;
    if let Some(array_len) = element.array_len {
        encoder.encode_array_size(array_len, element.is_dynamic_array)?;
        if element.is_dynamic_array {
            *is_dynamic_any = true;
        }
    }

    let mut record_size = 0u32;
    for (idx, child) in element.elements.iter().enumerate() {
        let field_name = child
            .name
            .as_deref()
            .ok_or(ApxError::Code(ErrorCode::NameMissing))?;
        encoder.encode_record_select(field_name, idx == 0)?;
        let child_size = compile_element(child, program_type, encoder, is_dynamic_any)?;
        if child_size == 0 {
            return Err(ApxError::Code(ErrorCode::Length));
        }
        record_size = record_size
            .checked_add(child_size)
            .ok_or(ApxError::Code(ErrorCode::Length))?;
    }

    encoder.encode_record_end();
    if is_array {
        encoder.encode_array_next();
    }
    Ok(record_size)
}

fn compile_primitive(
    element: &DataElement,
    program_type: ProgramType,
    encoder: &mut ProgramEncoder,
    is_dynamic_any: &mut bool,
) -> Result<u32> {
    let elem_size = element
        .type_code
        .byte_size()
        .ok_or(ApxError::Code(ErrorCode::ElementType))? as u32;
    let is_array = element.is_array();

    // Per VM v2.1: LIMIT_CHECK precedes PACK, and follows UNPACK.
    if program_type == ProgramType::Pack
        && let Some(limits) = element.limits
    {
        encoder.encode_limit_check(element.type_code, limits, is_array)?;
    }

    encoder.encode_pack_unpack(program_type, element.type_code, is_array)?;
    if let Some(array_len) = element.array_len {
        encoder.encode_array_size(array_len, element.is_dynamic_array)?;
        if element.is_dynamic_array {
            *is_dynamic_any = true;
        }
    }

    if program_type == ProgramType::Unpack
        && let Some(limits) = element.limits
    {
        encoder.encode_limit_check(element.type_code, limits, is_array)?;
    }

    Ok(elem_size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::NodeParser;
    use crate::vm::program::{Operation, ProgramDecoder};

    #[test]
    fn compiles_pack_and_unpack_with_correct_limit_check_order() {
        let doc = "APX/1.3\nN\"Demo\"\nP\"Temp\"c(-40,125):=20\n";
        let node = NodeParser::new().parse_str(doc).unwrap();
        let port = node.find_port("Temp").unwrap();
        let compiler = Compiler::new();

        // PACK: LIMIT_CHECK_INT8 before PACK INT8
        let pack_prog = compiler.compile_port(port, ProgramType::Pack).unwrap();
        let mut dec = ProgramDecoder::new(&pack_prog);
        let hdr = dec.parse_header().unwrap();
        assert_eq!(hdr.program_type, ProgramType::Pack);
        assert_eq!(hdr.max_data_size, 1);
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::LimitCheckSigned {
                lower: -40,
                upper: 125,
                is_array: false,
            }
        );
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::Pack {
                type_code: TypeCode::Int8,
                array_len: 0,
                is_dynamic: false,
            }
        );
        assert_eq!(dec.next_operation().unwrap(), Operation::ProgramEnd);

        // UNPACK: UNPACK INT8 before LIMIT_CHECK_INT8
        let unpack_prog = compiler.compile_port(port, ProgramType::Unpack).unwrap();
        let mut dec = ProgramDecoder::new(&unpack_prog);
        let hdr = dec.parse_header().unwrap();
        assert_eq!(hdr.program_type, ProgramType::Unpack);
        assert_eq!(hdr.max_data_size, 1);
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::Unpack {
                type_code: TypeCode::Int8,
                array_len: 0,
                is_dynamic: false,
            }
        );
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::LimitCheckSigned {
                lower: -40,
                upper: 125,
                is_array: false,
            }
        );
        assert_eq!(dec.next_operation().unwrap(), Operation::ProgramEnd);
    }

    #[test]
    fn computes_exact_data_sizes_for_dynamic_and_queued_ports() {
        let doc = r#"APX/1.3
N"Sizes"
P"DynRec"{"Name"a[8*]"Status"L}:={"", 0}
P"RecArr"{"Label"a[4*]"Id"C}[2]:={{"", 0}, {"", 0}}
R"Queued"S:=0, Q[10]
"#;
        let node = NodeParser::new().parse_str(doc).unwrap();
        let compiler = Compiler::new();

        // {"Name"a[8*]"Status"L} -> (1 + 8) + 4 = 13 bytes, dynamic
        let prog = compiler
            .compile_port(node.find_port("DynRec").unwrap(), ProgramType::Pack)
            .unwrap();
        let hdr = ProgramDecoder::new(&prog).parse_header().unwrap();
        assert_eq!(hdr.max_data_size, 13);
        assert!(hdr.is_dynamic);
        assert!(!hdr.is_queued);

        // {"Label"a[4*]"Id"C}[2] -> 2 * (1 + 4 + 1) = 12 bytes, dynamic
        let prog = compiler
            .compile_port(node.find_port("RecArr").unwrap(), ProgramType::Pack)
            .unwrap();
        let hdr = ProgramDecoder::new(&prog).parse_header().unwrap();
        assert_eq!(hdr.max_data_size, 12);
        assert!(hdr.is_dynamic);

        // S, Q[10] -> 1 (queue u8 len) + 10 * 2 = 21 bytes
        let prog = compiler
            .compile_port(node.find_port("Queued").unwrap(), ProgramType::Unpack)
            .unwrap();
        let hdr = ProgramDecoder::new(&prog).parse_header().unwrap();
        assert_eq!(hdr.max_data_size, 21);
        assert!(hdr.is_queued);
        assert_eq!(hdr.element_size, 2);
        assert_eq!(hdr.queue_length, 10);
    }
}
