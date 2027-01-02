use std::collections::BTreeSet;

use router_providers::zen_catalog::ModelDef;
use router_providers::zen_executor::retry_after_ms;
use router_translator::value::Value;

/// What parking a transient failure does to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkAction {
    /// `MarkRateLimited(id, ms)` with this raw ms (clamped inside).
    RateLimited(i64),
    /// `MarkRefused(id)` — 30 minute park.
    Refused,
    /// No cooldown mark (capability mismatch only).
    None,
}

/// A transient upstream failure worth failing over from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transient {
    pub wait_ms: i64,
    pub mark: MarkAction,
}

/// Transient classification from the bansos error branch: refused
/// (401/403), `unavailable_model`, capability mismatch messages,
/// 429 and 5xx fail over; anything else is returned to the caller.
/// `cooldown_remaining_ms` is read after the mark in bansos, so the
/// caller passes the post-mark remaining for refused/429 (the
/// driver marks first, then reads — see `mark_then_remaining`).
#[must_use]
pub fn transient_classify(
    status: i64,
    err_code: &str,
    err_msg: &str,
    needs_tools: bool,
    needs_vision: bool,
    retry_after: &str,
    retry_after_ms_header: &str,
) -> Option<Transient> {
    let refused = status == 401 || status == 403;
    let capability = (needs_tools && tools_unsupported(err_msg))
        || (needs_vision && vision_unsupported(err_msg));
    let unavailable = err_code == "unavailable_model";
    let transient_status = refused || unavailable || capability || status == 429 || status >= 500;
    if !transient_status {
        return None;
    }
    // wait_ms for refused/429 is CooldownRemainingMs after marking;
    // -1 signals the driver to mark and read it back.
    let (wait_ms, mark) = if unavailable {
        (5 * 60_000, MarkAction::RateLimited(5 * 60_000))
    } else if refused {
        (-1, MarkAction::Refused)
    } else if status == 429 {
        let ms = retry_after_ms(retry_after, retry_after_ms_header, err_msg).unwrap_or(0);
        (-1, MarkAction::RateLimited(ms))
    } else if status >= 500 {
        // Divergence from bansos (5xx failed over with no
        // park): Harry's device log 2026-12-30 showed a
        // combo head (`ag/gemini-helium-high`) 502ing on
        // every request for 15+ minutes, each time paying
        // the full upstream attempt before falling back.
        // Park 60s like a default 429 so preflight skips
        // straight to the fallback (debug log) and the
        // model is retried once the park expires.
        (-1, MarkAction::RateLimited(60_000))
    } else {
        (0, MarkAction::None)
    };
    Some(Transient { wait_ms, mark })
}

/// Per-connection/account failover: is this reply this
/// key's/account's failure, so the next in priority order
/// gets the request? Auth/quota/limit shapes advance —
/// 401/402/403/404/408/429/5xx, quota-worded 400, and a
/// 200 error envelope (limit under HTTP 200). Plain
/// request-shaped 4xx (400 bad request, 422) stays
/// terminal: every key would reject it identically.
/// Device: first key limited, second not, no failover
/// until manual reorder — the limit shape was terminal.
#[must_use]
pub fn connection_retryable(status: u16, body: &[u8], content_type: Option<&str>) -> bool {
    if matches!(status, 401 | 402 | 403 | 404 | 408 | 429) || status >= 500 {
        return true;
    }
    if status == 200 {
        return super::envelope_error(body, content_type).is_some()
            || !super::peek_stream_error(body, content_type).is_empty();
    }
    if status == 400 {
        let text = String::from_utf8_lossy(body).to_lowercase();
        return [
            "insufficient_quota",
            "quota",
            "rate limit",
            "rate_limit",
            "too many requests",
            "insufficient credit",
            "insufficient balance",
            "out of credit",
            "billing",
            "limit exceeded",
            "usage limit",
            "resource_exhausted",
            "resource exhausted",
            "throttl",
            "capacity",
            "overloaded",
            "daily limit",
            "额度不足",
            "配额不足",
            "限额",
            "频率限制",
        ]
        .iter()
        .any(|needle| text.contains(needle));
    }
    false
}

