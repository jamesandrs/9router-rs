//! R6 router integration: wire the original-RTK engine
//! (R1 TOML pipeline + R2 catalog + R3-R5 handler
//! families) into the request path, replacing the
//! Go/JS-derived JSON engine (`crate::rtk`, deleted in
//! this unit; Refactor F21 folded).
//!
//! Contract, per Jayden's decisions (docs/rtk/README.md):
//! command metadata is required — the command string is
//! recovered from the assistant tool call that produced
//! each tool result, and a result with no recoverable
//! command, or an unknown command, passes through
//! verbatim (no content-detect fallback, no generic
//! truncation). Compound shell commands reduce to
//! the one producing command first
//! (`handlers::compound`), so the everyday
//! `cd repo && cargo test 2>&1 | tail -50` shape
//! compresses instead of passing through at 0%.
//! Tool-output text only; user/system/
//! assistant text is never touched — this is not prompt
//! compression. Pairing is sequential in history order:
//! a result resolves against the tool call registered
//! before it, so a reused call id can never let a later
//! shell command claim an earlier (e.g. protected read)
//! result, and a result with no preceding call passes
//! through. Identical leaves inside one result container
//! (mirrored `output`/`text`/`content` fields) are
//! replaced everywhere but counted once; identical
//! outputs from distinct calls are memoized per request
//! and counted per occurrence. Protected agent
//! tools (file read/edit/search) and error-shaped
//! results are skipped whole, as before. No size floor:
//! original RTK has none, and never-worse inside
//! `compress_output` keeps small outputs intact
//! except the documented `on_empty`/marker/redaction
//! exceptions. Fail-open: any panic or error in a leaf
//! returns that leaf's original text. The 10MiB input
//! cap, bypass header, default-off plugin toggle, and
//! bypass -> RTK -> personas once-per-request ordering
//! live in the caller (`forward::attempt`) and are
//! unchanged; fusion legs never re-run RTK, so savings
//! count once on the main/judge activity row.
//!
//! Secrets: transformed output is credential-redacted
//! inside `compress_output` (stdout transform
//! plus any appended stderr); passthrough, protected,
//! and error results are verbatim by design — the
//! router does not silently rewrite output it did not
//! claim. No content logging or retention anywhere.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use router_translator::value::Value;

use super::catalog::builtin;
use super::handlers::compress_output_disabled;
use super::registry::Registry;
use super::stats::{CategoryCounts, estimate_tokens, saved_tokens};

/// Outcome of [`compress_messages`]: the (possibly
/// unchanged) body plus counts-only savings under the
/// unified bytes/4 estimator (see `stats`).
#[derive(Debug, Clone, PartialEq)]
pub struct MessagesOutcome {
    pub body: Value,
    pub changed: bool,
    pub categories: CategoryCounts,
    pub tokens_saved: i64,
    pub original_tokens: i64,
}

/// Agent tools whose results are never compressed:
/// file reads/edits and search output the model asked
/// for verbatim. Preserved from the legacy engine; a
/// shell tool (`bash`, `exec`, …) is not protected —
/// its command selects the handler/filter instead.
const PROTECTED_TOOLS: &[&str] = &[
    "read",
    "read_file",
    "readfile",
    "read_file_v2",
    "view_file",
    "grep",
    "edit",
    "write",
    "patch",
    "anchor",
    "glob",
    "view",
    "list_dir",
];

pub(crate) fn is_protected_tool(name: &str) -> bool {
    PROTECTED_TOOLS.contains(&name.trim().to_ascii_lowercase().as_str())
}

fn has_error_tool_content(content: Option<&Value>) -> bool {
    let Some(Value::String(text)) = content else {
        return false;
    };
    let trimmed = text.trim();
    ["Error:", "Exception:", "Traceback (most recent call last):"]
        .iter()
        .any(|marker| trimmed.starts_with(marker))
}

pub(crate) fn is_error_tool_result(item: &Value) -> bool {
    if item.get("is_error").and_then(Value::as_bool) == Some(true)
        || item.get("isError").and_then(Value::as_bool) == Some(true)
    {
        return true;
    }
    if item
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| status.eq_ignore_ascii_case("error"))
    {
        return true;
    }
    ["content", "output", "text"]
        .iter()
        .any(|key| has_error_tool_content(item.get(key)))
}

/// Command-bearing argument keys, in priority order.
/// `script` covers shell tools that name the payload
/// that way; `CommandLine` is the legacy spelling some
/// agents emit.
const COMMAND_KEYS: &[&str] = &["command", "cmd", "script", "CommandLine"];

