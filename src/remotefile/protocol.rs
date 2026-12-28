//! RemoteFile v1.1 (`RMFP/1.1`) wire constants, headers, and control command codecs.
//!
//! Conforms to [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).

use crate::error::{ApxError, ErrorCode, Result};
use crate::numheader::NumHeaderFormat;

/// Maximum address using the 2-byte low [`AddressHeader`] form.
pub const LOW_ADDR_MAX: u32 = 0x3FFF;
/// Minimum address using the 4-byte high [`AddressHeader`] form.
pub const HIGH_ADDR_MIN: u32 = 0x4000;
/// Maximum address in the 1 GB RemoteFile virtual address space.
pub const HIGH_ADDR_MAX: u32 = 0x3FFF_FFFF;

/// Start address of the 1 KB Control Area (`0x3FFFFC00..=0x3FFFFFFF`).
pub const CMD_AREA_START_ADDRESS: u32 = 0x3FFF_FC00;
/// Size of the Control Area in bytes.
pub const CMD_AREA_SIZE: usize = 1024;
/// Default start address for `.cout`/`.cin` port connection count files.
pub const PORT_COUNT_AREA_START_ADDRESS: u32 = 0x0800_0000;
/// Sentinel indicating an unassigned virtual address.
pub const INVALID_ADDRESS: u32 = 0x7FFF_FFFF;

/// Protocol greeting identifier for RemoteFile v1.1.
pub const RMFP_1_1_IDENTIFIER: &str = "RMFP/1.1";
/// Maximum greeting length (fits in 1-byte short NumHeader).
pub const GREETING_MAX_LEN: usize = 127;

/// SHA-256 digest size in bytes.
pub const SHA256_SIZE: usize = 32;

const HIGH_ADDR_BIT_U8: u8 = 0x80;
const MORE_BIT_U8: u8 = 0x40;
const MORE_BIT_LOW_ADDR: u16 = 0x4000;
const HIGH_ADDR_BIT_U32: u32 = 0x8000_0000;
const MORE_BIT_HIGH_ADDR: u32 = 0x4000_0000;

const CMD_TYPE_SIZE: usize = 4;
const FILE_INFO_HEADER_SIZE: usize = 48;
const FILE_INFO_MAX_NAME_LEN: usize = CMD_AREA_SIZE - FILE_INFO_HEADER_SIZE - 1;
const NACK_HEADER_SIZE: usize = 8;
const NACK_MAX_NAME_LEN: usize = CMD_AREA_SIZE - NACK_HEADER_SIZE - 1;

/// RemoteFile v1.1 greeting handshake message (`RMFP/1.1\n...\n\n`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Greeting {
    pub message_size: NumHeaderFormat,
}

impl Greeting {
    /// Creates a standard `RMFP/1.1` greeting.
    pub const fn new(message_size: NumHeaderFormat) -> Self {
        Self { message_size }
    }

    /// Serializes this greeting into `RMFP/1.1` ASCII wire bytes (without NumHeader prefix).
    pub fn encode(&self) -> Result<Vec<u8>> {
        let text = format!(
            "{RMFP_1_1_IDENTIFIER}\nMessage-Size: {}\n\n",
            self.message_size.bit_width()
        );
        let raw = text.into_bytes();
        if raw.len() > GREETING_MAX_LEN {
            return Err(ApxError::protocol(
                ErrorCode::InvalidHeader,
                format!("greeting length {} exceeds {GREETING_MAX_LEN}", raw.len()),
            ));
        }
        Ok(raw)
    }

