//! Low-level scanner cursor and lexical helpers for APX IDL v1.3.

use crate::error::{ApxError, ErrorCode, Result};
use crate::value::Value;

/// Lightweight cursor over an APX IDL `&str` slice.
#[derive(Debug, Clone)]
pub struct Cursor<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    /// Creates a new cursor starting at byte offset `0`.
    pub const fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    /// Returns the remaining unparsed slice.
    pub fn remaining(&self) -> &'a str {
        &self.input[self.pos..]
    }

    /// Returns the current byte offset into the input.
    pub const fn pos(&self) -> usize {
        self.pos
    }

    /// Returns the 1-based column (character count + 1) at the current position.
    pub fn column(&self) -> usize {
        self.input[..self.pos].chars().count() + 1
    }

    /// Returns `true` when all input has been consumed.
    pub const fn is_eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    /// Peeks the next `char` without advancing.
    pub fn peek(&self) -> Option<char> {
        self.remaining().chars().next()
    }

    /// Advances by one `char` and returns it.
    pub fn next_char(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    /// Consumes `expected` if it is the next `char`, returning `true` on match.
    pub fn eat_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    /// Consumes `prefix` if the remaining slice starts with it.
    pub fn eat_str(&mut self, prefix: &str) -> bool {
        if self.remaining().starts_with(prefix) {
            self.pos += prefix.len();
            true
        } else {
            false
        }
    }

    /// Advances past ASCII whitespace (`' '`, `'\t'`, `'\r'`, `'\n'`).
    pub fn skip_ws(&mut self) {
        while let Some(ch) = self.peek() {
            if matches!(ch, ' ' | '\t' | '\r' | '\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }
}

/// Rejects embedded NUL (`\0`) bytes, which APX IDL v1.3 forbids anywhere in a file.
pub fn validate_no_nul(input: &str) -> Result<()> {
    if input.contains('\0') {
        return Err(ApxError::parse(
            ErrorCode::Parse,
            "embedded NUL byte (0x00) is not permitted in APX definition files",
        ));
    }
    Ok(())
}

/// Strips a `#` line comment while ignoring `#` inside double-quoted string literals.
pub fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b'#' {
            return &line[..i];
        }
    }
    line
}

/// Splits a declaration tail (`<signature>[:<attributes>]`) on the first `:`
/// occurring outside double-quoted string literals.
///
/// Returns an error if a trailing `:` has no attribute text after it.
pub fn split_colon_outside_quotes(input: &str) -> Result<(&str, Option<&str>)> {
    let bytes = input.as_bytes();
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b':' {
            let left = input[..i].trim();
            let right = input[i + 1..].trim();
            if right.is_empty() {
                return Err(ApxError::parse(
                    ErrorCode::InvalidAttribute,
                    "declaration ends with ':' without an attribute list",
                ));
            }
            return Ok((left, Some(right)));
        }
    }
    Ok((input.trim(), None))
}

/// Returns `true` if `b` is a valid flat APX `Name` character (`[A-Za-z0-9_-]`).
pub const fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Validates a flat APX `Name` (`[A-Za-z0-9_-]+`), used for node names,
/// record field names, and `VT` labels.
pub fn is_valid_name(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_name_byte)
}

/// Validates a hierarchical APX `ScopedName` (non-empty `Name` segments
/// separated by `/` or `.`, rejecting leading, trailing, or consecutive separators).
pub fn is_valid_scoped_name(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut expect_segment_char = true;
    for b in s.bytes() {
        if is_name_byte(b) {
            expect_segment_char = false;
        } else if b == b'/' || b == b'.' {
            if expect_segment_char {
                return false;
            }
            expect_segment_char = true;
        } else {
            return false;
        }
    }
    !expect_segment_char
}

