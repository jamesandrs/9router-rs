//! Stored configuration (`<data_dir>/config.json`): load,
//! normalize and atomic write. The schema, defaults and
//! normalization are 9router-rs's own (U1 decoupling: no
//! other router's config file is read or imported; an
//! already-written `config.json` in the data dir loads
//! unchanged). Unknown fields survive in
//! [`StoredConfig::raw`]; unknown plugin entries
//! (`serena`, `antislop`, …) are dropped by
//! [`normalize_plugins`] on load and stripped on save.
//! Wiring (which fields take effect, env precedence) lives in
//! `Config::from_env`; this module is the recorded behavior only.
//! Go `encoding/json` semantics are reproduced where observable:
//! syntax validated before decoding, struct fields matched
//! case-insensitively with last match winning, `any` numbers
//! keeping `±Inf` on overflow while the decode reports an error
//! some callers check and some ignore, HTML-escaping marshal with
//! sorted map keys.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

pub const DEFAULT_BODY_BYTES: i64 = 10 * 1024 * 1024;
pub const MIN_BODY_BYTES: i64 = 1024 * 1024;
pub const MAX_BODY_BYTES: i64 = 256 * 1024 * 1024;
pub const MAX_RETRIES_LIMIT: i64 = 10;
pub const MAX_TIMEOUT_SECONDS_LIMIT: i64 = 300;
pub const MAX_COMBOS: usize = 50;
pub const MAX_COMBO_MODELS: usize = 20;

/// A JSON value in the shape the Go cores see: object members in
/// source order with duplicates kept (jsonv), number literals
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number {
        literal: String,
        value: f64,
    },
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
    /// Verbatim JSON bytes (`json.RawMessage`); never produced by
    /// the parser, marshals compacted with HTML escaping.
    Raw(Vec<u8>),
}

impl Json {
    /// First member with this exact key (jsonv `Get`), if an object.
    #[must_use]
    pub fn get_first(&self, key: &str) -> Option<&Json> {
        self.members()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// Last member with this exact key (`map[string]any` decode).
    #[must_use]
    pub fn get_last(&self, key: &str) -> Option<&Json> {
        self.members()
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// Last member matching a struct field name as `encoding/json`
    /// matches: exact or case-folded, last match wins.
    #[must_use]
    pub fn get_field_folded(&self, field: &str) -> Option<&Json> {
        self.members()
            .iter()
            .rev()
            .find(|(k, _)| fold_eq(k, field))
            .map(|(_, v)| v)
    }

    fn members(&self) -> &[(String, Json)] {
        match self {
            Json::Object(members) => members,
            _ => &[],
        }
    }

    /// The jsonv undefined marker `{"$undefined":true}`.
    #[must_use]
    pub fn is_undefined(&self) -> bool {
        matches!(self, Json::Object(m) if m.len() == 1
            && m[0].0 == "$undefined" && m[0].1 == Json::Bool(true))
    }

    fn has_overflow(&self) -> bool {
        match self {
            Json::Number { value, .. } => value.is_infinite(),
            Json::Array(items) => items.iter().any(Json::has_overflow),
            Json::Object(members) => members.iter().any(|(_, v)| v.has_overflow()),
            _ => false,
        }
    }
}

/// Go `encoding/json` field-name folding: ASCII case-insensitive,
/// plus `ſ` folding to `s` and the Kelvin sign to `k`.
fn fold_eq(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        match c {
            'ſ' => 's',
            '\u{212a}' => 'k',
            _ => c.to_ascii_lowercase(),
        }
    }
    a.chars().count() == b.chars().count()
        && a.chars().zip(b.chars()).all(|(x, y)| fold(x) == fold(y))
}

/// Nesting cap. Go's scanner allows 10000; config files are shallow
/// and a lower cap keeps a hostile file off the stack. Inputs past
const MAX_DEPTH: usize = 512;

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

/// JSON syntax error; nothing is decoded, matching
/// `json.Unmarshal`'s validate-first behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonParseError;

impl std::fmt::Display for JsonParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid JSON")
    }
}

impl std::error::Error for JsonParseError {}

/// Parse JSON the way Go `encoding/json` accepts it, preserving
/// member order, duplicates and number literals. Invalid UTF-8 in
/// # Errors
/// Returns [`JsonParseError`] on any syntax error.
pub fn parse_json(data: &[u8]) -> Result<Json, JsonParseError> {
    let mut parser = Parser { data, pos: 0 };
    parser.ws();
    let value = parser.value(0).map_err(|()| JsonParseError)?;
    parser.ws();
    if parser.pos != data.len() {
        return Err(JsonParseError);
    }
    Ok(value)
}

/// Parse a top-level object keeping each member's raw value bytes
/// (last duplicate wins), for [`StoredConfig::raw`].
fn parse_object_raw(data: &[u8]) -> Result<Vec<(String, Json, Vec<u8>)>, ()> {
    let mut parser = Parser { data, pos: 0 };
    parser.ws();
    if parser.bump() != Some(b'{') {
        return Err(());
    }
    let mut members = Vec::new();
    parser.ws();
    if parser.peek() == Some(b'}') {
        parser.pos += 1;
    } else {
        loop {
            parser.ws();
            let key = parser.string()?;
            parser.ws();
            if parser.bump() != Some(b':') {
                return Err(());
            }
            parser.ws();
            let start = parser.pos;
            let value = parser.value(1)?;
            let raw = data[start..parser.pos].to_vec();
            members.push((key, value, raw));
            if parser.separator(b'}')? {
                break;
            }
        }
    }
    parser.ws();
    if parser.pos != data.len() {
        return Err(());
    }
    Ok(members)
}

/// Decode one char from the front of `bytes` the way Go decodes
/// string bytes: a valid UTF-8 char, else U+FFFD consuming one
/// byte. Returns the char and bytes consumed.
fn decode_char(bytes: &[u8]) -> (char, usize) {
    let valid = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => std::str::from_utf8(&bytes[..err.valid_up_to()]).unwrap_or(""),
    };
    match valid.chars().next() {
        Some(ch) => (ch, ch.len_utf8()),
        None => ('\u{fffd}', 1),
    }
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, ()> {
        if depth > MAX_DEPTH {
            return Err(());
        }
        match self.peek().ok_or(())? {
            b'{' => {
                self.pos += 1;
                let mut members = Vec::new();
                self.ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(Json::Object(members));
                }
                loop {
                    self.ws();
                    let key = self.string()?;
                    self.ws();
                    if self.bump() != Some(b':') {
                        return Err(());
                    }
                    self.ws();
                    let value = self.value(depth + 1)?;
                    members.push((key, value));
                    if self.separator(b'}')? {
                        break;
                    }
                }
                Ok(Json::Object(members))
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                loop {
                    self.ws();
                    items.push(self.value(depth + 1)?);
                    if self.separator(b']')? {
                        break;
                    }
                }
                Ok(Json::Array(items))
            }
            b'"' => Ok(Json::String(self.string()?)),
            b't' => self.literal(b"true", Json::Bool(true)),
            b'f' => self.literal(b"false", Json::Bool(false)),
            b'n' => self.literal(b"null", Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(()),
        }
    }

    /// After an element: `,` continues, `close` ends (true).
    fn separator(&mut self, close: u8) -> Result<bool, ()> {
        self.ws();
        match self.bump() {
            Some(b',') => Ok(false),
            Some(byte) if byte == close => Ok(true),
            _ => Err(()),
        }
    }

    fn literal(&mut self, text: &[u8], value: Json) -> Result<Json, ()> {
        if self.data[self.pos..].starts_with(text) {
            self.pos += text.len();
            Ok(value)
        } else {
            Err(())
        }
    }

    fn number(&mut self) -> Result<Json, ()> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek().ok_or(())? {
            b'0' => self.pos += 1,
            b'1'..=b'9' => self.digits(),
            _ => return Err(()),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(());
            }
            self.digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(());
            }
            self.digits();
        }
        let literal = std::str::from_utf8(&self.data[start..self.pos])
            .map_err(|_| ())?
            .to_string();
        // Overflow keeps ±Inf, underflow keeps 0, as Go stores into
        // `any`; the decode error is the caller's to check via the
        // infinite value.
        let value: f64 = literal.parse().unwrap_or(f64::NAN);
        Ok(Json::Number { literal, value })
    }

    fn digits(&mut self) {
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
    }

    fn string(&mut self) -> Result<String, ()> {
        if self.bump() != Some(b'"') {
            return Err(());
        }
        let mut out = String::new();
        loop {
            let byte = self.bump().ok_or(())?;
            match byte {
                b'"' => return Ok(out),
                b'\\' => self.escape(&mut out)?,
                0x00..=0x1f => return Err(()),
                _ if byte < 0x80 => out.push(byte as char),
                _ => {
                    let (ch, len) = decode_char(&self.data[self.pos - 1..]);
                    out.push(ch);
                    self.pos += len - 1;
                }
            }
        }
    }

    fn escape(&mut self, out: &mut String) -> Result<(), ()> {
        match self.bump().ok_or(())? {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{8}'),
            b'f' => out.push('\u{c}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
                let first = self.hex4()?;
                if (0xd800..0xdc00).contains(&first) {
                    // High surrogate: combine with a following
                    // \uDC00-\uDFFF, else U+FFFD (Go behavior; a
                    // non-pair escape is then decoded on its own).
                    let save = self.pos;
                    if self.bump() == Some(b'\\') && self.peek() == Some(b'u') {
                        self.pos += 1;
                        if let Ok(second) = self.hex4()
                            && (0xdc00..0xe000).contains(&second)
                        {
                            let c = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                            out.push(char::from_u32(c).unwrap_or('\u{fffd}'));
                            return Ok(());
                        }
                    }
                    self.pos = save;
                    out.push('\u{fffd}');
                } else if (0xdc00..0xe000).contains(&first) {
                    out.push('\u{fffd}');
                } else {
                    out.push(char::from_u32(first).unwrap_or('\u{fffd}'));
                }
            }
            _ => return Err(()),
        }
        Ok(())
    }

    fn hex4(&mut self) -> Result<u32, ()> {
        let mut value = 0u32;
        for _ in 0..4 {
            let digit = match self.bump().ok_or(())? {
                b @ b'0'..=b'9' => u32::from(b - b'0'),
                b @ b'a'..=b'f' => u32::from(b - b'a') + 10,
                b @ b'A'..=b'F' => u32::from(b - b'A') + 10,
                _ => return Err(()),
            };
            value = value * 16 + digit;
        }
        Ok(value)
    }
}

/// Retry policy (`routing.Retry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Retry {
    pub max_retries: i64,
    pub max_timeout_seconds: i64,
}

/// Default retry policy: 2 retries, 15s per attempt.
pub const DEFAULT_RETRY: Retry = Retry {
    max_retries: 2,
    max_timeout_seconds: 15,
};

/// One model combo: a named failover list (`routing.Combo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Combo {
    pub name: String,
    pub models: Vec<String>,
}