    /// Parses an `RMFP/1.1` greeting from raw ASCII wire bytes.
    pub fn decode(data: &[u8]) -> Result<Self> {
        if data.is_empty() || data.len() > GREETING_MAX_LEN {
            return Err(ApxError::protocol(
                ErrorCode::InvalidHeader,
                format!("invalid greeting length {}", data.len()),
            ));
        }
        if data.contains(&b'\r') || data.contains(&0) {
            return Err(ApxError::protocol(
                ErrorCode::InvalidHeader,
                "greeting must use UNIX '\\n' line endings without NUL bytes",
            ));
        }
        if !data.ends_with(b"\n\n") {
            return Err(ApxError::protocol(
                ErrorCode::InvalidHeader,
                "greeting must end with '\\n\\n'",
            ));
        }
        let text = std::str::from_utf8(data).map_err(|_| {
            ApxError::protocol(ErrorCode::InvalidHeader, "greeting must be valid ASCII")
        })?;
        if !text.is_ascii() {
            return Err(ApxError::protocol(
                ErrorCode::InvalidHeader,
                "greeting must be valid ASCII",
            ));
        }

        let body = &text[..text.len() - 2];
        let mut lines = body.split('\n');
        let first = lines.next().unwrap_or("");
        if first != RMFP_1_1_IDENTIFIER {
            return Err(ApxError::Version {
                found: first.to_owned(),
                expected: RMFP_1_1_IDENTIFIER.to_owned(),
            });
        }

        let mut message_size = NumHeaderFormat::Bits32;

        for line in lines {
            if line.is_empty() {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidHeader,
                    "unexpected empty line inside greeting header",
                ));
            }
            let (raw_key, raw_val) = line.split_once(':').ok_or_else(|| {
                ApxError::protocol(
                    ErrorCode::InvalidHeader,
                    format!("malformed greeting line '{line}'"),
                )
            })?;
            let key = raw_key.trim();
            let val = raw_val.trim();
            match key {
                "Message-Size" | "NumHeader-Format" => {
                    message_size = match val {
                        "16" => NumHeaderFormat::Bits16,
                        "32" => NumHeaderFormat::Bits32,
                        _ => {
                            return Err(ApxError::protocol(
                                ErrorCode::InvalidHeader,
                                format!("invalid {key} value '{val}'"),
                            ));
                        }
                    };
                }
                other => {
                    return Err(ApxError::protocol(
                        ErrorCode::InvalidHeader,
                        format!("unknown greeting attribute '{other}'"),
                    ));
                }
            }
        }

        Ok(Self { message_size })
    }
}

/// RemoteFile binary message address header (2-byte low or 4-byte high big-endian form).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressHeader {
    pub address: u32,
    pub more_bit: bool,
}

impl AddressHeader {
    /// Creates and validates an [`AddressHeader`].
    pub fn new(address: u32, more_bit: bool) -> Result<Self> {
        if address > HIGH_ADDR_MAX {
            return Err(ApxError::protocol(
                ErrorCode::InvalidAddress,
                format!("address 0x{address:X} exceeds 0x{HIGH_ADDR_MAX:X}"),
            ));
        }
        Ok(Self { address, more_bit })
    }

    /// Returns `true` if this address uses the 4-byte high form (`>= 0x4000`).
    pub const fn is_high(self) -> bool {
        self.address >= HIGH_ADDR_MIN
    }

    /// Returns the encoded wire size in bytes (`2` or `4`).
    pub const fn encoded_size(self) -> usize {
        if self.is_high() { 4 } else { 2 }
    }

    /// Encodes this header in big-endian wire order.
    pub fn encode(self) -> Result<Vec<u8>> {
        if self.address > HIGH_ADDR_MAX {
            return Err(ApxError::protocol(
                ErrorCode::InvalidAddress,
                format!("address 0x{:X} out of range", self.address),
            ));
        }
        if self.address < HIGH_ADDR_MIN {
            let mut raw = self.address as u16;
            if self.more_bit {
                raw |= MORE_BIT_LOW_ADDR;
            }
            Ok(raw.to_be_bytes().to_vec())
        } else {
            let mut raw = HIGH_ADDR_BIT_U32 | self.address;
            if self.more_bit {
                raw |= MORE_BIT_HIGH_ADDR;
            }
            Ok(raw.to_be_bytes().to_vec())
        }
    }

    /// Decodes an [`AddressHeader`] from the start of `data`, returning `(bytes_consumed, header)`.
    pub fn decode(data: &[u8]) -> Result<(usize, Self)> {
        let first = *data
            .first()
            .ok_or_else(|| ApxError::protocol(ErrorCode::InvalidMsg, "empty AddressHeader"))?;
        let more_bit = (first & MORE_BIT_U8) != 0;
        if (first & HIGH_ADDR_BIT_U8) != 0 {
            if data.len() < 4 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    "truncated 4-byte high AddressHeader",
                ));
            }
            let raw = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            let address = raw & HIGH_ADDR_MAX;
            Ok((4, Self { address, more_bit }))
        } else {
            if data.len() < 2 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    "truncated 2-byte low AddressHeader",
                ));
            }
            let raw = u16::from_be_bytes([data[0], data[1]]);
            let address = u32::from(raw) & LOW_ADDR_MAX;
            Ok((2, Self { address, more_bit }))
        }
    }
}