/// Parses an RFC-8259 JSON string literal per APX IDL v1.3.
///
/// Supports `\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`, and `\uXXXX`
/// (including UTF-16 surrogate pairs). Rejects unescaped control characters
/// (`U+0000..=U+001F`) and unescaped `DEL` (`U+007F`).
pub fn parse_json_string_literal(cursor: &mut Cursor<'_>) -> Result<String> {
    if !cursor.eat_char('"') {
        return Err(ApxError::parse(
            ErrorCode::Parse,
            "expected opening '\"' for string literal",
        ));
    }

    let mut out = String::new();
    while let Some(ch) = cursor.next_char() {
        match ch {
            '"' => return Ok(out),
            '\\' => {
                let esc = cursor.next_char().ok_or_else(|| {
                    ApxError::parse(ErrorCode::UnmatchedString, "unterminated escape sequence")
                })?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let code_unit = parse_hex4(cursor)?;
                        if (0xD800..=0xDBFF).contains(&code_unit) {
                            // High surrogate: must be followed by \uXXXX low surrogate.
                            if !cursor.eat_str("\\u") {
                                return Err(ApxError::parse(
                                    ErrorCode::Parse,
                                    "unpaired UTF-16 high surrogate in string literal",
                                ));
                            }
                            let low = parse_hex4(cursor)?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(ApxError::parse(
                                    ErrorCode::Parse,
                                    "invalid UTF-16 low surrogate in string literal",
                                ));
                            }
                            let scalar = 0x10000u32
                                + (((u32::from(code_unit) - 0xD800) << 10)
                                    | (u32::from(low) - 0xDC00));
                            let decoded = char::from_u32(scalar).ok_or_else(|| {
                                ApxError::parse(ErrorCode::Parse, "invalid Unicode scalar value")
                            })?;
                            out.push(decoded);
                        } else if (0xDC00..=0xDFFF).contains(&code_unit) {
                            return Err(ApxError::parse(
                                ErrorCode::Parse,
                                "unpaired UTF-16 low surrogate in string literal",
                            ));
                        } else {
                            let decoded =
                                char::from_u32(u32::from(code_unit)).ok_or_else(|| {
                                    ApxError::parse(
                                        ErrorCode::Parse,
                                        "invalid Unicode scalar value",
                                    )
                                })?;
                            out.push(decoded);
                        }
                    }
                    other => {
                        return Err(ApxError::parse(
                            ErrorCode::Parse,
                            format!("invalid escape sequence '\\{other}' in string literal"),
                        ));
                    }
                }
            }
            c if (c as u32) <= 0x1F || (c as u32) == 0x7F => {
                return Err(ApxError::parse(
                    ErrorCode::Parse,
                    format!(
                        "unescaped control character U+{:04X} in string literal",
                        c as u32
                    ),
                ));
            }
            c => out.push(c),
        }
    }

    Err(ApxError::parse(
        ErrorCode::UnmatchedString,
        "unterminated string literal",
    ))
}

fn parse_hex4(cursor: &mut Cursor<'_>) -> Result<u16> {
    let mut val = 0u16;
    for _ in 0..4 {
        let ch = cursor.next_char().ok_or_else(|| {
            ApxError::parse(ErrorCode::UnmatchedString, "truncated \\uXXXX escape")
        })?;
        let digit = ch.to_digit(16).ok_or_else(|| {
            ApxError::parse(
                ErrorCode::Parse,
                format!("invalid hex digit '{ch}' in \\uXXXX escape"),
            )
        })?;
        val = (val << 4) | (digit as u16);
    }
    Ok(val)
}

/// Parses a quoted flat APX `Name` (`"..."`) and validates `[A-Za-z0-9_-]+`.
pub fn parse_name_literal(cursor: &mut Cursor<'_>) -> Result<String> {
    let s = parse_json_string_literal(cursor)?;
    if !is_valid_name(&s) {
        return Err(ApxError::parse(
            ErrorCode::InvalidName,
            format!("invalid APX Name '{s}'"),
        ));
    }
    Ok(s)
}

/// Parses a quoted hierarchical APX `ScopedName` (`"..."`).
pub fn parse_scoped_name_literal(cursor: &mut Cursor<'_>) -> Result<String> {
    let s = parse_json_string_literal(cursor)?;
    if !is_valid_scoped_name(&s) {
        return Err(ApxError::parse(
            ErrorCode::InvalidName,
            format!("invalid APX ScopedName '{s}'"),
        ));
    }
    Ok(s)
}