/// The model id a combo is requested and listed as.
#[must_use]
pub fn combo_id(name: &str) -> String {
    format!("combo/{name}")
}

/// One token-saver plugin toggle (`plugins.Plugin`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plugin {
    pub enabled: bool,
    pub level: String,
}

/// Plugin toggles (`plugins.Config`); all off by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginsConfig {
    pub rtk: Plugin,
    pub caveman: Plugin,
    pub ponytail: Plugin,
    pub adhd: Plugin,
}

/// Security policy (`security.Config`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityConfig {
    pub mode: String,
    pub allowed_upstreams: Vec<String>,
    pub allow_cross_provider_failover: bool,
    pub dlp: String,
}

impl SecurityConfig {
    #[must_use]
    pub fn strict(&self) -> bool {
        self.mode == "strict"
    }
}

/// A user-configured local upstream (`config.LocalUpstream`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalUpstream {
    pub name: String,
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key: String,
}

/// The stored config file, normalized (`config.Config`). `raw`
/// holds the unparsed top-level object so unknown fields survive a
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredConfig {
    pub port: i64,
    pub bind: String,
    pub refresh_interval_ms: i64,
    pub security: SecurityConfig,
    #[serde(skip_serializing_if = "i64_is_zero")]
    pub max_body_bytes: i64,
    pub local_upstreams: Vec<LocalUpstream>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kilo_api_key: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kilo_models: Vec<String>,
    pub retry: Retry,
    pub combos: Vec<Combo>,
    pub plugins: PluginsConfig,
    #[serde(skip)]
    pub raw: Option<BTreeMap<String, Vec<u8>>>,
    /// Vault resolution state (1b): counts/errors for doctor
    /// and status; never serialized, never secret material.
    #[serde(skip)]
    pub vault: VaultState,
}

/// Vault slot counts + named errors after boot resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultState {
    pub enabled: bool,
    /// Previous master only: can open, cannot seal.
    pub previous_only: bool,
    pub malformed: Option<String>,
    pub sealed: usize,
    pub plaintext: usize,
    pub migrated: usize,
    pub errors: Vec<String>,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde skip_serializing_if shape
fn i64_is_zero(value: &i64) -> bool {
    *value == 0
}

/// Default stored config. Stored port/bind defaults match
/// the effective bind; the effective
#[must_use]
pub fn default_config() -> StoredConfig {
    StoredConfig {
        port: 20128,
        bind: "127.0.0.1".to_string(),
        refresh_interval_ms: 30 * 60_000,
        security: default_security(),
        max_body_bytes: DEFAULT_BODY_BYTES,
        local_upstreams: Vec::new(),
        kilo_api_key: String::new(),
        kilo_models: Vec::new(),
        retry: DEFAULT_RETRY,
        combos: Vec::new(),
        plugins: normalize_plugins(None),
        raw: None,
        vault: VaultState::default(),
    }
}

fn default_security() -> SecurityConfig {
    SecurityConfig {
        mode: "normal".to_string(),
        allowed_upstreams: Vec::new(),
        allow_cross_provider_failover: true,
        dlp: "redact".to_string(),
    }
}

/// Go `int(float64)` on 64-bit platforms: truncation in range,
/// `i64::MIN` for `NaN` and out-of-range values.
#[allow(clippy::cast_possible_truncation)] // Go int(float64) truncation
fn go_int(value: f64) -> i64 {
    if value.is_nan()
        || value >= 9_223_372_036_854_775_808.0
        || value < -9_223_372_036_854_775_808.0
    {
        i64::MIN
    } else {
        value as i64
    }
}

/// Go `strconv.ParseFloat` as `json.Number.Float64` uses it:
/// decimal and hex floats, `inf`/`infinity`/`nan`, Go-literal
fn go_parse_float(text: &str) -> Option<f64> {
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let (sign, rest) = match lower.strip_prefix(['+', '-']) {
        Some(rest) => (if lower.starts_with('-') { -1.0 } else { 1.0 }, rest),
        None => (1.0, lower.as_str()),
    };
    match rest {
        "inf" | "infinity" => return Some(sign * f64::INFINITY),
        // Go accepts "nan" only unsigned.
        "nan" if !lower.starts_with(['+', '-']) => return Some(f64::NAN),
        "nan" => return None,
        _ => {}
    }
    // Underscores only between digits (or right after 0x), as in Go
    // literals; validate before stripping.
    let bytes = text.as_bytes();
    let alnum = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_alphanumeric);
    if bytes
        .iter()
        .enumerate()
        .any(|(i, &b)| b == b'_' && !(i > 0 && alnum(i - 1) && alnum(i + 1)))
    {
        return None;
    }
    let cleaned: String = text.chars().filter(|&c| c != '_').collect();
    let value = if let Some(hex) = strip_hex_prefix(&cleaned) {
        parse_hex_float(hex, sign)?
    } else {
        // Rust accepts "inf"/"nan" spellings Go rejects here (the
        // exact forms returned above) and rejects Go's hex; the
        // remaining grammar overlaps. Reject stray letters first.
        if !cleaned
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
        {
            return None;
        }
        cleaned.parse::<f64>().ok()?
    };
    // Range error is overflow only; underflow to a denormal or
    // zero is not an error in Go.
    if value.is_infinite() {
        return None;
    }
    Some(value)
}

fn strip_hex_prefix(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(['+', '-']).unwrap_or(text);
    rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X"))
}

/// Hex float `0x<hex>[.<hex>]p<exp>` (the `p` exponent is required).
fn parse_hex_float(hex: &str, sign: f64) -> Option<f64> {
    let (mantissa, exponent) = hex.split_once(['p', 'P'])?;
    let exponent: i32 = exponent.parse().ok()?;
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int, frac)) => (int, frac),
        None => (mantissa, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if !int_part.chars().all(|c| c.is_ascii_hexdigit())
        || !frac_part.chars().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    let mut value = 0.0f64;
    for c in int_part.chars() {
        value = value * 16.0 + f64::from(c.to_digit(16)?);
    }
    let mut scale = 1.0f64 / 16.0;
    for c in frac_part.chars() {
        value += f64::from(c.to_digit(16)?) * scale;
        scale /= 16.0;
    }
    Some(sign * value * 2f64.powi(exponent))
}

/// Go `strings.TrimSpace` (Unicode whitespace).
fn trim_space(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace())
}

fn clamp_int(value: Option<&Json>, fallback: i64, min: i64, max: i64) -> i64 {
    let number = match value {
        Some(Json::Number { value, .. }) => Some(*value),
        Some(Json::String(text)) => go_parse_float(text),
        _ => None,
    };
    let Some(number) = number else {
        return fallback;
    };
    let rounded = go_int(number.round());
    rounded.clamp(min, max)
}

/// Clamp retry settings to their limits (`routing.NormalizeRetry`).
/// `None` is an absent field; a non-object value yields defaults.
#[must_use]
pub fn normalize_retry(raw: Option<&Json>) -> Retry {
    let field = |name: &str| raw.and_then(|value| value.get_field_folded(name));
    Retry {
        max_retries: clamp_int(
            field("maxRetries"),
            DEFAULT_RETRY.max_retries,
            0,
            MAX_RETRIES_LIMIT,
        ),
        max_timeout_seconds: clamp_int(
            field("maxTimeoutSeconds"),
            DEFAULT_RETRY.max_timeout_seconds,
            0,
            MAX_TIMEOUT_SECONDS_LIMIT,
        ),
    }
}

