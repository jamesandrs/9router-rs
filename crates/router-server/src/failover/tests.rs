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
