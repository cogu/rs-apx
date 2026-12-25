//! Semantic APX IDL v1.3 model ([`Node`], [`DataType`], [`Port`], [`DataElement`],
//! [`Computation`], and [`NodeBuilder`]).
//!
//! Represents parsed or programmatically constructed APX definitions conforming to
//! [APX IDL v1.3](https://apx.readthedocs.io/en/latest/specifications/idl/apx_idl_13.html).

use std::collections::{BTreeMap, HashMap};

use crate::error::{ApxError, ErrorCode, Result};
use crate::parser::NodeParser;
use crate::value::Value;
use crate::{PortType, TypeCode};

/// Declared `(lower, upper)` value range on an integer or byte [`DataElement`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limits {
    /// Range bounds for signed integer types (`c`, `s`, `l`, `q`).
    Signed { lower: i64, upper: i64 },
    /// Range bounds for unsigned integer and byte types (`C`, `S`, `L`, `Q`, `B`).
    Unsigned { lower: u64, upper: u64 },
}

impl Limits {
    /// Validates that `lower <= upper` and both bounds fit within `type_code`'s
    /// primitive range.
    pub fn validate_for(self, type_code: TypeCode) -> Result<()> {
        match (type_code, self) {
            (TypeCode::Int8, Self::Signed { lower, upper }) => {
                check_signed_bounds(lower, upper, i64::from(i8::MIN), i64::from(i8::MAX))
            }
            (TypeCode::Int16, Self::Signed { lower, upper }) => {
                check_signed_bounds(lower, upper, i64::from(i16::MIN), i64::from(i16::MAX))
            }
            (TypeCode::Int32, Self::Signed { lower, upper }) => {
                check_signed_bounds(lower, upper, i64::from(i32::MIN), i64::from(i32::MAX))
            }
            (TypeCode::Int64, Self::Signed { lower, upper }) => {
                check_signed_bounds(lower, upper, i64::MIN, i64::MAX)
            }
            (TypeCode::UInt8 | TypeCode::Byte, Self::Unsigned { lower, upper }) => {
                check_unsigned_bounds(lower, upper, u64::from(u8::MAX))
            }
            (TypeCode::UInt16, Self::Unsigned { lower, upper }) => {
                check_unsigned_bounds(lower, upper, u64::from(u16::MAX))
            }
            (TypeCode::UInt32, Self::Unsigned { lower, upper }) => {
                check_unsigned_bounds(lower, upper, u64::from(u32::MAX))
            }
            (TypeCode::UInt64, Self::Unsigned { lower, upper }) => {
                check_unsigned_bounds(lower, upper, u64::MAX)
            }
            _ => Err(ApxError::parse(
                ErrorCode::DataSignature,
                format!("limits {self:?} are incompatible with type {type_code:?}"),
            )),
        }
    }
}

fn check_signed_bounds(lower: i64, upper: i64, min: i64, max: i64) -> Result<()> {
    if lower > upper {
        return Err(ApxError::value_range(format!(
            "lower limit {lower} exceeds upper limit {upper}"
        )));
    }
    if lower < min || upper > max {
        return Err(ApxError::value_range(format!(
            "limits ({lower}, {upper}) outside primitive range ({min}..={max})"
        )));
    }
    Ok(())
}

fn check_unsigned_bounds(lower: u64, upper: u64, max: u64) -> Result<()> {
    if lower > upper {
        return Err(ApxError::value_range(format!(
            "lower limit {lower} exceeds upper limit {upper}"
        )));
    }
    if upper > max {
        return Err(ApxError::value_range(format!(
            "limits ({lower}, {upper}) outside primitive range (0..={max})"
        )));
    }
    Ok(())
}

/// Reference to a named [`DataType`] within a [`Node`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeRef {
    /// Unresolved positional index reference (`T[0]`).
    Id(usize),
    /// Unresolved scoped name reference (`T["VehicleSpeed_T"]`).
    Name(String),
    /// Resolved reference pointing into [`Node::data_types`].
    Resolved { id: usize, name: String },
}

/// Enumeration-style value table (`VT(...)`) computation attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueTable {
    pub lower_limit: i64,
    pub upper_limit: i64,
    pub values: Vec<String>,
}

/// Linear rational scaling (`RS(...)`) computation attribute.
///
/// Physical value: `raw * (numerator / denominator) + offset`.
#[derive(Debug, Clone, PartialEq)]
pub struct RationalScaling {
    pub lower_limit: i64,
    pub upper_limit: i64,
    pub offset: f64,
    pub numerator: i64,
    pub denominator: i64,
    pub unit: String,
}

