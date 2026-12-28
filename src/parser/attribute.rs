//! APX IDL v1.3 type and port attribute parser (`AttributeParser`).
//!
//! * Type attributes: `VT(...)` value tables and `RS(...)` rational scaling.
//! * Port attributes: `=init` initializers, `P` (parameter), and `Q[n]` (queue length).

use crate::error::{ApxError, ErrorCode, Result};
use crate::model::{Computation, PortAttributes, RationalScaling, TypeAttributes, ValueTable};
use crate::parser::base::{
    Cursor, parse_f64, parse_i64, parse_integer_value, parse_json_string_literal,
    parse_name_literal, parse_positive_u32, validate_no_nul,
};
use crate::value::Value;

/// Parser for APX IDL v1.3 type attributes, port attributes, and initializers.
#[derive(Debug, Default)]
pub struct AttributeParser;

impl AttributeParser {
    /// Creates a new [`AttributeParser`].
    pub const fn new() -> Self {
        Self
    }

    /// Parses a standalone port initializer expression (the part after `=`).
    pub fn parse_initializer(&self, input: &str) -> Result<Value> {
        validate_no_nul(input)?;
        let mut cursor = Cursor::new(input);
        cursor.skip_ws();
        let value = parse_initializer_value(&mut cursor)?;
        cursor.skip_ws();
        if !cursor.is_eof() {
            return Err(ApxError::parse(
                ErrorCode::StrayCharactersAfterParse,
                format!(
                    "unexpected trailing characters '{}' after initializer",
                    cursor.remaining()
                ),
            ));
        }
        Ok(value)
    }

    /// Parses a comma-separated port attribute list (e.g. `=0, P, Q[16]`).
    pub fn parse_port_attributes(&self, input: &str) -> Result<PortAttributes> {
        validate_no_nul(input)?;
        let mut cursor = Cursor::new(input);
        let mut attr = PortAttributes::default();
        cursor.skip_ws();
        if cursor.is_eof() {
            return Err(ApxError::parse(
                ErrorCode::InvalidAttribute,
                "empty port attribute list",
            ));
        }

        loop {
            cursor.skip_ws();
            match cursor.peek() {
                Some('=') => {
                    if attr.has_init_value() {
                        return Err(ApxError::parse(
                            ErrorCode::InvalidAttribute,
                            "duplicate '=' initializer attribute on port",
                        ));
                    }
                    cursor.next_char();
                    cursor.skip_ws();
                    attr.init_value = Some(parse_initializer_value(&mut cursor)?);
                }
                Some('P') => {
                    cursor.next_char();
                    attr.is_parameter = true;
                }
                Some('Q') => {
                    cursor.next_char();
                    cursor.skip_ws();
                    if !cursor.eat_char('[') {
                        return Err(ApxError::parse(
                            ErrorCode::ExpectedBracket,
                            "expected '[' after 'Q' queue attribute",
                        ));
                    }
                    cursor.skip_ws();
                    let queue_len = parse_positive_u32(&mut cursor)?;
                    cursor.skip_ws();
                    if !cursor.eat_char(']') {
                        return Err(ApxError::parse(
                            ErrorCode::UnmatchedBracket,
                            "expected ']' closing queue length",
                        ));
                    }
                    attr.queue_length = queue_len;
                }
                Some(ch) => {
                    return Err(ApxError::parse(
                        ErrorCode::InvalidAttribute,
                        format!("unexpected port attribute starting with '{ch}'"),
                    ));
                }
                None => {
                    return Err(ApxError::parse(
                        ErrorCode::InvalidAttribute,
                        "expected port attribute after ','",
                    ));
                }
            }

            cursor.skip_ws();
            if cursor.is_eof() {
                break;
            }
            if !cursor.eat_char(',') {
                return Err(ApxError::parse(
                    ErrorCode::StrayCharactersAfterParse,
                    format!(
                        "expected ',' between port attributes, found '{}'",
                        cursor.remaining()
                    ),
                ));
            }
        }

        Ok(attr)
    }

