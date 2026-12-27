//! APX VM v2.1 bytecode program header, instruction definitions, [`ProgramEncoder`],
//! and [`ProgramDecoder`].
//!
//! Conforms to [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html).

use crate::error::{ApxError, ErrorCode, Result};
use crate::model::Limits;
use crate::{SizeType, TypeCode};

/// APX VM v2.1 major version header byte (`'2'` in ASCII).
pub const VM_MAJOR_VERSION: u8 = 0x32;
/// APX VM v2.1 minor version header byte (`'1'` in ASCII).
pub const VM_MINOR_VERSION: u8 = 0x31;

/// Program header flags and masks (Byte 2).
pub const HEADER_DATA_SIZE_VARIANT_MASK: u8 = 0x07;
pub const HEADER_FLAG_PACK_PROG: u8 = 0x08;
pub const HEADER_FLAG_DYNAMIC_DATA: u8 = 0x10;
pub const HEADER_FLAG_QUEUED_DATA: u8 = 0x20;
pub const HEADER_RESERVED_MASK: u8 = 0xC0;

/// Instruction byte bitfield masks.
pub const INSTR_FLAG: u8 = 0x80;
pub const INSTR_OPCODE_SHIFT: u8 = 4;
pub const INSTR_OPCODE_MASK: u8 = 0x07;
pub const INSTR_VARIANT_MASK: u8 = 0x0F;

/// VM program direction (`PACK` or `UNPACK`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProgramType {
    Pack,
    Unpack,
}

/// Decoded APX VM v2.1 program header metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgramHeader {
    pub program_type: ProgramType,
    pub max_data_size: u32,
    pub is_dynamic: bool,
    pub is_queued: bool,
    /// Element byte size when `is_queued == true`, otherwise `0`.
    pub element_size: u32,
    /// Derived queue capacity when `is_queued == true`, otherwise `0`.
    pub queue_length: u32,
}

/// APX VM v2.1 3-bit instruction opcodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum OpCode {
    Pack = 0,
    Unpack = 1,
    DataSize = 2,
    DataCtrl = 3,
    FlowCtrl = 4,
}

impl OpCode {
    const fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Pack),
            1 => Some(Self::Unpack),
            2 => Some(Self::DataSize),
            3 => Some(Self::DataCtrl),
            4 => Some(Self::FlowCtrl),
            _ => None,
        }
    }
}

/// Variant IDs for `DATA_CTRL` (Opcode 3).
pub mod data_ctrl {
    pub const RECORD_SELECT: u8 = 0;
    pub const RECORD_END: u8 = 1;
    pub const LIMIT_CHECK_UINT8: u8 = 2;
    pub const LIMIT_CHECK_UINT16: u8 = 3;
    pub const LIMIT_CHECK_UINT32: u8 = 4;
    pub const LIMIT_CHECK_UINT64: u8 = 5;
    pub const LIMIT_CHECK_INT8: u8 = 6;
    pub const LIMIT_CHECK_INT16: u8 = 7;
    pub const LIMIT_CHECK_INT32: u8 = 8;
    pub const LIMIT_CHECK_INT64: u8 = 9;
}

/// Variant IDs for `FLOW_CTRL` (Opcode 4).
pub mod flow_ctrl {
    pub const ARRAY_NEXT: u8 = 0;
}

/// Decoded high-level VM operation yielded by [`ProgramDecoder::next_operation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    Pack {
        type_code: TypeCode,
        array_len: u32,
        is_dynamic: bool,
    },
    Unpack {
        type_code: TypeCode,
        array_len: u32,
        is_dynamic: bool,
    },
    LimitCheckUnsigned {
        lower: u64,
        upper: u64,
        is_array: bool,
    },
    LimitCheckSigned {
        lower: i64,
        upper: i64,
        is_array: bool,
    },
    RecordSelect {
        field_name: String,
        is_first_field: bool,
    },
    RecordEnd,
    ArrayNext,
    ProgramEnd,
}

