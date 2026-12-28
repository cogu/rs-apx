//! Rust client implementation of APX (AUTOSAR Port eXchange).
//!
//! Targets [APX IDL v1.3](https://apx.readthedocs.io/en/latest/specifications/idl/apx_idl_13.html),
//! [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html),
//! [NumHeader](https://apx.readthedocs.io/en/latest/specifications/protocols/numheader.html), and
//! [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).

#![forbid(unsafe_code)]

pub mod client;
pub mod error;
pub mod model;
pub mod monitor;
pub mod numheader;
pub mod parser;
pub mod remotefile;
pub mod runtime;
pub mod sha256;
pub mod transport;
pub mod value;
pub mod vm;
pub mod writer;

pub use client::{Client, ClientHandle};
pub use error::{ApxError, ErrorCode, Result};
pub use model::{
    Computation, DataElement, DataSignature, DataType, Limits, Node, NodeBuilder, Port,
    PortAttributes, RationalScaling, TypeAttributes, TypeRef, ValueTable,
};
pub use numheader::NumHeaderFormat;
pub use parser::{AttributeParser, NodeParser, SignatureParser};
pub use transport::ReconnectConfig;
pub use value::{FromApxValue, RawBytes, RecordBuilder, RecordReader, ToApxValue, Value};
pub use writer::Writer;

/// Direction of an APX port on a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PortType {
    /// Input port receiving data into the node (`R"..."`).
    Require,
    /// Output port publishing data from the node (`P"..."`).
    Provide,
}

/// Integer width used for dynamic array and queue length prefixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SizeType {
    /// 1-byte unsigned length (`0..=255`).
    UInt8,
    /// 2-byte little-endian unsigned length (`0..=65_535`).
    UInt16,
    /// 4-byte little-endian unsigned length (`0..=4_294_967_295`).
    UInt32,
}

impl SizeType {
    /// Returns the encoded length-prefix size in bytes.
    pub const fn byte_size(self) -> usize {
        match self {
            Self::UInt8 => 1,
            Self::UInt16 => 2,
            Self::UInt32 => 4,
        }
    }

    /// Selects the smallest [`SizeType`] capable of encoding `max_len`.
    pub const fn from_max_len(max_len: u32) -> Self {
        if max_len <= u8::MAX as u32 {
            Self::UInt8
        } else if max_len <= u16::MAX as u32 {
            Self::UInt16
        } else {
            Self::UInt32
        }
    }
}

/// APX IDL and VM element type code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypeCode {
    None,
    UInt8,
    UInt16,
    UInt32,
    UInt64,
    Int8,
    Int16,
    Int32,
    Int64,
    Char,
    Char8,
    /// Reserved for APX IDL v1.4 (`u`, UTF-16).
    Char16,
    /// Reserved for APX IDL v1.4 (`U`, UTF-32).
    Char32,
    Bool,
    Byte,
    Record,
    TypeRefId,
    TypeRefName,
    TypeRefResolved,
}

impl TypeCode {
    /// Returns the wire size in bytes of a single primitive element, or `None`
    /// for composite/reference/none type codes.
    pub const fn byte_size(self) -> Option<usize> {
        match self {
            Self::UInt8 | Self::Int8 | Self::Char | Self::Char8 | Self::Bool | Self::Byte => {
                Some(1)
            }
            Self::UInt16 | Self::Int16 | Self::Char16 => Some(2),
            Self::UInt32 | Self::Int32 | Self::Char32 => Some(4),
            Self::UInt64 | Self::Int64 => Some(8),
            Self::None
            | Self::Record
            | Self::TypeRefId
            | Self::TypeRefName
            | Self::TypeRefResolved => None,
        }
    }

    /// Returns `true` if this type code is a primitive (non-record, non-reference) type.
    pub const fn is_scalar(self) -> bool {
        self.byte_size().is_some()
    }

    /// Returns `true` if this type code is a signed or unsigned integer (`c/s/l/q/C/S/L/Q`).
    pub const fn is_integer(self) -> bool {
        self.is_signed_integer() || self.is_unsigned_integer()
    }

    /// Returns `true` if this type code is a signed integer (`c`, `s`, `l`, `q`).
    pub const fn is_signed_integer(self) -> bool {
        matches!(self, Self::Int8 | Self::Int16 | Self::Int32 | Self::Int64)
    }

    /// Returns `true` if this type code is an unsigned integer (`C`, `S`, `L`, `Q`).
    pub const fn is_unsigned_integer(self) -> bool {
        matches!(
            self,
            Self::UInt8 | Self::UInt16 | Self::UInt32 | Self::UInt64
        )
    }

    /// Returns `true` if this type code is a character/string type (`a`, `A`, `u`, `U`).
    pub const fn is_string(self) -> bool {
        matches!(self, Self::Char | Self::Char8 | Self::Char16 | Self::Char32)
    }

    /// Returns `true` if this type code represents a type reference (`T[...]`).
    pub const fn is_type_ref(self) -> bool {
        matches!(
            self,
            Self::TypeRefId | Self::TypeRefName | Self::TypeRefResolved
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_type_selection_and_widths() {
        assert_eq!(SizeType::from_max_len(0), SizeType::UInt8);
        assert_eq!(SizeType::from_max_len(255), SizeType::UInt8);
        assert_eq!(SizeType::from_max_len(256), SizeType::UInt16);
        assert_eq!(SizeType::from_max_len(65_535), SizeType::UInt16);
        assert_eq!(SizeType::from_max_len(65_536), SizeType::UInt32);

        assert_eq!(SizeType::UInt8.byte_size(), 1);
        assert_eq!(SizeType::UInt16.byte_size(), 2);
        assert_eq!(SizeType::UInt32.byte_size(), 4);
    }

    #[test]
    fn type_code_properties() {
        assert_eq!(TypeCode::UInt8.byte_size(), Some(1));
        assert_eq!(TypeCode::Int16.byte_size(), Some(2));
        assert_eq!(TypeCode::UInt32.byte_size(), Some(4));
        assert_eq!(TypeCode::Int64.byte_size(), Some(8));
        assert_eq!(TypeCode::Char.byte_size(), Some(1));
        assert_eq!(TypeCode::Char8.byte_size(), Some(1));
        assert_eq!(TypeCode::Char16.byte_size(), Some(2));
        assert_eq!(TypeCode::Char32.byte_size(), Some(4));
        assert_eq!(TypeCode::Bool.byte_size(), Some(1));
        assert_eq!(TypeCode::Byte.byte_size(), Some(1));
        assert_eq!(TypeCode::Record.byte_size(), None);
        assert_eq!(TypeCode::TypeRefName.byte_size(), None);

        assert!(TypeCode::Int32.is_signed_integer());
        assert!(TypeCode::UInt64.is_unsigned_integer());
        assert!(TypeCode::Char8.is_string());
        assert!(TypeCode::TypeRefId.is_type_ref());
        assert!(!TypeCode::Record.is_scalar());
    }
}