/// RemoteFile virtual file type descriptor (`FileType`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum FileType {
    #[default]
    Fixed = 0,
    Dynamic8 = 1,
    Dynamic16 = 2,
    Dynamic32 = 3,
    Device = 4,
    Stream = 5,
}

impl FileType {
    const fn from_u16(val: u16) -> Option<Self> {
        match val {
            0 => Some(Self::Fixed),
            1 => Some(Self::Dynamic8),
            2 => Some(Self::Dynamic16),
            3 => Some(Self::Dynamic32),
            4 => Some(Self::Device),
            5 => Some(Self::Stream),
            _ => None,
        }
    }
}

/// RemoteFile v1.1 digest algorithm identifier (`DigestType`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum DigestType {
    #[default]
    None = 0,
    Sha256 = 2,
}

impl DigestType {
    const fn from_u16(val: u16) -> Option<Self> {
        match val {
            0 => Some(Self::None),
            2 => Some(Self::Sha256),
            _ => None,
        }
    }
}

/// RemoteFile v1.1 control command identifiers (`CmdType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum CmdType {
    Ack = 0,
    Nack = 1,
    PublishFile = 3,
    RevokeFile = 4,
    HeartbeatRequest = 5,
    HeartbeatResponse = 6,
    PingRequest = 7,
    PingResponse = 8,
    OpenFile = 10,
    CloseFile = 11,
    AcceptHeader = 20,
    StreamOpen = 24,
    StreamOpenResponse = 25,
    StreamWindowUpdate = 26,
    StreamAbort = 27,
}

impl CmdType {
    const fn from_u32(val: u32) -> Option<Self> {
        match val {
            0 => Some(Self::Ack),
            1 => Some(Self::Nack),
            3 => Some(Self::PublishFile),
            4 => Some(Self::RevokeFile),
            5 => Some(Self::HeartbeatRequest),
            6 => Some(Self::HeartbeatResponse),
            7 => Some(Self::PingRequest),
            8 => Some(Self::PingResponse),
            10 => Some(Self::OpenFile),
            11 => Some(Self::CloseFile),
            20 => Some(Self::AcceptHeader),
            24 => Some(Self::StreamOpen),
            25 => Some(Self::StreamOpenResponse),
            26 => Some(Self::StreamWindowUpdate),
            27 => Some(Self::StreamAbort),
            _ => None,
        }
    }
}

/// Metadata describing a published RemoteFile virtual file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub name: String,
    pub size: u32,
    pub address: u32,
    pub file_type: FileType,
    pub digest_type: DigestType,
    pub digest_data: [u8; SHA256_SIZE],
}

impl FileInfo {
    /// Creates a new fixed, unhashed [`FileInfo`] with an unassigned address
    /// (to be auto-allocated by [`crate::remotefile::FileMap`]).
    pub fn new(name: impl Into<String>, size: u32) -> Result<Self> {
        let info = Self {
            name: name.into(),
            size,
            address: INVALID_ADDRESS,
            file_type: FileType::Fixed,
            digest_type: DigestType::None,
            digest_data: [0u8; SHA256_SIZE],
        };
        info.validate()?;
        Ok(info)
    }

    /// Sets an explicit start address and validates bounds.
    pub fn with_address(mut self, address: u32) -> Result<Self> {
        self.address = address;
        self.validate()?;
        Ok(self)
    }

    /// Sets the [`FileType`].
    pub const fn with_file_type(mut self, file_type: FileType) -> Self {
        self.file_type = file_type;
        self
    }

    /// Computes and attaches a SHA-256 digest (`DigestType::Sha256`) over `data`.
    pub fn with_sha256(mut self, data: &[u8]) -> Self {
        self.digest_type = DigestType::Sha256;
        self.digest_data = crate::sha256::sha256(data);
        self
    }

    /// Attaches a precomputed 32-byte SHA-256 digest (`DigestType::Sha256`).
    pub const fn with_sha256_digest(mut self, digest: [u8; SHA256_SIZE]) -> Self {
        self.digest_type = DigestType::Sha256;
        self.digest_data = digest;
        self
    }