/// Computation rule attached to a [`DataType`].
#[derive(Debug, Clone, PartialEq)]
pub enum Computation {
    ValueTable(ValueTable),
    RationalScaling(RationalScaling),
}

/// Attributes attached to a [`DataType`] declaration (`T"..."sig:attrs`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TypeAttributes {
    pub computations: Vec<Computation>,
}

/// Attributes attached to a [`Port`] declaration (`P"..."sig:attrs` / `R"..."sig:attrs`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PortAttributes {
    /// Raw parsed initializer value before type-specific derivation.
    pub init_value: Option<Value>,
    /// True when the `P` (parameter) attribute is present.
    pub is_parameter: bool,
    /// Queue capacity (`Q[n]`); `0` indicates a non-queued port.
    pub queue_length: u32,
}

impl PortAttributes {
    /// Returns `true` if an initial value was declared.
    pub const fn has_init_value(&self) -> bool {
        self.init_value.is_some()
    }

    /// Returns `true` if the port is queued (`queue_length > 0`).
    pub const fn is_queued(&self) -> bool {
        self.queue_length > 0
    }
}

/// Recursive AST node representing an APX data type or record member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataElement {
    /// Field name when this element is a child of a [`TypeCode::Record`].
    pub name: Option<String>,
    /// Element type code.
    pub type_code: TypeCode,
    /// Optional explicit `(lower, upper)` value range.
    pub limits: Option<Limits>,
    /// Array length (`[N]`) or maximum dynamic array length (`[N*]`).
    pub array_len: Option<u32>,
    /// `true` when declared with `[N*]`.
    pub is_dynamic_array: bool,
    /// Ordered child fields when `type_code == TypeCode::Record`.
    pub elements: Vec<DataElement>,
    /// Referenced type when `type_code.is_type_ref()`.
    pub type_ref: Option<TypeRef>,
}

impl DataElement {
    /// Creates a new [`DataElement`] with the given [`TypeCode`].
    pub const fn new(type_code: TypeCode) -> Self {
        Self {
            name: None,
            type_code,
            limits: None,
            array_len: None,
            is_dynamic_array: false,
            elements: Vec::new(),
            type_ref: None,
        }
    }

    /// Returns `true` if explicit `(lower, upper)` limits are attached.
    pub const fn has_limits(&self) -> bool {
        self.limits.is_some()
    }

    /// Returns `true` if this element is a fixed or dynamic array.
    pub const fn is_array(&self) -> bool {
        self.array_len.is_some()
    }

    /// Resolves `TypeRef::Id` and `TypeRef::Name` references against `data_types`
    /// while checking for missing or cyclic type definitions.
    fn resolve_type_references(
        &mut self,
        data_types: &[DataType],
        name_to_idx: &HashMap<String, usize>,
        visiting: &mut Vec<usize>,
    ) -> Result<()> {
        match self.type_code {
            TypeCode::Record => {
                for child in &mut self.elements {
                    child.resolve_type_references(data_types, name_to_idx, visiting)?;
                }
            }
            TypeCode::TypeRefId => {
                let idx = match self.type_ref {
                    Some(TypeRef::Id(idx)) => idx,
                    _ => {
                        return Err(ApxError::Code(ErrorCode::InvalidTypeRef));
                    }
                };
                let target = data_types.get(idx).ok_or_else(|| {
                    ApxError::parse(
                        ErrorCode::InvalidTypeRef,
                        format!("type reference index {idx} out of range"),
                    )
                })?;
                check_no_cycle(idx, visiting, data_types, name_to_idx)?;
                self.type_code = TypeCode::TypeRefResolved;
                self.type_ref = Some(TypeRef::Resolved {
                    id: idx,
                    name: target.name.clone(),
                });
            }
            TypeCode::TypeRefName => {
                let name = match &self.type_ref {
                    Some(TypeRef::Name(name)) => name.clone(),
                    _ => {
                        return Err(ApxError::Code(ErrorCode::InvalidTypeRef));
                    }
                };
                let &idx = name_to_idx.get(&name).ok_or_else(|| {
                    ApxError::parse(
                        ErrorCode::InvalidTypeRef,
                        format!("unknown referenced type '{name}'"),
                    )
                })?;
                check_no_cycle(idx, visiting, data_types, name_to_idx)?;
                self.type_code = TypeCode::TypeRefResolved;
                self.type_ref = Some(TypeRef::Resolved { id: idx, name });
            }
            _ => {}
        }
        Ok(())
    }

