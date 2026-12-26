//! Eval suites API + runner (G5, Go `evals.go` parity):
//! builtin + custom suites, CRUD (custom never shadows
//! builtin), sequential run dispatch through the production
//! chat path (`forward_chat`, kind `eval`) so routing,
//! guardrails, governance and activity attribution are the
//! real ones. A failing case never aborts the suite.

use crate::evals::{builtin_suite, builtin_suites, grade, validate_suite};
use crate::{
    CallerHeaders, Json, Response, State, Value, forward_chat, guardrails_apply_chat, json, now_ms,
    parse_request_body, reply_response, transform_chat_reply,
};

static RUN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn err(status: u16, message: &str) -> Response {
    reply_response(
        status,
        Some("application/json"),
        json!({ "error": message }).to_string().into_bytes(),
    )
}

fn now_rfc3339() -> String {
    crate::keys::rfc3339_utc(now_ms())
}

fn view(mut suite: Value) -> Value {
    let count = suite
        .get("cases")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    suite["caseCount"] = json!(count);
    suite
}

macro_rules! store {
    ($state:expr) => {{
        let Ok(guard) = $state.evals.lock() else {
            return err(500, "evals store unavailable");
        };
        if guard.is_none() {
            return err(
                500,
                $state
                    .evals_error
                    .as_deref()
                    .unwrap_or("evals store unavailable"),
            );
        }
        guard
    }};
}

pub(crate) async fn api_evals(State(state): State) -> Response {
    let mut suites: Vec<Value> = builtin_suites().into_iter().map(view).collect();
    let store_guard = store!(state);
    let store = store_guard.as_ref().unwrap();
    match store.list_suites() {
        Ok(custom) => suites.extend(custom.into_iter().map(view)),
        Err(_) => return err(500, "failed to list eval suites"),
    }
    match store.list_runs(20) {
        Ok(runs) => Json(json!({ "suites": suites, "recentRuns": runs })).into_response(),
        Err(_) => err(500, "failed to list eval runs"),
    }
}

pub(crate) async fn api_eval_suite(
    State(state): State,
    path: actix_web::web::Path<String>,
) -> Response {
    let id = path.into_inner();
    if let Some(suite) = builtin_suite(&id) {
        return Json(view(suite)).into_response();
    }
    let store_guard = store!(state);
    let store = store_guard.as_ref().unwrap();
    match store.get_suite(&id) {
        Ok(Some(suite)) => Json(view(suite)).into_response(),
        Ok(None) => err(404, "suite not found"),
        Err(_) => err(500, "failed to read eval suite"),
    }
}

pub(crate) async fn api_eval_suite_save(State(state): State, body: String) -> Response {
    let Ok(input) = serde_json::from_str::<Value>(&body) else {
        return err(400, "invalid JSON");
    };
    let id = input
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if builtin_suite(id).is_some() {
        return err(
            409,
            &format!("a custom suite may not shadow builtin suite id {id}"),
        );
    }
    let suite = match validate_suite(&input, &now_rfc3339()) {
        Ok(suite) => suite,
        Err(message) => return err(400, &message),
    };
    let store_guard = store!(state);
    let store = store_guard.as_ref().unwrap();
    match store.save_suite(&suite) {
        Ok(()) => match store.get_suite(suite["id"].as_str().unwrap_or_default()) {
            Ok(Some(saved)) => Json(view(saved)).into_response(),
            _ => Json(view(suite)).into_response(),
        },
        Err(message) => err(400, &message),
    }
}

pub(crate) async fn api_eval_suite_delete(
    State(state): State,
    path: actix_web::web::Path<String>,
) -> Response {
    let id = path.into_inner();
    if builtin_suite(&id).is_some() {
        return err(409, "builtin suites cannot be deleted");
    }
    let store_guard = store!(state);
    let store = store_guard.as_ref().unwrap();
    match store.delete_suite(&id) {
        Ok(true) => Json(json!({ "deleted": true })).into_response(),
        Ok(false) => err(404, "suite not found"),
        Err(_) => err(500, "failed to delete eval suite"),
    }
}