    /// Validates file name, size, and address bounds against the Control Area.
    pub fn validate(&self) -> Result<()> {
        validate_ascii_name(&self.name, FILE_INFO_MAX_NAME_LEN, false)?;
        if self.size > CMD_AREA_START_ADDRESS {
            return Err(ApxError::protocol(
                ErrorCode::FileTooLarge,
                format!("file size {} exceeds addressable space", self.size),
            ));
        }
        if self.address != INVALID_ADDRESS {
            validate_file_address(self.address)?;
            if self.size > CMD_AREA_START_ADDRESS - self.address {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidAddress,
                    format!("file '{}' range overlaps Control Area", self.name),
                ));
            }
        }
        Ok(())
    }
}

/// RemoteFile v1.1 control command targeting the Control Area (`0x3FFFFC00`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Ack,
    AcceptHeader {
        connection_id: u32,
    },
    Nack {
        error_code: u32,
        name: String,
    },
    PublishFile(FileInfo),
    RevokeFile {
        address: u32,
    },
    OpenFile {
        address: u32,
    },
    CloseFile {
        address: u32,
    },
    HeartbeatRequest,
    HeartbeatResponse,
    PingRequest {
        address: u32,
        timestamp_sec: u32,
        timestamp_msec: u32,
    },
    PingResponse {
        address: u32,
        timestamp_sec: u32,
        timestamp_msec: u32,
    },
    StreamOpen {
        address: u32,
        max_block_size: u32,
        window_blocks: u16,
        flags: u16,
    },
    StreamOpenResponse {
        address: u32,
        status: u32,
        block_size: u32,
        window_blocks: u16,
        flags: u16,
    },
    StreamWindowUpdate {
        address: u32,
        consumed_block_count: u64,
    },
    StreamAbort {
        address: u32,
        status: u32,
    },
}

