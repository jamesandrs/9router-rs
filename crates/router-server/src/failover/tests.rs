use std::collections::BTreeSet;

use router_core::config_store::Combo;

use super::cooldown::REFUSED_COOLDOWN_MS;
use router_providers::zen_catalog::ModelDef;

use super::*;

fn model(id: &str, source: &str, context: i64) -> ModelDef {
    ModelDef {
        id: id.to_string(),
        source: source.to_string(),
        context_window: context,
        ..ModelDef::default()
    }
}

#[test]
fn combo_find_and_queue() {
    let combos = vec![Combo {
        name: "Fast".to_string(),
        models: vec!["b".to_string(), "a/x".to_string(), "x".to_string()],
    }];
    assert!(find_combo(&combos, "combo/fast", |_| true).is_some());
    assert!(find_combo(&combos, "fast", |_| true).is_none());
    assert!(find_combo(&combos, "fast", |_| false).is_some());
    let catalog = vec![model("a/x", "zen", 100), model("b", "kilo", 100)];
    let queue = combo_queue(&combos[0], &catalog, &combos).expect("queue");
    assert_eq!(
        queue.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["b", "a/x"]
    );
}

#[test]
fn combo_prefixed_members_execute() {
    // F1 acceptance: oc/kc members resolve lane-scoped.
    let catalog = vec![
        model("big-pickle", "zen", 100),
        model("iceman-free", "zen", 100),
        model("kilo-auto/free", "kilo", 100),
        model("x", "zen", 100),
        model("x", "kilo", 100),
    ];
    let combo = |models: &[&str]| Combo {
        name: "fast".to_string(),
        models: models
            .iter()
            .map(std::string::ToString::to_string)
            .collect(),
    };
    let keys = |q: &[ModelDef]| q.iter().map(model_key).collect::<Vec<_>>();
    let q = combo_queue(
        &combo(&["oc/big-pickle", "kc/kilo-auto/free"]),
        &catalog,
        &[],
    )
    .expect("queue");
    assert_eq!(keys(&q), ["opencode/big-pickle", "kilocode/kilo-auto/free"]);
    // Bare regression + dedupe across spellings.
    let q = combo_queue(
        &combo(&[
            "big-pickle",
            "oc/big-pickle",
            "kilo-auto/free",
            "kc/kilo-auto/free",
        ]),
        &catalog,
        &[],
    )
    .expect("queue");
    assert_eq!(keys(&q), ["opencode/big-pickle", "kilocode/kilo-auto/free"]);
    // Mismatched prefixes dropped, no misroute.
    let q =
        combo_queue(&combo(&["kc/big-pickle", "oc/iceman-free"]), &catalog, &[]).expect("queue");
    assert_eq!(keys(&q), ["opencode/iceman-free"]);
    assert!(combo_queue(&combo(&["kc/big-pickle"]), &catalog, &[]).is_err());
    assert!(resolve_entry(&catalog, "OC/big-pickle").is_none());
    assert!(resolve_entry(&catalog, "oc/").is_none());
    // Same bare id both lanes: two entries, failover crosses.
    let q = combo_queue(&combo(&["oc/x", "kc/x"]), &catalog, &[]).expect("queue");
    assert_eq!(keys(&q), ["opencode/x", "kilocode/x"]);
    let tried = BTreeSet::from(["opencode/x".to_string()]);
    let next = select_failover(
        &q[0],
        &catalog,
        &tried,
        &router_core::config_store::normalize_security(None),
        true,
        &q,
        &BTreeSet::new(),
    )
    .expect("next");
    assert_eq!(model_key(&next), "kilocode/x");
    // Nested combo flatten + cycle guard.
    let inner = Combo {
        name: "inner".to_string(),
        models: vec!["oc/big-pickle".to_string(), "combo/fast".to_string()],
    };
    let outer = combo(&["combo/inner", "kc/kilo-auto/free"]);
    let combos = vec![inner, outer.clone()];
    let q = combo_queue(&outer, &catalog, &combos).expect("queue");
    assert_eq!(keys(&q), ["opencode/big-pickle", "kilocode/kilo-auto/free"]);
}

