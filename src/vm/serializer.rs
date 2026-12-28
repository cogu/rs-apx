//! Binary data serializer ([`Serializer`]) and padded write buffer ([`WriteBuffer`]).
//!
//! Packs [`Value`] trees densely in little-endian byte order with deterministic
//! `padded_next` slot padding for dynamic arrays and dynamic strings per
//! [APX Data Serialization Rules](https://apx.readthedocs.io/en/latest/specifications/vm/serialization_rules.html).

use crate::error::{ApxError, ErrorCode, Result};
use crate::value::Value;
use crate::{SizeType, TypeCode};

/// Bounds-checked mutable byte buffer with deterministic `padded_next` slot tracking.
#[derive(Debug)]
pub struct WriteBuffer<'a> {
    data: &'a mut [u8],
    write_pos: usize,
    padded_write_pos: Option<usize>,
}

impl<'a> WriteBuffer<'a> {
    /// Wraps a destination byte slice starting at offset `0`.
    pub fn new(data: &'a mut [u8]) -> Self {
        Self {
            data,
            write_pos: 0,
            padded_write_pos: None,
        }
    }

    /// Returns the number of bytes remaining from the current write position.
    pub const fn remaining(&self) -> usize {
        self.data.len() - self.write_pos
    }

    /// Returns the number of bytes written so far.
    pub const fn bytes_written(&self) -> usize {
        self.write_pos
    }

    /// Advances `write_pos` to `padded_write_pos` if a previous dynamic array
    /// left unused capacity in its statically reserved slot.
    pub fn prepare_for_write(&mut self) -> Result<()> {
        if let Some(padded) = self.padded_write_pos.take() {
            if padded > self.data.len() {
                return Err(ApxError::BufferBoundary {
                    needed: padded - self.write_pos,
                    remaining: self.remaining(),
                });
            }
            self.write_pos = padded;
        }
        Ok(())
    }

    /// Schedules deterministic slot padding to end at byte offset `padded_pos`.
    pub fn set_padded_write_pos(&mut self, padded_pos: usize) -> Result<()> {
        if padded_pos > self.data.len() {
            return Err(ApxError::BufferBoundary {
                needed: padded_pos.saturating_sub(self.write_pos),
                remaining: self.remaining(),
            });
        }
        self.padded_write_pos = Some(padded_pos);
        Ok(())
    }

    /// Writes `bytes` at the current write position.
    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > self.remaining() {
            return Err(ApxError::BufferBoundary {
                needed: bytes.len(),
                remaining: self.remaining(),
            });
        }
        let end = self.write_pos + bytes.len();
        self.data[self.write_pos..end].copy_from_slice(bytes);
        self.write_pos = end;
        Ok(())
    }

    /// Writes `count` zero (`0x00`) bytes at the current write position.
    pub fn write_zeros(&mut self, count: usize) -> Result<()> {
        if count > self.remaining() {
            return Err(ApxError::BufferBoundary {
                needed: count,
                remaining: self.remaining(),
            });
        }
        let end = self.write_pos + count;
        self.data[self.write_pos..end].fill(0);
        self.write_pos = end;
        Ok(())
    }

    /// Writes a dynamic array length prefix (`u8`, `u16` LE, or `u32` LE).
    pub fn write_dynamic_len(&mut self, len: usize, size_type: SizeType) -> Result<()> {
        match size_type {
            SizeType::UInt8 => {
                let v = u8::try_from(len).map_err(|_| ApxError::Code(ErrorCode::Length))?;
                self.write_bytes(&[v])
            }
            SizeType::UInt16 => {
                let v = u16::try_from(len).map_err(|_| ApxError::Code(ErrorCode::Length))?;
                self.write_bytes(&v.to_le_bytes())
            }
            SizeType::UInt32 => {
                let v = u32::try_from(len).map_err(|_| ApxError::Code(ErrorCode::Length))?;
                self.write_bytes(&v.to_le_bytes())
            }
        }
    }
}

#[derive(Debug, Clone)]
struct SerializerFrame<'v> {
    value: Option<&'v Value>,
    type_code: TypeCode,
    array_len: usize,
    max_array_len: usize,
    dynamic_size_type: Option<SizeType>,
    array_index: usize,
}

impl<'v> SerializerFrame<'v> {
    const fn new(value: Option<&'v Value>) -> Self {
        Self {
            value,
            type_code: TypeCode::None,
            array_len: 0,
            max_array_len: 0,
            dynamic_size_type: None,
            array_index: 0,
        }
    }
}

