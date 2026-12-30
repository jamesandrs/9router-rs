//! G4 privacy placeholders (Go `masking.go` +
//! `masking_pipeline.go` @82f140b, unwired in Go — wired
//! here behind a default-off setting at Jayden's choice):
//! detected PII/secret values leave for the provider as
//! stable `{{KIND_8hex}}` placeholders (SHA-256 suffix, so
//! the same value maps identically across requests and
//! prompt caches stay valid) and placeholders in the reply
//! restore to the original values. The reverse table lives
//! in request-scoped memory only — never logged, persisted,
//! or audited (Debug shows the count only). Restore runs
//! outside the outbound guardrail scan, so a restored echo
//! is not re-masked; a placeholder the client forged only
//! restores when it names a value masked in this same
//! request. Fail-closed: enabled + oversize/non-object body
//! answers 503 rather than forwarding unmasked (divergence
//! from Go's over-cap forward, per plan recommendation).

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::engine::Engine;
use super::types::{MAX_SCAN_BODY, MaskAllow, STRUCTURAL_TOP_LEVEL};

/// Request-scoped inbound guard state threaded to the
/// outbound stage: G3 restore set + G4 privacy masker.
#[derive(Default)]
pub struct InboundGuard {
    pub mask_allow: MaskAllow,
    pub privacy: Option<PrivacyMasker>,
}

impl std::fmt::Debug for InboundGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "InboundGuard(allow {}, privacy {:?})",
            self.mask_allow.len(),
            self.privacy
        )
    }
}

/// Typed `privacyMaskingEnabled` settings read: default
/// `false` (opt-in; Go's masking switch is off by
/// default too). Only explicit true enables.
#[must_use]
pub fn privacy_masking_enabled(raw: &Map<String, Value>) -> bool {
    match raw.get("privacyMaskingEnabled") {
        Some(Value::Bool(value)) => *value,
        Some(Value::String(text)) => matches!(text.as_str(), "true" | "1"),
        _ => false,
    }
}

/// Go `MaskingUnavailable` envelope, exact shape.
pub const PRIVACY_UNAVAILABLE_BODY: &str = r#"{"error":{"message":"masking is enabled but unavailable","type":"masking_unavailable","code":503}}"#;

/// Per-request placeholder table (Go `Masker`).
#[derive(Default, Clone)]
pub struct PrivacyMasker {
    by_placeholder: HashMap<String, String>,
}

impl std::fmt::Debug for PrivacyMasker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PrivacyMasker({} values)", self.by_placeholder.len())
    }
}

