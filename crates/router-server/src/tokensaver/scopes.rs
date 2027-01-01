use std::collections::BTreeMap;

use router_core::convert::float64_from_usize;
use router_translator::value::Value;
use serde_json::{Value as Json, json};

use super::inject::{inject_system_prompt, inject_system_prompt_claude};
use super::input::{compress_input_messages, compress_input_prompt, should_bypass_caveman};
use super::prompts::{
    MR_CLEAN, MR_CLEAN_GOF, MR_CLEAN_REVIEW, adhd_prompt, caveman_level, caveman_prompt,
    ponytail_prompt,
};

// ---------- caveman scopes (Go shared.CavemanScoped) ----------

/// One `cavemanScopes` entry: `None`/empty inherits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CavemanScope {
    pub enabled: Option<bool>,
    pub level: String,
}

/// Go `resolveCavemanScopes`: keys and levels lower-cased;
/// an entry naming neither field is dropped.
#[must_use]
pub fn resolve_caveman_scopes(raw: Option<&Json>) -> BTreeMap<String, CavemanScope> {
    let mut out = BTreeMap::new();
    let Some(Json::Object(entries)) = raw else {
        return out;
    };
    for (key, entry) in entries {
        let enabled = entry.get("enabled").and_then(Json::as_bool);
        let level = entry
            .get("level")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        if enabled.is_none() && level.is_empty() {
            continue;
        }
        out.insert(
            key.to_lowercase(),
            CavemanScope {
                enabled,
                // Canonical v5.1.0 mode; legacy resolves.
                level: if level.is_empty() {
                    String::new()
                } else {
                    caveman_level(&level).to_string()
                },
            },
        );
    }
    out
}

/// Go `CavemanScoped`: model scope over key scope over the
/// global switch/level, per field. Model scopes are exact
/// ids or trailing-`*` prefixes, longest match first; the
/// model is lower-cased and trimmed before lookup.
#[must_use]
pub fn caveman_scoped(
    scopes: &BTreeMap<String, CavemanScope>,
    global_enabled: bool,
    global_level: &str,
    key_id: &str,
    model: &str,
) -> (bool, String) {
    let (mut enabled, mut level) = (global_enabled, global_level.to_string());
    let model = model.trim().to_lowercase();
    let key_scope = if key_id.is_empty() {
        None
    } else {
        scopes.get(&format!("key:{key_id}"))
    };
    let model_scope = scopes.get(&model).or_else(|| {
        let mut best: Option<(&str, &CavemanScope)> = None;
        for (pattern, scope) in scopes {
            let Some(prefix) = pattern.strip_suffix('*') else {
                continue;
            };
            if prefix.is_empty() || !model.starts_with(prefix) {
                continue;
            }
            if best.is_none_or(|(known, _)| prefix.len() > known.len()) {
                best = Some((prefix, scope));
            }
        }
        best.map(|(_, scope)| scope)
    });
    for scope in [key_scope, model_scope].into_iter().flatten() {
        if let Some(value) = scope.enabled {
            enabled = value;
        }
        if !scope.level.is_empty() {
            level.clone_from(&scope.level);
        }
    }
    (enabled, level)
}

/// Go `isTokenSaverBypassValue` for the
/// `X-9Router-Token-Saver` request opt-out header.
#[must_use]
pub fn token_saver_bypass_value(value: &str) -> bool {
    matches!(
        value.trim().to_lowercase().as_str(),
        "false" | "0" | "off" | "bypass"
    )
}

// ---------- apply chain (Go applyTokenSavers, style savers) ----------

/// Caveman style-saver settings (Go settings toggles).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CavemanStyle {
    pub enabled: bool,
    pub level: String,
    pub auto_clarity: bool,
    pub input_mode: bool,
    pub preserve_keywords: String,
}

/// One persona style saver (ponytail / ADHD / Mr.Clean).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaStyle {
    pub enabled: bool,
    pub level: String,
}