/// Encodes a single 1-byte VM instruction header.
pub const fn encode_instr_byte(opcode: OpCode, variant: u8, flag: bool) -> u8 {
    let mut byte =
        ((opcode as u8 & INSTR_OPCODE_MASK) << INSTR_OPCODE_SHIFT) | (variant & INSTR_VARIANT_MASK);
    if flag {
        byte |= INSTR_FLAG;
    }
    byte
}

/// Decodes a 1-byte VM instruction header into `(opcode, variant, flag)`.
pub const fn decode_instr_byte(byte: u8) -> Option<(OpCode, u8, bool)> {
    let flag = (byte & INSTR_FLAG) != 0;
    let opcode_bits = (byte >> INSTR_OPCODE_SHIFT) & INSTR_OPCODE_MASK;
    let variant = byte & INSTR_VARIANT_MASK;
    match OpCode::from_u8(opcode_bits) {
        Some(op) => Some((op, variant, flag)),
        None => None,
    }
}

/// Maps a [`TypeCode`] to its VM v2.1 `PACK`/`UNPACK` variant ID (`0..=15`).
pub const fn type_code_to_variant(tc: TypeCode) -> Option<u8> {
    match tc {
        TypeCode::UInt8 => Some(0),
        TypeCode::UInt16 => Some(1),
        TypeCode::UInt32 => Some(2),
        TypeCode::UInt64 => Some(3),
        TypeCode::Int8 => Some(4),
        TypeCode::Int16 => Some(5),
        TypeCode::Int32 => Some(6),
        TypeCode::Int64 => Some(7),
        TypeCode::Bool => Some(8),
        TypeCode::Byte => Some(9),
        TypeCode::Record => Some(10),
        TypeCode::Char => Some(12),
        TypeCode::Char8 => Some(13),
        TypeCode::Char16 => Some(14),
        TypeCode::Char32 => Some(15),
        _ => None,
    }
}

/// Maps a VM v2.1 `PACK`/`UNPACK` variant ID (`0..=15`) to a [`TypeCode`].
pub const fn variant_to_type_code(variant: u8) -> Option<TypeCode> {
    match variant {
        0 => Some(TypeCode::UInt8),
        1 => Some(TypeCode::UInt16),
        2 => Some(TypeCode::UInt32),
        3 => Some(TypeCode::UInt64),
        4 => Some(TypeCode::Int8),
        5 => Some(TypeCode::Int16),
        6 => Some(TypeCode::Int32),
        7 => Some(TypeCode::Int64),
        8 => Some(TypeCode::Bool),
        9 => Some(TypeCode::Byte),
        10 => Some(TypeCode::Record),
        12 => Some(TypeCode::Char),
        13 => Some(TypeCode::Char8),
        14 => Some(TypeCode::Char16),
        15 => Some(TypeCode::Char32),
        _ => None,
    }
}

const fn size_type_to_variant(st: SizeType) -> u8 {
    match st {
        SizeType::UInt8 => 0,
        SizeType::UInt16 => 1,
        SizeType::UInt32 => 2,
    }
}

const fn variant_to_size_type(variant: u8) -> Option<SizeType> {
    match variant {
        0 => Some(SizeType::UInt8),
        1 => Some(SizeType::UInt16),
        2 => Some(SizeType::UInt32),
        _ => None,
    }
}

const fn queued_size_variant(elem_size_type: SizeType, queue_size_type: SizeType) -> u8 {
    match (elem_size_type, queue_size_type) {
        (SizeType::UInt8, SizeType::UInt8) => 3,
        (SizeType::UInt8, SizeType::UInt16) => 4,
        (SizeType::UInt8, SizeType::UInt32) => 5,
        (SizeType::UInt16, SizeType::UInt8) => 6,
        (SizeType::UInt16, SizeType::UInt16) => 7,
        (SizeType::UInt16, SizeType::UInt32) => 8,
        (SizeType::UInt32, SizeType::UInt8) => 9,
        (SizeType::UInt32, SizeType::UInt16) => 10,
        (SizeType::UInt32, SizeType::UInt32) => 11,
    }
}