#[test]
fn combo_strategy_ordering() {
    let catalog = vec![
        model("big-pickle", "zen", 100),
        model("kilo-auto/free", "kilo", 100),
    ];
    let combo = Combo {
        name: "fast".to_string(),
        models: vec!["oc/big-pickle".to_string(), "kc/kilo-auto/free".to_string()],
    };
    let queue = combo_queue(&combo, &catalog, &[]).expect("queue");
    let ids = |q: &[ModelDef]| q.iter().map(model_key).collect::<Vec<_>>();
    assert_eq!(
        ids(&order_queue(queue.clone(), "fallback", 1, 1)),
        ["opencode/big-pickle", "kilocode/kilo-auto/free"]
    );
    assert_eq!(
        ids(&order_queue(queue.clone(), "round-robin", 1, 1)),
        ["kilocode/kilo-auto/free", "opencode/big-pickle"]
    );
    assert_eq!(
        ids(&order_queue(queue.clone(), "round-robin", 2, 1)),
        ["opencode/big-pickle", "kilocode/kilo-auto/free"]
    );
    // Sticky limit 3: heads a,a,a,b.
    for (rotation, head) in [
        (0, "opencode/big-pickle"),
        (2, "opencode/big-pickle"),
        (3, "kilocode/kilo-auto/free"),
    ] {
        assert_eq!(
            ids(&order_queue(queue.clone(), "sticky", rotation, 3))[0],
            head
        );
    }
}

#[test]
fn retry_budget_and_backoff() {
    let decide = |allowed, status, x_should_retry, retry_after, retry_index| {
        retry_decision(RetryInput {
            allowed,
            status,
            x_should_retry,
            retry_after,
            retry_after_ms_header: "",
            retry_after_body: "",
            retry_index,
            waited_ms: 0,
            max_timeout_seconds: 15,
        })
    };
    assert_eq!(decide(true, 429, None, "", 0), Some((1000, 1000)));
    assert_eq!(decide(true, 500, None, "", 3), Some((8000, 8000)));
    assert_eq!(decide(true, 429, Some("false"), "", 0), None);
    assert_eq!(decide(true, 429, None, "30", 0), None);
    assert_eq!(decide(false, 429, None, "", 0), None);
    // Body-only wait (Adaption "retry after 60 seconds",
    // no header): 60s exceeds the 15s budget, so no
    // same-model redial inside the rate-limit window.
    let body_wait = retry_decision(RetryInput {
        allowed: true,
        status: 429,
        x_should_retry: None,
        retry_after: "",
        retry_after_ms_header: "",
        retry_after_body: "Inference rate limit reached for this user; retry after 60 seconds",
        retry_index: 0,
        waited_ms: 0,
        max_timeout_seconds: 15,
    });
    assert_eq!(body_wait, None);
}

#[test]
fn cooldown_clamps() {
    let mut cooldowns = Cooldowns::new();
    cooldowns.mark_rate_limited("m", 0, 1000);
    assert_eq!(cooldowns.remaining_ms("m", 1000), 60_000);
    cooldowns.mark_rate_limited("m", 10, 1000);
    assert_eq!(cooldowns.remaining_ms("m", 1000), 1_000);
    cooldowns.mark_refused("m", 1000);
    assert!(cooldowns.is_cooling_down("m", 1000));
    assert!(!cooldowns.is_cooling_down("m", 1000 + REFUSED_COOLDOWN_MS));
}

#[test]
fn transient_5xx_parks_model_for_preflight_skip() {
    // Harry device 2026-12-30: combo head
    // ag/gemini-helium-high 502ed on every request and
    // fell back to particle-ai each time — 5xx carried
    // no cooldown mark, so preflight never skipped it.
    let classified = transient_classify(502, "", "kiro failed (500)", false, false, "", "")
        .expect("5xx transient");
    assert_eq!(classified.mark, MarkAction::RateLimited(60_000));
    let mut cooldowns = Cooldowns::new();
    let wait = cooldowns.apply_mark("kiro/kr/claude-x", classified, 1_000);
    assert_eq!(wait, 60_000);
    assert!(cooldowns.is_cooling_down("kiro/kr/claude-x", 1_000));
    assert!(!cooldowns.is_cooling_down("kiro/kr/claude-x", 61_000));
    // Non-transient statuses still return to the caller
    // unparked; capability mismatch fails over unparked.
    assert!(transient_classify(400, "", "bad request", false, false, "", "").is_none());
    let capability =
        transient_classify(400, "", "model does not support tools", true, false, "", "")
            .expect("capability transient");
    assert_eq!(capability.mark, MarkAction::None);
}