/// Effective style-saver settings for one request, resolved
/// by the caller from stored plugins + raw settings fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleSavers {
    pub caveman: CavemanStyle,
    pub ponytail: PersonaStyle,
    pub adhd: PersonaStyle,
    pub mr_clean: PersonaStyle,
}

impl StyleSavers {
    /// Nothing enabled: the zero-config default.
    #[must_use]
    pub fn off() -> Self {
        Self {
            caveman: CavemanStyle {
                enabled: false,
                level: "caveman".to_string(),
                auto_clarity: true,
                input_mode: false,
                preserve_keywords: String::new(),
            },
            ponytail: PersonaStyle {
                enabled: false,
                level: "full".to_string(),
            },
            adhd: PersonaStyle {
                enabled: false,
                level: "full".to_string(),
            },
            mr_clean: PersonaStyle {
                enabled: false,
                level: "full".to_string(),
            },
        }
    }

    fn any_enabled(&self) -> bool {
        self.caveman.enabled || self.ponytail.enabled || self.adhd.enabled || self.mr_clean.enabled
    }
}

/// Go `applyTokenSavers` restricted to the T1a style savers,
/// in Go's order: caveman input compression, then caveman,
/// ponytail, Mr.Clean and ADHD persona injection (auto-clarity can
/// bypass only the caveman persona). One deliberate
/// divergence: Go compresses input whenever caveman is on
/// and never reads `cavemanInputMode`; here the operator's
/// toggle governs, so a saved-off toggle does not silently
/// rewrite user turns.
#[must_use]
pub fn apply_style_savers(body: &Value, cfg: &StyleSavers, claude_native: bool) -> Value {
    if !cfg.any_enabled() {
        return body.clone();
    }
    let inject = if claude_native {
        inject_system_prompt_claude
    } else {
        inject_system_prompt
    };
    let mut out = body.clone();
    if cfg.caveman.enabled && cfg.caveman.input_mode {
        let (next, _) = compress_input_messages(&out, &cfg.caveman.preserve_keywords);
        out = next;
    }
    if cfg.caveman.enabled && !(cfg.caveman.auto_clarity && should_bypass_caveman(&out)) {
        let prompt = caveman_prompt(&cfg.caveman.level);
        out = inject(&out, prompt).0;
    }
    if cfg.ponytail.enabled {
        out = inject(&out, ponytail_prompt(&cfg.ponytail.level)).0;
    }
    if cfg.mr_clean.enabled
        && let Some(prompt) = mr_clean_prompt(&out)
    {
        out = inject(&out, &prompt).0;
    }
    if cfg.adhd.enabled {
        out = inject(&out, adhd_prompt(&cfg.adhd.level)).0;
    }
    out
}

// ---------- Mr.Clean (rawwff/mr-clean, builtin) ----------

/// Text of one message content value (string or blocks),
/// bounded so detection never scans a whole history.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.chars().take(4000).collect(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
            .chars()
            .take(4000)
            .collect(),
        _ => String::new(),
    }
}

const MARKERS: [&str; 24] = [
    "code",
    "coding",
    "function",
    "refactor",
    "debug",
    "bug",
    "compile",
    "rust",
    "python",
    "typescript",
    "javascript",
    "golang",
    "java",
    "c++",
    "sql",
    "regex",
    "api endpoint",
    "unit test",
    "code review",
    "review this",
    "design pattern",
    "```",
    ".rs",
    ".ts",
];

