//! Antigravity chat translation: `OpenAI` -> CCA envelope,
//! Gemini response/SSE -> `OpenAI`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use router_providers::zen_catalog::ModelDef;
use serde_json::{Value, json};

use super::schema::gemini_tool_parameters;
use super::{
    AgData, CONSUMER_PROJECT, PROVIDER_ID, ag_headers_track, call_with_port,
    credential_ids_for_model, ensure_fresh, ensure_project_budget, hosts, load_credentials_for,
    text,
};
use crate::forward::auth::{
    ActivityLeg, ForwardError, ProviderCapture, UpstreamReply, capture_provider_request_pairs_url,
    capture_provider_response, forward_error_for,
};
use crate::{AppState, now_ms};

const AG_IDENTITY: &str = "You are Antigravity Agent, a powerful agentic AI coding \
        assistant designed by the Google engineering team.\nYou are pair programming \
        with a USER to solve their coding task. The task may require creating a new \
        codebase, modifying or debugging an existing codebase, or simply answering \
        a question.\nThe USER will send you requests, which you must always prioritize \
        addressing. User requests are enclosed within <USER_REQUEST> tags.";

fn content_parts(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) if !text.is_empty() => vec![json!({ "text": text })],
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    return Some(json!({ "text": text }));
                }
                let url = part.pointer("/image_url/url").and_then(Value::as_str)?;
                let (meta, data) = url.split_once(',')?;
                let mime = meta
                    .strip_prefix("data:")?
                    .split(';')
                    .next()
                    .unwrap_or("image/png");
                Some(json!({ "inlineData": { "mimeType": mime, "data": data } }))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Clean CCA wire id: catalog `upstreamModelId` values
/// carry a synthetic `(tier)` suffix (`gemini-helium-
/// high(high)`) that upstream rejects on some lanes
/// (9router firsthand); the tier rides `thinkingLevel`.
fn wire_model_id(model_id: &str) -> &str {
    // Canonical `agy/` prefix; legacy `ag/` /
    // `antigravity/` / `antigravity-cli/` heal here too.
    let bare = ["agy/", "ag/", "antigravity-cli/", "antigravity/"]
        .iter()
        .find_map(|prefix| model_id.strip_prefix(prefix))
        .unwrap_or(model_id);
    let bare = match bare.rsplit_once('(') {
        Some((head, tail)) if tail.ends_with(')') && !head.is_empty() => head,
        _ => bare,
    };
    // Bare catalog ids are not all wire ids: tiered
    // families serve one backend id per tier and the
    // bare row names its default tier (9router-go
    // `antigravityUpstreamModelIDs`, live-probed
    // there). Sending the bare spelling asks Google
    // for a model it does not serve under that name.
    // Tiered spellings (`gemini-helium-high`) are
    // already wire ids and pass through unchanged.
    match bare {
        "gemini-helium" => "gemini-helium-high",
        "gemini-4-carbon" => "gemini-4-carbon-high",
        "gemini-4-argon" => "gemini-4-argon-high",
        "gemini-4-hydrogen" => "gemini-4-hydrogen-high",
        "gemini-4-neon" => "gemini-4-neon-high",
        "gemini-3.8-flash" => "gemini-3.8-flash-medium",
        "gemini-3.7-flash"
        | "gemini-3.7-flash-high"
        | "gemini-3.7-flash-medium"
        | "gemini-3.7-flash-low" => "gemini-3.7-flash-tiered",
        "gemini-3.6-flash"
        | "gemini-3.6-flash-high"
        | "gemini-3.6-flash-medium"
        | "gemini-3.6-flash-low" => "gemini-3.6-flash-tiered",
        "gemini-3.1-pro-high" => "gemini-pro-agent",
        "claude-sonnet-5-5" => "claude-sonnet-5-5-medium",
        "claude-opus-5-5" => "claude-opus-5-5-medium",
        _ => bare,
    }
}

/// Bare 429: `RESOURCE_EXHAUSTED` with no explicit
/// quota marker. Cloud Code answers some requests
/// this way whatever the account's quota — the
/// refusal follows the request content (a third-party
/// agent identity in `systemInstruction` is the known
/// trigger; 9router-go `isBareResourceExhausted` +
/// 429 guard, upstream decolua/9router). Real quota
/// refusals additionally carry `QUOTA_EXHAUSTED` /
/// `RATE_LIMIT_EXCEEDED` / "Individual quota reached"
/// and must not be shape-retried.
fn is_bare_resource_exhausted(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body);
    text.contains("RESOURCE_EXHAUSTED")
        && ![
            "QUOTA_EXHAUSTED",
            "RATE_LIMIT_EXCEEDED",
            "Individual quota reached",
        ]
        .iter()
        .any(|marker| text.contains(marker))
}

/// Thinking level for one CCA request. Tiered wire ids
/// own the level (`-low`/`-medium`/`-high`/`-xhigh`,
/// bare `gemini-helium` = high per catalog); otherwise
/// an explicit caller effort maps across. CCA accepts
/// LOW/MEDIUM/HIGH only, so minimal clamps to LOW and
/// xhigh/max to HIGH (`OmniRoute` Helium levels; numeric
/// `thinkingBudget` is rejected on Helium). Harry
/// device 2026-12-30: `gemini-helium-high` 502ed via
/// API while `-low` answered — no `thinkingConfig`
/// was sent at all.
fn thinking_level(parsed: &Value, wire: &str) -> Option<&'static str> {
    let lower = wire.to_ascii_lowercase();
    if lower.contains("gemini") {
        for (suffix, level) in [
            ("-xhigh", "HIGH"),
            ("-high", "HIGH"),
            ("-medium", "MEDIUM"),
            ("-low", "LOW"),
            ("-minimal", "LOW"),
        ] {
            if lower.ends_with(suffix) {
                return Some(level);
            }
        }
        if lower == "gemini-helium" {
            return Some("HIGH");
        }
    }
    let effort = parsed
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .or_else(|| parsed.pointer("/reasoning/effort").and_then(Value::as_str))
        .or_else(|| {
            parsed
                .pointer("/output_config/effort")
                .and_then(Value::as_str)
        })?;
    match effort.to_ascii_lowercase().as_str() {
        "minimal" | "low" => Some("LOW"),
        "medium" => Some("MEDIUM"),
        "high" | "xhigh" | "max" => Some("HIGH"),
        _ => None,
    }
}

fn add_generation_and_tools(request: &mut Value, parsed: &Value, wire: &str) {
    let mut generation = serde_json::Map::new();
    // Agent clients (omp) send the full sampling set;
    // dropping top_p/top_k silently changed behavior,
    // and the ref translator forwards all three.
    for (caller, wire_key) in [("temperature", "temperature"), ("top_p", "topP")] {
        if let Some(value) = parsed.get(caller).filter(|v| v.is_number()) {
            generation.insert(wire_key.into(), value.clone());
        }
    }
    // topK is proto int32: a float spelling (40.0) 400s
    // the same TYPE_* way sessionId did; coerce.
    if let Some(top_k) = parsed.get("top_k").and_then(Value::as_i64) {
        generation.insert("topK".into(), json!(top_k));
    }
    if let Some(stop) = parsed.get("stop") {
        let sequences: Vec<Value> = match stop {
            Value::String(one) if !one.is_empty() => vec![json!(one)],
            Value::Array(many) => many
                .iter()
                .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        if !sequences.is_empty() {
            generation.insert("stopSequences".into(), Value::Array(sequences));
        }
    }
    if let Some(max) = parsed
        .get("max_tokens")
        .or_else(|| parsed.get("max_completion_tokens"))
        .or_else(|| parsed.get("maxTokens"))
    {
        // CCA wire profiles cap output at 65536; larger
        // caller values (agent clients) fail upstream.
        // int32 on the wire: non-integer caller values
        // are dropped, never cloned into a TYPE_* 400.
        if let Some(n) = max.as_u64() {
            generation.insert("maxOutputTokens".into(), json!(n.min(65_536)));
        }
    }
    if let Some(level) = thinking_level(parsed, wire) {
        generation.insert(
            "thinkingConfig".into(),
            json!({ "thinkingLevel": level, "includeThoughts": true }),
        );
    }
    if !generation.is_empty() {
        request["generationConfig"] = Value::Object(generation);
    }
    // One declaration per name: agent clients can repeat
    // a tool (builtin + MCP shadow) and CCA rejects the
    // duplicate declaration for the whole request.
    let mut seen = std::collections::BTreeSet::new();
    let declarations: Vec<Value> = parsed
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|tool| {
            let function = tool.get("function").unwrap_or(&tool);
            let name = text(function, "name");
            if name.is_empty() || !seen.insert(name.clone()) {
                return None;
            }
            Some(json!({
                "name": name,
                "description": text(function, "description"),
                // Never verbatim: JSON-Schema unions /
                // keywords 400 the Gemini Schema proto.
                "parameters": gemini_tool_parameters(
                    function.get("parameters")
                        .or_else(|| function.get("input_schema")),
                ),
            }))
        })
        .collect();
    if !declarations.is_empty() {
        request["tools"] = json!([{ "functionDeclarations": declarations }]);
        // CCA parity (9router translator + executor, agy
        // wire): tools always ride a functionCallingConfig.
        // Without it the agent payload (tools + system +
        // stream) is not the shape the official client
        // sends and upstream answers a permission/auth
        // rejection the simple no-tools playground probe
        // never triggers — which the old 401|403 handling
        // then mislabeled "credential rejected after
        // refresh". Caller tool_choice maps across;
        // default VALIDATED is the official-client mode.
        let choice = parsed.get("tool_choice");
        let mut config = match choice.and_then(Value::as_str) {
            Some("none") => json!({ "mode": "NONE" }),
            Some("required" | "any") => json!({ "mode": "ANY" }),
            _ => json!({ "mode": "VALIDATED" }),
        };
        if let Some(name) = choice
            .and_then(|c| {
                c.pointer("/function/name")
                    .or_else(|| c.get("name"))
                    .and_then(Value::as_str)
            })
            .filter(|name| seen.contains(*name))
        {
            config = json!({ "mode": "ANY", "allowedFunctionNames": [name] });
        }
        request["toolConfig"] = json!({ "functionCallingConfig": config });
    }
}

