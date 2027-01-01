//! Stored-event secret redaction (G2). The persisted
//! detail is the typed [`Event`] only — no request/response
//! bodies are stored anywhere (`usageHistory`,
//! `requestDetails` all carry the same event) — but its
//! free-text labels are client-influenced and persisted
//! verbatim. Go masks its stored conversation payload with
//! an always-on secrets engine behind the literal gate
//! (`request_detail_redaction.go`); here the same gate +
//! mask run over every free-text field before an event is
//! recorded or imported, so a credential pasted into a
//! model name / client label / key name never reaches disk.
//! `api_key_display` is already masked (`sk-a•••1234`) and
//! is left alone — it would trip the gate on every row.
//! Detailed-log payloads (`request_payload` /
//! `response_payload`, `OmniRoute` `logPayloads` shape) get
//! the same treatment plus recursive sensitive-key masking
//! and inline-image data-URL replacement, bounded to
//! [`MAX_PAYLOAD_CHARS`] before they reach disk.

use super::types::Event;
use crate::guardrails::{has_secret_shape, mask_secret_text};

/// Mask credential-shaped spans in every free-text field.
/// Fast path: one literal scan over the joined labels; no
/// secret shape, no detector walk, event untouched.
pub(super) fn redact_event(event: &mut Event) {
    let joined = [
        &event.kind,
        &event.model,
        &event.requested_model,
        &event.upstream,
        &event.status,
        &event.finish_reason,
        &event.failover_from,
        &event.client,
        &event.api_key_id,
        &event.api_key_name,
    ]
    .iter()
    .map(|field| field.as_str())
    .collect::<Vec<_>>()
    .join("\n");
    if !has_secret_shape(joined.as_bytes()) {
        redact_detail_fields(event);
        return;
    }
    for field in [
        &mut event.kind,
        &mut event.model,
        &mut event.requested_model,
        &mut event.upstream,
        &mut event.status,
        &mut event.finish_reason,
        &mut event.failover_from,
        &mut event.client,
        &mut event.api_key_id,
        &mut event.api_key_name,
    ] {
        let masked = mask_secret_text(field);
        if let std::borrow::Cow::Owned(masked) = masked {
            *field = masked;
        }
    }
    redact_detail_fields(event);
}

/// Header names whose values are credentials and must never
/// be stored or served, even masked-partially: the whole
/// value is replaced. Substring match on the lowercased name.
const SENSITIVE_HEADER_NEEDLES: [&str; 14] = [
    "authorization",
    "cookie",
    "api-key",
    "apikey",
    "api_key",
    "token",
    "secret",
    "password",
    "credential",
    "auth",
    "session",
    "signature",
    "private",
    "key",
];

/// Bounds for stored headers: at most 32 entries, names
/// lowercased/truncated to 64 chars, values truncated to 256
/// chars with control characters stripped. Keeps a hostile
/// or chatty upstream from bloating every detail row.
const MAX_HEADERS: usize = 32;
const MAX_HEADER_NAME: usize = 64;
const MAX_HEADER_VALUE: usize = 256;
const MAX_UPSTREAM_ERROR: usize = 512;