/// Combo names become model ids; keep them id-safe
/// (`routing.ComboNameRE` on the trimmed name).
fn combo_name_valid(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Drop invalid/duplicate combos and empty model lists, dedupe
/// model ids, cap counts (`routing.NormalizeCombos`). A decode
#[must_use]
pub fn normalize_combos(raw: Option<&Json>) -> Vec<Combo> {
    let Some(Json::Array(entries)) = raw else {
        return Vec::new();
    };
    // Typed decode first: any error discards everything.
    let mut decoded: Vec<(Option<&Json>, Option<&Vec<Json>>)> = Vec::new();
    for entry in entries {
        match entry {
            Json::Null => decoded.push((None, None)),
            Json::Object(_) => {
                let name = entry.get_field_folded("name");
                if name.is_some_and(Json::has_overflow) {
                    return Vec::new();
                }
                let models = match entry.get_field_folded("models") {
                    None | Some(Json::Null) => None,
                    Some(Json::Array(items)) => {
                        if items.iter().any(Json::has_overflow) {
                            return Vec::new();
                        }
                        Some(items)
                    }
                    Some(_) => return Vec::new(),
                };
                decoded.push((name, models));
            }
            _ => return Vec::new(),
        }
    }
    let mut combos: Vec<Combo> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (name, models) in decoded {
        let Some(Json::String(name)) = name else {
            continue;
        };
        let clean_name = trim_space(name);
        if !combo_name_valid(clean_name) {
            continue;
        }
        let Some(models) = models else {
            continue;
        };
        if seen.iter().any(|s| s.eq_ignore_ascii_case(clean_name)) {
            continue;
        }
        let mut clean_models: Vec<String> = Vec::new();
        for model in models {
            let Json::String(model) = model else {
                continue;
            };
            let trimmed = trim_space(model);
            if trimmed.is_empty() || clean_models.iter().any(|m| m == trimmed) {
                continue;
            }
            clean_models.push(trimmed.to_string());
            if clean_models.len() >= MAX_COMBO_MODELS {
                break;
            }
        }
        if clean_models.is_empty() {
            continue;
        }
        seen.push(clean_name.to_string());
        combos.push(Combo {
            name: clean_name.to_string(),
            models: clean_models,
        });
        if combos.len() >= MAX_COMBOS {
            break;
        }
    }
    combos
}

/// Fill plugin defaults: every plugin off/`full` unless explicitly
/// enabled (`plugins.Normalize`, config only). Unknown keys are
#[must_use]
pub fn normalize_plugins(raw: Option<&Json>) -> PluginsConfig {
    let style = |key: &str| -> Plugin {
        let entry = raw.and_then(|value| value.get_field_folded(key));
        let enabled = entry
            .and_then(|value| value.get_field_folded("enabled"))
            .is_some_and(|value| *value == Json::Bool(true));
        // Caveman also carries the wenyan levels the dashboard
        // offers (T1a); dropping them silently rewrote the
        // operator's pick to full.
        let level = match entry.and_then(|value| value.get_field_folded("level")) {
            Some(Json::String(level))
                if matches!(level.as_str(), "lite" | "full" | "ultra")
                    || (key == "caveman"
                        && matches!(
                            level.as_str(),
                            "wenyan-lite" | "wenyan" | "wenyan-full" | "wenyan-ultra"
                        )) =>
            {
                level.clone()
            }
            _ => "full".to_string(),
        };
        Plugin { enabled, level }
    };
    PluginsConfig {
        rtk: style("rtk"),
        caveman: style("caveman"),
        ponytail: style("ponytail"),
        adhd: style("adhd"),
    }
}

fn normalized_mode(value: Option<&Json>) -> Option<String> {
    match value {
        Some(Json::String(text)) => Some(trim_space(text).to_ascii_lowercase()),
        _ => None,
    }
}

/// Normalize the security config (`security.NormalizeConfig` via
/// `normalizeSecurityConfig`): strict only when explicitly set,
#[must_use]
pub fn normalize_security(raw: Option<&Json>) -> SecurityConfig {
    let field = |name: &str| raw.and_then(|value| value.get_last(name));
    let mode = if normalized_mode(field("mode")).as_deref() == Some("strict") {
        "strict"
    } else {
        "normal"
    };
    let mut allowed: Vec<String> = Vec::new();
    if let Some(Json::Array(items)) = field("allowedUpstreams") {
        for item in items {
            let Json::String(item) = item else {
                continue;
            };
            let trimmed = trim_space(item);
            if trimmed.is_empty() || allowed.iter().any(|a| a == trimmed) {
                continue;
            }
            allowed.push(trimmed.to_string());
        }
    }
    let mut failover = mode != "strict";
    if failover && field("allowCrossProviderFailover") == Some(&Json::Bool(false)) {
        failover = false;
    }
    let dlp = if normalized_mode(field("dlp")).as_deref() == Some("block") {
        "block"
    } else {
        "redact"
    };
    SecurityConfig {
        mode: mode.to_string(),
        allowed_upstreams: allowed,
        allow_cross_provider_failover: failover,
        dlp: dlp.to_string(),
    }
}

fn to_number(value: Option<&Json>) -> Option<f64> {
    match value {
        Some(Json::Number { value, .. }) if value.is_finite() => Some(*value),
        Some(Json::String(text)) => go_parse_float(text),
        _ => None,
    }
}

/// Normalize a body-size cap (`config.NormalizeBodyBytes`): numbers
/// and numeric strings, rounded and clamped; anything else the
#[must_use]
pub fn normalize_body_bytes(value: Option<&Json>) -> i64 {
    let Some(number) = to_number(value) else {
        return DEFAULT_BODY_BYTES;
    };
    if number <= 0.0 {
        return DEFAULT_BODY_BYTES;
    }
    go_int(number.round()).clamp(MIN_BODY_BYTES, MAX_BODY_BYTES)
}

fn clean_strings(values: &[Json]) -> Vec<String> {
    values
        .iter()
        .filter_map(|value| match value {
            Json::String(text) if !trim_space(text).is_empty() => {
                Some(trim_space(text).to_string())
            }
            _ => None,
        })
        .collect()
}

/// Typed `*float64` field decode: absent/null is `None`, a finite
/// number is the value, anything else (overflow included) errors.
fn typed_number(value: Option<&Json>, invalid: &mut bool) -> Option<f64> {
    match value {
        None | Some(Json::Null) => None,
        Some(Json::Number { value, .. }) if value.is_finite() => Some(*value),
        Some(_) => {
            *invalid = true;
            None
        }
    }
}

/// Typed `*string` field decode, likewise.
fn typed_string(value: Option<&Json>, invalid: &mut bool) -> Option<String> {
    match value {
        None | Some(Json::Null) => None,
        Some(Json::String(text)) => Some(text.clone()),
        Some(_) => {
            *invalid = true;
            None
        }
    }
}

/// Flat dashboard plugin keys win per-plugin over the
/// nested `plugins` object; absent flat = nested/off
/// (every plugin defaults off).
fn apply_flat_plugins(object: &Json, plugins: &mut PluginsConfig) {
    let field = |name: &str| object.get_field_folded(name);
    let flat = |enabled_key: &str, level_key: &str, plugin: &mut Plugin, rtk: bool| {
        if let Some(Json::Bool(enabled)) = field(enabled_key) {
            plugin.enabled = *enabled;
        }
        if let Some(Json::String(level)) = field(level_key) {
            plugin.level = match (rtk, level.as_str()) {
                (true, "minimal") => "lite".to_string(),
                (true, "standard") => "full".to_string(),
                (true, "aggressive") => "ultra".to_string(),
                (_, "lite" | "full" | "ultra") => level.clone(),
                // Caveman wenyan levels (T1a dashboard parity).
                (false, "wenyan-lite" | "wenyan" | "wenyan-full" | "wenyan-ultra")
                    if level_key == "cavemanLevel" =>
                {
                    level.clone()
                }
                _ => plugin.level.clone(),
            };
        }
    };
    flat("rtkEnabled", "rtkIntensity", &mut plugins.rtk, true);
    flat(
        "cavemanEnabled",
        "cavemanLevel",
        &mut plugins.caveman,
        false,
    );
    flat(
        "ponytailEnabled",
        "ponytailLevel",
        &mut plugins.ponytail,
        false,
    );
    flat("adhdEnabled", "adhdLevel", &mut plugins.adhd, false);
}

/// Load and normalize config file content (`config.Load` with the
/// file content injected). `None` is a missing/unreadable file:
#[must_use]
pub fn load_from_bytes(content: Option<&[u8]>) -> (StoredConfig, bool) {
    let Some(content) = content else {
        return (default_config(), false);
    };
    let Ok(members) = parse_object_raw(content) else {
        return (default_config(), true);
    };
    let mut raw_map: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (key, _, raw) in &members {
        raw_map.insert(key.clone(), raw.clone());
    }
    let object = Json::Object(
        members
            .into_iter()
            .map(|(key, value, _)| (key, value))
            .collect(),
    );
    let field = |name: &str| object.get_field_folded(name);

    // Typed decode (`rawConfig`): a type or overflow error in a
    // decoded position invalidates the whole file. The raw-message
    // fields (security/retry/combos/plugins) and unknown fields
    // are not decoded here and cannot error.
    let mut invalid = false;
    let port = typed_number(field("port"), &mut invalid);
    let bind = typed_string(field("bind"), &mut invalid);
    let refresh = typed_number(field("refreshIntervalMs"), &mut invalid);
    if field("maxBodyBytes").is_some_and(Json::has_overflow)
        || field("kiloApiKey").is_some_and(Json::has_overflow)
    {
        invalid = true;
    }
    let mut local_upstreams = None;
    match field("localUpstreams") {
        None | Some(Json::Null) => {}
        Some(Json::Array(items)) => {
            let mut decoded = Vec::new();
            for item in items {
                match item {
                    Json::Null => decoded.push(LocalUpstream::default()),
                    Json::Object(_) => decoded.push(LocalUpstream {
                        name: typed_string(item.get_field_folded("name"), &mut invalid)
                            .unwrap_or_default(),
                        base_url: typed_string(item.get_field_folded("baseUrl"), &mut invalid)
                            .unwrap_or_default(),
                        api_key: typed_string(item.get_field_folded("apiKey"), &mut invalid)
                            .unwrap_or_default(),
                    }),
                    _ => invalid = true,
                }
            }
            local_upstreams = Some(decoded);
        }
        Some(_) => invalid = true,
    }
    let mut kilo_models = None;
    match field("kiloModels") {
        None | Some(Json::Null) => {}
        Some(Json::Array(items)) => {
            if items.iter().any(Json::has_overflow) {
                invalid = true;
            }
            kilo_models = Some(items.clone());
        }
        Some(_) => invalid = true,
    }
    if invalid {
        let mut config = default_config();
        config.raw = Some(raw_map);
        return (config, true);
    }

    let mut config = default_config();
    config.raw = Some(raw_map);
    if let Some(port) = port {
        config.port = go_int(port);
    }
    if let Some(bind) = bind {
        config.bind = bind;
    }
    if let Some(refresh) = refresh {
        config.refresh_interval_ms = go_int(refresh);
    }
    config.security = normalize_security(field("security"));
    config.max_body_bytes = normalize_body_bytes(field("maxBodyBytes"));
    if let Some(upstreams) = local_upstreams {
        config.local_upstreams = upstreams;
    }
    if let Some(Json::String(key)) = field("kiloApiKey")
        && !trim_space(key).is_empty()
    {
        config.kilo_api_key = trim_space(key).to_string();
    }
    if let Some(models) = kilo_models {
        config.kilo_models = clean_strings(&models);
    }
    config.retry = normalize_retry(field("retry"));
    config.combos = normalize_combos(field("combos"));
    config.plugins = normalize_plugins(field("plugins"));
    apply_flat_plugins(&object, &mut config.plugins);
    (config, false)
}

/// Load `<path>` if it can be read; a missing or unreadable file
/// is defaults, not invalid (`config.Load`).
#[must_use]
pub fn load_file(path: &Path) -> (StoredConfig, bool) {
    match std::fs::read(path) {
        Ok(content) => load_from_bytes(Some(&content)),
        Err(_) => load_from_bytes(None),
    }
}

impl StoredConfig {
    /// Whether the file explicitly set this field (folded match),
    /// for wiring precedence: stored defaults must not move the
    /// effective bind when the file never mentioned it.
    #[must_use]
    pub fn file_sets(&self, field: &str) -> bool {
        self.raw
            .as_ref()
            .is_some_and(|raw| raw.keys().any(|key| fold_eq(key, field)))
    }
}

/// JSON string escaping, Go `encoding/json` style; `html` adds
/// the `<`/`>`/`&` escapes (marshal) vs jsonv's raw form.
fn append_json_string(out: &mut String, text: &str, html: bool) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' if !html => out.push_str("\\b"),
            '\u{c}' if !html => out.push_str("\\f"),
            '<' if html => out.push_str("\\u003c"),
            '>' if html => out.push_str("\\u003e"),
            '&' if html => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Go `encoding/json` float64 formatting: shortest round-trip,
/// exponent form outside `[1e-6, 1e21)`.
fn go_json_float(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_string()
        } else {
            "0".to_string()
        };
    }
    let abs = value.abs();
    if !(1e-6..1e21).contains(&abs) {
        // Rust LowerExp is shortest round-trip like Go's; Go keeps
        // the exponent sign and drops its leading zero.
        let text = format!("{value:e}");
        let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
        let exponent: i32 = exponent.parse().unwrap_or(0);
        return format!("{mantissa}e{exponent:+}");
    }
    format!("{value}")
}

/// Compact a raw JSON message the way `json.RawMessage` marshals:
/// whitespace removed, HTML characters escaped inside strings,
fn compact_raw(raw: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    let mut in_string = false;
    while i < raw.len() {
        let byte = raw[i];
        if in_string {
            match byte {
                b'"' => {
                    in_string = false;
                    out.push('"');
                    i += 1;
                }
                b'\\' if i + 1 < raw.len() => {
                    out.push('\\');
                    out.push(raw[i + 1] as char);
                    i += 2;
                }
                b'<' => {
                    out.push_str("\\u003c");
                    i += 1;
                }
                b'>' => {
                    out.push_str("\\u003e");
                    i += 1;
                }
                b'&' => {
                    out.push_str("\\u0026");
                    i += 1;
                }
                _ if byte < 0x80 => {
                    out.push(byte as char);
                    i += 1;
                }
                _ => {
                    let (ch, len) = decode_char(&raw[i..]);
                    match ch {
                        '\u{2028}' => out.push_str("\\u2028"),
                        '\u{2029}' => out.push_str("\\u2029"),
                        '\u{fffd}' if len == 1 && raw[i] >= 0x80 => {
                            out.push_str("\\ufffd");
                        }
                        ch => out.push(ch),
                    }
                    i += len;
                }
            }
        } else {
            match byte {
                b' ' | b'\t' | b'\n' | b'\r' => i += 1,
                b'"' => {
                    in_string = true;
                    out.push('"');
                    i += 1;
                }
                _ => {
                    out.push(byte as char);
                    i += 1;
                }
            }
        }
    }
    out
}

