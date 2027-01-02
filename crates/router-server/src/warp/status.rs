//! Warp rich status view (no secrets): egress
//! IP/country/colo/continent/subregion/transport/
//! endpoint/latency, spares, burnt/recent depth,
//! counters, cooldown. Status/quota impl split from
//! `supervisor.rs` (file-size bound); status answers
//! mid-rotation (builds hold no inner lock) and
//! reports `rotating` from the rotation gate.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;

use router_core::config_store::WarpConfig;

use super::Trace;
use super::fresh::{effective_expiry, is_burnt_for, prune_burnt};
use super::regions::{
    colo_continent, colo_country, colo_region, colo_subregion, quota_provider, quota_scope,
    quota_scope_label, quota_window_seconds,
};
use super::register;
use super::supervisor::{Inner, Supervisor, load_persisted, now_unix};

/// Lane-park thresholds: >=8 live burnt units for
/// one model lane + rotation within 120s parks
/// sibling churn (omp caption) instead of redialing.
pub(crate) const LANE_PARK_MIN_BURNT: usize = 8;
pub(crate) const LANE_PARK_RECENT_ROTATION_SECONDS: i64 = 120;

/// Park decision: many burnt + recent rotation parks
/// sibling churn, but never a clean active egress,
/// and retry-after is when the park actually lifts
/// (window remaining or soonest reset, whichever is
/// sooner) — the old soonest-reset value told clients
/// to wait up to an hour for a 120s park.
fn lane_park_retry_after(
    burnt_count: usize,
    soonest_expiry: i64,
    now: i64,
    last_rotation_unix: i64,
    active_clean: bool,
) -> Option<i64> {
    if active_clean || burnt_count < LANE_PARK_MIN_BURNT {
        return None;
    }
    let park_remaining = LANE_PARK_RECENT_ROTATION_SECONDS - (now - last_rotation_unix);
    if park_remaining <= 0 {
        return None;
    }
    Some(park_remaining.min(soonest_expiry - now).clamp(1, 3_600))
}

impl Supervisor {
    /// Per-provider quota window for quota tracker:
    /// Per-IP cooldown (zen UTC-day, kilo hourly),
    /// earliest live burnt expiry = next reset.
    pub async fn quota_window(&self, lane: &str, burnt_minutes: i64) -> serde_json::Value {
        let inner = self.inner.lock().await;
        quota_window_value(&inner.persisted, lane, burnt_minutes, now_unix())
    }

    /// Model-lane park check: many live burnt units
    /// for this lane + a rotation just failed to find
    /// clean egress => repeated sibling requests (omp
    /// subagents on a Kilo model while the main session
    /// runs another provider) churn rotations/burns
    /// every few seconds. Park briefly with the
    /// soonest reset instead of redialing.
    pub async fn lane_parked(&self, lane: &str) -> Option<i64> {
        let inner = self.inner.lock().await;
        let now = now_unix();
        // lane is `kilo:<model>`; keys are
        // `provider:kilo:model:<sanitized-model>:...`
        // (quota_scope lowercases/sanitizes — the raw
        // model id never matched those keys).
        let provider = quota_provider(lane);
        let model = quota_scope(lane)?;
        let prefix = format!("provider:{provider}:model:{model}:");
        let mut count = 0usize;
        let mut soonest = i64::MAX;
        for (key, expiry) in &inner.persisted.burnt {
            let expiry = effective_expiry(&inner.persisted, key, *expiry);
            if key.starts_with(&prefix) && expiry > now {
                count += 1;
                soonest = soonest.min(expiry);
            }
        }
        // A clean active egress (fresh rotation landed
        // after the burns) is never parked: dialing it
        // is the whole point of rotating. Parking it
        // made Kilo stuck-429 while a usable egress sat
        // active.
        let active_clean = inner.lane_generation(lane).is_some_and(|active| {
            !active.trace.ip.is_empty()
                && !is_burnt_for(&inner.persisted, &active.trace.ip, lane, now)
        });
        lane_park_retry_after(
            count,
            soonest,
            now,
            inner.persisted.last_rotation_unix,
            active_clean,
        )
    }

    /// Rich status view (no secrets): config options, live
    /// egress IP/country/colo/transport/endpoint/latency,
    /// spares, counters, burnt count, cooldown.
    pub async fn status(self: &Arc<Self>, config: &WarpConfig) -> serde_json::Value {
        self.status_probe(config, true).await
    }

