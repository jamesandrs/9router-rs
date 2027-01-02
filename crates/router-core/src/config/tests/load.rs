//! Load/normalize/atomic-write/precedence tests.
//! Split from `config_store.rs` (slice C); moves only.

use super::super::json::{Json, parse_json};
use super::super::load::{load_config_warnings, load_file, load_from_bytes};
use super::super::precedence::{effective_bind, effective_port, start_args};
use super::super::save::{config_file, write_atomic_0600, write_json_atomic};

#[test]
fn load_missing_and_invalid() {
    let (config, invalid) = load_from_bytes(None);
    assert!(!invalid);
    assert_eq!(config.port, 20128);
    assert!(config.raw.is_none());
    let (config, invalid) = load_from_bytes(Some(b"not json"));
    assert!(invalid);
    assert!(config.raw.is_none());
    let (config, invalid) = load_from_bytes(Some(br#"{"port":"x","unknown":1}"#));
    assert!(invalid);
    assert!(config.raw.is_some());
    assert!(config.file_sets("PORT"));
}

#[test]
fn no_legacy_import_and_unknown_plugins_dropped() {
    // U1 decoupling: a legacy config in HOME is never
    // read; loading an absent data-dir config creates
    // nothing (no config, marker or backup) and yields
    // own defaults with every plugin off.
    let base = std::env::temp_dir().join(format!(
        "9router-u1-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let home = base.join("home");
    let data = base.join("data");
    std::fs::create_dir_all(home.join(".bansos")).expect("mkdir home");
    std::fs::create_dir_all(&data).expect("mkdir data");
    std::fs::write(
        home.join(".bansos/config.json"),
        br#"{"port":17070,"plugins":{"rtk":{"enabled":true,"level":"full"}}}"#,
    )
    .expect("write legacy");
    let (stored, invalid) = load_file(&config_file(&data));
    assert!(!invalid);
    assert_eq!(stored.port, 20128);
    assert!(!stored.plugins.rtk.enabled);
    let entries: Vec<String> = std::fs::read_dir(&data)
        .expect("read data")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(entries.is_empty(), "nothing created: {entries:?}");
    let _ = std::fs::remove_dir_all(&base);

    // Unknown plugin entries in an existing config are
    // tolerated and dropped from the typed view; known
    // explicit state survives.
    let (stored, invalid) = load_from_bytes(Some(
        br#"{"plugins":{"rtk":{"enabled":true,"level":"full"},
        "serena":{"enabled":true,"level":"full"},
        "antislop":{"enabled":true,"level":"full"}},
        "serenaEnabled":true,"antislopEnabled":true}"#,
    ));
    assert!(!invalid);
    assert!(stored.plugins.rtk.enabled);
    assert!(!stored.plugins.caveman.enabled);
    assert!(!stored.plugins.ponytail.enabled);
    assert!(!stored.plugins.adhd.enabled);
    assert!(!stored.plugins.mr_clean.enabled);
}

#[test]
fn existing_config_loads_unchanged() {
    // Already-written data-dir config (explicit values
    // from an earlier import era) loads as-is.
    let (stored, invalid) = load_from_bytes(Some(
        br#"{"port":17070,"bind":"127.0.0.1",
        "retry":{"maxRetries":2,"maxTimeoutSeconds":15},
        "combos":[{"name":"fast","models":["big-pickle","kilo-auto/free"]}]}"#,
    ));
    assert!(!invalid);
    assert_eq!(stored.port, 17070);
    assert_eq!(stored.combos.len(), 1);
    assert_eq!(stored.combos[0].name, "fast");
}

#[test]
fn load_normalizes() {
    let (config, invalid) = load_from_bytes(Some(
        br#"{"port":20128,"retry":{"maxRetries":99},"combos":[{"name":"fast","models":["a","a"," b "]}],
             "plugins":{"rtk":{"enabled":true,"level":"lite"}},"security":{"mode":"strict"},
             "kiloApiKey":" k ","kiloModels":[" m "]}"#,
    ));
    assert!(!invalid);
    assert_eq!(config.port, 20128);
    assert_eq!(config.retry.max_retries, 10);
    assert_eq!(config.combos[0].models, ["a", "b"]);
    assert!(config.plugins.rtk.enabled);
    // RTK level deprecated (R6): stored `lite` heals.
    assert_eq!(config.plugins.rtk.level, "full");
    assert!(config.security.strict());
    assert_eq!(config.kilo_api_key, "k");
    assert_eq!(config.kilo_models, ["m"]);
    // Flat legacy intensity likewise heals, toggle kept.
    let (config, invalid) =
        load_from_bytes(Some(br#"{"rtkEnabled":true,"rtkIntensity":"aggressive"}"#));
    assert!(!invalid);
    assert!(config.plugins.rtk.enabled);
    assert_eq!(config.plugins.rtk.level, "full");
}

#[test]
fn state_cores() {
    assert_eq!(effective_port(Some(br#"{"port":"1234"}"#), None), 1234.0);
    assert_eq!(
        effective_port(Some(br#"{"port":1}"#), Some(br#"{"port":2}"#)),
        2.0
    );
    assert_eq!(effective_bind(Some(br#"{"bind":5}"#), None), "5");
    let flags = parse_json(br#"{"port":1234,"unsafeAllowNonLoopback":true}"#).unwrap();
    assert_eq!(start_args(Some(&flags)).unwrap(), ["--port", "1234"]);
    assert!(start_args(Some(&Json::Null)).is_err());
    let warnings = load_config_warnings("c.json", Some(br#"{"security":{"mode":"x"}}"#));
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("security.mode"));
    let warnings = load_config_warnings(
        "c.json",
        Some(br#"{"security":{"unsafeAllowNonLoopbackBind":true}}"#),
    );
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("dropped"), "{warnings:?}");
}

#[test]
fn atomic_write_round_trip() {
    let dir = std::env::temp_dir().join(format!("config-store-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("sub/config.json");
    let data = parse_json(br#"{"b":1,"a":"<x>"}"#).unwrap();
    write_json_atomic(&file.to_string_lossy(), &data).unwrap();
    let body = std::fs::read_to_string(&file).unwrap();
    assert_eq!(body, "{\n  \"a\": \"\\u003cx\\u003e\",\n  \"b\": 1\n}\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn caveman_legacy_levels_resolve_v510_flat_and_nested() {
    // Caveman v5.1.0: legacy wenyan resolves to
    // megacave; cavemanLanguage is dropped.
    let (flat, _) = load_from_bytes(Some(
        br#"{"cavemanEnabled":true,"cavemanLevel":"wenyan-ultra","cavemanLanguage":"id","ponytailLevel":"wenyan"}"#,
    ));
    assert_eq!(flat.plugins.caveman.level, "megacave");
    assert_eq!(flat.plugins.ponytail.level, "full");
    let (nested, _) = load_from_bytes(Some(
        br#"{"plugins":{"caveman":{"enabled":true,"level":"wenyan-lite"}}}"#,
    ));
    assert_eq!(nested.plugins.caveman.level, "megacave");
}

#[test]
fn warp_defaults_off_fresh_and_imported() {
    // Fresh: off, proactive off (until-429), Zen+Kilo
    // 60 hops (hard max 60), 3 bench spares.
    let (config, invalid) = load_from_bytes(None);
    assert!(!invalid);
    assert!(!config.warp.enabled);
    assert!(!config.warp.proactive());
    assert_eq!(config.warp.lanes, ["zen", "kilo"]);
    assert_eq!(config.warp.max_hops, 60);
    assert_eq!(config.warp.spare_count, 3);
    assert_eq!(config.warp.pool_size, 8);
    assert_eq!(config.warp.sample_attempts, 8);
    assert_eq!(config.warp.kilo_replay, None);
    assert_eq!(config.warp.kilo_replay_model, "");
    assert_eq!(config.warp.burnt_minutes, 60);
    // Imported without warp: same defaults.
    let (config, _) = load_from_bytes(Some(br#"{"port":20128}"#));
    assert!(!config.warp.enabled);
    // Explicit opt-in + lane filter + hop clamp.
    let (config, _) = load_from_bytes(Some(
        br#"{"warp":{"enabled":true,"proactive":false,"lanes":["Kilo","custom-1","bad lane!","kilo"],"maxHops":99}}"#,
    ));
    assert!(config.warp.enabled);
    assert!(!config.warp.proactive());
    assert_eq!(config.warp.lanes, ["kilo", "custom-1"]);
    // kr alias heals to the kiro lane; removed-lane
    // spellings (ag/agy/antigravity/antigravity-cli) prune
    // from stored Warp lanes, never resurrect.
    let (alias, _) = load_from_bytes(Some(
        br#"{"warp":{"enabled":true,"lanes":["kr","AG","kiro","antigravity","agy","antigravity-cli"]}}"#,
    ));
    assert_eq!(alias.warp.lanes, ["kiro"]);
    assert!(alias.warp.lane_enabled("kiro"));
    assert!(!alias.warp.lane_enabled("antigravity-cli"));
    assert!(!alias.warp.lane_enabled("agy"));
    // Stored combo members on the removed lane drop on
    // load; surviving members keep order.
    let (combo_cfg, _) = load_from_bytes(Some(
        br#"{"combos":[{"name":"mix","models":["agy/gemini-x","ag/gemini-x","antigravity/gemini-x","antigravity-cli/gemini-x","kr/claude-x"]}]}"#,
    ));
    assert_eq!(combo_cfg.combos.len(), 1);
    assert_eq!(combo_cfg.combos[0].models, ["kr/claude-x"]);
    assert_eq!(config.warp.max_hops, 60);
    // Junk heals to off/defaults, never enables.
    let (config, _) = load_from_bytes(Some(
        br#"{"warp":{"enabled":"yes","lanes":[],"maxHops":0}}"#,
    ));
    assert!(!config.warp.enabled);
    assert_eq!(config.warp.lanes, ["zen", "kilo"]);
    assert_eq!(config.warp.max_hops, 1);
    // Stored old automatic defaults heal to 60: 15
    // fast pooled hops exhausted in ~3s on device,
    // forcing ~8 client retries to wait out rotation.
    for old in [3, 15] {
        let raw = format!(r#"{{"warp":{{"enabled":true,"maxHops":{old}}}}}"#);
        let (config, _) = load_from_bytes(Some(raw.as_bytes()));
        assert_eq!(config.warp.max_hops, 60, "old default {old}");
    }
    let (config, _) = load_from_bytes(Some(br#"{"warp":true}"#));
    assert!(!config.warp.enabled);
    assert!(config.warp.doctor_line().contains("warp:     off"));
    // W2 options: defaults + fail-safe clamps/heals.
    assert!(config.warp.reactive());
    assert_eq!(config.warp.proactive_turns, 20);
    assert_eq!(config.warp.transport, "auto");
    let (config, _) = load_from_bytes(Some(
        br#"{"warp":{"enabled":true,"reactive":false,"proactiveTurns":0,"spareCount":99,"poolSize":0,"burntMinutes":99999,"transport":"bogus","endpoint":"not-an-ip","maxConcurrent":99999}}"#,
    ));
    // Exact device state: warp enabled + stored
    // reactive:false surfaced zen 429 with no hop
    // (budget inactive). Enabling Warp heals reactive
    // on; proactive stays as stored (off here).
    assert!(config.warp.enabled);
    assert!(config.warp.reactive(), "enabled warp heals reactive on");
    assert!(!config.warp.proactive());
    assert_eq!(config.warp.proactive_turns, 1);
    assert_eq!(config.warp.spare_count, 5);
    assert_eq!(config.warp.pool_size, 1);
    assert_eq!(config.warp.burnt_minutes, 1_440);
    assert_eq!(config.warp.transport, "auto");
    assert_eq!(config.warp.endpoint, "");
    assert_eq!(config.warp.max_concurrent, 1024);
    // Broken manual endpoint override migrates to
    // automatic anycast; other overrides keep.
    for broken in ["162.159.198.2", "162.159.198.2:443"] {
        let raw = format!(r#"{{"warp":{{"enabled":true,"endpoint":"{broken}"}}}}"#);
        let (config, _) = load_from_bytes(Some(raw.as_bytes()));
        assert_eq!(config.warp.endpoint, "", "{broken}");
    }
    let (config, _) = load_from_bytes(Some(
        br#"{"warp":{"enabled":true,"endpoint":"162.159.197.1"}}"#,
    ));
    assert_eq!(config.warp.endpoint, "162.159.197.1");
    assert!(!config.warp.lane_enabled("custom-1"));
    // Picker keys heal away: old stored region/countries dropped, never serialized back.
    let (config, _) = load_from_bytes(Some(
        br#"{"warp":{"enabled":true,"region":"apac","regionStrict":true,"countries":["ID"],"country":"SG"}}"#,
    ));
    let text = serde_json::to_string(&config.warp).unwrap();
    assert!(
        !text.contains("region") && !text.contains("countries"),
        "{text}"
    );
    assert!(config.warp.lane_enabled("zen"));
}

#[cfg(unix)]
#[test]
fn atomic_write_never_follows_planted_temp_symlink() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("config-atomic-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let victim = dir.join("victim.txt");
    std::fs::write(&victim, "untouched").unwrap();
    // Predictable temp names from the old scheme.
    for name in [
        "config.json.tmp",
        &format!("config.json.{}.tmp", std::process::id()),
    ] {
        std::os::unix::fs::symlink(&victim, dir.join(name)).unwrap();
    }
    let file = dir.join("config.json");
    write_atomic_0600(&file, b"{}\n").unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}\n");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn warp_kilo_replay_config_knob() {
    let (config, _) = load_from_bytes(Some(
        br#"{"warp":{"enabled":true,"kiloReplay":true,"kiloReplayModel":"prime-intellect/intellect-4:free"}}"#,
    ));
    assert_eq!(config.warp.kilo_replay, Some(true));
    assert_eq!(
        config.warp.kilo_replay_model,
        "prime-intellect/intellect-4:free"
    );
    let (config, _) = load_from_bytes(Some(
        br#"{"warp":{"kiloReplay":"yes","kiloReplayModel":"bad model"}}"#,
    ));
    assert_eq!(config.warp.kilo_replay, None);
    assert_eq!(config.warp.kilo_replay_model, "");
    // Explicit false is preserved (never replay), absent is None.
    let (config, _) = load_from_bytes(Some(
        br#"{"warp":{"kiloReplay":false,"kiloReplayModel":"m"}}"#,
    ));
    assert_eq!(config.warp.kilo_replay, Some(false));
    let (config, _) = load_from_bytes(Some(br#"{"warp":{}}"#));
    assert_eq!(config.warp.kilo_replay, None);
}
