//! Dynamic variant data representation ([`Value`]) for the APX Virtual Machine
//! and client API.
//!
//! Conforms to the variant data model in
//! [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html):
//! scalars (booleans, signed/unsigned integers, strings, raw bytes), arrays,
//! and named records.

use std::collections::BTreeMap;
use std::fmt;

use crate::error::{ApxError, Result};

/// In-memory variant value exchanged with the APX Virtual Machine and `Client`.
///
/// # Examples
///
/// ```
/// use apx::Value;
///
/// let speed = Value::from(120u16);
/// assert_eq!(speed.as_u16(), Some(120));
///
/// let point = Value::record([("x", 10i16), ("y", -5i16)]);
/// assert_eq!(point.get_field("x").and_then(Value::as_i16), Some(10));
/// assert_eq!(point.get_field("y").and_then(Value::as_i16), Some(-5));
/// ```
#[derive(Debug, Clone, Default)]
pub enum Value {
    /// Empty or unset value.
    #[default]
    None,
    /// Boolean scalar (`b`).
    Bool(bool),
    /// Signed integer scalar (`c`, `s`, `l`, `q`).
    Int(i64),
    /// Unsigned integer scalar (`C`, `S`, `L`, `Q`).
    UInt(u64),
    /// Character or string value (`a` Latin-1, `A` UTF-8).
    String(String),
    /// Raw byte or byte-array blob (`B`, `B[N]`, `B[N*]`).
    Bytes(Vec<u8>),
    /// Sequence of values (fixed or dynamic arrays).
    Array(Vec<Value>),
    /// Named record/struct fields.
    Record(BTreeMap<String, Value>),
}