    /// Read-only, always: status never triggers or
    /// blocks on a generation build (device log:
    /// "warp status ensure-active failed generation
    /// build timed out fail-closed" — a status read
    /// spawned the build it then reported on, and
    /// Settings lagged behind it). Builds start on
    /// request/rotate only; `probe` is accepted for
    /// route compatibility and ignored. The inner
    /// lock wait is bounded too: a wedged holder
    /// answers from persisted state instead of
    /// hanging the dashboard, marked `degraded` with
    /// live `running`/`building` null (unknown).
    pub async fn status_probe(
        self: &Arc<Self>,
        config: &WarpConfig,
        _probe: bool,
    ) -> serde_json::Value {
        let Ok(mut inner) =
            tokio::time::timeout(std::time::Duration::from_millis(500), self.inner.lock()).await
        else {
            // Persisted snapshot only: live running/
            // building are unknown behind the wedged
            // lock, never guessed from `enabled` or the
            // persisted emptiness. Nulls + `degraded`
            // say so; the rest is last persisted state.
            let mut value = Self::persisted_status(&self.data_dir, config);
            value["degraded"] = serde_json::json!(true);
            value["running"] = serde_json::Value::Null;
            value["building"] = serde_json::Value::Null;
            value["lastError"] =
                serde_json::json!("warp status unavailable: supervisor busy, live state unknown");
            value["rotating"] = serde_json::json!(self.rotation.try_lock().is_err());
            return value;
        };
        let mut value = status_value(config, &mut inner, &self.cooldown_path(), &self.warp_dir());
        value["degraded"] = serde_json::json!(false);
        value["building"] = serde_json::json!(
            config.enabled && inner.building_slots.contains(&usize::MAX) && inner.active.is_none()
        );
        // Rotation builds no longer hold the inner
        // lock, so this status answered mid-rotation;
        // say so honestly instead of looking idle.
        value["rotating"] = serde_json::json!(self.rotation.try_lock().is_err());
        value
    }

    /// Status from persisted state only (CLI/doctor when no
    /// supervisor is running in this process).
    #[must_use]
    pub fn persisted_status(data_dir: &Path, config: &WarpConfig) -> serde_json::Value {
        let mut inner = Inner {
            active: None,
            lane_actives: std::collections::HashMap::new(),
            bench_promotions: 0,
            spares: VecDeque::new(),
            persisted: load_persisted(data_dir),
            last_used_unix: 0,
            building_slots: std::collections::HashSet::new(),
            building_started_unix: std::collections::HashMap::new(),
            building_tokens: std::collections::HashMap::new(),
            next_building_token: 0,
            config_fingerprint: String::new(),
            last_error: String::new(),
            next_persist_seq: 0,
        };
        let mut value = status_value(
            config,
            &mut inner,
            &data_dir.join("warp/cooldown.json"),
            &data_dir.join("warp"),
        );
        value["rotating"] = serde_json::json!(false);
        value["degraded"] = serde_json::json!(false);
        value
    }
}

