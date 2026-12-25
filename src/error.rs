//! Error types and normative APX wire error codes.

use std::fmt;
use std::io;

/// Convenience result alias for fallible APX operations.
pub type Result<T> = std::result::Result<T, ApxError>;

/// Normative APX error codes matching `c-apx` (`apx_error_t`) and
/// [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ErrorCode {
    InvalidArgument = 1,
    Memory = 2,
    Parse = 3,
    DataSignature = 4,
    PortSignature = 5,
    Internal = 6,
    Length = 7,
    ElementType = 8,
    Unsupported = 10,
    NotImplemented = 11,
    NotFound = 12,
    UnmatchedBrace = 13,
    UnmatchedBracket = 14,
    UnmatchedString = 15,
    InvalidTypeRef = 16,
    ExpectedBracket = 17,
    InvalidAttribute = 18,
    TooManyNodes = 19,
    NodeMissing = 20,
    NodeAlreadyExists = 21,
    TypeAlreadyExists = 22,
    PortAlreadyExists = 23,
    FileAlreadyExists = 24,
    MissingBuffer = 25,
    MissingFile = 26,
    NameMissing = 27,
    NameTooLong = 28,
    ThreadCreate = 29,
    ThreadJoin = 30,
    ThreadJoinTimeout = 31,
    FileTooLarge = 32,
    MsgTooLarge = 33,
    Connection = 34,
    Transmit = 35,
    NullPointer = 36,
    BufferBoundary = 37,
    BufferFull = 38,
    QueueFull = 39,
    DataNotProcessed = 40,
    Pack = 41,
    Unpack = 42,
    Read = 43,
    InvalidMsg = 44,
    UnexpectedData = 45,
    InvalidProgram = 46,
    InvalidState = 47,
    InvalidInstruction = 48,
    FileNotFound = 49,
    MissingKey = 50,
    InvalidOpenHandler = 51,
    InvalidWriteHandler = 52,
    InvalidWrite = 53,
    InvalidFile = 54,
    InitValue = 55,
    InvalidAddress = 56,
    FileNotOpen = 57,
    Busy = 58,
    DataNotComplete = 59,
    NotConnected = 60,
    InvalidName = 61,
    InvalidPortHandle = 62,
    StrayCharactersAfterParse = 63,
    EmptyRecord = 64,
    InvalidHeader = 65,
    UnexpectedEnd = 66,
    ValueType = 67,
    ValueRange = 68,
    ValueConversion = 69,
    ValueLength = 70,
    NumberTooLarge = 71,
    Version = 72,
    TooManyPorts = 73,
    FileCreate = 74,
    TooManyReferences = 75,
    Index = 76,
    Semaphore = 77,
    NotADirectory = 78,
    SignatureMissing = 79,
    SignatureVerification = 80,
    Timeout = 81,
    AmbiguousNode = 82,
    FileWrite = 83,
    Compression = 84,
    Decompression = 85,
    Checksum = 86,
    FileNotComplete = 87,
}

impl ErrorCode {
    /// Returns the numeric wire error code (`u32`) used in `RMF_CMD_NACK`.
    pub const fn as_wire_code(self) -> u32 {
        self as u32
    }

