use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::config::{
    HookConfig, HookRejection, MAX_HOOK_RESPONSE_BYTES, MAX_REDIRECTS, STAGE_PRE, failure_rejection,
};
use super::url::{allow_private_from_env, parse_hook_url, resolve_pinned, resolve_redirect};

struct HookResponse {
    status: u16,
    body: Vec<u8>,
    content_type: Option<String>,
}

/// One hook call with manual redirect revalidation: each
/// hop re-resolves, re-validates, re-pins. Redirects
/// follow Go's client shape for POST: 301/302/303 become
/// GET without body, 307/308 keep method + body.
async fn call_hook(hook: &HookConfig, payload: &[u8]) -> Result<HookResponse, &'static str> {
    let allow_private = allow_private_from_env();
    let deadline = Instant::now() + Duration::from_millis(hook.timeout_ms);
    let mut url_text = hook.url.clone();
    let mut method_post = true;
    for hop in 0..=MAX_REDIRECTS {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("hook timed out")?;
        let url = parse_hook_url(&url_text)?;
        let pinned = tokio::time::timeout(remaining, resolve_pinned(&url, allow_private))
            .await
            .map_err(|_| "hook timed out")??;
        // Plain client: no fingerprint emulation, no proxy,
        // no auto-redirect, dial pinned to the validated
        // address while Host/SNI keep the URL hostname.
        let mut builder = wreq::Client::builder()
            .redirect(wreq::redirect::Policy::none())
            .no_proxy()
            .http1_only()
            .connect_timeout(remaining)
            .timeout(remaining);
        if url.host.parse::<IpAddr>().is_err() {
            builder = builder.resolve(url.host.clone(), pinned);
        }
        let client = builder.build().map_err(|_| "hook client build failed")?;
        let request = if method_post {
            client
                .post(&url.full)
                .header("content-type", "application/json")
                .body(payload.to_vec())
        } else {
            client.get(&url.full)
        };
        let response = request
            .timeout(remaining)
            .send()
            .await
            .map_err(|_| "hook call failed")?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(location) = location
        {
            if hop == MAX_REDIRECTS {
                return Err("hook redirect limit exceeded");
            }
            if matches!(status, 301..=303) {
                method_post = false;
            }
            url_text = resolve_redirect(&url, &location);
            continue;
        }
        let mut body = response
            .bytes()
            .await
            .map_err(|_| "hook response read failed")?
            .to_vec();
        body.truncate(MAX_HOOK_RESPONSE_BYTES);
        return Ok(HookResponse {
            status,
            body,
            content_type,
        });
    }
    Err("hook redirect limit exceeded")
}

/// Correlation fields every envelope carries.
#[derive(Debug, Clone, Default)]
pub struct HookContext {
    pub request_id: String,
    pub api_key_id: String,
    pub model: String,
}

fn audit(stage: &str, index: usize, outcome: &str, status: u16, started: Instant) {
    // Audit row: stage/index/outcome/status/latency only.
    // Never the URL (token carrier), headers, or body.
    tracing::info!(
        hook_stage = stage,
        hook_index = index,
        hook_outcome = outcome,
        hook_status = status,
        hook_latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "operator hook"
    );
}

/// Run one stage over `body` (raw JSON bytes). Returns the
/// possibly-mutated body, or the stage refusal. Mirrors
/// Go `runStage` decision table exactly:
/// - transport/SSRF/timeout/5xx/3xx-unfollowed failure:
///   fail-open, or 503 when `blocking`;
/// - pre 4xx: verdict relayed verbatim, terminal;
/// - 2xx empty: observe; 2xx JSON object: mutation
///   chained; 2xx non-object: ignored;
/// - non-JSON input body: stage skipped (fail-open).
///
/// # Errors
/// A [`HookRejection`] in exactly two cases: a blocking hook fails
/// (transport, SSRF refusal, timeout, oversized reply, or a
/// non-2xx/non-verdict status) yielding the 503 `hook_error` shape,
/// or a pre-stage hook answers 4xx, whose status/body/content-type
/// are relayed verbatim as the terminal verdict. Non-blocking hook
/// failures fail open and never error the stage.
pub async fn run_stage(
    stage: &str,
    hooks: &[HookConfig],
    ctx: &HookContext,
    body: Vec<u8>,
) -> Result<Vec<u8>, HookRejection> {
    if hooks.is_empty() {
        return Ok(body);
    }
    let Ok(body_value) = serde_json::from_slice::<Value>(&body) else {
        tracing::warn!(
            hook_stage = stage,
            "hook payload is not valid JSON, stage skipped"
        );
        return Ok(body);
    };
    let mut body = body;
    // Go hookEnvelope field order: stage, request_id,
    // api_key_id, model (omitempty), body.
    let mut envelope = Map::new();
    envelope.insert("stage".to_string(), json!(stage));
    envelope.insert("request_id".to_string(), json!(ctx.request_id));
    envelope.insert("api_key_id".to_string(), json!(ctx.api_key_id));
    if !ctx.model.is_empty() {
        envelope.insert("model".to_string(), json!(ctx.model));
    }
    envelope.insert("body".to_string(), body_value);
    let mut envelope = Value::Object(envelope);
    for (index, hook) in hooks.iter().enumerate() {
        let payload = envelope.to_string().into_bytes();
        let started = Instant::now();
        match call_hook(hook, &payload).await {
            Err(cause) => {
                audit(stage, index, "failed", 0, started);
                if hook.blocking {
                    return Err(failure_rejection(stage, index, cause));
                }
                tracing::warn!(
                    hook_stage = stage,
                    hook_index = index,
                    hook_cause = cause,
                    "hook failed, failing open"
                );
            }
            Ok(resp) if stage == STAGE_PRE && (400..500).contains(&resp.status) => {
                audit(stage, index, "verdict", resp.status, started);
                return Err(HookRejection {
                    status: resp.status,
                    body: resp.body,
                    content_type: resp.content_type,
                    kind: "hook_rejected",
                });
            }
            Ok(resp) if (200..300).contains(&resp.status) => {
                if resp.body.is_empty() {
                    audit(stage, index, "observe", resp.status, started);
                    continue;
                }
                if let Ok(mutated @ Value::Object(_)) = serde_json::from_slice::<Value>(&resp.body)
                {
                    audit(stage, index, "mutated", resp.status, started);
                    body = resp.body;
                    envelope["body"] = mutated;
                } else {
                    audit(stage, index, "mutation_ignored", resp.status, started);
                    tracing::warn!(
                        hook_stage = stage,
                        hook_index = index,
                        hook_status = resp.status,
                        "hook mutation is not a JSON object, ignored"
                    );
                }
            }
            Ok(resp) => {
                audit(stage, index, "failed", resp.status, started);
                if hook.blocking {
                    return Err(failure_rejection(
                        stage,
                        index,
                        &format!("hook answered {}", resp.status),
                    ));
                }
                tracing::warn!(
                    hook_stage = stage,
                    hook_index = index,
                    hook_status = resp.status,
                    "hook answered with an error status, failing open"
                );
            }
        }
    }
    Ok(body)
}