pub(super) fn status_value(
    config: &WarpConfig,
    inner: &mut Inner,
    cooldown_path: &Path,
    warp_dir: &Path,
) -> serde_json::Value {
    let now = now_unix();
    // Legacy prefix/colo/country burnt keys prune on
    // sight: status/queue show quota-unit entries.
    prune_burnt(&mut inner.persisted, now);
    // Status never reports stale/dead bench spares.
    super::bench::prune_stale_spares(inner, now, config.proactive_minutes.max(1) * 60);
    let persisted = &inner.persisted;
    let burnt_live = persisted
        .burnt
        .values()
        .filter(|expiry| **expiry > now)
        .count();
    let existing_slots: Vec<usize> = (0..16)
        .filter(|index| warp_dir.join(format!("pool-{index}.json")).exists())
        .collect();
    let pool_ready = existing_slots.len();
    let bench = super::bench::bench_entries(inner, now);
    let keypool = super::bench::keypool_entries(persisted, &existing_slots, now);
    let (best_colo, best_region_name, best_source, best_score) = best_region_status(inner, now);
    let quota_windows = serde_json::json!({
        "zen": quota_window_value(persisted, "zen", config.burnt_minutes, now),
        "kilo": quota_window_value(persisted, "kilo", config.burnt_minutes, now),
    });
    // Compat fields: earliest live per-provider reset
    // (next UTC midnight for zen/kilo), 0 when idle.
    let quota_reset = ["zen", "kilo"]
        .iter()
        .filter_map(|provider| quota_windows[provider]["nextResetUnix"].as_i64())
        .filter(|reset| *reset > now)
        .min()
        .unwrap_or(0);
    let active = active_value(inner, now);
    serde_json::json!({
        "enabled": config.enabled,
        "running": inner.active.is_some(),
        "options": options_value(config),
        "active": active,
        "bestColo": best_colo,
        "bestRegion": best_region_name,
        "bestRegionSource": best_source,
        "bestRegionScore": best_score,
        "quotaWindows": quota_windows,
        "quotaResetUnix": quota_reset,
        "quotaResetInSeconds": if quota_reset > now { quota_reset - now } else { 0 },
        "endpointProbes": persisted.endpoint_probes,
        "sparesReady": inner.spares.len(),
        // Bench: pre-verified spares best-scored first
        // (scores shown, stored IPs hidden); `spares`
        // kept as the same scored rows for compat.
        "benchReady": bench.len(),
        "bench": bench.clone(),
        "spares": bench,
        // Keypool: pooled registrations by persisted
        // bench stats; autoHops: bounded rotate-until-
        // 200 budget (hops + per-request deadline).
        "keypoolReady": keypool.len(),
        "keypool": keypool,
        "autoHops": {
            "maxHops": config.max_hops,
            "deadlineSeconds": crate::forward::send::WARP_HOP_DEADLINE_SECONDS,
            "laneParkMinBurnt": LANE_PARK_MIN_BURNT,
            "laneParkRecentRotationSeconds": LANE_PARK_RECENT_ROTATION_SECONDS,
            "benchReady": inner.spares.len(),
            "keypoolReady": pool_ready,
        },
        "recentEgressCount": persisted.recent_egresses.len(),
        "burnt": burnt_ledger(persisted, now),
        "cooldownQueue": cooldown_queue(persisted, now),
        "poolReady": pool_ready,
        "lastEgress": {
            "ip": "",
            "country": persisted.last_country,
            "colo": persisted.last_colo,
            "transport": persisted.last_transport,
            "endpoint": persisted.last_endpoint,
            "handshakeMs": persisted.last_handshake_ms,
        },
        "counters": {
            "requests": persisted.requests,
            "rotations": persisted.rotations,
            "reactiveRotations": persisted.reactive_rotations,
            "proactiveRotations": persisted.proactive_rotations,
            "burntEgresses": burnt_live,
        },
        "lastRotationUnix": persisted.last_rotation_unix,
        "lastRotationReason": persisted.last_rotation_reason,
        "providerEgress": provider_egress(persisted, now),
        "quotaInventory": quota_inventory(persisted, now),
        "registrationCooldownUntilUnix": register::cooldown_until(cooldown_path),
        "lastError": inner.last_error,
    })
}