fn bounded_text(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

/// Redact a header map for storage/serving: sensitive names
/// keep their name with value `[REDACTED]` (so the log shows
/// the header was present), other values are secret-masked
/// and bounded. Applied on record and again on API exposure
/// (defense in depth for imported/legacy rows).
#[must_use]
pub fn redact_headers(
    headers: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    headers
        .iter()
        .take(MAX_HEADERS)
        .filter_map(|(name, value)| {
            let name = bounded_text(&name.trim().to_ascii_lowercase(), MAX_HEADER_NAME);
            if name.is_empty() {
                return None;
            }
            let value = if SENSITIVE_HEADER_NEEDLES
                .iter()
                .any(|needle| name.contains(needle))
            {
                "[REDACTED]".to_string()
            } else {
                bounded_text(&mask_secret_text(value), MAX_HEADER_VALUE)
            };
            Some((name, value))
        })
        .collect()
}

/// Bound + mask free-text upstream error / effort / thinking
/// labels and the header maps on an event about to persist.
pub(super) fn redact_detail_fields(event: &mut Event) {
    event.upstream_error =
        bounded_text(&mask_secret_text(&event.upstream_error), MAX_UPSTREAM_ERROR);
    event.effort = bounded_text(&event.effort, 32);
    event.thinking = bounded_text(&event.thinking, 32);
    event.request_headers = redact_headers(&event.request_headers);
    event.response_headers = redact_headers(&event.response_headers);
    // Non-positive caps are "unknown", not a real cap.
    event.context_window = event.context_window.filter(|v| *v > 0);
    event.max_output_tokens = event.max_output_tokens.filter(|v| *v > 0);
    event.correlation_id = bounded_text(&mask_secret_text(&event.correlation_id), 128);
    event.connection_id = bounded_text(&event.connection_id, 128);
    event.ttft_ms = event.ttft_ms.filter(|v| *v >= 0);
    event.stream_chunks = event.stream_chunks.filter(|v| *v >= 0);
    event.request_payload = redact_payload(&event.request_payload);
    event.response_payload = redact_payload(&event.response_payload);
    event.client_raw_request_payload = redact_payload(&event.client_raw_request_payload);
    event.client_response_payload = redact_payload(&event.client_response_payload);
    event.provider_request_payload = redact_payload(&event.provider_request_payload);
    event.provider_response_payload = redact_payload(&event.provider_response_payload);
    event.provider_request_headers = redact_headers(&event.provider_request_headers);
    event.attempt_index = event.attempt_index.max(0);
}

/// Stored payload bound (chars, marker included):
/// full in/out like `OmniRoute` — an agent turn's whole
/// client/provider request and response, not a 32 Ki
/// head. Retention (row cap + storage MB) bounds the
/// total; a payload past this still truncates with the
/// marker, never silently.
pub(crate) const MAX_PAYLOAD_CHARS: usize = 1_048_576;
const TRUNCATION_MARKER: &str = "...[TRUNCATED]";
/// Above this the JSON walk is skipped and the textual
/// masker runs on the (already image-stripped) text, so a
/// multi-MB body never costs a second full parse; the
/// 1 Mi bound applies either way.
const MAX_JSON_WALK_CHARS: usize = 1_048_576;

/// Object keys whose values are credentials (segment match
/// on the lowercased key, so `max_tokens` / `prompt_tokens`
/// counters survive while `access_token` does not).
const SENSITIVE_KEY_SEGMENTS: [&str; 12] = [
    "authorization",
    "auth",
    "token",
    "secret",
    "password",
    "passwd",
    "credential",
    "credentials",
    "cookie",
    "session",
    "signature",
    "private",
];

fn sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let joined: String = lower.chars().filter(char::is_ascii_alphanumeric).collect();
    if joined.contains("apikey")
        || joined.contains("privatekey")
        || joined.contains("accesskey")
        || joined == "b64json"
    {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|segment| SENSITIVE_KEY_SEGMENTS.contains(&segment))
}

/// Replace inline image data URLs (`data:image/...;base64,…`,
/// `OmniRoute` `logPayloads` redaction) with `[REDACTED-IMAGE]`
/// so vision turns do not store megabytes of base64.
fn redact_image_data_urls(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("data:image/") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut rest_lower = lower.as_str();
    while let Some(at) = rest_lower.find("data:image/") {
        out.push_str(&rest[..at]);
        out.push_str("[REDACTED-IMAGE]");
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}')
            })
            .unwrap_or(tail.len());
        rest = &tail[end..];
        rest_lower = &rest_lower[at + end..];
    }
    out.push_str(rest);
    out
}

fn redact_json_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if sensitive_key(key) {
                    if key.eq_ignore_ascii_case("b64_json") {
                        *entry = serde_json::Value::String("[REDACTED-IMAGE]".to_string());
                    } else if !entry.is_null() {
                        *entry = serde_json::Value::String("[REDACTED]".to_string());
                    }
                } else {
                    redact_json_value(entry);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_json_value(item);
            }
        }
        serde_json::Value::String(text) => {
            let no_images = redact_image_data_urls(text);
            let masked = mask_secret_text(&no_images);
            if masked.as_ref() != text.as_str() {
                *text = masked.into_owned();
            }
        }
        _ => {}
    }
}

