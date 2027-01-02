//! Provider-direct model sync wiring and version check.

use crate::routes::models::fetch_custom_models_all;
use crate::{
    AppState, Json, ModelDef, Response, State, Uri, Value, dashboard, fetch_kilo_models,
    fetch_zen_models, fresh_raw, json, keys, model_sync_view, now_ms, persist_raw,
    run_write_no_state,
};

/// Supported models for dead-strip: only lanes/nodes with a
/// successful sync on record judge stored entries. Custom
/// nodes key by prefix with bare ids (C2a).
pub(crate) fn supported_models(state: &AppState) -> crate::sync::models::SupportedModels {
    let mut supported = crate::sync::models::SupportedModels::default();
    let nodes = crate::routes::custom::custom_nodes(state);
    if let Ok(store) = state.model_sync.lock() {
        for lane in router_providers::models_sync::LANES {
            let lane_state = store.lane(lane);
            let ids = lane_state
                .synced_at_ms
                .map(|_| lane_state.models.iter().map(|m| m.id.clone()).collect());
            supported.lanes.insert(lane.to_string(), ids);
        }
        for (node, _) in &nodes {
            let node_state = store.lane(&node.id);
            let ids = node_state
                .synced_at_ms
                .map(|_| node_state.models.iter().map(|m| m.id.clone()).collect());
            supported.custom.insert(node.prefix.clone(), ids);
        }
    }
    supported
}

/// Whether a sync target (lane id or custom node id) is
/// enabled: lane connection flag, or node has an active
/// connection.
fn target_enabled(state: &AppState, raw: &serde_json::Map<String, Value>, target: &str) -> bool {
    if target == "kiro" {
        return crate::kiro::has_active(state);
    }
    if crate::antigravity::is_provider_id(target) {
        return crate::antigravity::has_active(state);
    }
    if crate::checkin::MINIMAX_PROVIDERS.contains(&target) {
        return !crate::checkin::active_accounts(state, &[target]).is_empty();
    }
    if crate::qoder::PROVIDERS.contains(&target) {
        return crate::qoder::has_active(state, target);
    }
    if crate::buddy::is_provider(target) {
        return crate::buddy::has_active(state, target);
    }
    if router_providers::models_sync::LANES.contains(&target) {
        return crate::dashboard::stub::connection_flags(raw, target).0;
    }
    crate::routes::custom::custom_nodes(state)
        .iter()
        .any(|(node, enabled)| node.id == target && *enabled)
}

/// Resolve a `?provider=` sync spelling to targets: `""` =
/// both lanes + every custom node, a lane spelling, or a
/// custom node id / prefix. `None` = unknown provider.
fn sync_targets(state: &AppState, provider: &str) -> Option<Vec<String>> {
    if provider.trim().is_empty() {
        let mut targets: Vec<String> = router_providers::models_sync::LANES
            .iter()
            .map(|lane| (*lane).to_string())
            .collect();
        targets.extend(
            crate::routes::custom::custom_nodes(state)
                .into_iter()
                .map(|(node, _)| node.id),
        );
        targets.extend(
            crate::checkin::MINIMAX_PROVIDERS
                .iter()
                .map(|lane| (*lane).to_string()),
        );
        targets.extend(
            crate::qoder::PROVIDERS
                .iter()
                .map(|lane| (*lane).to_string()),
        );
        targets.extend(
            crate::buddy::PROVIDERS
                .iter()
                .map(|lane| (*lane).to_string()),
        );
        return Some(targets);
    }
    if matches!(provider.trim(), "kiro" | "kr") {
        return Some(vec!["kiro".to_string()]);
    }
    if crate::antigravity::is_provider_id(provider.trim()) {
        return Some(vec![crate::antigravity::PROVIDER_ID.to_string()]);
    }
    match provider.trim() {
        "qoder" | "qd" => return Some(vec!["qoder".to_string()]),
        "qoder-cn" | "qdcn" => return Some(vec!["qoder-cn".to_string()]),
        "qoder-team" | "qdteam" => return Some(vec!["qoder-team".to_string()]),
        "minimax-code" | "mmc" => return Some(vec!["minimax-code".to_string()]),
        "minimax-code-global" | "mmg" => {
            return Some(vec!["minimax-code-global".to_string()]);
        }
        "workbuddy" | "wb" => return Some(vec!["workbuddy".to_string()]),
        _ => {}
    }
    if let Some(lanes) = crate::dashboard::stub::sync_lanes(provider) {
        return Some(lanes.into_iter().map(str::to_string).collect());
    }
    crate::routes::custom::resolve_custom_node(state, provider).map(|(node, _)| vec![node.id])
}