fn extract_output(body: &[u8]) -> String {
    let Ok(payload) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    match payload.pointer("/choices/0/message/content") {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

fn extract_error(body: &[u8], status: i64) -> String {
    if let Ok(payload) = serde_json::from_slice::<Value>(body) {
        if let Some(message) = payload.pointer("/error/message").and_then(Value::as_str)
            && !message.is_empty()
        {
            return message.to_string();
        }
        if let Some(message) = payload.get("message").and_then(Value::as_str)
            && !message.is_empty()
        {
            return message.to_string();
        }
    }
    format!("HTTP {status}")
}

pub(crate) async fn api_evals_run(
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    let Ok(req) = serde_json::from_str::<Value>(&body) else {
        return err(400, "invalid JSON");
    };
    let suite_id = req
        .get("suiteId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if suite_id.is_empty() {
        return err(400, "suiteId is required");
    }
    let target_type = req
        .pointer("/target/type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(target_type, "" | "suite-default" | "model" | "combo") {
        return err(400, "target.type must be suite-default, model or combo");
    }
    let target_id = req
        .pointer("/target/id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if matches!(target_type, "model" | "combo") && target_id.is_empty() {
        return err(400, "target.id is required for model and combo targets");
    }
    let api_key_id = req
        .get("apiKeyId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let identity = match resolve_identity(&state, api_key_id) {
        Ok(identity) => identity,
        Err(response) => return *response,
    };
    let suite = match lookup_suite(&state, suite_id) {
        Ok(suite) => suite,
        Err(response) => return *response,
    };
    let cases = suite
        .get("cases")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // Sequential: flat load, usage rows in run order (Go).
    let mut results = Vec::new();
    let (mut passed, mut latency_sum, mut latency_n) = (0i64, 0i64, 0i64);
    for case in &cases {
        let started = std::time::Instant::now();
        let (output, error) = run_case(
            &state,
            &caller_headers,
            case,
            target_type,
            &target_id,
            identity.as_ref(),
        )
        .await;
        let duration = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        latency_sum += duration;
        latency_n += 1;
        let mut result = grade(case, &output);
        if let Some(message) = error {
            result["passed"] = json!(false);
            if result.get("error").is_none() {
                result["error"] = json!(message);
            }
        }
        result["durationMs"] = json!(duration);
        if result["passed"] == json!(true) {
            passed += 1;
        }
        results.push(result);
    }
    let mut run = build_run(
        &suite,
        target_type,
        &target_id,
        identity.as_ref(),
        results,
        (passed, latency_sum, latency_n),
    );
    {
        let store_guard = store!(state);
        let store = store_guard.as_ref().unwrap();
        if store.save_run(&run).is_err() {
            return err(500, "failed to persist eval run");
        }
    }
    run["summary"] = json!({
        "total": run["total"], "passed": run["passed"],
        "failed": run["failed"], "passRate": run["passRate"],
    });
    Json(run).into_response()
}

fn build_run(
    suite: &Value,
    target_type: &str,
    target_id: &str,
    identity: Option<&crate::keys::AuthIdentity>,
    results: Vec<Value>,
    metrics: (i64, i64, i64),
) -> Value {
    let (passed, latency_sum, latency_n) = metrics;
    let total = i64::try_from(results.len()).unwrap_or(0);
    let failed = total - passed;
    let pass_rate = if total > 0 { passed * 100 / total } else { 0 };
    let target_type = if target_type.is_empty() {
        "suite-default"
    } else {
        target_type
    };
    let target_label = match target_type {
        "combo" => format!("Combo: {target_id}"),
        "model" => format!("Model: {target_id}"),
        _ => "Suite defaults".to_string(),
    };
    let mut run = json!({
        "id": "", "suiteId": suite["id"], "suiteName": suite["name"],
        "targetType": target_type, "targetLabel": target_label,
        "passRate": pass_rate, "total": total, "passed": passed, "failed": failed,
        "avgLatencyMs": if latency_n > 0 { latency_sum / latency_n } else { 0 },
        "results": [], "createdAt": now_rfc3339(),
    });
    run["results"] = Value::Array(results);
    if !target_id.is_empty() {
        run["targetId"] = json!(target_id);
    }
    if let Some(identity) = &identity {
        run["apiKeyId"] = json!(identity.id);
    }
    let seq = RUN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    run["id"] = json!(format!("run-{}-{seq}", now_ms()));
    run
}

fn lookup_suite(state: &crate::AppState, suite_id: &str) -> Result<Value, Box<Response>> {
    if let Some(suite) = builtin_suite(suite_id) {
        return Ok(suite);
    }
    let Ok(guard) = state.evals.lock() else {
        return Err(Box::new(err(500, "evals store unavailable")));
    };
    let Some(store) = guard.as_ref() else {
        return Err(Box::new(err(500, "evals store unavailable")));
    };
    match store.get_suite(suite_id) {
        Ok(Some(suite)) => Ok(suite),
        Ok(None) => Err(Box::new(err(404, "suite not found"))),
        Err(_) => Err(Box::new(err(500, "failed to read eval suite"))),
    }
}

fn resolve_identity(
    state: &crate::AppState,
    api_key_id: &str,
) -> Result<Option<crate::keys::AuthIdentity>, Box<Response>> {
    if api_key_id.is_empty() {
        return Ok(None);
    }
    let resolved = state.keys.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .map(|store| store.identity_by_id(api_key_id, now_ms()))
    });
    match resolved {
        Some(Ok(identity)) => Ok(Some(identity)),
        Some(Err(message)) => Err(Box::new(err(400, &message))),
        None => Err(Box::new(err(400, "unknown or inactive key"))),
    }
}

