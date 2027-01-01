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

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use router_translator::value::Value;

use super::catalog::builtin;
use super::handlers::compress_output_disabled;
use super::registry::Registry;
use super::stats::{CategoryCounts, estimate_tokens, saved_tokens};

/// Outcome of [`compress_messages`]: the (possibly
/// unchanged) body plus counts-only savings under the
/// unified bytes/4 estimator (see `stats`).
/// Counts-only outcome of the in-place walk
/// ([`compress_messages_registry_mut`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompressStats {
    pub changed: bool,
    pub categories: CategoryCounts,
    pub tokens_saved: i64,
    pub original_tokens: i64,
}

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
            // No command-bearing key can be present
            // without one of these substrings (suffixes
            // cover a unicode-escaped first letter), so
            // the full JSON parse — over what is often a
            // whole file body in read/write/edit args,
            // for every tool call in history, every
            // request — is skipped when none appears.
            if !["ommand", "cript", "cmd", "md\""]
                .iter()
                .any(|needle| text.contains(needle))
            {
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

/// Fast 128-bit content hash for memo/cache keys
/// (FxHash-style multiply-rotate over 8-byte chunks,
/// two accumulators). The SHA-256 hex digest this
/// replaces cost a full cryptographic pass plus a hex
/// allocation per tool output per request; keys only
/// need collision resistance against accidental reuse,
/// and 128 bits keeps crafted collisions infeasible.
fn hash128(bytes: &[u8]) -> u128 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h1 = 0_u64;
    let mut h2 = 0x9e37_79b9_7f4a_7c15_u64 ^ (bytes.len() as u64).wrapping_mul(K);
    let (chunks, tail) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_le_bytes(*chunk);
        h1 = (h1.rotate_left(5) ^ word).wrapping_mul(K);
        h2 = (h2.rotate_left(7) ^ word ^ 0xa24b_aed4_963e_e407).wrapping_mul(K);
    }
    if !tail.is_empty() {
        let mut word = 0_u64;
        for (i, byte) in tail.iter().enumerate() {
            word |= u64::from(*byte) << (i * 8);
        }
        h1 = (h1.rotate_left(5) ^ word).wrapping_mul(K);
        h2 = (h2.rotate_left(7) ^ word).wrapping_mul(K);
    }
    (u128::from(h1) << 64) | u128::from(h2)
}

/// One compressed leaf: `(compressed text, matched
/// filter)`, or `None` for a passthrough leaf.
type LeafValue = Option<(Arc<str>, Option<Arc<str>>)>;

/// Cache/memo key: (scope, command hash, command len,
/// output hash, output len). Scope folds the registry
/// generation and the disabled-filter set, so a config
/// or custom-filter change can never serve a result
/// computed under the old one.
type LeafKey = (u64, u128, usize, u128, usize);

/// Total compressed bytes retained across requests.
/// Agent histories resend identical tool outputs every
/// turn; without this the engine re-ran over the whole
/// history per request (seconds on device). Only
/// compressed text is stored — passthrough leaves cache
/// as `None` (digest only, no content) — in memory
/// only, FIFO-evicted, never logged or persisted.
const CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// A single leaf larger than this is compressed per
/// request (per-request memo still applies) instead of
/// evicting the whole cache for one output.
const CACHE_MAX_ENTRY_BYTES: usize = 512 * 1024;

struct LeafCache {
    map: HashMap<LeafKey, LeafValue>,
    order: VecDeque<LeafKey>,
    bytes: usize,
}

static LEAF_CACHE: std::sync::LazyLock<Mutex<LeafCache>> = std::sync::LazyLock::new(|| {
    Mutex::new(LeafCache {
        map: HashMap::new(),
        order: VecDeque::new(),
        bytes: 0,
    })
});

fn cache_entry_bytes(value: &LeafValue) -> usize {
    value.as_ref().map_or(96, |(output, filter)| {
        output.len() + filter.as_ref().map_or(0, |f| f.len()) + 96
    })
}

fn cache_get(key: &LeafKey) -> Option<LeafValue> {
    LEAF_CACHE.lock().ok()?.map.get(key).cloned()
}

fn cache_put(key: LeafKey, value: LeafValue) {
    let entry_bytes = cache_entry_bytes(&value);
    if entry_bytes > CACHE_MAX_ENTRY_BYTES {
        return;
    }
    let Ok(mut cache) = LEAF_CACHE.lock() else {
        return;
    };
    if let Some(old) = cache.map.insert(key, value) {
        cache.bytes = cache
            .bytes
            .saturating_sub(cache_entry_bytes(&old))
            .saturating_add(entry_bytes);
        return;
    }
    cache.bytes += entry_bytes;
    cache.order.push_back(key);
    while cache.bytes > CACHE_MAX_BYTES {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        if let Some(evicted) = cache.map.remove(&oldest) {
            cache.bytes = cache.bytes.saturating_sub(cache_entry_bytes(&evicted));
        }
    }
}

