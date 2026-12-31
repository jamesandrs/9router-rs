//! Validate probes for provider/node add forms: SSRF
//! guard first (metadata always blocked, private only
//! with the per-connection opt-in AND dashboard login
//! on), DNS answers rechecked, redirects refused (a
//! redirect could bounce the probe — with its key —
//! to a private host the guard never judged), then
//! `GET {base}/models` with the lane's auth shape.
//! Ollama Local probes keyless: no `Authorization`
//! header at all, against its locked loopback base.

use crate::{Json, Response, Value, json};

/// Auth headers for one probe. Keyless (`None`, Ollama
/// Local only) sends no credential header; anthropic
/// nodes use `x-api-key`, everything else Bearer.
fn probe_headers(node_type: &str, api_key: Option<&str>) -> Vec<(&'static str, String)> {
    let mut headers = Vec::new();
    if node_type == "anthropic-compatible" {
        headers.push(("anthropic-version", "2023-06-01".to_string()));
        if let Some(key) = api_key {
            headers.push(("x-api-key", key.to_string()));
        }
    } else if let Some(key) = api_key {
        headers.push(("authorization", format!("Bearer {key}")));
    }
    headers
}

/// Ollama Local validate gate, judged before any dial:
/// the base must be the exact locked loopback base (a
/// tampered seeded node or a client-sent base naming
/// anything else is refused, never probed) and the
/// explicit opt-in plus dashboard login must both
/// hold. `None` = probe may proceed keyless.
pub(crate) fn keyless_local_validate_refusal(
    base_url: &str,
    allow_private: bool,
    auth_on: bool,
) -> Option<&'static str> {
    if base_url != crate::providers::builtin::OLLAMA_LOCAL_BASE {
        return Some(crate::providers::builtin::OLLAMA_LOCAL_LOCKED);
    }
    if !(allow_private && auth_on) {
        return Some("Ollama Local requires allowPrivateNetworking opt-in with dashboard login on");
    }
    None
}

/// Ollama Local validate: gate refusal as the
/// `{valid:false, supported:true}` envelope, else the
/// keyless probe of the locked loopback base.
pub(crate) async fn validate_keyless_local(
    node: &crate::providers::Node,
    allow_private: bool,
    auth_on: bool,
) -> Response {
    if let Some(message) = keyless_local_validate_refusal(&node.base_url, allow_private, auth_on) {
        return Json(json!({ "valid": false, "supported": true, "error": message }))
            .into_response();
    }
    probe_base_url(
        crate::providers::builtin::OLLAMA_LOCAL_BASE,
        None,
        &node.node_type,
        allow_private,
        auth_on,
    )
    .await
}

/// Cloudflare validate probe: the account id rides
/// `providerSpecificData` (add form / bulk lines); the
/// locked template substitutes it and the probe reads
/// `models/search`, never a caller-chosen host.
pub(crate) async fn probe_cloudflare(
    parsed: &Value,
    node: &crate::providers::Node,
    api_key: &str,
    allow_private: bool,
    auth_on: bool,
) -> Response {
    let account_id = parsed
        .get("accountId")
        .and_then(Value::as_str)
        .or_else(|| {
            parsed
                .get("providerSpecificData")
                .and_then(|psd| psd.get("accountId"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .trim();
    let base = match crate::providers::builtin::cloudflare_base_url(account_id) {
        Ok(base) => base,
        Err(message) => {
            return Json(json!({
                "valid": false,
                "supported": true,
                "error": message,
            }))
            .into_response();
        }
    };
    let ai_base = base.strip_suffix("/v1").unwrap_or(&base).to_string();
    let url = format!("{ai_base}/models/search?per_page=1&page=1");
    probe_url(
        &base,
        &url,
        Some(api_key),
        &node.node_type,
        allow_private,
        auth_on,
    )
    .await
}

/// Shared validate probe: `GET {base}/models`.
/// `api_key: None` is the keyless Ollama Local probe
/// (no `Authorization` header); every other caller
/// passes the key it already required.
pub(crate) async fn probe_base_url(
    base_url: &str,
    api_key: Option<&str>,
    node_type: &str,
    allow_private: bool,
    auth_on: bool,
) -> Response {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    probe_url(base_url, &url, api_key, node_type, allow_private, auth_on).await
}

/// [`probe_base_url`] with an explicit probe URL
/// (Cloudflare validates against `models/search`,
/// its OpenAI-compat `/v1/models` answers 405); the
/// SSRF/DNS guard still judges the base.
async fn probe_url(
    base_url: &str,
    url: &str,
    api_key: Option<&str>,
    node_type: &str,
    allow_private: bool,
    auth_on: bool,
) -> Response {
    let base_url = base_url.to_string();
    if let Err(message) = crate::providers::check_base_url(&base_url, allow_private, auth_on) {
        return Json(json!({ "valid": false, "error": message, "method": "models" }))
            .into_response();
    }
    // DNS-rebinding guard, shared with custom model sync.
    if let Err(message) =
        crate::providers::check_base_url_dns(&base_url, allow_private, auth_on).await
    {
        return Json(json!({
            "valid": false,
            "error": message,
            "method": "models",
        }))
        .into_response();
    }
    let client = match wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return Json(json!({
                "valid": false,
                "error": err.to_string(),
                "method": "models",
            }))
            .into_response();
        }
    };
    let mut request = client.get(url);
    for (name, value) in probe_headers(node_type, api_key) {
        request = request.header(name, value);
    }
    match request.send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let mut verdict = crate::dashboard::stub::node_validate_verdict(status);
            if status == 200 {
                // Return the listing's model ids (bounded)
                // so validate proves entitlement, not just
                // that /models answered.
                let body = response.text().await.unwrap_or_default();
                verdict["models"] = json!(listing_model_ids(&body));
            }
            Json(verdict).into_response()
        }
        Err(err) => {
            let text = err.to_string().to_ascii_lowercase();
            let message = if text.contains("timed out") || text.contains("timeout") {
                "Request timeout - provider node not responding"
            } else if text.contains("connect") {
                "Connection refused - provider node offline or unreachable"
            } else {
                "Request failed"
            };
            Json(json!({
                "valid": false,
                "error": message,
                "method": "models",
            }))
            .into_response()
        }
    }
}