/// Parses a decimal or `0x`-prefixed hexadecimal integer into [`Value::Int`] or [`Value::UInt`].
pub fn parse_integer_value(cursor: &mut Cursor<'_>) -> Result<Value> {
    let start = cursor.pos();
    let negative = cursor.eat_char('-');

    if !negative && (cursor.eat_str("0x") || cursor.eat_str("0X")) {
        let hex_start = cursor.pos();
        while cursor.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
            cursor.next_char();
        }
        let hex_slice = &cursor.input[hex_start..cursor.pos()];
        if hex_slice.is_empty() {
            return Err(ApxError::parse(
                ErrorCode::Parse,
                "expected hexadecimal digits after '0x'",
            ));
        }
        let v = u64::from_str_radix(hex_slice, 16).map_err(|_| {
            ApxError::parse(
                ErrorCode::NumberTooLarge,
                format!("hexadecimal integer '0x{hex_slice}' exceeds u64::MAX"),
            )
        })?;
        return Ok(Value::UInt(v));
    }

    let digit_start = cursor.pos();
    while cursor.peek().is_some_and(|c| c.is_ascii_digit()) {
        cursor.next_char();
    }
    if cursor.pos() == digit_start {
        return Err(ApxError::parse(
            ErrorCode::Parse,
            "expected integer literal",
        ));
    }

    let slice = &cursor.input[start..cursor.pos()];
    if negative {
        let v = slice.parse::<i64>().map_err(|_| {
            ApxError::parse(
                ErrorCode::NumberTooLarge,
                format!("signed integer '{slice}' out of i64 range"),
            )
        })?;
        Ok(Value::Int(v))
    } else {
        let v = slice.parse::<u64>().map_err(|_| {
            ApxError::parse(
                ErrorCode::NumberTooLarge,
                format!("unsigned integer '{slice}' exceeds u64::MAX"),
            )
        })?;
        if let Ok(signed) = i64::try_from(v) {
            Ok(Value::Int(signed))
        } else {
            Ok(Value::UInt(v))
        }
    }
}

/// Parses a signed 64-bit integer (decimal or hex).
pub fn parse_i64(cursor: &mut Cursor<'_>) -> Result<i64> {
    parse_integer_value(cursor)?.to_i64()
}

/// Parses an unsigned 64-bit integer (decimal or hex).
pub fn parse_u64(cursor: &mut Cursor<'_>) -> Result<u64> {
    parse_integer_value(cursor)?.to_u64()
}

/// Parses a strictly positive (`>= 1`) unsigned 32-bit decimal integer (used for array/queue lengths).
pub fn parse_positive_u32(cursor: &mut Cursor<'_>) -> Result<u32> {
    let start = cursor.pos();
    while cursor.peek().is_some_and(|c| c.is_ascii_digit()) {
        cursor.next_char();
    }
    let slice = &cursor.input[start..cursor.pos()];
    if slice.is_empty() {
        return Err(ApxError::parse(
            ErrorCode::Parse,
            "expected positive integer",
        ));
    }
    let v = slice.parse::<u32>().map_err(|_| {
        ApxError::parse(
            ErrorCode::NumberTooLarge,
            format!("integer '{slice}' exceeds u32::MAX"),
        )
    })?;
    if v == 0 {
        return Err(ApxError::parse(
            ErrorCode::Length,
            "array or queue length must be greater than 0",
        ));
    }
    Ok(v)
}

