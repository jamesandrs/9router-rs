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

/// Single SSE frame cap: a no-terminator upstream cannot grow
/// the splitter buffer without bound. Oversize frames are
/// dropped (counted in [`SseFrameSplitter::dropped_frames`])
/// and parsing resumes at the next blank-line terminator.
pub const MAX_SSE_FRAME_BYTES: usize = 1 << 20;

/// First blank-line terminator at/after `from`: `(start, len)`.
fn find_terminator(buf: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for term in FRAME_TERMINATORS {
        if buf.len() < from + term.len() {
            continue;
        }
        if let Some(rel) = buf[from..]
            .windows(term.len())
            .position(|window| window == term)
        {
            let idx = from + rel;
            if best.is_none_or(|(b, bl)| idx < b || (idx == b && term.len() > bl)) {
                best = Some((idx, term.len()));
            }
        }
    }
    best
}

/// Incremental SSE frame splitter (the original's `ReadSSE` over a
/// reader): frames are normalized to `\n` line endings and include
/// the terminating blank line, across arbitrary chunk boundaries.
/// Invalid UTF-8 is lossy-converted where Go keeps the raw bytes
/// (named gap; JSON payloads are UTF-8 by construction). A scan
/// cursor keeps total work linear in stream size; frames over
/// [`MAX_SSE_FRAME_BYTES`] are dropped, never buffered whole.
#[derive(Debug, Default)]
pub struct SseFrameSplitter {
    buf: Vec<u8>,
    /// Consumed prefix of `buf` (compacted lazily, no per-frame
    /// `drain` memmove).
    start: usize,
    /// Terminator scan cursor: bytes before it (minus a 3-byte
    /// overlap for a split terminator) are known terminator-free.
    scan: usize,
    /// Dropping an oversize frame until its terminator.
    discarding: bool,
    dropped_frames: usize,
}

impl SseFrameSplitter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Oversize frames dropped at the cap so far.
    #[must_use]
    pub fn dropped_frames(&self) -> usize {
        self.dropped_frames
    }

    /// Feed one chunk; returns the complete frames it finished.
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.push_bytes(chunk.as_bytes())
    }

    /// [`SseFrameSplitter::push`] over raw bytes.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut frames = Vec::new();
        loop {
            let from = self.scan.saturating_sub(3).max(self.start);
            let Some((idx, len)) = find_terminator(&self.buf, from) else {
                if !self.discarding && self.buf.len() - self.start > MAX_SSE_FRAME_BYTES {
                    self.dropped_frames += 1;
                    self.discarding = true;
                    continue;
                }
                self.scan = self.buf.len();
                break;
            };
            let end = idx + len;
            if self.discarding {
                self.discarding = false;
            } else if end - self.start > MAX_SSE_FRAME_BYTES {
                self.dropped_frames += 1;
            } else {
                frames.push(normalize_crlf(&String::from_utf8_lossy(
                    &self.buf[self.start..end],
                )));
            }
            self.start = end;
            self.scan = end;
        }
        // Bound retained bytes: drop the consumed prefix, and
        // while discarding keep only a terminator-overlap tail.
        if self.discarding {
            let keep_from = self.buf.len().saturating_sub(3).max(self.start);
            self.buf.drain(..keep_from);
            self.start = 0;
            self.scan = self.buf.len();
        } else if self.start == self.buf.len() {
            self.buf.clear();
            self.start = 0;
            self.scan = 0;
        } else if self.start >= 65_536 {
            self.buf.drain(..self.start);
            self.scan -= self.start;
            self.start = 0;
        }
        frames
    }

    /// End of stream: the final partial frame without its blank
    /// line, delivered as-is, or `None` when nothing is buffered
    /// (or an oversize frame is being discarded).
    pub fn finish(&mut self) -> Option<String> {
        if self.discarding || self.start >= self.buf.len() {
            self.buf.clear();
            self.start = 0;
            self.scan = 0;
            self.discarding = false;
            return None;
        }
        let rest = normalize_crlf(&String::from_utf8_lossy(&self.buf[self.start..]));
        self.buf.clear();
        self.start = 0;
        self.scan = 0;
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

#[cfg(test)]
mod tests {
    use super::{MAX_SSE_FRAME_BYTES, SseFrameSplitter};

    #[test]
    fn oversize_frame_dropped_and_stream_resumes() {
        let mut splitter = SseFrameSplitter::new();
        let big = vec![b'x'; MAX_SSE_FRAME_BYTES + 10];
        assert_eq!(splitter.push_bytes(&big), [] as [String; 0]);
        assert_eq!(splitter.dropped_frames(), 1);
        // Terminator ends the dropped frame; next frame parses.
        let frames = splitter.push("\n\ndata: ok\n\n");
        assert_eq!(frames, vec!["data: ok\n\n".to_string()]);
        assert!(splitter.finish().is_none());
    }

    #[test]
    fn split_terminator_and_partial_frame() {
        let mut splitter = SseFrameSplitter::new();
        assert_eq!(splitter.push("data: a\r"), [] as [String; 0]);
        assert_eq!(splitter.push("\n\r\n"), vec!["data: a\n\n".to_string()]);
        assert_eq!(splitter.push("data: b"), [] as [String; 0]);
        assert_eq!(splitter.finish().as_deref(), Some("data: b"));
    }
}