/// Merge adjacent same-role contents and guarantee the
/// Gemini turn shape (first turn user, last turn user):
/// omp history emits one message per tool result plus
/// separate user turns, so the raw map produced adjacent
/// user contents the CCA validator rejects, while the
/// simple playground probe (one user turn) passed.
/// Ref: 9router `normalizeGeminiContents`.
fn normalize_contents(contents: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for content in contents {
        let role = text(&content, "role");
        let parts = content
            .get("parts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if role.is_empty() || parts.is_empty() {
            continue;
        }
        if let Some(last) = out.last_mut()
            && text(last, "role") == role
            && let Some(existing) = last.get_mut("parts").and_then(Value::as_array_mut)
        {
            existing.extend(parts);
        } else {
            out.push(json!({ "role": role, "parts": parts }));
        }
    }
    if out
        .first()
        .is_some_and(|first| text(first, "role") != "user")
    {
        out.insert(0, json!({ "role": "user", "parts": [{ "text": "..." }] }));
    }
    if out.last().is_some_and(|last| text(last, "role") == "model") {
        let calls: Vec<String> = out
            .last()
            .and_then(|last| last.get("parts"))
            .and_then(Value::as_array)
            .map_or_default(|parts| {
                parts
                    .iter()
                    .filter_map(|part| {
                        part.pointer("/functionCall/name")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .collect()
            });
        let parts: Vec<Value> = if calls.is_empty() {
            vec![json!({ "text": "Continue." })]
        } else {
            calls
                .iter()
                .map(|name| {
                    json!({ "functionResponse": {
                        "name": name,
                        "response": { "result": "Continue." },
                    }})
                })
                .collect()
        };
        out.push(json!({ "role": "user", "parts": parts }));
    }
    out
}

/// UUID-shaped id from a seed hash (ref executor
/// `uuidFromSeed`): stable per conversation identity so
/// requestId/labels describe one trajectory.
fn uuid_from_seed(seed: &str) -> String {
    let hex = router_core::sha256::hex_digest(seed.as_bytes());
    format!(
        "{}-{}-5{}-a{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

/// `OpenAI` messages -> (system text, Gemini contents).
/// Tool results ride `functionResponse` parts, named
/// from the assistant history they answer.
fn envelope_contents(messages: Vec<Value>) -> (String, Vec<Value>) {
    let mut system = String::new();
    let mut contents: Vec<Value> = Vec::new();
    // omp tool results carry only `tool_call_id`; CCA
    // validates functionResponse.name against the call
    // it answers, so resolve id -> function name from
    // the assistant history instead of sending the id
    // as a name (guaranteed upstream rejection).
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();
    for message in &messages {
        for call in message
            .get("tool_calls")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let id = text(&call, "id");
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !id.is_empty() && !name.is_empty() {
                call_names.insert(id, name.to_string());
            }
        }
    }
    for message in messages {
        let role = text(&message, "role");
        let content = message.get("content").cloned().unwrap_or(Value::Null);
        match role.as_str() {
            "system" | "developer" => {
                for part in content_parts(&content) {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        if !system.is_empty() {
                            system.push('\n');
                        }
                        system.push_str(text);
                    }
                }
            }
            "tool" => {
                let name = {
                    let named = text(&message, "name");
                    if named.is_empty() {
                        let id = text(&message, "tool_call_id");
                        call_names.get(&id).cloned().unwrap_or(id)
                    } else {
                        named
                    }
                };
                let output = content_parts(&content)
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str).map(str::to_string))
                    .collect::<Vec<_>>()
                    .join("\n");
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "functionResponse": {
                        "name": name,
                        "response": { "output": output },
                    }}],
                }));
            }
            "assistant" => {
                let mut parts = content_parts(&content);
                for call in message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    // Arguments ride as a JSON string in
                    // OpenAI shape, an object in some
                    // agent clients; accept both.
                    let args = match call.pointer("/function/arguments") {
                        Some(Value::String(raw)) => {
                            serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!({}))
                        }
                        Some(value @ Value::Object(_)) => value.clone(),
                        _ => json!({}),
                    };
                    // Replay the real thought signature when
                    // the client kept it; dummy skip-validator
                    // otherwise (Gemini 3 rejects unsigned
                    // functionCall history, omp 400).
                    let signature = call
                        .pointer("/extra_content/google/thought_signature")
                        .and_then(Value::as_str)
                        .filter(|sig| !sig.is_empty())
                        .unwrap_or("skip_thought_signature_validator");
                    parts.push(json!({
                        "functionCall": {
                            "name": call.pointer("/function/name").and_then(Value::as_str).unwrap_or_default(),
                            "args": args,
                        },
                        "thoughtSignature": signature,
                    }));
                }
                if parts.is_empty() {
                    parts.push(json!({ "text": "" }));
                }
                contents.push(json!({ "role": "model", "parts": parts }));
            }
            _ => {
                let parts = content_parts(&content);
                contents.push(json!({
                    "role": "user",
                    "parts": if parts.is_empty() { vec![json!({ "text": "" })] } else { parts },
                }));
            }
        }
    }
    (system, contents)
}

/// `OpenAI` messages/tools -> Gemini `request` + CCA
/// envelope. Tool results ride `functionResponse` parts.
#[must_use]
pub fn build_envelope(parsed: &Value, model_id: &str, project: &str) -> Value {
    let upstream = wire_model_id(model_id);
    let messages = parsed
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (system, contents) = envelope_contents(messages);
    let contents = normalize_contents(contents);
    // Official-client identity (9router executor
    // buildIdeIdentity): sessionId, trajectory
    // labels, and `agent/<uuid>/<ms>/<uuid>/<step>`
    // requestId describing the same trajectory. The
    // bare `agent-<ms>` id + no session/labels was the
    // non-agent shape; the simple probe passed on it,
    // the omp agent payload did not.
    let seed = format!("antigravity:{project}:{upstream}:{system}");
    // Proto `request.session_id` is TYPE_STRING: a JSON
    // number 400s (`Invalid value at
    // 'request.session_id' (TYPE_STRING), <digits>`,
    // device 2027-01-01). Digits ride as a string.
    let session_id = {
        let hex = router_core::sha256::hex_digest(seed.as_bytes());
        i64::from_str_radix(&hex[..15], 16)
            .unwrap_or(0)
            .abs()
            .to_string()
    };
    let conversation = uuid_from_seed(&format!("{seed}:conversation"));
    let trajectory = uuid_from_seed(&format!("{seed}:trajectory"));
    let step = (contents.len() * 2).saturating_sub(1).max(1);
    let mut request = json!({
        "contents": contents,
        "sessionId": session_id,
        "labels": {
            "last_step_index": (step - 1).to_string(),
            "trajectory_id": trajectory,
            "used_claude": upstream.to_ascii_lowercase().contains("claude").to_string(),
            "used_claude_conservative": upstream.to_ascii_lowercase().contains("claude").to_string(),
        },
    });
    // Real client always opens with Antigravity identity
    // (9router executor): a bare third-party system prompt
    // (omp) is fingerprinted and rejected 401/429, while
    // the no-system playground probe passed. Prepend the
    // identity, keep caller system after it.
    let mut parts = vec![json!({ "text": AG_IDENTITY })];
    if !system.is_empty() && !system.contains("You are Antigravity") {
        parts.push(json!({ "text": system }));
    }
    request["systemInstruction"] = json!({ "role": "user", "parts": parts });
    add_generation_and_tools(&mut request, parsed, upstream);
    json!({
        "project": project,
        "model": upstream,
        "requestId": format!("agent/{conversation}/{}/{trajectory}/{step}", now_ms()),
        "userAgent": "antigravity",
        // No requestType on text: the "agent" lane is a
        // rate-limited bucket answering bare false-429
        // RESOURCE_EXHAUSTED (minhgv/9router firsthand);
        // official consumer client omits it.
        "request": request,
    })
}

