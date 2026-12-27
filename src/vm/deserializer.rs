//! Binary data deserializer ([`Deserializer`]) and padded read buffer ([`ReadBuffer`]).
//!
//! Unpacks little-endian binary payloads into [`Value`] trees with deterministic
//! `padded_next` slot advancement per
//! [APX Data Serialization Rules](https://apx.readthedocs.io/en/latest/specifications/vm/serialization_rules.html).

use std::collections::BTreeMap;

use crate::error::{ApxError, ErrorCode, Result};
use crate::value::Value;
use crate::{SizeType, TypeCode};

/// Bounds-checked immutable byte buffer with deterministic `padded_next` slot tracking.
#[derive(Debug)]
pub struct ReadBuffer<'a> {
    data: &'a [u8],
    read_pos: usize,
    padded_read_pos: Option<usize>,
}

impl<'a> ReadBuffer<'a> {
    /// Wraps a source byte slice starting at offset `0`.
    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            read_pos: 0,
            padded_read_pos: None,
        }
    }

    /// Returns the number of unread bytes remaining.
    pub const fn remaining(&self) -> usize {
        self.data.len() - self.read_pos
    }

    /// Returns the number of bytes read so far.
    pub const fn bytes_read(&self) -> usize {
        self.read_pos
    }

    /// Advances `read_pos` to `padded_read_pos` if a previous dynamic array
    /// had unused capacity in its statically reserved slot.
    pub fn prepare_for_read(&mut self) -> Result<()> {
        if let Some(padded) = self.padded_read_pos.take() {
            if padded > self.data.len() {
                return Err(ApxError::BufferBoundary {
                    needed: padded - self.read_pos,
                    remaining: self.remaining(),
                });
            }
            self.read_pos = padded;
        }
        Ok(())
    }

    /// Schedules deterministic slot padding to end at byte offset `padded_pos`.
    pub fn set_padded_read_pos(&mut self, padded_pos: usize) -> Result<()> {
        if padded_pos > self.data.len() {
            return Err(ApxError::BufferBoundary {
                needed: padded_pos.saturating_sub(self.read_pos),
                remaining: self.remaining(),
            });
        }
        self.padded_read_pos = Some(padded_pos);
        Ok(())
    }

    /// Reads an exact slice of `count` bytes without copying.
    pub fn read_bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        if count > self.remaining() {
            return Err(ApxError::BufferBoundary {
                needed: count,
                remaining: self.remaining(),
            });
        }
        let end = self.read_pos + count;
        let slice = &self.data[self.read_pos..end];
        self.read_pos = end;
        Ok(slice)
    }

    /// Reads a dynamic array length prefix (`u8`, `u16` LE, or `u32` LE).
    pub fn read_dynamic_len(&mut self, size_type: SizeType) -> Result<usize> {
        match size_type {
            SizeType::UInt8 => {
                let b = self.read_bytes(1)?;
                Ok(usize::from(b[0]))
            }
            SizeType::UInt16 => {
                let b = self.read_bytes(2)?;
                Ok(usize::from(u16::from_le_bytes([b[0], b[1]])))
            }
            SizeType::UInt32 => {
                let b = self.read_bytes(4)?;
                let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                usize::try_from(v).map_err(|_| ApxError::Code(ErrorCode::Length))
            }
        }
    }
}

#[derive(Debug)]
struct DeserializerFrame {
    value: Value,
    type_code: TypeCode,
    field_name: Option<String>,
    array_len: usize,
    max_array_len: usize,
    dynamic_size_type: Option<SizeType>,
    array_index: usize,
}

impl DeserializerFrame {
    const fn empty() -> Self {
        Self {
            value: Value::None,
            type_code: TypeCode::None,
            field_name: None,
            array_len: 0,
            max_array_len: 0,
            dynamic_size_type: None,
            array_index: 0,
        }
    }

    fn record() -> Self {
        Self {
            value: Value::Record(BTreeMap::new()),
            type_code: TypeCode::Record,
            field_name: None,
            array_len: 0,
            max_array_len: 0,
            dynamic_size_type: None,
            array_index: 0,
        }
    }
}

/// Stack-based APX binary deserializer reading from a borrowed [`ReadBuffer`]
/// and constructing an owned [`Value`].
#[derive(Debug)]
pub struct Deserializer<'a> {
    buffer: ReadBuffer<'a>,
    stack: Vec<DeserializerFrame>,
}