impl PrivacyMasker {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_placeholder.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.by_placeholder.len()
    }

    fn placeholder_for(&mut self, kind: &str, value: &str) -> String {
        let hash = router_core::sha256::hex_digest(value.as_bytes());
        let kind = normalise_kind(kind);
        // 8 hex (Go); extend on the astronomically unlikely
        // same-placeholder/different-value collision instead
        // of Go's silent first-wins loss.
        for take in [8usize, 16, 32, 64] {
            let placeholder = format!("{{{{{kind}_{}}}}}", &hash[..take]);
            match self.by_placeholder.get(&placeholder) {
                None => {
                    self.by_placeholder
                        .insert(placeholder.clone(), value.to_string());
                    return placeholder;
                }
                Some(existing) if existing == value => return placeholder,
                Some(_) => {}
            }
        }
        unreachable!("full SHA-256 placeholder collision")
    }

    /// Mask one text: PII + secrets detectors (injection is
    /// a prompt-shape signal, not a value to placeholder).
    pub fn mask_text(&mut self, engine: &Engine, text: &str) -> String {
        let decision = engine.scan(text);
        if decision.findings.is_empty() {
            return text.to_string();
        }
        let mut spans: Vec<(usize, usize, String)> = decision
            .findings
            .iter()
            .filter(|f| f.start < f.end && f.end <= text.len())
            .map(|f| (f.start, f.end, f.entity.clone()))
            .collect();
        spans.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        let mut out = String::with_capacity(text.len());
        let mut cursor = 0usize;
        let mut iter = spans.into_iter().peekable();
        while let Some((start, mut end, kind)) = iter.next() {
            if start < cursor {
                continue;
            }
            while let Some(next) = iter.peek() {
                if next.0 > end {
                    break;
                }
                end = end.max(next.1);
                iter.next();
            }
            out.push_str(&text[cursor..start]);
            let placeholder = self.placeholder_for(&kind, &text[start..end]);
            out.push_str(&placeholder);
            cursor = end;
        }
        out.push_str(&text[cursor..]);
        out
    }

    fn mask_value(&mut self, engine: &Engine, value: &mut Value, top: bool) {
        match value {
            Value::String(text) => {
                let masked = self.mask_text(engine, text);
                *text = masked;
            }
            Value::Array(items) => {
                for item in items {
                    self.mask_value(engine, item, false);
                }
            }
            Value::Object(map) => {
                for (key, item) in map.iter_mut() {
                    // Structural top-level fields are request
                    // shape, not content (same divergence as
                    // inbound masking); keys never rename.
                    if top && STRUCTURAL_TOP_LEVEL.contains(&key.as_str()) {
                        continue;
                    }
                    self.mask_value(engine, item, false);
                }
            }
            _ => {}
        }
    }

    /// Mask a chat-lane JSON body. `None` = fail-closed
    /// 503 (oversize / non-object / unparseable): masking
    /// was asked for and cannot run, so the request is held
    /// rather than sent as written.
    #[must_use]
    pub fn mask_body(body: &str) -> Option<(String, Self)> {
        if body.len() > MAX_SCAN_BODY {
            return None;
        }
        let mut payload: Value = serde_json::from_str(body).ok()?;
        if !payload.is_object() {
            return None;
        }
        let engine = Engine::new(&["pii".to_string(), "secrets".to_string()], "mask", &[]);
        let mut masker = Self::default();
        masker.mask_value(&engine, &mut payload, true);
        if masker.is_empty() {
            // Nothing detected: forward original bytes.
            return Some((body.to_string(), masker));
        }
        Some((payload.to_string(), masker))
    }

    /// Restore placeholders in plain text (Go `Unmask`).
    #[must_use]
    pub fn restore_text(&self, text: &str) -> String {
        if self.by_placeholder.is_empty() || !text.contains("{{") {
            return text.to_string();
        }
        let mut out = text.to_string();
        // Longest first so an extended-collision placeholder
        // is not shadowed by its 8-hex prefix sibling.
        let mut placeholders: Vec<&String> = self.by_placeholder.keys().collect();
        placeholders.sort_by_key(|p| std::cmp::Reverse(p.len()));
        for placeholder in placeholders {
            if out.contains(placeholder.as_str()) {
                out = out.replace(placeholder, &self.by_placeholder[placeholder]);
            }
        }
        out
    }

    fn restore_value(&self, value: &mut Value) {
        match value {
            Value::String(text) => {
                let restored = self.restore_text(text);
                *text = restored;
            }
            Value::Array(items) => {
                for item in items {
                    self.restore_value(item);
                }
            }
            Value::Object(map) => {
                let keys: Vec<String> = map.keys().cloned().collect();
                for key in keys {
                    if let Some(mut item) = map.remove(&key) {
                        self.restore_value(&mut item);
                        map.insert(self.restore_text(&key), item);
                    }
                }
            }
            _ => {}
        }
    }

    /// Restore a reply body: JSON walks string values/keys;
    /// SSE restores per frame plus placeholders split across
    /// consecutive delta strings (content/text/arguments/
    /// thinking channels); anything else is plain text.
    #[must_use]
    pub fn restore_body(&self, body: &[u8]) -> Vec<u8> {
        if self.by_placeholder.is_empty() {
            return body.to_vec();
        }
        let text = String::from_utf8_lossy(body);
        if let Ok(mut payload) = serde_json::from_str::<Value>(&text) {
            self.restore_value(&mut payload);
            return payload.to_string().into_bytes();
        }
        if text.contains("data:") {
            return self.restore_sse(&text).into_bytes();
        }
        self.restore_text(&text).into_bytes()
    }

    fn restore_sse(&self, text: &str) -> String {
        // Parse frames; keep non-data lines verbatim.
        let mut lines: Vec<String> = Vec::new();
        let mut frames: Vec<Option<Value>> = Vec::new();
        for line in text.split('\n') {
            let data = line
                .strip_prefix("data:")
                .map(str::trim)
                .filter(|d| !d.is_empty() && *d != "[DONE]");
            let parsed = data.and_then(|d| serde_json::from_str::<Value>(d).ok());
            frames.push(parsed);
            lines.push(line.to_string());
        }
        // Candidate delta strings in wire order.
        let mut locations: Vec<(usize, Vec<PathSeg>)> = Vec::new();
        for (idx, frame) in frames.iter().enumerate() {
            if let Some(value) = frame {
                collect_candidates(value, &mut Vec::new(), &mut |path| {
                    locations.push((idx, path));
                });
            }
        }
        // Split-placeholder hold-back across consecutive
        // candidate strings: a trailing fragment that is a
        // proper prefix of a known placeholder is held and
        // prepended to the next candidate.
        let mut pending = String::new();
        let mut last: Option<(usize, Vec<PathSeg>)> = None;
        for (idx, path) in &locations {
            let Some(frame) = frames[*idx].as_mut() else {
                continue;
            };
            let Some(slot) = get_path_mut(frame, path) else {
                continue;
            };
            let Value::String(current) = slot else {
                continue;
            };
            let mut joined = std::mem::take(&mut pending);
            joined.push_str(current);
            if let Some(held) = self.held_fragment(&joined) {
                pending = joined.split_off(joined.len() - held);
            }
            *current = self.restore_text(&joined);
            last = Some((*idx, path.clone()));
        }
        if !pending.is_empty()
            && let Some((idx, path)) = last
            && let Some(frame) = frames[idx].as_mut()
            && let Some(Value::String(slot)) = get_path_mut(frame, &path)
        {
            // Stream ended mid-placeholder: pass the fragment
            // through verbatim rather than dropping it.
            slot.push_str(&pending);
        }
        // Restore non-candidate strings per frame, re-render.
        let mut out = String::with_capacity(text.len());
        for (idx, line) in lines.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            if let Some(frame) = &mut frames[idx] {
                self.restore_value(frame);
                out.push_str("data: ");
                out.push_str(&frame.to_string());
            } else {
                out.push_str(&self.restore_text(line));
            }
        }
        out
    }

    /// Length of the trailing fragment of `text` that is a
    /// proper prefix of a known placeholder (bounded by the
    /// longest placeholder), if any.
    fn held_fragment(&self, text: &str) -> Option<usize> {
        let max = self.by_placeholder.keys().map(String::len).max()?;
        let start = text.len().saturating_sub(max - 1);
        // Fragment must begin at a char boundary with "{{".
        for (offset, _) in text[start..].match_indices("{{") {
            let fragment = &text[start + offset..];
            if self
                .by_placeholder
                .keys()
                .any(|p| p.len() > fragment.len() && p.starts_with(fragment))
            {
                return Some(fragment.len());
            }
        }
        None
    }
}

