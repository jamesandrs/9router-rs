//! Stored-event secret redaction (G2). The persisted
//! detail is the typed [`Event`] only — no request/response
//! bodies are stored anywhere (JSONL, `usageHistory`,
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
