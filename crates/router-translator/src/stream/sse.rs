use crate::json::value::Value;
use crate::responses::{as_str, is_arr, is_obj, items, js_stringify, members, obj, str_val, with};

pub(super) fn sse_event_frame(event: &str, data: &Value) -> String {
    sse_event(event, data)
}

pub(super) fn responses_event_frame(type_: &str, data: &Value) -> String {
    render_responses_event(type_, data)
}

// ---------- SSE framing helpers ----------

/// `event: <event>\ndata: <json>\n\n`.
#[must_use]
pub fn sse_event(event: &str, data: &Value) -> String {
    format!("event: {event}\ndata: {}\n\n", js_stringify(data))
}

/// Render a Responses SSE event: payload `{type, ...data}` with JS
/// object key order (integer-like keys first, ascending, then
/// insertion order; a data `type` keeps first position with the new
/// value).
#[must_use]
pub fn render_responses_event(type_: &str, data: &Value) -> String {
    let mut int_members: Vec<(String, Value)> = Vec::new();
    let mut other_members: Vec<(String, Value)> = Vec::new();
    let mut add = |k: String, v: Value| {
        if let Ok(n) = k.parse::<i64>()
            && n >= 0
            && n.to_string() == k
        {
            int_members.push((k, v));
        } else {
            other_members.push((k, v));
        }
    };
    if is_obj(data) {
        for (k, v) in members(data) {
            add(k, v);
        }
    }
    if is_arr(data) {
        for (i, item) in items(data).into_iter().enumerate() {
            add(i.to_string(), item);
        }
    }
    if let Some(s) = as_str(data) {
        for (i, r) in s.chars().enumerate() {
            add(i.to_string(), str_val(&r.to_string()));
        }
    }
    // Stable ascending sort, as the original's bubble sort.
    int_members.sort_by_key(|(k, _)| k.parse::<i64>().unwrap_or(0));
    let mut payload = obj(int_members);
    payload = with(&payload, "type", str_val(type_));
    for (k, v) in other_members {
        payload = with(&payload, &k, v);
    }
    format!("event: {type_}\ndata: {}\n\n", js_stringify(&payload))
}

const FRAME_TERMINATORS: [&[u8]; 4] = [b"\r\n\r\n", b"\n\r\n", b"\r\n\n", b"\n\n"];

fn normalize_crlf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

/// Cut the first blank-line-terminated frame off `buf`.
fn split_frame(buf: &[u8]) -> Option<(String, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for term in FRAME_TERMINATORS {
        if buf.len() < term.len() {
            continue;
        }
        if let Some(idx) = buf.windows(term.len()).position(|window| window == term)
            && best.is_none_or(|(b, bl)| idx < b || (idx == b && term.len() > bl))
        {
            best = Some((idx, term.len()));
        }
    }
    let (idx, len) = best?;
    let end = idx + len;
    Some((normalize_crlf(&String::from_utf8_lossy(&buf[..end])), end))
}

/// Incremental SSE frame splitter (the original's `ReadSSE` over a
/// reader): frames are normalized to `\n` line endings and include
/// the terminating blank line, across arbitrary chunk boundaries.
/// Invalid UTF-8 is lossy-converted where Go keeps the raw bytes
/// (named gap; JSON payloads are UTF-8 by construction).
#[derive(Debug, Default)]
pub struct SseFrameSplitter {
    buf: Vec<u8>,
}

impl SseFrameSplitter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one chunk; returns the complete frames it finished.
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.push_bytes(chunk.as_bytes())
    }

    /// [`SseFrameSplitter::push`] over raw bytes.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some((frame, end)) = split_frame(&self.buf) {
            self.buf.drain(..end);
            frames.push(frame);
        }
        frames
    }

    /// End of stream: the final partial frame without its blank
    /// line, delivered as-is, or `None` when nothing is buffered.
    pub fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let rest = normalize_crlf(&String::from_utf8_lossy(&self.buf));
        self.buf.clear();
        Some(rest)
    }
}

/// Extract the joined `data:` payload of one SSE frame (comment
/// lines skipped, one leading space stripped, multiple data lines
/// joined with `\n`). `None` when the frame carries no data lines.
/// A bare payload with no field lines is returned as itself.
#[must_use]
pub fn frame_data(frame: &str) -> Option<String> {
    frame_payloads(frame).into_iter().next()
}