/// Model ids from a validate listing body: `OpenAI`
/// `data[].id`, Anthropic same, Cloudflare
/// `result[].name`. Bounded, deduped, order kept.
fn listing_model_ids(body: &str) -> Vec<String> {
    let Ok(listing) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = Vec::new();
    for (array, field) in [("data", "id"), ("result", "name"), ("models", "id")] {
        if let Some(items) = listing.get(array).and_then(Value::as_array) {
            for item in items {
                if let Some(id) = item.get(field).and_then(Value::as_str)
                    && !id.is_empty()
                    && !ids.iter().any(|seen| seen == id)
                {
                    ids.push(id.to_string());
                    if ids.len() >= 500 {
                        return ids;
                    }
                }
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::{keyless_local_validate_refusal, listing_model_ids, probe_headers};
    use crate::providers::builtin::OLLAMA_LOCAL_BASE;

    #[test]
    fn keyless_probe_sends_no_authorization() {
        // Ollama Local: no credential header at all.
        assert_eq!(probe_headers("openai-compatible", None).len(), 0);
        // Keyed providers keep their auth shape.
        assert_eq!(
            probe_headers("openai-compatible", Some("sk-test")),
            [("authorization", "Bearer sk-test".to_string())]
        );
        assert_eq!(
            probe_headers("anthropic-compatible", Some("sk-test"))[1],
            ("x-api-key", "sk-test".to_string())
        );
    }

    #[test]
    fn validate_listing_model_ids_shapes() {
        assert_eq!(
            listing_model_ids(r#"{"data":[{"id":"a"},{"id":"a"},{"id":"b"}]}"#),
            ["a", "b"]
        );
        assert_eq!(
            listing_model_ids(r#"{"result":[{"name":"@cf/x"}]}"#),
            ["@cf/x"]
        );
        assert_eq!(listing_model_ids("nope"), Vec::<String>::new());
    }

    #[test]
    fn keyless_local_validate_gate_matrix() {
        // Exact base + opt-in + login: probe proceeds.
        assert_eq!(
            keyless_local_validate_refusal(OLLAMA_LOCAL_BASE, true, true),
            None
        );
        // Missing either half of the gate: named refusal.
        for (allow, auth) in [(false, true), (true, false), (false, false)] {
            let refusal =
                keyless_local_validate_refusal(OLLAMA_LOCAL_BASE, allow, auth).expect("refusal");
            assert!(refusal.contains("allowPrivateNetworking"), "{refusal}");
        }
        // Repointed/LAN/custom-port bases never probe.
        for base in [
            "http://192.168.1.10:11434/v1",
            "http://127.0.0.1:9999/v1",
            "http://localhost:11434/v1",
            "https://ollama.com/v1",
        ] {
            let refusal = keyless_local_validate_refusal(base, true, true).expect("locked");
            assert!(
                refusal.contains("locked to http://127.0.0.1:11434/v1"),
                "{base}"
            );
        }
    }
}