    /// Parses a comma-separated type attribute list (e.g. `VT("Off", "On")`, `RS(...)`).
    pub fn parse_type_attributes(&self, input: &str) -> Result<TypeAttributes> {
        validate_no_nul(input)?;
        let mut cursor = Cursor::new(input);
        let mut attr = TypeAttributes::default();
        cursor.skip_ws();
        if cursor.is_eof() {
            return Err(ApxError::parse(
                ErrorCode::InvalidAttribute,
                "empty type attribute list",
            ));
        }

        loop {
            cursor.skip_ws();
            if cursor.eat_str("VT") {
                cursor.skip_ws();
                let vt = parse_value_table(&mut cursor)?;
                attr.computations.push(Computation::ValueTable(vt));
            } else if cursor.eat_str("RS") {
                cursor.skip_ws();
                let rs = parse_rational_scaling(&mut cursor)?;
                attr.computations.push(Computation::RationalScaling(rs));
            } else {
                return Err(ApxError::parse(
                    ErrorCode::InvalidAttribute,
                    format!(
                        "expected 'VT(...)' or 'RS(...)' type attribute, found '{}'",
                        cursor.remaining()
                    ),
                ));
            }

            cursor.skip_ws();
            if cursor.is_eof() {
                break;
            }
            if !cursor.eat_char(',') {
                return Err(ApxError::parse(
                    ErrorCode::StrayCharactersAfterParse,
                    format!(
                        "expected ',' between type attributes, found '{}'",
                        cursor.remaining()
                    ),
                ));
            }
        }

        Ok(attr)
    }
}

fn parse_initializer_value(cursor: &mut Cursor<'_>) -> Result<Value> {
    cursor.skip_ws();
    match cursor.peek() {
        Some('{') => {
            cursor.next_char();
            cursor.skip_ws();
            if cursor.eat_char('}') {
                return Ok(Value::Array(Vec::new()));
            }
            let mut items = Vec::new();
            loop {
                items.push(parse_initializer_value(cursor)?);
                cursor.skip_ws();
                if cursor.eat_char(',') {
                    continue;
                }
                if cursor.eat_char('}') {
                    return Ok(Value::Array(items));
                }
                if cursor.is_eof() {
                    return Err(ApxError::parse(
                        ErrorCode::UnmatchedBrace,
                        "unterminated initializer list (expected '}')",
                    ));
                }
                return Err(ApxError::parse(
                    ErrorCode::Parse,
                    format!(
                        "expected ',' or '}}' in initializer list, found '{}'",
                        cursor.remaining()
                    ),
                ));
            }
        }
        Some('"') => Ok(Value::String(parse_json_string_literal(cursor)?)),
        Some('t') | Some('f') => parse_boolean_literal(cursor),
        Some('-') | Some('0'..='9') => parse_integer_value(cursor),
        Some(ch) => Err(ApxError::parse(
            ErrorCode::Parse,
            format!("unexpected character '{ch}' in initializer"),
        )),
        None => Err(ApxError::parse(
            ErrorCode::UnexpectedEnd,
            "unexpected end of initializer",
        )),
    }
}

fn parse_boolean_literal(cursor: &mut Cursor<'_>) -> Result<Value> {
    let remaining = cursor.remaining();
    if let Some(after) = remaining.strip_prefix("true")
        && !after.starts_with(is_ident_continue)
    {
        cursor.eat_str("true");
        return Ok(Value::Bool(true));
    }
    if let Some(after) = remaining.strip_prefix("false")
        && !after.starts_with(is_ident_continue)
    {
        cursor.eat_str("false");
        return Ok(Value::Bool(false));
    }
    Err(ApxError::parse(
        ErrorCode::Parse,
        format!(
            "invalid boolean literal starting at '{}'",
            cursor.remaining()
        ),
    ))
}

const fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn parse_value_table(cursor: &mut Cursor<'_>) -> Result<ValueTable> {
    if !cursor.eat_char('(') {
        return Err(ApxError::parse(ErrorCode::Parse, "expected '(' after 'VT'"));
    }

    let mut int_args: Vec<i64> = Vec::new();
    let mut values: Vec<String> = Vec::new();

    loop {
        cursor.skip_ws();
        match cursor.peek() {
            Some('"') => {
                values.push(parse_name_literal(cursor)?);
            }
            Some('-') | Some('0'..='9') => {
                if !values.is_empty() || int_args.len() >= 2 {
                    return Err(ApxError::parse(
                        ErrorCode::InvalidAttribute,
                        "unexpected integer argument in VT(...)",
                    ));
                }
                int_args.push(parse_i64(cursor)?);
            }
            _ => {
                return Err(ApxError::parse(
                    ErrorCode::Parse,
                    "expected integer or string label in VT(...)",
                ));
            }
        }

        cursor.skip_ws();
        if cursor.eat_char(',') {
            continue;
        }
        if cursor.eat_char(')') {
            break;
        }
        return Err(ApxError::parse(
            ErrorCode::Parse,
            "expected ',' or ')' in VT(...)",
        ));
    }

    if values.is_empty() {
        return Err(ApxError::parse(
            ErrorCode::InvalidAttribute,
            "VT(...) must contain at least one value label",
        ));
    }

    let count_minus_one =
        i64::try_from(values.len() - 1).map_err(|_| ApxError::Code(ErrorCode::NumberTooLarge))?;
    let (lower_limit, upper_limit) = match int_args.as_slice() {
        [] => (0, count_minus_one),
        [start] => {
            let end = start
                .checked_add(count_minus_one)
                .ok_or(ApxError::Code(ErrorCode::NumberTooLarge))?;
            (*start, end)
        }
        [lo, hi] => {
            if lo > hi {
                return Err(ApxError::value_range(format!(
                    "VT lower limit {lo} exceeds upper limit {hi}"
                )));
            }
            (*lo, *hi)
        }
        _ => unreachable!(),
    };

    Ok(ValueTable {
        lower_limit,
        upper_limit,
        values,
    })
}