impl Value {
    /// Constructs a [`Value::Record`] from an iterator of `(name, value)` pairs.
    pub fn record<I, K, V>(fields: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<Value>,
    {
        let map = fields
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        Self::Record(map)
    }

    /// Constructs a [`Value::Array`] from an iterator of elements convertible into [`Value`].
    pub fn array<I, V>(items: I) -> Self
    where
        I: IntoIterator<Item = V>,
        V: Into<Value>,
    {
        Self::Array(items.into_iter().map(Into::into).collect())
    }

    /// Returns a human-readable type name for error reporting.
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::UInt(_) => "uint",
            Self::String(_) => "string",
            Self::Bytes(_) => "bytes",
            Self::Array(_) => "array",
            Self::Record(_) => "record",
        }
    }

    /// Returns `true` if this value is [`Value::None`].
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Returns the inner `bool` if this value is [`Value::Bool`].
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns this value as an `i64` if it is an integer within `i64::MIN..=i64::MAX`.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int(v) => Some(v),
            Self::UInt(v) => i64::try_from(v).ok(),
            _ => None,
        }
    }

    /// Returns this value as a `u64` if it is an integer within `0..=u64::MAX`.
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::UInt(v) => Some(v),
            Self::Int(v) => u64::try_from(v).ok(),
            _ => None,
        }
    }

    /// Returns this value as an `i8` if it is an integer in range.
    pub fn as_i8(&self) -> Option<i8> {
        self.as_i64().and_then(|v| i8::try_from(v).ok())
    }

    /// Returns this value as an `i16` if it is an integer in range.
    pub fn as_i16(&self) -> Option<i16> {
        self.as_i64().and_then(|v| i16::try_from(v).ok())
    }

    /// Returns this value as an `i32` if it is an integer in range.
    pub fn as_i32(&self) -> Option<i32> {
        self.as_i64().and_then(|v| i32::try_from(v).ok())
    }

    /// Returns this value as a `u8` if it is an integer in range.
    pub fn as_u8(&self) -> Option<u8> {
        self.as_u64().and_then(|v| u8::try_from(v).ok())
    }

    /// Returns this value as a `u16` if it is an integer in range.
    pub fn as_u16(&self) -> Option<u16> {
        self.as_u64().and_then(|v| u16::try_from(v).ok())
    }

    /// Returns this value as a `u32` if it is an integer in range.
    pub fn as_u32(&self) -> Option<u32> {
        self.as_u64().and_then(|v| u32::try_from(v).ok())
    }

    /// Returns a string slice if this value is [`Value::String`].
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns a byte slice if this value is [`Value::Bytes`].
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    /// Returns a slice of elements if this value is [`Value::Array`].
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(arr) => Some(arr.as_slice()),
            _ => None,
        }
    }

    /// Returns a reference to the field map if this value is [`Value::Record`].
    pub const fn as_record(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Self::Record(map) => Some(map),
            _ => None,
        }
    }

    /// Looks up a field by name when this value is [`Value::Record`].
    pub fn get_field(&self, name: &str) -> Option<&Value> {
        self.as_record()?.get(name)
    }

    /// Converts this value to `bool`, distinguishing type errors cleanly.
    pub fn to_bool(&self) -> Result<bool> {
        match self {
            Self::Bool(b) => Ok(*b),
            other => Err(ApxError::ValueType {
                expected: "bool",
                actual: other.type_name(),
            }),
        }
    }

    /// Converts an integer variant to `i64`, distinguishing type vs. range errors.
    pub fn to_i64(&self) -> Result<i64> {
        match *self {
            Self::Int(v) => Ok(v),
            Self::UInt(v) => {
                i64::try_from(v).map_err(|_| ApxError::value_range(format!("{v} exceeds i64::MAX")))
            }
            ref other => Err(ApxError::ValueType {
                expected: "integer",
                actual: other.type_name(),
            }),
        }
    }

    /// Converts an integer variant to `u64`, distinguishing type vs. range errors.
    pub fn to_u64(&self) -> Result<u64> {
        match *self {
            Self::UInt(v) => Ok(v),
            Self::Int(v) => u64::try_from(v)
                .map_err(|_| ApxError::value_range(format!("{v} is negative for unsigned type"))),
            ref other => Err(ApxError::ValueType {
                expected: "integer",
                actual: other.type_name(),
            }),
        }
    }

    /// Converts an integer variant to `i8`, returning [`ApxError::ValueRange`] if out of bounds.
    pub fn to_i8(&self) -> Result<i8> {
        let v = self.to_i64()?;
        i8::try_from(v).map_err(|_| ApxError::value_range(format!("{v} outside i8 range")))
    }

    /// Converts an integer variant to `i16`, returning [`ApxError::ValueRange`] if out of bounds.
    pub fn to_i16(&self) -> Result<i16> {
        let v = self.to_i64()?;
        i16::try_from(v).map_err(|_| ApxError::value_range(format!("{v} outside i16 range")))
    }

    /// Converts an integer variant to `i32`, returning [`ApxError::ValueRange`] if out of bounds.
    pub fn to_i32(&self) -> Result<i32> {
        let v = self.to_i64()?;
        i32::try_from(v).map_err(|_| ApxError::value_range(format!("{v} outside i32 range")))
    }

    /// Converts an integer variant to `u8`, returning [`ApxError::ValueRange`] if out of bounds.
    pub fn to_u8(&self) -> Result<u8> {
        let v = self.to_u64()?;
        u8::try_from(v).map_err(|_| ApxError::value_range(format!("{v} outside u8 range")))
    }

    /// Converts an integer variant to `u16`, returning [`ApxError::ValueRange`] if out of bounds.
    pub fn to_u16(&self) -> Result<u16> {
        let v = self.to_u64()?;
        u16::try_from(v).map_err(|_| ApxError::value_range(format!("{v} outside u16 range")))
    }

    /// Converts an integer variant to `u32`, returning [`ApxError::ValueRange`] if out of bounds.
    pub fn to_u32(&self) -> Result<u32> {
        let v = self.to_u64()?;
        u32::try_from(v).map_err(|_| ApxError::value_range(format!("{v} outside u32 range")))
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::UInt(a), Self::UInt(b)) => a == b,
            (Self::Int(a), Self::UInt(b)) => u64::try_from(*a).is_ok_and(|a_u64| a_u64 == *b),
            (Self::UInt(a), Self::Int(b)) => u64::try_from(*b).is_ok_and(|b_u64| *a == b_u64),
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => a == b,
            (Self::Record(a), Self::Record(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Value {}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("none"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Int(v) => write!(f, "{v}"),
            Self::UInt(v) => write!(f, "{v}"),
            Self::String(s) => write!(f, "{s:?}"),
            Self::Bytes(bytes) => {
                f.write_str("b\"")?;
                for b in bytes {
                    write!(f, "\\x{b:02X}")?;
                }
                f.write_str("\"")
            }
            Self::Array(items) => {
                f.write_str("[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            Self::Record(fields) => {
                f.write_str("{")?;
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{k:?}: {v}")?;
                }
                f.write_str("}")
            }
        }
    }
}