const fn decode_queued_size_variant(variant: u8) -> Option<(SizeType, SizeType)> {
    match variant {
        3 => Some((SizeType::UInt8, SizeType::UInt8)),
        4 => Some((SizeType::UInt8, SizeType::UInt16)),
        5 => Some((SizeType::UInt8, SizeType::UInt32)),
        6 => Some((SizeType::UInt16, SizeType::UInt8)),
        7 => Some((SizeType::UInt16, SizeType::UInt16)),
        8 => Some((SizeType::UInt16, SizeType::UInt32)),
        9 => Some((SizeType::UInt32, SizeType::UInt8)),
        10 => Some((SizeType::UInt32, SizeType::UInt16)),
        11 => Some((SizeType::UInt32, SizeType::UInt32)),
        _ => None,
    }
}

fn push_sized_u32(out: &mut Vec<u8>, value: u32, size_type: SizeType) {
    match size_type {
        SizeType::UInt8 => out.push(value as u8),
        SizeType::UInt16 => out.extend_from_slice(&(value as u16).to_le_bytes()),
        SizeType::UInt32 => out.extend_from_slice(&value.to_le_bytes()),
    }
}

/// Encoder for APX VM v2.1 bytecode programs.
#[derive(Debug, Default)]
pub struct ProgramEncoder {
    header: Vec<u8>,
    body: Vec<u8>,
}

impl ProgramEncoder {
    /// Creates an empty [`ProgramEncoder`].
    pub const fn new() -> Self {
        Self {
            header: Vec::new(),
            body: Vec::new(),
        }
    }

    /// Encodes the variable-length VM v2.1 program header.
    pub fn encode_program_header(
        &mut self,
        program_type: ProgramType,
        elem_size: u32,
        queue_len: u32,
        is_dynamic: bool,
    ) -> Result<()> {
        self.header.clear();
        self.header.push(VM_MAJOR_VERSION);
        self.header.push(VM_MINOR_VERSION);

        let is_queued = queue_len > 0;
        let (max_data_size, queued_ext) = if is_queued {
            if elem_size == 0 {
                return Err(ApxError::Code(ErrorCode::Length));
            }
            let elem_st = SizeType::from_max_len(elem_size);
            let queue_st = SizeType::from_max_len(queue_len);
            let queue_storage = queue_st.byte_size() as u32;
            let payload_size = elem_size
                .checked_mul(queue_len)
                .ok_or(ApxError::Code(ErrorCode::Length))?;
            let total = queue_storage
                .checked_add(payload_size)
                .ok_or(ApxError::Code(ErrorCode::Length))?;
            (total, Some((elem_st, queue_st)))
        } else {
            (elem_size, None)
        };

        let data_size_st = SizeType::from_max_len(max_data_size);
        let mut flags = size_type_to_variant(data_size_st) & HEADER_DATA_SIZE_VARIANT_MASK;
        if program_type == ProgramType::Pack {
            flags |= HEADER_FLAG_PACK_PROG;
        }
        if is_dynamic {
            flags |= HEADER_FLAG_DYNAMIC_DATA;
        }
        if is_queued {
            flags |= HEADER_FLAG_QUEUED_DATA;
        }

        self.header.push(flags);
        push_sized_u32(&mut self.header, max_data_size, data_size_st);

        if let Some((elem_st, queue_st)) = queued_ext {
            let variant = queued_size_variant(elem_st, queue_st);
            self.header
                .push(encode_instr_byte(OpCode::DataSize, variant, false));
            push_sized_u32(&mut self.header, elem_size, elem_st);
        }

        Ok(())
    }

