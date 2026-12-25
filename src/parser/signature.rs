//! APX IDL v1.3 data signature parser (`SignatureParser`).
//!
//! Parses primitive type codes (`c/C/s/S/l/L/q/Q/a/A/u/U/b/B`), optional
//! `(lower, upper)` value limits, fixed `[N]` and dynamic `[N*]` arrays,
//! type references (`T[index]`, `T["ScopedName"]`), and recursive records (`{...}`).

use std::collections::HashSet;

use crate::TypeCode;
use crate::error::{ApxError, ErrorCode, Result};
use crate::model::{DataElement, Limits, TypeRef};
use crate::parser::base::{
    Cursor, parse_i64, parse_name_literal, parse_positive_u32, parse_scoped_name_literal,
    parse_u64, validate_no_nul,
};

/// Parser for APX IDL v1.3 data signatures.
#[derive(Debug, Default)]
pub struct SignatureParser;

impl SignatureParser {
    /// Creates a new [`SignatureParser`].
    pub const fn new() -> Self {
        Self
    }

    /// Parses a complete APX data signature into a [`DataElement`].
    pub fn parse(&self, signature: &str) -> Result<DataElement> {
        validate_no_nul(signature)?;
        let mut cursor = Cursor::new(signature);
        let elem = parse_data_element(&mut cursor, false)?;
        if !cursor.is_eof() {
            return Err(ApxError::parse(
                ErrorCode::StrayCharactersAfterParse,
                format!(
                    "unexpected trailing characters '{}' in data signature",
                    cursor.remaining()
                ),
            ));
        }
        Ok(elem)
    }
}

fn parse_data_element(cursor: &mut Cursor<'_>, is_record_member: bool) -> Result<DataElement> {
    let field_name = if is_record_member {
        Some(parse_name_literal(cursor)?)
    } else {
        None
    };

    let ch = cursor.next_char().ok_or_else(|| {
        ApxError::parse(ErrorCode::UnexpectedEnd, "unexpected end of data signature")
    })?;

    let mut elem = match ch {
        '{' => parse_record(cursor)?,
        'T' => parse_type_ref(cursor)?,
        _ => {
            let type_code = char_to_primitive_type_code(ch).ok_or_else(|| {
                ApxError::parse(
                    ErrorCode::DataSignature,
                    format!("unknown type code '{ch}' in data signature"),
                )
            })?;
            parse_primitive(cursor, type_code)?
        }
    };

    elem.name = field_name;
    parse_optional_array(cursor, &mut elem)?;
    Ok(elem)
}

fn char_to_primitive_type_code(ch: char) -> Option<TypeCode> {
    match ch {
        'c' => Some(TypeCode::Int8),
        'C' => Some(TypeCode::UInt8),
        's' => Some(TypeCode::Int16),
        'S' => Some(TypeCode::UInt16),
        'l' => Some(TypeCode::Int32),
        'L' => Some(TypeCode::UInt32),
        'q' => Some(TypeCode::Int64),
        'Q' => Some(TypeCode::UInt64),
        'a' => Some(TypeCode::Char),
        'A' => Some(TypeCode::Char8),
        'u' => Some(TypeCode::Char16),
        'U' => Some(TypeCode::Char32),
        'b' => Some(TypeCode::Bool),
        'B' => Some(TypeCode::Byte),
        _ => None,
    }
}

const fn supports_limits(type_code: TypeCode) -> bool {
    type_code.is_integer() || matches!(type_code, TypeCode::Byte)
}

fn parse_primitive(cursor: &mut Cursor<'_>, type_code: TypeCode) -> Result<DataElement> {
    let mut elem = DataElement::new(type_code);

    if cursor.peek() == Some('(') {
        if !supports_limits(type_code) {
            return Err(ApxError::parse(
                ErrorCode::DataSignature,
                format!("type code {type_code:?} does not support (lower, upper) limits"),
            ));
        }
        elem.limits = Some(parse_limits(cursor, type_code)?);
    }

    Ok(elem)
}