/// Marshal a value as Go `encoding/json` marshals the decoded
/// `any` shape: object keys sorted, duplicate keys last-wins,
/// # Errors
/// Returns Go's `json: unsupported value: ...` message.
pub fn go_marshal(value: &Json) -> Result<String, String> {
    let mut out = String::new();
    marshal_into(value, None, 0, &mut out)?;
    Ok(out)
}

/// Marshal with two-space indent (`json.MarshalIndent(v, "", "  ")`),
/// the [`write_json_atomic`] body shape.
/// # Errors
/// Returns Go's `json: unsupported value: ...` message.
pub fn go_marshal_indent(value: &Json) -> Result<String, String> {
    let mut out = String::new();
    marshal_into(value, Some("  "), 0, &mut out)?;
    Ok(out)
}

fn push_indent(out: &mut String, indent: Option<&str>, depth: usize) {
    if let Some(indent) = indent {
        out.push('\n');
        for _ in 0..depth {
            out.push_str(indent);
        }
    }
}

fn marshal_into(
    value: &Json,
    indent: Option<&str>,
    depth: usize,
    out: &mut String,
) -> Result<(), String> {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Number { literal, value } => {
            if value.is_nan() {
                return Err("json: unsupported value: NaN".to_string());
            }
            if value.is_infinite() {
                // A finite literal that overflowed float64 while
                // decoding into `any` is stored as 0 by Go (the
                // decode error is the caller's to check); a
                // genuinely infinite value cannot marshal.
                if literal.parse::<f64>().is_ok_and(f64::is_infinite) {
                    out.push('0');
                    return Ok(());
                }
                return Err(format!(
                    "json: unsupported value: {}Inf",
                    if value.is_sign_negative() { "-" } else { "+" }
                ));
            }
            out.push_str(&go_json_float(*value));
        }
        Json::String(text) => append_json_string(out, text, true),
        Json::Raw(raw) => out.push_str(&compact_raw(raw)),
        Json::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return Ok(());
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_indent(out, indent, depth + 1);
                marshal_into(item, indent, depth + 1, out)?;
            }
            push_indent(out, indent, depth);
            out.push(']');
        }
        Json::Object(members) => {
            // Map shape: last duplicate wins, keys sorted.
            let mut map: BTreeMap<&str, &Json> = BTreeMap::new();
            for (key, member) in members {
                map.insert(key.as_str(), member);
            }
            if map.is_empty() {
                out.push_str("{}");
                return Ok(());
            }
            out.push('{');
            for (i, (key, member)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_indent(out, indent, depth + 1);
                append_json_string(out, key, true);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                marshal_into(member, indent, depth + 1, out)?;
            }
            push_indent(out, indent, depth);
            out.push('}');
        }
    }
    Ok(())
}

/// Go `filepath.Clean` for slash-separated paths.
fn go_clean(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => match parts.last() {
                Some(&"..") | None if !rooted => parts.push(".."),
                Some(_) => {
                    parts.pop();
                }
                None => {}
            },
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if rooted {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// Go `filepath.Dir`.
fn go_dir(path: &str) -> String {
    let split = path.rfind('/').map_or(0, |i| i + 1);
    go_clean(&path[..split])
}

/// Our config file location: `<data_dir>/config.json`.
#[must_use]
pub fn config_file(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("config.json")
}

fn errno_text(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(1) => "operation not permitted".to_string(),
        Some(2) => "no such file or directory".to_string(),
        Some(13) => "permission denied".to_string(),
        Some(17) => "file exists".to_string(),
        Some(20) => "not a directory".to_string(),
        Some(21) => "is a directory".to_string(),
        Some(28) => "no space left on device".to_string(),
        Some(30) => "read-only file system".to_string(),
        Some(36) => "file name too long".to_string(),
        _ => error.to_string(),
    }
}

/// Go `os.MkdirAll(dir, 0o755)` with Go's error shape
/// (`mkdir <path>: <errno>` naming the failing component).
fn mkdir_all_go(dir: &str) -> Result<(), String> {
    if dir.is_empty() || dir == "." {
        return Ok(());
    }
    // Fast path: already a directory. An existing non-directory
    // is Go's `mkdir <path>: not a directory`.
    if let Ok(meta) = std::fs::metadata(dir) {
        if meta.is_dir() {
            return Ok(());
        }
        return Err(format!("mkdir {dir}: not a directory"));
    }
    let parent = go_dir(dir);
    if parent != dir {
        mkdir_all_go(&parent)?;
    }
    match std::fs::create_dir(dir) {
        Ok(()) => Ok(()),
        Err(_) if std::fs::metadata(dir).is_ok_and(|meta| meta.is_dir()) => Ok(()),
        Err(error) => Err(format!("mkdir {dir}: {}", errno_text(&error))),
    }
}

/// Write `data` as indented JSON via a pid temp file + rename,
/// mode `0600` (`config.WriteJSONAtomic`). The error string is
/// # Errors
/// Returns Go's error text for marshal, mkdir, write and rename
pub fn write_json_atomic(file: &str, data: &Json) -> Result<(), String> {
    mkdir_all_go(&go_dir(file))?;
    let body = go_marshal_indent(data)?;
    let tmp = format!("{file}.{}.tmp", std::process::id());
    write_file_0600(&tmp, format!("{body}\n").as_bytes())
        .map_err(|error| format!("open {tmp}: {}", errno_text(&error)))?;
    std::fs::rename(&tmp, file).map_err(|error| {
        // Go's os.Rename reports EISDIR (file onto a directory)
        // as "file exists".
        let text = if error.raw_os_error() == Some(21) {
            "file exists".to_string()
        } else {
            errno_text(&error)
        };
        format!("rename {tmp} {file}: {text}")
    })
}

#[cfg(unix)]
fn write_file_0600(path: &str, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(body)
}

#[cfg(not(unix))]
fn write_file_0600(path: &str, body: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, body)
}

/// JS `String(value)` over a jsonv value (`state.jsString`),
/// including the `$num` marker shapes.
#[must_use]
pub fn js_string(value: Option<&Json>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Json::Null) => "null".to_string(),
        Some(Json::Bool(b)) => b.to_string(),
        Some(Json::Number { value, .. }) => js_num_string(*value),
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| match item {
                Json::Null => String::new(),
                item if item.is_undefined() => String::new(),
                item => js_string(Some(item)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(object @ Json::Object(_)) => {
            if let Some(Json::String(marker)) = object.get_first("$num") {
                if marker == "-0" {
                    return "0".to_string();
                }
                return marker.clone();
            }
            "[object Object]".to_string()
        }
        Some(Json::Raw(_)) => "[object Object]".to_string(),
    }
}

/// JS number-to-string (`state.jsNumString`).
fn js_num_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let abs = value.abs();
    if abs >= 1e21 || abs < 1e-6 {
        let text = format!("{value:e}");
        let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
        let exponent: i32 = exponent.parse().unwrap_or(0);
        return format!("{mantissa}e{exponent:+}");
    }
    format!("{value}")
}

/// JS `Number(value)` over a jsonv value (`state.jsNumber`).
#[must_use]
pub fn js_number(value: Option<&Json>) -> f64 {
    match value {
        None | Some(Json::Raw(_)) => f64::NAN,
        Some(Json::Null) => 0.0,
        Some(Json::Bool(b)) => f64::from(u8::from(*b)),
        Some(Json::Number { value, .. }) => *value,
        Some(Json::String(text)) => parse_js_number_string(text),
        Some(array @ Json::Array(_)) => parse_js_number_string(&js_string(Some(array))),
        Some(object @ Json::Object(_)) => {
            if let Some(Json::String(marker)) = object.get_first("$num") {
                return match marker.as_str() {
                    "Infinity" => f64::INFINITY,
                    "-Infinity" => f64::NEG_INFINITY,
                    "-0" => -0.0,
                    _ => f64::NAN,
                };
            }
            f64::NAN
        }
    }
}

fn parse_js_number_string(text: &str) -> f64 {
    let trimmed = trim_space(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let lower = trimmed.to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            #[allow(clippy::cast_precision_loss)] // JS Number is float64
            return i64::from_str_radix(digits, radix).map_or(f64::NAN, |value| value as f64);
        }
    }
    // Go strconv.ParseFloat on the trimmed string; JS grammar
    // differences (hex floats, underscores) ride along as in Go.
    // Overflow is Infinity in JS, a range error in Go's
    // ParseFloat; the Go core returns NaN there. Keep Go.
    go_parse_float(trimmed).unwrap_or(f64::NAN)
}

/// JS truthiness over a jsonv value (`state.truthy`).
#[must_use]
pub fn js_truthy(value: Option<&Json>) -> bool {
    match value {
        None | Some(Json::Null) => false,
        Some(Json::Bool(b)) => *b,
        Some(Json::Number { value, .. }) => *value != 0.0 && !value.is_nan(),
        Some(Json::String(text)) => !text.is_empty(),
        Some(object @ Json::Object(_)) => {
            if let Some(Json::String(marker)) = object.get_first("$num")
                && (marker == "NaN" || marker == "-0")
            {
                return false;
            }
            true
        }
        Some(_) => true,
    }
}

fn jsonv_get<'a>(value: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    let value = value?;
    if value.is_undefined() {
        return None;
    }
    value.get_first(key)
}

/// jsonv `Value.String()`: compact JSON, member order and number
/// literals verbatim, no HTML escaping.
#[must_use]
pub fn jsonv_string(value: &Json) -> String {
    let mut out = String::new();
    jsonv_append(value, &mut out);
    out
}

fn jsonv_append(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(&b.to_string()),
        Json::Number { literal, .. } => out.push_str(literal),
        Json::String(text) => append_json_string(out, text, false),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                jsonv_append(item, out);
            }
            out.push(']');
        }
        Json::Object(members) => {
            out.push('{');
            for (i, (key, member)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                append_json_string(out, key, false);
                out.push(':');
                jsonv_append(member, out);
            }
            out.push('}');
        }
        Json::Raw(raw) => out.push_str(&String::from_utf8_lossy(raw)),
    }
}

/// Parsed file content for the state cores: `None` content is a
/// missing file; unparseable content reads as missing for
fn parse_file(content: Option<&[u8]>) -> Option<Json> {
    content.and_then(|bytes| parse_json(bytes).ok())
}

