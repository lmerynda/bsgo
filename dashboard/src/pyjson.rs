//! JSON text exactly as Python's `json.dumps` writes it, and Python number helpers.
//!
//! The HTTP API and the logs were written by Python; clients and stored files expect
//! its byte layout: `", "` and `": "` separators (or `","` with an indent), insertion
//! order, `repr` floats (`1.0`, `1e-05`, `1e+16`) and its string escapes.

use serde_json::Value;
use std::fmt::Write;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Escape every non-ASCII character as `\uXXXX` (Python's default).
    pub ensure_ascii: bool,
    /// Write `NaN`/`Infinity` instead of failing (Python's default). Values parsed by
    /// serde_json cannot hold them; this matters only for numbers built in Rust.
    pub allow_nan: bool,
    /// `indent=N`: newline per item, N spaces per level, `","` item separator.
    pub indent: Option<usize>,
}

/// `json.dumps(v, ensure_ascii=False, allow_nan=False)`: the API's bodies.
pub const API: Options = Options { ensure_ascii: false, allow_nan: false, indent: None };
/// `json.dumps(v)`: Python's defaults.
pub const DEFAULT: Options = Options { ensure_ascii: true, allow_nan: true, indent: None };

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NanError;

impl std::fmt::Display for NanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Out of range float values are not JSON compliant")
    }
}

impl std::error::Error for NanError {}

pub fn dumps(value: &Value, options: Options) -> Result<String, NanError> {
    let mut out = String::new();
    write_value(&mut out, value, options, 0)?;
    Ok(out)
}

/// The API's body bytes (`ensure_ascii=False, allow_nan=False`), UTF-8.
pub fn api_bytes(value: &Value) -> Result<Vec<u8>, NanError> {
    dumps(value, API).map(String::into_bytes)
}

fn newline(out: &mut String, options: Options, level: usize) {
    if let Some(indent) = options.indent {
        out.push('\n');
        for _ in 0..indent * level {
            out.push(' ');
        }
    }
}

fn write_value(out: &mut String, value: &Value, options: Options, level: usize) -> Result<(), NanError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => {
            if let Some(i) = number.as_i64() {
                write!(out, "{i}").unwrap();
            } else if let Some(u) = number.as_u64() {
                write!(out, "{u}").unwrap();
            } else {
                out.push_str(&float_text(number.as_f64().unwrap(), options.allow_nan)?);
            }
        }
        Value::String(text) => write_string(out, text, options.ensure_ascii),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return Ok(());
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(if options.indent.is_some() { "," } else { ", " });
                }
                newline(out, options, level + 1);
                write_value(out, item, options, level + 1)?;
            }
            newline(out, options, level);
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return Ok(());
            }
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push_str(if options.indent.is_some() { "," } else { ", " });
                }
                newline(out, options, level + 1);
                write_string(out, key, options.ensure_ascii);
                out.push_str(": ");
                write_value(out, item, options, level + 1)?;
            }
            newline(out, options, level);
            out.push('}');
        }
    }
    Ok(())
}

pub fn write_string(out: &mut String, text: &str, ensure_ascii: bool) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c if ensure_ascii && (c as u32) > 0x7e => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    write!(out, "\\u{:04x}", unit).unwrap();
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python's `repr(float)` as JSON writes it.
pub fn float_text(value: f64, allow_nan: bool) -> Result<String, NanError> {
    if !value.is_finite() {
        if !allow_nan {
            return Err(NanError);
        }
        return Ok(if value.is_nan() { "NaN" } else if value > 0.0 { "Infinity" } else { "-Infinity" }.into());
    }
    Ok(float_repr(value))
}

/// `repr(x)` for a finite float: shortest round-trip digits, fixed notation when the
/// decimal point position is in (-4, 16], else `d.ddde±XX`.
pub fn float_repr(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let sci = format!("{:e}", value.abs());
    let (mantissa, exponent) = sci.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let decpt = exponent + 1;
    let sign = if value < 0.0 { "-" } else { "" };
    if decpt <= -4 || decpt > 16 {
        let (head, tail) = digits.split_at(1);
        let mantissa = if tail.is_empty() { head.to_string() } else { format!("{head}.{tail}") };
        let exp_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{mantissa}e{exp_sign}{:02}", exponent.abs());
    }
    if decpt <= 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-decpt) as usize));
    }
    let decpt = decpt as usize;
    if digits.len() <= decpt {
        format!("{sign}{digits}{}.0", "0".repeat(decpt - digits.len()))
    } else {
        format!("{sign}{}.{}", &digits[..decpt], &digits[decpt..])
    }
}

/// Python's `round(x, ndigits)`: correctly rounded, ties to even on the exact value.
pub fn round_to(value: f64, ndigits: usize) -> f64 {
    if !value.is_finite() {
        return value;
    }
    format!("{value:.ndigits$}").parse().unwrap()
}

