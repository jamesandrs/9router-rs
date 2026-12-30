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
}

#[cfg(test)]
mod tests {
    use super::redact_event;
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
}