/// Coding-shaped request: tools declared (coding agents),
/// or the system/latest-user text names coding work.
/// Mr.Clean upstream is zero-hook on non-coding turns;
/// the gateway equivalent is injecting nothing there.
fn coding_context(body: &Value) -> Option<String> {
    let has_tools = body
        .get("tools")
        .is_some_and(|tools| matches!(tools, Value::Array(items) if !items.is_empty()));
    let mut system = String::new();
    let mut latest_user = String::new();
    if let Some(Value::String(instructions)) = body.get("instructions") {
        system = instructions.chars().take(4000).collect();
    }
    let turns = match body.get("messages").or_else(|| body.get("input")) {
        Some(Value::Array(items)) => items.as_slice(),
        _ => &[],
    };
    for turn in turns {
        match turn.get("role").and_then(Value::as_str) {
            Some("system" | "developer") if system.is_empty() => {
                system = content_text(turn.get("content"));
            }
            Some("user") => latest_user = content_text(turn.get("content")),
            _ => {}
        }
    }
    let haystack = format!("{system}\n{latest_user}").to_lowercase();
    (has_tools || MARKERS.iter().any(|marker| haystack.contains(marker)))
        .then_some(latest_user.to_lowercase())
}

/// Mr.Clean prompt for one request: `None` on non-coding
/// turns (zero overhead, upstream's zero-hook rule); the
/// core skill on coding turns, plus the `GoF` catalog only
/// when design patterns are explicitly asked for and the
/// review checklist only on explicit code-review asks
/// (upstream loads both references on demand only).
#[must_use]
pub fn mr_clean_prompt(body: &Value) -> Option<String> {
    let latest_user = coding_context(body)?;
    let mut prompt = MR_CLEAN.to_string();
    if latest_user.contains("design pattern") || latest_user.contains("gof") {
        prompt.push_str("\n\n");
        prompt.push_str(MR_CLEAN_GOF);
    }
    if latest_user.contains("code review") || latest_user.contains("review this") {
        prompt.push_str("\n\n");
        prompt.push_str(MR_CLEAN_REVIEW);
    }
    Some(prompt)
}

// ---------- POST /api/tokensaver/caveman/test ----------

/// Go `HandleTestCaveman` core: text + non-preview mode
/// compresses the input prompt and reports byte-length token
/// estimates (`(len+3)/4`, saved pct rounded to 0.1);
/// otherwise the caveman prompt for the level is the
/// preview. Invalid JSON (including wrong field types, as
/// Go's struct unmarshal) is the 400 `invalid JSON` envelope.
/// The sample text is never logged or stored.
#[must_use]
pub fn caveman_test(body: &str) -> (u16, Json) {
    #[derive(serde::Deserialize)]
    struct Request {
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        level: Option<String>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default, rename = "preserveKeywords")]
        preserve_keywords: Option<String>,
    }
    // Go unmarshals into a struct: a non-object body errors.
    if !matches!(serde_json::from_str::<Json>(body), Ok(Json::Object(_))) {
        let outcome = crate::dashboard::writes::error(400, "invalid JSON");
        return (outcome.status, outcome.body);
    }
    let Ok(req) = serde_json::from_str::<Request>(body) else {
        let outcome = crate::dashboard::writes::error(400, "invalid JSON");
        return (outcome.status, outcome.body);
    };
    let text = req.text.unwrap_or_default();
    let level = req
        .level
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "full".to_string());
    if !text.trim().is_empty() && req.mode.as_deref() != Some("preview") {
        let original = text.len().div_ceil(4);
        let compressed =
            compress_input_prompt(&text, req.preserve_keywords.as_deref().unwrap_or(""));
        let compressed_tokens = compressed.len().div_ceil(4);
        let saved = original.saturating_sub(compressed_tokens);
        let pct = if original > 0 && saved > 0 {
            let raw = float64_from_usize(saved) / float64_from_usize(original) * 100.0;
            (raw * 10.0).round() / 10.0
        } else {
            0.0
        };
        return (
            200,
            json!({
                "text": compressed,
                "originalTokens": original,
                "compressedTokens": compressed_tokens,
                "savedPct": pct,
            }),
        );
    }
    let prompt = caveman_prompt(&level);
    (
        200,
        json!({
            "text": prompt,
            "originalTokens": 0,
            "compressedTokens": prompt.len().div_ceil(4),
            "savedPct": 0,
        }),
    )
}