    /// Converts a numeric wire error code into an [`ErrorCode`], returning
    /// `None` for `0` (`APX_NO_ERROR`) or unrecognized values.
    pub const fn from_wire_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::InvalidArgument),
            2 => Some(Self::Memory),
            3 => Some(Self::Parse),
            4 => Some(Self::DataSignature),
            5 => Some(Self::PortSignature),
            6 => Some(Self::Internal),
            7 => Some(Self::Length),
            8 => Some(Self::ElementType),
            10 => Some(Self::Unsupported),
            11 => Some(Self::NotImplemented),
            12 => Some(Self::NotFound),
            13 => Some(Self::UnmatchedBrace),
            14 => Some(Self::UnmatchedBracket),
            15 => Some(Self::UnmatchedString),
            16 => Some(Self::InvalidTypeRef),
            17 => Some(Self::ExpectedBracket),
            18 => Some(Self::InvalidAttribute),
            19 => Some(Self::TooManyNodes),
            20 => Some(Self::NodeMissing),
            21 => Some(Self::NodeAlreadyExists),
            22 => Some(Self::TypeAlreadyExists),
            23 => Some(Self::PortAlreadyExists),
            24 => Some(Self::FileAlreadyExists),
            25 => Some(Self::MissingBuffer),
            26 => Some(Self::MissingFile),
            27 => Some(Self::NameMissing),
            28 => Some(Self::NameTooLong),
            29 => Some(Self::ThreadCreate),
            30 => Some(Self::ThreadJoin),
            31 => Some(Self::ThreadJoinTimeout),
            32 => Some(Self::FileTooLarge),
            33 => Some(Self::MsgTooLarge),
            34 => Some(Self::Connection),
            35 => Some(Self::Transmit),
            36 => Some(Self::NullPointer),
            37 => Some(Self::BufferBoundary),
            38 => Some(Self::BufferFull),
            39 => Some(Self::QueueFull),
            40 => Some(Self::DataNotProcessed),
            41 => Some(Self::Pack),
            42 => Some(Self::Unpack),
            43 => Some(Self::Read),
            44 => Some(Self::InvalidMsg),
            45 => Some(Self::UnexpectedData),
            46 => Some(Self::InvalidProgram),
            47 => Some(Self::InvalidState),
            48 => Some(Self::InvalidInstruction),
            49 => Some(Self::FileNotFound),
            50 => Some(Self::MissingKey),
            51 => Some(Self::InvalidOpenHandler),
            52 => Some(Self::InvalidWriteHandler),
            53 => Some(Self::InvalidWrite),
            54 => Some(Self::InvalidFile),
            55 => Some(Self::InitValue),
            56 => Some(Self::InvalidAddress),
            57 => Some(Self::FileNotOpen),
            58 => Some(Self::Busy),
            59 => Some(Self::DataNotComplete),
            60 => Some(Self::NotConnected),
            61 => Some(Self::InvalidName),
            62 => Some(Self::InvalidPortHandle),
            63 => Some(Self::StrayCharactersAfterParse),
            64 => Some(Self::EmptyRecord),
            65 => Some(Self::InvalidHeader),
            66 => Some(Self::UnexpectedEnd),
            67 => Some(Self::ValueType),
            68 => Some(Self::ValueRange),
            69 => Some(Self::ValueConversion),
            70 => Some(Self::ValueLength),
            71 => Some(Self::NumberTooLarge),
            72 => Some(Self::Version),
            73 => Some(Self::TooManyPorts),
            74 => Some(Self::FileCreate),
            75 => Some(Self::TooManyReferences),
            76 => Some(Self::Index),
            77 => Some(Self::Semaphore),
            78 => Some(Self::NotADirectory),
            79 => Some(Self::SignatureMissing),
            80 => Some(Self::SignatureVerification),
            81 => Some(Self::Timeout),
            82 => Some(Self::AmbiguousNode),
            83 => Some(Self::FileWrite),
            84 => Some(Self::Compression),
            85 => Some(Self::Decompression),
            86 => Some(Self::Checksum),
            87 => Some(Self::FileNotComplete),
            _ => None,
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?} ({})", self.as_wire_code())
    }
}

/// Primary error type returned by fallible `apx` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApxError {
    /// Syntax or semantic error while parsing an APX IDL document, signature, or attribute.
    Parse {
        code: ErrorCode,
        message: String,
        line: Option<usize>,
        column: Option<usize>,
    },
    /// Unsupported APX IDL or VM version.
    Version { found: String, expected: String },
    /// Variant value had an incompatible runtime type.
    ValueType {
        expected: &'static str,
        actual: &'static str,
    },
    /// Numeric value fell outside its primitive or declared `(lower, upper)` range.
    ValueRange { message: String },
    /// String, byte slice, or array length violated declared bounds.
    ValueLength { expected: usize, actual: usize },
    /// Value could not be encoded or decoded (e.g. non-Latin-1 char or invalid UTF-8).
    ValueConversion { message: String },
    /// Read or write attempted to cross a byte buffer boundary.
    BufferBoundary { needed: usize, remaining: usize },
    /// RemoteFile, VM, or runtime protocol error with an APX [`ErrorCode`].
    Protocol { code: ErrorCode, message: String },
    /// Structured `RMF_CMD_NACK` received from the remote peer.
    Nack { code: u32, node_name: String },
    /// Bare APX error code without extra payload.
    Code(ErrorCode),
    /// Underlying operating-system I/O error.
    Io {
        kind: io::ErrorKind,
        message: String,
    },
}

impl ApxError {
    /// Constructs a [`ApxError::Parse`] error without line/column information.
    pub fn parse(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Parse {
            code,
            message: message.into(),
            line: None,
            column: None,
        }
    }

    /// Constructs a [`ApxError::Parse`] error with 1-based line and optional column numbers.
    pub fn parse_at(
        code: ErrorCode,
        message: impl Into<String>,
        line: usize,
        column: Option<usize>,
    ) -> Self {
        Self::Parse {
            code,
            message: message.into(),
            line: Some(line),
            column,
        }
    }

    /// Constructs a [`ApxError::ValueRange`] error.
    pub fn value_range(message: impl Into<String>) -> Self {
        Self::ValueRange {
            message: message.into(),
        }
    }

    /// Constructs a [`ApxError::ValueConversion`] error.
    pub fn value_conversion(message: impl Into<String>) -> Self {
        Self::ValueConversion {
            message: message.into(),
        }
    }

    /// Constructs a [`ApxError::Protocol`] error.
    pub fn protocol(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Protocol {
            code,
            message: message.into(),
        }
    }

    /// Returns the associated [`ErrorCode`], if the wire code is a known APX code.
    pub const fn error_code(&self) -> Option<ErrorCode> {
        match self {
            Self::Parse { code, .. } | Self::Protocol { code, .. } | Self::Code(code) => {
                Some(*code)
            }
            Self::Version { .. } => Some(ErrorCode::Version),
            Self::ValueType { .. } => Some(ErrorCode::ValueType),
            Self::ValueRange { .. } => Some(ErrorCode::ValueRange),
            Self::ValueLength { .. } => Some(ErrorCode::ValueLength),
            Self::ValueConversion { .. } => Some(ErrorCode::ValueConversion),
            Self::BufferBoundary { .. } => Some(ErrorCode::BufferBoundary),
            Self::Nack { code, .. } => ErrorCode::from_wire_code(*code),
            Self::Io { .. } => Some(ErrorCode::Connection),
        }
    }

