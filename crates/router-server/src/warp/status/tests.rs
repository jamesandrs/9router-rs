use super::super::fresh::is_burnt_for;
use super::super::regions::{
    colo_continent, colo_country, colo_region, quota_reset_unix, region_matches,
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
    assert_eq!(status["options"]["maxHops"], 60);
    assert_eq!(status["options"]["transport"], "auto");
    assert!(status["options"].get("countries").is_none());
    assert!(status.get("currentCountry").is_none());
    assert_eq!(status["quotaWindows"]["zen"]["windowSeconds"], 86_400);
    assert_eq!(status["quotaWindows"]["kilo"]["windowSeconds"], 3_600);
    assert_eq!(status["quotaWindows"]["kilo"]["scope"], "per-ip-hour");
    assert_eq!(status["quotaWindows"]["zen"]["scope"], "per-ip-utc-day");
    assert_eq!(status["quotaResetUnix"], 0);
    assert_eq!(status["bestRegionSource"], "none");
    assert_eq!(status["benchReady"], 0);
    assert_eq!(status["keypoolReady"], 0);
    assert_eq!(status["autoHops"]["maxHops"], 60);
    assert_eq!(status["autoHops"]["deadlineSeconds"], 180);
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
    assert_eq!(colo_country("SIN"), "SG");
    assert_eq!(colo_country("CGK"), "ID");
    assert_eq!(colo_country("KUL"), "MY");
    assert_eq!(colo_country("XXX"), "");
    assert_eq!(quota_reset_unix(0), 86_400);
    assert_eq!(quota_reset_unix(86_399), 86_400);
    assert_eq!(colo_continent("SIN"), "apac");
    assert_eq!(colo_continent("GRU"), "america");
}

#[test]
fn partial_pool_setup_usable_under_cooldown() {
    // Device regression: registration 429 at pool
    // 6/8 + persisted cooldown bricked enable/rotate
    // all-or-nothing. Partial pool >= min viable must
    // set up from registered slots, no API call.
    let dir = std::env::temp_dir().join(format!("warp-partial-pool-test-{}", std::process::id()));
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
    // Model/exact/reason/served per countdown row.
    let key = "provider:zen:model:big-pickle:quota64:2001:db8::/64";
    persisted.burnt.insert(key.to_string(), 4_000);
    persisted.burnt_exact.insert(key.to_string());
    persisted
        .burnt_reason
        .insert(key.to_string(), "quota-429".to_string());
    persisted.egress_served.insert(key.to_string(), 42);
    let ledger = burnt_ledger(&persisted, 1_999);
    let row = ledger
        .iter()
        .find(|row| row["model"] == "big-pickle")
        .expect("model row");
    assert_eq!(row["provider"], "zen");
    assert_eq!(row["exact"], true);
    assert_eq!(row["reason"], "quota-429");
    assert_eq!(row["servedRequests"], 42);
    assert_eq!(row["value"], "hidden");
    let egress = super::provider_egress(&persisted, 1_999);
    assert!(
        egress
            .iter()
            .any(|row| row["provider"] == "zen" && row["servedRequests"] == 42)
    );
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
    assert_eq!(zen["windowSeconds"], 86_400);
    assert_eq!(zen["burntCount"], 2);
    assert_eq!(zen["nextResetUnix"], 20_000);
    assert_eq!(zen["resetInSeconds"], 10_000);
    let kilo = quota_window_value(&persisted, "kilocode", 60, 10_000);
    assert_eq!(kilo["windowSeconds"], 3_600);
    assert_eq!(kilo["scope"], "per-ip-hour");
    assert_eq!(kilo["burntCount"], 0);
    assert_eq!(kilo["nextResetUnix"], 0);
    // No endpoint probes: last sampled colo is the
    // default best region, not "none probed".
    let mut inner = Inner {
        active: None,
        lane_actives: std::collections::HashMap::new(),
        bench_promotions: 0,
        spares: std::collections::VecDeque::new(),
        persisted,
        last_used_unix: 0,
        building_slots: std::collections::HashSet::new(),
        building_started_unix: std::collections::HashMap::new(),
        building_tokens: std::collections::HashMap::new(),
        next_building_token: 0,
        config_fingerprint: String::new(),
        last_error: String::new(),
        next_persist_seq: 0,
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
    assert_eq!(status["quotaWindows"]["zen"]["windowSeconds"], 86_400);
}

#[test]
fn lane_park_never_blocks_clean_active_or_overstates_retry() {
    use super::lane_park_retry_after;
    let now = 1_798_480_000;
    // Clean active egress after rotations: never parked,
    // however deep the burnt pool (Kilo stuck-429).
    assert_eq!(lane_park_retry_after(30, now + 3_600, now, now, true), None);
    // Burnt active + deep pool + recent rotation: park,
    // retry-after = park window remaining, not the
    // hour-long soonest reset.
    assert_eq!(
        lane_park_retry_after(30, now + 3_600, now, now - 30, false),
        Some(90)
    );
    // Soonest reset sooner than park lift wins.
    assert_eq!(
        lane_park_retry_after(30, now + 45, now, now, false),
        Some(45)
    );
    // Park window elapsed / shallow pool: dial again.
    assert_eq!(
        lane_park_retry_after(30, now + 3_600, now, now - 121, false),
        None
    );
    assert_eq!(lane_park_retry_after(7, now + 3_600, now, now, false), None);
}