/// Parses a decimal integer or floating-point number (used for `RS` offset).
pub fn parse_f64(cursor: &mut Cursor<'_>) -> Result<f64> {
    let start = cursor.pos();
    let _ = cursor.eat_char('-') || cursor.eat_char('+');
    let mut saw_digit = false;
    while cursor.peek().is_some_and(|c| c.is_ascii_digit()) {
        saw_digit = true;
        cursor.next_char();
    }
    if cursor.eat_char('.') {
        let mut saw_frac_digit = false;
        while cursor.peek().is_some_and(|c| c.is_ascii_digit()) {
            saw_frac_digit = true;
            cursor.next_char();
        }
        if !saw_frac_digit {
            return Err(ApxError::parse(
                ErrorCode::Parse,
                "expected digits after decimal point",
            ));
        }
        saw_digit = true;
    }
    if !saw_digit {
        return Err(ApxError::parse(ErrorCode::Parse, "expected number"));
    }
    let slice = &cursor.input[start..cursor.pos()];
    let value = slice
        .parse::<f64>()
        .map_err(|_| ApxError::parse(ErrorCode::Parse, format!("invalid float '{slice}'")))?;
    if !value.is_finite() {
        return Err(ApxError::parse(
            ErrorCode::NumberTooLarge,
            format!("non-finite float '{slice}'"),
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_comments_respects_quotes() {
        assert_eq!(
            strip_comment(r#"P"Speed"S # comment"#).trim(),
            r#"P"Speed"S"#
        );
        assert_eq!(
            strip_comment(r#"P"Msg"A[16]:="C# code" # trailing"#).trim(),
            r#"P"Msg"A[16]:="C# code""#
        );
        assert_eq!(
            strip_comment(r##"P"Msg"A[16]:="a\"#b" # end"##).trim(),
            r##"P"Msg"A[16]:="a\"#b""##
        );
    }

    #[test]
    fn split_colon_respects_quotes_and_rejects_trailing_colon() {
        let (sig, attr) = split_colon_outside_quotes(r#"a[8]:="12:34""#).unwrap();
        assert_eq!(sig, "a[8]");
        assert_eq!(attr, Some(r#"="12:34""#));

        let (sig, attr) = split_colon_outside_quotes("S(0,100)").unwrap();
        assert_eq!(sig, "S(0,100)");
        assert_eq!(attr, None);

        assert_eq!(
            split_colon_outside_quotes("S:").unwrap_err().error_code(),
            Some(ErrorCode::InvalidAttribute)
        );
    }

    #[test]
    fn name_and_scoped_name_validation() {
        assert!(is_valid_name("My_Node-1"));
        assert!(!is_valid_name(""));
        assert!(!is_valid_name("a/b"));
        assert!(!is_valid_name("a.b"));
        assert!(!is_valid_name("Malmö"));

        assert!(is_valid_scoped_name("audio/volume"));
        assert!(is_valid_scoped_name("audio.volume"));
        assert!(is_valid_scoped_name("a/b.c_1-2"));
        assert!(!is_valid_scoped_name(""));
        assert!(!is_valid_scoped_name("/audio"));
        assert!(!is_valid_scoped_name("audio/"));
        assert!(!is_valid_scoped_name("audio//volume"));
        assert!(!is_valid_scoped_name(".audio"));
        assert!(!is_valid_scoped_name("audio."));
        assert!(!is_valid_scoped_name("audio..volume"));
        assert!(!is_valid_scoped_name("audio/.volume"));
    }

    #[test]
    fn json_string_literal_escapes_and_surrogates() {
        let mut c = Cursor::new(r#""Hello\n\"World\"\\\/\t\u00E4\uD83D\uDE00""#);
        let parsed = parse_json_string_literal(&mut c).unwrap();
        assert_eq!(parsed, "Hello\n\"World\"\\/\t\u{00E4}\u{1F600}");
        assert!(c.is_eof());

        // Reject unescaped control chars and DEL
        let mut ctrl = Cursor::new("\"a\nb\"");
        assert!(parse_json_string_literal(&mut ctrl).is_err());
        let mut del = Cursor::new("\"a\x7Fb\"");
        assert!(parse_json_string_literal(&mut del).is_err());

        // Reject unpaired surrogates
        let mut bad_hi = Cursor::new(r#""\uD800""#);
        assert!(parse_json_string_literal(&mut bad_hi).is_err());
        let mut bad_lo = Cursor::new(r#""\uDC00""#);
        assert!(parse_json_string_literal(&mut bad_lo).is_err());

        // Unterminated string
        let mut unterminated = Cursor::new(r#""abc"#);
        assert_eq!(
            parse_json_string_literal(&mut unterminated)
                .unwrap_err()
                .error_code(),
            Some(ErrorCode::UnmatchedString)
        );
    }

    #[test]
    fn integer_and_float_parsing() {
        let mut c = Cursor::new("-9223372036854775808");
        assert_eq!(parse_integer_value(&mut c).unwrap(), Value::Int(i64::MIN));

        let mut c = Cursor::new("18446744073709551615");
        assert_eq!(parse_integer_value(&mut c).unwrap(), Value::UInt(u64::MAX));

        let mut c = Cursor::new("0xFFFF");
        assert_eq!(parse_integer_value(&mut c).unwrap(), Value::UInt(0xFFFF));

        let mut c = Cursor::new("-");
        assert!(parse_integer_value(&mut c).is_err());

        let mut c = Cursor::new("0x");
        assert!(parse_integer_value(&mut c).is_err());

        let mut c = Cursor::new("-40.5");
        assert_eq!(parse_f64(&mut c).unwrap(), -40.5);
    }
}