#[test]
fn pick_failover_gap_tie_breaks_on_max_tokens() {
    // Equal context gap (exact float equality in the original):
    // larger max_tokens wins, order-independent.
    let origin = model("origin", "zen", 1000);
    let mut small = model("small", "kilo", 950);
    small.max_tokens = 10;
    let mut large = model("large", "kilo", 950);
    large.max_tokens = 20;
    for catalog in [
        vec![small.clone(), large.clone()],
        vec![large.clone(), small.clone()],
    ] {
        let picked = pick_failover(&origin, &catalog, &BTreeSet::new(), |_| true).expect("picked");
        assert_eq!(picked.id, "large");
    }
    // Strictly smaller gap beats the tie-break winner.
    let mut closer = model("closer", "kilo", 990);
    closer.max_tokens = 1;
    let picked =
        pick_failover(&origin, &[large, closer], &BTreeSet::new(), |_| true).expect("picked");
    assert_eq!(picked.id, "closer");
}

#[test]
fn custom_resolve_exact_only_and_combo_member() {
    // C2b: custom `{prefix}/{bare}` (source = prefix) exact
    // only; bare ids never suffix-match into a custom node,
    // while Zen/Kilo tolerant suffix keeps working.
    let mut custom = model("mine/model-a", "mine", 100);
    custom.paid = true;
    let mut nested = model("mine/vendor/model-b", "mine", 100);
    nested.paid = true;
    let catalog = vec![
        model("big-pickle", "zen", 100),
        model("kilo-auto/free", "kilo", 100),
        custom,
        nested,
    ];
    assert_eq!(
        resolve_entry(&catalog, "mine/model-a").map(|m| m.source.as_str()),
        Some("mine")
    );
    assert!(resolve_entry(&catalog, "mine/vendor/model-b").is_some());
    assert!(resolve_entry(&catalog, "model-a").is_none(), "bare custom");
    assert!(resolve_entry(&catalog, "vendor/model-b").is_none());
    assert!(resolve_entry(&catalog, "mine/nope").is_none());
    assert!(resolve_entry(&catalog, "other/model-a").is_none());
    assert!(resolve_entry(&catalog, "free").is_some(), "kilo suffix");
    // Node-id spelling routes: alias exact when prefix
    // differs from suffix, family-strip when equal.
    let mut aliased = model("mine/model-a", "mine", 100);
    aliased.aliases = vec!["openai-compatible-chat-abc123/model-a".to_string()];
    let with_alias = vec![aliased];
    assert_eq!(
        resolve_entry(&with_alias, "openai-compatible-chat-abc123/model-a").map(|m| m.id.as_str()),
        Some("mine/model-a")
    );
    let auto = vec![model(
        "adaptionlabs-ai/deepseek-v4.1-flash-1017",
        "adaptionlabs-ai",
        100,
    )];
    assert!(
        resolve_entry(
            &auto,
            "openai-compatible-chat-adaptionlabs-ai/deepseek-v4.1-flash-1017"
        )
        .is_some()
    );
    assert!(
        resolve_entry(
            &auto,
            "openai-compatible-chat-other/deepseek-v4.1-flash-1017"
        )
        .is_none()
    );
    assert_eq!(model_key(&catalog[2]), "mine/model-a");
    // Combo member custom resolves and dedupes by that key;
    // combo failover may advance onto it (paid included).
    let combo = Combo {
        name: "mix".to_string(),
        models: vec![
            "oc/big-pickle".to_string(),
            "mine/model-a".to_string(),
            "mine/model-a".to_string(),
        ],
    };
    let queue = combo_queue(&combo, &catalog, &[]).expect("queue");
    assert_eq!(
        queue.iter().map(model_key).collect::<Vec<_>>(),
        ["opencode/big-pickle", "mine/model-a"]
    );
    let security = router_core::config_store::normalize_security(None);
    let tried = BTreeSet::from(["opencode/big-pickle".to_string()]);
    let next = select_failover(
        &queue[0],
        &catalog,
        &tried,
        &security,
        true,
        &queue,
        &BTreeSet::new(),
    )
    .expect("custom combo member usable non-strict");
    assert_eq!(next.id, "mine/model-a");
    // Strict: prefix must be allowlisted, like a lane name.
    let strict = router_core::config_store::SecurityConfig {
        mode: "strict".to_string(),
        allowed_upstreams: vec!["zen".to_string()],
        allow_cross_provider_failover: true,
        dlp: String::new(),
    };
    assert!(!upstream_allowed(&strict, "mine"));
    assert!(
        select_failover(
            &queue[0],
            &catalog,
            &tried,
            &strict,
            true,
            &queue,
            &BTreeSet::new(),
        )
        .is_none()
    );
}