/// Strip/replace dead/unsupported models everywhere they are
/// stored (Jayden): disabled ids removed, combo members
/// replaced with the first supported same-lane model, dead
/// aliases/deprecations removed, key allowlists pruned (all-dead
/// replaced, never emptied into "all"). Runs on load and after
/// every successful provider sync; counts only in the log.
pub(crate) fn prune_dead_models(state: &AppState, reason: &str) {
    let supported = supported_models(state);
    // No early return when nothing has synced: removed-
    // provider refs (CodeBuddy) are dead regardless of
    // sync state and must heal on load; unsynced lanes
    // still judge nothing else (Verdict::Unknown).
    let mut raw = fresh_raw(state);
    let mut counts = crate::sync::models::prune_raw(&mut raw, &supported);
    if counts.raw_changed() && persist_raw(state, &raw).is_err() {
        tracing::warn!(reason, "dead-model prune persist failed");
        return;
    }
    let names = crate::sync::models::combo_names(&raw);
    let disabled = crate::sync::models::disabled_map(&raw);
    if let Ok(mut keys) = state.keys.lock()
        && let Some(store) = keys.as_mut()
    {
        match store.rewrite_allowlists(&keys::rfc3339_utc(now_ms()), |list| {
            crate::sync::models::prune_allowlist(list, &supported, &names, &disabled)
        }) {
            Ok(changed) => counts.allowlist_keys_changed = changed,
            Err(error) => {
                tracing::warn!(reason, %error, "dead-model allowlist prune failed");
            }
        }
    }
    if counts.raw_changed() || counts.allowlist_keys_changed > 0 {
        tracing::info!(
            reason,
            disabled_removed = counts.disabled_removed,
            combo_replaced = counts.combo_replaced,
            combo_removed = counts.combo_removed,
            alias_removed = counts.alias_removed,
            deprecation_removed = counts.deprecation_removed,
            allowlist_keys_changed = counts.allowlist_keys_changed,
            "dead/unsupported models stripped/replaced"
        );
    }
}

/// Sync one lane provider-direct (U2): fetch the provider's
/// own `/models` listing with lane-correct auth/fingerprint,
/// free-filter from listing metadata, replace the lane's
/// list wholesale and persist the cache. Failure keeps the
/// last good list (stale) with the named error. Single-flight
/// per lane: a concurrent sync of the same lane (e.g. manual
/// sync right after connection create spawned the on-create
/// sync) waits for the in-flight one, then fetches fresh —
/// colliding with it is not a failure.
pub(crate) async fn sync_lane(
    state: &std::sync::Arc<AppState>,
    lane: &str,
) -> Result<Vec<ModelDef>, String> {
    sync_lane_mode(state, lane, None).await
}

/// Whether a sync target is a real lane/node (cache entry
/// pre-inserted for it; unknown providers get none).
fn known_sync_target(state: &AppState, lane: &str) -> bool {
    lane == "kiro"
        || crate::qoder::PROVIDERS.contains(&lane)
        || crate::buddy::is_provider(lane)
        || crate::checkin::MINIMAX_PROVIDERS.contains(&lane)
        || crate::antigravity::is_provider_id(lane)
        || router_providers::models_sync::LANES.contains(&lane)
        || crate::routes::custom::custom_nodes(state)
            .iter()
            .any(|(node, _)| node.id == lane)
}