    /// Encodes a `PACK` or `UNPACK` instruction header (without its trailing `ARRAY_SIZE`).
    pub fn encode_pack_unpack(
        &mut self,
        program_type: ProgramType,
        type_code: TypeCode,
        is_array: bool,
    ) -> Result<()> {
        let opcode = match program_type {
            ProgramType::Pack => OpCode::Pack,
            ProgramType::Unpack => OpCode::Unpack,
        };
        let variant =
            type_code_to_variant(type_code).ok_or(ApxError::Code(ErrorCode::ElementType))?;
        self.body.push(encode_instr_byte(opcode, variant, is_array));
        Ok(())
    }

    /// Encodes a `DATA_SIZE` array-size instruction (`ARRAY_SIZE_UINT8/16/32`).
    pub fn encode_array_size(&mut self, array_len: u32, is_dynamic: bool) -> Result<()> {
        if array_len == 0 {
            return Err(ApxError::Code(ErrorCode::Length));
        }
        let st = SizeType::from_max_len(array_len);
        let variant = size_type_to_variant(st);
        self.body
            .push(encode_instr_byte(OpCode::DataSize, variant, is_dynamic));
        push_sized_u32(&mut self.body, array_len, st);
        Ok(())
    }

    /// Encodes a `DATA_CTRL` `LIMIT_CHECK_*` instruction matching `type_code` and `limits`.
    pub fn encode_limit_check(
        &mut self,
        type_code: TypeCode,
        limits: Limits,
        is_array: bool,
    ) -> Result<()> {
        limits.validate_for(type_code)?;
        match (type_code, limits) {
            (TypeCode::UInt8 | TypeCode::Byte, Limits::Unsigned { lower, upper }) => {
                self.body.push(encode_instr_byte(
                    OpCode::DataCtrl,
                    data_ctrl::LIMIT_CHECK_UINT8,
                    is_array,
                ));
                self.body.push(lower as u8);
                self.body.push(upper as u8);
            }
            (TypeCode::UInt16, Limits::Unsigned { lower, upper }) => {
                self.body.push(encode_instr_byte(
                    OpCode::DataCtrl,
                    data_ctrl::LIMIT_CHECK_UINT16,
                    is_array,
                ));
                self.body.extend_from_slice(&(lower as u16).to_le_bytes());
                self.body.extend_from_slice(&(upper as u16).to_le_bytes());
            }
            (TypeCode::UInt32, Limits::Unsigned { lower, upper }) => {
                self.body.push(encode_instr_byte(
                    OpCode::DataCtrl,
                    data_ctrl::LIMIT_CHECK_UINT32,
                    is_array,
                ));
                self.body.extend_from_slice(&(lower as u32).to_le_bytes());
                self.body.extend_from_slice(&(upper as u32).to_le_bytes());
            }
            (TypeCode::UInt64, Limits::Unsigned { lower, upper }) => {
                self.body.push(encode_instr_byte(
                    OpCode::DataCtrl,
                    data_ctrl::LIMIT_CHECK_UINT64,
                    is_array,
                ));
                self.body.extend_from_slice(&lower.to_le_bytes());
                self.body.extend_from_slice(&upper.to_le_bytes());
            }
            (TypeCode::Int8, Limits::Signed { lower, upper }) => {
                self.body.push(encode_instr_byte(
                    OpCode::DataCtrl,
                    data_ctrl::LIMIT_CHECK_INT8,
                    is_array,
                ));
                self.body.extend_from_slice(&(lower as i8).to_le_bytes());
                self.body.extend_from_slice(&(upper as i8).to_le_bytes());
            }
            (TypeCode::Int16, Limits::Signed { lower, upper }) => {
                self.body.push(encode_instr_byte(
                    OpCode::DataCtrl,
                    data_ctrl::LIMIT_CHECK_INT16,
                    is_array,
                ));
                self.body.extend_from_slice(&(lower as i16).to_le_bytes());
                self.body.extend_from_slice(&(upper as i16).to_le_bytes());
            }
            (TypeCode::Int32, Limits::Signed { lower, upper }) => {
                self.body.push(encode_instr_byte(
                    OpCode::DataCtrl,
                    data_ctrl::LIMIT_CHECK_INT32,
                    is_array,
                ));
                self.body.extend_from_slice(&(lower as i32).to_le_bytes());
                self.body.extend_from_slice(&(upper as i32).to_le_bytes());
            }
            (TypeCode::Int64, Limits::Signed { lower, upper }) => {
                self.body.push(encode_instr_byte(
                    OpCode::DataCtrl,
                    data_ctrl::LIMIT_CHECK_INT64,
                    is_array,
                ));
                self.body.extend_from_slice(&lower.to_le_bytes());
                self.body.extend_from_slice(&upper.to_le_bytes());
            }
            _ => return Err(ApxError::Code(ErrorCode::InvalidInstruction)),
        }
        Ok(())
    }