// --- From<T> for Value ---

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<u8> for Value {
    fn from(v: u8) -> Self {
        Self::UInt(u64::from(v))
    }
}

impl From<u16> for Value {
    fn from(v: u16) -> Self {
        Self::UInt(u64::from(v))
    }
}

impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Self::UInt(u64::from(v))
    }
}

impl From<u64> for Value {
    fn from(v: u64) -> Self {
        Self::UInt(v)
    }
}

impl From<i8> for Value {
    fn from(v: i8) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<i16> for Value {
    fn from(v: i16) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::String(v.to_owned())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::String(v)
    }
}

impl From<&[u8]> for Value {
    fn from(v: &[u8]) -> Self {
        Self::Bytes(v.to_vec())
    }
}

impl From<Vec<u8>> for Value {
    fn from(v: Vec<u8>) -> Self {
        Self::Bytes(v)
    }
}

impl<const N: usize> From<[u8; N]> for Value {
    fn from(v: [u8; N]) -> Self {
        Self::Bytes(v.to_vec())
    }
}

impl From<Vec<Value>> for Value {
    fn from(v: Vec<Value>) -> Self {
        Self::Array(v)
    }
}

impl From<BTreeMap<String, Value>> for Value {
    fn from(v: BTreeMap<String, Value>) -> Self {
        Self::Record(v)
    }
}

// --- TryFrom<&Value> and TryFrom<Value> ---

impl TryFrom<&Value> for bool {
    type Error = ApxError;

    fn try_from(value: &Value) -> Result<Self> {
        value.to_bool()
    }
}

impl TryFrom<Value> for bool {
    type Error = ApxError;

    fn try_from(value: Value) -> Result<Self> {
        value.to_bool()
    }
}

macro_rules! impl_try_from_int {
    ($ty:ty, $method:ident) => {
        impl TryFrom<&Value> for $ty {
            type Error = ApxError;

            fn try_from(value: &Value) -> Result<Self> {
                value.$method()
            }
        }

        impl TryFrom<Value> for $ty {
            type Error = ApxError;

            fn try_from(value: Value) -> Result<Self> {
                value.$method()
            }
        }
    };
}

impl_try_from_int!(u8, to_u8);
impl_try_from_int!(u16, to_u16);
impl_try_from_int!(u32, to_u32);
impl_try_from_int!(u64, to_u64);
impl_try_from_int!(i8, to_i8);
impl_try_from_int!(i16, to_i16);
impl_try_from_int!(i32, to_i32);
impl_try_from_int!(i64, to_i64);

impl TryFrom<Value> for String {
    type Error = ApxError;

    fn try_from(value: Value) -> Result<Self> {
        match value {
            Value::String(s) => Ok(s),
            other => Err(ApxError::ValueType {
                expected: "string",
                actual: other.type_name(),
            }),
        }
    }
}

impl TryFrom<Value> for Vec<u8> {
    type Error = ApxError;

    fn try_from(value: Value) -> Result<Self> {
        match value {
            Value::Bytes(b) => Ok(b),
            other => Err(ApxError::ValueType {
                expected: "bytes",
                actual: other.type_name(),
            }),
        }
    }
}

impl TryFrom<Value> for Vec<Value> {
    type Error = ApxError;