/// Sync one target in an explicit mode (`Some(true)` =
/// free models only, `Some(false)` = all latest models) or
/// the stored mode (`None`, auto/on-create syncs). The mode
/// persists on success so a free-only list is never silently
/// replaced by the full listing; Zen/Kilo lanes are
/// free-only by construction either way.
pub(crate) async fn sync_lane_mode(
    state: &std::sync::Arc<AppState>,
    lane: &str,
    free_only: Option<bool>,
) -> Result<Vec<ModelDef>, String> {
    // OAuth lanes: a stuck in-flight sync must not make
    // the next manual sync queue 30s behind it (client
    // cancel does not stop the server job) — fail fast
    // named, last-good kept. Other lanes keep 30s.
    let wait_secs = if matches!(lane, "kiro" | "antigravity-cli" | "antigravity")
        || crate::qoder::PROVIDERS.contains(&lane)
        || crate::buddy::is_provider(lane)
    {
        10
    } else {
        30
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait_secs);
    loop {
        {
            let mut syncing = state
                .syncing_lanes
                .lock()
                .map_err(|_| "model sync state poisoned".to_string())?;
            if syncing.insert(lane.to_string()) {
                break;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "{lane} model sync already in flight; last-good list kept"
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // Pre-insert the cache entry so a custom node's first
    // sync (success or failure) persists under its node id;
    // an unknown provider gets no entry at all.
    let known = known_sync_target(state, lane);
    if known && let Ok(mut store) = state.model_sync.lock() {
        store.providers.entry(lane.to_string()).or_default();
    }
    let stored_free_only = state
        .model_sync
        .lock()
        .is_ok_and(|store| store.lane(lane).free_only);
    let free_only = effective_free_only(lane, free_only, stored_free_only);
    if matches!(lane, "kiro" | "antigravity-cli" | "antigravity")
        || known && !router_providers::models_sync::LANES.contains(&lane)
    {
        let result = sync_union_lane(state, lane, free_only).await;
        if let Ok(mut syncing) = state.syncing_lanes.lock() {
            syncing.remove(lane);
        }
        return result;
    }
    let fetched = match lane {
        "opencode" => fetch_zen_models(state).await,
        "kilocode" => fetch_kilo_models(state).await,
        other => Err(format!("unknown provider: {other}")),
    }
    .and_then(|mut models| {
        if free_only && !router_providers::models_sync::LANES.contains(&lane) {
            models.retain(|model| !model.paid);
            if models.is_empty() {
                return Err(format!("{lane} listing has no free models"));
            }
        }
        Ok(models)
    });
    let now = now_ms();
    let result = match fetched {
        Ok(models) => {
            if known && let Ok(mut store) = state.model_sync.lock() {
                store
                    .providers
                    .entry(lane.to_string())
                    .or_default()
                    .apply_success_mode(models.clone(), now, free_only);
                if let Err(error) = store.save(&state.data_dir) {
                    tracing::warn!(%error, lane, "provider-models cache save failed");
                }
            }
            tracing::debug!(lane, count = models.len(), "provider models synced");
            Ok(models)
        }
        Err(error) => {
            if known && let Ok(mut store) = state.model_sync.lock() {
                store
                    .providers
                    .entry(lane.to_string())
                    .or_default()
                    .apply_failure(error.clone(), now);
                if let Err(save_error) = store.save(&state.data_dir) {
                    tracing::warn!(%save_error, lane, "provider-models cache save failed");
                }
            }
            tracing::warn!(lane, %error, "provider models sync failed; last good kept");
            Err(error)
        }
    };
    if let Ok(mut syncing) = state.syncing_lanes.lock() {
        syncing.remove(lane);
    }
    result
}

/// Effective sync mode: paid-only `OAuth` lanes
/// (`WorkBuddy`/`MiniMax` Code/Qoder — every synced row
/// is paid, the UI offers one Sync button with no
/// free-only choice) ignore a stored/requested
/// free-only mode; honouring it filtered the whole
/// catalogue out and every later sync failed the same
/// way with no UI path back.
fn effective_free_only(lane: &str, requested: Option<bool>, stored: bool) -> bool {
    if matches!(
        lane,
        "workbuddy" | "minimax-code" | "minimax-code-global" | "qoder" | "qoder-cn" | "qoder-team"
    ) {
        return false;
    }
    requested.unwrap_or(stored)
}

/// Per-connection union sync (`OAuth` + builtin/custom):
/// listings are
/// plan-scoped per account, so every active connection
/// syncs into its own `provider:<id>` state and the lane
/// aggregate is the union — a free account can no longer
/// force the catalog free-only while a paid account is
/// connected (Harry 2026-12-30). A failed connection keeps
/// its last-good models in the union, named in the lane
/// error; all-failed keeps the aggregate last-good.
async fn sync_union_lane(
    state: &std::sync::Arc<AppState>,
    lane: &str,
    free_only: bool,
) -> Result<Vec<ModelDef>, String> {
    let results = match lane {
        "kiro" => crate::kiro::fetch_models_all(state).await,
        "antigravity-cli" | "antigravity" => crate::antigravity::fetch_models_all(state).await,
        "minimax-code" | "minimax-code-global" => {
            crate::checkin::minimax_fetch_models_all(state, lane)
        }
        "qoder" | "qoder-cn" | "qoder-team" => crate::qoder::fetch_models_all(state, lane).await,
        "workbuddy" => crate::buddy::auth::fetch_models_all(state, lane).await,
        node_id => fetch_custom_models_all(state, node_id).await,
    };
    if results.is_empty() {
        return Err(format!("no active {lane} connection; connect first"));
    }
    let now = now_ms();
    let mut lists: Vec<Vec<ModelDef>> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut successes = 0usize;
    if let Ok(mut store) = state.model_sync.lock() {
        for (id, result) in results {
            let key = crate::sync::models::connection_key(lane, &id);
            let filtered = result.and_then(|mut models| {
                if free_only {
                    models.retain(|model| !model.paid);
                    if models.is_empty() {
                        return Err(format!("{lane} listing has no free models"));
                    }
                }
                Ok(models)
            });
            match filtered {
                Ok(models) => {
                    successes += 1;
                    store.providers.entry(key).or_default().apply_success_mode(
                        models.clone(),
                        now,
                        free_only,
                    );
                    lists.push(models);
                }
                Err(error) => {
                    let entry = store.providers.entry(key).or_default();
                    entry.apply_failure(error.clone(), now);
                    if !entry.models.is_empty() {
                        lists.push(entry.models.clone());
                    }
                    failures.push(format!("{id}: {error}"));
                }
            }
        }
        let union = crate::sync::models::union_models(lists);
        let aggregate = store.providers.entry(lane.to_string()).or_default();
        if successes > 0 {
            aggregate.apply_success_mode(union.clone(), now, free_only);
            if !failures.is_empty() {
                aggregate.error = failures.join("; ");
            }
        } else {
            aggregate.apply_failure(failures.join("; "), now);
        }
        if let Err(error) = store.save(&state.data_dir) {
            tracing::warn!(%error, lane, "provider-models cache save failed");
        }
        if successes > 0 {
            tracing::debug!(lane, count = union.len(), "provider models synced (union)");
            return Ok(union);
        }
    }
    Err(failures.join("; "))
}

/// Manual sync of the named lanes: disabled lanes are
/// skipped (never fetched, never listed), enabled lanes
/// sync provider-direct regardless of the auto toggle
/// (manual means now). Returns `(refreshed, failed,
/// skipped, last error, revived deprecations)`.
pub(crate) async fn refresh_lanes(
    state: &std::sync::Arc<AppState>,
    lanes: &[String],
    free_only: Option<bool>,
) -> (Vec<String>, Vec<String>, Vec<String>, String, usize) {
    let mut refreshed = Vec::new();
    let mut failed = Vec::new();
    let mut skipped = Vec::new();
    let mut last_error = String::new();
    let mut revived = 0;
    let mut raw = fresh_raw(state);
    for lane in lanes {
        if !target_enabled(state, &raw, lane) {
            skipped.push(lane.clone());
            continue;
        }
        match sync_lane_mode(state, lane, free_only).await {
            Ok(models) => {
                let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
                // Deprecations key by lane spelling / node
                // prefix, with bare model ids.
                let spelling = crate::routes::custom::custom_nodes(state)
                    .into_iter()
                    .find(|(node, _)| &node.id == lane)
                    .map_or_else(|| lane.clone(), |(node, _)| node.prefix);
                let (next, count) =
                    crate::dashboard::stub::clear_live_deprecations(&raw, &spelling, &ids);
                if let Some(next) = next {
                    raw = next;
                    revived += count;
                }
                refreshed.push(lane.clone());
            }
            Err(error) => {
                failed.push(lane.clone());
                last_error = error;
            }
        }
    }
    if revived > 0 {
        let _ = persist_raw(state, &raw);
    }
    if !refreshed.is_empty() {
        prune_dead_models(state, "sync");
    }
    (refreshed, failed, skipped, last_error, revived)
}

/// Background auto-sync pass: sync every lane that is due
/// (auto toggle on, provider enabled, interval/backoff
/// elapsed). Toggle off or disabled = no fetch at all.
pub(crate) async fn sync_due_lanes(state: &std::sync::Arc<AppState>) {
    let raw = fresh_raw(state);
    let settings = crate::sync::models::SyncSettings::from_raw(&raw);
    let now = now_ms();
    let mut targets: Vec<String> = router_providers::models_sync::LANES
        .iter()
        .map(|lane| (*lane).to_string())
        .collect();
    targets.extend(
        crate::routes::custom::custom_nodes(state)
            .into_iter()
            .map(|(node, _)| node.id),
    );
    targets.extend(
        crate::checkin::MINIMAX_PROVIDERS
            .iter()
            .map(|lane| (*lane).to_string()),
    );
    targets.extend(
        crate::qoder::PROVIDERS
            .iter()
            .map(|lane| (*lane).to_string()),
    );
    targets.extend(
        crate::buddy::PROVIDERS
            .iter()
            .map(|lane| (*lane).to_string()),
    );
    for lane in &targets {
        let enabled = target_enabled(state, &raw, lane);
        let due = state.model_sync.lock().is_ok_and(|store| {
            store
                .lane(lane)
                .due(now, settings.interval_ms, settings.auto_for(lane), enabled)
        });
        if due && sync_lane(state, lane).await.is_ok() {
            prune_dead_models(state, "sync");
        }
    }
}

pub(crate) fn catalog_state_view(state: &AppState) -> Value {
    model_sync_view(state)
}

pub(crate) async fn api_models_sync(State(state): State, uri: Uri) -> Response {
    let provider = dashboard::query_get(uri.query(), "provider");
    // `?free=1` = sync free models only, `?free=0` = all
    // latest models; absent keeps each target's stored mode
    // (a sync-all must not resurrect paid ids a free-only
    // sync removed).
    let free_only = match dashboard::query_get(uri.query(), "free").as_str() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    };
    let Some(lanes) = sync_targets(&state, &provider) else {
        return run_write_no_state(&crate::dashboard::writes::error(
            404,
            "no active connections to sync",
        ));
    };
    let raw = fresh_raw(&state);
    let active: Vec<String> = lanes
        .into_iter()
        .filter(|lane| target_enabled(&state, &raw, lane))
        .collect();
    if active.is_empty() {
        return run_write_no_state(&crate::dashboard::writes::error(
            404,
            "no active connections to sync",
        ));
    }
    let (refreshed, failed, skipped, last_error, revived) =
        refresh_lanes(&state, &active, free_only).await;
    if refreshed.is_empty() && !failed.is_empty() {
        return run_write_no_state(&crate::dashboard::writes::error(
            502,
            &format!("model sync failed: {last_error}"),
        ));
    }
    Json(json!({
        "success": true,
        "provider": provider,
        "synced": refreshed.len(),
        "failed": failed.len(),
        "skipped": skipped.len(),
        "revived": revived,
        "freeOnly": free_only.unwrap_or(false),
        "lastError": last_error,
        "catalogState": catalog_state_view(&state),
    }))
    .into_response()
}

pub(crate) async fn api_live_catalog_refresh(State(state): State, uri: Uri) -> Response {
    let provider = dashboard::query_get(uri.query(), "provider");
    let Some(lanes) = sync_targets(&state, &provider) else {
        return run_write_no_state(&crate::dashboard::writes::error(
            404,
            &format!("unknown provider: {provider}"),
        ));
    };
    let (refreshed, failed, skipped, _last_error, _revived) =
        refresh_lanes(&state, &lanes, None).await;
    if refreshed.is_empty() && !failed.is_empty() {
        return run_write_no_state(&crate::dashboard::writes::error(
            502,
            "live catalog refresh failed",
        ));
    }
    Json(json!({
        "success": true,
        "refreshed": refreshed.len(),
        "failed": failed.len(),
        "skipped": skipped.len(),
        "catalogState": catalog_state_view(&state),
    }))
    .into_response()
}

pub(crate) async fn api_version_check(State(state): State) -> Json<Value> {
    let now = now_ms();
    if let Ok(cache) = state.version_cache.lock()
        && let Some((stamp, view)) = cache.as_ref()
        && now - stamp < 3_600_000
    {
        return Json(view.clone());
    }
    // Allowlisted outbound check: this repo's GitHub latest
    // release only. Any failure is hasUpdate:false + note,
    // never a faked update.
    let current = env!("CARGO_PKG_VERSION");
    let fetched = async {
        let client = wreq::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .ok()?;
        let response = client
            .get("https://api.github.com/repos/jamesandrs/9router-rs/releases/latest")
            .header("user-agent", "9router-rs")
            .header("accept", "application/vnd.github+json")
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = response.text().await.ok()?;
        let parsed: Value = serde_json::from_str(&body).ok()?;
        let tag = parsed.get("tag_name")?.as_str()?.to_string();
        let url = parsed
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Some((tag, url))
    }
    .await;
    let view = match fetched {
        Some((tag, url)) => crate::dashboard::stub::version_check_view(
            current,
            Some(&tag),
            &url,
            "",
            std::env::consts::OS,
            std::env::consts::ARCH,
            now,
        ),
        None => crate::dashboard::stub::version_check_view(
            current,
            None,
            "",
            "update check unavailable (no release feed answered); self-update is not supported",
            std::env::consts::OS,
            std::env::consts::ARCH,
            now,
        ),
    };
    if let Ok(mut cache) = state.version_cache.lock() {
        *cache = Some((now, view.clone()));
    }
    Json(view)
}

#[cfg(test)]
mod tests {
    use super::effective_free_only;

    #[test]
    fn paid_only_lanes_ignore_free_only_mode() {
        for lane in ["workbuddy", "minimax-code", "qoder"] {
            assert!(!effective_free_only(lane, Some(true), true), "{lane}");
            assert!(!effective_free_only(lane, None, true), "{lane}");
        }
        assert!(effective_free_only("kiro", Some(true), false));
        assert!(effective_free_only("kiro", None, true));
        assert!(!effective_free_only("kiro", Some(false), true));
    }
}