/// Move systemInstruction parts into first user turn
/// (9router `moveSystemInstructionToContents`): upstream
/// fingerprints systemInstruction only; same text in a
/// user turn passes. Retry shape on auth/permission/bare
/// rejection before blaming the credential.
fn move_system_to_contents(envelope: &Value) -> Option<Value> {
    let parts = envelope
        .pointer("/request/systemInstruction/parts")?
        .as_array()?
        .iter()
        .filter(|p| {
            p.get("text")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.trim().is_empty())
        })
        .cloned()
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return None;
    }
    let mut moved = envelope.clone();
    let request = moved.get_mut("request")?.as_object_mut()?;
    request.remove("systemInstruction");
    let contents = request.get_mut("contents")?.as_array_mut()?;
    contents.insert(0, json!({ "role": "user", "parts": parts }));
    // Re-merge adjacent user turns.
    let merged = normalize_contents(contents.clone());
    *contents = merged;
    Some(moved)
}

/// Upstream `usageMetadata` token counts (Gemini shape,
/// 9router-go translator/gemini.go): prompt/candidates/
/// total/cached. Absent upstream stays `None` — honest
/// zero downstream, never invented.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AgUsage {
    pub prompt: i64,
    pub completion: i64,
    pub total: i64,
    pub cached: i64,
}

impl AgUsage {
    fn parse(value: &Value) -> Option<Self> {
        let meta = value.get("usageMetadata")?;
        let count = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| meta.get(key).and_then(Value::as_i64))
                .unwrap_or(0)
                .max(0)
        };
        let prompt = count(&["promptTokenCount"]);
        let completion = count(&["candidatesTokenCount"]);
        let cached = count(&["cachedContentTokenCount", "cachedContentToken"]);
        let total = count(&["totalTokenCount"]);
        Some(Self {
            prompt,
            completion,
            total: if total > 0 {
                total
            } else {
                prompt + completion
            },
            cached,
        })
    }

    fn to_json(self) -> Value {
        json!({
            "prompt_tokens": self.prompt,
            "completion_tokens": self.completion,
            "total_tokens": self.total,
            "prompt_tokens_details": { "cached_tokens": self.cached },
        })
    }
}

/// Decode one Gemini response object (already unwrapped
/// from `response`) into content/reasoning/tool calls.
/// `tool_base` is the count of tool calls already decoded
/// from earlier SSE frames: synthesized ids must stay
/// unique across the whole turn, or clients that merge
/// streaming tool calls by id (omp) concatenate distinct
/// calls' arguments into one invalid-JSON blob. An
/// upstream `functionCall.id` (Gemini 3) wins verbatim.
fn decode_response(
    value: &Value,
    tool_base: usize,
) -> (String, String, Vec<Value>, Option<AgUsage>) {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tools = Vec::new();
    let parts = value
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for part in parts {
        if let Some(call) = part.get("functionCall") {
            let upstream_id = text(call, "id");
            let mut tool = json!({
                "id": if upstream_id.is_empty() {
                    format!("call_{}", tool_base + tools.len())
                } else {
                    upstream_id
                },
                "type": "function",
                "function": {
                    "name": text(call, "name"),
                    "arguments": call.get("args").cloned().unwrap_or_else(|| json!({})).to_string(),
                },
            });
            // Preserve thoughtSignature for client replay.
            if let Some(signature) = part
                .get("thoughtSignature")
                .and_then(Value::as_str)
                .filter(|sig| !sig.is_empty())
            {
                tool["extra_content"] = json!({
                    "google": { "thought_signature": signature }
                });
            }
            tools.push(tool);
        } else if let Some(text) = part.get("text").and_then(Value::as_str) {
            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                reasoning.push_str(text);
            } else {
                content.push_str(text);
            }
        }
    }
    (content, reasoning, tools, AgUsage::parse(value))
}

/// Parse SSE `data:` frames (each `{"response": {...}}`).
///
/// # Errors
/// Empty completion is a named error.
pub fn decode_sse(bytes: &[u8]) -> Result<(String, String, Vec<Value>, Option<AgUsage>), String> {
    let raw = String::from_utf8_lossy(bytes);
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tools = Vec::new();
    let mut usage = None;
    for line in raw.lines() {
        let Some(payload) = line.strip_prefix("data:") else {
            continue;
        };
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            continue;
        };
        let inner = value.get("response").unwrap_or(&value);
        let (c, r, t, u) = decode_response(inner, tools.len());
        content.push_str(&c);
        reasoning.push_str(&r);
        tools.extend(t);
        // Cumulative metadata: last frame wins.
        if u.is_some() {
            usage = u;
        }
    }
    if content.is_empty() && tools.is_empty() {
        return Err("antigravity returned an empty response".into());
    }
    Ok((content, reasoning, tools, usage))
}

/// Decode one inference body (SSE or JSON envelope).
fn decode_inference(
    stream: bool,
    bytes: &[u8],
) -> Result<(String, String, Vec<Value>, Option<AgUsage>), String> {
    if stream {
        return decode_sse(bytes);
    }
    let value: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    let (content, reasoning, tools, usage) =
        decode_response(value.get("response").unwrap_or(&value), 0);
    if content.is_empty() && tools.is_empty() {
        return Err("antigravity returned an empty response".into());
    }
    Ok((content, reasoning, tools, usage))
}