impl<'a> Deserializer<'a> {
    /// Creates a new [`Deserializer`] reading from `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self {
            buffer: ReadBuffer::new(buf),
            stack: vec![DeserializerFrame::empty()],
        }
    }

    /// Returns the number of bytes read from the buffer so far.
    pub const fn bytes_read(&self) -> usize {
        self.buffer.bytes_read()
    }

    /// Returns a reference to the current unpacked [`Value`].
    pub fn value(&self) -> &Value {
        &self.current().value
    }

    /// Consumes the deserializer and returns the unpacked [`Value`].
    pub fn into_value(mut self) -> Value {
        self.stack.pop().map_or(Value::None, |frame| frame.value)
    }

    /// Returns `true` when the active frame is a dynamic array with zero elements.
    pub fn is_empty_dynamic_array(&self) -> bool {
        let state = self.current();
        state.dynamic_size_type.is_some() && state.array_len == 0
    }

    fn current(&self) -> &DeserializerFrame {
        self.stack
            .last()
            .expect("deserializer frame stack is never empty")
    }

    fn current_mut(&mut self) -> &mut DeserializerFrame {
        self.stack
            .last_mut()
            .expect("deserializer frame stack is never empty")
    }

    /// Validates that the unpacked signed integer scalar (or every element of an array)
    /// falls within `lower..=upper`.
    pub fn check_value_range_signed(&self, lower: i64, upper: i64, is_array: bool) -> Result<()> {
        let value = &self.current().value;
        if is_array {
            let items = value.as_array().ok_or_else(|| ApxError::ValueType {
                expected: "array",
                actual: value.type_name(),
            })?;
            for item in items {
                let v = item.to_i64()?;
                if v < lower || v > upper {
                    return Err(ApxError::value_range(format!(
                        "unpacked value {v} outside range ({lower}..={upper})"
                    )));
                }
            }
            Ok(())
        } else {
            let v = value.to_i64()?;
            if v < lower || v > upper {
                return Err(ApxError::value_range(format!(
                    "unpacked value {v} outside range ({lower}..={upper})"
                )));
            }
            Ok(())
        }
    }

    /// Validates that the unpacked unsigned integer scalar (or every element of an array)
    /// falls within `lower..=upper`.
    pub fn check_value_range_unsigned(&self, lower: u64, upper: u64, is_array: bool) -> Result<()> {
        let value = &self.current().value;
        if is_array {
            if let Some(bytes) = value.as_bytes() {
                for &b in bytes {
                    let v = u64::from(b);
                    if v < lower || v > upper {
                        return Err(ApxError::value_range(format!(
                            "unpacked byte {v} outside range ({lower}..={upper})"
                        )));
                    }
                }
                return Ok(());
            }
            let items = value.as_array().ok_or_else(|| ApxError::ValueType {
                expected: "array",
                actual: value.type_name(),
            })?;
            for item in items {
                let v = item.to_u64()?;
                if v < lower || v > upper {
                    return Err(ApxError::value_range(format!(
                        "unpacked value {v} outside range ({lower}..={upper})"
                    )));
                }
            }
            Ok(())
        } else {
            if let Some(bytes) = value.as_bytes()
                && bytes.len() == 1
            {
                let v = u64::from(bytes[0]);
                if v < lower || v > upper {
                    return Err(ApxError::value_range(format!(
                        "unpacked byte {v} outside range ({lower}..={upper})"
                    )));
                }
                return Ok(());
            }
            let v = value.to_u64()?;
            if v < lower || v > upper {
                return Err(ApxError::value_range(format!(
                    "unpacked value {v} outside range ({lower}..={upper})"
                )));
            }
            Ok(())
        }
    }

    /// Unpacks a `UINT8` scalar or array (`C`, `C[N]`, `C[N*]`).
    pub fn unpack_uint8(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::UInt8, array_len, dynamic_size_type)
    }

    /// Unpacks a `UINT16` scalar or array (`S`, `S[N]`, `S[N*]`).
    pub fn unpack_uint16(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::UInt16, array_len, dynamic_size_type)
    }

    /// Unpacks a `UINT32` scalar or array (`L`, `L[N]`, `L[N*]`).
    pub fn unpack_uint32(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::UInt32, array_len, dynamic_size_type)
    }

    /// Unpacks a `UINT64` scalar or array (`Q`, `Q[N]`, `Q[N*]`).
    pub fn unpack_uint64(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::UInt64, array_len, dynamic_size_type)
    }

    /// Unpacks an `INT8` scalar or array (`c`, `c[N]`, `c[N*]`).
    pub fn unpack_int8(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::Int8, array_len, dynamic_size_type)
    }

    /// Unpacks an `INT16` scalar or array (`s`, `s[N]`, `s[N*]`).
    pub fn unpack_int16(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::Int16, array_len, dynamic_size_type)
    }

    /// Unpacks an `INT32` scalar or array (`l`, `l[N]`, `l[N*]`).
    pub fn unpack_int32(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::Int32, array_len, dynamic_size_type)
    }

    /// Unpacks an `INT64` scalar or array (`q`, `q[N]`, `q[N*]`).
    pub fn unpack_int64(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::Int64, array_len, dynamic_size_type)
    }

    /// Unpacks a `BOOL` scalar or array (`b`, `b[N]`, `b[N*]`).
    pub fn unpack_bool(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::Bool, array_len, dynamic_size_type)
    }

    /// Unpacks a `BYTE` scalar or byte array (`B`, `B[N]`, `B[N*]`) into [`Value::Bytes`].
    pub fn unpack_byte(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::Byte, array_len, dynamic_size_type)
    }

    /// Unpacks a Latin-1 `CHAR` scalar or string (`a`, `a[N]`, `a[N*]`) into [`Value::String`].
    pub fn unpack_char(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::Char, array_len, dynamic_size_type)
    }

    /// Unpacks a UTF-8 `CHAR8` scalar or string (`A`, `A[N]`, `A[N*]`) into [`Value::String`].
    pub fn unpack_char8(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.unpack_primitive(TypeCode::Char8, array_len, dynamic_size_type)
    }

    /// Prepares to unpack a single record (`array_len == 0`) or a fixed/dynamic array of records.
    pub fn unpack_record(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.buffer.prepare_for_read()?;

        if array_len == 0 {
            let frame = self.current_mut();
            *frame = DeserializerFrame::record();
            return Ok(());
        }

        let max_len = array_len as usize;
        let actual_len = if let Some(size_type) = dynamic_size_type {
            let len = self.buffer.read_dynamic_len(size_type)?;
            if len > max_len {
                return Err(ApxError::ValueLength {
                    expected: max_len,
                    actual: len,
                });
            }
            len
        } else {
            max_len
        };

        let frame = self.current_mut();
        frame.type_code = TypeCode::Record;
        frame.value = Value::Array(Vec::with_capacity(actual_len));
        frame.array_len = actual_len;
        frame.max_array_len = if dynamic_size_type.is_some() {
            max_len
        } else {
            0
        };
        frame.dynamic_size_type = dynamic_size_type;
        frame.array_index = 0;

        if actual_len > 0 {
            self.stack.push(DeserializerFrame::record());
        }

        Ok(())
    }

    /// Selects the next named record member and enters an empty child frame for it.
    pub fn record_select(&mut self, field_name: &str, is_first_field: bool) -> Result<()> {
        if !is_first_field {
            self.pop_state()?;
        }
        let parent = self.current_mut();
        if parent.type_code != TypeCode::Record || parent.value.as_record().is_none() {
            return Err(ApxError::ValueType {
                expected: "record",
                actual: parent.value.type_name(),
            });
        }
        parent.field_name = Some(field_name.to_owned());
        self.stack.push(DeserializerFrame::empty());
        Ok(())
    }

    /// Finalizes the last field in the current record, storing it into the parent record.
    pub fn record_end(&mut self) -> Result<()> {
        self.pop_state()
    }

    /// Appends the completed record element to the parent record array and advances
    /// to the next element.
    ///
    /// Returns `Ok(true)` when all elements have been unpacked, or `Ok(false)` after
    /// pushing the next record element frame.
    pub fn array_next(&mut self) -> Result<bool> {
        self.pop_state()?;
        let frame = self.current_mut();
        if frame.value.as_array().is_none() {
            return Err(ApxError::ValueType {
                expected: "array",
                actual: frame.value.type_name(),
            });
        }
        if frame.array_len == 0 {
            return Ok(true);
        }
        frame.array_index += 1;
        if frame.array_index >= frame.array_len {
            return Ok(true);
        }
        self.stack.push(DeserializerFrame::record());
        Ok(false)
    }

    fn pop_state(&mut self) -> Result<()> {
        if self.stack.len() <= 1 {
            return Err(ApxError::Code(ErrorCode::InvalidState));
        }
        let child = self.stack.pop().expect("stack length checked > 1");
        let parent = self.current_mut();
        match &mut parent.value {
            Value::Record(map) => {
                let name = parent
                    .field_name
                    .take()
                    .ok_or(ApxError::Code(ErrorCode::NameMissing))?;
                map.insert(name, child.value);
                Ok(())
            }
            Value::Array(items) => {
                items.push(child.value);
                Ok(())
            }
            _ => Err(ApxError::Code(ErrorCode::InvalidState)),
        }
    }

    fn unpack_primitive(
        &mut self,
        type_code: TypeCode,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.buffer.prepare_for_read()?;
        let elem_size = type_code
            .byte_size()
            .ok_or(ApxError::Code(ErrorCode::ElementType))?;

        let max_len = array_len as usize;
        let is_dynamic = dynamic_size_type.is_some();

        let actual_len = if let Some(size_type) = dynamic_size_type {
            let len = self.buffer.read_dynamic_len(size_type)?;
            if len > max_len {
                return Err(ApxError::ValueLength {
                    expected: max_len,
                    actual: len,
                });
            }
            let padded_pos = self
                .buffer
                .bytes_read()
                .checked_add(
                    max_len
                        .checked_mul(elem_size)
                        .ok_or(ApxError::Code(ErrorCode::Length))?,
                )
                .ok_or(ApxError::Code(ErrorCode::Length))?;
            self.buffer.set_padded_read_pos(padded_pos)?;
            len
        } else {
            max_len
        };

        let value = if type_code == TypeCode::Byte {
            let byte_count = if !is_dynamic && actual_len == 0 {
                1
            } else {
                actual_len
            };
            let raw = self.buffer.read_bytes(byte_count)?;
            Value::Bytes(raw.to_vec())
        } else if type_code.is_string() {
            read_string_primitive(&mut self.buffer, type_code, actual_len, is_dynamic)?
        } else if !is_dynamic && actual_len == 0 {
            read_scalar_primitive(&mut self.buffer, type_code)?
        } else {
            let mut items = Vec::with_capacity(actual_len);
            for _ in 0..actual_len {
                items.push(read_scalar_primitive(&mut self.buffer, type_code)?);
            }
            Value::Array(items)
        };

        let frame = self.current_mut();
        frame.type_code = type_code;
        frame.value = value;
        frame.array_len = actual_len;
        frame.max_array_len = if is_dynamic { max_len } else { 0 };
        frame.dynamic_size_type = dynamic_size_type;
        Ok(())
    }
}