fn parse_rational_scaling(cursor: &mut Cursor<'_>) -> Result<RationalScaling> {
    if !cursor.eat_char('(') {
        return Err(ApxError::parse(ErrorCode::Parse, "expected '(' after 'RS'"));
    }

    cursor.skip_ws();
    let lower_limit = parse_i64(cursor)?;
    expect_comma(cursor, "RS")?;

    cursor.skip_ws();
    let upper_limit = parse_i64(cursor)?;
    expect_comma(cursor, "RS")?;

    cursor.skip_ws();
    let offset = parse_f64(cursor)?;
    expect_comma(cursor, "RS")?;

    cursor.skip_ws();
    let numerator = parse_i64(cursor)?;
    expect_comma(cursor, "RS")?;

    cursor.skip_ws();
    let denominator = parse_i64(cursor)?;
    expect_comma(cursor, "RS")?;

    cursor.skip_ws();
    let unit = parse_json_string_literal(cursor)?;

    cursor.skip_ws();
    if !cursor.eat_char(')') {
        return Err(ApxError::parse(
            ErrorCode::Parse,
            "expected ')' closing RS(...)",
        ));
    }

    if lower_limit > upper_limit {
        return Err(ApxError::value_range(format!(
            "RS lower limit {lower_limit} exceeds upper limit {upper_limit}"
        )));
    }
    if denominator == 0 {
        return Err(ApxError::parse(
            ErrorCode::InvalidAttribute,
            "RS denominator must not be zero",
        ));
    }

    Ok(RationalScaling {
        lower_limit,
        upper_limit,
        offset,
        numerator,
        denominator,
        unit,
    })
}