fn reply(
    model: &ModelDef,
    stream: bool,
    content: &str,
    reasoning: &str,
    tool_calls: &[Value],
    usage: Option<AgUsage>,
    connection_id: &str,
) -> UpstreamReply {
    let usage = usage.unwrap_or_default().to_json();
    let mut message = json!({ "role": "assistant", "content": content });
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    let finish = if tool_calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    let (body, content_type) = if stream {
        let id = format!("chatcmpl-ag-{}", now_ms());
        let created = now_ms() / 1000;
        let mut out = String::new();
        let mut frame = |delta: Value, finish: Value| {
            let chunk = json!({
                "id": id, "object": "chat.completion.chunk", "created": created,
                "model": model.id,
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
            });
            let _ = write!(out, "data: {chunk}\n\n");
        };
        frame(json!({ "role": "assistant" }), Value::Null);
        if !reasoning.is_empty() {
            frame(json!({ "reasoning_content": reasoning }), Value::Null);
        }
        if !content.is_empty() {
            frame(json!({ "content": content }), Value::Null);
        }
        for (index, call) in tool_calls.iter().enumerate() {
            let mut delta = call.clone();
            delta["index"] = json!(index);
            frame(json!({ "tool_calls": [delta] }), Value::Null);
        }
        frame(json!({}), json!(finish));
        let usage_chunk = json!({
            "id": id, "object": "chat.completion.chunk", "created": created,
            "model": model.id, "choices": [], "usage": usage,
        });
        let _ = write!(out, "data: {usage_chunk}\n\n");
        out.push_str("data: [DONE]\n\n");
        (out.into_bytes(), "text/event-stream")
    } else {
        let body = json!({
            "id": format!("chatcmpl-ag-{}", now_ms()),
            "object": "chat.completion",
            "created": now_ms() / 1000,
            "model": model.id,
            "choices": [{
                "index": 0, "message": message, "finish_reason": finish,
            }],
            "usage": usage,
        });
        (body.to_string().into_bytes(), "application/json")
    };
    UpstreamReply {
        status: 200,
        content_type: Some(content_type.into()),
        headers: BTreeMap::new(),
        body,
        model_id: model.id.clone(),
        source: PROVIDER_ID.into(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp: crate::WarpMark::new(false, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }
}

/// Forward error naming the serving account, so the
/// detailed log row carries `connectionId` + account
/// instead of an anonymous 401.
fn ag_error(
    model: &ModelDef,
    status: i64,
    message: String,
    connection_id: &str,
) -> Box<ForwardError> {
    let mut error = forward_error_for(model, status, message);
    error.connection_id = connection_id.to_string();
    error
}

/// Bounded upstream `error.message` from an error body
/// (empty when absent): auth failures used to discard
/// this, leaving only "credential rejected" in the log.
fn upstream_message(bytes: &[u8]) -> String {
    let detail: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    detail
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(256)
        .collect()
}

/// Verbatim terminal 429 for a Warp-lane inference:
/// Antigravity 429 is account quota, not egress IP —
/// no burn, no reactive rotation, no host/connect
/// retry, and `warp_429_terminal` stops the outer
/// attempt driver redialing. Body + Retry-After kept.
fn terminal_429(
    model: &ModelDef,
    body: Vec<u8>,
    retry_after: Option<u64>,
    connection_id: &str,
    warp: bool,
) -> UpstreamReply {
    let mut headers = BTreeMap::new();
    if let Some(secs) = retry_after {
        headers.insert("retry-after".to_string(), secs.to_string());
    }
    UpstreamReply {
        status: 429,
        content_type: Some("application/json".into()),
        headers,
        body,
        model_id: model.id.clone(),
        source: PROVIDER_ID.into(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        // Only a Warp-lane 429 is terminal for the outer
        // driver; direct 429 must still combo-failover
        // after the account walk exhausts.
        warp: crate::WarpMark::new(warp, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }
}

/// Load + refresh-if-due + best-effort project resolve
/// for one candidate account. Chat answered with an
/// empty project on Harry's device, so a resolve failure
/// must not block a working lane; success persists for
/// sync/usage.
async fn prepare_account(
    state: &AppState,
    model: &ModelDef,
    connection_id: &str,
    disable_fallback: bool,
) -> Result<crate::providers::oauth::OAuthCredentials, Box<ForwardError>> {
    let creds = load_credentials_for(state, Some(connection_id))
        .map_err(|m| ag_error(model, 401, m, connection_id))?;
    // Pre-dial refresh-if-due is allowed under
    // disable-fallback; project resolve is not (it can
    // force-refresh and walk hosts before the one dial —
    // chat answers with the consumer project instead).
    let creds = ensure_fresh(state, creds, false)
        .await
        .map_err(|m| ag_error(model, 401, m, connection_id))?;
    if disable_fallback {
        return Ok(creds);
    }
    // On resolve failure reload the stored row instead
    // of falling back to the pre-resolve snapshot:
    // resolve may have force-refreshed (rotating the
    // refresh token) before failing, and the snapshot's
    // access token is the one upstream already rejected
    // — retrying it is a guaranteed 401.
    match ensure_project_budget(state, creds.clone(), 3).await {
        Ok(resolved) => Ok(resolved),
        Err(_) => Ok(load_credentials_for(state, Some(connection_id)).unwrap_or(creds)),
    }
}

/// Terminal auth error for one candidate: account +
/// bounded upstream detail, for client and detailed log.
fn credential_rejected(
    model: &ModelDef,
    connection_id: &str,
    auth_detail: &str,
    after_refresh: bool,
) -> Box<ForwardError> {
    crate::oauth::record_refresh_status(
        connection_id,
        false,
        if after_refresh {
            "401 after refresh; reconnect"
        } else {
            "401; reconnect"
        },
    );
    ag_error(
        model,
        401,
        format!(
            "Antigravity credential rejected for account {connection_id}{}; reconnect{}",
            if after_refresh { " after refresh" } else { "" },
            if auth_detail.is_empty() {
                String::new()
            } else {
                format!(": {auth_detail}")
            }
        ),
        connection_id,
    )
}

/// Terminal permission error for one candidate: 403 is
/// `PERMISSION_DENIED` (project/model/tier), not a bad
/// credential — refreshing cannot fix it, and relabeling
/// it 401 "reconnect" (plus marking the connection
/// reconnect-required) sent operators to re-login for a
/// permission problem. Status + upstream detail verbatim.
fn permission_denied(model: &ModelDef, connection_id: &str, detail: &str) -> Box<ForwardError> {
    ag_error(
        model,
        403,
        format!(
            "Antigravity permission denied for account {connection_id} \
             (403; project/model/tier, not a credential failure){}",
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        ),
        connection_id,
    )
}

/// Failed-account attempt as a detailed-log leg: every
/// account tried is captured, not only the final error.
fn account_leg(model: &ModelDef, error: &ForwardError) -> ActivityLeg {
    ActivityLeg {
        model: model.id.clone(),
        upstream: PROVIDER_ID.into(),
        connection_id: error.connection_id.clone(),
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        cost: 0.0,
        duration_ms: 0,
        status: "error".into(),
        status_code: Some(error.status),
        context_window: None,
        max_output_tokens: None,
        upstream_error: error.message.clone(),
        response_headers: BTreeMap::new(),
        ..Default::default()
    }
}

/// Request-log leg for an account that answered a
/// retryable limit status before failover to the next.
fn quota_leg(model: &ModelDef, reply: &UpstreamReply) -> ActivityLeg {
    ActivityLeg {
        model: model.id.clone(),
        upstream: PROVIDER_ID.into(),
        connection_id: reply.connection_id.clone(),
        status: "error".into(),
        status_code: Some(i64::from(reply.status)),
        upstream_error: upstream_message(&reply.body),
        ..Default::default()
    }
}

fn envelope_for(parsed: &Value, model_id: &str, project: &str, moved: bool) -> Value {
    let envelope = build_envelope(parsed, model_id, project);
    if moved {
        move_system_to_contents(&envelope).unwrap_or(envelope)
    } else {
        envelope
    }
}

/// One 9router->provider dial as a leg (host named).
fn host_leg(
    model: &ModelDef,
    connection_id: &str,
    host: &str,
    status: i64,
    detail: &str,
) -> ActivityLeg {
    ActivityLeg {
        model: model.id.clone(),
        upstream: PROVIDER_ID.into(),
        connection_id: connection_id.to_string(),
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        cost: 0.0,
        duration_ms: 0,
        status: "error".into(),
        status_code: Some(status),
        context_window: None,
        max_output_tokens: None,
        upstream_error: format!("{host}: {detail}"),
        response_headers: BTreeMap::new(),
        ..Default::default()
    }
}

async fn refresh_or_err(
    state: &AppState,
    creds: crate::providers::oauth::OAuthCredentials,
    model: &ModelDef,
    connection_id: &str,
) -> Result<crate::providers::oauth::OAuthCredentials, Box<ForwardError>> {
    ensure_fresh(state, creds, true)
        .await
        .map_err(|m| ag_error(model, 401, m, connection_id))
}

fn attach_legs(
    mut outcome: crate::forward::stream::SendOutcome,
    legs: Vec<ActivityLeg>,
) -> crate::forward::stream::SendOutcome {
    match &mut outcome {
        crate::forward::stream::SendOutcome::Buffered(reply) => reply.extra_activity = legs,
        crate::forward::stream::SendOutcome::Live(live) => live.extra_activity = legs,
    }
    outcome
}

fn failed_msg(status: u16, message: &str) -> String {
    if message.is_empty() {
        format!("antigravity failed ({status})")
    } else {
        format!("antigravity failed ({status}): {message}")
    }
}

fn terminal_error(
    model: &ModelDef,
    connection_id: &str,
    // `Some(after_refresh)` when the credential was
    // rejected (401); `None` otherwise.
    unauthorized: Option<bool>,
    auth_detail: &str,
    forbidden: Option<String>,
    last_error: String,
    legs: Vec<ActivityLeg>,
) -> Box<ForwardError> {
    let mut error = if let Some(after_refresh) = unauthorized {
        credential_rejected(model, connection_id, auth_detail, after_refresh)
    } else if let Some(detail) = forbidden.filter(|_| last_error.is_empty()) {
        permission_denied(model, connection_id, &detail)
    } else {
        ag_error(model, 502, last_error, connection_id)
    };
    error.extra_activity = legs.into_boxed_slice();
    error
}

/// Account/host candidates under the fallback policy:
/// selection order as-is, or only the first entry under
/// disable-fallback (one account, one host).
fn first_only<T: Clone>(items: &[T], disable_fallback: bool) -> Vec<T> {
    if disable_fallback {
        items.iter().take(1).cloned().collect()
    } else {
        items.to_vec()
    }
}

/// Hosts for one account attempt: the bare-429
/// refusing host alone on the shape retry, else the
/// fallback-policy host list.
fn attempt_hosts(quota_host: Option<&String>, disable_fallback: bool) -> Vec<String> {
    quota_host
        .cloned()
        .map_or_else(|| first_only(&hosts(), disable_fallback), |host| vec![host])
}

/// Bare-429 shape-retry state for one refusal: the
/// leg to record and the terminal reply to surface
/// if the moved retry also fails. `None` for marked
/// quota 429s and an already-moved attempt. One
/// moved-system redial on the same host/account/model
/// before the 429 surfaces (API agent payload refused
/// while the no-system playground probe passed at
/// 100% quota); shape repair is not fallback into
/// another model/provider, so disable-fallback
/// keeps it.
fn bare_429_retry(
    model: &ModelDef,
    connection_id: &str,
    host: &str,
    moved_system: bool,
    warp: bool,
    bytes: Vec<u8>,
    retry_after: Option<u64>,
) -> Option<(ActivityLeg, UpstreamReply)> {
    if moved_system || !is_bare_resource_exhausted(&bytes) {
        return None;
    }
    let leg = host_leg(model, connection_id, host, 429, &upstream_message(&bytes));
    let reply = terminal_429(model, bytes, retry_after, connection_id, warp);
    Some((leg, reply))
}

/// What one account attempt does next after the host
/// loop: bare-429 shape retry first (any fallback
/// policy), then auth moved-system, then forced
/// refresh (both fallback-enabled only), else stop.
#[derive(PartialEq)]
enum RetryAction {
    MovedSystem,
    Refresh,
    Stop,
}

fn retry_action(
    (quota, unauthorized, forbidden, moved_system, refreshed, disable_fallback): (
        bool,
        bool,
        bool,
        bool,
        bool,
        bool,
    ),
) -> RetryAction {
    if quota && !moved_system {
        return RetryAction::MovedSystem;
    }
    if disable_fallback {
        return RetryAction::Stop;
    }
    if (unauthorized || forbidden) && !moved_system {
        RetryAction::MovedSystem
    } else if unauthorized && !refreshed {
        RetryAction::Refresh
    } else {
        RetryAction::Stop
    }
}

/// Terminal 429 reply with attempt legs attached.
fn quota_terminal(
    model: &ModelDef,
    bytes: Vec<u8>,
    retry_after: Option<u64>,
    connection_id: &str,
    warp: bool,
    legs: Vec<ActivityLeg>,
) -> UpstreamReply {
    let mut reply = terminal_429(model, bytes, retry_after, connection_id, warp);
    reply.extra_activity = legs;
    reply
}

/// Chat via Cloud Code Assist: credential candidates in
/// selection order (model owners first), each with
/// refresh-if-due, daily -> prod host failover, and one
/// forced-refresh retry on 401/403. Disable-fallback:
/// first account, first host, no moved-system or
/// forced-refresh redial (refresh-if-due still runs). An account whose
/// credential is still rejected after refresh fails over
/// to the next signed-in account instead of terminally
/// 401ing the request; non-auth errors return at once.
/// Playground and API share this exact selection.
///
/// # Errors
/// Forward error with model + serving-account identity.
pub async fn send_chat(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let mut ids = credential_ids_for_model(state, &model.id);
    crate::forward::send::provider_strategy_rotate(
        state,
        &["antigravity-cli", "antigravity"],
        &mut ids,
        disable_fallback,
    );
    // Intra-provider account walk always runs (disable-fallback = cross-provider only).
    let ids = ids;
    if ids.is_empty() {
        return Err(forward_error_for(
            model,
            401,
            "no active Antigravity connection; connect first".into(),
        ));
    }
    let mut last_auth: Option<Box<ForwardError>> = None;
    let mut last_quota: Option<UpstreamReply> = None;
    let mut legs: Vec<ActivityLeg> = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        match send_chat_account(
            state,
            model,
            parsed,
            warp_port,
            id,
            disable_fallback,
            capture,
        )
        .await
        {
            // 429 is this account's quota, not the model's:
            // a signed-in account with quota left must get
            // the request instead of terminally 429ing it
            // (99% quota account unused behind exhausted #1).
            Ok(reply)
                if crate::failover::connection_retryable(
                    reply.status,
                    &reply.body,
                    reply.content_type.as_deref(),
                ) && index + 1 < ids.len() =>
            {
                legs.push(quota_leg(model, &reply));
                legs.extend(reply.extra_activity.iter().cloned());
                last_quota = Some(reply);
            }
            Ok(mut reply) => {
                let mut all = legs;
                all.extend(reply.extra_activity);
                reply.extra_activity = all;
                return Ok(reply);
            }
            // Warp tunnel failure short-circuits the
            // account walk (shared dead egress); prior
            // account/host legs ride the error.
            Err(mut error)
                if crate::forward::send::warp_tunnel_failure(
                    warp_port.is_some(),
                    &error.message,
                ) =>
            {
                legs.extend(error.extra_activity.iter().cloned());
                error.extra_activity = legs.into_boxed_slice();
                return Err(error);
            }
            Err(error)
                if matches!(error.status, 401 | 402 | 403 | 404 | 408 | 429)
                    || error.status >= 500 =>
            {
                legs.push(account_leg(model, &error));
                last_auth = Some(error);
            }
            Err(mut error) => {
                error.extra_activity = legs.into_boxed_slice();
                return Err(error);
            }
        }
    }
    match last_auth {
        Some(mut error) => {
            // Final account is the main row; earlier accounts are legs.
            legs.pop();
            legs.extend(error.extra_activity.iter().cloned());
            error.extra_activity = legs.into_boxed_slice();
            Err(error)
        }
        None => match last_quota {
            Some(mut reply) => {
                reply.extra_activity = legs;
                Ok(reply)
            }
            None => Err(ag_error(
                model,
                401,
                "no active Antigravity connection; connect first".to_string(),
                "",
            )),
        },
    }
}

fn project_of(data: &AgData) -> &str {
    if data.project.is_empty() {
        CONSUMER_PROJECT
    } else {
        &data.project
    }
}

/// One account attempt's host-loop outcome.
#[derive(Default)]
struct AttemptOutcome {
    reply: Option<UpstreamReply>,
    live_reply: Option<crate::forward::stream::SendOutcome>,
    quota_reply: Option<UpstreamReply>,
    quota_host: Option<String>,
    unauthorized: bool,
    auth_detail: String,
    forbidden_detail: Option<String>,
    last_error: String,
    /// Warp tunnel failure: host walk short-circuited,
    /// no moved-system/refresh redial, no next account.
    tunnel_failed: bool,
}

/// Dial the attempt hosts (buffered lane) and classify
/// each answer; success/terminal-429 replies ride
/// `reply`, a bare-429 refusal rides `quota_reply`
/// with its host for the moved-system redial.
struct DialArgs<'a> {
    model: &'a ModelDef,
    parsed: &'a Value,
    creds: &'a crate::providers::oauth::OAuthCredentials,
    warp_port: Option<u16>,
    cid: &'a str,
    disable_fallback: bool,
    moved_system: bool,
    quota_host: Option<&'a String>,
    capture: &'a ProviderCapture,
}

async fn dial_buffered_hosts(
    args: &DialArgs<'_>,
    attempt_legs: &mut Vec<ActivityLeg>,
) -> Result<AttemptOutcome, Box<ForwardError>> {
    let DialArgs {
        model,
        parsed,
        creds,
        warp_port,
        cid,
        disable_fallback,
        moved_system,
        quota_host,
        capture,
    } = *args;
    let stream = parsed
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let warp = warp_port.is_some();
    let data = AgData::parse(&creds.data);
    let project = project_of(&data);
    let envelope = envelope_for(parsed, &model.id, project, moved_system);
    let method = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    let mut out = AttemptOutcome::default();
    for host in attempt_hosts(quota_host, disable_fallback) {
        let target = format!("{host}/v1internal:{method}");
        let headers = inference_headers(&creds.access, project == CONSUMER_PROJECT, stream);
        // Inference POST only through Warp;
        // ensure_fresh/ensure_project stayed direct.
        let body = envelope.to_string().into_bytes();
        capture_provider_request_pairs_url(capture, &target, &body, &headers);
        match call_with_port(&target, &headers, body, warp_port, disable_fallback).await {
            Ok((status, bytes, _)) if status < 400 => {
                capture_provider_response(capture, &bytes);
                let (content, reasoning, tools, usage) =
                    decode_inference(stream, &bytes).map_err(|m| ag_error(model, 502, m, cid))?;
                out.reply = Some(reply(
                    model, stream, &content, &reasoning, &tools, usage, cid,
                ));
                return Ok(out);
            }
            Ok((401, bytes, _)) => {
                out.unauthorized = true;
                out.auth_detail = upstream_message(&bytes);
                attempt_legs.push(host_leg(model, cid, &host, 401, &out.auth_detail));
                break;
            }
            Ok((403, bytes, _)) => {
                let detail = upstream_message(&bytes);
                attempt_legs.push(host_leg(model, cid, &host, 403, &detail));
                out.forbidden_detail = Some(detail);
            }
            Ok((429, bytes, retry_after)) => {
                if let Some((leg, reply)) = bare_429_retry(
                    model,
                    cid,
                    &host,
                    moved_system,
                    warp,
                    bytes.clone(),
                    retry_after,
                ) {
                    attempt_legs.push(leg);
                    out.quota_host = Some(host);
                    out.quota_reply = Some(reply);
                    break;
                }
                out.reply = Some(quota_terminal(
                    model,
                    bytes,
                    retry_after,
                    cid,
                    warp,
                    Vec::new(),
                ));
                return Ok(out);
            }
            Ok((status, bytes, _)) => {
                out.last_error = failed_msg(status, &upstream_message(&bytes));
                if status < 500 {
                    return Err(ag_error(model, i64::from(status), out.last_error, cid));
                }
            }
            Err(error) => {
                // First Warp tunnel failure ends the host
                // walk (shared dead egress); attempt legs
                // already recorded ride the terminal error.
                if crate::forward::send::warp_tunnel_failure(warp, &error) {
                    out.last_error = error;
                    out.tunnel_failed = true;
                    break;
                }
                out.last_error = error;
            }
        }
    }
    Ok(out)
}

async fn send_chat_account(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    connection_id: &str,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let cid = connection_id;
    let mut creds = prepare_account(state, model, cid, disable_fallback).await?;
    let (mut refreshed, mut moved_system) = (false, false);
    let mut quota_host: Option<String> = None;
    let mut attempt_legs: Vec<ActivityLeg> = Vec::new();
    loop {
        let args = DialArgs {
            model,
            parsed,
            creds: &creds,
            warp_port,
            cid,
            disable_fallback,
            moved_system,
            quota_host: quota_host.as_ref(),
            capture,
        };
        let mut out = dial_buffered_hosts(&args, &mut attempt_legs).await?;
        if let Some(mut reply) = out.reply.take() {
            reply.extra_activity = attempt_legs;
            return Ok(reply);
        }
        if out.tunnel_failed {
            return Err(terminal_error(
                model,
                cid,
                None,
                "",
                None,
                out.last_error,
                attempt_legs,
            ));
        }
        if out.quota_host.is_some() {
            quota_host = out.quota_host.take();
        }
        match retry_action((
            out.quota_reply.is_some(),
            out.unauthorized,
            out.forbidden_detail.is_some(),
            moved_system,
            refreshed,
            disable_fallback,
        )) {
            RetryAction::MovedSystem => moved_system = true,
            RetryAction::Refresh => {
                refreshed = true;
                creds = refresh_or_err(state, creds, model, cid).await?;
            }
            RetryAction::Stop => {
                if let Some(mut reply) = out.quota_reply.take() {
                    reply.extra_activity = attempt_legs;
                    return Ok(reply);
                }
                return Err(terminal_error(
                    model,
                    cid,
                    out.unauthorized.then_some(refreshed),
                    &out.auth_detail,
                    out.forbidden_detail,
                    out.last_error,
                    attempt_legs,
                ));
            }
        }
    }
}

/// Incremental Gemini SSE -> chat SSE transform:
/// content/reasoning/tool deltas emit per frame;
/// finish emits finish + `[DONE]`; empty/error
/// completions become an error frame.
pub(crate) struct AgStreamTransform {
    model_id: String,
    id: String,
    created: i64,
    partial: String,
    // flags: role_sent | saw_content | saw_tool | errored
    flags: u8,
    tool_count: usize,
    usage: Option<AgUsage>,
}

impl AgStreamTransform {
    pub(crate) fn new(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            id: format!("chatcmpl-ag-{}", now_ms()),
            created: now_ms() / 1000,
            partial: String::new(),
            flags: 0,
            tool_count: 0,
            usage: None,
        }
    }

    fn frame(&mut self, out: &mut String, delta: &Value, finish: &Value) {
        if self.flags & 1 == 0 {
            self.flags |= 1;
            let role = json!({
                "id": self.id, "object": "chat.completion.chunk",
                "created": self.created, "model": self.model_id,
                "choices": [{ "index": 0, "delta": { "role": "assistant" }, "finish_reason": null }]
            });
            let _ = write!(out, "data: {role}\n\n");
        }
        let chunk = json!({
            "id": self.id, "object": "chat.completion.chunk",
            "created": self.created, "model": self.model_id,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }]
        });
        let _ = write!(out, "data: {chunk}\n\n");
    }

    fn line(&mut self, line: &str, out: &mut String) {
        let Some(payload) = line.strip_prefix("data:") else {
            return;
        };
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        if let Some(message) = value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
        {
            self.flags |= 8;
            let chunk = json!({ "error": { "message": message, "type": "api_error" } });
            let _ = write!(out, "data: {chunk}\n\n");
            return;
        }
        let inner = value.get("response").unwrap_or(&value);
        let (content, reasoning, tools, usage) = decode_response(inner, self.tool_count);
        if usage.is_some() {
            self.usage = usage;
        }
        if !reasoning.is_empty() {
            self.frame(
                out,
                &json!({ "reasoning_content": reasoning }),
                &Value::Null,
            );
        }
        if !content.is_empty() {
            self.flags |= 2;
            self.frame(out, &json!({ "content": content }), &Value::Null);
        }
        for call in tools {
            self.flags |= 4;
            let mut delta = call;
            delta["index"] = json!(self.tool_count);
            self.tool_count += 1;
            self.frame(out, &json!({ "tool_calls": [delta] }), &Value::Null);
        }
    }
}