/// End index of the earliest sensitive key at/after
/// `cursor` with word boundaries on both sides
/// (`max_tokens` counters do not match `token`).
fn assignment_key_end(lower: &str, bytes: &[u8], cursor: usize) -> Option<usize> {
    const KEYS: [&str; 18] = [
        "authorization",
        "x-api-key",
        "access_token",
        "refresh_token",
        "auth_token",
        "client_secret",
        "private_key",
        "access_key",
        "api_key",
        "api-key",
        "apikey",
        "password",
        "passwd",
        "credential",
        "secret",
        "cookie",
        "token",
        "auth",
    ];
    // Earliest key occurrence at/after cursor with a
    // word boundary before it and a non-word char after.
    let mut hit: Option<(usize, usize)> = None;
    for key in KEYS {
        let mut from = cursor;
        while let Some(rel) = lower[from..].find(key) {
            let at = from + rel;
            let before_ok = at == 0
                || !matches!(bytes[at - 1], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-');
            let after = at + key.len();
            let after_ok = after >= bytes.len()
                || !matches!(bytes[after], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-');
            if before_ok && after_ok {
                if hit.is_none_or(|(best, _)| at < best) {
                    hit = Some((at, after));
                }
                break;
            }
            from = at + key.len();
        }
    }
    hit.map(|(_at, after)| after)
}

/// Textual sensitive-assignment masking for non-JSON
/// payloads (SSE frames, plain error bodies):
/// `"api_key": "…"`, `token=…`, `Authorization: Bearer …`.
fn redact_assignments(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0_usize;
    while cursor < text.len() {
        let hit = assignment_key_end(&lower, bytes, cursor);
        let Some(after_key) = hit else { break };
        // Skip optional quote, spaces, `:`/`=`, spaces.
        let mut probe = after_key;
        let skip = |mut i: usize, bytes: &[u8]| {
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            i
        };
        if probe < bytes.len() && matches!(bytes[probe], b'"' | b'\'') {
            probe += 1;
        }
        probe = skip(probe, bytes);
        if probe >= bytes.len() || !matches!(bytes[probe], b':' | b'=') {
            // Not an assignment (prose mention); copy past it.
            out.push_str(&text[cursor..after_key]);
            cursor = after_key;
            continue;
        }
        probe = skip(probe + 1, bytes);
        out.push_str(&text[cursor..probe]);
        if probe < bytes.len() && matches!(bytes[probe], b'"' | b'\'') {
            let quote = bytes[probe];
            let mut end = probe + 1;
            while end < bytes.len() && bytes[end] != quote {
                if bytes[end] == b'\\' {
                    end += 1;
                }
                end += 1;
            }
            out.push(bytes[probe] as char);
            out.push_str("[REDACTED]");
            if end < bytes.len() {
                out.push(quote as char);
                cursor = end + 1;
            } else {
                cursor = end;
            }
        } else {
            let mut end = probe;
            while end < bytes.len()
                && !matches!(
                    bytes[end],
                    b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']' | b';' | b'&' | b'"' | b'\''
                )
            {
                end += 1;
            }
            if end == probe {
                cursor = probe;
                continue;
            }
            // `Authorization: Bearer <token>`: the scheme
            // word alone is not the credential.
            if text[probe..end].eq_ignore_ascii_case("bearer")
                || text[probe..end].eq_ignore_ascii_case("basic")
            {
                let mut token_end = skip(end, bytes);
                while token_end < bytes.len()
                    && !matches!(
                        bytes[token_end],
                        b' ' | b'\t'
                            | b'\r'
                            | b'\n'
                            | b','
                            | b'}'
                            | b']'
                            | b';'
                            | b'&'
                            | b'"'
                            | b'\''
                    )
                {
                    token_end += 1;
                }
                end = token_end;
            }
            out.push_str("[REDACTED]");
            cursor = end;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// Redact + bound one stored payload: inline images out,
/// sensitive JSON keys masked recursively (textual
/// assignment masking for SSE/plain bodies), credential
/// shapes masked, control chars stripped (newlines kept),
/// capped at [`MAX_PAYLOAD_CHARS`] with a truncation
/// marker. Applied on record/import and again on API
/// exposure (defense in depth for legacy rows).
#[must_use]
pub fn redact_payload(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let no_images = redact_image_data_urls(text);
    let masked = if no_images.chars().count() <= MAX_JSON_WALK_CHARS
        && let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&no_images)
    {
        redact_json_value(&mut value);
        value.to_string()
    } else {
        mask_secret_text(&redact_assignments(&no_images)).into_owned()
    };
    let cleaned: String = masked
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    if cleaned.chars().count() <= MAX_PAYLOAD_CHARS {
        return cleaned;
    }
    let keep = MAX_PAYLOAD_CHARS - TRUNCATION_MARKER.chars().count();
    let mut out: String = cleaned.chars().take(keep).collect();
    out.push_str(TRUNCATION_MARKER);
    out
}

#[cfg(test)]
mod tests {
    use super::{MAX_PAYLOAD_CHARS, redact_event, redact_payload};
    use crate::activity::types::Event;

    #[test]
    fn stored_event_labels_are_masked_display_kept() {
        let mut event = Event {
            model: "sk-abcdefghijklmnopqrstuvwxyz0123456789".to_string(),
            client: "Bearer abcdefghijklmnop".to_string(),
            api_key_name: "password=hunter2hunter2".to_string(),
            api_key_display: "sk-a•••1234".to_string(),
            ..Event::default()
        };
        redact_event(&mut event);
        assert_eq!(event.model, "[REDACTED]");
        assert_eq!(event.client, "Bearer [REDACTED]");
        assert_eq!(event.api_key_name, "password=[REDACTED]");
        assert_eq!(event.api_key_display, "sk-a•••1234");
        let mut clean = Event {
            model: "gpt-x".to_string(),
            ..Event::default()
        };
        redact_event(&mut clean);
        assert_eq!(clean.model, "gpt-x");
    }

    #[test]
    fn payload_redaction_recursive_images_and_bound() {
        let payload = redact_payload(
            r#"{"model":"m","max_tokens":64,"api_key":"sk-live-1234567890abcdef","nested":{"Authorization":"Bearer abcdefghijklmnop","password":"hunter2hunter2","messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUg"}}]}]},"usage":{"prompt_tokens":10,"access_token":"tok-1234567890"}}"#,
        );
        for leaked in [
            "sk-live-1234567890abcdef",
            "abcdefghijklmnop",
            "hunter2hunter2",
            "iVBORw0KGgo",
            "tok-1234567890",
            "data:image",
        ] {
            assert!(!payload.contains(leaked), "leaked {leaked}: {payload}");
        }
        assert!(payload.contains("[REDACTED-IMAGE]"), "{payload}");
        assert!(payload.contains("[REDACTED]"), "{payload}");
        // Counters are not credentials.
        assert!(payload.contains("\"max_tokens\":64"), "{payload}");
        assert!(payload.contains("\"prompt_tokens\":10"), "{payload}");
        // SSE / plain text: textual assignment masking.
        let sse = redact_payload(
            "data: {\"token\":\"abc123456789\",\"choices\":[]}\nAuthorization: Bearer abcdefghijklmnop\n",
        );
        assert!(!sse.contains("abc123456789"), "{sse}");
        assert!(!sse.contains("abcdefghijklmnop"), "{sse}");
        // Bound + truncation marker.
        let big = redact_payload(&format!("{{\"content\":\"{}\"}}", "x".repeat(1_100_000)));
        assert_eq!(big.chars().count(), MAX_PAYLOAD_CHARS);
        assert!(
            big.ends_with("...[TRUNCATED]"),
            "{}",
            &big[big.len() - 32..]
        );
        assert_eq!(redact_payload(""), "");
    }
}
