//! Warp rich status view (no secrets): egress
//! IP/country/colo/continent/subregion/transport/
//! endpoint/latency, spares, burnt/recent depth,
//! counters, cooldown.

use std::path::Path;

use router_core::config_store::WarpConfig;

use super::Trace;
use super::regions::{
    best_region, colo_continent, colo_country, colo_region, colo_subregion, country_matches,
    country_reason, next_country, quota_reset_unix, region_matches, region_reason,
};
use super::register;
use super::supervisor::{Inner, now_unix};

pub(super) fn status_value(
    config: &WarpConfig,
    inner: &Inner,
    cooldown_path: &Path,
    warp_dir: &Path,
) -> serde_json::Value {
    let persisted = &inner.persisted;
    let now = now_unix();
    let burnt_live = persisted
        .burnt
        .values()
        .filter(|expiry| **expiry > now)
        .count();
    let pool_ready = (0..16)
        .filter(|index| warp_dir.join(format!("pool-{index}.json")).exists())
        .count();
    let current_country = if config.countries.is_empty() {
        String::new()
    } else {
        config.countries[persisted.country_index % config.countries.len()].clone()
    };
    let (best_colo, best_region_name) = best_region(
        persisted.endpoint_probes.values().map(String::as_str),
        |colo| {
            persisted
                .burnt
                .get(&format!("colo:{colo}"))
                .is_some_and(|expiry| *expiry > now)
        },
    );
    let quota_reset = quota_reset_unix(now);
    let next = next_country(&config.countries, &current_country, |code| {
        persisted
            .burnt
            .get(&format!("country:{code}"))
            .is_some_and(|expiry| *expiry > now)
    });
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
        "quotaResetUnix": quota_reset,
        "quotaResetInSeconds": quota_reset - now,
        "endpointProbes": persisted.endpoint_probes,
        "sparesReady": inner.spares.len(),
        "spares": inner.spares.iter().map(|spare| serde_json::json!({
            "egressIp": spare.trace.ip,
            "colo": spare.trace.colo,
            "coloRegion": colo_region(&spare.trace.colo),
            "transport": spare.transport,
            "endpoint": spare.endpoint.to_string(),
            "poolIndex": spare.pool_index,
            "ageSeconds": now - spare.since_unix,
        })).collect::<Vec<_>>(),
        "recentEgresses": persisted.recent_egresses,
        "burnt": burnt_ledger(persisted, now),
        "poolReady": pool_ready,
        "lastEgress": {
            "ip": persisted.last_egress,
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

/// Burnt 429 egress ledger (pi-bansos shape): bounded,
/// soonest expiry first, countdown seconds for UI/CLI.
/// Keys: egress ip, prefix, colo:X, country:X.
fn burnt_ledger(persisted: &super::supervisor::Persisted, now: i64) -> Vec<serde_json::Value> {
    let mut entries: Vec<(&String, &i64)> = persisted
        .burnt
        .iter()
        .filter(|(_, expiry)| **expiry > now)
        .collect();
    entries.sort_by_key(|(_, expiry)| **expiry);
    entries
        .into_iter()
        .take(64)
        .map(|(key, expiry)| {
            let (kind, value) = if let Some(colo) = key.strip_prefix("colo:") {
                ("colo", colo)
            } else if let Some(country) = key.strip_prefix("country:") {
                ("country", country)
            } else if key.contains('/') {
                ("prefix", key.as_str())
            } else {
                ("egress", key.as_str())
            };
            serde_json::json!({
                "key": key,
                "kind": kind,
                "value": value,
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
    let persisted = &inner.persisted;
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
                persisted
                    .burnt
                    .get(&format!("colo:{}", generation.trace.colo))
                    .is_some_and(|expiry| *expiry > now),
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
        "warp:     {} running={} egress={} region={} transport={} spares={} pool={} rotations={} burnt={}",
        if status["enabled"].as_bool() == Some(true) {
            "enabled"
        } else {
            "off"
        },
        status["running"].as_bool() == Some(true),
        if ip.is_empty() { "-" } else { ip },
        if region.is_empty() { "-" } else { region },
        if transport.is_empty() { "-" } else { transport },
        status["sparesReady"],
        status["poolReady"],
        status["counters"]["rotations"],
        status["counters"]["burntEgresses"],
    );
    if let Some(entries) = status["burnt"].as_array() {
        for entry in entries.iter().take(16) {
            use std::fmt::Write as _;
            let _ = write!(
                line,
                "\nwarp burnt: {} {} expires in {}s",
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
    use super::super::regions::{
        attempted_country, best_region, colo_continent, colo_country, colo_region,
        country_advances, country_matches, country_reason, next_country, quota_reset_unix,
        region_matches, region_reason,
    };
    use super::super::supervisor::{Persisted, Supervisor, is_burnt};
    use super::{burnt_ledger, status_line};
    use router_core::config_store::normalize_warp;

    #[test]
    fn status_shape_no_secrets() {
        let config = normalize_warp(None);
        let status =
            Supervisor::persisted_status(std::path::Path::new("/nonexistent-warp-test"), &config);
        assert_eq!(status["enabled"], false);
        assert_eq!(status["options"]["maxHops"], 3);
        assert_eq!(status["options"]["transport"], "auto");
        assert_eq!(status["options"]["countries"], serde_json::json!([]));
        assert_eq!(status["currentCountry"], "");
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
        assert!(is_burnt(&persisted, "104.28.1.1", 1_999));
        assert!(!is_burnt(&persisted, "104.28.1.1", 2_000));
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
        assert!(!is_burnt(&persisted, "", 1_000));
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
}