#[derive(Clone)]
enum PathSeg {
    Key(String),
    Index(usize),
}

const CANDIDATE_KEYS: &[&str] = &[
    "content",
    "text",
    "arguments",
    "thinking",
    "reasoning",
    "reasoning_content",
];

fn collect_candidates(value: &Value, path: &mut Vec<PathSeg>, emit: &mut impl FnMut(Vec<PathSeg>)) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                path.push(PathSeg::Key(key.clone()));
                if CANDIDATE_KEYS.contains(&key.as_str()) && item.is_string() {
                    emit(path.clone());
                } else {
                    collect_candidates(item, path, emit);
                }
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                path.push(PathSeg::Index(index));
                collect_candidates(item, path, emit);
                path.pop();
            }
        }
        _ => {}
    }
}

fn get_path_mut<'a>(value: &'a mut Value, path: &[PathSeg]) -> Option<&'a mut Value> {
    let mut current = value;
    for seg in path {
        current = match (seg, current) {
            (PathSeg::Key(key), Value::Object(map)) => map.get_mut(key)?,
            (PathSeg::Index(index), Value::Array(items)) => items.get_mut(*index)?,
            _ => return None,
        };
    }
    Some(current)
}

fn normalise_kind(entity: &str) -> String {
    let kind: String = entity
        .chars()
        .map(|c| {
            if c == ' ' || c == '-' {
                '_'
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect();
    if kind.is_empty() {
        "SECRET".to_string()
    } else {
        kind
    }
}

/// Incremental privacy restore over normalized chat
/// SSE: frames restore as they arrive; a frame whose
/// last candidate string ends in a placeholder
/// fragment is held until the next frame completes
/// it (split-placeholder parity with `restore_body`).
pub struct PrivacyStreamRestorer {
    masker: PrivacyMasker,
    held: String,
}

impl PrivacyStreamRestorer {
    #[must_use]
    pub fn new(masker: PrivacyMasker) -> Self {
        Self {
            masker,
            held: String::new(),
        }
    }

    fn ends_in_fragment(&self, text: &str) -> bool {
        // Last candidate delta string in the frame(s).
        let mut last: Option<String> = None;
        for line in text.lines() {
            let Some(data) = line
                .strip_prefix("data:")
                .map(str::trim)
                .filter(|d| !d.is_empty() && *d != "[DONE]")
            else {
                continue;
            };
            let Ok(frame) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            collect_candidates(&frame, &mut Vec::new(), &mut |path| {
                if let Some(Value::String(value)) = get_path(&frame, &path) {
                    last = Some(value.clone());
                }
            });
        }
        last.is_some_and(|value| self.masker.held_fragment(&value).is_some())
    }

    /// Feed one complete SSE frame (or chunk of
    /// frames); returns restored bytes to send now
    /// (empty while a split placeholder is held).
    pub fn push(&mut self, text: &str) -> String {
        let mut combined = std::mem::take(&mut self.held);
        combined.push_str(text);
        if self.ends_in_fragment(&combined) {
            self.held = combined;
            return String::new();
        }
        String::from_utf8_lossy(&self.masker.restore_body(combined.as_bytes())).into_owned()
    }

    /// Stream end: restore whatever was held (a
    /// trailing fragment passes verbatim).
    pub fn finish(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        if held.is_empty() {
            return String::new();
        }
        String::from_utf8_lossy(&self.masker.restore_body(held.as_bytes())).into_owned()
    }
}

fn get_path<'a>(value: &'a Value, path: &[PathSeg]) -> Option<&'a Value> {
    let mut current = value;
    for seg in path {
        current = match (seg, current) {
            (PathSeg::Key(key), Value::Object(map)) => map.get(key)?,
            (PathSeg::Index(index), Value::Array(items)) => items.get(*index)?,
            _ => return None,
        };
    }
    Some(current)
}