impl crate::forward::stream::ByteTransform for AgStreamTransform {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.partial.push_str(&String::from_utf8_lossy(bytes));
        let mut out = String::new();
        while let Some(at) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=at).collect();
            self.line(line.trim_end(), &mut out);
        }
        Ok(out.into_bytes())
    }

    fn finish(&mut self) -> Result<Vec<u8>, String> {
        let mut out = String::new();
        if !self.partial.is_empty() {
            let rest = std::mem::take(&mut self.partial);
            self.line(rest.trim_end(), &mut out);
        }
        if self.flags & 8 != 0 {
            out.push_str("data: [DONE]\n\n");
            return Ok(out.into_bytes());
        }
        if self.flags & 6 == 0 {
            let chunk = json!({
                "error": {
                    "message": "antigravity returned an empty response",
                    "type": "api_error"
                }
            });
            let _ = write!(out, "data: {chunk}\n\n");
            out.push_str("data: [DONE]\n\n");
            return Ok(out.into_bytes());
        }
        let finish = if self.flags & 4 != 0 {
            "tool_calls"
        } else {
            "stop"
        };
        self.frame(&mut out, &json!({}), &json!(finish));
        let usage_chunk = json!({
            "id": self.id, "object": "chat.completion.chunk",
            "created": self.created, "model": self.model_id,
            "choices": [], "usage": self.usage.unwrap_or_default().to_json(),
        });
        let _ = write!(out, "data: {usage_chunk}\n\n");
        out.push_str("data: [DONE]\n\n");
        Ok(out.into_bytes())
    }
}

