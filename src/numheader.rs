//! Compact variable-length message framing (`NumHeader16` and `NumHeader32`).
//!
//! Conforms to [NumHeader](https://apx.readthedocs.io/en/latest/specifications/protocols/numheader.html).
//! Lengths `0..=127` use a 1-byte short form (`LONG_BIT = 0`); larger lengths use
//! big-endian 2-byte (`NumHeader16`, up to `32,895`) or 4-byte (`NumHeader32`, up
//! to `2,147,483,647`) long form (`LONG_BIT = 1`).

use crate::error::{ApxError, ErrorCode, Result};

/// Maximum length encodable in `NumHeader16` (`32,768 + 127`).
pub const NUMHEADER16_MAX: u32 = 32_895;

/// Maximum length encodable in `NumHeader32` (`2^31 - 1`).
pub const NUMHEADER32_MAX: u32 = 0x7FFF_FFFF;

const SHORT_MAX: u32 = 127;
const LONG_BIT_U8: u8 = 0x80;
const LONG_BIT_U16: u16 = 0x8000;
const LONG_BIT_U32: u32 = 0x8000_0000;
const NUMHEADER16_EXT_BASE: u32 = 32_768;

/// NumHeader wire framing variant (`16`-bit or `32`-bit).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum NumHeaderFormat {
    /// `NumHeader16` (1-byte short, 2-byte long, max `32,895`).
    Bits16,
    /// `NumHeader32` (1-byte short, 4-byte long, max `2,147,483,647`). Default for TCP/APX.
    #[default]
    Bits32,
}

impl NumHeaderFormat {
    /// Returns `16` or `32` for the `Message-Size` greeting attribute.
    pub const fn bit_width(self) -> u8 {
        match self {
            Self::Bits16 => 16,
            Self::Bits32 => 32,
        }
    }

    /// Encodes `value` using this NumHeader format.
    pub fn encode(self, value: u32) -> Result<Vec<u8>> {
        match self {
            Self::Bits16 => encode16(value),
            Self::Bits32 => encode32(value),
        }
    }

    /// Decodes a NumHeader prefix from `data`, returning `Some((header_bytes, value))`
    /// or `None` if more bytes are needed.
    pub fn decode(self, data: &[u8]) -> Option<(usize, u32)> {
        match self {
            Self::Bits16 => decode16(data),
            Self::Bits32 => decode32(data),
        }
    }

    /// Extracts one complete framed message payload from `data`.
    ///
    /// Returns `Some((total_bytes_consumed, payload_slice))` when a complete frame
    /// is present, or `None` when more bytes must arrive from the stream.
    pub fn decode_frame(self, data: &[u8]) -> Option<(usize, &[u8])> {
        let (hdr_len, payload_len) = self.decode(data)?;
        let payload_len = payload_len as usize;
        let frame_end = hdr_len.checked_add(payload_len)?;
        if frame_end > data.len() {
            return None;
        }
        Some((frame_end, &data[hdr_len..frame_end]))
    }
}

/// Encodes `value` (`0..=32_895`) in `NumHeader16` format.
pub fn encode16(value: u32) -> Result<Vec<u8>> {
    if value <= SHORT_MAX {
        Ok(vec![value as u8])
    } else if value < NUMHEADER16_EXT_BASE {
        let encoded = LONG_BIT_U16 | (value as u16);
        Ok(encoded.to_be_bytes().to_vec())
    } else if value <= NUMHEADER16_MAX {
        // Long-form range extension: 32,768..=32,895 maps to 0x8000..=0x807F.
        let encoded = LONG_BIT_U16 | ((value - NUMHEADER16_EXT_BASE) as u16);
        Ok(encoded.to_be_bytes().to_vec())
    } else {
        Err(ApxError::protocol(
            ErrorCode::MsgTooLarge,
            format!("value {value} exceeds NumHeader16 maximum ({NUMHEADER16_MAX})"),
        ))
    }
}