/// Python's `round(x)` (no ndigits): nearest integer, ties to even.
pub fn round_int(value: f64) -> i64 {
    value.round_ties_even() as i64
}

/// A JSON number holding a Python float (always written with a `.` or exponent).
pub fn float(value: f64) -> Value {
    serde_json::Number::from_f64(value).map(Value::Number).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_match_python_repr() {
        let cases = [
            (1.0, "1.0"), (0.1, "0.1"), (1e16, "1e+16"), (1e15, "1000000000000000.0"),
            (0.0001, "0.0001"), (0.00001, "1e-05"), (123.456, "123.456"), (-0.0, "-0.0"),
            (1.5e-7, "1.5e-07"), (2.5e300, "2.5e+300"), (-42.0, "-42.0"), (83998.093, "83998.093"),
            (1.7976931348623157e308, "1.7976931348623157e+308"), (5e-324, "5e-324"),
            (1234567890123456.7, "1234567890123456.8"), (12345678901234567.0, "1.2345678901234568e+16"),
        ];
        for (value, text) in cases {
            assert_eq!(float_repr(value), text, "repr({value})");
        }
    }

    #[test]
    fn layout_matches_python_dumps() {
        let value = json!({"b": [1, 2.0, null, true], "a": {"x": "é\n\"", "y": []}, "z": {}});
        assert_eq!(dumps(&value, API).unwrap(),
                   r#"{"b": [1, 2.0, null, true], "a": {"x": "é\n\"", "y": []}, "z": {}}"#);
        let bs = char::from(92);
        assert_eq!(dumps(&value, DEFAULT).unwrap(),
                   format!(r#"{{"b": [1, 2.0, null, true], "a": {{"x": "{bs}u00e9{bs}n{bs}"", "y": []}}, "z": {{}}}}"#));
        let indented = Options { indent: Some(2), ..DEFAULT };
        assert_eq!(dumps(&json!({"a": [1, {"b": 2}], "c": []}), indented).unwrap(),
                   "{\n  \"a\": [\n    1,\n    {\n      \"b\": 2\n    }\n  ],\n  \"c\": []\n}");
        assert_eq!(dumps(&json!("\u{1F600}\u{1}\u{7f}"), DEFAULT).unwrap(),
                   format!(r#""{bs}ud83d{bs}ude00{bs}u0001{bs}u007f""#));
    }

    #[test]
    fn nan_is_refused_for_the_api() {
        assert_eq!(float_text(f64::NAN, false), Err(NanError));
        assert_eq!(float_text(f64::INFINITY, true).unwrap(), "Infinity");
    }

    #[test]
    fn rounding_matches_python() {
        assert_eq!(round_to(0.125, 2), 0.12);
        assert_eq!(round_to(2.675, 2), 2.67);
        assert_eq!(round_to(0.375, 2), 0.38);
        assert_eq!(round_int(2.5), 2);
        assert_eq!(round_int(1.5), 2);
        assert_eq!(round_int(-0.5), 0);
        assert_eq!(round_to(83998.0934, 3), 83998.093);
    }
}

/// Python's `str(value)` for JSON-shaped values (`None`, `True`, `1.0`, `{'a': 1}`).
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => py_repr(other),
    }
}

/// Python's `repr(value)` for JSON-shaped values; tuples are not distinguished from lists.
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (_, Some(u)) => u.to_string(),
            _ => float_repr(n.as_f64().unwrap()),
        },
        Value::String(text) => str_repr(text),
        Value::Array(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!("{{{}}}", map.iter()
            .map(|(k, v)| format!("{}: {}", str_repr(k), py_repr(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// `repr(str)`: single quotes unless the text holds a single quote and no double quote.
pub fn str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => { out.push('\\'); out.push(c); }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => write!(out, "\\x{:02x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `json.dumps(v, separators=(",", ":"), ensure_ascii=..., allow_nan=...)`: no spaces.
pub fn dumps_compact(value: &Value, ensure_ascii: bool, allow_nan: bool) -> Result<String, NanError> {
    fn walk(out: &mut String, value: &Value, ensure_ascii: bool, allow_nan: bool) -> Result<(), NanError> {
        match value {
            Value::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    walk(out, item, ensure_ascii, allow_nan)?;
                }
                out.push(']');
            }
            Value::Object(map) => {
                out.push('{');
                for (index, (key, item)) in map.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write_string(out, key, ensure_ascii);
                    out.push(':');
                    walk(out, item, ensure_ascii, allow_nan)?;
                }
                out.push('}');
            }
            scalar => out.push_str(&dumps(scalar, Options { ensure_ascii, allow_nan, indent: None })?),
        }
        Ok(())
    }
    let mut out = String::new();
    walk(&mut out, value, ensure_ascii, allow_nan)?;
    Ok(out)
}