/// Inference headers, official-client shape (9router
/// executor buildHeaders + agy wire): Bearer + IDE UA +
/// JSON, `Accept: text/event-stream` on the streaming
/// lane. No `client-metadata`/`x-request-source`
/// header — neither official binary sends them;
/// identity rides the envelope (sessionId/labels).
fn inference_headers(access: &str, consumer: bool, stream: bool) -> Vec<(String, String)> {
    let mut headers = ag_headers_track(access, consumer);
    if stream {
        for (name, value) in &mut headers {
            if name == "accept" {
                *value = "text/event-stream".into();
            }
        }
    }
    headers
}

/// Live chat via Cloud Code Assist: same credential
/// selection + auth failover as [`send_chat`] (the API
/// streaming surface must not diverge from playground),
/// Gemini SSE normalized incrementally and peeked
/// pre-commit — auth rejection happens pre-commit, so
/// the next account can still take the request.
///
/// # Errors
/// Forward error with model + serving-account identity.
pub async fn send_chat_live(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    let mut ids = credential_ids_for_model(state, &model.id);
    crate::forward::send::provider_strategy_rotate(
        state,
        &["antigravity-cli", "antigravity"],
        &mut ids,
        disable_fallback,
    );
    // Intra-provider account walk always runs (disable-fallback = cross-provider only).
    let ids = ids;
    if ids.is_empty() {
        return Err(forward_error_for(
            model,
            401,
            "no active Antigravity connection; connect first".into(),
        ));
    }
    let mut last_auth: Option<Box<ForwardError>> = None;
    let mut last_quota: Option<crate::forward::stream::SendOutcome> = None;
    let mut legs: Vec<ActivityLeg> = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        match send_chat_live_account(
            state,
            model,
            parsed,
            warp_port,
            id,
            disable_fallback,
            capture,
        )
        .await
        {
            Ok(crate::forward::stream::SendOutcome::Buffered(reply))
                if crate::failover::connection_retryable(
                    reply.status,
                    &reply.body,
                    reply.content_type.as_deref(),
                ) && index + 1 < ids.len() =>
            {
                legs.push(quota_leg(model, &reply));
                legs.extend(reply.extra_activity.iter().cloned());
                last_quota = Some(crate::forward::stream::SendOutcome::Buffered(reply));
            }
            Ok(mut outcome) => {
                match &mut outcome {
                    crate::forward::stream::SendOutcome::Buffered(reply) => {
                        reply.extra_activity = legs;
                    }
                    crate::forward::stream::SendOutcome::Live(live) => {
                        live.extra_activity = legs;
                    }
                }
                return Ok(outcome);
            }
            // Warp tunnel failure short-circuits the
            // account walk (shared dead egress); prior
            // account/host legs ride the error.
            Err(mut error)
                if crate::forward::send::warp_tunnel_failure(
                    warp_port.is_some(),
                    &error.message,
                ) =>
            {
                legs.extend(error.extra_activity.iter().cloned());
                error.extra_activity = legs.into_boxed_slice();
                return Err(error);
            }
            Err(error)
                if matches!(error.status, 401 | 402 | 403 | 404 | 408 | 429)
                    || error.status >= 500 =>
            {
                legs.push(account_leg(model, &error));
                last_auth = Some(error);
            }
            Err(mut error) => {
                error.extra_activity = legs.into_boxed_slice();
                return Err(error);
            }
        }
    }
    match last_auth {
        Some(mut error) => {
            legs.pop();
            legs.extend(error.extra_activity.iter().cloned());
            error.extra_activity = legs.into_boxed_slice();
            Err(error)
        }
        None => match last_quota {
            Some(mut outcome) => {
                if let crate::forward::stream::SendOutcome::Buffered(reply) = &mut outcome {
                    reply.extra_activity = legs;
                }
                Ok(outcome)
            }
            None => Err(ag_error(
                model,
                401,
                "no active Antigravity connection; connect first".to_string(),
                "",
            )),
        },
    }
}

/// Bounded drain of an error body + its upstream
/// message (auth/permission/other error legs).
async fn drain_upstream_message(raw: crate::forward::stream::ChunkStream) -> String {
    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
    upstream_message(&bytes)
}