fn parse_limits(cursor: &mut Cursor<'_>, type_code: TypeCode) -> Result<Limits> {
    if !cursor.eat_char('(') {
        return Err(ApxError::parse(
            ErrorCode::Parse,
            "expected '(' for type limits",
        ));
    }
    cursor.skip_ws();

    let limits = if type_code.is_signed_integer() {
        let lower = parse_i64(cursor)?;
        cursor.skip_ws();
        if !cursor.eat_char(',') {
            return Err(ApxError::parse(
                ErrorCode::Parse,
                "expected ',' between lower and upper limits",
            ));
        }
        cursor.skip_ws();
        let upper = parse_i64(cursor)?;
        Limits::Signed { lower, upper }
    } else {
        let lower = parse_u64(cursor)?;
        cursor.skip_ws();
        if !cursor.eat_char(',') {
            return Err(ApxError::parse(
                ErrorCode::Parse,
                "expected ',' between lower and upper limits",
            ));
        }
        cursor.skip_ws();
        let upper = parse_u64(cursor)?;
        Limits::Unsigned { lower, upper }
    };

    cursor.skip_ws();
    if !cursor.eat_char(')') {
        return Err(ApxError::parse(
            ErrorCode::Parse,
            "expected ')' after type limits",
        ));
    }

    limits.validate_for(type_code)?;
    Ok(limits)
}

fn parse_type_ref(cursor: &mut Cursor<'_>) -> Result<DataElement> {
    if !cursor.eat_char('[') {
        return Err(ApxError::parse(
            ErrorCode::ExpectedBracket,
            "expected '[' after 'T' type reference",
        ));
    }
    cursor.skip_ws();

    let (type_code, type_ref) = if cursor.peek() == Some('"') {
        let name = parse_scoped_name_literal(cursor)?;
        (TypeCode::TypeRefName, TypeRef::Name(name))
    } else {
        let raw_idx = parse_u64(cursor)?;
        let idx = usize::try_from(raw_idx)
            .map_err(|_| ApxError::parse(ErrorCode::InvalidTypeRef, "type index out of range"))?;
        (TypeCode::TypeRefId, TypeRef::Id(idx))
    };

    cursor.skip_ws();
    if !cursor.eat_char(']') {
        return Err(ApxError::parse(
            ErrorCode::UnmatchedBracket,
            "expected ']' closing type reference",
        ));
    }

    let mut elem = DataElement::new(type_code);
    elem.type_ref = Some(type_ref);
    Ok(elem)
}

fn parse_record(cursor: &mut Cursor<'_>) -> Result<DataElement> {
    if cursor.eat_char('}') {
        return Err(ApxError::parse(
            ErrorCode::EmptyRecord,
            "empty record '{}' is not permitted",
        ));
    }

    let mut elem = DataElement::new(TypeCode::Record);
    let mut seen_fields = HashSet::new();

    loop {
        if cursor.is_eof() {
            return Err(ApxError::parse(
                ErrorCode::UnmatchedBrace,
                "unterminated record definition (expected '}')",
            ));
        }
        let child = parse_data_element(cursor, true)?;
        if let Some(name) = &child.name
            && !seen_fields.insert(name.clone())
        {
            return Err(ApxError::parse(
                ErrorCode::DataSignature,
                format!("duplicate record field '{name}'"),
            ));
        }
        elem.elements.push(child);

        if cursor.eat_char('}') {
            return Ok(elem);
        }
    }
}