/// `rawConfig` success shape: a parsed JSON object (not the
/// undefined marker); missing/invalid/non-object is `None`.
fn raw_config_object(content: Option<&[u8]>) -> Option<Json> {
    let config = parse_file(content)?;
    (matches!(config, Json::Object(_)) && !config.is_undefined()).then_some(config)
}

const DEFAULT_PORT: f64 = 20128.0;
const DEFAULT_BIND: &str = "127.0.0.1";

/// Effective port (`state.EffectivePort` with file contents
/// injected): `state.json` port when numeric, else the config
#[must_use]
pub fn effective_port(config_content: Option<&[u8]>, state_content: Option<&[u8]>) -> f64 {
    if let Some(state) = parse_file(state_content)
        && let Some(Json::Number { value, .. }) = jsonv_get(Some(&state), "port")
    {
        return *value;
    }
    let Some(config) = raw_config_object(config_content) else {
        return DEFAULT_PORT;
    };
    match jsonv_get(Some(&config), "port") {
        Some(port) => js_number(Some(port)),
        None => DEFAULT_PORT,
    }
}

/// Effective bind (`state.EffectiveBind` with file contents
/// injected): `state.json` bind when a string, else the config
#[must_use]
pub fn effective_bind(config_content: Option<&[u8]>, state_content: Option<&[u8]>) -> String {
    if let Some(state) = parse_file(state_content)
        && let Some(Json::String(bind)) = jsonv_get(Some(&state), "bind")
    {
        return bind.clone();
    }
    let Some(config) = raw_config_object(config_content) else {
        return DEFAULT_BIND.to_string();
    };
    match jsonv_get(Some(&config), "bind") {
        Some(Json::String(bind)) => bind.clone(),
        Some(bind) => js_string(Some(bind)),
        None => DEFAULT_BIND.to_string(),
    }
}

/// Daemon start arguments from flags (`state.StartArgs`); `None`
/// is JS `undefined`.
/// # Errors
/// Returns the JS `TypeError` text for `null` flags.
pub fn start_args(flags: Option<&Json>) -> Result<Vec<String>, String> {
    match flags {
        Some(Json::Null) => {
            return Err("TypeError: Cannot read properties of null (reading 'port')".to_string());
        }
        None => return Ok(Vec::new()),
        Some(flags) if flags.is_undefined() => return Ok(Vec::new()),
        Some(_) => {}
    }
    let mut out = Vec::new();
    if let Some(port) = jsonv_get(flags, "port") {
        out.push("--port".to_string());
        out.push(js_string(Some(port)));
    }
    if let Some(bind) = jsonv_get(flags, "bind") {
        out.push("--bind".to_string());
        out.push(js_string(Some(bind)));
    }
    // unsafeAllowNonLoopback dropped 2026-12-23: no escape
    // hatch while auth is off (bind gate in router-core).
    Ok(out)
}

fn security_warnings(raw: Option<&Json>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    if matches!(raw, Json::Null) {
        return Vec::new();
    }
    if !matches!(raw, Json::Object(_)) {
        return vec![format!(
            "security must be an object such as {{\"mode\": \"strict\"}}, got {}; \
             running in normal mode (secret guard and strict protections are OFF).",
            jsonv_string(raw)
        )];
    }
    let mut warnings = Vec::new();
    let raw_mode = jsonv_get(Some(raw), "mode");
    let mode = normalized_mode(raw_mode).unwrap_or_default();
    if let Some(raw_mode) = raw_mode
        && mode != "strict"
        && mode != "normal"
    {
        warnings.push(format!(
            "security.mode {} is not recognized; running in normal mode \
             (secret guard and strict protections are OFF). Use \"strict\" or \"normal\".",
            jsonv_string(raw_mode)
        ));
    }
    let raw_dlp = jsonv_get(Some(raw), "dlp");
    let dlp = normalized_mode(raw_dlp).unwrap_or_default();
    if mode == "strict"
        && let Some(raw_dlp) = raw_dlp
        && dlp != "redact"
        && dlp != "block"
    {
        warnings.push(format!(
            "security.dlp {} is not recognized; using \"redact\". Use \"redact\" or \"block\".",
            jsonv_string(raw_dlp)
        ));
    }
    if jsonv_get(Some(raw), "unsafeAllowNonLoopbackBind").is_some() {
        warnings.push(
            "security.unsafeAllowNonLoopbackBind is dropped: non-loopback \
             bind needs requireLogin on, a dashboard password and an \
             active client key (no escape hatch); remove the setting"
                .to_string(),
        );
    }
    warnings
}

/// Config warnings for one file (`state.LoadConfigWarnings` with
/// the path and content injected): invalid-object warning, else
#[must_use]
pub fn load_config_warnings(path: &str, content: Option<&[u8]>) -> Vec<String> {
    let Some(content) = content else {
        return Vec::new();
    };
    let Ok(raw) = parse_json(content) else {
        return vec![invalid_object_warning(path)];
    };
    if !matches!(raw, Json::Object(_)) {
        return vec![invalid_object_warning(path)];
    }
    let mut warnings = security_warnings(jsonv_get(Some(&raw), "security"));
    if let Some(Json::String(bind)) = jsonv_get(Some(&raw), "bind") {
        match bind.parse::<std::net::IpAddr>() {
            Err(_) => warnings.push(format!(
                "bind {bind:?} is not an IP address (hostnames are rejected); \
                 keeping loopback default"
            )),
            Ok(ip) if !ip.is_loopback() => warnings.push(format!(
                "bind {bind} is non-loopback: it binds only with requireLogin \
                 on, a dashboard password set and an active client key"
            )),
            Ok(_) => {}
        }
    }
    warnings
}

fn invalid_object_warning(path: &str) -> String {
    format!(
        "{path} is not a valid JSON object; using defaults \
         (normal mode, strict protections OFF)."
    )
}

// ---------- credential vault wiring (1b) ----------
//
// Sealed slots mirror Go's column pairs as sibling keys:
// `kiloApiKeyWrappedDek`/`kiloApiKeyCiphertext` (plaintext
// `kiloApiKey` removed) and per-upstream
// `apiKeyWrappedDek`/`apiKeyCiphertext` (plaintext `apiKey`
// removed). Only these two secret surfaces seal in 1b.

use crate::vault::Vault;
use serde_json::{Map as JsonMap, Value as JsonValue};

/// Sibling sealed-pair keys for the Kilo slot.
pub const KILO_WRAPPED_DEK: &str = "kiloApiKeyWrappedDek";
pub const KILO_CIPHERTEXT: &str = "kiloApiKeyCiphertext";

fn sealed_pair<'a>(
    map: &'a JsonMap<String, JsonValue>,
    wrapped_key: &str,
    ciphertext_key: &str,
) -> Option<(&'a str, &'a str)> {
    let wrapped = map.get(wrapped_key).and_then(JsonValue::as_str)?;
    let ciphertext = map.get(ciphertext_key).and_then(JsonValue::as_str)?;
    (!wrapped.is_empty() && !ciphertext.is_empty()).then_some((wrapped, ciphertext))
}

fn plaintext_slot<'a>(map: &'a JsonMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(JsonValue::as_str)
        .filter(|value| !value.trim().is_empty())
}

/// Sealed credential slots in the on-disk config (0 when
/// absent/unparseable). `.env` generation consults this:
/// existing sealed material must never get an invented
/// master key (see `config::env`).
#[must_use]
pub fn sealed_slot_count(data_dir: &Path) -> usize {
    let Ok(content) = std::fs::read(config_file(data_dir)) else {
        return 0;
    };
    let Ok(JsonValue::Object(raw)) = serde_json::from_slice::<JsonValue>(&content) else {
        return 0;
    };
    vault_counts(&raw).0
}

/// Slot counts over a raw config map: `(sealed, plaintext)`
/// across the Kilo slot and every local upstream carrying
/// key material. Empty slots count neither way (1b scope:
/// counts are credential slots, unlike Go's row counts).
#[must_use]
pub fn vault_counts(raw: &JsonMap<String, JsonValue>) -> (usize, usize) {
    let mut sealed = 0;
    let mut plaintext = 0;
    // Both-shape slots count both ways (truthful counts).
    if sealed_pair(raw, KILO_WRAPPED_DEK, KILO_CIPHERTEXT).is_some() {
        sealed += 1;
    }
    if plaintext_slot(raw, "kiloApiKey").is_some() {
        plaintext += 1;
    }
    if let Some(upstreams) = raw.get("localUpstreams").and_then(JsonValue::as_array) {
        for upstream in upstreams.iter().filter_map(JsonValue::as_object) {
            if sealed_pair(upstream, "apiKeyWrappedDek", "apiKeyCiphertext").is_some() {
                sealed += 1;
            }
            if plaintext_slot(upstream, "apiKey").is_some() {
                plaintext += 1;
            }
        }
    }
    (sealed, plaintext)
}