    /// Encodes a `RECORD_SELECT` instruction followed by a null-terminated ASCII field name.
    pub fn encode_record_select(&mut self, field_name: &str, is_first_field: bool) -> Result<()> {
        if field_name.is_empty() || !field_name.is_ascii() || field_name.contains('\0') {
            return Err(ApxError::Code(ErrorCode::InvalidName));
        }
        self.body.push(encode_instr_byte(
            OpCode::DataCtrl,
            data_ctrl::RECORD_SELECT,
            is_first_field,
        ));
        self.body.extend_from_slice(field_name.as_bytes());
        self.body.push(0);
        Ok(())
    }

    /// Encodes a `RECORD_END` instruction.
    pub fn encode_record_end(&mut self) {
        self.body.push(encode_instr_byte(
            OpCode::DataCtrl,
            data_ctrl::RECORD_END,
            false,
        ));
    }

    /// Encodes an `ARRAY_NEXT` flow-control instruction.
    pub fn encode_array_next(&mut self) {
        self.body.push(encode_instr_byte(
            OpCode::FlowCtrl,
            flow_ctrl::ARRAY_NEXT,
            false,
        ));
    }

    /// Consumes the encoder and returns the complete `[header || body]` bytecode program.
    pub fn finish(mut self) -> Vec<u8> {
        self.header.extend_from_slice(&self.body);
        self.header
    }
}

/// Safe slice-based decoder for APX VM v2.1 bytecode programs.
#[derive(Debug)]
pub struct ProgramDecoder<'a> {
    program: &'a [u8],
    read_pos: usize,
    marks: Vec<usize>,
}

impl<'a> ProgramDecoder<'a> {
    /// Creates a new [`ProgramDecoder`] positioned at byte `0` of `program`.
    pub const fn new(program: &'a [u8]) -> Self {
        Self {
            program,
            read_pos: 0,
            marks: Vec::new(),
        }
    }

    /// Saves the current instruction offset on the loop-mark stack (for `ARRAY_NEXT`).
    pub fn push_mark(&mut self) {
        self.marks.push(self.read_pos);
    }

    /// Jumps back to the top loop mark without removing it.
    pub fn jump_to_mark(&mut self) -> Result<()> {
        let mark = *self
            .marks
            .last()
            .ok_or(ApxError::Code(ErrorCode::InvalidInstruction))?;
        self.read_pos = mark;
        Ok(())
    }

    /// Removes the top loop mark after finishing an array-of-records loop.
    pub fn pop_mark(&mut self) -> Result<()> {
        self.marks
            .pop()
            .map(|_| ())
            .ok_or(ApxError::Code(ErrorCode::InvalidInstruction))
    }

    fn read_bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let remaining = self.program.len().saturating_sub(self.read_pos);
        if count > remaining {
            return Err(ApxError::Code(ErrorCode::UnexpectedEnd));
        }
        let end = self.read_pos + count;
        let slice = &self.program[self.read_pos..end];
        self.read_pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_sized_u32(&mut self, size_type: SizeType) -> Result<u32> {
        match size_type {
            SizeType::UInt8 => Ok(u32::from(self.read_u8()?)),
            SizeType::UInt16 => {
                let b = self.read_bytes(2)?;
                Ok(u32::from(u16::from_le_bytes([b[0], b[1]])))
            }
            SizeType::UInt32 => {
                let b = self.read_bytes(4)?;
                Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            }
        }
    }