/// Encodes a RemoteFile v1.1 [`Command`] into little-endian payload bytes.
pub fn encode_command(cmd: &Command) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match cmd {
        Command::Ack => out.extend_from_slice(&(CmdType::Ack as u32).to_le_bytes()),
        Command::AcceptHeader { connection_id } => {
            out.extend_from_slice(&(CmdType::AcceptHeader as u32).to_le_bytes());
            out.extend_from_slice(&connection_id.to_le_bytes());
        }
        Command::Nack { error_code, name } => {
            validate_ascii_name(name, NACK_MAX_NAME_LEN, true)?;
            out.extend_from_slice(&(CmdType::Nack as u32).to_le_bytes());
            out.extend_from_slice(&error_code.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.push(0);
        }
        Command::PublishFile(info) => {
            if info.address == INVALID_ADDRESS {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidAddress,
                    "FileInfo must have a valid start address before encoding",
                ));
            }
            info.validate()?;
            out.reserve(FILE_INFO_HEADER_SIZE + info.name.len() + 1);
            out.extend_from_slice(&(CmdType::PublishFile as u32).to_le_bytes());
            out.extend_from_slice(&info.address.to_le_bytes());
            out.extend_from_slice(&info.size.to_le_bytes());
            out.extend_from_slice(&(info.file_type as u16).to_le_bytes());
            out.extend_from_slice(&(info.digest_type as u16).to_le_bytes());
            if info.digest_type == DigestType::Sha256 {
                out.extend_from_slice(&info.digest_data);
            } else {
                out.extend_from_slice(&[0u8; SHA256_SIZE]);
            }
            out.extend_from_slice(info.name.as_bytes());
            out.push(0);
        }
        Command::RevokeFile { address } => {
            validate_file_address(*address)?;
            out.extend_from_slice(&(CmdType::RevokeFile as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
        }
        Command::OpenFile { address } => {
            validate_file_address(*address)?;
            out.extend_from_slice(&(CmdType::OpenFile as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
        }
        Command::CloseFile { address } => {
            validate_file_address(*address)?;
            out.extend_from_slice(&(CmdType::CloseFile as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
        }
        Command::HeartbeatRequest => {
            out.extend_from_slice(&(CmdType::HeartbeatRequest as u32).to_le_bytes());
        }
        Command::HeartbeatResponse => {
            out.extend_from_slice(&(CmdType::HeartbeatResponse as u32).to_le_bytes());
        }
        Command::PingRequest {
            address,
            timestamp_sec,
            timestamp_msec,
        } => {
            out.extend_from_slice(&(CmdType::PingRequest as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
            out.extend_from_slice(&timestamp_sec.to_le_bytes());
            out.extend_from_slice(&timestamp_msec.to_le_bytes());
        }
        Command::PingResponse {
            address,
            timestamp_sec,
            timestamp_msec,
        } => {
            out.extend_from_slice(&(CmdType::PingResponse as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
            out.extend_from_slice(&timestamp_sec.to_le_bytes());
            out.extend_from_slice(&timestamp_msec.to_le_bytes());
        }
        Command::StreamOpen {
            address,
            max_block_size,
            window_blocks,
            flags,
        } => {
            validate_file_address(*address)?;
            if *max_block_size == 0 || *window_blocks == 0 || *flags != 0 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidArgument,
                    "StreamOpen requires max_block_size > 0, window_blocks > 0, and flags == 0",
                ));
            }
            out.reserve(16);
            out.extend_from_slice(&(CmdType::StreamOpen as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
            out.extend_from_slice(&max_block_size.to_le_bytes());
            out.extend_from_slice(&window_blocks.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
        }
        Command::StreamOpenResponse {
            address,
            status,
            block_size,
            window_blocks,
            flags,
        } => {
            validate_file_address(*address)?;
            if *flags != 0 || (*status == 0 && (*block_size == 0 || *window_blocks == 0)) {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidArgument,
                    "StreamOpenResponse requires flags == 0 and positive block_size/window_blocks on success",
                ));
            }
            out.reserve(20);
            out.extend_from_slice(&(CmdType::StreamOpenResponse as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
            out.extend_from_slice(&status.to_le_bytes());
            out.extend_from_slice(&block_size.to_le_bytes());
            out.extend_from_slice(&window_blocks.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
        }
        Command::StreamWindowUpdate {
            address,
            consumed_block_count,
        } => {
            validate_file_address(*address)?;
            out.reserve(16);
            out.extend_from_slice(&(CmdType::StreamWindowUpdate as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
            out.extend_from_slice(&consumed_block_count.to_le_bytes());
        }
        Command::StreamAbort { address, status } => {
            validate_file_address(*address)?;
            if *status == 0 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidArgument,
                    "StreamAbort requires a non-zero status code",
                ));
            }
            out.reserve(12);
            out.extend_from_slice(&(CmdType::StreamAbort as u32).to_le_bytes());
            out.extend_from_slice(&address.to_le_bytes());
            out.extend_from_slice(&status.to_le_bytes());
        }
    }
    Ok(out)
}

/// Decodes a RemoteFile v1.1 [`Command`] from little-endian Control Area payload bytes.
pub fn decode_command(data: &[u8]) -> Result<Command> {
    if data.len() < CMD_TYPE_SIZE {
        return Err(ApxError::protocol(
            ErrorCode::InvalidMsg,
            format!("command payload too short ({} bytes)", data.len()),
        ));
    }
    if data.len() > CMD_AREA_SIZE {
        return Err(ApxError::protocol(
            ErrorCode::MsgTooLarge,
            format!("command payload exceeds {CMD_AREA_SIZE} bytes"),
        ));
    }

    let raw_cmd = read_u32_le(data, 0);
    let cmd_type = CmdType::from_u32(raw_cmd).ok_or_else(|| {
        ApxError::protocol(
            ErrorCode::Unsupported,
            format!("unsupported RemoteFile command type {raw_cmd}"),
        )
    })?;

    match cmd_type {
        CmdType::Ack | CmdType::HeartbeatRequest | CmdType::HeartbeatResponse => {
            if data.len() != CMD_TYPE_SIZE {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("{cmd_type:?} must be 4 bytes (got {})", data.len()),
                ));
            }
            Ok(match cmd_type {
                CmdType::Ack => Command::Ack,
                CmdType::HeartbeatRequest => Command::HeartbeatRequest,
                CmdType::HeartbeatResponse => Command::HeartbeatResponse,
                _ => unreachable!(),
            })
        }
        CmdType::AcceptHeader | CmdType::RevokeFile | CmdType::OpenFile | CmdType::CloseFile => {
            if data.len() != 8 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("{cmd_type:?} must be 8 bytes (got {})", data.len()),
                ));
            }
            let arg = read_u32_le(data, 4);
            match cmd_type {
                CmdType::AcceptHeader => Ok(Command::AcceptHeader { connection_id: arg }),
                CmdType::RevokeFile => {
                    validate_file_address(arg)?;
                    Ok(Command::RevokeFile { address: arg })
                }
                CmdType::OpenFile => {
                    validate_file_address(arg)?;
                    Ok(Command::OpenFile { address: arg })
                }
                CmdType::CloseFile => {
                    validate_file_address(arg)?;
                    Ok(Command::CloseFile { address: arg })
                }
                _ => unreachable!(),
            }
        }
        CmdType::PingRequest | CmdType::PingResponse => {
            if data.len() != 16 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("{cmd_type:?} must be 16 bytes (got {})", data.len()),
                ));
            }
            let address = read_u32_le(data, 4);
            let timestamp_sec = read_u32_le(data, 8);
            let timestamp_msec = read_u32_le(data, 12);
            if cmd_type == CmdType::PingRequest {
                Ok(Command::PingRequest {
                    address,
                    timestamp_sec,
                    timestamp_msec,
                })
            } else {
                Ok(Command::PingResponse {
                    address,
                    timestamp_sec,
                    timestamp_msec,
                })
            }
        }
        CmdType::Nack => {
            if data.len() < NACK_HEADER_SIZE + 1 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("NACK payload too short ({} bytes)", data.len()),
                ));
            }
            let error_code = read_u32_le(data, 4);
            let name = decode_nul_terminated_ascii(&data[NACK_HEADER_SIZE..], true)?;
            Ok(Command::Nack { error_code, name })
        }
        CmdType::PublishFile => {
            if data.len() < FILE_INFO_HEADER_SIZE + 2 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("PublishFile payload too short ({} bytes)", data.len()),
                ));
            }
            let address = read_u32_le(data, 4);
            let size = read_u32_le(data, 8);
            let raw_ft = read_u16_le(data, 12);
            let raw_dt = read_u16_le(data, 14);
            let file_type = FileType::from_u16(raw_ft).ok_or_else(|| {
                ApxError::protocol(
                    ErrorCode::Unsupported,
                    format!("unsupported FileType {raw_ft}"),
                )
            })?;
            let digest_type = DigestType::from_u16(raw_dt).ok_or_else(|| {
                ApxError::protocol(
                    ErrorCode::Unsupported,
                    format!("unsupported DigestType {raw_dt}"),
                )
            })?;
            let mut digest_data = [0u8; SHA256_SIZE];
            if digest_type == DigestType::Sha256 {
                digest_data.copy_from_slice(&data[16..48]);
            }
            let name = decode_nul_terminated_ascii(&data[FILE_INFO_HEADER_SIZE..], false)?;
            let info = FileInfo {
                name,
                size,
                address,
                file_type,
                digest_type,
                digest_data,
            };
            info.validate()?;
            Ok(Command::PublishFile(info))
        }
        CmdType::StreamOpen => {
            if data.len() != 16 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("StreamOpen must be 16 bytes (got {})", data.len()),
                ));
            }
            let address = read_u32_le(data, 4);
            let max_block_size = read_u32_le(data, 8);
            let window_blocks = read_u16_le(data, 12);
            let flags = read_u16_le(data, 14);
            validate_file_address(address)?;
            if max_block_size == 0 || window_blocks == 0 || flags != 0 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    "invalid StreamOpen parameters",
                ));
            }
            Ok(Command::StreamOpen {
                address,
                max_block_size,
                window_blocks,
                flags,
            })
        }
        CmdType::StreamOpenResponse => {
            if data.len() != 20 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("StreamOpenResponse must be 20 bytes (got {})", data.len()),
                ));
            }
            let address = read_u32_le(data, 4);
            let status = read_u32_le(data, 8);
            let block_size = read_u32_le(data, 12);
            let window_blocks = read_u16_le(data, 16);
            let flags = read_u16_le(data, 18);
            validate_file_address(address)?;
            if flags != 0 || (status == 0 && (block_size == 0 || window_blocks == 0)) {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    "invalid StreamOpenResponse parameters",
                ));
            }
            Ok(Command::StreamOpenResponse {
                address,
                status,
                block_size,
                window_blocks,
                flags,
            })
        }
        CmdType::StreamWindowUpdate => {
            if data.len() != 16 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("StreamWindowUpdate must be 16 bytes (got {})", data.len()),
                ));
            }
            let address = read_u32_le(data, 4);
            let consumed_block_count = read_u64_le(data, 8);
            validate_file_address(address)?;
            Ok(Command::StreamWindowUpdate {
                address,
                consumed_block_count,
            })
        }
        CmdType::StreamAbort => {
            if data.len() != 12 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    format!("StreamAbort must be 12 bytes (got {})", data.len()),
                ));
            }
            let address = read_u32_le(data, 4);
            let status = read_u32_le(data, 8);
            validate_file_address(address)?;
            if status == 0 {
                return Err(ApxError::protocol(
                    ErrorCode::InvalidMsg,
                    "StreamAbort status must be non-zero",
                ));
            }
            Ok(Command::StreamAbort { address, status })
        }
    }
}