fn read_scalar_primitive(buf: &mut ReadBuffer<'_>, type_code: TypeCode) -> Result<Value> {
    match type_code {
        TypeCode::UInt8 => {
            let b = buf.read_bytes(1)?;
            Ok(Value::UInt(u64::from(b[0])))
        }
        TypeCode::UInt16 => {
            let b = buf.read_bytes(2)?;
            Ok(Value::UInt(u64::from(u16::from_le_bytes([b[0], b[1]]))))
        }
        TypeCode::UInt32 => {
            let b = buf.read_bytes(4)?;
            Ok(Value::UInt(u64::from(u32::from_le_bytes([
                b[0], b[1], b[2], b[3],
            ]))))
        }
        TypeCode::UInt64 => {
            let b = buf.read_bytes(8)?;
            Ok(Value::UInt(u64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ])))
        }
        TypeCode::Int8 => {
            let b = buf.read_bytes(1)?;
            Ok(Value::Int(i64::from(i8::from_le_bytes([b[0]]))))
        }
        TypeCode::Int16 => {
            let b = buf.read_bytes(2)?;
            Ok(Value::Int(i64::from(i16::from_le_bytes([b[0], b[1]]))))
        }
        TypeCode::Int32 => {
            let b = buf.read_bytes(4)?;
            Ok(Value::Int(i64::from(i32::from_le_bytes([
                b[0], b[1], b[2], b[3],
            ]))))
        }
        TypeCode::Int64 => {
            let b = buf.read_bytes(8)?;
            Ok(Value::Int(i64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ])))
        }
        TypeCode::Bool => {
            let b = buf.read_bytes(1)?;
            Ok(Value::Bool(b[0] != 0))
        }
        _ => Err(ApxError::Code(ErrorCode::ElementType)),
    }
}