    fn try_from(value: Value) -> Result<Self> {
        match value {
            Value::Array(arr) => Ok(arr),
            other => Err(ApxError::ValueType {
                expected: "array",
                actual: other.type_name(),
            }),
        }
    }
}

impl TryFrom<Value> for BTreeMap<String, Value> {
    type Error = ApxError;

    fn try_from(value: Value) -> Result<Self> {
        match value {
            Value::Record(map) => Ok(map),
            other => Err(ApxError::ValueType {
                expected: "record",
                actual: other.type_name(),
            }),
        }
    }
}

/// Wrapper for raw byte-array payloads (`B[N]` / `B[N*]`) when implementing
/// [`ToApxValue`] and [`FromApxValue`], distinguishing [`Value::Bytes`] from
/// generic integer arrays (`Vec<u8>` -> [`Value::Array`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct RawBytes(pub Vec<u8>);

impl From<Vec<u8>> for RawBytes {
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl From<RawBytes> for Vec<u8> {
    fn from(value: RawBytes) -> Self {
        value.0
    }
}

/// Converts a strongly-typed Rust value or user `struct` into an APX [`Value`].
///
/// # Examples
///
/// ```
/// use apx::value::{FromApxValue, RecordBuilder, RecordReader, ToApxValue};
/// use apx::Result;
///
/// #[derive(Debug, PartialEq)]
/// struct Point {
///     x: i16,
///     y: i16,
/// }
///
/// impl ToApxValue for Point {
///     fn to_apx_value(&self) -> apx::Value {
///         RecordBuilder::new()
///             .field("X", self.x)
///             .field("Y", self.y)
///             .build()
///     }
/// }
///
/// impl FromApxValue for Point {
///     fn from_apx_value(value: &apx::Value) -> Result<Self> {
///         let r = RecordReader::new(value)?;
///         Ok(Self {
///             x: r.field("X")?,
///             y: r.field("Y")?,
///         })
///     }
/// }
///
/// let p = Point { x: -10, y: 42 };
/// let encoded = p.to_apx_value();
/// assert_eq!(Point::from_apx_value(&encoded).unwrap(), p);
/// ```
pub trait ToApxValue {
    /// Converts `&self` into an owned APX [`Value`].
    fn to_apx_value(&self) -> Value;
}

/// Converts an APX [`Value`] into a strongly-typed Rust value or user `struct`.
pub trait FromApxValue: Sized {
    /// Extracts `Self` from `value`, returning a typed [`ApxError`] on mismatch.
    fn from_apx_value(value: &Value) -> Result<Self>;
}

impl ToApxValue for Value {
    fn to_apx_value(&self) -> Value {
        self.clone()
    }
}

impl FromApxValue for Value {
    fn from_apx_value(value: &Value) -> Result<Self> {
        Ok(value.clone())
    }
}

impl ToApxValue for bool {
    fn to_apx_value(&self) -> Value {
        Value::Bool(*self)
    }
}

impl FromApxValue for bool {
    fn from_apx_value(value: &Value) -> Result<Self> {
        bool::try_from(value)
    }
}

macro_rules! impl_apx_int_traits {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl ToApxValue for $ty {
                fn to_apx_value(&self) -> Value {
                    Value::from(*self)
                }
            }

            impl FromApxValue for $ty {
                fn from_apx_value(value: &Value) -> Result<Self> {
                    <$ty>::try_from(value)
                }
            }
        )+
    };
}

impl_apx_int_traits!(i8, i16, i32, i64, u8, u16, u32, u64);

impl ToApxValue for String {
    fn to_apx_value(&self) -> Value {
        Value::String(self.clone())
    }
}

impl ToApxValue for &str {
    fn to_apx_value(&self) -> Value {
        Value::String((*self).to_owned())
    }
}

impl FromApxValue for String {
    fn from_apx_value(value: &Value) -> Result<Self> {
        match value {
            Value::String(s) => Ok(s.clone()),
            other => Err(ApxError::ValueType {
                expected: "string",
                actual: other.type_name(),
            }),
        }
    }
}