    /// Updates `TypeRef::Resolved { id, .. }` indices after `data_types` is sorted.
    fn remap_resolved_indices(&mut self, name_to_idx: &HashMap<String, usize>) {
        match self.type_code {
            TypeCode::Record => {
                for child in &mut self.elements {
                    child.remap_resolved_indices(name_to_idx);
                }
            }
            TypeCode::TypeRefResolved => {
                if let Some(TypeRef::Resolved { id, name }) = &mut self.type_ref
                    && let Some(&new_idx) = name_to_idx.get(name.as_str())
                {
                    *id = new_idx;
                }
            }
            _ => {}
        }
    }

    /// Expands all resolved type references into a standalone effective [`DataElement`].
    pub fn create_effective_element(&self, data_types: &[DataType]) -> Result<DataElement> {
        match self.type_code {
            TypeCode::TypeRefId | TypeCode::TypeRefName => {
                Err(ApxError::Code(ErrorCode::InvalidTypeRef))
            }
            TypeCode::TypeRefResolved => {
                let idx = match self.type_ref {
                    Some(TypeRef::Resolved { id, .. }) => id,
                    _ => return Err(ApxError::Code(ErrorCode::InvalidTypeRef)),
                };
                let target_dt = data_types
                    .get(idx)
                    .ok_or(ApxError::Code(ErrorCode::InvalidTypeRef))?;
                let target_elem = target_dt
                    .data_element()
                    .ok_or(ApxError::Code(ErrorCode::InvalidTypeRef))?;
                let mut effective = target_elem.create_effective_element(data_types)?;
                if self.name.is_some() {
                    effective.name = self.name.clone();
                }
                if let Some(array_len) = self.array_len {
                    if effective.array_len.is_some() {
                        return Err(ApxError::parse(
                            ErrorCode::Unsupported,
                            "array of array is not supported in APX",
                        ));
                    }
                    effective.array_len = Some(array_len);
                    effective.is_dynamic_array = self.is_dynamic_array;
                }
                Ok(effective)
            }
            TypeCode::Record => {
                let mut effective = self.shallow_clone();
                for child in &self.elements {
                    effective
                        .elements
                        .push(child.create_effective_element(data_types)?);
                }
                Ok(effective)
            }
            _ => Ok(self.shallow_clone()),
        }
    }

