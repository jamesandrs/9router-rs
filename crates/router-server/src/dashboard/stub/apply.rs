use super::gap::{
    CUSTOM_GAP, PROXY_GAP, TUNNEL_GAP, gap, jailbreak_catalog_view, proxy_pools_view,
    tunnel_status_view,
};
use super::{
    NodeValidate, caps_get, caps_put, combo_test_models, connection_reorder, connection_update,
    currency_refresh_validate, database_export, database_import, detected_caps,
    model_test_validate, node_availability, node_validate, notifications_action,
    notifications_view, overrides_get, overrides_put, version_check_view,
};
use crate::dashboard::writes::{WriteOutcome, ok_no_write};
use serde_json::{Map, Value, json};

// ---------- recording dispatcher ----------

/// Stub-sweep ops for `crate::dashboard::writes::apply_write_json`.
/// Input fields mirror that dispatcher (`raw`, `body`,
/// `id`, `provider`, `key`, `query`, plus `nowMs`).
/// Dispatcher fields for one stub-sweep op.
pub struct StubOp<'a> {
    pub op: &'a str,
    pub raw: &'a Map<String, Value>,
    pub body: &'a str,
    pub id: &'a str,
    pub provider: &'a str,
    pub key: &'a str,
    pub query: &'a dyn Fn(&str) -> Option<String>,
    pub now_ms: i64,
}

#[must_use]
pub fn apply_stub_op(input: &StubOp<'_>) -> Option<WriteOutcome> {
    let StubOp {
        op,
        raw,
        body,
        id,
        provider,
        key,
        query,
        now_ms,
    } = *input;
    let outcome = match op {
        "connection_update" => connection_update(raw, id, body),
        "connection_reorder" => connection_reorder(raw, id, body),
        "connection_create" | "connection_delete" | "provider_validate" => gap(CUSTOM_GAP),
        "node_availability" => node_availability(body),
        "node_validate" => match node_validate(body) {
            NodeValidate::Done(outcome) => outcome,
            NodeValidate::Probe { .. } => {
                ok_no_write(json!({ "valid": false, "error": "probe", "method": "models" }))
            }
        },
        "node_create" | "node_update" | "node_delete" | "node_limits" | "node_quota" => {
            gap(CUSTOM_GAP)
        }
        "overrides_get" => overrides_get(raw, provider),
        "overrides_put" => overrides_put(raw, provider, body),
        "caps_get" => caps_get(raw, provider, key, &detected_caps(None)),
        "caps_put" => caps_put(raw, provider, key, body, &detected_caps(None)),
        "notifications" => notifications_action(raw, body, now_ms),
        "notifications_view" => ok_no_write(notifications_view(
            raw,
            query("unread").as_deref() == Some("1"),
        )),
        "proxy_pools" => ok_no_write(proxy_pools_view()),
        "proxy_pool_write" => gap(PROXY_GAP),
        "jailbreak_catalog" => ok_no_write(jailbreak_catalog_view(vec![])),
        "tunnel_status" => ok_no_write(tunnel_status_view()),
        "tunnel_write" => gap(TUNNEL_GAP),
        "model_test" => match model_test_validate(body) {
            Ok(model) => ok_no_write(json!({ "model": model })),
            Err(outcome) => *outcome,
        },
        "combo_test_models" => match combo_test_models(raw, id, body) {
            Ok(models) => ok_no_write(json!({ "models": models })),
            Err(outcome) => *outcome,
        },
        "currency_validate" => match currency_refresh_validate(body) {
            Ok((code, codes, _)) => ok_no_write(json!({ "code": code, "codes": codes })),
            Err(outcome) => *outcome,
        },
        "database_export" => ok_no_write(database_export(raw)),
        "database_import" => database_import(raw, body, query("dryRun").as_deref() == Some("1")),
        "version_check" => ok_no_write(version_check_view(
            "0.1.0", None, "", "", "linux", "x86_64", now_ms,
        )),
        "version_update" | "version_shutdown" => {
            gap("self-update and shutdown are not implemented yet")
        }
        _ => return None,
    };
    Some(outcome)
}