/// One payload per SSE event in `frame`: data lines accumulate until
/// a blank line; a trailing accumulation flushes at the end. Input
/// with no `data:` lines at all is a single bare payload.
pub(super) fn frame_payloads(frame: &str) -> Vec<String> {
    let normalized = normalize_crlf(frame);
    let mut payloads: Vec<String> = Vec::new();
    let mut data_lines: Vec<String> = Vec::new();
    let mut saw_data = false;
    let mut saw_sse_field = false;
    for line in normalized.split('\n') {
        if line.is_empty() {
            if !data_lines.is_empty() {
                payloads.push(data_lines.join("\n"));
                data_lines.clear();
            }
            continue;
        }
        if line.starts_with(':') {
            saw_sse_field = true;
            continue;
        }
        let (field, value) = match line.find(':') {
            Some(colon) => (
                &line[..colon],
                line[colon + 1..]
                    .strip_prefix(' ')
                    .unwrap_or(&line[colon + 1..]),
            ),
            None => (line, ""),
        };
        match field {
            "data" => {
                saw_data = true;
                saw_sse_field = true;
                data_lines.push(value.to_string());
            }
            "event" | "id" | "retry" => saw_sse_field = true,
            _ => {}
        }
    }
    if !data_lines.is_empty() {
        payloads.push(data_lines.join("\n"));
    }
    if !saw_data && !saw_sse_field {
        let trimmed = frame.trim_matches(|c: char| c.is_whitespace());
        if !trimmed.is_empty() {
            return vec![trimmed.to_string()];
        }
        return Vec::new();
    }
    payloads
}

/// Go `maxPendingJSON` (`usage.go:67` @`82f140b`): a single held
/// split-JSON fragment is capped at `1 MiB`.
pub const MAX_PENDING_JSON: usize = 1 << 20;

/// Outcome of feeding one SSE `data:` payload to
/// [`PendingJsonRejoiner`].
#[derive(Debug, PartialEq, Eq)]
pub enum PendingJson {
    /// A complete payload, ready to parse.
    Complete(String),
    /// Truncated JSON prefix held for its continuation (Go
    /// `pendingJSON`): emit nothing for this frame.
    Held,
    /// Named failure: malformed (not a truncated prefix) or the
    /// held fragment reached [`MAX_PENDING_JSON`]. The fragment is
    /// dropped; the caller skips the frame. Go returns an unmarshal
    /// error here; the handler lanes skip-and-continue, so the
    /// failure is named in the variant instead of silent.
    Dropped(&'static str),
}

/// Split-JSON SSE rejoin (Go `pendingJSON`,
/// `response_stream.go:68-92` @`82f140b`): some upstreams split one
/// JSON object across multiple SSE events. A payload that fails to
/// parse as a truncated prefix is held and prepended to the next
/// payload; a malformed payload or one at/over the cap is dropped
/// with a named reason. One rejoiner per stream (Go keys by
/// session; the encoder lanes are already per-request).
#[derive(Debug, Default)]
pub struct PendingJsonRejoiner {
    pending: String,
}

impl PendingJsonRejoiner {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &str) -> PendingJson {
        let joined = if self.pending.is_empty() {
            data.to_string()
        } else {
            let mut j = std::mem::take(&mut self.pending);
            j.push_str(data);
            j
        };
        if Value::parse(&joined).is_ok() {
            return PendingJson::Complete(joined);
        }
        if !is_truncated_json_prefix(&joined) {
            return PendingJson::Dropped("malformed stream chunk JSON");
        }
        if joined.len() >= MAX_PENDING_JSON {
            return PendingJson::Dropped("split-JSON fragment exceeded `1 MiB` cap");
        }
        self.pending = joined;
        PendingJson::Held
    }

    /// End of stream with a fragment still held: named failure,
    /// fragment dropped (Go prunes it stale; nothing is emitted).
    pub fn finish(&mut self) -> Option<&'static str> {
        if self.pending.is_empty() {
            None
        } else {
            self.pending.clear();
            Some("split-JSON fragment never completed")
        }
    }
}

/// Whether `text` is a valid JSON prefix cut mid-value (Go
/// `isTruncatedJSON`: "unexpected end of JSON input"), as opposed
/// to malformed data. Structural scan: bracket stack, string and
/// escape state, partial `true`/`false`/`null` literals. A complete
/// value, a bracket mismatch, or an invalid token is not truncated.
#[must_use]
pub fn is_truncated_json_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut i = 0;
    let mut saw_value = false;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\n' | b'\r' | b':' | b',' => i += 1,
            b'{' | b'[' => {
                stack.push(bytes[i]);
                saw_value = true;
                i += 1;
            }
            b'}' | b']' => {
                let want = if bytes[i] == b'}' { b'{' } else { b'[' };
                if stack.pop() != Some(want) {
                    return false;
                }
                i += 1;
            }
            b'"' => {
                saw_value = true;
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            closed = true;
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                if !closed {
                    return true; // cut mid-string
                }
            }
            b't' | b'f' | b'n' => {
                saw_value = true;
                let lit: &[u8] = match bytes[i] {
                    b't' => b"true",
                    b'f' => b"false",
                    _ => b"null",
                };
                let rest = &bytes[i..];
                if rest.len() < lit.len() {
                    return lit.starts_with(rest);
                }
                if !rest.starts_with(lit) {
                    return false;
                }
                i += lit.len();
            }
            b'-' | b'0'..=b'9' => {
                saw_value = true;
                while i < bytes.len()
                    && matches!(bytes[i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                {
                    i += 1;
                }
            }
            _ => return false,
        }
    }
    saw_value && !stack.is_empty()
}
