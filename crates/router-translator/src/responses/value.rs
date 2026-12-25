//! jsonv-shaped value helpers mirroring the Go original's semantics.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::value::Value;

// ---------- jsonv-shaped helpers ----------

pub(crate) fn is_undef(value: &Value) -> bool {
    match value {
        Value::Undefined => true,
        Value::Object(members) => {
            members.len() == 1 && members[0].0 == "$undefined" && members[0].1 == Value::Bool(true)
        }
        _ => false,
    }
}

pub(crate) fn is_obj(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Undefined)
}

pub(crate) fn is_arr(value: &Value) -> bool {
    matches!(value, Value::Array(_))
}

pub(crate) fn get(value: &Value, key: &str) -> Value {
    match value {
        Value::Object(_) => value.get(key).cloned().unwrap_or(Value::Undefined),
        Value::Undefined if key == "$undefined" => Value::Bool(true),
        _ => Value::Undefined,
    }
}

pub(crate) fn has(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(_) => value.get(key).is_some(),
        Value::Undefined => key == "$undefined",
        _ => false,
    }
}

pub(crate) fn members(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(members) => members.clone(),
        Value::Undefined => vec![("$undefined".to_string(), Value::Bool(true))],
        _ => Vec::new(),
    }
}

pub(crate) fn items(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    }
}

/// jsonv `With`: existing key keeps its position (first match
/// replaced), new key appends; on a non-object only the new member
/// survives (an `undefined` keeps its `$undefined` member first).
pub(crate) fn with(value: &Value, key: &str, new: Value) -> Value {
    let mut out = members(value);
    if let Some(slot) = out.iter_mut().find(|(k, _)| k == key) {
        slot.1 = new;
    } else {
        out.push((key.to_string(), new));
    }
    Value::Object(out)
}

pub(crate) fn obj(members: Vec<(String, Value)>) -> Value {
    Value::Object(members)
}

pub(crate) fn mem(key: &str, value: Value) -> (String, Value) {
    (key.to_string(), value)
}

pub(crate) fn str_val(s: &str) -> Value {
    Value::String(s.to_string())
}

pub(crate) fn as_str(value: &Value) -> Option<&str> {
    value.as_str()
}

pub(crate) fn str_or<'a>(value: &'a Value, default: &'a str) -> &'a str {
    value.as_str().unwrap_or(default)
}

pub(crate) fn nullish(value: &Value) -> bool {
    matches!(value, Value::Null) || is_undef(value)
}

pub(crate) fn coalesce(a: Value, b: Value) -> Value {
    if nullish(&a) { b } else { a }
}

pub(crate) fn is_num(value: &Value) -> bool {
    matches!(value, Value::Number(_))
}

pub(crate) fn num_val(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

/// JS truthiness, as the Go original's `truthy` (undefined is an
/// object kind but falsy).
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Undefined => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(_) => {
            // Go checks AsFloat's ok: an overflowing literal
            // (1e999) parses to +Inf with an error, so it is falsy.
            let f = num_val(value);
            f != 0.0 && f.is_finite()
        }
        Value::Array(_) => true,
        Value::Object(_) => !is_undef(value),
    }
}

/// `jsonv.Parse` success shape: the value, or `None` on error.
pub(crate) fn parse_json(text: &str) -> Option<Value> {
    Value::parse(text).ok()
}

/// JS string length in UTF-16 code units.
pub(crate) fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// JS `String.prototype.slice` over UTF-16 units (lone surrogates
/// from a split pair become U+FFFD, as Go's `utf16.Decode`).
pub(crate) fn js_slice(s: &str, start: i64, end: i64) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let n = i64::try_from(units.len()).unwrap_or(i64::MAX);
    let mut start = start;
    let mut end = end;
    if start < 0 {
        start = (n + start).max(0);
    }
    if end < 0 {
        end = (n + end).max(0);
    }
    start = start.min(n);
    end = end.min(n);
    if end < start {
        end = start;
    }
    let start = usize::try_from(start).unwrap_or(0);
    let end = usize::try_from(end).unwrap_or(0);
    String::from_utf16_lossy(&units[start..end])
}

/// `Date.now().toString(36)`.
pub(crate) fn now_base36() -> String {
    base36_of(now_milli())
}

/// JS `JSON.stringify` for JSON-shaped values, as the Go original:
/// undefined members drop, undefined array items become `null`, and
/// U+2028/U+2029 come back unescaped.
pub(crate) fn js_stringify(value: &Value) -> String {
    if is_undef(value) {
        return "undefined".to_string();
    }
    strip_undef(value)
        .to_json_string()
        .replace("\\u2028", "\u{2028}")
        .replace("\\u2029", "\u{2029}")
}

pub(crate) fn strip_undef(value: &Value) -> Value {
    match value {
        Value::Object(_) => {
            if is_undef(value) {
                return value.clone();
            }
            obj(members(value)
                .into_iter()
                .filter(|(_, v)| !is_undef(v))
                .map(|(k, v)| (k, strip_undef(&v)))
                .collect())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| {
                    if is_undef(item) {
                        Value::Null
                    } else {
                        strip_undef(item)
                    }
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// JS `String.prototype.trim` character set, as the Go original.
pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| {
        matches!(
            c,
            ' ' | '\t'
                | '\n'
                | '\u{b}'
                | '\u{c}'
                | '\r'
                | '\u{a0}'
                | '\u{feff}'
                | '\u{1680}'
                | '\u{2000}'
                ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
        )
    })
}

/// JS template-string coercion `` `${v}` ``, as the Go original.
pub(crate) fn js_template(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(literal) => literal.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        Value::Undefined => "undefined".to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if nullish(item) {
                    String::new()
                } else {
                    js_template(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => {
            if is_undef(value) {
                "undefined".to_string()
            } else {
                "[object Object]".to_string()
            }
        }
    }
}

pub(crate) fn err_result(msg: &str) -> Value {
    obj(vec![
        mem("ok", Value::Bool(false)),
        mem("error", str_val(msg)),
    ])
}

/// Go `int64(float64)` on `amd64`/`arm64`: out-of-range and `NaN` convert
/// to `i64::MIN` (the indefinite value), unlike Rust's saturating
/// `as`.
pub(crate) fn go_int64(f: f64) -> i64 {
    if f.is_nan() || f >= 9_223_372_036_854_775_808.0 || f < -9_223_372_036_854_775_808.0 {
        i64::MIN
    } else {
        #[allow(clippy::cast_possible_truncation)]
        {
            f as i64
        }
    }
}

pub(crate) fn now_milli() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

static MINT_SEQ: AtomicU64 = AtomicU64::new(0);

/// `n` base36 chars from a splitmix64 stream seeded by time + a
/// process counter. The Go original slices `Math.random().toString(36)`
/// (usually `n` chars, occasionally fewer when the float terminates);
/// the shape is the same and recording normalized the values.
pub(crate) fn base36_rand(n: usize) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let seed = (now_milli().cast_unsigned())
        ^ MINT_SEQ
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut state = seed;
    let mut out = String::with_capacity(n);
    for _ in 0..n {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        out.push(DIGITS[(z % 36) as usize] as char);
    }
    out
}

pub(crate) fn random_id(prefix: &str) -> String {
    format!("{prefix}_{}", base36_rand(10))
}

pub(crate) fn base36_of(mut n: i64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".to_string();
    }
    let negative = n < 0;
    let mut out = Vec::new();
    while n != 0 {
        out.push(DIGITS[usize::try_from((n % 36).unsigned_abs()).unwrap_or(0)]);
        n /= 36;
    }
    if negative {
        out.push(b'-');
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}