/// `toolsUnsupportedRE` (case-insensitive).
#[must_use]
pub fn tools_unsupported(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "does not support tools",
        "does not supports tools",
        "doesn't support tools",
        "doesn't supports tools",
        "not support tools",
        "not supports tools",
        "does not support tool use",
        "does not supports tool use",
        "doesn't support tool use",
        "doesn't supports tool use",
        "not support tool use",
        "not supports tool use",
        "does not support tool calls",
        "does not supports tool calls",
        "doesn't support tool calls",
        "doesn't supports tool calls",
        "not support tool calls",
        "not supports tool calls",
        "does not support function calling",
        "does not supports function calling",
        "doesn't support function calling",
        "doesn't supports function calling",
        "not support function calling",
        "not supports function calling",
        "support tool use",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// `visionUnsupported` (case-insensitive).
#[must_use]
pub fn vision_unsupported(message: &str) -> bool {
    let lower = message.to_lowercase();
    if lower.contains("image input is not supported") {
        return true;
    }
    for verb in [
        "does not support",
        "does not supports",
        "doesn't support",
        "doesn't supports",
        "not support",
        "not supports",
    ] {
        for noun in ["vision", "image", "images", "image input", "multimodal"] {
            if lower.contains(&format!("{verb} {noun}")) {
                return true;
            }
        }
    }
    false
}

/// `declaredToolNames`: function-tool names plus bare tool names.
#[must_use]
pub fn declared_tool_names(body: &Value) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let Some(Value::Array(tools)) = body.get("tools") else {
        return names;
    };
    for tool in tools {
        if let Some(function) = tool.get("function")
            && matches!(function, Value::Object(_))
        {
            if let Some(name) = function.get("name").and_then(Value::as_str) {
                names.insert(name.to_string());
            }
        } else if let Some(name) = tool.get("name").and_then(Value::as_str) {
            names.insert(name.to_string());
        }
    }
    names
}

/// `hasImageInput`: any message content part typed as an image.
#[must_use]
pub fn has_image_input(body: &Value) -> bool {
    let Some(Value::Array(messages)) = body.get("messages") else {
        return false;
    };
    for message in messages {
        let Some(Value::Array(parts)) = message.get("content") else {
            continue;
        };
        for part in parts {
            if matches!(
                part.get("type").and_then(Value::as_str),
                Some("image_url" | "input_image" | "image")
            ) {
                return true;
            }
        }
    }
    false
}

/// `hasImage`: the model accepts image input.
#[must_use]
pub fn has_image(model: &ModelDef) -> bool {
    model.input.iter().any(|input| input == "image")
}

/// Capability pre-check: `(needs_tools, needs_vision, incapable,
/// what)` where `what` is the bansos message noun when incapable.
#[must_use]
pub fn capability(body: &Value, model: &ModelDef) -> (bool, bool, bool, &'static str) {
    let needs_tools = !declared_tool_names(body).is_empty();
    let needs_vision = has_image_input(body);
    // Custom-node capabilities are unknown (listing carries
    // no modalities): never preflight-skip them for vision,
    // mirroring supports_tools=None. Upstream refusal still
    // classifies transient via the message checks.
    let vision_known = matches!(model.source.as_str(), "zen" | "kilo");
    let incapable = (needs_tools && model.supports_tools == Some(false))
        || (needs_vision && vision_known && !has_image(model));
    let what = if needs_vision && !has_image(model) {
        "image input"
    } else {
        "tool calls"
    };
    (needs_tools, needs_vision, incapable, what)
}

/// Banned/disabled account signal: deactivation
/// sentence, or account-disabled with a violation.
/// Never bare `tos_violation` / generic 403.
#[must_use]
pub fn banned_signal(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("this service has been disabled in this account")
        || (lower.contains("account disabled") && lower.contains("violation"))
}