/// One credential slot through the vault write rules.
/// Existing sealed material that cannot open with the
/// current+previous master refuses ANY change (new
/// plaintext, planted/changed pair, deletion handled by the
/// caller); blank and byte-identical pair / identical
/// plaintext preserve it byte-identical. An incoming sealed
/// pair is only ever accepted byte-identical to the stored
/// pair — sealed material is never planted through a write.
#[allow(clippy::too_many_arguments)]
fn seal_slot(
    raw: &mut JsonMap<String, JsonValue>,
    existing: Option<&JsonMap<String, JsonValue>>,
    plain_key: &str,
    wrapped_key: &str,
    ciphertext_key: &str,
    label: &str,
    vault: &Vault,
    allow_rewrap: bool,
) -> Result<usize, String> {
    let existing_pair = existing.and_then(|map| sealed_pair(map, wrapped_key, ciphertext_key));
    let existing_plain = existing.and_then(|map| plaintext_slot(map, plain_key));
    let incoming_pair = sealed_pair(raw, wrapped_key, ciphertext_key);
    let incoming_plain = plaintext_slot(raw, plain_key).map(str::to_string);
    // Planted/changed sealed material: any non-blank pair
    // field that is not byte-identical to the stored pair.
    let pair_field =
        |map: Option<&JsonMap<String, JsonValue>>, key: &str| map.and_then(|m| m.get(key)).cloned();
    let planted = [wrapped_key, ciphertext_key].iter().any(|key| {
        match raw.get(*key) {
            None => false,
            Some(JsonValue::String(value)) if value.trim().is_empty() => false,
            // Rotate re-wraps the DEK only: ciphertext must
            // stay byte-identical, wrapped may change.
            Some(_) if allow_rewrap && *key == wrapped_key => {
                raw.get(ciphertext_key).cloned() != pair_field(existing, ciphertext_key)
            }
            Some(value) => Some(value.clone()) != pair_field(existing, key),
        }
    });
    if planted {
        return Err(format!(
            "vault: {label} sealed material cannot be planted or changed through a settings write; refusing (stored sealed material preserved)"
        ));
    }
    if let Some(plain) = incoming_plain {
        let trimmed = plain.trim();
        if let Some((wrapped, ciphertext)) = existing_pair {
            match vault.open(wrapped, ciphertext) {
                Ok(opened) if opened == trimmed => {
                    // Identical plaintext: preserve pair bytes.
                    raw.remove(plain_key);
                    raw.insert(wrapped_key.into(), JsonValue::String(wrapped.into()));
                    raw.insert(ciphertext_key.into(), JsonValue::String(ciphertext.into()));
                    return Ok(0);
                }
                Ok(_) => {
                    if !vault.enabled() {
                        return Err(format!(
                            "vault: {label} is sealed; refusing to change it without a working ROUTER_MASTER_KEY (previous-only/absent master can open but not seal)"
                        ));
                    }
                    // Openable + working master: reseal below.
                }
                Err(_) => {
                    if existing_plain == Some(plain.as_str()) && incoming_pair.is_some() {
                        // Both-shape slot, unchanged: preserve.
                        return Ok(0);
                    }
                    return Err(format!(
                        "vault: {label} is sealed but cannot open with the current or previous ROUTER_MASTER_KEY; refusing any change to sealed material (blank or identical writes preserve it)"
                    ));
                }
            }
        }
        let unchanged = existing_plain == Some(plain.as_str());
        if vault.enabled() {
            let (wrapped, ciphertext) = vault
                .seal(trimmed)
                .map_err(|e| format!("vault: seal {label}: {e}"))?;
            raw.remove(plain_key);
            raw.insert(wrapped_key.into(), JsonValue::String(wrapped));
            raw.insert(ciphertext_key.into(), JsonValue::String(ciphertext));
            return Ok(1);
        }
        if vault.malformed.is_some() && !unchanged {
            return Err(format!(
                "vault: {} is malformed; refusing to store {label} in plaintext",
                vault.malformed.as_deref().unwrap_or_default()
            ));
        }
        // Absent/previous-only master, no sealed pair:
        // plaintext stays (opt-in), unchanged or new.
        return Ok(0);
    }
    // Blank/absent plaintext.
    if incoming_pair.is_some() {
        // Byte-identical pair (planted check passed): keep.
        raw.remove(plain_key);
        return Ok(0);
    }
    // Preserve the stored slot byte-identical (sealed,
    // plaintext, or both-shape).
    raw.remove(plain_key);
    raw.remove(wrapped_key);
    raw.remove(ciphertext_key);
    if let Some(existing) = existing {
        for key in [wrapped_key, ciphertext_key, plain_key] {
            if let Some(value) = existing.get(key) {
                raw.insert(key.into(), value.clone());
            }
        }
    }
    Ok(0)
}

/// Seal plaintext slots in a raw map before persist.
/// `existing` is the on-disk map. See `seal_slot` for the
/// per-slot rules; deleting a local upstream whose sealed
/// slot cannot open is likewise refused by name.
pub fn seal_raw_secrets(
    raw: &mut JsonMap<String, JsonValue>,
    existing: &JsonMap<String, JsonValue>,
    vault: &Vault,
) -> Result<usize, String> {
    seal_raw_secrets_inner(raw, existing, vault, false)
}

/// Rotate-only variant: a re-wrapped DEK (ciphertext
/// byte-identical) is not a planted pair.
pub fn seal_raw_secrets_rewrapped(
    raw: &mut JsonMap<String, JsonValue>,
    existing: &JsonMap<String, JsonValue>,
    vault: &Vault,
) -> Result<usize, String> {
    seal_raw_secrets_inner(raw, existing, vault, true)
}

fn seal_raw_secrets_inner(
    raw: &mut JsonMap<String, JsonValue>,
    existing: &JsonMap<String, JsonValue>,
    vault: &Vault,
    allow_rewrap: bool,
) -> Result<usize, String> {
    let mut sealed_now = seal_slot(
        raw,
        Some(existing),
        "kiloApiKey",
        KILO_WRAPPED_DEK,
        KILO_CIPHERTEXT,
        "kiloApiKey",
        vault,
        allow_rewrap,
    )?;
    let existing_upstreams: Vec<JsonMap<String, JsonValue>> = existing
        .get("localUpstreams")
        .and_then(JsonValue::as_array)
        .map_or_else(Vec::new, |rows| {
            rows.iter()
                .filter_map(JsonValue::as_object)
                .cloned()
                .collect()
        });
    // Absent localUpstreams preserves the stored rows
    // (blank-preserve analogue for unrelated writes).
    if !raw.contains_key("localUpstreams") && existing.contains_key("localUpstreams") {
        raw.insert("localUpstreams".into(), existing["localUpstreams"].clone());
    }
    if let Some(upstreams) = raw
        .get_mut("localUpstreams")
        .and_then(JsonValue::as_array_mut)
    {
        let mut seen: Vec<String> = Vec::new();
        for upstream in upstreams.iter_mut().filter_map(JsonValue::as_object_mut) {
            let name = upstream
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string();
            seen.push(name.clone());
            let prior = existing_upstreams
                .iter()
                .find(|row| row.get("name").and_then(JsonValue::as_str) == Some(name.as_str()));
            sealed_now += seal_slot(
                upstream,
                prior,
                "apiKey",
                "apiKeyWrappedDek",
                "apiKeyCiphertext",
                &format!("localUpstreams[{name}] apiKey"),
                vault,
                allow_rewrap,
            )?;
        }
        // Deleting/renaming an upstream whose sealed slot
        // cannot open destroys sealed material: refuse.
        for prior in &existing_upstreams {
            let name = prior
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default();
            if seen.iter().any(|seen_name| seen_name == name) {
                continue;
            }
            if let Some((wrapped, ciphertext)) =
                sealed_pair(prior, "apiKeyWrappedDek", "apiKeyCiphertext")
                && vault.open(wrapped, ciphertext).is_err()
            {
                return Err(format!(
                    "vault: localUpstreams[{name}] apiKey is sealed but cannot open with the current or previous ROUTER_MASTER_KEY; refusing to delete sealed material"
                ));
            }
        }
    }
    Ok(sealed_now)
}

/// Re-wrap every sealed DEK in a raw map under a new master
/// key (Go `RewrapConnectionDEKs`): failures are named and
/// left byte-identical, ciphertext never touched.
pub fn rewrap_raw_secrets(
    raw: &mut JsonMap<String, JsonValue>,
    vault: &Vault,
    new_master_key: &[u8; crate::vault::KEY_SIZE],
) -> (usize, Vec<String>) {
    let mut rewrapped = 0;
    let mut failures = Vec::new();
    if let Some(wrapped) = raw
        .get(KILO_WRAPPED_DEK)
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        && !wrapped.is_empty()
    {
        match vault.rewrap(&wrapped, new_master_key) {
            Ok(next) => {
                raw.insert(KILO_WRAPPED_DEK.into(), JsonValue::String(next));
                rewrapped += 1;
            }
            Err(_) => failures.push("kiloApiKey".to_string()),
        }
    }
    if let Some(upstreams) = raw
        .get_mut("localUpstreams")
        .and_then(JsonValue::as_array_mut)
    {
        for upstream in upstreams.iter_mut().filter_map(JsonValue::as_object_mut) {
            let name = upstream
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string();
            let Some(wrapped) = upstream
                .get("apiKeyWrappedDek")
                .and_then(JsonValue::as_str)
                .map(str::to_string)
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            match vault.rewrap(&wrapped, new_master_key) {
                Ok(next) => {
                    upstream.insert("apiKeyWrappedDek".into(), JsonValue::String(next));
                    rewrapped += 1;
                }
                Err(_) => failures.push(format!("localUpstreams[{name}]")),
            }
        }
    }
    (rewrapped, failures)
}

/// Doctor line for the vault (counts + state, never material).
#[must_use]
pub fn vault_doctor_line(state: &VaultState) -> String {
    if let Some(name) = &state.malformed {
        return format!(
            "vault:    ERROR {name} is malformed (want base64 32-byte); sealing refused, sealed {} plaintext {}",
            state.sealed, state.plaintext
        );
    }
    if state.previous_only {
        let mut line = format!(
            "vault:    enabled for opening via ROUTER_MASTER_KEY_PREVIOUS only (sealing refused until ROUTER_MASTER_KEY is set), sealed {} plaintext {}",
            state.sealed, state.plaintext
        );
        if !state.errors.is_empty() {
            use std::fmt::Write as _;
            let _ = write!(line, ", {} slot(s) cannot open", state.errors.len());
        }
        return line;
    }
    if state.enabled {
        let mut line = format!(
            "vault:    enabled (AES-256-GCM envelope), sealed {} plaintext {}",
            state.sealed, state.plaintext
        );
        if state.migrated > 0 {
            use std::fmt::Write as _;
            let _ = write!(line, ", migrated {} this boot", state.migrated);
        }
        if !state.errors.is_empty() {
            use std::fmt::Write as _;
            let _ = write!(line, ", {} slot(s) cannot open", state.errors.len());
        }
        return line;
    }
    if state.sealed > 0 {
        return format!(
            "vault:    ERROR {} sealed slot(s) present but ROUTER_MASTER_KEY absent; sealed material preserved, affected keys unavailable",
            state.sealed
        );
    }
    if state.plaintext > 0 {
        return format!(
            "vault:    disabled (no ROUTER_MASTER_KEY); {} credential slot(s) in plaintext — set ROUTER_MASTER_KEY (base64 32-byte) to seal",
            state.plaintext
        );
    }
    "vault:    disabled (no ROUTER_MASTER_KEY); no credential slots".to_string()
}