    fn shallow_clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            type_code: self.type_code,
            limits: self.limits,
            array_len: self.array_len,
            is_dynamic_array: self.is_dynamic_array,
            elements: Vec::new(),
            type_ref: None,
        }
    }

    /// Derives and validates a typed initial [`Value`] for this effective element.
    ///
    /// Positional initializer lists `{a, b}` are mapped to [`Value::Record`] for
    /// records, string literals are validated for Latin-1 (`a`) or UTF-8 (`A`),
    /// and dynamic arrays require empty `{}` initializers.
    pub fn derive_proper_init_value(&self, parsed: &Value) -> Result<Value> {
        if self.type_code == TypeCode::None || self.type_code.is_type_ref() {
            return Err(ApxError::Code(ErrorCode::InvalidTypeRef));
        }

        if self.type_code == TypeCode::Record {
            return if self.is_array() {
                self.derive_array_of_records_init(parsed)
            } else {
                self.derive_record_init(parsed)
            };
        }

        if self.is_array() {
            return self.derive_array_init(parsed);
        }

        self.derive_scalar_init(parsed)
    }

    fn derive_array_of_records_init(&self, parsed: &Value) -> Result<Value> {
        let items = parsed.as_array().ok_or_else(|| ApxError::ValueType {
            expected: "array",
            actual: parsed.type_name(),
        })?;
        if self.is_dynamic_array {
            if items.is_empty() {
                return Ok(Value::Array(Vec::new()));
            }
            return Err(ApxError::Code(ErrorCode::NotImplemented));
        }

        let expected_len = self.array_len.unwrap_or(0) as usize;
        if items.len() != expected_len {
            return Err(ApxError::ValueLength {
                expected: expected_len,
                actual: items.len(),
            });
        }

        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(self.derive_record_init(item)?);
        }
        Ok(Value::Array(out))
    }

    fn derive_record_init(&self, parsed: &Value) -> Result<Value> {
        let items = parsed.as_array().ok_or_else(|| ApxError::ValueType {
            expected: "array",
            actual: parsed.type_name(),
        })?;
        if items.len() != self.elements.len() {
            return Err(ApxError::ValueLength {
                expected: self.elements.len(),
                actual: items.len(),
            });
        }

        let mut map = BTreeMap::new();
        for (child, raw_val) in self.elements.iter().zip(items.iter()) {
            let field_name = child
                .name
                .clone()
                .ok_or(ApxError::Code(ErrorCode::NameMissing))?;
            let derived = child.derive_proper_init_value(raw_val)?;
            map.insert(field_name, derived);
        }
        Ok(Value::Record(map))
    }

    fn derive_array_init(&self, parsed: &Value) -> Result<Value> {
        if self.type_code.is_string() {
            return self.derive_string_init(parsed);
        }

        if self.type_code == TypeCode::Byte {
            return self.derive_byte_array_init(parsed);
        }

        let items = parsed.as_array().ok_or_else(|| ApxError::ValueType {
            expected: "array",
            actual: parsed.type_name(),
        })?;
        if self.is_dynamic_array {
            if items.is_empty() {
                return Ok(Value::Array(Vec::new()));
            }
            return Err(ApxError::Code(ErrorCode::NotImplemented));
        }

        let expected_len = self.array_len.unwrap_or(0) as usize;
        if items.len() != expected_len {
            return Err(ApxError::ValueLength {
                expected: expected_len,
                actual: items.len(),
            });
        }

        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(self.derive_scalar_init(item)?);
        }
        Ok(Value::Array(out))
    }

    fn derive_byte_array_init(&self, parsed: &Value) -> Result<Value> {
        let expected_len = self.array_len.unwrap_or(0) as usize;
        if let Some(bytes) = parsed.as_bytes() {
            if self.is_dynamic_array {
                if bytes.is_empty() {
                    return Ok(Value::Bytes(Vec::new()));
                }
                return Err(ApxError::Code(ErrorCode::NotImplemented));
            }
            if bytes.len() != expected_len {
                return Err(ApxError::ValueLength {
                    expected: expected_len,
                    actual: bytes.len(),
                });
            }
            return Ok(Value::Bytes(bytes.to_vec()));
        }

        let items = parsed.as_array().ok_or_else(|| ApxError::ValueType {
            expected: "array or bytes",
            actual: parsed.type_name(),
        })?;
        if self.is_dynamic_array {
            if items.is_empty() {
                return Ok(Value::Bytes(Vec::new()));
            }
            return Err(ApxError::Code(ErrorCode::NotImplemented));
        }
        if items.len() != expected_len {
            return Err(ApxError::ValueLength {
                expected: expected_len,
                actual: items.len(),
            });
        }

        let mut bytes = Vec::with_capacity(items.len());
        for item in items {
            bytes.push(item.to_u8()?);
        }
        Ok(Value::Bytes(bytes))
    }

    fn derive_string_init(&self, parsed: &Value) -> Result<Value> {
        let max_len = self.array_len.unwrap_or(0) as usize;
        let s = parsed.as_str().ok_or_else(|| ApxError::ValueType {
            expected: "string",
            actual: parsed.type_name(),
        })?;

        if self.is_dynamic_array && !s.is_empty() {
            return Err(ApxError::Code(ErrorCode::NotImplemented));
        }

        match self.type_code {
            TypeCode::Char => {
                // APX IDL v1.3: `a` is Latin-1 (ISO-8859-1, U+0000..=U+00FF)
                let mut byte_count = 0usize;
                for ch in s.chars() {
                    if (ch as u32) > 0xFF {
                        return Err(ApxError::parse(
                            ErrorCode::InitValue,
                            format!(
                                "character '{ch}' (U+{:04X}) is outside Latin-1 range for 'a' string",
                                ch as u32
                            ),
                        ));
                    }
                    byte_count += 1;
                }
                if byte_count > max_len {
                    return Err(ApxError::ValueLength {
                        expected: max_len,
                        actual: byte_count,
                    });
                }
                Ok(Value::String(s.to_owned()))
            }
            TypeCode::Char8 => {
                // APX IDL v1.3: `A` length limit is in UTF-8 encoded bytes.
                if s.len() > max_len {
                    return Err(ApxError::ValueLength {
                        expected: max_len,
                        actual: s.len(),
                    });
                }
                Ok(Value::String(s.to_owned()))
            }
            TypeCode::Char16 | TypeCode::Char32 => Err(ApxError::Code(ErrorCode::NotImplemented)),
            _ => Err(ApxError::Code(ErrorCode::ElementType)),
        }
    }

    fn derive_scalar_init(&self, parsed: &Value) -> Result<Value> {
        match self.type_code {
            TypeCode::UInt8 | TypeCode::Byte => {
                let v = parsed.to_u8()?;
                check_value_against_limits_u64(u64::from(v), self.limits)?;
                Ok(Value::UInt(u64::from(v)))
            }
            TypeCode::UInt16 => {
                let v = parsed.to_u16()?;
                check_value_against_limits_u64(u64::from(v), self.limits)?;
                Ok(Value::UInt(u64::from(v)))
            }
            TypeCode::UInt32 => {
                let v = parsed.to_u32()?;
                check_value_against_limits_u64(u64::from(v), self.limits)?;
                Ok(Value::UInt(u64::from(v)))
            }
            TypeCode::UInt64 => {
                let v = parsed.to_u64()?;
                check_value_against_limits_u64(v, self.limits)?;
                Ok(Value::UInt(v))
            }
            TypeCode::Int8 => {
                let v = parsed.to_i8()?;
                check_value_against_limits_i64(i64::from(v), self.limits)?;
                Ok(Value::Int(i64::from(v)))
            }
            TypeCode::Int16 => {
                let v = parsed.to_i16()?;
                check_value_against_limits_i64(i64::from(v), self.limits)?;
                Ok(Value::Int(i64::from(v)))
            }
            TypeCode::Int32 => {
                let v = parsed.to_i32()?;
                check_value_against_limits_i64(i64::from(v), self.limits)?;
                Ok(Value::Int(i64::from(v)))
            }
            TypeCode::Int64 => {
                let v = parsed.to_i64()?;
                check_value_against_limits_i64(v, self.limits)?;
                Ok(Value::Int(v))
            }
            TypeCode::Bool => match parsed {
                Value::Bool(b) => Ok(Value::Bool(*b)),
                Value::Int(0) | Value::UInt(0) => Ok(Value::Bool(false)),
                Value::Int(1) | Value::UInt(1) => Ok(Value::Bool(true)),
                Value::Int(_) | Value::UInt(_) => {
                    Err(ApxError::value_range("boolean initializer must be 0 or 1"))
                }
                other => Err(ApxError::ValueType {
                    expected: "bool or 0/1 integer",
                    actual: other.type_name(),
                }),
            },
            TypeCode::Char => {
                if let Some(s) = parsed.as_str() {
                    let mut chars = s.chars();
                    match (chars.next(), chars.next()) {
                        (Some(ch), None) if (ch as u32) <= 0xFF => Ok(Value::String(s.to_owned())),
                        _ => Err(ApxError::Code(ErrorCode::InitValue)),
                    }
                } else {
                    let v = parsed.to_u8()?;
                    Ok(Value::UInt(u64::from(v)))
                }
            }
            TypeCode::Char8 => {
                if let Some(s) = parsed.as_str() {
                    if s.len() == 1 {
                        Ok(Value::String(s.to_owned()))
                    } else {
                        Err(ApxError::Code(ErrorCode::InitValue))
                    }
                } else {
                    let v = parsed.to_u8()?;
                    Ok(Value::UInt(u64::from(v)))
                }
            }
            TypeCode::Char16 | TypeCode::Char32 => Err(ApxError::Code(ErrorCode::NotImplemented)),
            _ => Err(ApxError::Code(ErrorCode::ElementType)),
        }
    }
}