async fn run_case(
    state: &std::sync::Arc<crate::AppState>,
    caller_headers: &CallerHeaders,
    case: &Value,
    target_type: &str,
    target_id: &str,
    identity: Option<&crate::keys::AuthIdentity>,
) -> (String, Option<String>) {
    let mut model = case
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if matches!(target_type, "model" | "combo") {
        model = target_id.to_string();
    }
    if model.is_empty() {
        model = "gpt-4o".to_string();
    }
    let max_tokens = case
        .pointer("/input/max_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(512);
    let payload = json!({
        "model": model,
        "messages": case.pointer("/input/messages").cloned().unwrap_or_else(|| json!([])),
        "stream": false, "max_tokens": if max_tokens > 0 { max_tokens } else { 512 },
    });
    let (text, inbound_guard) = match guardrails_apply_chat(state, identity, payload.to_string()) {
        Ok(pair) => pair,
        Err(_response) => {
            let message = "blocked by a configured guardrail policy".to_string();
            return (format!("[ERROR] {message}"), Some(message));
        }
    };
    let Some(parsed) = parse_request_body(&text) else {
        return (
            "[ERROR] invalid request body".into(),
            Some("invalid request body".into()),
        );
    };
    let started = std::time::Instant::now();
    match forward_chat(
        state,
        caller_headers,
        &parsed,
        "eval",
        started,
        identity,
        &inbound_guard,
    )
    .await
    {
        Ok(reply) => {
            let request = parsed.clone();
            let (status, _ct, body) =
                tokio::task::spawn_blocking(move || transform_chat_reply(reply, &request))
                    .await
                    .unwrap_or((
                        502,
                        None,
                        b"{\"error\":{\"message\":\"translation failed\"}}".to_vec(),
                    ));
            if !(200..300).contains(&status) {
                let message = extract_error(&body, i64::from(status));
                return (format!("[ERROR] {message}"), Some(message));
            }
            let output = extract_output(&body);
            if output.is_empty() {
                ("[No content returned]".into(), None)
            } else {
                (output, None)
            }
        }
        Err(e) => (format!("[ERROR] {}", e.message), Some(e.message.clone())),
    }
}
