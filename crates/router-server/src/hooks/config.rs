use serde_json::{Map, Value, json};

pub const STAGE_PRE: &str = "pre_call";
pub const STAGE_POST: &str = "post_call";
pub(super) const DEFAULT_TIMEOUT_MS: u64 = 5_000;
pub(super) const MAX_TIMEOUT_MS: u64 = 30_000;
/// Go `constants.MaxUpstreamBodyBytes` parity for the hook
/// response read (truncated at the cap, like `LimitReader`).
pub(super) const MAX_HOOK_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
pub(super) const MAX_REDIRECTS: usize = 5;

/// One configured hook (`db.HookConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookConfig {
    pub url: String,
    pub timeout_ms: u64,
    pub blocking: bool,
}

/// Resolved hook lists from raw settings. Malformed
/// entries are skipped (settings write validates shape;
/// hand-edited config must not break dispatch).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookLists {
    pub pre: Vec<HookConfig>,
    pub post: Vec<HookConfig>,
}

impl HookLists {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pre.is_empty() && self.post.is_empty()
    }
}

fn parse_list(raw: &Map<String, Value>, key: &str) -> Vec<HookConfig> {
    let Some(rows) = raw.get(key).and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(Value::as_object)
        .filter_map(|row| {
            let url = row.get("url")?.as_str()?.trim().to_string();
            if url.is_empty() {
                return None;
            }
            let timeout_ms = row
                .get("timeoutMs")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                // Clamp before cast: v in (0, MAX] here.
                .map_or(DEFAULT_TIMEOUT_MS, |v| {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let ms = v.min(30_000.0).round() as u64; // MAX_TIMEOUT_MS
                    ms
                })
                .min(MAX_TIMEOUT_MS);
            Some(HookConfig {
                url,
                timeout_ms,
                blocking: row
                    .get("blocking")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

#[must_use]
pub fn from_raw(raw: &Map<String, Value>) -> HookLists {
    HookLists {
        pre: parse_list(raw, "preCallHooks"),
        post: parse_list(raw, "postCallHooks"),
    }
}

/// Doctor line: counts only, never URLs.
#[must_use]
pub fn doctor_line(lists: &HookLists) -> String {
    if lists.is_empty() {
        "hooks:    none configured (preCallHooks/postCallHooks in settings JSON; no dashboard editor)".to_string()
    } else {
        format!(
            "hooks:    pre {} post {} (operator HTTP hooks; loopback allowed, metadata/link-local blocked, private needs ALLOW_PRIVATE_NETWORKING=1)",
            lists.pre.len(),
            lists.post.len()
        )
    }
}

/// Doctor line from raw config file bytes (counts only).
pub fn doctor_line_from_content(content: Option<&[u8]>) -> String {
    let lists = content
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .and_then(|value| value.as_object().cloned())
        .map_or_else(HookLists::default, |raw| from_raw(&raw));
    doctor_line(&lists)
}

/// A hook stage refusal: the hook's own 4xx verdict
/// (pre only) or a blocking hook's 503. Relayed verbatim
/// and terminal for the whole turn.
#[derive(Debug, Clone)]
pub struct HookRejection {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: Option<String>,
    /// `hook_rejected` (verdict) or `hook_error` (blocking
    /// infrastructure failure), for activity `finish_reason`.
    pub kind: &'static str,
}

pub(super) fn failure_rejection(stage: &str, index: usize, cause: &str) -> HookRejection {
    // Go hookFailureRejection shape; cause is a fixed
    // category string here, never a URL or transport error
    // text that could embed one.
    let body = json!({
        "error": {
            "message": format!("{stage} hook #{index} failed: {cause}"),
            "type": "hook_error",
            "code": 503,
        }
    })
    .to_string()
    .into_bytes();
    HookRejection {
        status: 503,
        body,
        content_type: Some("application/json".to_string()),
        kind: "hook_error",
    }
}
