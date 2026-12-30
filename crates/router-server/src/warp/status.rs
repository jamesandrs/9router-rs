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
use super::fresh::{effective_expiry, prune_burnt};
use super::regions::{
    colo_continent, colo_country, colo_region, colo_subregion, country_matches, country_reason,
    next_country, quota_provider, quota_window_seconds, region_matches, region_reason,
};
use super::register;
use super::supervisor::{Inner, Supervisor, load_persisted, now_unix};

impl Supervisor {
    /// Per-provider quota window for quota tracker:
    /// rolling 5h per-IP cooldown (zen/kilo separate),
    /// earliest live burnt expiry = next reset.
    pub async fn quota_window(&self, lane: &str, burnt_minutes: i64) -> serde_json::Value {
        let inner = self.inner.lock().await;
        quota_window_value(&inner.persisted, lane, burnt_minutes, now_unix())
    }

    /// Rich status view (no secrets): config options, live
    /// egress IP/country/colo/transport/endpoint/latency,
    /// spares, counters, burnt count, cooldown.
    pub async fn status(self: &Arc<Self>, config: &WarpConfig) -> serde_json::Value {
        // Enabled warp must be running in THIS process:
        // a CLI enable builds its generation in the CLI
        // process, which dies on exit, so the server
        // supervisor builds its own on first status/
        // request instead of reporting running=false
        // with a usable pool on disk (device probe
        // PASS11 FAIL5). Build failure stays honest:
        // running=false + lastError, never fake success.
        // Non-blocking (Harry device 2026-12-29): status
        // must never wait on a tunnel dial — a reset
        // endpoint (quinn sendmsg EIO) left Settings stuck
        // on "checking warp status" with no settings UI.
        // Kick ensure-active in the background (single
        // flight via building_slots) and answer from
        // cached/persisted state immediately; the panel
        // polls and shows building/lastError honestly.
        let building = {
            let inner = self.inner.lock().await;
            config.enabled && inner.active.is_none() && !inner.building_slots.contains(&usize::MAX)
        };
        if building {
            let supervisor = Arc::clone(self);
            let config = config.clone();
            tokio::spawn(async move {
                if let Err(error) = supervisor.ensure_active_counted(&config, false, "").await {
                    tracing::warn!(%error, "warp status ensure-active failed");
                }
            });
        }
        let mut inner = self.inner.lock().await;
        let mut value = status_value(config, &mut inner, &self.cooldown_path(), &self.warp_dir());
        value["building"] = serde_json::json!(
            config.enabled
                && (building || inner.building_slots.contains(&usize::MAX))
                && inner.active.is_none()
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
            spares: VecDeque::new(),
            persisted: load_persisted(data_dir),
            last_used_unix: 0,
            building_slots: std::collections::HashSet::new(),
            config_fingerprint: String::new(),
            last_error: String::new(),
        };
        let mut value = status_value(
            config,
            &mut inner,
            &data_dir.join("warp/cooldown.json"),
            &data_dir.join("warp"),
        );
        value["rotating"] = serde_json::json!(false);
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
    // sight: status/queue show exact-IP entries only.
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
    let current_country = if config.countries.is_empty() {
        String::new()
    } else {
        config.countries[persisted.country_index % config.countries.len()].clone()
    };
    let (best_colo, best_region_name, best_source, best_score) = best_region_status(inner, now);
    let quota_windows = serde_json::json!({
        "zen": quota_window_value(persisted, "zen", config.burnt_minutes, now),
        "kilo": quota_window_value(persisted, "kilo", config.burnt_minutes, now),
    });
    // Compat fields: earliest live per-provider reset,
    // 0 when nothing is cooling down. Never UTC
    // midnight (Harry: 17.5h reset was wrong; the
    // window is rolling 5h per IP per provider).
    let quota_reset = ["zen", "kilo"]
        .iter()
        .filter_map(|provider| quota_windows[provider]["nextResetUnix"].as_i64())
        .filter(|reset| *reset > now)
        .min()
        .unwrap_or(0);
    let next = next_country(&config.countries, &current_country, |_| false);
    let active = active_value(config, inner, &current_country, &next, now);
    serde_json::json!({
        "enabled": config.enabled,
        "running": inner.active.is_some(),
        "options": options_value(config),
        "active": active,
        "currentCountry": current_country,
        "nextCountry": next,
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
            "deadlineSeconds": 75,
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
        let cooldown = 0; // exact-IP burnt only; colo never cools
        let source_penalty = match source {
            "probed" => 0,
            "active" => 10,
            "spare" => 20,
            _ => 30,
        };
        let region_penalty = if super::regions::region_matches("apac", colo) {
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

/// One provider's rolling per-IP quota window:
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
    }
    serde_json::json!({
        "provider": provider,
        "scope": "per-ip",
        "windowSeconds": quota_window_seconds(&provider, burnt_minutes),
        "burntCount": burnt_count,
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
/// Keys: exact egress IPs only (legacy pruned).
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
                "key": format!("{provider}:{kind}:{shown_value}:{expiry}"),
                "provider": provider,
                "kind": kind,
                "value": shown_value,
                "burntAtUnix": persisted.burnt_at.get(key).copied().unwrap_or(0),
                "expiresUnix": expiry,
                "expiresInSeconds": expiry - now,
            })
        })
        .collect()
}

fn active_value(
    config: &WarpConfig,
    inner: &Inner,
    current_country: &str,
    next: &str,
    now: i64,
) -> Option<serde_json::Value> {
    inner.active.as_ref().map(|generation| {
        serde_json::json!({
            "egressIp": generation.trace.ip,
            "country": generation.trace.country,
            "colo": generation.trace.colo,
            "region": region(&generation.trace),
            "coloRegion": colo_region(&generation.trace.colo),
            "coloContinent": colo_continent(&generation.trace.colo),
            "coloSubregion": colo_subregion(&generation.trace.colo),
            "coloCountry": colo_country(&generation.trace.colo),
            "preferredRegion": config.region,
            "preferredCountry": current_country,
            "nextCountry": next,
            "countryMatch": country_matches(
                current_country,
                &generation.trace.country,
                &generation.trace.colo,
            ),
            "countryReason": country_reason(
                current_country,
                &generation.trace.country,
                &generation.trace.colo,
                false,
            ),
            "regionMatch": region_matches(&config.region, &generation.trace.colo),
            "regionReason": region_reason(&config.region, &generation.trace.colo),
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
            "region": config.region,
            "regionStrict": config.region_strict,
            "countries": config.countries,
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
        "warp:     {} running={} egress={} region={} transport={} bench={} keypool={} autoHops={}/75s rotations={} burnt={}",
        if status["enabled"].as_bool() == Some(true) {
            "enabled"
        } else {
            "off"
        },
        status["running"].as_bool() == Some(true),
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
                "\nwarp burnt: {} {} {} expires in {}s",
                entry["provider"].as_str().unwrap_or(""),
                entry["kind"].as_str().unwrap_or("egress"),
                entry["value"].as_str().unwrap_or(""),
                entry["expiresInSeconds"],
            );
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::super::fresh::is_burnt_for;
    use super::super::regions::{
        attempted_country, best_region, colo_continent, colo_country, colo_region,
        country_advances, country_matches, country_reason, next_country, quota_reset_unix,
        region_matches, region_reason,
    };
    use super::super::supervisor::Inner;
    use super::super::supervisor::{Persisted, Supervisor};
    use super::{burnt_ledger, quota_window_value, status_line, status_value};
    use router_core::config_store::normalize_warp;

    #[test]
    fn status_shape_no_secrets() {
        let config = normalize_warp(None);
        let status =
            Supervisor::persisted_status(std::path::Path::new("/nonexistent-warp-test"), &config);
        assert_eq!(status["enabled"], false);
        assert_eq!(status["options"]["maxHops"], 15);
        assert_eq!(status["options"]["transport"], "auto");
        assert_eq!(status["options"]["countries"], serde_json::json!([]));
        assert_eq!(status["currentCountry"], "");
        assert_eq!(status["quotaWindows"]["zen"]["windowSeconds"], 18_000);
        assert_eq!(status["quotaWindows"]["kilo"]["windowSeconds"], 18_000);
        assert_eq!(status["quotaWindows"]["zen"]["scope"], "per-ip");
        assert_eq!(status["quotaResetUnix"], 0);
        assert_eq!(status["bestRegionSource"], "none");
        assert_eq!(status["benchReady"], 0);
        assert_eq!(status["keypoolReady"], 0);
        assert_eq!(status["autoHops"]["maxHops"], 15);
        assert_eq!(status["autoHops"]["deadlineSeconds"], 75);
        assert_eq!(status["nextCountry"], "");
        let line = status_line(&status);
        assert!(line.contains("warp:"), "{line}");
        let text = status.to_string();
        assert!(!text.contains("token"), "{text}");
        assert!(!text.contains("private"), "{text}");
    }

    #[test]
    fn region_classification() {
        assert_eq!(colo_region("SIN"), "asia");
        assert_eq!(colo_region("SYD"), "oceania");
        assert_eq!(colo_region("FRA"), "europe");
        assert_eq!(colo_region("IAD"), "north-america");
        assert_eq!(colo_region("GRU"), "south-america");
        assert!(region_matches("apac", "SIN"));
        assert!(region_matches("apac", "SYD"));
        assert!(!region_matches("apac", "IAD"));
        assert!(region_matches("any", "IAD"));
        assert!(!region_matches("europe", "SIN"));
        assert!(region_matches("america", "GRU"));
        assert!(region_matches("america", "IAD"));
        assert!(region_matches("auto", "SIN"));
        assert!(!region_matches("auto", "IAD"));
        assert!(region_reason("south-america", "IAD").contains("Americas fallback"));
        assert!(region_matches("southeast-asia", "SIN"));
        assert!(region_matches("east-asia", "NRT"));
        assert!(region_matches("western-europe", "LHR"));
        assert!(region_matches("caribbean", "SJU"));
        assert_eq!(colo_country("SIN"), "SG");
        assert_eq!(colo_country("CGK"), "ID");
        assert_eq!(colo_country("KUL"), "MY");
        assert_eq!(colo_country("XXX"), "");
        // Trace country only: SIN colo egress tracing
        // ID does not match an SG target via colo.
        assert!(country_matches("ID", "ID", "SIN"));
        assert!(!country_matches("SG", "ID", "SIN"));
        assert!(country_matches("SG", "SG", "SIN"));
        assert!(!country_matches("MY", "ID", "SIN"));
        assert!(country_matches("", "ID", "SIN"));
        let loop3 = vec!["ID".to_string(), "SG".to_string(), "MY".to_string()];
        assert_eq!(next_country(&loop3, "ID", |_| false), "SG");
        assert_eq!(next_country(&loop3, "MY", |_| false), "ID");
        // Burnt country skipped; all burnt still loops.
        assert_eq!(next_country(&loop3, "ID", |c| c == "SG"), "MY");
        assert_eq!(next_country(&loop3, "ID", |_| true), "SG");
        // Reactive burn marks the attempted loop
        // country, not the always-ID SIN trace country.
        assert_eq!(attempted_country(&loop3, 1, "", "ID"), "SG");
        assert_eq!(attempted_country(&loop3, 2, "", "ID"), "MY");
        assert_eq!(attempted_country(&loop3, 0, "MY", "ID"), "MY");
        assert_eq!(attempted_country(&[], 0, "", "ID"), "ID");
        assert!(country_advances("manual"));
        assert!(country_advances("proactive"));
        assert!(country_advances("reactive"));
        assert!(!country_advances("connect-retry"));
        assert!(country_reason("SG", "ID", "SIN", true).contains("SG unmet"));
        assert!(country_reason("SG", "ID", "SIN", true).contains("quota-burnt"));
        assert!(country_reason("ID", "ID", "SIN", false).contains("ID matched"));
        assert_eq!(quota_reset_unix(0), 86_400);
        assert_eq!(quota_reset_unix(86_399), 86_400);
        // Best region: probed non-burnt APAC beats SIN burnt.
        assert_eq!(
            best_region(["SIN", "KUL", "IAD"], |c| c == "SIN"),
            ("KUL".to_string(), "asia".to_string())
        );
        assert_eq!(best_region(["SIN"], |_| true).0, "");
        assert_eq!(colo_continent("SIN"), "apac");
        assert_eq!(colo_continent("GRU"), "america");
    }

    #[test]
    fn partial_pool_setup_usable_under_cooldown() {
        // Device regression: registration 429 at pool
        // 6/8 + persisted cooldown bricked enable/rotate
        // all-or-nothing. Partial pool >= min viable must
        // set up from registered slots, no API call.
        let dir =
            std::env::temp_dir().join(format!("warp-partial-pool-test-{}", std::process::id()));
        let warp = dir.join("warp");
        std::fs::create_dir_all(&warp).unwrap();
        for index in 0..6 {
            std::fs::write(warp.join(format!("pool-{index}.json")), b"{}").unwrap();
        }
        std::fs::write(warp.join("cooldown.json"), br#"{"untilUnix":9999999999}"#).unwrap();
        let config = normalize_warp(None);
        assert_eq!(config.pool_size, 8);
        let supervisor = Supervisor::new(&dir);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ready = runtime.block_on(supervisor.setup(&config)).unwrap();
        assert_eq!(ready, 6);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn burnt_ledger_expiry() {
        let mut persisted = Persisted::default();
        persisted.burnt.insert("104.28.1.1".to_string(), 2_000);
        assert!(is_burnt_for(&persisted, "104.28.1.1", "", 1_999));
        assert!(!is_burnt_for(&persisted, "104.28.1.1", "", 2_000));
        // Ledger view: kind/value/countdown, expired dropped.
        persisted.burnt.insert("colo:SIN".to_string(), 3_000);
        persisted.burnt_at.insert("colo:SIN".to_string(), 1_500);
        let ledger = burnt_ledger(&persisted, 1_999);
        assert_eq!(ledger.len(), 2);
        assert_eq!(ledger[0]["kind"], "egress");
        assert_eq!(ledger[0]["expiresInSeconds"], 1);
        assert_eq!(ledger[1]["kind"], "colo");
        assert_eq!(ledger[1]["value"], "SIN");
        assert_eq!(ledger[1]["burntAtUnix"], 1_500);
        assert!(!is_burnt_for(&persisted, "", "", 1_000));
    }

    #[test]
    fn config_fingerprint_tracks_generation_shape() {
        use super::super::fresh::config_fingerprint;
        let base = normalize_warp(None);
        assert_eq!(config_fingerprint(&base), config_fingerprint(&base.clone()));
        let mut h3 = base.clone();
        h3.transport = "h3".to_string();
        assert_ne!(config_fingerprint(&base), config_fingerprint(&h3));
        let mut apac = base.clone();
        apac.region = "apac".to_string();
        assert_ne!(config_fingerprint(&base), config_fingerprint(&apac));
        // Reactive/proactive toggles do not rebuild egress.
        let mut toggled = base.clone();
        toggled.rotation.reactive = false;
        assert_eq!(config_fingerprint(&base), config_fingerprint(&toggled));
    }

    #[test]
    fn status_disabled_does_not_build() {
        let dir = std::env::temp_dir().join(format!("warp-status-off-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = normalize_warp(None);
        assert!(!config.enabled);
        let supervisor = Supervisor::new(&dir);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let status = runtime.block_on(supervisor.status(&config));
        assert_eq!(status["running"], false);
        assert_eq!(status["lastError"], "");
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn provider_quota_windows_and_best_region_default() {
        let config = normalize_warp(None);
        let mut persisted = Persisted {
            last_colo: "SIN".to_string(),
            ..Persisted::default()
        };
        persisted
            .burnt
            .insert("provider:zen:104.28.1.1".to_string(), 20_000);
        persisted
            .burnt
            .insert("provider:zen:colo:SIN".to_string(), 21_000);
        // Zen burn does not block Kilo on same egress.
        assert!(is_burnt_for(&persisted, "104.28.1.1", "zen", 10_000));
        assert!(!is_burnt_for(&persisted, "104.28.1.1", "kilo", 10_000));
        let zen = quota_window_value(&persisted, "opencode", 60, 10_000);
        assert_eq!(zen["windowSeconds"], 18_000);
        assert_eq!(zen["burntCount"], 2);
        assert_eq!(zen["nextResetUnix"], 20_000);
        assert_eq!(zen["resetInSeconds"], 10_000);
        let kilo = quota_window_value(&persisted, "kilocode", 60, 10_000);
        assert_eq!(kilo["burntCount"], 0);
        assert_eq!(kilo["nextResetUnix"], 0);
        // No endpoint probes: last sampled colo is the
        // default best region, not "none probed".
        let mut inner = Inner {
            active: None,
            spares: std::collections::VecDeque::new(),
            persisted,
            last_used_unix: 0,
            building_slots: std::collections::HashSet::new(),
            config_fingerprint: String::new(),
            last_error: String::new(),
        };
        let status = status_value(
            &config,
            &mut inner,
            std::path::Path::new("/nonexistent-warp-test/cooldown.json"),
            std::path::Path::new("/nonexistent-warp-test"),
        );
        assert_eq!(status["bestColo"], "SIN");
        assert_eq!(status["bestRegion"], "asia");
        assert_eq!(status["bestRegionSource"], "last");
        assert_eq!(status["bestRegionScore"], 30);
        assert_eq!(status["quotaWindows"]["zen"]["windowSeconds"], 18_000);
    }
}