/// Dial the attempt hosts (live lane); classification
/// mirrors `dial_buffered_hosts`, success rides
/// `live_reply` peeked pre-commit.
async fn dial_live_hosts(
    args: &DialArgs<'_>,
    attempt_legs: &mut Vec<ActivityLeg>,
) -> Result<AttemptOutcome, Box<ForwardError>> {
    use crate::forward::stream::{SendOutcome, first_frame_deadline, transform_stream};
    let DialArgs {
        model,
        parsed,
        creds,
        warp_port,
        cid,
        disable_fallback,
        moved_system,
        quota_host,
        capture,
    } = *args;
    let warp = warp_port.is_some();
    let data = AgData::parse(&creds.data);
    let project = project_of(&data);
    let envelope = envelope_for(parsed, &model.id, project, moved_system);
    let mut out = AttemptOutcome::default();
    for host in attempt_hosts(quota_host, disable_fallback) {
        let target = format!("{host}/v1internal:streamGenerateContent?alt=sse");
        let headers = inference_headers(&creds.access, project == CONSUMER_PROJECT, true);
        let dial_started = tokio::time::Instant::now();
        let body = envelope.to_string().into_bytes();
        capture_provider_request_pairs_url(capture, &target, &body, &headers);
        match super::stream_call_with_port(&target, &headers, body, warp_port, disable_fallback)
            .await
        {
            Ok((status, raw, _)) if status < 400 => {
                let raw = crate::forward::stream::capture_stream(raw, capture.clone());
                let normalized = transform_stream(raw, Box::new(AgStreamTransform::new(&model.id)));
                let deadline = first_frame_deadline(dial_started, disable_fallback);
                out.live_reply = Some(
                    crate::forward::stream::peek_live_outcome(
                        normalized,
                        status,
                        BTreeMap::new(),
                        &model.id,
                        PROVIDER_ID,
                        cid,
                        deadline,
                    )
                    .await
                    .map_err(|message| ag_error(model, 502, message, cid))?,
                );
                return Ok(out);
            }
            Ok((401, raw, _)) => {
                out.unauthorized = true;
                out.auth_detail = drain_upstream_message(raw).await;
                attempt_legs.push(host_leg(model, cid, &host, 401, &out.auth_detail));
                break;
            }
            Ok((403, raw, _)) => {
                let detail = drain_upstream_message(raw).await;
                attempt_legs.push(host_leg(model, cid, &host, 403, &detail));
                out.forbidden_detail = Some(detail);
            }
            Ok((429, raw, retry_after)) => {
                let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                if let Some((leg, reply)) = bare_429_retry(
                    model,
                    cid,
                    &host,
                    moved_system,
                    warp,
                    bytes.clone(),
                    retry_after,
                ) {
                    attempt_legs.push(leg);
                    out.quota_host = Some(host);
                    out.quota_reply = Some(reply);
                    break;
                }
                let reply = quota_terminal(model, bytes, retry_after, cid, warp, Vec::new());
                out.live_reply = Some(SendOutcome::Buffered(Box::new(reply)));
                return Ok(out);
            }
            Ok((status, raw, _)) => {
                out.last_error = failed_msg(status, &drain_upstream_message(raw).await);
                if status < 500 {
                    return Err(ag_error(model, i64::from(status), out.last_error, cid));
                }
            }
            Err(error) => {
                // First Warp tunnel failure ends the host
                // walk (shared dead egress); attempt legs
                // already recorded ride the terminal error.
                if crate::forward::send::warp_tunnel_failure(warp, &error) {
                    out.last_error = error;
                    out.tunnel_failed = true;
                    break;
                }
                out.last_error = error;
            }
        }
    }
    Ok(out)
}