/// Decodes a `NumHeader16` prefix from `data`.
///
/// Returns `Some((bytes_consumed, decoded_value))`, or `None` if `data` is incomplete.
pub fn decode16(data: &[u8]) -> Option<(usize, u32)> {
    let first = *data.first()?;
    if (first & LONG_BIT_U8) == 0 {
        return Some((1, u32::from(first)));
    }
    let second = *data.get(1)?;
    let raw = u32::from(u16::from_be_bytes([first, second]) & 0x7FFF);
    let value = if raw <= SHORT_MAX {
        NUMHEADER16_EXT_BASE + raw
    } else {
        raw
    };
    Some((2, value))
}

/// Encodes `value` (`0..=2_147_483_647`) in `NumHeader32` format.
pub fn encode32(value: u32) -> Result<Vec<u8>> {
    if value <= SHORT_MAX {
        Ok(vec![value as u8])
    } else if value <= NUMHEADER32_MAX {
        let encoded = LONG_BIT_U32 | value;
        Ok(encoded.to_be_bytes().to_vec())
    } else {
        Err(ApxError::protocol(
            ErrorCode::MsgTooLarge,
            format!("value {value} exceeds NumHeader32 maximum ({NUMHEADER32_MAX})"),
        ))
    }
}

/// Decodes a `NumHeader32` prefix from `data`.
///
/// Returns `Some((bytes_consumed, decoded_value))`, or `None` if `data` is incomplete.
pub fn decode32(data: &[u8]) -> Option<(usize, u32)> {
    let first = *data.first()?;
    if (first & LONG_BIT_U8) == 0 {
        return Some((1, u32::from(first)));
    }
    if data.len() < 4 {
        return None;
    }
    let raw = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) & NUMHEADER32_MAX;
    Some((4, raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_normative_numheader16_and_32_examples() {
        // Normative table from apx/specifications/protocols/numheader.md
        assert_eq!(encode16(0).unwrap(), vec![0x00]);
        assert_eq!(encode16(127).unwrap(), vec![0x7F]);
        assert_eq!(encode16(128).unwrap(), vec![0x80, 0x80]);
        assert_eq!(encode16(32_767).unwrap(), vec![0xFF, 0xFF]);
        assert_eq!(encode16(32_768).unwrap(), vec![0x80, 0x00]);
        assert_eq!(encode16(32_895).unwrap(), vec![0x80, 0x7F]);
        assert!(encode16(32_896).is_err());

        assert_eq!(encode32(0).unwrap(), vec![0x00]);
        assert_eq!(encode32(127).unwrap(), vec![0x7F]);
        assert_eq!(encode32(128).unwrap(), vec![0x80, 0x00, 0x00, 0x80]);
        assert_eq!(encode32(32_767).unwrap(), vec![0x80, 0x00, 0x7F, 0xFF]);
        assert_eq!(encode32(32_768).unwrap(), vec![0x80, 0x00, 0x80, 0x00]);
        assert_eq!(encode32(32_895).unwrap(), vec![0x80, 0x00, 0x80, 0x7F]);
        assert_eq!(
            encode32(NUMHEADER32_MAX).unwrap(),
            vec![0xFF, 0xFF, 0xFF, 0xFF]
        );
        assert!(encode32(NUMHEADER32_MAX + 1).is_err());

        for v in [0, 1, 127, 128, 255, 1024, 32_767, 32_768, 32_895] {
            let enc16 = encode16(v).unwrap();
            assert_eq!(decode16(&enc16), Some((enc16.len(), v)));
        }
        for v in [0, 1, 127, 128, 32_768, 32_895, 1_000_000, NUMHEADER32_MAX] {
            let enc32 = encode32(v).unwrap();
            assert_eq!(decode32(&enc32), Some((enc32.len(), v)));
        }
    }

    #[test]
    fn handles_incomplete_streaming_frames() {
        assert_eq!(decode16(&[]), None);
        assert_eq!(decode16(&[0x80]), None);
        assert_eq!(decode32(&[]), None);
        assert_eq!(decode32(&[0x80, 0x00, 0x00]), None);

        let mut frame = encode32(5).unwrap();
        frame.extend_from_slice(b"hello");
        assert_eq!(NumHeaderFormat::Bits32.decode_frame(&frame[..3]), None);
        assert_eq!(
            NumHeaderFormat::Bits32.decode_frame(&frame),
            Some((6, b"hello".as_slice()))
        );
    }
}