/// Stack-based APX binary serializer operating on a borrowed [`WriteBuffer`]
/// and borrowed [`Value`] tree without cloning values.
#[derive(Debug)]
pub struct Serializer<'a, 'v> {
    buffer: WriteBuffer<'a>,
    stack: Vec<SerializerFrame<'v>>,
}

impl<'a, 'v> Serializer<'a, 'v> {
    /// Creates a new [`Serializer`] targeting `buf`.
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buffer: WriteBuffer::new(buf),
            stack: vec![SerializerFrame::new(None)],
        }
    }

    /// Sets the root [`Value`] to be serialized.
    pub fn set_value(&mut self, value: &'v Value) {
        self.stack.clear();
        self.stack.push(SerializerFrame::new(Some(value)));
    }

    /// Returns the number of bytes written to the buffer so far.
    pub const fn bytes_written(&self) -> usize {
        self.buffer.bytes_written()
    }

    /// Advances the buffer to any pending `padded_next` offset.
    pub fn prepare_for_buffer_write(&mut self) -> Result<()> {
        self.buffer.prepare_for_write()
    }

    /// Returns `true` when the active frame is a dynamic array with zero elements.
    pub fn is_empty_dynamic_array(&self) -> bool {
        let state = self.current();
        state.dynamic_size_type.is_some() && state.array_len == 0
    }

    fn current(&self) -> &SerializerFrame<'v> {
        self.stack
            .last()
            .expect("serializer frame stack is never empty")
    }

    fn current_mut(&mut self) -> &mut SerializerFrame<'v> {
        self.stack
            .last_mut()
            .expect("serializer frame stack is never empty")
    }

    fn current_value(&self) -> Result<&'v Value> {
        self.current().value.ok_or_else(|| {
            ApxError::protocol(ErrorCode::InvalidState, "no value set on serializer")
        })
    }

    /// Validates that the current signed integer scalar (or every element of an array)
    /// falls within `lower..=upper`.
    pub fn check_value_range_signed(&self, lower: i64, upper: i64, is_array: bool) -> Result<()> {
        let value = self.current_value()?;
        if is_array {
            let items = value.as_array().ok_or_else(|| ApxError::ValueType {
                expected: "array",
                actual: value.type_name(),
            })?;
            for item in items {
                check_signed_scalar(item, lower, upper)?;
            }
            Ok(())
        } else {
            check_signed_scalar(value, lower, upper)
        }
    }

    /// Validates that the current unsigned integer scalar (or every element of an array)
    /// falls within `lower..=upper`.
    pub fn check_value_range_unsigned(&self, lower: u64, upper: u64, is_array: bool) -> Result<()> {
        let value = self.current_value()?;
        if is_array {
            if let Some(bytes) = value.as_bytes() {
                for &b in bytes {
                    let v = u64::from(b);
                    if v < lower || v > upper {
                        return Err(ApxError::value_range(format!(
                            "byte value {v} outside range ({lower}..={upper})"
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
                check_unsigned_scalar(item, lower, upper)?;
            }
            Ok(())
        } else {
            if let Some(bytes) = value.as_bytes()
                && bytes.len() == 1
            {
                let v = u64::from(bytes[0]);
                if v < lower || v > upper {
                    return Err(ApxError::value_range(format!(
                        "byte value {v} outside range ({lower}..={upper})"
                    )));
                }
                return Ok(());
            }
            check_unsigned_scalar(value, lower, upper)
        }
    }

    /// Packs a `UINT8` scalar or array (`C`, `C[N]`, `C[N*]`).
    pub fn pack_uint8(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.pack_primitive(TypeCode::UInt8, array_len, dynamic_size_type)
    }

    /// Packs a `UINT16` scalar or array (`S`, `S[N]`, `S[N*]`).
    pub fn pack_uint16(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.pack_primitive(TypeCode::UInt16, array_len, dynamic_size_type)
    }

    /// Packs a `UINT32` scalar or array (`L`, `L[N]`, `L[N*]`).
    pub fn pack_uint32(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.pack_primitive(TypeCode::UInt32, array_len, dynamic_size_type)
    }

    /// Packs a `UINT64` scalar or array (`Q`, `Q[N]`, `Q[N*]`).
    pub fn pack_uint64(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.pack_primitive(TypeCode::UInt64, array_len, dynamic_size_type)
    }

    /// Packs an `INT8` scalar or array (`c`, `c[N]`, `c[N*]`).
    pub fn pack_int8(&mut self, array_len: u32, dynamic_size_type: Option<SizeType>) -> Result<()> {
        self.pack_primitive(TypeCode::Int8, array_len, dynamic_size_type)
    }

    /// Packs an `INT16` scalar or array (`s`, `s[N]`, `s[N*]`).
    pub fn pack_int16(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.pack_primitive(TypeCode::Int16, array_len, dynamic_size_type)
    }

    /// Packs an `INT32` scalar or array (`l`, `l[N]`, `l[N*]`).
    pub fn pack_int32(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.pack_primitive(TypeCode::Int32, array_len, dynamic_size_type)
    }

    /// Packs an `INT64` scalar or array (`q`, `q[N]`, `q[N*]`).
    pub fn pack_int64(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.pack_primitive(TypeCode::Int64, array_len, dynamic_size_type)
    }

    /// Packs a `BOOL` scalar or array (`b`, `b[N]`, `b[N*]`).
    pub fn pack_bool(&mut self, array_len: u32, dynamic_size_type: Option<SizeType>) -> Result<()> {
        self.pack_primitive(TypeCode::Bool, array_len, dynamic_size_type)
    }

    /// Packs a `BYTE` scalar or byte array (`B`, `B[N]`, `B[N*]`).
    pub fn pack_byte(&mut self, array_len: u32, dynamic_size_type: Option<SizeType>) -> Result<()> {
        self.pack_primitive(TypeCode::Byte, array_len, dynamic_size_type)
    }

    /// Packs a Latin-1 `CHAR` scalar or string (`a`, `a[N]`, `a[N*]`).
    pub fn pack_char(&mut self, array_len: u32, dynamic_size_type: Option<SizeType>) -> Result<()> {
        self.pack_primitive(TypeCode::Char, array_len, dynamic_size_type)
    }

    /// Packs a UTF-8 `CHAR8` scalar or string (`A`, `A[N]`, `A[N*]`).
    pub fn pack_char8(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.pack_primitive(TypeCode::Char8, array_len, dynamic_size_type)
    }

    /// Prepares to pack a single record (`array_len == 0`) or a fixed/dynamic array of records.
    pub fn pack_record(
        &mut self,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.buffer.prepare_for_write()?;
        let value = self.current_value()?;

        let frame = self.current_mut();
        frame.type_code = TypeCode::Record;
        frame.array_len = 0;
        frame.max_array_len = 0;
        frame.dynamic_size_type = None;
        frame.array_index = 0;

        if array_len == 0 {
            if value.as_record().is_none() {
                return Err(ApxError::ValueType {
                    expected: "record",
                    actual: value.type_name(),
                });
            }
            return Ok(());
        }

        let items = value.as_array().ok_or_else(|| ApxError::ValueType {
            expected: "array",
            actual: value.type_name(),
        })?;
        let max_len = array_len as usize;

        if let Some(size_type) = dynamic_size_type {
            if items.len() > max_len {
                return Err(ApxError::ValueLength {
                    expected: max_len,
                    actual: items.len(),
                });
            }
            self.buffer.write_dynamic_len(items.len(), size_type)?;
            let frame = self.current_mut();
            frame.max_array_len = max_len;
            frame.array_len = items.len();
            frame.dynamic_size_type = Some(size_type);
        } else {
            if items.len() != max_len {
                return Err(ApxError::ValueLength {
                    expected: max_len,
                    actual: items.len(),
                });
            }
            self.current_mut().array_len = max_len;
        }

        if let Some(first) = items.first() {
            if first.as_record().is_none() {
                return Err(ApxError::ValueType {
                    expected: "record",
                    actual: first.type_name(),
                });
            }
            self.stack.push(SerializerFrame::new(Some(first)));
        }

        Ok(())
    }

    /// Selects a named member from the active record and enters a child state frame.
    pub fn record_select(&mut self, field_name: &str, is_first_field: bool) -> Result<()> {
        if !is_first_field {
            self.pop_state()?;
        }
        let parent_value = self.current_value()?;
        let record = parent_value
            .as_record()
            .ok_or_else(|| ApxError::ValueType {
                expected: "record",
                actual: parent_value.type_name(),
            })?;
        let child_val = record.get(field_name).ok_or_else(|| {
            ApxError::protocol(
                ErrorCode::NotFound,
                format!("missing record field '{field_name}'"),
            )
        })?;
        self.stack.push(SerializerFrame::new(Some(child_val)));
        Ok(())
    }

    /// Closes the current record scope, popping the last field frame.
    pub fn record_end(&mut self) -> Result<()> {
        self.pop_state()
    }

    /// Advances an active array-of-records iterator.
    ///
    /// Returns `Ok(true)` when the last element has finished, or `Ok(false)` after
    /// entering the next record element's child frame.
    pub fn array_next(&mut self) -> Result<bool> {
        self.pop_state()?;
        let parent_value = self.current_value()?;
        let items = parent_value.as_array().ok_or_else(|| ApxError::ValueType {
            expected: "array",
            actual: parent_value.type_name(),
        })?;

        let frame = self.current_mut();
        if frame.array_len == 0 {
            return Ok(true);
        }
        frame.array_index += 1;
        if frame.array_index >= frame.array_len {
            return Ok(true);
        }
        let next_idx = frame.array_index;
        let next_elem = items
            .get(next_idx)
            .ok_or(ApxError::Code(ErrorCode::Internal))?;
        if next_elem.as_record().is_none() {
            return Err(ApxError::ValueType {
                expected: "record",
                actual: next_elem.type_name(),
            });
        }
        self.stack.push(SerializerFrame::new(Some(next_elem)));
        Ok(false)
    }

    fn pop_state(&mut self) -> Result<()> {
        if self.stack.len() <= 1 {
            return Err(ApxError::Code(ErrorCode::InvalidState));
        }
        self.stack.pop();
        Ok(())
    }

    fn pack_primitive(
        &mut self,
        type_code: TypeCode,
        array_len: u32,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        self.buffer.prepare_for_write()?;
        let value = self.current_value()?;

        let elem_size = type_code
            .byte_size()
            .ok_or(ApxError::Code(ErrorCode::ElementType))?;

        let frame = self.current_mut();
        frame.type_code = type_code;
        frame.array_len = array_len as usize;
        frame.max_array_len = 0;
        frame.dynamic_size_type = dynamic_size_type;

        if type_code == TypeCode::Byte {
            return self.write_byte_value(value, array_len as usize, dynamic_size_type);
        }
        if type_code.is_string() {
            return self.write_string_value(
                type_code,
                value,
                array_len as usize,
                dynamic_size_type,
            );
        }

        // Numeric and boolean scalars/arrays
        if array_len == 0 && dynamic_size_type.is_none() {
            return write_scalar_primitive(&mut self.buffer, type_code, value);
        }

        let items = value.as_array().ok_or_else(|| ApxError::ValueType {
            expected: "array",
            actual: value.type_name(),
        })?;
        let max_len = array_len as usize;

        if let Some(size_type) = dynamic_size_type {
            if items.len() > max_len {
                return Err(ApxError::ValueLength {
                    expected: max_len,
                    actual: items.len(),
                });
            }
            let padded_pos = self
                .buffer
                .bytes_written()
                .checked_add(size_type.byte_size())
                .and_then(|p| p.checked_add(max_len.checked_mul(elem_size)?))
                .ok_or(ApxError::Code(ErrorCode::Length))?;
            self.buffer.set_padded_write_pos(padded_pos)?;
            self.buffer.write_dynamic_len(items.len(), size_type)?;
            self.current_mut().max_array_len = max_len;
            self.current_mut().array_len = items.len();
        } else if items.len() != max_len {
            return Err(ApxError::ValueLength {
                expected: max_len,
                actual: items.len(),
            });
        }

        for item in items {
            write_scalar_primitive(&mut self.buffer, type_code, item)?;
        }
        Ok(())
    }

    fn write_byte_value(
        &mut self,
        value: &Value,
        array_len: usize,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        let owned: Vec<u8>;
        let bytes: &[u8] = match value {
            Value::Bytes(b) => b.as_slice(),
            Value::Int(_) | Value::UInt(_) => {
                owned = vec![value.to_u8()?];
                owned.as_slice()
            }
            Value::Array(items) => {
                let mut tmp = Vec::with_capacity(items.len());
                for item in items {
                    tmp.push(item.to_u8()?);
                }
                owned = tmp;
                owned.as_slice()
            }
            other => {
                return Err(ApxError::ValueType {
                    expected: "bytes, byte integer, or byte array",
                    actual: other.type_name(),
                });
            }
        };

        if let Some(size_type) = dynamic_size_type {
            let max_len = array_len;
            if bytes.len() > max_len {
                return Err(ApxError::ValueLength {
                    expected: max_len,
                    actual: bytes.len(),
                });
            }
            let padded_pos = self
                .buffer
                .bytes_written()
                .checked_add(size_type.byte_size())
                .and_then(|p| p.checked_add(max_len))
                .ok_or(ApxError::Code(ErrorCode::Length))?;
            self.buffer.set_padded_write_pos(padded_pos)?;
            self.buffer.write_dynamic_len(bytes.len(), size_type)?;
            self.current_mut().max_array_len = max_len;
            self.current_mut().array_len = bytes.len();
            self.buffer.write_bytes(bytes)
        } else {
            let expected_len = if array_len == 0 { 1 } else { array_len };
            if bytes.len() != expected_len {
                return Err(ApxError::ValueLength {
                    expected: expected_len,
                    actual: bytes.len(),
                });
            }
            self.buffer.write_bytes(bytes)
        }
    }

    fn write_string_value(
        &mut self,
        type_code: TypeCode,
        value: &Value,
        array_len: usize,
        dynamic_size_type: Option<SizeType>,
    ) -> Result<()> {
        let encoded_owned: Vec<u8>;
        let encoded: &[u8] = match (type_code, value) {
            (TypeCode::Char, Value::String(s)) => {
                let mut latin1 = Vec::with_capacity(s.chars().count());
                for ch in s.chars() {
                    let code = ch as u32;
                    if code > 0xFF {
                        return Err(ApxError::value_conversion(format!(
                            "character '{ch}' (U+{code:04X}) cannot be encoded as Latin-1"
                        )));
                    }
                    latin1.push(code as u8);
                }
                encoded_owned = latin1;
                encoded_owned.as_slice()
            }
            (TypeCode::Char8, Value::String(s)) => s.as_bytes(),
            (TypeCode::Char | TypeCode::Char8, Value::Int(_) | Value::UInt(_))
                if array_len == 0 && dynamic_size_type.is_none() =>
            {
                let b = value.to_u8()?;
                if type_code == TypeCode::Char8 && !b.is_ascii() {
                    return Err(ApxError::value_conversion(format!(
                        "scalar char8 byte 0x{b:02X} is not valid single-byte UTF-8"
                    )));
                }
                encoded_owned = vec![b];
                encoded_owned.as_slice()
            }
            (TypeCode::Char16 | TypeCode::Char32, _) => {
                return Err(ApxError::Code(ErrorCode::NotImplemented));
            }
            (_, other) => {
                return Err(ApxError::ValueType {
                    expected: "string",
                    actual: other.type_name(),
                });
            }
        };

        if let Some(size_type) = dynamic_size_type {
            let max_len = array_len;
            if encoded.len() > max_len {
                return Err(ApxError::ValueLength {
                    expected: max_len,
                    actual: encoded.len(),
                });
            }
            let padded_pos = self
                .buffer
                .bytes_written()
                .checked_add(size_type.byte_size())
                .and_then(|p| p.checked_add(max_len))
                .ok_or(ApxError::Code(ErrorCode::Length))?;
            self.buffer.set_padded_write_pos(padded_pos)?;
            self.buffer.write_dynamic_len(encoded.len(), size_type)?;
            self.current_mut().max_array_len = max_len;
            self.current_mut().array_len = encoded.len();
            self.buffer.write_bytes(encoded)
        } else {
            let slot_len = if array_len == 0 { 1 } else { array_len };
            if encoded.len() > slot_len {
                return Err(ApxError::ValueLength {
                    expected: slot_len,
                    actual: encoded.len(),
                });
            }
            self.buffer.write_bytes(encoded)?;
            let pad = slot_len - encoded.len();
            if pad > 0 {
                self.buffer.write_zeros(pad)?;
            }
            Ok(())
        }
    }
}

fn write_scalar_primitive(
    buf: &mut WriteBuffer<'_>,
    type_code: TypeCode,
    value: &Value,
) -> Result<()> {
    match type_code {
        TypeCode::UInt8 => buf.write_bytes(&[value.to_u8()?]),
        TypeCode::UInt16 => buf.write_bytes(&value.to_u16()?.to_le_bytes()),
        TypeCode::UInt32 => buf.write_bytes(&value.to_u32()?.to_le_bytes()),
        TypeCode::UInt64 => buf.write_bytes(&value.to_u64()?.to_le_bytes()),
        TypeCode::Int8 => buf.write_bytes(&value.to_i8()?.to_le_bytes()),
        TypeCode::Int16 => buf.write_bytes(&value.to_i16()?.to_le_bytes()),
        TypeCode::Int32 => buf.write_bytes(&value.to_i32()?.to_le_bytes()),
        TypeCode::Int64 => buf.write_bytes(&value.to_i64()?.to_le_bytes()),
        TypeCode::Bool => {
            let byte = match *value {
                Value::Bool(b) => u8::from(b),
                Value::Int(v) => u8::from(v != 0),
                Value::UInt(v) => u8::from(v != 0),
                ref other => {
                    return Err(ApxError::ValueType {
                        expected: "bool or integer",
                        actual: other.type_name(),
                    });
                }
            };
            buf.write_bytes(&[byte])
        }
        _ => Err(ApxError::Code(ErrorCode::ElementType)),
    }
}

fn check_signed_scalar(value: &Value, lower: i64, upper: i64) -> Result<()> {
    let v = value.to_i64()?;
    if v < lower || v > upper {
        return Err(ApxError::value_range(format!(
            "value {v} outside range ({lower}..={upper})"
        )));
    }
    Ok(())
}

fn check_unsigned_scalar(value: &Value, lower: u64, upper: u64) -> Result<()> {
    let v = value.to_u64()?;
    if v < lower || v > upper {
        return Err(ApxError::value_range(format!(
            "value {v} outside range ({lower}..={upper})"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_all_integer_scalars_little_endian() {
        let mut buf = [0u8; 8];

        let mut sr = Serializer::new(&mut buf[..1]);
        let v = Value::from(200u8);
        sr.set_value(&v);
        sr.pack_uint8(0, None).unwrap();
        assert_eq!(sr.bytes_written(), 1);
        assert_eq!(buf[0], 200);

        let mut sr = Serializer::new(&mut buf[..2]);
        let v = Value::from(0x1234u16);
        sr.set_value(&v);
        sr.pack_uint16(0, None).unwrap();
        assert_eq!(&buf[..2], &[0x34, 0x12]);

        let mut sr = Serializer::new(&mut buf[..4]);
        let v = Value::from(0x0102_0304u32);
        sr.set_value(&v);
        sr.pack_uint32(0, None).unwrap();
        assert_eq!(&buf[..4], &[0x04, 0x03, 0x02, 0x01]);

        let mut sr = Serializer::new(&mut buf[..8]);
        let v = Value::from(0x0102_0304_0506_0708u64);
        sr.set_value(&v);
        sr.pack_uint64(0, None).unwrap();
        assert_eq!(&buf[..8], &[0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]);

        let mut sr = Serializer::new(&mut buf[..2]);
        let v = Value::from(-2i16);
        sr.set_value(&v);
        sr.pack_int16(0, None).unwrap();
        assert_eq!(&buf[..2], &[0xFE, 0xFF]);

        let mut sr = Serializer::new(&mut buf[..8]);
        let v = Value::from(i64::MIN);
        sr.set_value(&v);
        sr.pack_int64(0, None).unwrap();
        assert_eq!(&buf[..8], &i64::MIN.to_le_bytes());
    }

    #[test]
    fn packs_bool_and_byte_variants() {
        let mut buf = [0xAAu8; 8];

        // Bool from bool and non-zero int
        let mut sr = Serializer::new(&mut buf[..1]);
        let v = Value::from(42u32);
        sr.set_value(&v);
        sr.pack_bool(0, None).unwrap();
        assert_eq!(buf[0], 1);

        // Fixed byte array
        let mut sr = Serializer::new(&mut buf[..4]);
        let v = Value::from([0xDE, 0xAD, 0xBE, 0xEF]);
        sr.set_value(&v);
        sr.pack_byte(4, None).unwrap();
        assert_eq!(&buf[..4], &[0xDE, 0xAD, 0xBE, 0xEF]);

        // Dynamic byte array (u16 length prefix)
        buf.fill(0);
        let mut sr = Serializer::new(&mut buf[..6]);
        let v = Value::from([0x11, 0x22]);
        sr.set_value(&v);
        sr.pack_byte(4, Some(SizeType::UInt16)).unwrap();
        assert_eq!(sr.bytes_written(), 4);
        assert_eq!(&buf[..4], &[0x02, 0x00, 0x11, 0x22]);
    }

    #[test]
    fn packs_fixed_and_dynamic_latin1_and_utf8_strings() {
        let mut buf = [0xFFu8; 16];

        // Fixed Latin-1 string "Hi" in a[6] -> zero padded
        let mut sr = Serializer::new(&mut buf[..6]);
        let v = Value::from("Hi");
        sr.set_value(&v);
        sr.pack_char(6, None).unwrap();
        assert_eq!(sr.bytes_written(), 6);
        assert_eq!(&buf[..6], b"Hi\0\0\0\0");

        // Fixed Latin-1 string containing 'ö' (U+00F6 -> single byte 0xF6)
        buf.fill(0xFF);
        let mut sr = Serializer::new(&mut buf[..6]);
        let v = Value::from("Malmö");
        sr.set_value(&v);
        sr.pack_char(6, None).unwrap();
        assert_eq!(&buf[..6], &[b'M', b'a', b'l', b'm', 0xF6, 0x00]);

        // Latin-1 rejects non-Latin-1 char '€'
        let mut sr = Serializer::new(&mut buf[..6]);
        let v = Value::from("€");
        sr.set_value(&v);
        assert_eq!(
            sr.pack_char(6, None).unwrap_err().error_code(),
            Some(ErrorCode::ValueConversion)
        );

        // Fixed UTF-8 string "Malmö" (6 UTF-8 bytes) in A[8]
        buf.fill(0xFF);
        let mut sr = Serializer::new(&mut buf[..8]);
        let v = Value::from("Malmö");
        sr.set_value(&v);
        sr.pack_char8(8, None).unwrap();
        assert_eq!(&buf[..8], &[b'M', b'a', b'l', b'm', 0xC3, 0xB6, 0x00, 0x00]);
    }

    #[test]
    fn packs_record_with_dynamic_string_using_padded_next() {
        // Matches Example 1 in APX Data Serialization Rules:
        // {"Name"a[8*]"Status"L} -> 1 + 8 + 4 = 13 bytes
        let mut buf = [0u8; 13];
        let rec = Value::record([
            ("Name", Value::from("Hi")),
            ("Status", Value::from(0x1234_5678u32)),
        ]);

        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&rec);
        sr.pack_record(0, None).unwrap();
        sr.record_select("Name", true).unwrap();
        sr.pack_char(8, Some(SizeType::UInt8)).unwrap();
        sr.record_select("Status", false).unwrap();
        sr.pack_uint32(0, None).unwrap();
        sr.record_end().unwrap();

        assert_eq!(sr.bytes_written(), 13);
        assert_eq!(buf[0], 2);
        assert_eq!(&buf[1..3], b"Hi");
        assert_eq!(&buf[3..9], &[0; 6]);
        assert_eq!(&buf[9..13], &[0x78, 0x56, 0x34, 0x12]);
    }

    #[test]
    fn packs_two_dynamic_strings_in_record_matching_capx() {
        // Matches c-apx test_pack_dynamic_string_in_record
        let mut buf = [0u8; 1 + 10 + 1 + 10];
        let rec = Value::record([("First", "Hello"), ("Second", "APX")]);

        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&rec);
        sr.pack_record(0, None).unwrap();
        sr.record_select("First", true).unwrap();
        sr.pack_char(10, Some(SizeType::UInt8)).unwrap();
        sr.record_select("Second", false).unwrap();
        sr.pack_char(10, Some(SizeType::UInt8)).unwrap();
        sr.record_end().unwrap();

        assert_eq!(sr.bytes_written(), 1 + 10 + 1 + 3);
        assert_eq!(buf[0], 5);
        assert_eq!(&buf[1..6], b"Hello");
        assert_eq!(&buf[6..11], &[0; 5]);
        assert_eq!(buf[11], 3);
        assert_eq!(&buf[12..15], b"APX");
    }

    #[test]
    fn packs_array_of_records_with_dynamic_string_padded_stride() {
        // Matches Example 2 in APX Data Serialization Rules:
        // {"Label"a[4*]"Id"C}[2] -> 2 * (1 + 4 + 1) = 12 bytes
        let mut buf = [0u8; 12];
        let arr = Value::Array(vec![
            Value::record([("Label", Value::from("Cat")), ("Id", Value::from(10u8))]),
            Value::record([("Label", Value::from("A")), ("Id", Value::from(20u8))]),
        ]);

        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&arr);
        sr.pack_record(2, None).unwrap();
        loop {
            sr.record_select("Label", true).unwrap();
            sr.pack_char(4, Some(SizeType::UInt8)).unwrap();
            sr.record_select("Id", false).unwrap();
            sr.pack_uint8(0, None).unwrap();
            sr.record_end().unwrap();
            if sr.array_next().unwrap() {
                break;
            }
        }

        assert_eq!(sr.bytes_written(), 12);
        assert_eq!(
            buf,
            [
                3, b'C', b'a', b't', 0, 10, // Record 0
                1, b'A', 0, 0, 0, 20, // Record 1
            ]
        );
    }

    #[test]
    fn checks_scalar_and_array_range_limits() {
        let mut buf = [0u8; 16];
        let mut sr = Serializer::new(&mut buf);

        let v = Value::from(5u16);
        sr.set_value(&v);
        assert!(sr.check_value_range_unsigned(0, 10, false).is_ok());
        assert_eq!(
            sr.check_value_range_unsigned(6, 10, false)
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::ValueRange)
        );

        let arr = Value::array([-10i16, 0, 10]);
        sr.set_value(&arr);
        assert!(sr.check_value_range_signed(-10, 10, true).is_ok());
        assert_eq!(
            sr.check_value_range_signed(-5, 10, true)
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::ValueRange)
        );
    }

    #[test]
    fn packs_dynamic_uint16_array_in_record_with_padded_next() {
        // Matches c-apx test_pack_dynamic_uint16_array_in_record:
        // {"Values"S[4*]"Flag"C} -> (1 + 4*2) + 1 = 10 bytes
        let mut buf = [0u8; 10];
        let rec = Value::record([
            ("Values", Value::array([0x0102u16, 0x0304u16])),
            ("Flag", Value::from(0x55u8)),
        ]);

        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&rec);
        sr.pack_record(0, None).unwrap();
        sr.record_select("Values", true).unwrap();
        sr.pack_uint16(4, Some(SizeType::UInt8)).unwrap();
        sr.record_select("Flag", false).unwrap();
        sr.pack_uint8(0, None).unwrap();
        sr.record_end().unwrap();

        assert_eq!(sr.bytes_written(), 10);
        assert_eq!(buf, [2, 0x02, 0x01, 0x04, 0x03, 0, 0, 0, 0, 0x55]);
    }

    #[test]
    fn rejects_invalid_lengths_and_missing_fields() {
        let mut buf = [0u8; 8];

        // Dynamic array exceeding max_len
        let mut sr = Serializer::new(&mut buf);
        let arr = Value::array([1u8, 2, 3, 4, 5]);
        sr.set_value(&arr);
        assert_eq!(
            sr.pack_uint8(4, Some(SizeType::UInt8))
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::ValueLength)
        );

        // Missing record field
        let mut sr = Serializer::new(&mut buf);
        let rec = Value::record([("Present", 1u8)]);
        sr.set_value(&rec);
        sr.pack_record(0, None).unwrap();
        assert_eq!(
            sr.record_select("Missing", true).unwrap_err().error_code(),
            Some(ErrorCode::NotFound)
        );

        // Buffer too small
        let mut small = [0u8; 2];
        let mut sr = Serializer::new(&mut small);
        let v = Value::from(1u32);
        sr.set_value(&v);
        assert_eq!(
            sr.pack_uint32(0, None).unwrap_err().error_code(),
            Some(ErrorCode::BufferBoundary)
        );
    }

    #[test]
    fn rejects_bool_values_on_non_bool_types() {
        let mut buf = [0u8; 8];
        let b = Value::Bool(true);

        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&b);
        assert_eq!(
            sr.pack_uint8(0, None).unwrap_err().error_code(),
            Some(ErrorCode::ValueType)
        );

        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&b);
        assert_eq!(
            sr.pack_int32(0, None).unwrap_err().error_code(),
            Some(ErrorCode::ValueType)
        );

        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&b);
        assert_eq!(
            sr.pack_byte(0, None).unwrap_err().error_code(),
            Some(ErrorCode::ValueType)
        );

        let mut sr = Serializer::new(&mut buf);
        sr.set_value(&b);
        assert_eq!(
            sr.pack_char8(8, Some(SizeType::UInt8))
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::ValueType)
        );
    }
}