/// Best region judge: combine probed colo, cooldown
/// countdown, and identity source (active/spare/last).
/// Score lower better: cooldown seconds dominate,
/// then non-APAC penalty, then source penalty
/// (probed 0, active 10, spare 20, last 30). Default
/// probe seeding means live/last colo is judged even
/// when endpoint cache is empty (Harry: SIN active
/// showed "none probed").
fn best_region_status(inner: &Inner, _now: i64) -> (String, String, &'static str, i64) {
    let persisted = &inner.persisted;
    let mut judged: Vec<(&str, &'static str)> = persisted
        .endpoint_probes
        .values()
        .map(|colo| (colo.as_str(), "probed"))
        .collect();
    if let Some(active) = &inner.active {
        judged.push((&active.trace.colo, "active"));
    }
    judged.extend(
        inner
            .spares
            .iter()
            .map(|spare| (spare.trace.colo.as_str(), "spare")),
    );
    if !persisted.last_colo.is_empty() {
        judged.push((&persisted.last_colo, "last"));
    }
    let mut best: Option<(i64, &str, &'static str)> = None;
    for (colo, source) in judged {
        if colo.is_empty() {
            continue;
        }
        let cooldown = 0; // quota-unit burnt; colo never cools
        let source_penalty = match source {
            "probed" => 0,
            "active" => 10,
            "spare" => 20,
            _ => 30,
        };
        let region_penalty = if matches!(colo_region(colo), "asia" | "oceania") {
            0
        } else {
            3_600
        };
        let score = cooldown + region_penalty + source_penalty;
        if best.is_none_or(|(best_score, _, _)| score < best_score) {
            best = Some((score, colo, source));
        }
    }
    match best {
        Some((score, colo, source)) => (
            colo.to_string(),
            colo_region(colo).to_string(),
            source,
            score,
        ),
        None => (String::new(), String::new(), "none", 0),
    }
}

/// One provider's per-IP quota window (Zen UTC-day, Kilo hourly):
/// window length, live burnt entries in that
/// provider domain (legacy unscoped counts for
/// both until expiry), earliest expiry = next reset.
pub(super) fn quota_window_value(
    persisted: &super::supervisor::Persisted,
    lane: &str,
    burnt_minutes: i64,
    now: i64,
) -> serde_json::Value {
    let provider = quota_provider(lane);
    let mut burnt_count = 0usize;
    let mut next_reset = 0i64;
    let mut by_model: std::collections::BTreeMap<String, (usize, i64)> =
        std::collections::BTreeMap::new();
    for (key, raw_expiry) in &persisted.burnt {
        let expiry = &effective_expiry(persisted, key, *raw_expiry);
        if *expiry <= now {
            continue;
        }
        let owner = key
            .strip_prefix("provider:")
            .and_then(|rest| rest.split_once(':'))
            .map(|(owner, _)| owner);
        if owner.is_some_and(|owner| owner != provider) {
            continue;
        }
        burnt_count += 1;
        if next_reset == 0 || *expiry < next_reset {
            next_reset = *expiry;
        }
        let model = key
            .split(":model:")
            .nth(1)
            .and_then(|rest| rest.split_once(':'))
            .map_or("", |(model, _)| model)
            .to_string();
        let row = by_model.entry(model).or_insert((0, 0));
        row.0 += 1;
        if row.1 == 0 || *expiry < row.1 {
            row.1 = *expiry;
        }
    }
    let by_model: Vec<serde_json::Value> = by_model
        .into_iter()
        .map(|(model, (count, reset))| {
            serde_json::json!({
                "model": model, "burntCount": count,
                "nextResetUnix": reset,
                "resetInSeconds": if reset > now { reset - now } else { 0 },
            })
        })
        .collect();
    serde_json::json!({
        "provider": provider,
        "scope": quota_scope_label(&provider),
        "windowSeconds": quota_window_seconds(&provider, burnt_minutes),
        "burntCount": burnt_count,
        "byModel": by_model,
        "nextResetUnix": next_reset,
        "resetInSeconds": if next_reset > now { next_reset - now } else { 0 },
    })
}

/// Zero-config cooldown queue: shortest countdown
/// first, scored by remaining seconds (lower better),
/// stored IPs hidden. Reuse order after cooldown.
fn cooldown_queue(persisted: &super::supervisor::Persisted, now: i64) -> Vec<serde_json::Value> {
    burnt_ledger(persisted, now)
        .into_iter()
        .enumerate()
        .map(|(index, mut entry)| {
            entry["rank"] = serde_json::json!(index + 1);
            entry["score"] = entry["expiresInSeconds"].clone();
            entry
        })
        .collect()
}

/// Burnt 429 egress ledger (pi-bansos shape): bounded,
/// soonest expiry first, countdown seconds for UI/CLI.
/// Keys: quota units only (legacy pruned, hidden).
fn burnt_ledger(persisted: &super::supervisor::Persisted, now: i64) -> Vec<serde_json::Value> {
    let mut entries: Vec<(&String, i64)> = persisted
        .burnt
        .iter()
        .map(|(key, expiry)| (key, effective_expiry(persisted, key, *expiry)))
        .filter(|(_, expiry)| *expiry > now)
        .collect();
    entries.sort_by_key(|(_, expiry)| *expiry);
    entries
        .into_iter()
        .take(64)
        .map(|(key, expiry)| {
            let (provider, bare) = match key
                .strip_prefix("provider:")
                .and_then(|rest| rest.split_once(':'))
            {
                Some((provider, bare)) => (provider, bare),
                None => ("", key.as_str()),
            };
            // Model scope (`model:<model>:quota64:…`)
            // was dropped here, so every countdown row
            // looked provider-wide (pi-bansos rows name
            // the model whose quota burnt).
            let (model, bare) = match bare
                .strip_prefix("model:")
                .and_then(|rest| rest.split_once(':'))
            {
                Some((model, bare)) => (model, bare),
                None => ("", bare),
            };
            let (kind, value) = if let Some(colo) = bare.strip_prefix("colo:") {
                ("colo", colo)
            } else if let Some(country) = bare.strip_prefix("country:") {
                ("country", country)
            } else if bare.contains('/') {
                ("prefix", bare)
            } else {
                ("egress", bare)
            };
            // Stored IPs hidden in UI/API ledger:
            // colo/country are safe, egress/prefix masked.
            let shown_value = if matches!(kind, "egress" | "prefix") {
                "hidden"
            } else {
                value
            };
            serde_json::json!({
                "key": format!("{provider}:{model}:{kind}:{shown_value}:{expiry}"),
                "provider": provider,
                "model": model,
                "kind": kind,
                "value": shown_value,
                // Exact upstream reset vs nominal window
                // fallback, and why it cooled: countdown
                // honesty per entry, not a shared label.
                "exact": persisted.burnt_exact.contains(key),
                "reason": persisted.burnt_reason.get(key).map_or(
                    if persisted.burnt_exact.contains(key) { "quota-429" } else { "quota-429-nominal" },
                    String::as_str,
                ),
                "servedRequests": persisted.egress_served.get(key).copied().unwrap_or(0),
                // Parked = exact upstream reset known;
                // cooling = nominal window fallback.
                "state": if persisted.burnt_exact.contains(key) { "parked" } else { "cooling" },
                "resetSource": if persisted.burnt_exact.contains(key) { "upstream" } else { "nominal-window" },
                "burntAtUnix": persisted.burnt_at.get(key).copied().unwrap_or(0),
                "expiresUnix": expiry,
                "expiresInSeconds": expiry - now,
            })
        })
        .collect()
}

/// Per-provider egress state: burnt count, soonest
/// reset, served requests aggregated from scoped keys
/// (IPs never leave the ledger mask).
fn provider_egress(persisted: &super::supervisor::Persisted, now: i64) -> Vec<serde_json::Value> {
    let mut rows: std::collections::BTreeMap<String, (usize, i64, u64)> =
        std::collections::BTreeMap::new();
    for (key, expiry) in &persisted.burnt {
        if *expiry <= now {
            continue;
        }
        let provider = key
            .strip_prefix("provider:")
            .and_then(|rest| rest.split_once(':'))
            .map_or("", |(provider, _)| provider);
        if provider.is_empty() {
            continue;
        }
        let row = rows.entry(provider.to_string()).or_insert((0, 0, 0));
        row.0 += 1;
        if row.1 == 0 || *expiry < row.1 {
            row.1 = *expiry;
        }
    }
    for (key, served) in &persisted.egress_served {
        let provider = key
            .strip_prefix("provider:")
            .and_then(|rest| rest.split_once(':'))
            .map_or("", |(provider, _)| provider);
        if provider.is_empty() {
            continue;
        }
        rows.entry(provider.to_string()).or_insert((0, 0, 0)).2 += served;
    }
    rows.into_iter()
        .map(|(provider, (burnt, next_reset, served))| {
            serde_json::json!({
                "provider": provider,
                "burntCount": burnt,
                "nextResetUnix": next_reset,
                "resetInSeconds": if next_reset > now { next_reset - now } else { 0 },
                "servedRequests": served,
            })
        })
        .collect()
}

/// Quota-unit inventory: every tracked unit with
/// provider/model/served/burn state/reset, masked.
fn quota_inventory(persisted: &super::supervisor::Persisted, now: i64) -> Vec<serde_json::Value> {
    let mut keys: std::collections::BTreeSet<&String> = persisted.egress_served.keys().collect();
    keys.extend(persisted.burnt.keys());
    keys.into_iter()
        .take(256)
        .map(|key| {
            let expiry = persisted
                .burnt
                .get(key)
                .map(|raw| effective_expiry(persisted, key, *raw))
                .filter(|expiry| *expiry > now)
                .unwrap_or(0);
            let provider = key
                .strip_prefix("provider:")
                .and_then(|rest| rest.split_once(':'))
                .map_or("", |(provider, _)| provider);
            let model = key
                .split(":model:")
                .nth(1)
                .and_then(|rest| rest.split_once(':'))
                .map_or("", |(model, _)| model);
            serde_json::json!({
                "key": super::fresh::masked_scoped_key(key),
                "provider": provider, "model": model,
                "servedRequests": persisted.egress_served.get(key).copied().unwrap_or(0),
                "state": if expiry > now {
                    if persisted.burnt_exact.contains(key) { "parked" } else { "cooling" }
                } else { "available" },
                "resetUnix": expiry,
                "resetInSeconds": if expiry > now { expiry - now } else { 0 },
            })
        })
        .collect()
}

fn active_value(inner: &Inner, now: i64) -> Option<serde_json::Value> {
    inner.active.as_ref().map(|generation| {
        serde_json::json!({
            "egressIp": super::fresh::masked_egress_key(&generation.trace.ip),
            "egressKey": super::fresh::masked_egress_key(&generation.trace.ip),
            "country": generation.trace.country,
            "colo": generation.trace.colo,
            "region": region(&generation.trace),
            "coloRegion": colo_region(&generation.trace.colo),
            "coloContinent": colo_continent(&generation.trace.colo),
            "coloSubregion": colo_subregion(&generation.trace.colo),
            "coloCountry": colo_country(&generation.trace.colo),
            "warpOn": generation.trace.warp_on,
            "transport": generation.transport,
            "endpoint": generation.endpoint.to_string(),
            "handshakeMs": generation.handshake_ms,
            "poolIndex": generation.pool_index,
            "sinceUnix": generation.since_unix,
            "ageSeconds": now - generation.since_unix,
            "turns": generation.turns,
            "socksPort": generation.port,
        })
    })
}

fn options_value(config: &WarpConfig) -> serde_json::Value {
    serde_json::json!({
            "proactive": config.proactive(),
            "reactive": config.reactive(),
            "lanes": config.lanes,
            "maxHops": config.max_hops,
            "proactiveTurns": config.proactive_turns,
            "proactiveMinutes": config.proactive_minutes,
            "minRotateSeconds": config.min_rotate_seconds,
            "spareCount": config.spare_count,
            "poolSize": config.pool_size,
            "sampleAttempts": config.sample_attempts,
            "sampleEgress": config.sample_egress(),
            "burntLedger": config.burnt_ledger(),
            "burntMinutes": config.burnt_minutes,
            "registrationCooldownMinutes": config.registration_cooldown_minutes,
            "transport": config.transport,
            "endpoint": config.endpoint,
            "idleMinutes": config.idle_minutes,
            "maxConcurrent": config.max_concurrent,
            "forceRegistration": config.force_registration,
    })
}

fn region(trace: &Trace) -> String {
    match (trace.country.is_empty(), trace.colo.is_empty()) {
        (false, false) => format!("{} ({})", trace.country, trace.colo),
        (false, true) => trace.country.clone(),
        (true, false) => trace.colo.clone(),
        (true, true) => String::new(),
    }
}

/// One-line human status for CLI/doctor.
#[must_use]
pub fn status_line(status: &serde_json::Value) -> String {
    let active = &status["active"];
    let (ip, region, transport) = if active.is_object() {
        (
            active["egressIp"].as_str().unwrap_or(""),
            active["region"].as_str().unwrap_or(""),
            active["transport"].as_str().unwrap_or(""),
        )
    } else {
        (
            status["lastEgress"]["ip"].as_str().unwrap_or(""),
            status["lastEgress"]["country"].as_str().unwrap_or(""),
            status["lastEgress"]["transport"].as_str().unwrap_or(""),
        )
    };
    let mut line = format!(
        "warp:     {} running={} egress={} region={} transport={} bench={} keypool={} autoHops={}/180s rotations={} burnt={}",
        if status["enabled"].as_bool() == Some(true) {
            "enabled"
        } else {
            "off"
        },
        // Degraded (lock-timeout) snapshots carry
        // running=null: print unknown, never a guess.
        match status["running"].as_bool() {
            Some(true) => "true",
            Some(false) => "false",
            None => "unknown",
        },
        if ip.is_empty() { "-" } else { ip },
        if region.is_empty() { "-" } else { region },
        if transport.is_empty() { "-" } else { transport },
        status["benchReady"],
        status["keypoolReady"],
        status["autoHops"]["maxHops"],
        status["counters"]["rotations"],
        status["counters"]["burntEgresses"],
    );
    if let Some(entries) = status["burnt"].as_array() {
        for entry in entries.iter().take(16) {
            use std::fmt::Write as _;
            let _ = write!(
                line,
                "\nwarp burnt: {} {} {} {} expires in {}s ({}{})",
                entry["provider"].as_str().unwrap_or(""),
                entry["model"].as_str().unwrap_or(""),
                entry["kind"].as_str().unwrap_or("egress"),
                entry["value"].as_str().unwrap_or(""),
                entry["expiresInSeconds"],
                entry["reason"].as_str().unwrap_or("quota-429"),
                if entry["exact"].as_bool() == Some(true) {
                    ", exact reset"
                } else {
                    ", nominal window"
                },
            );
        }
    }
    line
}

#[cfg(test)]
mod tests;