fn parse_optional_array(cursor: &mut Cursor<'_>, elem: &mut DataElement) -> Result<()> {
    if !cursor.eat_char('[') {
        return Ok(());
    }
    cursor.skip_ws();
    let len = parse_positive_u32(cursor)?;
    let is_dynamic = cursor.eat_char('*');
    cursor.skip_ws();
    if !cursor.eat_char(']') {
        return Err(ApxError::parse(
            ErrorCode::UnmatchedBracket,
            "expected ']' closing array length",
        ));
    }
    elem.array_len = Some(len);
    elem.is_dynamic_array = is_dynamic;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(sig: &str) -> DataElement {
        SignatureParser::new().parse(sig).unwrap()
    }

    #[test]
    fn parses_all_primitives() {
        let cases = [
            ("c", TypeCode::Int8),
            ("C", TypeCode::UInt8),
            ("s", TypeCode::Int16),
            ("S", TypeCode::UInt16),
            ("l", TypeCode::Int32),
            ("L", TypeCode::UInt32),
            ("q", TypeCode::Int64),
            ("Q", TypeCode::UInt64),
            ("a", TypeCode::Char),
            ("A", TypeCode::Char8),
            ("u", TypeCode::Char16),
            ("U", TypeCode::Char32),
            ("b", TypeCode::Bool),
            ("B", TypeCode::Byte),
        ];
        for (sig, expected) in cases {
            let elem = parse(sig);
            assert_eq!(elem.type_code, expected);
            assert!(!elem.is_array());
            assert!(!elem.has_limits());
        }
    }

    #[test]
    fn parses_limits_and_arrays() {
        let u8_lim = parse("C(0,3)[4]");
        assert_eq!(u8_lim.type_code, TypeCode::UInt8);
        assert_eq!(u8_lim.limits, Some(Limits::Unsigned { lower: 0, upper: 3 }));
        assert_eq!(u8_lim.array_len, Some(4));
        assert!(!u8_lim.is_dynamic_array);

        let i64_lim = parse("q(-9223372036854775808,9223372036854775807)");
        assert_eq!(
            i64_lim.limits,
            Some(Limits::Signed {
                lower: i64::MIN,
                upper: i64::MAX
            })
        );

        let u64_lim = parse("Q(0,18446744073709551615)");
        assert_eq!(
            u64_lim.limits,
            Some(Limits::Unsigned {
                lower: 0,
                upper: u64::MAX
            })
        );

        let dyn_bytes = parse("B[400*]");
        assert_eq!(dyn_bytes.type_code, TypeCode::Byte);
        assert_eq!(dyn_bytes.array_len, Some(400));
        assert!(dyn_bytes.is_dynamic_array);

        let dyn_utf8 = parse("A[64*]");
        assert_eq!(dyn_utf8.type_code, TypeCode::Char8);
        assert_eq!(dyn_utf8.array_len, Some(64));
        assert!(dyn_utf8.is_dynamic_array);
    }

    #[test]
    fn parses_type_references_and_arrays_of_refs() {
        let by_id = parse("T[0]");
        assert_eq!(by_id.type_code, TypeCode::TypeRefId);
        assert_eq!(by_id.type_ref, Some(TypeRef::Id(0)));

        let by_id_arr = parse("T[2][8]");
        assert_eq!(by_id_arr.type_ref, Some(TypeRef::Id(2)));
        assert_eq!(by_id_arr.array_len, Some(8));
        assert!(!by_id_arr.is_dynamic_array);

        let by_name = parse(r#"T["audio/Volume_T"][16*]"#);
        assert_eq!(by_name.type_code, TypeCode::TypeRefName);
        assert_eq!(
            by_name.type_ref,
            Some(TypeRef::Name("audio/Volume_T".to_string()))
        );
        assert_eq!(by_name.array_len, Some(16));
        assert!(by_name.is_dynamic_array);
    }

    #[test]
    fn parses_nested_records_and_record_arrays() {
        let rec = parse(r#"{"Notification"{"ID"C(0,127)"Status"C(0,3)}"Payload"B[256*]}"#);
        assert_eq!(rec.type_code, TypeCode::Record);
        assert_eq!(rec.elements.len(), 2);
        assert_eq!(rec.elements[0].name.as_deref(), Some("Notification"));
        assert_eq!(rec.elements[0].elements.len(), 2);
        assert_eq!(rec.elements[0].elements[0].name.as_deref(), Some("ID"));
        assert_eq!(rec.elements[1].name.as_deref(), Some("Payload"));
        assert!(rec.elements[1].is_dynamic_array);

        let dyn_rec_arr = parse(r#"{"Id"S"Status"b}[50*]"#);
        assert_eq!(dyn_rec_arr.type_code, TypeCode::Record);
        assert_eq!(dyn_rec_arr.array_len, Some(50));
        assert!(dyn_rec_arr.is_dynamic_array);
    }

    #[test]
    fn rejects_invalid_signatures() {
        let p = SignatureParser::new();

        assert_eq!(
            p.parse("{}").unwrap_err().error_code(),
            Some(ErrorCode::EmptyRecord)
        );
        assert_eq!(
            p.parse("C[0]").unwrap_err().error_code(),
            Some(ErrorCode::Length)
        );
        assert_eq!(
            p.parse("C(0,256)").unwrap_err().error_code(),
            Some(ErrorCode::ValueRange)
        );
        assert_eq!(
            p.parse("c(-129,0)").unwrap_err().error_code(),
            Some(ErrorCode::ValueRange)
        );
        assert_eq!(
            p.parse("S(10,5)").unwrap_err().error_code(),
            Some(ErrorCode::ValueRange)
        );
        assert_eq!(
            p.parse("b(0,1)").unwrap_err().error_code(),
            Some(ErrorCode::DataSignature)
        );
        assert_eq!(
            p.parse("a(0,127)").unwrap_err().error_code(),
            Some(ErrorCode::DataSignature)
        );
        assert_eq!(
            p.parse("C trailing").unwrap_err().error_code(),
            Some(ErrorCode::StrayCharactersAfterParse)
        );
        assert_eq!(
            p.parse(r#"{"a"C"a"S}"#).unwrap_err().error_code(),
            Some(ErrorCode::DataSignature)
        );
        assert_eq!(
            p.parse(r#"{"bad/name"C}"#).unwrap_err().error_code(),
            Some(ErrorCode::InvalidName)
        );
    }
}