/// Encodes a NumHeader-framed `RMFP/1.1` greeting message.
pub fn encode_greeting_message(
    greeting: &Greeting,
    header_format: NumHeaderFormat,
) -> Result<Vec<u8>> {
    let payload = greeting.encode()?;
    let mut frame = header_format.encode(payload.len() as u32)?;
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Encodes a NumHeader-framed binary write message (`NumHeader + AddressHeader + payload`).
pub fn encode_message(
    address: u32,
    payload: &[u8],
    more_bit: bool,
    header_format: NumHeaderFormat,
) -> Result<Vec<u8>> {
    let addr_hdr = AddressHeader::new(address, more_bit)?.encode()?;
    let body_len = u32::try_from(addr_hdr.len() + payload.len())
        .map_err(|_| ApxError::Code(ErrorCode::MsgTooLarge))?;
    let mut frame = header_format.encode(body_len)?;
    frame.extend_from_slice(&addr_hdr);
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Encodes a NumHeader-framed control command targeting `CMD_AREA_START_ADDRESS`.
pub fn encode_command_message(cmd: &Command, header_format: NumHeaderFormat) -> Result<Vec<u8>> {
    let payload = encode_command(cmd)?;
    if payload.len() > CMD_AREA_SIZE {
        return Err(ApxError::protocol(
            ErrorCode::MsgTooLarge,
            format!("command exceeds {CMD_AREA_SIZE} bytes"),
        ));
    }
    encode_message(CMD_AREA_START_ADDRESS, &payload, false, header_format)
}

/// Decodes a binary write message payload into `(AddressHeader, data_slice)`.
pub fn decode_data_message(payload: &[u8]) -> Result<(AddressHeader, &[u8])> {
    let (hdr_len, addr_hdr) = AddressHeader::decode(payload)?;
    Ok((addr_hdr, &payload[hdr_len..]))
}

fn read_u16_le(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn read_u64_le(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ])
}

fn validate_file_address(address: u32) -> Result<()> {
    if address >= CMD_AREA_START_ADDRESS {
        return Err(ApxError::protocol(
            ErrorCode::InvalidAddress,
            format!("file address 0x{address:X} overlaps Control Area"),
        ));
    }
    Ok(())
}

fn validate_ascii_name(name: &str, max_len: usize, allow_empty: bool) -> Result<()> {
    if !allow_empty && name.is_empty() {
        return Err(ApxError::protocol(
            ErrorCode::InvalidName,
            "name must not be empty",
        ));
    }
    if name.len() > max_len {
        return Err(ApxError::protocol(
            ErrorCode::NameTooLong,
            format!("name length {} exceeds {max_len}", name.len()),
        ));
    }
    if !name.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return Err(ApxError::protocol(
            ErrorCode::InvalidName,
            "name must contain only printable ASCII characters",
        ));
    }
    Ok(())
}