fn check_value_against_limits_u64(v: u64, limits: Option<Limits>) -> Result<()> {
    if let Some(Limits::Unsigned { lower, upper }) = limits
        && (v < lower || v > upper)
    {
        return Err(ApxError::value_range(format!(
            "initial value {v} outside limits ({lower}, {upper})"
        )));
    }
    Ok(())
}

fn check_value_against_limits_i64(v: i64, limits: Option<Limits>) -> Result<()> {
    if let Some(Limits::Signed { lower, upper }) = limits
        && (v < lower || v > upper)
    {
        return Err(ApxError::value_range(format!(
            "initial value {v} outside limits ({lower}, {upper})"
        )));
    }
    Ok(())
}

/// Checks recursively for cyclic type references when following `data_types[idx]`.
fn check_no_cycle(
    idx: usize,
    visiting: &mut Vec<usize>,
    data_types: &[DataType],
    name_to_idx: &HashMap<String, usize>,
) -> Result<()> {
    if visiting.contains(&idx) {
        return Err(ApxError::parse(
            ErrorCode::InvalidTypeRef,
            format!("cyclic type reference involving '{}'", data_types[idx].name),
        ));
    }
    visiting.push(idx);
    if let Some(elem) = data_types[idx].data_element() {
        check_element_cycles(elem, visiting, data_types, name_to_idx)?;
    }
    visiting.pop();
    Ok(())
}