impl ToApxValue for RawBytes {
    fn to_apx_value(&self) -> Value {
        Value::Bytes(self.0.clone())
    }
}

impl FromApxValue for RawBytes {
    fn from_apx_value(value: &Value) -> Result<Self> {
        match value {
            Value::Bytes(b) => Ok(Self(b.clone())),
            other => Err(ApxError::ValueType {
                expected: "bytes",
                actual: other.type_name(),
            }),
        }
    }
}

impl<const N: usize> ToApxValue for [u8; N] {
    fn to_apx_value(&self) -> Value {
        Value::Bytes(self.to_vec())
    }
}

impl<const N: usize> FromApxValue for [u8; N] {
    fn from_apx_value(value: &Value) -> Result<Self> {
        let bytes = value.as_bytes().ok_or_else(|| ApxError::ValueType {
            expected: "bytes",
            actual: value.type_name(),
        })?;
        bytes.try_into().map_err(|_| ApxError::ValueLength {
            expected: N,
            actual: bytes.len(),
        })
    }
}

impl<T: ToApxValue> ToApxValue for Vec<T> {
    fn to_apx_value(&self) -> Value {
        Value::Array(self.iter().map(ToApxValue::to_apx_value).collect())
    }
}

impl<T: FromApxValue> FromApxValue for Vec<T> {
    fn from_apx_value(value: &Value) -> Result<Self> {
        let items = value.as_array().ok_or_else(|| ApxError::ValueType {
            expected: "array",
            actual: value.type_name(),
        })?;
        items.iter().map(T::from_apx_value).collect()
    }
}

impl<T: ToApxValue> ToApxValue for BTreeMap<String, T> {
    fn to_apx_value(&self) -> Value {
        Value::Record(
            self.iter()
                .map(|(k, v)| (k.clone(), v.to_apx_value()))
                .collect(),
        )
    }
}

impl<T: FromApxValue> FromApxValue for BTreeMap<String, T> {
    fn from_apx_value(value: &Value) -> Result<Self> {
        let map = value.as_record().ok_or_else(|| ApxError::ValueType {
            expected: "record",
            actual: value.type_name(),
        })?;
        map.iter()
            .map(|(k, v)| Ok((k.clone(), T::from_apx_value(v)?)))
            .collect()
    }
}

/// Fluent builder for constructing [`Value::Record`] instances inside [`ToApxValue`].
#[derive(Debug, Default)]
pub struct RecordBuilder {
    fields: BTreeMap<String, Value>,
}

impl RecordBuilder {
    /// Creates an empty [`RecordBuilder`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a named field converted via [`ToApxValue`].
    pub fn field<T: ToApxValue>(mut self, name: impl Into<String>, value: T) -> Self {
        self.fields.insert(name.into(), value.to_apx_value());
        self
    }

    /// Inserts a named raw byte-blob field (`Value::Bytes`).
    pub fn bytes(mut self, name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.fields.insert(name.into(), Value::Bytes(bytes.into()));
        self
    }

    /// Consumes this builder and returns the completed [`Value::Record`].
    pub fn build(self) -> Value {
        Value::Record(self.fields)
    }
}

/// Typed field extractor over a [`Value::Record`] for implementing [`FromApxValue`].
#[derive(Debug, Clone, Copy)]
pub struct RecordReader<'a> {
    fields: &'a BTreeMap<String, Value>,
}

impl<'a> RecordReader<'a> {
    /// Wraps `value` if it is a [`Value::Record`], returning `ValueType` otherwise.
    pub fn new(value: &'a Value) -> Result<Self> {
        let fields = value.as_record().ok_or_else(|| ApxError::ValueType {
            expected: "record",
            actual: value.type_name(),
        })?;
        Ok(Self { fields })
    }

    /// Reads and converts a required field via [`FromApxValue`].
    pub fn field<T: FromApxValue>(&self, name: &str) -> Result<T> {
        let raw = self.fields.get(name).ok_or_else(|| {
            ApxError::protocol(
                crate::error::ErrorCode::NotFound,
                format!("missing record field '{name}'"),
            )
        })?;
        T::from_apx_value(raw)
    }

