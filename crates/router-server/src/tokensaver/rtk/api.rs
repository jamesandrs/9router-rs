//! Dashboard RTK test/filters API cores (R6).
//!
//! Same routes and compat fields as the legacy JSON
//! engine (`POST /api/tokensaver/rtk/test`,
//! `GET /api/tokensaver/rtk/filters`), new engine
//! underneath: original rtk-ai/rtk v1.4.0 handler
//! families + 62 embedded TOML filters. The test bench
//! now takes the `command` that produced the sample —
//! command metadata is required, exactly as in the
//! request path; without it the sample passes through
//! verbatim (no content-detect). A legacy `config`
//! object (mode/intensity/limits/categories/filters/
//! rawRetention) is accepted and ignored: original RTK
//! has no intensity levels, the toggle is on/off.
//! Samples are answered, never logged or stored.

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};

use router_core::convert::float64_from_i64;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::catalog::builtin;
use super::custom::{LoadedSources, SourceKind};
use super::engine::Passthrough;
use super::handlers::{CHECK_COMMANDS, HANDLER_COMMANDS, OPS_COMMANDS, compress_output_disabled};
use super::registry::Registry;
use super::stats::estimate_tokens;

/// Engine identity reported by both endpoints.
pub const ENGINE_ID: &str = "rtk-ai/rtk v1.4.0 (TOML filters + handler families)";

fn invalid_json() -> (u16, Json) {
    let outcome = crate::dashboard::writes::error(400, "invalid JSON");
    (outcome.status, outcome.body)
}

#[derive(Deserialize)]
struct TestRequest {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    stderr: Option<String>,
    // Legacy intensity/config object: accepted for compat
    // and ignored (deprecated, on/off only) — serde drops
    // the unknown `config` key, no field needed.
}

/// `POST /api/tokensaver/rtk/test` core. Compat fields
/// (`originalTokens`/`compressedTokens`/`savedTokens`/
/// `savedPct`/`text`/`detectedCategory`/
/// `techniquesUsed`, `matchedFilter` when matched)
/// keep their names and the unified bytes/4 estimator;
/// `detectedCategory` now carries the original
/// handler/filter name. New fields: `command`,
/// `passthrough` (reason or null), `lossiness`,
/// `engine`, `estimator`.
#[must_use]
pub fn rtk_test(body: &str) -> (u16, Json) {
    rtk_test_disabled(body, &BTreeSet::new())
}

/// [`rtk_test`] honoring the R7 enable map: a disabled
/// handler/filter answers verbatim with
/// `passthrough: "disabled"`, exactly as the request
/// path would treat it.
#[must_use]
pub fn rtk_test_disabled(body: &str, disabled: &BTreeSet<String>) -> (u16, Json) {
    rtk_test_custom(body, disabled, builtin())
}

/// [`rtk_test_disabled`] over the R8 merged registry
/// (trusted project -> trusted user -> builtin); the
/// response `source` names where the match came from
/// (`project`/`user`/`builtin`/`handler`, null on
/// passthrough).
#[must_use]
pub fn rtk_test_custom(
    body: &str,
    disabled: &BTreeSet<String>,
    registry: &Registry,
) -> (u16, Json) {
    if !matches!(serde_json::from_str::<Json>(body), Ok(Json::Object(_))) {
        return invalid_json();
    }
    let Ok(req) = serde_json::from_str::<TestRequest>(body) else {
        return invalid_json();
    };
    let text = req.text.as_deref().unwrap_or("");
    let command = req.command.as_deref().unwrap_or("").trim();
    let stderr = req.stderr.as_deref().filter(|s| !s.is_empty());
    // No command: verbatim passthrough, stated — the
    // bench must not content-detect what the request
    // path would not.
    let outcome = if command.is_empty() {
        None
    } else {
        catch_unwind(AssertUnwindSafe(|| {
            compress_output_disabled(registry, command, text, stderr, disabled)
        }))
        .ok()
    };
    let (output, filter, passthrough, lossiness) = match &outcome {
        Some(outcome) => (
            outcome.output.clone(),
            outcome.filter.clone().unwrap_or_default(),
            outcome.passthrough.map(|why| match why {
                Passthrough::UnknownCommand => "unknown-command",
                Passthrough::OversizedInput => "oversized-input",
                Passthrough::NeverWorse => "never-worse",
                Passthrough::Disabled => "disabled",
            }),
            match outcome.lossiness {
                super::engine::Lossiness::None => "none",
                super::engine::Lossiness::Tail { .. } => "tail",
                super::engine::Lossiness::Whole => "whole",
            },
        ),
        None => (text.to_string(), String::new(), Some("no-command"), "none"),
    };
    let original = estimate_tokens(text.len() + stderr.map_or(0, str::len));
    let compressed = estimate_tokens(output.len());
    let saved = (original - compressed).max(0);
    let saved_pct = if original > 0 {
        float64_from_i64(saved) * 100.0 / float64_from_i64(original)
    } else {
        0.0
    };
    let mut out = serde_json::Map::new();
    out.insert("originalTokens".into(), json!(original));
    out.insert("compressedTokens".into(), json!(compressed));
    out.insert("savedTokens".into(), json!(saved));
    out.insert("savedPct".into(), json!(saved_pct));
    out.insert("text".into(), json!(output));
    out.insert("detectedCategory".into(), json!(filter));
    if !filter.is_empty() {
        out.insert("matchedFilter".into(), json!(filter));
    }
    out.insert(
        "techniquesUsed".into(),
        json!(if filter.is_empty() {
            Vec::<String>::new()
        } else {
            vec![filter.clone()]
        }),
    );
    let source = if filter.is_empty() {
        Json::Null
    } else if let Some((prefix, _)) = filter.split_once(':') {
        json!(prefix)
    } else if builtin().get(&filter).is_some() {
        json!("builtin")
    } else {
        json!("handler")
    };
    out.insert("source".into(), source);
    out.insert("command".into(), json!(command));
    out.insert("passthrough".into(), json!(passthrough));
    out.insert("lossiness".into(), json!(lossiness));
    out.insert("engine".into(), json!(ENGINE_ID));
    out.insert("estimator".into(), json!("bytes/4"));
    (200, Json::Object(out))
}