/// Fold registry generation + disabled set into the
/// cache scope.
fn cache_scope(registry: &Registry, disabled: &BTreeSet<String>) -> u64 {
    let mut fingerprint = Vec::new();
    for name in disabled {
        fingerprint.extend_from_slice(name.as_bytes());
        fingerprint.push(0);
    }
    let hash = hash128(&fingerprint);
    let lo = u64::try_from(hash & u128::from(u64::MAX)).unwrap_or(0);
    let hi = u64::try_from(hash >> 64).unwrap_or(0);
    registry.id().wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ lo ^ hi
}

struct LeafCtx<'a> {
    command: &'a str,
    scope: u64,
    registry: &'a Registry,
    disabled: &'a BTreeSet<String>,
    changed: &'a mut bool,
    stats: &'a mut CategoryCounts,
    tokens_saved: &'a mut i64,
    original_tokens: &'a mut i64,
    /// Per-request memo in front of the shared cache:
    /// identical outputs from distinct calls inside one
    /// request run the engine once, stats count per
    /// occurrence (mirrored fields excepted, `counted`).
    memo: &'a mut HashMap<LeafKey, LeafValue>,
    /// Output digests already counted inside the current
    /// result container: mirrored `output`/`text`/
    /// `content` fields carrying the same payload are
    /// one tool output, counted once however many
    /// fields repeat it.
    counted: &'a mut HashSet<(u128, usize)>,
}

/// Compress one tool-output leaf. No command means
/// verbatim passthrough (Jayden decision); a panic in
/// the engine fails open to the original text.
fn compress_leaf_text(text: &str, ctx: &mut LeafCtx<'_>) -> Option<String> {
    if ctx.command.is_empty() || text.is_empty() {
        return None;
    }
    let text_hash = hash128(text.as_bytes());
    let key: LeafKey = (
        ctx.scope,
        hash128(ctx.command.as_bytes()),
        ctx.command.len(),
        text_hash,
        text.len(),
    );
    let outcome = if let Some(cached) = ctx.memo.get(&key) {
        cached.clone()
    } else if let Some(cached) = cache_get(&key) {
        ctx.memo.insert(key, cached.clone());
        cached
    } else {
        let command = ctx.command;
        let fresh: LeafValue = catch_unwind(AssertUnwindSafe(|| {
            compress_output_disabled(ctx.registry, command, text, None, ctx.disabled)
        }))
        .ok()
        .and_then(|outcome| {
            (outcome.output != text)
                .then(|| (Arc::from(outcome.output), outcome.filter.map(Arc::from)))
        });
        cache_put(key, fresh.clone());
        ctx.memo.insert(key, fresh.clone());
        fresh
    }?;
    let (output, filter) = outcome;
    if output.len() < text.len()
        && let Some(filter) = &filter
        && ctx.counted.insert((text_hash, text.len()))
    {
        let saved = saved_tokens(text.len(), output.len());
        ctx.stats.entry(filter.to_string()).or_default().add(saved);
        *ctx.tokens_saved += saved;
        *ctx.original_tokens += estimate_tokens(text.len());
    }
    Some(output.to_string())
}

/// Replace one string leaf in place. The walk used to
/// deep-clone the whole history array, then clone each
/// result container once per leaf key checked — several
/// full copies of a multi-megabyte body per request.
fn compress_leaf_in(container: &mut Value, key: &str, ctx: &mut LeafCtx<'_>) {
    let Value::Object(members) = container else {
        return;
    };
    let Some(slot) = members.iter_mut().find(|(k, _)| k == key) else {
        return;
    };
    let next = match &slot.1 {
        Value::String(text) => compress_leaf_text(text, ctx),
        _ => None,
    };
    if let Some(next) = next {
        *ctx.changed = true;
        slot.1 = Value::String(next);
    }
}

fn compress_text_parts_in(
    container: &mut Value,
    key: &str,
    accepted: &[&str],
    ctx: &mut LeafCtx<'_>,
) {
    let Value::Object(members) = container else {
        return;
    };
    let Some(slot) = members.iter_mut().find(|(k, _)| k == key) else {
        return;
    };
    let Value::Array(parts) = &mut slot.1 else {
        return;
    };
    for part in parts.iter_mut() {
        let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
        if accepted.contains(&kind) {
            compress_leaf_in(part, "text", ctx);
        }
    }
}