    /// Reads a required raw byte-blob field (`Value::Bytes`).
    pub fn bytes(&self, name: &str) -> Result<Vec<u8>> {
        self.field::<RawBytes>(name).map(|b| b.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn value_size_stays_compact() {
        assert_eq!(std::mem::size_of::<Value>(), 32);
    }

    #[test]
    fn cross_sign_integer_equality() {
        assert_eq!(Value::Int(0), Value::UInt(0));
        assert_eq!(Value::Int(42), Value::UInt(42));
        assert_eq!(Value::UInt(i64::MAX as u64), Value::Int(i64::MAX));
        assert_ne!(Value::Int(-1), Value::UInt(0));
        assert_ne!(Value::Int(-1), Value::UInt(u64::MAX));
        assert_ne!(Value::UInt(u64::MAX), Value::Int(i64::MAX));
        assert_ne!(Value::Bool(true), Value::Int(1));
        assert_ne!(Value::Bool(false), Value::UInt(0));
    }

    #[test]
    fn integer_conversions_and_bounds() {
        let max_u64 = Value::from(u64::MAX);
        assert_eq!(max_u64.to_u64(), Ok(u64::MAX));
        assert_eq!(max_u64.as_i64(), None);
        assert_eq!(
            max_u64.to_i64().unwrap_err().error_code(),
            Some(ErrorCode::ValueRange)
        );

        let min_i64 = Value::from(i64::MIN);
        assert_eq!(min_i64.to_i64(), Ok(i64::MIN));
        assert_eq!(min_i64.as_u64(), None);
        assert_eq!(
            min_i64.to_u64().unwrap_err().error_code(),
            Some(ErrorCode::ValueRange)
        );

        let v = Value::from(255i32);
        assert_eq!(u8::try_from(&v), Ok(255));
        assert_eq!(
            i8::try_from(&v).unwrap_err().error_code(),
            Some(ErrorCode::ValueRange)
        );

        let text = Value::from("hello");
        assert_eq!(
            u16::try_from(&text).unwrap_err().error_code(),
            Some(ErrorCode::ValueType)
        );
    }

    #[test]
    fn composite_record_array_bytes_and_strings() {
        let rec = Value::record([
            ("id", Value::from(7u16)),
            ("label", Value::from("Malmö")),
            ("payload", Value::from([0xDE, 0xAD, 0xBE, 0xEF])),
            ("samples", Value::array([1u8, 2u8, 3u8])),
        ]);

        assert_eq!(rec.get_field("id").and_then(Value::as_u16), Some(7));
        assert_eq!(
            rec.get_field("label").and_then(Value::as_str),
            Some("Malmö")
        );
        assert_eq!(
            rec.get_field("payload").and_then(Value::as_bytes),
            Some([0xDE, 0xAD, 0xBE, 0xEF].as_slice())
        );
        assert_eq!(
            rec.get_field("samples").and_then(Value::as_array),
            Some([Value::from(1), Value::from(2), Value::from(3)].as_slice())
        );
        assert_eq!(rec.get_field("missing"), None);

        let s: String = Value::from("ok").try_into().unwrap();
        assert_eq!(s, "ok");

        let b: Vec<u8> = Value::from(&[1u8, 2u8][..]).try_into().unwrap();
        assert_eq!(b, vec![1, 2]);

        assert!(Value::default().is_none());
    }

    #[test]
    fn display_formatting() {
        assert_eq!(Value::None.to_string(), "none");
        assert_eq!(Value::from(true).to_string(), "true");
        assert_eq!(Value::from(-12i8).to_string(), "-12");
        assert_eq!(Value::from([0x0A, 0xFF]).to_string(), r#"b"\x0A\xFF""#);
        assert_eq!(Value::array([1u8, 2u8]).to_string(), "[1, 2]");
        assert_eq!(
            Value::record([("a", 1u8), ("b", 2u8)]).to_string(),
            r#"{"a": 1, "b": 2}"#
        );
    }
}