/// `GET /api/tokensaver/rtk/filters` core: the TOML
/// catalog plus claimed handler commands. Compat entry
/// fields (`id`/`label`/`category`/`description`/
/// `priority`/`enabled`) are kept — `category` is now
/// `toml` or `handler`, `priority` is 0 (original
/// routing is handler-first then first-match, no
/// priority), `enabled` from the R7 enable map
/// (default all enabled; the plugin toggle still
/// gates the whole engine). New entry fields: `kind`,
/// `matchCommand` (TOML) / `commands` (handler).
/// Top level adds `count`, `engine`, `estimator`,
/// `deprecatedLevels`.
#[must_use]
pub fn rtk_filters() -> (u16, Json) {
    rtk_filters_disabled(&BTreeSet::new(), None)
}

/// [`rtk_filters`] with per-entry `enabled` from the R7
/// enable map (default all enabled), `disabledCount`,
/// and the persisted stats marker (or null).
#[must_use]
pub fn rtk_filters_disabled(disabled: &BTreeSet<String>, marker: Option<&Json>) -> (u16, Json) {
    rtk_filters_custom(disabled, marker, None)
}

/// [`rtk_filters_disabled`] plus R8 custom sources:
/// trusted custom filters join the catalog as
/// `kind: "custom"` namespaced entries (enable-map
/// toggles apply), and top-level `sources` reports
/// every source's status/hash prefix/filter names/
/// warnings whether trusted or not.
#[must_use]
pub fn rtk_filters_custom(
    disabled: &BTreeSet<String>,
    marker: Option<&Json>,
    custom: Option<&LoadedSources>,
) -> (u16, Json) {
    let mut filters: Vec<Json> = Vec::new();
    if let Some(custom) = custom {
        for source in &custom.sources {
            if source.status != super::custom::SourceStatus::Trusted {
                continue;
            }
            for info in &source.filters {
                filters.push(json!({
                    "id": info.id,
                    "label": info.id,
                    "category": source.kind.label(),
                    "kind": "custom",
                    "source": source.kind.label(),
                    "description": info.description.clone().unwrap_or_default(),
                    "matchCommand": info.match_command,
                    "priority": 0,
                    "enabled": !disabled.contains(&info.id),
                }));
            }
        }
    }
    filters.extend(builtin().inventory().into_iter().map(|info| {
        json!({
            "id": info.name,
            "label": info.name,
            "category": "toml",
            "kind": "toml",
            "description": info.description.unwrap_or(""),
            "matchCommand": info.match_command,
            "priority": 0,
            "enabled": !disabled.contains(info.name),
        })
    }));
    let handlers: BTreeSet<&str> = HANDLER_COMMANDS
        .iter()
        .chain(CHECK_COMMANDS)
        .chain(OPS_COMMANDS)
        .copied()
        .collect();
    for name in &handlers {
        filters.push(json!({
            "id": name,
            "label": name,
            "category": "handler",
            "kind": "handler",
            "description": "original RTK command handler family",
            "commands": [name],
            "priority": 0,
            "enabled": !disabled.contains(*name),
        }));
    }
    (
        200,
        json!({
            "filters": filters,
            "count": filters.len(),
            "tomlFilters": builtin().len(),
            "handlerCommands": handlers.len(),
            "engine": ENGINE_ID,
            "estimator": "bytes/4",
            "deprecatedLevels": true,
            "disabledCount": disabled.len(),
            "statsMarker": marker.cloned().unwrap_or(Json::Null),
            "customFilters": custom.map_or(0, LoadedSources::custom_filter_count),
            "sources": custom.map_or_else(Vec::new, |c| {
                c.sources.iter().map(super::custom::SourceInfo::to_json).collect()
            }),
        }),
    )
}

#[derive(Deserialize)]
struct TrustRequest {
    source: String,
    action: String,
}

/// `POST /api/tokensaver/rtk/trust` core (R8): trust
/// pins the source file's current SHA-256, revoke
/// drops the pin. Dashboard auth + CSRF ride the
/// `/api/*` gate in the router; this core only
/// validates the body shape and applies the action.
/// Response is the source's fresh status object.
#[must_use]
pub fn rtk_trust(
    data_dir: &std::path::Path,
    raw: &serde_json::Map<String, Json>,
    body: &str,
) -> (u16, Json) {
    let Ok(req) = serde_json::from_str::<TrustRequest>(body) else {
        return invalid_json();
    };
    let Some(kind) = SourceKind::parse(&req.source) else {
        let outcome = crate::dashboard::writes::error(400, "source must be user or project");
        return (outcome.status, outcome.body);
    };
    let trust = match req.action.as_str() {
        "trust" => true,
        "revoke" => false,
        _ => {
            let outcome = crate::dashboard::writes::error(400, "action must be trust or revoke");
            return (outcome.status, outcome.body);
        }
    };
    match super::custom::trust_action(data_dir, raw, kind, trust) {
        Ok(info) => (200, json!({ "success": true, "source": info.to_json() })),
        Err((status, message)) => {
            let outcome = crate::dashboard::writes::error(status, &message);
            (outcome.status, outcome.body)
        }
    }
}