fn command_from_decoded_args(args: &Value) -> String {
    for key in COMMAND_KEYS {
        match args.get(key) {
            Some(Value::String(text)) if !text.trim().is_empty() => {
                return text.trim().to_string();
            }
            // Argv form: ["git", "status", "--porcelain"].
            Some(Value::Array(parts)) if !parts.is_empty() => {
                let mut words = Vec::with_capacity(parts.len());
                for part in parts {
                    let Some(word) = part.as_str() else {
                        words.clear();
                        break;
                    };
                    if word.is_empty()
                        || word
                            .chars()
                            .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '\\'))
                    {
                        words.push(format!("'{}'", word.replace('\'', "'\\''")));
                    } else {
                        words.push(word.to_string());
                    }
                }
                if !words.is_empty() {
                    return words.join(" ");
                }
            }
            _ => {}
        }
    }
    // One nesting level some harnesses add:
    // {"input": {"command": …}} / {"args": {…}}.
    for key in ["input", "args", "arguments", "params"] {
        if let Some(inner @ Value::Object(_)) = args.get(key) {
            let command = command_from_decoded_args(inner);
            if !command.is_empty() {
                return command;
            }
        }
    }
    String::new()
}

fn command_from_tool_args(args: Option<&Value>) -> String {
    match args {
        Some(Value::String(text)) => {
            if text.trim().is_empty() {
                return String::new();
            }
            // Arguments ride as a JSON string in chat
            // shape; a bare non-JSON string is not a
            // command we can trust, so it stays empty
            // (passthrough), never guessed.
            // Some harnesses double-encode the JSON
            // string; decode one extra level.
            Value::parse(text).map_or_else(
                |_| String::new(),
                |v| match &v {
                    Value::String(inner) => Value::parse(inner)
                        .map_or_else(|_| String::new(), |v| command_from_decoded_args(&v)),
                    _ => command_from_decoded_args(&v),
                },
            )
        }
        Some(object @ Value::Object(_)) => command_from_decoded_args(object),
        _ => String::new(),
    }
}

/// Register every tool call in one history item into
/// `map` (id -> (tool name, command)): chat
/// `tool_calls[]`, Responses `function_call` items, and
/// Anthropic `tool_use` content blocks. A later call
/// with a reused id overwrites the earlier registration,
/// matching sequential pairing in the walk below.
fn register_calls(item: &Value, map: &mut HashMap<String, (String, String)>) {
    let mut record = |id: &str, name: &str, args: Option<&Value>| {
        if id.is_empty() {
            return;
        }
        let command = command_from_tool_args(args);
        if !name.is_empty() || !command.is_empty() {
            map.insert(id.to_string(), (name.to_string(), command));
        }
    };
    {
        if let Some(Value::Array(calls)) = item.get("tool_calls") {
            for call in calls {
                let id = call.get("id").and_then(Value::as_str).unwrap_or("");
                if let Some(function) = call.get("function") {
                    let name = function.get("name").and_then(Value::as_str).unwrap_or("");
                    record(id, name, function.get("arguments"));
                } else {
                    // Flat spelling: name/arguments on the
                    // call itself.
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("");
                    record(
                        id,
                        name,
                        call.get("arguments").or_else(|| call.get("input")),
                    );
                }
            }
        }
        if item.get("type").and_then(Value::as_str) == Some("function_call") {
            let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or("");
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            record(call_id, name, item.get("arguments"));
        }
        if let Some(Value::Array(blocks)) = item.get("content") {
            for block in blocks {
                // Anthropic `tool_use` plus pi-family
                // `toolCall`/`tool_call` content blocks.
                if matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("tool_use" | "toolCall" | "tool_call")
                ) {
                    let id = ["id", "toolCallId", "call_id"]
                        .iter()
                        .find_map(|key| block.get(key).and_then(Value::as_str))
                        .unwrap_or("");
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                    record(
                        id,
                        name,
                        block
                            .get("input")
                            .or_else(|| block.get("arguments"))
                            .or_else(|| block.get("args")),
                    );
                }
            }
        }
    }
}

/// Map tool-call id -> (tool name, command) over every
/// call shape present in the lowered body. Whole-history
/// lookup for the dedup pass's protected-tool name check;
/// the RTK walk itself pairs sequentially (see module
/// docs) and does not use this map.
pub(crate) fn build_tool_call_map(items: &[Value]) -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    for item in items {
        register_calls(item, &mut map);
    }
    map
}

/// Per-request memo: (command, output digest, byte len)
/// -> (compressed text, matched filter), `None` for a
/// passthrough leaf. History resends the same tool
/// outputs every request and one command often repeats
/// with identical output inside a request; the engine
/// runs once per distinct leaf, stats still count per
/// occurrence (mirrored fields excepted, see `counted`).
type LeafMemo = HashMap<(String, String, usize), Option<(String, Option<String>)>>;

