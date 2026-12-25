//! Go-shaped JSON value, parser and syntax validation.
//! Split from `config_store.rs` (slice C); moves only.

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

    pub(super) fn has_overflow(&self) -> bool {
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
pub(super) fn fold_eq(a: &str, b: &str) -> bool {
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
pub(super) fn parse_object_raw(data: &[u8]) -> Result<Vec<(String, Json, Vec<u8>)>, ()> {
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
pub(super) fn decode_char(bytes: &[u8]) -> (char, usize) {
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