    /// Returns the numeric APX wire error code (`u32`).
    pub const fn wire_code(&self) -> u32 {
        match self {
            Self::Nack { code, .. } => *code,
            _ => match self.error_code() {
                Some(code) => code.as_wire_code(),
                None => ErrorCode::Internal.as_wire_code(),
            },
        }
    }
}

impl From<ErrorCode> for ApxError {
    fn from(code: ErrorCode) -> Self {
        Self::Code(code)
    }
}

impl From<io::Error> for ApxError {
    fn from(err: io::Error) -> Self {
        Self::Io {
            kind: err.kind(),
            message: err.to_string(),
        }
    }
}

impl fmt::Display for ApxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse {
                code,
                message,
                line,
                column,
            } => match (line, column) {
                (Some(l), Some(c)) => write!(f, "parse error at {l}:{c} ({code}): {message}"),
                (Some(l), None) => write!(f, "parse error at line {l} ({code}): {message}"),
                _ => write!(f, "parse error ({code}): {message}"),
            },
            Self::Version { found, expected } => {
                write!(f, "unsupported version '{found}' (expected '{expected}')")
            }
            Self::ValueType { expected, actual } => {
                write!(f, "value type error: expected {expected}, got {actual}")
            }
            Self::ValueRange { message } => write!(f, "value range error: {message}"),
            Self::ValueLength { expected, actual } => {
                write!(f, "value length error: expected {expected}, got {actual}")
            }
            Self::ValueConversion { message } => write!(f, "value conversion error: {message}"),
            Self::BufferBoundary { needed, remaining } => {
                write!(
                    f,
                    "buffer boundary error: needed {needed} bytes, only {remaining} remaining"
                )
            }
            Self::Protocol { code, message } => write!(f, "protocol error ({code}): {message}"),
            Self::Nack { code, node_name } => {
                if node_name.is_empty() {
                    write!(f, "remote NACK (code {code})")
                } else {
                    write!(f, "remote NACK for node '{node_name}' (code {code})")
                }
            }
            Self::Code(code) => write!(f, "APX error: {code}"),
            Self::Io { kind, message } => write!(f, "I/O error ({kind:?}): {message}"),
        }
    }
}

impl std::error::Error for ApxError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_code_round_trip_for_normative_codes() {
        let codes = [
            (1, ErrorCode::InvalidArgument),
            (3, ErrorCode::Parse),
            (10, ErrorCode::Unsupported),
            (21, ErrorCode::NodeAlreadyExists),
            (24, ErrorCode::FileAlreadyExists),
            (32, ErrorCode::FileTooLarge),
            (37, ErrorCode::BufferBoundary),
            (44, ErrorCode::InvalidMsg),
            (49, ErrorCode::FileNotFound),
            (61, ErrorCode::InvalidName),
            (64, ErrorCode::EmptyRecord),
            (65, ErrorCode::InvalidHeader),
            (67, ErrorCode::ValueType),
            (68, ErrorCode::ValueRange),
            (69, ErrorCode::ValueConversion),
            (70, ErrorCode::ValueLength),
            (72, ErrorCode::Version),
            (79, ErrorCode::SignatureMissing),
            (80, ErrorCode::SignatureVerification),
            (84, ErrorCode::Compression),
            (85, ErrorCode::Decompression),
            (86, ErrorCode::Checksum),
            (87, ErrorCode::FileNotComplete),
        ];

        for (raw, expected) in codes {
            assert_eq!(expected.as_wire_code(), raw);
            assert_eq!(ErrorCode::from_wire_code(raw), Some(expected));
        }

        assert_eq!(ErrorCode::from_wire_code(0), None);
        assert_eq!(ErrorCode::from_wire_code(9), None);
        assert_eq!(ErrorCode::from_wire_code(999), None);
    }

    #[test]
    fn apx_error_maps_to_wire_codes_and_displays() {
        let parse_err = ApxError::parse_at(ErrorCode::InvalidName, "bad node name", 2, Some(5));
        assert_eq!(parse_err.wire_code(), 61);
        assert_eq!(parse_err.error_code(), Some(ErrorCode::InvalidName));
        assert!(parse_err.to_string().contains("2:5"));

        let nack_unknown = ApxError::Nack {
            code: 999,
            node_name: "Demo".to_string(),
        };
        assert_eq!(nack_unknown.wire_code(), 999);
        assert_eq!(nack_unknown.error_code(), None);
        assert!(nack_unknown.to_string().contains("Demo"));

        let io_err: ApxError = io::Error::new(io::ErrorKind::TimedOut, "timed out").into();
        assert_eq!(io_err.wire_code(), ErrorCode::Connection.as_wire_code());
    }
}