#[test]
fn u8_removed_ag_lane_never_resolves_and_strategies() {
    // Removed lane: stale catalog rows + every spelling
    // never resolve, even on exact id match.
    let catalog = vec![
        model("agy/gemini-x", "antigravity-cli", 200),
        model("gemini-x", "zen", 100),
    ];
    for entry in [
        "agy/gemini-x",
        "ag/gemini-x",
        "antigravity/gemini-x",
        "antigravity-cli/gemini-x",
    ] {
        assert!(resolve_entry(&catalog, entry).is_none(), "{entry}");
    }
    let legacy = vec![model("ag/gemini-x", "antigravity", 200)];
    assert!(resolve_entry(&legacy, "agy/gemini-x").is_none());
    let q = order_queue(catalog, "capacity", 0, 1);
    assert_eq!(q[0].source, "antigravity-cli");
    assert!(strategy_honoured("capacity") && strategy_honoured("random"));
}

#[test]
fn qoder_prefixes_resolve_lane_scoped() {
    let catalog = vec![
        model("qd/qfmodel", "qoder", 100),
        model("qdcn/qfmodel", "qoder-cn", 100),
        model("qdteam/qfmodel", "qoder-team", 100),
    ];
    for (entry, source) in [
        ("qd/qfmodel", "qoder"),
        ("qoder/qfmodel", "qoder"),
        ("qdcn/qfmodel", "qoder-cn"),
        ("qoder-cn/qfmodel", "qoder-cn"),
        ("qdteam/qfmodel", "qoder-team"),
        ("qoder-team/qfmodel", "qoder-team"),
    ] {
        let m = resolve_entry(&catalog, entry).expect(entry);
        assert_eq!(m.source, source, "{entry}");
    }
    // No cross-site misroute.
    let only_cn = vec![model("qdcn/qfmodel", "qoder-cn", 100)];
    assert!(resolve_entry(&only_cn, "qd/qfmodel").is_none());
}

#[test]
fn buddy_prefixes_resolve_lane_scoped() {
    let catalog = vec![
        model("wb/glm-5.2", "workbuddy", 100),
        // Stale removed-provider catalog rows: never resolve.
        model("cbcn/glm-5.2", "codebuddy-cn", 100),
        model("cd/glm-5.2", "codebuddy-cn", 100),
    ];
    for entry in ["wb/glm-5.2", "workbuddy/glm-5.2"] {
        let m = resolve_entry(&catalog, entry).expect(entry);
        assert_eq!(m.source, "workbuddy", "{entry}");
    }
    for entry in [
        "cbcn/glm-5.2",
        "codebuddy-cn/glm-5.2",
        "cbai/glm-5.2",
        "codebuddy-intl/glm-5.2",
        // `cd` was the CodeBuddy CN resolution alias;
        // it stays dead like the other spellings.
        "cd/glm-5.2",
    ] {
        assert!(resolve_entry(&catalog, entry).is_none(), "{entry}");
    }
}

#[test]
fn banned_and_quota400_and_connection_park() {
    assert!(banned_signal(
        "403 This service has been disabled in this account for violation of Terms of Service"
    ));
    assert!(banned_signal("TOS_VIOLATION account disabled"));
    assert!(!banned_signal("tos_violation something else"));
    assert!(!banned_signal("PERMISSION_DENIED project"));
    for body in [
        r#"{"error":{"status":"RESOURCE_EXHAUSTED"}}"#,
        "额度不足",
        "throttled: capacity",
    ] {
        assert!(
            connection_retryable(400, body.as_bytes(), Some("application/json")),
            "{body}"
        );
    }
    let map = std::sync::Mutex::new(std::collections::BTreeMap::new());
    mark_connection_cooling(&map, "a", 10_000);
    mark_connection_cooling(&map, "a", 5_000);
    assert!(connection_cooling(&map, "a", 9_999));
    assert!(!connection_cooling(&map, "a", 10_000));
    mark_connection_cooling(&map, "b", 99_000);
    assert_eq!(
        ready_first(&map, vec!["b".into(), "a".into(), "c".into()], 1_000),
        ["a", "c", "b"]
    );
    clear_connection_cooling(&map, "b");
    assert!(!connection_cooling(&map, "b", 1_000));
}