fn read_string_primitive(
    buf: &mut ReadBuffer<'_>,
    type_code: TypeCode,
    actual_len: usize,
    is_dynamic: bool,
) -> Result<Value> {
    if is_dynamic && actual_len == 0 {
        return Ok(Value::String(String::new()));
    }

    let read_len = if !is_dynamic && actual_len == 0 {
        1
    } else {
        actual_len
    };
    let raw = buf.read_bytes(read_len)?;
    let trimmed = if is_dynamic {
        raw
    } else {
        strip_trailing_zeros(raw)
    };

    match type_code {
        TypeCode::Char => {
            let s: String = trimmed.iter().map(|&b| b as char).collect();
            Ok(Value::String(s))
        }
        TypeCode::Char8 => {
            let s = std::str::from_utf8(trimmed).map_err(|e| {
                ApxError::value_conversion(format!("invalid UTF-8 in char8 payload: {e}"))
            })?;
            Ok(Value::String(s.to_owned()))
        }
        TypeCode::Char16 | TypeCode::Char32 => Err(ApxError::Code(ErrorCode::NotImplemented)),
        _ => Err(ApxError::Code(ErrorCode::ElementType)),
    }
}

fn strip_trailing_zeros(mut slice: &[u8]) -> &[u8] {
    while let Some(&0) = slice.last() {
        slice = &slice[..slice.len() - 1];
    }
    slice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Serializer;

    #[test]
    fn unpacks_all_integer_scalars_little_endian() {
        let mut dsr = Deserializer::new(&[0x34, 0x12]);
        dsr.unpack_uint16(0, None).unwrap();
        assert_eq!(dsr.bytes_read(), 2);
        assert_eq!(dsr.into_value(), Value::UInt(0x1234));

        let mut dsr = Deserializer::new(&[0xFE, 0xFF]);
        dsr.unpack_int16(0, None).unwrap();
        assert_eq!(dsr.into_value(), Value::Int(-2));

        let bytes = i64::MIN.to_le_bytes();
        let mut dsr = Deserializer::new(&bytes);
        dsr.unpack_int64(0, None).unwrap();
        assert_eq!(dsr.into_value(), Value::Int(i64::MIN));

        let bytes = u64::MAX.to_le_bytes();
        let mut dsr = Deserializer::new(&bytes);
        dsr.unpack_uint64(0, None).unwrap();
        assert_eq!(dsr.into_value(), Value::UInt(u64::MAX));
    }

    #[test]
    fn unpacks_bool_bytes_and_strings() {
        let mut dsr = Deserializer::new(&[0x00, 0x05]);
        dsr.unpack_bool(2, None).unwrap();
        assert_eq!(
            dsr.into_value(),
            Value::Array(vec![Value::Bool(false), Value::Bool(true)])
        );

        let mut dsr = Deserializer::new(&[0xDE, 0xAD, 0xBE, 0xEF]);
        dsr.unpack_byte(4, None).unwrap();
        assert_eq!(dsr.into_value(), Value::from([0xDE, 0xAD, 0xBE, 0xEF]));

        // Fixed Latin-1 string with trailing NUL padding and 0xF6 ('ö')
        let mut dsr = Deserializer::new(&[b'M', b'a', b'l', b'm', 0xF6, 0x00, 0x00]);
        dsr.unpack_char(7, None).unwrap();
        assert_eq!(dsr.into_value(), Value::from("Malmö"));

        // Fixed UTF-8 string
        let mut dsr = Deserializer::new(&[b'M', b'a', b'l', b'm', 0xC3, 0xB6, 0x00, 0x00]);
        dsr.unpack_char8(8, None).unwrap();
        assert_eq!(dsr.into_value(), Value::from("Malmö"));

        // Invalid UTF-8 rejected on CHAR8
        let mut dsr = Deserializer::new(&[0xFF, 0xFE, 0x00, 0x00]);
        assert_eq!(
            dsr.unpack_char8(4, None).unwrap_err().error_code(),
            Some(ErrorCode::ValueConversion)
        );
    }

    #[test]
    fn unpacks_record_with_dynamic_string_padded_next() {
        // Matches Example 1 in APX Data Serialization Rules:
        // {"Name"a[8*]"Status"L} -> short string "Hi" + 6 padding bytes + u32 0x12345678
        let raw = [
            0x02, b'H', b'i', 0, 0, 0, 0, 0, 0, // Name slot (1 + 8)
            0x78, 0x56, 0x34, 0x12, // Status (offset 9..13)
        ];
        let mut dsr = Deserializer::new(&raw);
        dsr.unpack_record(0, None).unwrap();
        dsr.record_select("Name", true).unwrap();
        dsr.unpack_char(8, Some(SizeType::UInt8)).unwrap();
        dsr.record_select("Status", false).unwrap();
        dsr.unpack_uint32(0, None).unwrap();
        dsr.record_end().unwrap();

        assert_eq!(dsr.bytes_read(), 13);
        assert_eq!(
            dsr.into_value(),
            Value::record([
                ("Name", Value::from("Hi")),
                ("Status", Value::from(0x1234_5678u32)),
            ])
        );
    }

    #[test]
    fn round_trips_nested_records_and_dynamic_array_of_records() {
        // Dynamic array of max 3 records, each containing a nested Coord record + dynamic UTF-8 label
        let input = Value::Array(vec![
            Value::record([
                ("Coord", Value::record([("X", -10i16), ("Y", 25i16)])),
                ("Label", Value::from("Malmö")),
            ]),
            Value::record([
                ("Coord", Value::record([("X", 300i16), ("Y", -400i16)])),
                ("Label", Value::from("OK")),
            ]),
        ]);

        // Max size: 1 (dyn array len) + 3 * (2 + 2 + 1 + 8) = 40 bytes
        let mut buf = [0u8; 40];
        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&input);
        sr.pack_record(3, Some(SizeType::UInt8)).unwrap();
        loop {
            sr.record_select("Coord", true).unwrap();
            sr.pack_record(0, None).unwrap();
            sr.record_select("X", true).unwrap();
            sr.pack_int16(0, None).unwrap();
            sr.record_select("Y", false).unwrap();
            sr.pack_int16(0, None).unwrap();
            sr.record_end().unwrap();
            sr.record_select("Label", false).unwrap();
            sr.pack_char8(8, Some(SizeType::UInt8)).unwrap();
            sr.record_end().unwrap();
            if sr.array_next().unwrap() {
                break;
            }
        }

        let mut dsr = Deserializer::new(&buf);
        dsr.unpack_record(3, Some(SizeType::UInt8)).unwrap();
        loop {
            dsr.record_select("Coord", true).unwrap();
            dsr.unpack_record(0, None).unwrap();
            dsr.record_select("X", true).unwrap();
            dsr.unpack_int16(0, None).unwrap();
            dsr.record_select("Y", false).unwrap();
            dsr.unpack_int16(0, None).unwrap();
            dsr.record_end().unwrap();
            dsr.record_select("Label", false).unwrap();
            dsr.unpack_char8(8, Some(SizeType::UInt8)).unwrap();
            dsr.record_end().unwrap();
            if dsr.array_next().unwrap() {
                break;
            }
        }

        assert_eq!(dsr.into_value(), input);
    }

    #[test]
    fn unpacks_empty_dynamic_array_of_records() {
        let buf = [0u8; 16];
        let mut dsr = Deserializer::new(&buf);
        dsr.unpack_record(4, Some(SizeType::UInt8)).unwrap();
        assert!(dsr.is_empty_dynamic_array());
        assert_eq!(dsr.bytes_read(), 1);
        assert_eq!(dsr.into_value(), Value::Array(vec![]));
    }

    #[test]
    fn enforces_post_unpack_range_checks_and_buffer_bounds() {
        let mut dsr = Deserializer::new(&[15u8]);
        dsr.unpack_uint8(0, None).unwrap();
        assert!(dsr.check_value_range_unsigned(0, 15, false).is_ok());
        assert_eq!(
            dsr.check_value_range_unsigned(0, 14, false)
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::ValueRange)
        );

        // Buffer too short for u32
        let mut dsr = Deserializer::new(&[1, 2, 3]);
        assert_eq!(
            dsr.unpack_uint32(0, None).unwrap_err().error_code(),
            Some(ErrorCode::BufferBoundary)
        );

        // Dynamic length exceeding max_len rejected
        let mut dsr = Deserializer::new(&[9u8, 0, 0, 0, 0]);
        assert_eq!(
            dsr.unpack_uint8(4, Some(SizeType::UInt8))
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::ValueLength)
        );
    }
}