/// Boot resolution: open sealed slots into the typed config,
/// migrate plaintext slots to sealed (persisted) when the
/// vault is enabled, and record counts/named errors.
/// Sealed material is never overwritten on failure; a slot
/// that cannot open leaves its typed key empty with a named
/// error (Kilo then fails paid models by name, free lane
/// unaffected). Returns log lines (counts/names only).
#[allow(clippy::too_many_lines)] // open both slots + migrate + counts sequence
pub fn apply_vault(data_dir: &Path, stored: &mut StoredConfig, vault: &Vault) -> Vec<String> {
    let mut logs = Vec::new();
    let mut state = VaultState {
        enabled: vault.enabled(),
        previous_only: vault.previous_only(),
        malformed: vault.malformed.clone(),
        ..VaultState::default()
    };
    let file = config_file(data_dir);
    let Ok(content) = std::fs::read(&file) else {
        stored.vault = state;
        return logs;
    };
    let Ok(JsonValue::Object(mut raw)) = serde_json::from_slice::<JsonValue>(&content) else {
        stored.vault = state;
        return logs;
    };
    // Open sealed slots into typed fields.
    if let Some((wrapped, ciphertext)) = sealed_pair(&raw, KILO_WRAPPED_DEK, KILO_CIPHERTEXT) {
        // Both-shape: the plaintext sibling is the live
        // credential (migration seals it); sealed bytes are
        // still preserved/refused per seal_slot rules.
        let has_plain = plaintext_slot(&raw, "kiloApiKey").is_some();
        if let Ok(plain) = vault.open(wrapped, ciphertext) {
            if !has_plain {
                stored.kilo_api_key = plain;
            }
        } else {
            if !has_plain {
                stored.kilo_api_key.clear();
            }
            state.errors.push(
                "vault: kiloApiKey is sealed but cannot open (wrong or absent ROUTER_MASTER_KEY); Kilo key unavailable, sealed material preserved"
                    .into(),
            );
        }
    }
    if let Some(upstreams) = raw.get("localUpstreams").and_then(JsonValue::as_array) {
        for (index, upstream) in upstreams.iter().enumerate() {
            let Some(upstream) = upstream.as_object() else {
                continue;
            };
            let Some((wrapped, ciphertext)) =
                sealed_pair(upstream, "apiKeyWrappedDek", "apiKeyCiphertext")
            else {
                continue;
            };
            let name = upstream
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default();
            let has_plain = plaintext_slot(upstream, "apiKey").is_some();
            if let Ok(plain) = vault.open(wrapped, ciphertext) {
                if !has_plain && let Some(slot) = stored.local_upstreams.get_mut(index) {
                    slot.api_key = plain;
                }
            } else {
                if !has_plain && let Some(slot) = stored.local_upstreams.get_mut(index) {
                    slot.api_key.clear();
                }
                state.errors.push(format!(
                    "vault: localUpstreams[{name}] apiKey is sealed but cannot open (wrong or absent ROUTER_MASTER_KEY); upstream key unavailable, sealed material preserved"
                ));
            }
        }
    }
    // Migrate plaintext -> sealed, persisted, when enabled.
    let (_, plaintext_before) = vault_counts(&raw);
    if vault.enabled() && plaintext_before > 0 {
        let existing = raw.clone();
        match seal_raw_secrets(&mut raw, &existing, vault) {
            Ok(migrated) if migrated > 0 || raw != existing => {
                let body = format!(
                    "{}\n",
                    serde_json::to_string_pretty(&JsonValue::Object(raw.clone()))
                        .unwrap_or_else(|_| "{}".into())
                );
                // Atomic migration: tmp (0600) + rename, so a
                // crash cannot truncate the only config copy.
                let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
                let persisted = write_file_0600(&tmp.to_string_lossy(), body.as_bytes())
                    .and_then(|()| std::fs::rename(&tmp, &file));
                if persisted.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                if persisted.is_ok() {
                    state.migrated = migrated;
                    logs.push(format!(
                        "vault: sealed {migrated} plaintext credential slot(s) (AES-256-GCM envelope)"
                    ));
                    // Refresh raw members so views/persist see
                    // the sealed shape, keeping typed secrets.
                    let (reloaded, _) = load_from_bytes(Some(body.as_bytes()));
                    stored.raw = reloaded.raw;
                } else {
                    state.errors.push(
                        "vault: could not persist sealed config; plaintext left in place".into(),
                    );
                }
            }
            Ok(_) => {}
            Err(message) => state.errors.push(message),
        }
    }
    let (sealed, plaintext) = vault_counts(&raw);
    state.sealed = sealed;
    state.plaintext = plaintext;
    if let Some(name) = &state.malformed {
        logs.push(format!(
            "vault: ERROR {name} is malformed (want base64 32-byte); sealing refused"
        ));
    } else if !state.enabled && plaintext > 0 {
        logs.push(format!(
            "vault: no master key configured; {plaintext} credential slot(s) stay in plaintext (set ROUTER_MASTER_KEY to seal)"
        ));
    }
    logs.extend(state.errors.iter().cloned());
    stored.vault = state;
    logs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_and_invalid() {
        let (config, invalid) = load_from_bytes(None);
        assert!(!invalid);
        assert_eq!(config.port, 20128);
        assert!(config.raw.is_none());
        let (config, invalid) = load_from_bytes(Some(b"not json"));
        assert!(invalid);
        assert!(config.raw.is_none());
        let (config, invalid) = load_from_bytes(Some(br#"{"port":"x","unknown":1}"#));
        assert!(invalid);
        assert!(config.raw.is_some());
        assert!(config.file_sets("PORT"));
    }

    #[test]
    fn no_legacy_import_and_unknown_plugins_dropped() {
        // U1 decoupling: a legacy config in HOME is never
        // read; loading an absent data-dir config creates
        // nothing (no config, marker or backup) and yields
        // own defaults with every plugin off.
        let base = std::env::temp_dir().join(format!(
            "9router-u1-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let home = base.join("home");
        let data = base.join("data");
        std::fs::create_dir_all(home.join(".bansos")).expect("mkdir home");
        std::fs::create_dir_all(&data).expect("mkdir data");
        std::fs::write(
            home.join(".bansos/config.json"),
            br#"{"port":17070,"plugins":{"rtk":{"enabled":true,"level":"full"}}}"#,
        )
        .expect("write legacy");
        let (stored, invalid) = load_file(&config_file(&data));
        assert!(!invalid);
        assert_eq!(stored.port, 20128);
        assert!(!stored.plugins.rtk.enabled);
        let entries: Vec<String> = std::fs::read_dir(&data)
            .expect("read data")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(entries.is_empty(), "nothing created: {entries:?}");
        let _ = std::fs::remove_dir_all(&base);

        // Unknown plugin entries in an existing config are
        // tolerated and dropped from the typed view; known
        // explicit state survives.
        let (stored, invalid) = load_from_bytes(Some(
            br#"{"plugins":{"rtk":{"enabled":true,"level":"full"},
            "serena":{"enabled":true,"level":"full"},
            "antislop":{"enabled":true,"level":"full"}},
            "serenaEnabled":true,"antislopEnabled":true}"#,
        ));
        assert!(!invalid);
        assert!(stored.plugins.rtk.enabled);
        assert!(!stored.plugins.caveman.enabled);
        assert!(!stored.plugins.ponytail.enabled);
        assert!(!stored.plugins.adhd.enabled);
    }

    #[test]
    fn existing_config_loads_unchanged() {
        // Already-written data-dir config (explicit values
        // from an earlier import era) loads as-is.
        let (stored, invalid) = load_from_bytes(Some(
            br#"{"port":17070,"bind":"127.0.0.1",
            "retry":{"maxRetries":2,"maxTimeoutSeconds":15},
            "combos":[{"name":"fast","models":["big-pickle","kilo-auto/free"]}]}"#,
        ));
        assert!(!invalid);
        assert_eq!(stored.port, 17070);
        assert_eq!(stored.combos.len(), 1);
        assert_eq!(stored.combos[0].name, "fast");
    }

    #[test]
    fn load_normalizes() {
        let (config, invalid) = load_from_bytes(Some(
            br#"{"port":20128,"retry":{"maxRetries":99},"combos":[{"name":"fast","models":["a","a"," b "]}],
                 "plugins":{"rtk":{"enabled":true,"level":"lite"}},"security":{"mode":"strict"},
                 "kiloApiKey":" k ","kiloModels":[" m "]}"#,
        ));
        assert!(!invalid);
        assert_eq!(config.port, 20128);
        assert_eq!(config.retry.max_retries, 10);
        assert_eq!(config.combos[0].models, ["a", "b"]);
        assert!(config.plugins.rtk.enabled);
        assert!(config.security.strict());
        assert_eq!(config.kilo_api_key, "k");
        assert_eq!(config.kilo_models, ["m"]);
    }

    #[test]
    fn state_cores() {
        assert_eq!(effective_port(Some(br#"{"port":"1234"}"#), None), 1234.0);
        assert_eq!(
            effective_port(Some(br#"{"port":1}"#), Some(br#"{"port":2}"#)),
            2.0
        );
        assert_eq!(effective_bind(Some(br#"{"bind":5}"#), None), "5");
        let flags = parse_json(br#"{"port":1234,"unsafeAllowNonLoopback":true}"#).unwrap();
        assert_eq!(start_args(Some(&flags)).unwrap(), ["--port", "1234"]);
        assert!(start_args(Some(&Json::Null)).is_err());
        let warnings = load_config_warnings("c.json", Some(br#"{"security":{"mode":"x"}}"#));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("security.mode"));
        let warnings = load_config_warnings(
            "c.json",
            Some(br#"{"security":{"unsafeAllowNonLoopbackBind":true}}"#),
        );
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("dropped"), "{warnings:?}");
    }

    #[test]
    fn atomic_write_round_trip() {
        let dir = std::env::temp_dir().join(format!("config-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("sub/config.json");
        let data = parse_json(br#"{"b":1,"a":"<x>"}"#).unwrap();
        write_json_atomic(&file.to_string_lossy(), &data).unwrap();
        let body = std::fs::read_to_string(&file).unwrap();
        assert_eq!(body, "{\n  \"a\": \"\\u003cx\\u003e\",\n  \"b\": 1\n}\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn caveman_wenyan_level_survives_flat_and_nested() {
        // T1a: dashboard wenyan levels must not normalize to full.
        let (flat, _) = load_from_bytes(Some(
            br#"{"cavemanEnabled":true,"cavemanLevel":"wenyan-ultra","ponytailLevel":"wenyan"}"#,
        ));
        assert_eq!(flat.plugins.caveman.level, "wenyan-ultra");
        assert_eq!(flat.plugins.ponytail.level, "full");
        let (nested, _) = load_from_bytes(Some(
            br#"{"plugins":{"caveman":{"enabled":true,"level":"wenyan-lite"}}}"#,
        ));
        assert_eq!(nested.plugins.caveman.level, "wenyan-lite");
    }
    #[test]
    fn vault_migrate_open_wrong_absent_malformed() {
        let dir = std::env::temp_dir().join(format!("vault-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let seed = br#"{"kiloApiKey":"synthetic-kilo","localUpstreams":[{"name":"lab","baseUrl":"http://127.0.0.1:9","apiKey":"synthetic-local"}]}"#;
        std::fs::write(dir.join("config.json"), seed).expect("seed");
        let vault = Vault::new([7u8; 32]);
        let (mut stored, _) = load_from_bytes(Some(seed));
        let logs = apply_vault(&dir, &mut stored, &vault);
        assert_eq!(stored.vault.migrated, 2, "{logs:?}");
        assert_eq!((stored.vault.sealed, stored.vault.plaintext), (2, 0));
        assert_eq!(stored.kilo_api_key, "synthetic-kilo");
        assert_eq!(stored.local_upstreams[0].api_key, "synthetic-local");
        let persisted = std::fs::read_to_string(dir.join("config.json")).expect("file");
        assert!(!persisted.contains("synthetic-kilo"), "{persisted}");
        assert!(!persisted.contains("synthetic-local"), "{persisted}");
        assert!(persisted.contains("kiloApiKeyCiphertext"));
        // Sealed restart opens.
        let (mut stored, _) = load_from_bytes(Some(persisted.as_bytes()));
        apply_vault(&dir, &mut stored, &vault);
        assert_eq!(stored.kilo_api_key, "synthetic-kilo");
        assert_eq!(stored.vault.errors.len(), 0);
        // Wrong key: named error, typed empty, file untouched.
        let (mut stored, _) = load_from_bytes(Some(persisted.as_bytes()));
        apply_vault(&dir, &mut stored, &Vault::new([9u8; 32]));
        assert_eq!(stored.kilo_api_key, "");
        assert!(stored.vault.errors[0].contains("kiloApiKey is sealed"));
        assert_eq!(
            std::fs::read_to_string(dir.join("config.json")).expect("file"),
            persisted
        );
        // Absent key: same preservation.
        let (mut stored, _) = load_from_bytes(Some(persisted.as_bytes()));
        apply_vault(&dir, &mut stored, &Vault::disabled());
        assert_eq!(stored.vault.sealed, 2);
        assert!(vault_doctor_line(&stored.vault).contains("ERROR"));
        assert_eq!(
            std::fs::read_to_string(dir.join("config.json")).expect("file"),
            persisted
        );
        // Malformed: refuse seal, plaintext stays, doctor ERROR.
        std::fs::write(dir.join("config.json"), seed).expect("reseed");
        let malformed = Vault::from_values(Some("bogus!!"), None);
        let (mut stored, _) = load_from_bytes(Some(seed));
        apply_vault(&dir, &mut stored, &malformed);
        assert_eq!(stored.vault.plaintext, 2);
        assert!(vault_doctor_line(&stored.vault).contains("ERROR"));
        assert_eq!(std::fs::read(dir.join("config.json")).expect("file"), seed);
        // Absent + plaintext: warn line, unchanged.
        let (mut stored, _) = load_from_bytes(Some(seed));
        apply_vault(&dir, &mut stored, &Vault::disabled());
        assert!(vault_doctor_line(&stored.vault).contains("plaintext"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vault_seal_raw_blank_preserve_and_refusals() {
        let vault = Vault::new([7u8; 32]);
        let mut raw: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
            "kiloApiKey": "synthetic-kilo",
            "localUpstreams": [{"name": "lab", "apiKey": "synthetic-local"}]
        }))
        .expect("raw");
        let existing = JsonMap::new();
        assert_eq!(seal_raw_secrets(&mut raw, &existing, &vault), Ok(2));
        assert_eq!(vault_counts(&raw), (2, 0));
        // Blank preserves sealed.
        let sealed = raw.clone();
        let mut blank: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
            "kiloApiKey": "",
            "localUpstreams": [{"name": "lab", "apiKey": "  "}]
        }))
        .expect("blank");
        assert_eq!(seal_raw_secrets(&mut blank, &sealed, &vault), Ok(0));
        assert_eq!(vault_counts(&blank), (2, 0));
        // New plaintext over sealed without master: refuse.
        let mut overwrite: JsonMap<String, JsonValue> =
            serde_json::from_value(serde_json::json!({"kiloApiKey": "new-secret"}))
                .expect("overwrite");
        assert!(seal_raw_secrets(&mut overwrite, &sealed, &Vault::disabled()).is_err());
        // Malformed refuses new plaintext; unchanged stays.
        let malformed = Vault::from_values(Some("bogus!!"), None);
        let mut fresh: JsonMap<String, JsonValue> =
            serde_json::from_value(serde_json::json!({"kiloApiKey": "new-secret"})).expect("fresh");
        assert!(seal_raw_secrets(&mut fresh, &JsonMap::new(), &malformed).is_err());
        let mut same = fresh.clone();
        assert_eq!(seal_raw_secrets(&mut same, &fresh, &malformed), Ok(0));
        // Rewrap: ciphertext identical, new key opens, failure named.
        let ciphertext_before = sealed[KILO_CIPHERTEXT].clone();
        let mut rotated = sealed.clone();
        let (rewrapped, failures) = rewrap_raw_secrets(&mut rotated, &vault, &[8u8; 32]);
        assert_eq!((rewrapped, failures.len()), (2, 0));
        assert_eq!(rotated[KILO_CIPHERTEXT], ciphertext_before);
        let new_vault = Vault::new([8u8; 32]);
        let (wrapped, ciphertext) =
            sealed_pair(&rotated, KILO_WRAPPED_DEK, KILO_CIPHERTEXT).expect("pair");
        assert_eq!(
            new_vault.open(wrapped, ciphertext).expect("open"),
            "synthetic-kilo"
        );
        let mut wrong = sealed;
        let (rewrapped, failures) =
            rewrap_raw_secrets(&mut wrong, &Vault::new([9u8; 32]), &[8u8; 32]);
        assert_eq!(rewrapped, 0);
        assert_eq!(failures.len(), 2);
    }
    #[test]
    #[allow(clippy::too_many_lines)] // every blocker leg in one fixture
    fn vault_unopenable_sealed_refuses_any_change() {
        let vault = Vault::new([7u8; 32]);
        let wrong = Vault::new([9u8; 32]);
        let mut sealed: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
            "kiloApiKey": "synthetic-kilo",
            "localUpstreams": [{"name": "lab", "apiKey": "synthetic-local"}]
        }))
        .expect("raw");
        assert_eq!(
            seal_raw_secrets(&mut sealed, &JsonMap::new(), &vault),
            Ok(2)
        );
        let pair_before = (
            sealed[KILO_WRAPPED_DEK].clone(),
            sealed[KILO_CIPHERTEXT].clone(),
        );
        // Wrong master + new plaintext (both slots): refuse
        // named, pair byte-identical.
        for bad_vault in [&wrong, &Vault::disabled()] {
            let mut put: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
                "kiloApiKey": "attacker-kilo",
                "localUpstreams": [{"name": "lab", "apiKey": "attacker-local"}]
            }))
            .expect("put");
            let err = seal_raw_secrets(&mut put, &sealed, bad_vault).expect_err("refuse");
            assert!(
                err.contains("kiloApiKey is sealed but cannot open"),
                "{err}"
            );
            // Local slot alone also refuses by name.
            let mut put_local: JsonMap<String, JsonValue> =
                serde_json::from_value(serde_json::json!({
                    "localUpstreams": [{"name": "lab", "apiKey": "attacker-local"}]
                }))
                .expect("put local");
            let err = seal_raw_secrets(&mut put_local, &sealed, bad_vault).expect_err("refuse");
            assert!(
                err.contains("localUpstreams[lab] apiKey is sealed"),
                "{err}"
            );
            // Blank preserves byte-identical.
            let mut blank: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
                "kiloApiKey": "",
                "localUpstreams": [{"name": "lab", "apiKey": ""}]
            }))
            .expect("blank");
            assert_eq!(seal_raw_secrets(&mut blank, &sealed, bad_vault), Ok(0));
            assert_eq!(blank[KILO_WRAPPED_DEK], pair_before.0);
            assert_eq!(blank[KILO_CIPHERTEXT], pair_before.1);
            // Deleting the upstream refuses.
            let mut delete: JsonMap<String, JsonValue> =
                serde_json::from_value(serde_json::json!({"localUpstreams": []})).expect("del");
            let err = seal_raw_secrets(&mut delete, &sealed, bad_vault).expect_err("refuse del");
            assert!(err.contains("refusing to delete"), "{err}");
        }
        // Planted pair with no existing slot: refuse garbage.
        let mut planted: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
            "kiloApiKeyWrappedDek": "garbage",
            "kiloApiKeyCiphertext": "garbage",
            "localUpstreams": [{"name": "lab", "apiKeyWrappedDek": "g", "apiKeyCiphertext": "g"}]
        }))
        .expect("planted");
        let err = seal_raw_secrets(&mut planted, &JsonMap::new(), &Vault::disabled())
            .expect_err("planted refuse");
        assert!(err.contains("cannot be planted"), "{err}");
        // Changed pair over existing: refuse even correct master.
        let mut changed = sealed.clone();
        changed.insert(KILO_CIPHERTEXT.into(), JsonValue::String("garbage".into()));
        assert!(seal_raw_secrets(&mut changed, &sealed, &vault).is_err());
        // Byte-identical pair preserves; identical plaintext
        // under correct master preserves pair bytes.
        let mut identical = sealed.clone();
        assert_eq!(seal_raw_secrets(&mut identical, &sealed, &wrong), Ok(0));
        assert_eq!(identical[KILO_CIPHERTEXT], pair_before.1);
        let mut same_plain: JsonMap<String, JsonValue> =
            serde_json::from_value(serde_json::json!({"kiloApiKey": "synthetic-kilo"}))
                .expect("same");
        assert_eq!(seal_raw_secrets(&mut same_plain, &sealed, &vault), Ok(0));
        assert_eq!(same_plain[KILO_WRAPPED_DEK], pair_before.0);
        assert_eq!(same_plain[KILO_CIPHERTEXT], pair_before.1);
        // Correct master + new plaintext reseals and opens.
        let mut rotate_plain: JsonMap<String, JsonValue> =
            serde_json::from_value(serde_json::json!({"kiloApiKey": "new-kilo"})).expect("rotate");
        assert_eq!(seal_raw_secrets(&mut rotate_plain, &sealed, &vault), Ok(1));
        let (wrapped, ciphertext) =
            sealed_pair(&rotate_plain, KILO_WRAPPED_DEK, KILO_CIPHERTEXT).expect("pair");
        assert_eq!(vault.open(wrapped, ciphertext).expect("open"), "new-kilo");
        // Previous-only opens but cannot seal a change.
        let previous_only = Vault::from_values(None, Some(&crate::vault::b64_encode(&[7u8; 32])));
        assert!(previous_only.previous_only());
        let mut put: JsonMap<String, JsonValue> =
            serde_json::from_value(serde_json::json!({"kiloApiKey": "new-kilo"})).expect("put");
        let err = seal_raw_secrets(&mut put, &sealed, &previous_only).expect_err("prev refuse");
        assert!(err.contains("previous-only"), "{err}");
        let state = VaultState {
            previous_only: true,
            sealed: 2,
            ..VaultState::default()
        };
        assert!(vault_doctor_line(&state).contains("PREVIOUS only"));
        // Both-shape: truthful counts, wrong master preserves
        // both, correct master migrates plaintext.
        let mut both = sealed.clone();
        both.insert(
            "kiloApiKey".into(),
            JsonValue::String("synthetic-kilo".into()),
        );
        assert_eq!(vault_counts(&both), (2, 1));
        let mut both_wrong = both.clone();
        assert_eq!(seal_raw_secrets(&mut both_wrong, &both, &wrong), Ok(0));
        assert_eq!(vault_counts(&both_wrong), (2, 1));
        let mut both_migrate = both.clone();
        both_migrate.insert("kiloApiKey".into(), JsonValue::String("new-kilo".into()));
        assert_eq!(seal_raw_secrets(&mut both_migrate, &both, &vault), Ok(1));
        assert_eq!(vault_counts(&both_migrate), (2, 0));
    }
}