async fn send_chat_live_account(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    connection_id: &str,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    use crate::forward::stream::SendOutcome;
    let cid = connection_id;
    let mut creds = prepare_account(state, model, cid, disable_fallback).await?;
    let (mut refreshed, mut moved_system) = (false, false);
    let mut quota_host: Option<String> = None;
    let mut attempt_legs: Vec<ActivityLeg> = Vec::new();
    loop {
        let args = DialArgs {
            model,
            parsed,
            creds: &creds,
            warp_port,
            cid,
            disable_fallback,
            moved_system,
            quota_host: quota_host.as_ref(),
            capture,
        };
        let mut out = dial_live_hosts(&args, &mut attempt_legs).await?;
        if let Some(outcome) = out.live_reply.take() {
            return Ok(attach_legs(outcome, attempt_legs));
        }
        if out.tunnel_failed {
            return Err(terminal_error(
                model,
                cid,
                None,
                "",
                None,
                out.last_error,
                attempt_legs,
            ));
        }
        if out.quota_host.is_some() {
            quota_host = out.quota_host.take();
        }
        match retry_action((
            out.quota_reply.is_some(),
            out.unauthorized,
            out.forbidden_detail.is_some(),
            moved_system,
            refreshed,
            disable_fallback,
        )) {
            RetryAction::MovedSystem => moved_system = true,
            RetryAction::Refresh => {
                refreshed = true;
                creds = refresh_or_err(state, creds, model, cid).await?;
            }
            RetryAction::Stop => {
                if let Some(mut reply) = out.quota_reply.take() {
                    reply.extra_activity = attempt_legs;
                    return Ok(SendOutcome::Buffered(Box::new(reply)));
                }
                return Err(terminal_error(
                    model,
                    cid,
                    out.unauthorized.then_some(refreshed),
                    &out.auth_detail,
                    out.forbidden_detail,
                    out.last_error,
                    attempt_legs,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::PROVIDER_ID;
    use super::{
        ModelDef, UpstreamReply, ag_error, build_envelope, envelope_for, first_only,
        inference_headers, is_bare_resource_exhausted, permission_denied, quota_leg, terminal_429,
        thinking_level, upstream_message, wire_model_id,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn effort_max_honest_clamp_high() {
        // CCA accepts LOW/MEDIUM/HIGH only: max clamps
        // honestly to HIGH, never silently dropped.
        let parsed = json!({"reasoning_effort": "max"});
        assert_eq!(thinking_level(&parsed, "gemini-helium"), Some("HIGH"));
    }

    #[test]
    fn omp_agent_payload_envelope_parity() {
        // omp /v1 shape: system + tools + tool_choice +
        // stream sampling, assistant tool_calls, tool
        // results carrying only tool_call_id, adjacent
        // user turns. Simple playground probe has none
        // of this and passed while omp was rejected.
        let parsed = json!({
            "model": "ag/gemini-helium-low",
            "stream": true,
            "temperature": 0.7, "top_p": 0.95, "max_tokens": 8192,
            "tool_choice": "auto",
            "messages": [
                { "role": "system", "content": "You are omp" },
                { "role": "user", "content": "read it" },
                { "role": "assistant", "content": null, "tool_calls": [{
                    "id": "call_1", "type": "function",
                    "function": { "name": "read", "arguments": "{\"path\":\"x\"}" },
                }]},
                { "role": "tool", "tool_call_id": "call_1", "content": "file body" },
                { "role": "user", "content": "now explain" },
            ],
            "tools": [
                { "type": "function", "function": {
                    "name": "read", "description": "read",
                    "parameters": { "type": "object",
                        "properties": { "path": { "type": ["string", "null"] } } },
                }},
                { "type": "function", "function": {
                    "name": "read", "description": "shadow",
                    "parameters": { "type": "object" },
                }},
            ],
        });
        let env = build_envelope(&parsed, "agy/gemini-helium-low", "aicode-consumers");
        assert_eq!(env["model"], "gemini-helium-low");
        let request = &env["request"];
        // toolConfig rides tools, duplicate deduped.
        assert_eq!(
            request["toolConfig"]["functionCallingConfig"]["mode"],
            "VALIDATED"
        );
        assert_eq!(
            request["tools"][0]["functionDeclarations"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // Identity: session id string (proto TYPE_STRING;
        // a JSON number 400s), labels, agent id.
        let session_id = request["sessionId"].as_str().unwrap();
        assert!(
            !session_id.is_empty() && session_id.bytes().all(|b| b.is_ascii_digit()),
            "{session_id}"
        );
        assert!(request["labels"]["trajectory_id"].as_str().is_some());
        let request_id = env["requestId"].as_str().unwrap();
        assert!(request_id.starts_with("agent/"), "{request_id}");
        assert_eq!(request_id.matches('/').count(), 4, "{request_id}");
        // Adjacent user turns merged; tool result named
        // by function, not call id; roles alternate.
        let contents = request["contents"].as_array().unwrap();
        let roles: Vec<&str> = contents
            .iter()
            .map(|c| c["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["user", "model", "user"]);
        assert_eq!(contents[2]["parts"][0]["functionResponse"]["name"], "read");
        assert_eq!(contents[2]["parts"][1]["text"], "now explain");
        assert_eq!(request["generationConfig"]["topP"], 0.95);
        assert_eq!(
            request["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "LOW"
        );
        // Streaming Accept; no invented identity headers.
        let headers = inference_headers("tok", true, true);
        assert!(
            headers
                .iter()
                .any(|(n, v)| n == "accept" && v == "text/event-stream")
        );
        assert!(
            !headers
                .iter()
                .any(|(n, _)| n == "client-metadata" || n == "x-request-source")
        );
    }

    #[test]
    fn disable_fallback_first_account_and_host_only() {
        let ids = vec!["acct-1".to_string(), "acct-2".to_string()];
        assert_eq!(first_only(&ids, true), ["acct-1"]);
        assert_eq!(first_only(&ids, false).len(), 2);
        let hosts = super::hosts();
        assert_eq!(first_only(&hosts, true).len(), 1);
        assert_eq!(first_only(&hosts, true)[0], hosts[0]);
    }

    #[test]
    fn quota_leg_preserves_reply_status() {
        let model = ModelDef {
            id: "agy/gemini-3-flash".into(),
            source: PROVIDER_ID.into(),
            ..ModelDef::default()
        };
        let reply = UpstreamReply {
            status: 402,
            content_type: Some("application/json".into()),
            headers: BTreeMap::new(),
            body: br#"{"error":{"message":"credits exhausted"}}"#.to_vec(),
            model_id: model.id.clone(),
            source: PROVIDER_ID.into(),
            connection_id: "acct-1".into(),
            responses_wire: false,
            extra_activity: Vec::new(),
            guardrail_stream_block: false,
            warp: crate::WarpMark::new(false, false),
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: BTreeMap::new(),
            provider_response_payload: String::new(),
        };
        let leg = quota_leg(&model, &reply);
        assert_eq!(leg.status_code, Some(402));
        assert_eq!(leg.connection_id, "acct-1");
    }

    #[test]
    fn auth_error_names_account_and_upstream_detail() {
        let model = ModelDef {
            id: "agy/gemini-3-flash".into(),
            source: PROVIDER_ID.into(),
            ..ModelDef::default()
        };
        let detail = upstream_message(
            br#"{"error":{"code":401,"message":"Request had invalid authentication credentials"}}"#,
        );
        assert_eq!(detail, "Request had invalid authentication credentials");
        assert_eq!(upstream_message(b"not json"), "");
        let error = ag_error(&model, 401, detail, "antigravity-abc");
        assert_eq!(error.status, 401);
        assert_eq!(error.connection_id, "antigravity-abc");
        assert_eq!(error.source, "antigravity-cli");
    }

    #[test]
    fn forbidden_is_403_not_credential_rejected() {
        // 403 PERMISSION_DENIED must surface as 403 with
        // the upstream detail, never relabeled 401
        // "reconnect" after a useless refresh.
        let model = ModelDef {
            id: "agy/gemini-helium-high".into(),
            source: super::PROVIDER_ID.into(),
            ..ModelDef::default()
        };
        let error = permission_denied(&model, "antigravity-cli-abc", "model not enabled");
        assert_eq!(error.status, 403);
        assert_eq!(error.connection_id, "antigravity-cli-abc");
        assert!(
            error.message.contains("model not enabled"),
            "{}",
            error.message
        );
        assert!(!error.message.contains("reconnect"), "{}", error.message);
    }

    #[test]
    fn warp_429_terminal_verbatim() {
        let model = ModelDef {
            id: "agy/gemini-3-flash".into(),
            source: PROVIDER_ID.into(),
            ..ModelDef::default()
        };
        let reply = terminal_429(
            &model,
            br#"{"error":{"code":429}}"#.to_vec(),
            Some(7),
            "antigravity-abc",
            true,
        );
        assert_eq!(reply.status, 429);
        assert!(reply.warp_429_terminal());
        assert_eq!(reply.headers["retry-after"], "7");
        assert_eq!(reply.connection_id, "antigravity-abc");
    }

    #[test]
    fn bare_429_is_content_refusal_not_quota() {
        // Device shape: 100% quota, API agent payload
        // refused, playground probe passed.
        assert!(is_bare_resource_exhausted(
            br#"{"error":{"code":429,"message":"Resource has been exhausted (e.g. check quota).","status":"RESOURCE_EXHAUSTED"}}"#
        ));
        // Marked quota refusals never shape-retry.
        for marked in [
            br#"{"error":{"status":"RESOURCE_EXHAUSTED","details":[{"reason":"QUOTA_EXHAUSTED"}]}}"#
                .as_slice(),
            br#"{"error":{"status":"RESOURCE_EXHAUSTED","details":[{"reason":"RATE_LIMIT_EXCEEDED"}]}}"#
                .as_slice(),
            br#"{"error":{"message":"Individual quota reached","status":"RESOURCE_EXHAUSTED"}}"#
                .as_slice(),
            br#"{"error":{"code":429}}"#.as_slice(),
        ] {
            assert!(!is_bare_resource_exhausted(marked));
        }
    }

    #[test]
    fn bare_tier_ids_map_to_wire_ids() {
        assert_eq!(wire_model_id("agy/gemini-helium"), "gemini-helium-high");
        assert_eq!(
            wire_model_id("agy/gemini-helium-high"),
            "gemini-helium-high"
        );
        assert_eq!(
            wire_model_id("ag/gemini-helium-high(high)"),
            "gemini-helium-high"
        );
        assert_eq!(
            wire_model_id("agy/gemini-3.8-flash"),
            "gemini-3.8-flash-medium"
        );
        assert_eq!(
            wire_model_id("agy/gemini-3.7-flash-high"),
            "gemini-3.7-flash-tiered"
        );
        assert_eq!(wire_model_id("agy/gemini-3.1-pro-high"), "gemini-pro-agent");
        assert_eq!(
            wire_model_id("agy/claude-sonnet-5-5"),
            "claude-sonnet-5-5-medium"
        );
        assert_eq!(wire_model_id("agy/gemini-2.5-pro"), "gemini-2.5-pro");
    }

    #[test]
    fn moved_envelope_folds_system_into_contents() {
        let parsed = json!({
            "model": "agy/gemini-helium-high",
            "stream": true,
            "messages": [
                { "role": "system", "content": "You are omp" },
                { "role": "user", "content": "hi" },
            ],
            "tools": [{
                "type": "function",
                "function": { "name": "read", "parameters": { "type": "object" } },
            }],
        });
        let moved = envelope_for(&parsed, "agy/gemini-helium-high", "aicode-consumers", true);
        assert_eq!(moved["model"], "gemini-helium-high");
        assert!(moved["request"].get("systemInstruction").is_none());
        let first = &moved["request"]["contents"][0];
        assert_eq!(first["role"], "user");
        let texts: Vec<&str> = first["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect();
        assert!(texts.iter().any(|t| t.contains("You are Antigravity")));
        assert!(texts.contains(&"You are omp"));
        assert!(texts.contains(&"hi"));
    }

    #[test]
    fn usage_metadata_threaded_buffered_and_sse() {
        use super::{AgStreamTransform, AgUsage, decode_inference, reply};
        use crate::forward::stream::ByteTransform as _;
        let model = ModelDef {
            id: "agy/gemini-3-flash".into(),
            source: PROVIDER_ID.into(),
            ..ModelDef::default()
        };
        let usage_meta = json!({
            "promptTokenCount": 1000, "candidatesTokenCount": 50,
            "totalTokenCount": 1050, "cachedContentTokenCount": 800
        });
        let want = AgUsage {
            prompt: 1000,
            completion: 50,
            total: 1050,
            cached: 800,
        };
        // Buffered JSON envelope.
        let body = json!({ "response": {
            "candidates": [{ "content": { "parts": [{ "text": "hi" }] } }],
            "usageMetadata": usage_meta,
        }});
        let (content, reasoning, tools, usage) =
            decode_inference(false, body.to_string().as_bytes()).unwrap();
        assert_eq!(usage, Some(want));
        let buffered = reply(&model, false, &content, &reasoning, &tools, usage, "ag-1");
        let parsed: serde_json::Value = serde_json::from_slice(&buffered.body).unwrap();
        assert_eq!(parsed["usage"]["prompt_tokens"], 1000);
        assert_eq!(parsed["usage"]["completion_tokens"], 50);
        assert_eq!(parsed["usage"]["total_tokens"], 1050);
        assert_eq!(
            parsed["usage"]["prompt_tokens_details"]["cached_tokens"],
            800
        );
        let logged = crate::usage_from_reply(&buffered).expect("log usage");
        assert_eq!(
            (logged.input, logged.output, logged.cached),
            (1000, 50, 800)
        );
        // Buffered SSE: cumulative frames, last usage wins;
        // final usage chunk choices:[] before [DONE].
        let frame = |text: &str, meta: serde_json::Value| {
            format!(
                "data: {}\n\n",
                json!({ "response": {
                    "candidates": [{ "content": { "parts": [{ "text": text }] } }],
                    "usageMetadata": meta,
                }})
            )
        };
        let sse = format!(
            "{}{}",
            frame(
                "h",
                json!({ "promptTokenCount": 1000, "candidatesTokenCount": 10,
                "totalTokenCount": 1010, "cachedContentTokenCount": 800 })
            ),
            frame("i", usage_meta.clone())
        );
        let (content, reasoning, tools, usage) = decode_inference(true, sse.as_bytes()).unwrap();
        assert_eq!(usage, Some(want), "last cumulative frame wins");
        let streamed = reply(&model, true, &content, &reasoning, &tools, usage, "ag-1");
        let text = String::from_utf8(streamed.body.clone()).unwrap();
        let usage_at = text.find("\"prompt_tokens\":1000").expect("usage chunk");
        assert!(text[..usage_at].contains("\"choices\":[]"), "{text}");
        assert!(usage_at < text.rfind("[DONE]").unwrap(), "{text}");
        let logged = crate::usage_from_reply(&streamed).expect("log usage sse");
        assert_eq!(
            (logged.input, logged.output, logged.cached),
            (1000, 50, 800)
        );
        // Live transform: last-seen usage emitted in finish.
        let mut transform = AgStreamTransform::new(&model.id);
        let mut out = transform.push(sse.as_bytes()).unwrap();
        out.extend(transform.finish().unwrap());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\"choices\":[]"), "{text}");
        assert!(text.contains("\"prompt_tokens\":1000"), "{text}");
        assert!(text.contains("\"completion_tokens\":50"), "{text}");
        assert!(text.contains("\"cached_tokens\":800"), "{text}");
        // Absent upstream usage stays honest zero.
        let bare = json!({ "response": {
            "candidates": [{ "content": { "parts": [{ "text": "hi" }] } }]
        }});
        let (_, _, _, usage) = decode_inference(false, bare.to_string().as_bytes()).unwrap();
        assert_eq!(usage, None);
    }
}