fn decode_nul_terminated_ascii(slice: &[u8], allow_empty: bool) -> Result<String> {
    let nul_pos = slice.iter().position(|&b| b == 0).ok_or_else(|| {
        ApxError::protocol(ErrorCode::InvalidMsg, "missing NUL terminator in command")
    })?;
    if nul_pos != slice.len() - 1 {
        return Err(ApxError::protocol(
            ErrorCode::InvalidMsg,
            "stray bytes after NUL terminator in command",
        ));
    }
    let name_bytes = &slice[..nul_pos];
    if !allow_empty && name_bytes.is_empty() {
        return Err(ApxError::protocol(
            ErrorCode::InvalidName,
            "empty name in command",
        ));
    }
    if !name_bytes.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
        return Err(ApxError::protocol(
            ErrorCode::InvalidName,
            "non-printable ASCII byte in command name",
        ));
    }
    let s = std::str::from_utf8(name_bytes).map_err(|_| ApxError::Code(ErrorCode::InvalidName))?;
    Ok(s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greeting_encode_decode_round_trip() {
        let g = Greeting::new(NumHeaderFormat::Bits32);
        let raw = g.encode().unwrap();
        assert_eq!(raw, b"RMFP/1.1\nMessage-Size: 32\n\n");
        assert_eq!(Greeting::decode(&raw).unwrap(), g);

        // Legacy NumHeader-Format alias accepted in RMFP/1.1
        let alias = b"RMFP/1.1\nNumHeader-Format: 16\n\n";
        assert_eq!(
            Greeting::decode(alias).unwrap(),
            Greeting::new(NumHeaderFormat::Bits16)
        );
    }

    #[test]
    fn address_header_low_and_high_forms() {
        let low = AddressHeader::new(0x1234, false).unwrap();
        assert_eq!(low.encoded_size(), 2);
        let bytes = low.encode().unwrap();
        assert_eq!(bytes, vec![0x12, 0x34]);
        assert_eq!(AddressHeader::decode(&bytes).unwrap(), (2, low));

        let low_more = AddressHeader::new(0x0010, true).unwrap();
        let bytes = low_more.encode().unwrap();
        assert_eq!(bytes, vec![0x40, 0x10]);
        assert_eq!(AddressHeader::decode(&bytes).unwrap(), (2, low_more));

        let ctrl = AddressHeader::new(CMD_AREA_START_ADDRESS, false).unwrap();
        assert_eq!(ctrl.encoded_size(), 4);
        let bytes = ctrl.encode().unwrap();
        assert_eq!(bytes, vec![0xBF, 0xFF, 0xFC, 0x00]);
        assert_eq!(AddressHeader::decode(&bytes).unwrap(), (4, ctrl));
    }

    #[test]
    fn control_commands_round_trip() {
        let info = FileInfo::new("Demo.apx", 128)
            .unwrap()
            .with_address(0x0400_0000)
            .unwrap();
        let cmds = [
            Command::Ack,
            Command::AcceptHeader { connection_id: 42 },
            Command::Nack {
                error_code: 61,
                name: "BadNode".into(),
            },
            Command::Nack {
                error_code: 3,
                name: String::new(),
            },
            Command::PublishFile(info),
            Command::RevokeFile {
                address: 0x0400_0000,
            },
            Command::OpenFile { address: 0x0000 },
            Command::CloseFile { address: 0x0000 },
            Command::HeartbeatRequest,
            Command::HeartbeatResponse,
            Command::PingRequest {
                address: 1,
                timestamp_sec: 100,
                timestamp_msec: 250,
            },
            Command::PingResponse {
                address: 1,
                timestamp_sec: 100,
                timestamp_msec: 250,
            },
            Command::StreamOpen {
                address: 0x2000_0000,
                max_block_size: 4096,
                window_blocks: 16,
                flags: 0,
            },
            Command::StreamOpenResponse {
                address: 0x2000_0000,
                status: 0,
                block_size: 2048,
                window_blocks: 16,
                flags: 0,
            },
            Command::StreamWindowUpdate {
                address: 0x2000_0000,
                consumed_block_count: 1024,
            },
            Command::StreamAbort {
                address: 0x2000_0000,
                status: ErrorCode::MsgTooLarge as u32,
            },
        ];

        for cmd in cmds {
            let encoded = encode_command(&cmd).unwrap();
            let decoded = decode_command(&encoded).unwrap();
            assert_eq!(decoded, cmd);
        }

        // Verify FileInfo::with_sha256 round-trip
        let hashed = FileInfo::new("Hashed.apx", 3)
            .unwrap()
            .with_address(0x0400_0000)
            .unwrap()
            .with_sha256(b"abc");
        let enc = encode_command(&Command::PublishFile(hashed.clone())).unwrap();
        assert_eq!(decode_command(&enc).unwrap(), Command::PublishFile(hashed));
    }
}