fn expect_comma(cursor: &mut Cursor<'_>, context: &str) -> Result<()> {
    cursor.skip_ws();
    if !cursor.eat_char(',') {
        return Err(ApxError::parse(
            ErrorCode::Parse,
            format!("expected ',' in {context}(...)"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scalar_and_nested_initializers() {
        let p = AttributeParser::new();

        assert_eq!(p.parse_initializer("0").unwrap(), Value::Int(0));
        assert_eq!(p.parse_initializer("-1").unwrap(), Value::Int(-1));
        assert_eq!(
            p.parse_initializer("0xFFFFFFFF").unwrap(),
            Value::UInt(0xFFFF_FFFF)
        );
        assert_eq!(
            p.parse_initializer("-2147483648").unwrap(),
            Value::Int(i64::from(i32::MIN))
        );
        assert_eq!(p.parse_initializer(r#""""#).unwrap(), Value::from(""));
        assert_eq!(
            p.parse_initializer(r#""Malmö\nLine 2""#).unwrap(),
            Value::from("Malmö\nLine 2")
        );
        assert_eq!(p.parse_initializer("{}").unwrap(), Value::Array(vec![]));
        assert_eq!(p.parse_initializer("{3, 4}").unwrap(), Value::array([3, 4]));
        assert_eq!(
            p.parse_initializer("{ {0xFFFF, 0}, {0xFFFF, 0} }").unwrap(),
            Value::Array(vec![
                Value::array([0xFFFFu32, 0]),
                Value::array([0xFFFFu32, 0])
            ])
        );

        assert!(p.parse_initializer("-").is_err());
        assert_eq!(
            p.parse_initializer("123 extra").unwrap_err().error_code(),
            Some(ErrorCode::StrayCharactersAfterParse)
        );
        assert_eq!(
            p.parse_initializer("{1, 2").unwrap_err().error_code(),
            Some(ErrorCode::UnmatchedBrace)
        );
    }

    #[test]
    fn parses_boolean_initializer_literals_and_rejects_malformed() {
        let p = AttributeParser::new();

        assert_eq!(p.parse_initializer("false").unwrap(), Value::Bool(false));
        assert_eq!(p.parse_initializer("true").unwrap(), Value::Bool(true));
        assert_eq!(
            p.parse_initializer("{false, true, 0}").unwrap(),
            Value::Array(vec![Value::Bool(false), Value::Bool(true), Value::Int(0)])
        );

        let attr = p.parse_port_attributes("=false, P").unwrap();
        assert_eq!(attr.init_value, Some(Value::Bool(false)));
        assert!(attr.is_parameter);

        // Case-sensitive and whole-token matching (matches APX IDL v1.3 / c-apx)
        assert!(p.parse_initializer("TRUE").is_err());
        assert!(p.parse_initializer("FALSE").is_err());
        assert!(p.parse_initializer("True").is_err());
        assert!(p.parse_initializer("truefoo").is_err());
        assert!(p.parse_initializer("false_1").is_err());
    }

    #[test]
    fn parses_port_attributes_in_any_order() {
        let p = AttributeParser::new();

        let attr = p.parse_port_attributes("=1850, P").unwrap();
        assert_eq!(attr.init_value, Some(Value::Int(1850)));
        assert!(attr.is_parameter);
        assert_eq!(attr.queue_length, 0);

        let attr = p.parse_port_attributes("Q[16], ={}").unwrap();
        assert_eq!(attr.init_value, Some(Value::Array(vec![])));
        assert!(!attr.is_parameter);
        assert_eq!(attr.queue_length, 16);

        assert!(p.parse_port_attributes("Q[0]").is_err());
        assert!(p.parse_port_attributes("=1, =2").is_err());
        assert!(p.parse_port_attributes("=1,").is_err());
    }

    #[test]
    fn parses_value_tables_and_rational_scaling() {
        let p = AttributeParser::new();

        // 0-indexed VT
        let attrs = p
            .parse_type_attributes(r#"VT("Off", "On", "Error", "NotAvailable")"#)
            .unwrap();
        assert_eq!(
            attrs.computations,
            vec![Computation::ValueTable(ValueTable {
                lower_limit: 0,
                upper_limit: 3,
                values: vec![
                    "Off".into(),
                    "On".into(),
                    "Error".into(),
                    "NotAvailable".into()
                ],
            })]
        );

        // Negative offset VT
        let attrs = p
            .parse_type_attributes(r#"VT(-3, "Err3", "Err2", "Err1", "NoError")"#)
            .unwrap();
        assert_eq!(
            attrs.computations,
            vec![Computation::ValueTable(ValueTable {
                lower_limit: -3,
                upper_limit: 0,
                values: vec![
                    "Err3".into(),
                    "Err2".into(),
                    "Err1".into(),
                    "NoError".into()
                ],
            })]
        );

        // Combined RS + multiple range VTs (VehicleSpeed example from APX IDL v1.3 spec)
        let attrs = p
            .parse_type_attributes(
                r#"RS(0, 0xFDFF, 0, 1, 64, "km/h"), VT(0xFE00, 0xFEFF, "Error"), VT(0xFF00, 0xFFFF, "NotAvailable")"#,
            )
            .unwrap();
        assert_eq!(attrs.computations.len(), 3);
        assert_eq!(
            attrs.computations[0],
            Computation::RationalScaling(RationalScaling {
                lower_limit: 0,
                upper_limit: 0xFDFF,
                offset: 0.0,
                numerator: 1,
                denominator: 64,
                unit: "km/h".into(),
            })
        );
        assert_eq!(
            attrs.computations[1],
            Computation::ValueTable(ValueTable {
                lower_limit: 0xFE00,
                upper_limit: 0xFEFF,
                values: vec!["Error".into()],
            })
        );
        assert_eq!(
            attrs.computations[2],
            Computation::ValueTable(ValueTable {
                lower_limit: 0xFF00,
                upper_limit: 0xFFFF,
                values: vec!["NotAvailable".into()],
            })
        );

        // Reject denominator == 0 and empty VT
        assert!(
            p.parse_type_attributes(r#"RS(0, 100, 0, 1, 0, "m")"#)
                .is_err()
        );
        assert!(p.parse_type_attributes("VT(0, 1)").is_err());
    }
}