struct LeafCtx<'a> {
    command: &'a str,
    registry: &'a Registry,
    disabled: &'a BTreeSet<String>,
    changed: &'a mut bool,
    stats: &'a mut CategoryCounts,
    tokens_saved: &'a mut i64,
    original_tokens: &'a mut i64,
    memo: &'a mut LeafMemo,
    /// Digests already counted inside the current result
    /// container: mirrored `output`/`text`/`content`
    /// fields carrying the same payload are one tool
    /// output, counted once however many fields repeat it.
    counted: &'a mut HashSet<String>,
}

/// Compress one tool-output leaf. No command means
/// verbatim passthrough (Jayden decision); a panic in
/// the engine fails open to the original text.
fn compress_leaf_text(text: &str, ctx: &mut LeafCtx<'_>) -> Option<String> {
    if ctx.command.is_empty() || text.is_empty() {
        return None;
    }
    let digest = router_core::sha256::hex_digest(text.as_bytes());
    let key = (ctx.command.to_string(), digest.clone(), text.len());
    let outcome = if let Some(cached) = ctx.memo.get(&key) {
        cached.clone()
    } else {
        let command = ctx.command;
        let fresh = catch_unwind(AssertUnwindSafe(|| {
            compress_output_disabled(ctx.registry, command, text, None, ctx.disabled)
        }))
        .ok()
        .and_then(|outcome| (outcome.output != text).then_some((outcome.output, outcome.filter)));
        ctx.memo.insert(key, fresh.clone());
        fresh
    }?;
    let (output, filter) = outcome;
    if output.len() < text.len()
        && let Some(filter) = &filter
        && ctx.counted.insert(digest)
    {
        let saved = saved_tokens(text.len(), output.len());
        ctx.stats.entry(filter.clone()).or_default().add(saved);
        *ctx.tokens_saved += saved;
        *ctx.original_tokens += estimate_tokens(text.len());
    }
    Some(output)
}

fn compress_leaf(container: &Value, key: &str, ctx: &mut LeafCtx<'_>) -> Value {
    if let Some(Value::String(text)) = container.get(key)
        && let Some(next) = compress_leaf_text(text, ctx)
    {
        *ctx.changed = true;
        return container.with(key, Value::from(next));
    }
    container.clone()
}

fn compress_text_parts(
    container: &Value,
    key: &str,
    accepted: &[&str],
    ctx: &mut LeafCtx<'_>,
) -> Value {
    let Some(Value::Array(parts)) = container.get(key) else {
        return container.clone();
    };
    let next: Vec<Value> = parts
        .iter()
        .map(|part| {
            let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
            if accepted.contains(&kind) {
                compress_leaf(part, "text", ctx)
            } else {
                part.clone()
            }
        })
        .collect();
    container.with(key, Value::Array(next))
}

/// Mutable walk state: counts-only stats accumulated
/// across leaves, whether any leaf changed, the
/// sequential call/result pairing, and the leaf memo.
struct WalkState<'a> {
    registry: &'a Registry,
    disabled: &'a BTreeSet<String>,
    changed: bool,
    stats: CategoryCounts,
    tokens_saved: i64,
    original_tokens: i64,
    /// Calls registered so far in history order and not
    /// yet answered by a result.
    pending: HashMap<String, (String, String)>,
    /// Most recent answered pairing per id, so a split
    /// result (same id, no new call between) still
    /// resolves to its own command. A new call with the
    /// same id overwrites `pending` and wins over this.
    consumed: HashMap<String, (String, String)>,
    memo: LeafMemo,
}

impl WalkState<'_> {
    fn ctx<'a>(&'a mut self, command: &'a str, counted: &'a mut HashSet<String>) -> LeafCtx<'a> {
        LeafCtx {
            command,
            registry: self.registry,
            disabled: self.disabled,
            changed: &mut self.changed,
            stats: &mut self.stats,
            tokens_saved: &mut self.tokens_saved,
            original_tokens: &mut self.original_tokens,
            memo: &mut self.memo,
            counted,
        }
    }

    /// Resolve one result against the pairing state:
    /// the pending call with its id (consumed), else the
    /// last consumed pairing for that id (split result),
    /// else no command — verbatim passthrough. A call
    /// that only appears later in history never claims
    /// an earlier result.
    fn resolve(&mut self, item: &Value, id_key: &str) -> (String, String) {
        let mut name = ["name", "toolName", "tool_name"]
            .iter()
            .find_map(|key| item.get(key).and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let mut command = String::new();
        // Id spelling varies by harness (`tool_call_id`
        // chat, `toolCallId` pi-family, `tool_use_id`
        // Anthropic, `call_id` Responses).
        let id = [
            id_key,
            "tool_call_id",
            "toolCallId",
            "tool_use_id",
            "call_id",
        ]
        .iter()
        .find_map(|key| item.get(key).and_then(Value::as_str));
        if let Some(id) = id
            && !id.is_empty()
        {
            let pairing = match self.pending.remove(id) {
                Some(pairing) => {
                    self.consumed.insert(id.to_string(), pairing.clone());
                    Some(pairing)
                }
                None => self.consumed.get(id).cloned(),
            };
            if let Some((call_name, call_command)) = pairing {
                if name.is_empty() {
                    name = call_name;
                }
                command = call_command;
            }
        }
        (name, command)
    }
}