fn check_element_cycles(
    elem: &DataElement,
    visiting: &mut Vec<usize>,
    data_types: &[DataType],
    name_to_idx: &HashMap<String, usize>,
) -> Result<()> {
    match elem.type_code {
        TypeCode::Record => {
            for child in &elem.elements {
                check_element_cycles(child, visiting, data_types, name_to_idx)?;
            }
        }
        TypeCode::TypeRefId => {
            if let Some(TypeRef::Id(next)) = elem.type_ref {
                if next >= data_types.len() {
                    return Err(ApxError::parse(
                        ErrorCode::InvalidTypeRef,
                        format!("type reference index {next} out of range"),
                    ));
                }
                check_no_cycle(next, visiting, data_types, name_to_idx)?;
            }
        }
        TypeCode::TypeRefName => {
            if let Some(TypeRef::Name(name)) = &elem.type_ref {
                let &next = name_to_idx.get(name).ok_or_else(|| {
                    ApxError::parse(
                        ErrorCode::InvalidTypeRef,
                        format!("unknown referenced type '{name}'"),
                    )
                })?;
                check_no_cycle(next, visiting, data_types, name_to_idx)?;
            }
        }
        TypeCode::TypeRefResolved => {
            if let Some(TypeRef::Resolved { id, .. }) = elem.type_ref {
                check_no_cycle(id, visiting, data_types, name_to_idx)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Pair of raw parsed [`DataElement`] and expanded effective [`DataElement`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataSignature {
    pub element: Option<DataElement>,
    pub effective_element: Option<DataElement>,
}

/// Named APX data type declaration (`T"..."`).
#[derive(Debug, Clone)]
pub struct DataType {
    pub name: String,
    pub line_number: Option<usize>,
    pub dsg: DataSignature,
    pub type_id: Option<usize>,
    pub attributes: Option<TypeAttributes>,
}

impl PartialEq for DataType {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.dsg == other.dsg
            && self.type_id == other.type_id
            && self.attributes == other.attributes
    }
}

impl DataType {
    /// Creates a new [`DataType`] with the given name and optional line number.
    pub fn new(name: impl Into<String>, line_number: Option<usize>) -> Self {
        Self {
            name: name.into(),
            line_number,
            dsg: DataSignature::default(),
            type_id: None,
            attributes: None,
        }
    }

    /// Returns the root [`DataElement`] of this type's signature.
    pub const fn data_element(&self) -> Option<&DataElement> {
        self.dsg.element.as_ref()
    }
}

/// APX require (`R"..."`) or provide (`P"..."`) port declaration.
#[derive(Debug, Clone)]
pub struct Port {
    pub port_type: PortType,
    pub name: String,
    pub line_number: Option<usize>,
    pub dsg: DataSignature,
    /// Validated initial value derived during [`Node::finalize`].
    pub proper_init_value: Option<Value>,
    pub attributes: Option<PortAttributes>,
}

impl PartialEq for Port {
    fn eq(&self, other: &Self) -> bool {
        self.port_type == other.port_type
            && self.name == other.name
            && self.dsg == other.dsg
            && self.proper_init_value == other.proper_init_value
            && self.attributes == other.attributes
    }
}

impl Port {
    /// Creates a new [`Port`] with the given direction, name, and optional line number.
    pub fn new(port_type: PortType, name: impl Into<String>, line_number: Option<usize>) -> Self {
        Self {
            port_type,
            name: name.into(),
            line_number,
            dsg: DataSignature::default(),
            proper_init_value: None,
            attributes: None,
        }
    }

    /// Creates a new require port (`R"..."`).
    pub fn require(name: impl Into<String>, line_number: Option<usize>) -> Self {
        Self::new(PortType::Require, name, line_number)
    }

    /// Creates a new provide port (`P"..."`).
    pub fn provide(name: impl Into<String>, line_number: Option<usize>) -> Self {
        Self::new(PortType::Provide, name, line_number)
    }

    /// Returns the raw parsed [`DataElement`].
    pub const fn data_element(&self) -> Option<&DataElement> {
        self.dsg.element.as_ref()
    }

    /// Returns the expanded effective [`DataElement`] (populated after [`Node::finalize`]).
    pub const fn effective_element(&self) -> Option<&DataElement> {
        self.dsg.effective_element.as_ref()
    }

    /// Returns the queue capacity (`0` if not queued).
    pub fn queue_len(&self) -> u32 {
        self.attributes.as_ref().map_or(0, |a| a.queue_length)
    }
}

/// Semantic model of a complete APX node definition (`N"..."`).
#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub line_number: Option<usize>,
    pub is_finalized: bool,
    pub data_types: Vec<DataType>,
    pub provide_ports: Vec<Port>,
    pub require_ports: Vec<Port>,
}

impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.is_finalized == other.is_finalized
            && self.data_types == other.data_types
            && self.provide_ports == other.provide_ports
            && self.require_ports == other.require_ports
    }
}

impl Node {
    /// Creates an empty, unfinalized [`Node`].
    pub fn new(name: impl Into<String>, line_number: Option<usize>) -> Self {
        Self {
            name: name.into(),
            line_number,
            is_finalized: false,
            data_types: Vec::new(),
            provide_ports: Vec::new(),
            require_ports: Vec::new(),
        }
    }

    /// Registers a [`DataType`], rejecting duplicate type names.
    pub fn add_data_type(&mut self, mut data_type: DataType) -> Result<()> {
        if self.data_types.iter().any(|dt| dt.name == data_type.name) {
            return Err(ApxError::parse(
                ErrorCode::TypeAlreadyExists,
                format!("data type '{}' already exists", data_type.name),
            ));
        }
        data_type.type_id = Some(self.data_types.len());
        self.data_types.push(data_type);
        self.is_finalized = false;
        Ok(())
    }

    /// Registers a provide or require [`Port`], rejecting duplicate port names
    /// across both provide and require ports.
    pub fn add_port(&mut self, port: Port) -> Result<()> {
        if self.find_port(&port.name).is_some() {
            return Err(ApxError::parse(
                ErrorCode::PortAlreadyExists,
                format!("port '{}' already exists", port.name),
            ));
        }
        match port.port_type {
            PortType::Provide => self.provide_ports.push(port),
            PortType::Require => self.require_ports.push(port),
        }
        self.is_finalized = false;
        Ok(())
    }

    /// Finds a data type by name.
    pub fn find_data_type(&self, name: &str) -> Option<&DataType> {
        self.data_types.iter().find(|dt| dt.name == name)
    }

    /// Finds a port (provide or require) by name.
    pub fn find_port(&self, name: &str) -> Option<&Port> {
        self.provide_ports
            .iter()
            .chain(self.require_ports.iter())
            .find(|p| p.name == name)
    }

    /// Resolves all type references, expands effective data elements, derives
    /// and validates port initial values, and optionally sorts types and ports
    /// alphabetically by name.
    pub fn finalize(&mut self, sort: bool) -> Result<()> {
        if self.is_finalized {
            return Ok(());
        }

        // Build lookup map in declaration order so T[index] resolves against
        // original declaration indices before optional sorting.
        let decl_name_to_idx: HashMap<String, usize> = self
            .data_types
            .iter()
            .enumerate()
            .map(|(i, dt)| (dt.name.clone(), i))
            .collect();

        // 1. Resolve type references inside data types themselves (for nested refs).
        // Clone read-only snapshot for cycle/target validation.
        let dt_snapshot = self.data_types.clone();
        for (idx, dt) in self.data_types.iter_mut().enumerate() {
            if let Some(elem) = dt.dsg.element.as_mut() {
                let mut visiting = vec![idx];
                elem.resolve_type_references(&dt_snapshot, &decl_name_to_idx, &mut visiting)?;
            }
        }

        // 2. Resolve type references on all ports.
        let dt_resolved = self.data_types.clone();
        for port in self
            .provide_ports
            .iter_mut()
            .chain(self.require_ports.iter_mut())
        {
            if let Some(elem) = port.dsg.element.as_mut() {
                let mut visiting = Vec::new();
                elem.resolve_type_references(&dt_resolved, &decl_name_to_idx, &mut visiting)?;
            }
        }

        // 3. Expand effective elements on data types and ports.
        for dt in &mut self.data_types {
            if let Some(elem) = &dt.dsg.element {
                dt.dsg.effective_element = Some(elem.create_effective_element(&dt_resolved)?);
            }
        }
        for port in self
            .provide_ports
            .iter_mut()
            .chain(self.require_ports.iter_mut())
        {
            let elem = port
                .dsg
                .element
                .as_ref()
                .ok_or(ApxError::Code(ErrorCode::PortSignature))?;
            let effective = elem.create_effective_element(&dt_resolved)?;
            if let Some(attr) = &port.attributes
                && let Some(raw_init) = &attr.init_value
            {
                port.proper_init_value = Some(effective.derive_proper_init_value(raw_init)?);
            }
            port.dsg.effective_element = Some(effective);
        }

        // 4. Optional canonical sorting + re-indexing of resolved type IDs.
        if sort {
            self.data_types.sort_by(|a, b| a.name.cmp(&b.name));
            self.provide_ports.sort_by(|a, b| a.name.cmp(&b.name));
            self.require_ports.sort_by(|a, b| a.name.cmp(&b.name));

            let sorted_name_to_idx: HashMap<String, usize> = self
                .data_types
                .iter()
                .enumerate()
                .map(|(i, dt)| (dt.name.clone(), i))
                .collect();

            for (i, dt) in self.data_types.iter_mut().enumerate() {
                dt.type_id = Some(i);
                if let Some(elem) = dt.dsg.element.as_mut() {
                    elem.remap_resolved_indices(&sorted_name_to_idx);
                }
            }
            for port in self
                .provide_ports
                .iter_mut()
                .chain(self.require_ports.iter_mut())
            {
                if let Some(elem) = port.dsg.element.as_mut() {
                    elem.remap_resolved_indices(&sorted_name_to_idx);
                }
            }
        }

        self.is_finalized = true;
        Ok(())
    }
}

/// Programmatic builder for constructing a finalized [`Node`] from APX signature
/// and attribute strings (analogous to `apx.Node` in `py-apx`).
///
/// # Examples
///
/// ```
/// use apx::model::NodeBuilder;
///
/// let node = NodeBuilder::new("Dashboard")
///     .data_type("Speed_T", "S(0,300)", None)
///     .require_port("VehicleSpeed", r#"T["Speed_T"]"#, Some("=0"))
///     .provide_port("WarningLamp", "b", Some("=0"))
///     .build()
///     .unwrap();
///
/// assert_eq!(node.name, "Dashboard");
/// assert_eq!(node.require_ports.len(), 1);
/// assert_eq!(node.provide_ports.len(), 1);
/// ```
#[derive(Debug, Clone)]
pub struct NodeBuilder {
    name: String,
    data_types: Vec<(String, String, Option<String>)>,
    provide_ports: Vec<(String, String, Option<String>)>,
    require_ports: Vec<(String, String, Option<String>)>,
}

impl NodeBuilder {
    /// Starts building a new APX node with the given name.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            data_types: Vec::new(),
            provide_ports: Vec::new(),
            require_ports: Vec::new(),
        }
    }

    /// Appends a named data type declaration (`T"..."`).
    pub fn data_type(
        mut self,
        name: impl Into<String>,
        signature: impl Into<String>,
        attributes: Option<&str>,
    ) -> Self {
        self.data_types
            .push((name.into(), signature.into(), attributes.map(str::to_owned)));
        self
    }

    /// Appends a provide port declaration (`P"..."`).
    pub fn provide_port(
        mut self,
        name: impl Into<String>,
        signature: impl Into<String>,
        attributes: Option<&str>,
    ) -> Self {
        self.provide_ports
            .push((name.into(), signature.into(), attributes.map(str::to_owned)));
        self
    }

    /// Appends a require port declaration (`R"..."`).
    pub fn require_port(
        mut self,
        name: impl Into<String>,
        signature: impl Into<String>,
        attributes: Option<&str>,
    ) -> Self {
        self.require_ports
            .push((name.into(), signature.into(), attributes.map(str::to_owned)));
        self
    }

    /// Parses all signatures/attributes and returns a finalized, sorted [`Node`].
    pub fn build(self) -> Result<Node> {
        self.build_with_sort(true)
    }

    /// Parses all signatures/attributes and returns a finalized [`Node`],
    /// optionally preserving declaration order (`sort = false`).
    pub fn build_with_sort(self, sort: bool) -> Result<Node> {
        NodeParser::build_from_specs(
            &self.name,
            &self.data_types,
            &self.provide_ports,
            &self.require_ports,
            sort,
        )
    }
}