    /// Parses and validates the VM v2.1 program header, advancing to the first instruction.
    pub fn parse_header(&mut self) -> Result<ProgramHeader> {
        if self.program.len().saturating_sub(self.read_pos) < 4 {
            return Err(ApxError::Code(ErrorCode::InvalidHeader));
        }
        let major = self.read_u8()?;
        let minor = self.read_u8()?;
        if major != VM_MAJOR_VERSION || minor != VM_MINOR_VERSION {
            return Err(ApxError::Version {
                found: format!("VM/{}.{}", major as char, minor as char),
                expected: "VM/2.1".to_owned(),
            });
        }

        let flags = self.read_u8()?;
        if (flags & HEADER_RESERVED_MASK) != 0 {
            return Err(ApxError::Code(ErrorCode::InvalidHeader));
        }

        let data_size_st = variant_to_size_type(flags & HEADER_DATA_SIZE_VARIANT_MASK)
            .ok_or(ApxError::Code(ErrorCode::InvalidHeader))?;
        let program_type = if (flags & HEADER_FLAG_PACK_PROG) != 0 {
            ProgramType::Pack
        } else {
            ProgramType::Unpack
        };
        let is_dynamic = (flags & HEADER_FLAG_DYNAMIC_DATA) != 0;
        let is_queued = (flags & HEADER_FLAG_QUEUED_DATA) != 0;

        let max_data_size = self.read_sized_u32(data_size_st)?;

        let (element_size, queue_length) = if is_queued {
            let instr = self.read_u8()?;
            let (opcode, variant, flag) =
                decode_instr_byte(instr).ok_or(ApxError::Code(ErrorCode::InvalidHeader))?;
            if opcode != OpCode::DataSize || flag {
                return Err(ApxError::Code(ErrorCode::InvalidHeader));
            }
            let (elem_st, queue_st) = decode_queued_size_variant(variant)
                .ok_or(ApxError::Code(ErrorCode::InvalidHeader))?;
            let elem_size = self.read_sized_u32(elem_st)?;
            let queue_storage = queue_st.byte_size() as u32;
            if elem_size == 0 || max_data_size < queue_storage {
                return Err(ApxError::Code(ErrorCode::InvalidHeader));
            }
            let rem = max_data_size - queue_storage;
            if !rem.is_multiple_of(elem_size) {
                return Err(ApxError::Code(ErrorCode::InvalidHeader));
            }
            (elem_size, rem / elem_size)
        } else {
            (0, 0)
        };

        Ok(ProgramHeader {
            program_type,
            max_data_size,
            is_dynamic,
            is_queued,
            element_size,
            queue_length,
        })
    }

    /// Decodes the next [`Operation`] from the bytecode stream.
    pub fn next_operation(&mut self) -> Result<Operation> {
        if self.read_pos >= self.program.len() {
            return Ok(Operation::ProgramEnd);
        }

        let instr = self.read_u8()?;
        let (opcode, variant, flag) =
            decode_instr_byte(instr).ok_or(ApxError::Code(ErrorCode::InvalidInstruction))?;

        match opcode {
            OpCode::Pack | OpCode::Unpack => {
                let type_code = variant_to_type_code(variant)
                    .ok_or(ApxError::Code(ErrorCode::InvalidInstruction))?;
                let (array_len, is_dynamic) = if flag {
                    self.decode_array_size()?
                } else {
                    (0, false)
                };
                if opcode == OpCode::Pack {
                    Ok(Operation::Pack {
                        type_code,
                        array_len,
                        is_dynamic,
                    })
                } else {
                    Ok(Operation::Unpack {
                        type_code,
                        array_len,
                        is_dynamic,
                    })
                }
            }
            OpCode::DataCtrl => self.decode_data_ctrl(variant, flag),
            OpCode::FlowCtrl => {
                if variant == flow_ctrl::ARRAY_NEXT {
                    Ok(Operation::ArrayNext)
                } else {
                    Err(ApxError::Code(ErrorCode::InvalidInstruction))
                }
            }
            OpCode::DataSize => Err(ApxError::Code(ErrorCode::InvalidInstruction)),
        }
    }