/// One tool-result container (any shape): protected/
/// error results verbatim, else compress its string
/// leaves and text parts under the resolved command.
fn compress_result(item: &Value, id_key: &str, state: &mut WalkState<'_>) -> Value {
    let (name, command) = state.resolve(item, id_key);
    if is_error_tool_result(item) || is_protected_tool(&name) {
        return item.clone();
    }
    let mut counted = HashSet::new();
    let mut ctx = state.ctx(&command, &mut counted);
    let next = compress_leaf(item, "output", &mut ctx);
    let next = compress_leaf(&next, "text", &mut ctx);
    let next = compress_leaf(&next, "content", &mut ctx);
    let next = compress_text_parts(
        &next,
        "output",
        &["input_text", "output_text", "text"],
        &mut ctx,
    );
    compress_text_parts(&next, "content", &["text", "output_text"], &mut ctx)
}

fn compress_item(msg: &Value, state: &mut WalkState<'_>) -> Value {
    // Sequential pairing: this item's calls register
    // before its results resolve, and no later item's
    // call can claim an earlier result.
    register_calls(msg, &mut state.pending);
    match msg.get("type").and_then(Value::as_str).unwrap_or("") {
        "function_call_output" => compress_result(msg, "call_id", state),
        "tool_result" => compress_result(msg, "tool_use_id", state),
        _ if matches!(
            msg.get("role").and_then(Value::as_str),
            Some("tool" | "toolResult" | "tool_result")
        ) =>
        {
            compress_result(msg, "tool_call_id", state)
        }
        _ => {
            let Some(Value::Array(blocks)) = msg.get("content") else {
                return msg.clone();
            };
            if !blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
            {
                return msg.clone();
            }
            let next_blocks: Vec<Value> = blocks
                .iter()
                .map(|block| {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        compress_result(block, "tool_use_id", state)
                    } else {
                        block.clone()
                    }
                })
                .collect();
            msg.with("content", Value::Array(next_blocks))
        }
    }
}

/// Compress tool outputs in a chat `messages[]` body
/// (else Responses `input[]`), once per request.
/// Protected/error results and command-less results
/// pass through verbatim; member order is preserved.
#[must_use]
pub fn compress_messages(body: &Value) -> MessagesOutcome {
    compress_messages_disabled(body, &BTreeSet::new())
}

/// [`compress_messages`] honoring the R7 per-filter
/// enable map: disabled handler/filter names pass
/// through verbatim. Empty set = all enabled.
#[must_use]
pub fn compress_messages_disabled(body: &Value, disabled: &BTreeSet<String>) -> MessagesOutcome {
    compress_messages_registry(body, disabled, builtin())
}

/// [`compress_messages_disabled`] over a merged registry
/// (R8: trusted project -> trusted user -> builtin).
#[must_use]
pub fn compress_messages_registry(
    body: &Value,
    disabled: &BTreeSet<String>,
    registry: &Registry,
) -> MessagesOutcome {
    let untouched = |body: &Value| MessagesOutcome {
        body: body.clone(),
        changed: false,
        categories: CategoryCounts::new(),
        tokens_saved: 0,
        original_tokens: 0,
    };
    if !matches!(body, Value::Object(_)) {
        return untouched(body);
    }
    let (key, items) = match body.get("messages") {
        Some(Value::Array(items)) => ("messages", items.clone()),
        _ => match body.get("input") {
            Some(Value::Array(items)) => ("input", items.clone()),
            _ => return untouched(body),
        },
    };
    if items.is_empty() || items.iter().any(|item| !matches!(item, Value::Object(_))) {
        return untouched(body);
    }
    let mut state = WalkState {
        registry,
        disabled,
        changed: false,
        stats: CategoryCounts::new(),
        tokens_saved: 0,
        original_tokens: 0,
        pending: HashMap::new(),
        consumed: HashMap::new(),
        memo: LeafMemo::new(),
    };
    let next_items: Vec<Value> = items
        .iter()
        .map(|msg| compress_item(msg, &mut state))
        .collect();
    if state.changed {
        MessagesOutcome {
            body: body.with(key, Value::Array(next_items)),
            changed: true,
            categories: state.stats,
            tokens_saved: state.tokens_saved,
            original_tokens: state.original_tokens,
        }
    } else {
        untouched(body)
    }
}

#[cfg(test)]
mod tests;