/// Mutable walk state: counts-only stats accumulated
/// across leaves, whether any leaf changed, the
/// sequential call/result pairing, and the leaf memo.
struct WalkState<'a> {
    registry: &'a Registry,
    disabled: &'a BTreeSet<String>,
    scope: u64,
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
    memo: HashMap<LeafKey, LeafValue>,
}

impl WalkState<'_> {
    fn ctx<'a>(
        &'a mut self,
        command: &'a str,
        counted: &'a mut HashSet<(u128, usize)>,
    ) -> LeafCtx<'a> {
        LeafCtx {
            command,
            scope: self.scope,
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
fn compress_result_in(item: &mut Value, id_key: &str, state: &mut WalkState<'_>) {
    let (name, command) = state.resolve(item, id_key);
    if is_error_tool_result(item) || is_protected_tool(&name) {
        return;
    }
    let mut counted = HashSet::new();
    let mut ctx = state.ctx(&command, &mut counted);
    compress_leaf_in(item, "output", &mut ctx);
    compress_leaf_in(item, "text", &mut ctx);
    compress_leaf_in(item, "content", &mut ctx);
    compress_text_parts_in(
        item,
        "output",
        &["input_text", "output_text", "text"],
        &mut ctx,
    );
    compress_text_parts_in(item, "content", &["text", "output_text"], &mut ctx);
}

fn compress_item_in(msg: &mut Value, state: &mut WalkState<'_>) {
    enum Shape {
        FunctionOutput,
        ToolResult,
        RoleTool,
        Blocks,
        Other,
    }
    // Sequential pairing: this item's calls register
    // before its results resolve, and no later item's
    // call can claim an earlier result.
    register_calls(msg, &mut state.pending);
    let shape = match msg.get("type").and_then(Value::as_str).unwrap_or("") {
        "function_call_output" => Shape::FunctionOutput,
        "tool_result" => Shape::ToolResult,
        _ if matches!(
            msg.get("role").and_then(Value::as_str),
            Some("tool" | "toolResult" | "tool_result")
        ) =>
        {
            Shape::RoleTool
        }
        _ => match msg.get("content") {
            Some(Value::Array(blocks))
                if blocks
                    .iter()
                    .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")) =>
            {
                Shape::Blocks
            }
            _ => Shape::Other,
        },
    };
    match shape {
        Shape::FunctionOutput => compress_result_in(msg, "call_id", state),
        Shape::ToolResult => compress_result_in(msg, "tool_use_id", state),
        Shape::RoleTool => compress_result_in(msg, "tool_call_id", state),
        Shape::Blocks => {
            let Value::Object(members) = msg else {
                return;
            };
            let Some(slot) = members.iter_mut().find(|(k, _)| k == "content") else {
                return;
            };
            let Value::Array(blocks) = &mut slot.1 else {
                return;
            };
            for block in blocks.iter_mut() {
                if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                    compress_result_in(block, "tool_use_id", state);
                }
            }
        }
        Shape::Other => {}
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
    let mut next = body.clone();
    let stats = compress_messages_registry_mut(&mut next, disabled, registry);
    MessagesOutcome {
        body: next,
        changed: stats.changed,
        categories: stats.categories,
        tokens_saved: stats.tokens_saved,
        original_tokens: stats.original_tokens,
    }
}

/// In-place [`compress_messages_registry`]: the request
/// path owns the body, so it pays no history clone at
/// all (the `&Value` form clones once for its caller).
pub fn compress_messages_registry_mut(
    body: &mut Value,
    disabled: &BTreeSet<String>,
    registry: &Registry,
) -> CompressStats {
    let key = match body.get("messages") {
        Some(Value::Array(_)) => "messages",
        _ => match body.get("input") {
            Some(Value::Array(_)) => "input",
            _ => return CompressStats::default(),
        },
    };
    let Value::Object(members) = body else {
        return CompressStats::default();
    };
    let Some(slot) = members.iter_mut().find(|(k, _)| k == key) else {
        return CompressStats::default();
    };
    let Value::Array(items) = &mut slot.1 else {
        return CompressStats::default();
    };
    if items.is_empty() || items.iter().any(|item| !matches!(item, Value::Object(_))) {
        return CompressStats::default();
    }
    let mut state = WalkState {
        registry,
        disabled,
        scope: cache_scope(registry, disabled),
        changed: false,
        stats: CategoryCounts::new(),
        tokens_saved: 0,
        original_tokens: 0,
        pending: HashMap::new(),
        consumed: HashMap::new(),
        memo: HashMap::new(),
    };
    for msg in items.iter_mut() {
        compress_item_in(msg, &mut state);
    }
    CompressStats {
        changed: state.changed,
        categories: state.stats,
        tokens_saved: state.tokens_saved,
        original_tokens: state.original_tokens,
    }
}

#[cfg(test)]
mod tests;