    fn decode_array_size(&mut self) -> Result<(u32, bool)> {
        let instr = self.read_u8()?;
        let (opcode, variant, is_dynamic) =
            decode_instr_byte(instr).ok_or(ApxError::Code(ErrorCode::InvalidInstruction))?;
        if opcode != OpCode::DataSize {
            return Err(ApxError::Code(ErrorCode::InvalidInstruction));
        }
        let st =
            variant_to_size_type(variant).ok_or(ApxError::Code(ErrorCode::InvalidInstruction))?;
        let array_len = self.read_sized_u32(st)?;
        Ok((array_len, is_dynamic))
    }

    fn decode_data_ctrl(&mut self, variant: u8, flag: bool) -> Result<Operation> {
        match variant {
            data_ctrl::RECORD_SELECT => {
                let rest = &self.program[self.read_pos..];
                let nul_rel = rest
                    .iter()
                    .position(|&b| b == 0)
                    .ok_or(ApxError::Code(ErrorCode::UnexpectedEnd))?;
                let name_bytes = &rest[..nul_rel];
                if !name_bytes.is_ascii() {
                    return Err(ApxError::Code(ErrorCode::InvalidName));
                }
                let field_name = std::str::from_utf8(name_bytes)
                    .map_err(|_| ApxError::Code(ErrorCode::InvalidName))?
                    .to_owned();
                self.read_pos += nul_rel + 1;
                Ok(Operation::RecordSelect {
                    field_name,
                    is_first_field: flag,
                })
            }
            data_ctrl::RECORD_END => Ok(Operation::RecordEnd),
            data_ctrl::LIMIT_CHECK_UINT8 => {
                let b = self.read_bytes(2)?;
                Ok(Operation::LimitCheckUnsigned {
                    lower: u64::from(b[0]),
                    upper: u64::from(b[1]),
                    is_array: flag,
                })
            }
            data_ctrl::LIMIT_CHECK_UINT16 => {
                let b = self.read_bytes(4)?;
                Ok(Operation::LimitCheckUnsigned {
                    lower: u64::from(u16::from_le_bytes([b[0], b[1]])),
                    upper: u64::from(u16::from_le_bytes([b[2], b[3]])),
                    is_array: flag,
                })
            }
            data_ctrl::LIMIT_CHECK_UINT32 => {
                let b = self.read_bytes(8)?;
                Ok(Operation::LimitCheckUnsigned {
                    lower: u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                    upper: u64::from(u32::from_le_bytes([b[4], b[5], b[6], b[7]])),
                    is_array: flag,
                })
            }
            data_ctrl::LIMIT_CHECK_UINT64 => {
                let b = self.read_bytes(16)?;
                Ok(Operation::LimitCheckUnsigned {
                    lower: u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
                    upper: u64::from_le_bytes([
                        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15],
                    ]),
                    is_array: flag,
                })
            }
            data_ctrl::LIMIT_CHECK_INT8 => {
                let b = self.read_bytes(2)?;
                Ok(Operation::LimitCheckSigned {
                    lower: i64::from(i8::from_le_bytes([b[0]])),
                    upper: i64::from(i8::from_le_bytes([b[1]])),
                    is_array: flag,
                })
            }
            data_ctrl::LIMIT_CHECK_INT16 => {
                let b = self.read_bytes(4)?;
                Ok(Operation::LimitCheckSigned {
                    lower: i64::from(i16::from_le_bytes([b[0], b[1]])),
                    upper: i64::from(i16::from_le_bytes([b[2], b[3]])),
                    is_array: flag,
                })
            }
            data_ctrl::LIMIT_CHECK_INT32 => {
                let b = self.read_bytes(8)?;
                Ok(Operation::LimitCheckSigned {
                    lower: i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                    upper: i64::from(i32::from_le_bytes([b[4], b[5], b[6], b[7]])),
                    is_array: flag,
                })
            }
            data_ctrl::LIMIT_CHECK_INT64 => {
                let b = self.read_bytes(16)?;
                Ok(Operation::LimitCheckSigned {
                    lower: i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
                    upper: i64::from_le_bytes([
                        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15],
                    ]),
                    is_array: flag,
                })
            }
            _ => Err(ApxError::Code(ErrorCode::InvalidInstruction)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_standard_and_queued_headers() {
        // Simple PACK program, 4 bytes, non-dynamic, non-queued
        let mut enc = ProgramEncoder::new();
        enc.encode_program_header(ProgramType::Pack, 4, 0, false)
            .unwrap();
        let bytes = enc.finish();
        assert_eq!(bytes, vec![0x32, 0x31, 0x08, 0x04]);

        let mut dec = ProgramDecoder::new(&bytes);
        let hdr = dec.parse_header().unwrap();
        assert_eq!(
            hdr,
            ProgramHeader {
                program_type: ProgramType::Pack,
                max_data_size: 4,
                is_dynamic: false,
                is_queued: false,
                element_size: 0,
                queue_length: 0,
            }
        );

        // Queued UNPACK program: elem_size = 300 (u16), queue_len = 10 (u8)
        // max_data_size = 1 + 300 * 10 = 3001 (u16)
        let mut enc = ProgramEncoder::new();
        enc.encode_program_header(ProgramType::Unpack, 300, 10, true)
            .unwrap();
        let bytes = enc.finish();

        let mut dec = ProgramDecoder::new(&bytes);
        let hdr = dec.parse_header().unwrap();
        assert_eq!(
            hdr,
            ProgramHeader {
                program_type: ProgramType::Unpack,
                max_data_size: 3001,
                is_dynamic: true,
                is_queued: true,
                element_size: 300,
                queue_length: 10,
            }
        );
    }

    #[test]
    fn encodes_and_decodes_instruction_sequence() {
        let mut enc = ProgramEncoder::new();
        enc.encode_program_header(ProgramType::Pack, 13, 0, true)
            .unwrap();
        enc.encode_pack_unpack(ProgramType::Pack, TypeCode::Record, false)
            .unwrap();
        enc.encode_record_select("Name", true).unwrap();
        enc.encode_pack_unpack(ProgramType::Pack, TypeCode::Char, true)
            .unwrap();
        enc.encode_array_size(8, true).unwrap();
        enc.encode_record_select("Status", false).unwrap();
        enc.encode_limit_check(
            TypeCode::UInt32,
            Limits::Unsigned {
                lower: 0,
                upper: 1000,
            },
            false,
        )
        .unwrap();
        enc.encode_pack_unpack(ProgramType::Pack, TypeCode::UInt32, false)
            .unwrap();
        enc.encode_record_end();

        let prog = enc.finish();
        let mut dec = ProgramDecoder::new(&prog);
        let hdr = dec.parse_header().unwrap();
        assert_eq!(hdr.max_data_size, 13);
        assert!(hdr.is_dynamic);

        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::Pack {
                type_code: TypeCode::Record,
                array_len: 0,
                is_dynamic: false,
            }
        );
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::RecordSelect {
                field_name: "Name".into(),
                is_first_field: true,
            }
        );
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::Pack {
                type_code: TypeCode::Char,
                array_len: 8,
                is_dynamic: true,
            }
        );
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::RecordSelect {
                field_name: "Status".into(),
                is_first_field: false,
            }
        );
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::LimitCheckUnsigned {
                lower: 0,
                upper: 1000,
                is_array: false,
            }
        );
        assert_eq!(
            dec.next_operation().unwrap(),
            Operation::Pack {
                type_code: TypeCode::UInt32,
                array_len: 0,
                is_dynamic: false,
            }
        );
        assert_eq!(dec.next_operation().unwrap(), Operation::RecordEnd);
        assert_eq!(dec.next_operation().unwrap(), Operation::ProgramEnd);
    }
}
