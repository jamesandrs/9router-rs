use super::*;

fn ms(year: i64, month: i64, day: i64, hour: i64) -> i64 {
    crate::activity::days_from_civil(
        year,
        u32::try_from(month).unwrap(),
        u32::try_from(day).unwrap(),
    ) * DAY_MS
        + hour * 3_600_000
}

#[test]
fn period_windows_utc() {
    // 2026-12-24T12:00:00Z is a Thursday.
    let now = ms(2026, 12, 24, 12);
    assert_eq!(
        period_window("daily", now),
        (ms(2026, 12, 24, 0), Some(ms(2026, 12, 25, 0)))
    );
    // Weekly = ISO Monday 2026-12-21.
    assert_eq!(
        period_window("weekly", now),
        (ms(2026, 12, 21, 0), Some(ms(2026, 12, 28, 0)))
    );
    assert_eq!(
        period_window("monthly", now),
        (ms(2026, 12, 1, 0), Some(ms(2027, 1, 1, 0)))
    );
    assert_eq!(period_window("total", now), (0, None));
    // Empty period = monthly (modal default); leap Feb.
    assert_eq!(
        period_window("", ms(2028, 2, 29, 23)),
        (ms(2028, 2, 1, 0), Some(ms(2028, 3, 1, 0)))
    );
}

#[test]
fn rate_limiter_rpm_concurrency_atomic() {
    let mut limiter = RateLimiter::new();
    let t0 = ms(2026, 12, 24, 12) + 30_000;
    assert!(limiter.check_rpm("k", 2, t0).is_ok());
    assert!(limiter.check_rpm("k", 2, t0 + 1000).is_ok());
    // Third in the same UTC minute: Retry-After to the
    // next minute; a denied request consumes no slot.
    assert_eq!(limiter.check_rpm("k", 2, t0 + 2000), Err(28));
    assert_eq!(limiter.check_rpm("k", 2, t0 + 3000), Err(27));
    // Next minute resets; other keys unaffected; 0 = off.
    assert!(limiter.check_rpm("k", 2, t0 + 30_000).is_ok());
    assert!(limiter.check_rpm("other", 1, t0).is_ok());
    assert!(limiter.check_rpm("k", 0, t0).is_ok());
    // Concurrency cap + release.
    assert!(limiter.try_acquire_concurrency("k", 1));
    assert!(!limiter.try_acquire_concurrency("k", 1));
    limiter.release_concurrency("k");
    assert!(limiter.try_acquire_concurrency("k", 1));
    limiter.release_concurrency("k");
    assert_eq!(limiter.in_flight("k"), 0);
    // Parallel: 16 threads race for 4 RPM slots + 3
    // concurrency slots; exactly the caps win.
    let shared = Arc::new(Mutex::new(RateLimiter::new()));
    let wins = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let conc_wins = Arc::new(std::sync::atomic::AtomicI64::new(0));
    std::thread::scope(|scope| {
        for _ in 0..16 {
            let shared = shared.clone();
            let wins = wins.clone();
            let conc_wins = conc_wins.clone();
            scope.spawn(move || {
                let mut limiter = shared.lock().unwrap();
                if limiter.check_rpm("race", 4, t0).is_ok() {
                    wins.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                if limiter.try_acquire_concurrency("race", 3) {
                    conc_wins.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
    });
    assert_eq!(wins.load(std::sync::atomic::Ordering::SeqCst), 4);
    assert_eq!(conc_wins.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[test]
fn gate_denials_and_permit() {
    let dir = std::env::temp_dir().join(format!("gov-gate-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let limiter = Arc::new(Mutex::new(RateLimiter::new()));
    let activity = Mutex::new(crate::activity::Store::open_with_tz(
        &dir,
        crate::activity::Tz::fixed(0),
    ));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
    let identity = |gov: KeyPolicy| crate::keys::AuthIdentity {
        id: "key-1".to_string(),
        name: "Gov".to_string(),
        display: "sk-a\u{2022}\u{2022}\u{2022}".to_string(),
        governance: gov,
    };
    let run =
        |gov: KeyPolicy, model: &str| gate(&limiter, &activity, Some(&identity(gov)), model, now);
    // Ungoverned + no-key pass untouched.
    assert!(gate(&limiter, &activity, None, "big-pickle", now).is_ok());
    assert!(run(KeyPolicy::default(), "x").is_ok());
    // Allowlist denial: 403 named, combo spelling passes.
    let gov = KeyPolicy {
        allowed_models: vec!["combo/fast".to_string()],
        ..KeyPolicy::default()
    };
    let denial = run(gov.clone(), "big-pickle").err().expect("denied");
    assert_eq!((denial.status, denial.code), (403, "model_not_allowed"));
    assert!(run(gov, "fast").is_ok());
    // Seed activity: 150 tokens, $0.25 for key-1.
    {
        let mut store = activity.lock().unwrap();
        store.record(
            crate::activity::Input {
                kind: "chat".to_string(),
                model: "big-pickle".to_string(),
                requested_model: "big-pickle".to_string(),
                upstream: "zen".to_string(),
                input_tokens: 100,
                output_tokens: 50,
                cost: 0.25,
                status: "ok".to_string(),
                api_key_id: "key-1".to_string(),
                ..crate::activity::Input::default()
            },
            now,
        );
    }
    // Token quota exhausted: 429 quota_exceeded, no retry.
    let gov = KeyPolicy {
        token_quota: 150,
        hard_cutoff: true,
        ..KeyPolicy::default()
    };
    let denial = run(gov, "big-pickle").err().expect("quota denied");
    assert_eq!((denial.status, denial.code), (429, "quota_exceeded"));
    assert_eq!(denial.retry_after_secs, None);
    // Budget exhausted: 429 budget_exceeded + window retry.
    let gov = KeyPolicy {
        limit_micros: 250_000,
        budget_period: "daily".to_string(),
        hard_cutoff: true,
        ..KeyPolicy::default()
    };
    let denial = run(gov.clone(), "big-pickle").err().expect("budget denied");
    assert_eq!((denial.status, denial.code), (429, "budget_exceeded"));
    assert!(denial.retry_after_secs.is_some_and(|s| s > 0));
    // hardCutoff off: warn + allow.
    let gov = KeyPolicy {
        hard_cutoff: false,
        ..gov
    };
    assert!(run(gov, "big-pickle").is_ok());
    // RPM 2: third in the minute denied with Retry-After.
    let gov = KeyPolicy {
        rate_limit_rpm: 2,
        hard_cutoff: true,
        ..KeyPolicy::default()
    };
    assert!(run(gov.clone(), "big-pickle").is_ok());
    assert!(run(gov.clone(), "big-pickle").is_ok());
    let denial = run(gov, "big-pickle").err().expect("rpm denied");
    assert_eq!((denial.status, denial.code), (429, "rate_limit_exceeded"));
    assert!(
        denial
            .retry_after_secs
            .is_some_and(|s| (1..=60).contains(&s))
    );
    // Concurrency 1: held permit blocks, drop releases.
    let gov = KeyPolicy {
        rate_limit_concurrency: 1,
        hard_cutoff: true,
        ..KeyPolicy::default()
    };
    let permit = run(gov.clone(), "big-pickle").expect("first slot");
    let denial = run(gov.clone(), "big-pickle")
        .err()
        .expect("concurrency denied");
    assert_eq!(denial.code, "concurrency_exceeded");
    drop(permit);
    assert!(run(gov, "big-pickle").is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tpm_bucket_rph_rpd_windows() {
    let mut limiter = RateLimiter::new();
    let t0 = ms(2026, 12, 24, 12);
    // TPM bucket: full at first charge, refill tpm/min.
    assert!(limiter.check_tpm("k", 600, 500, t0).is_ok());
    // 100 left; 200 refused, retry = deficit100/600*60+1 = 11.
    assert_eq!(limiter.check_tpm("k", 600, 200, t0), Err(11));
    // 30s later refilled 300 -> 400 available.
    assert!(limiter.check_tpm("k", 600, 400, t0 + 30_000).is_ok());
    // Settle under-estimate only: actual>reserved drains,
    // surplus never refunds.
    limiter.settle_tpm("k", 600, 400, 100);
    assert_eq!(limiter.check_tpm("k", 600, 1, t0 + 30_000), Err(1));
    limiter.settle_tpm("k", 600, 0, 600);
    assert!(limiter.check_tpm("k", 600, 600, t0 + 90_000).is_ok());
    // Refund capped at limit.
    limiter.refund_tpm("k", 600, 10_000);
    assert!(limiter.check_tpm("k", 600, 600, t0 + 90_000).is_ok());
    assert_eq!(limiter.check_tpm("k", 600, 1, t0 + 90_000), Err(1));
    // RPH sliding: 2/hour, third refused with retry to
    // oldest stamp + 1h; stamps not consumed on refusal.
    let mut limiter = RateLimiter::new();
    for at in [t0, t0 + 60_000] {
        assert!(limiter.check_windows("k", 2, 0, at).is_ok());
        limiter.record_stamp("k", at);
    }
    let (axis, limit, retry) = limiter.check_windows("k", 2, 0, t0 + 120_000).unwrap_err();
    assert_eq!((axis, limit), ("rph", 2));
    assert_eq!(retry, 3600 - 120 + 1);
    // RPD axis named when hour has room.
    let (axis, _, retry) = limiter
        .check_windows("k", 100, 2, t0 + 120_000)
        .unwrap_err();
    assert_eq!(axis, "rpd");
    assert_eq!(retry, 86_400 - 120 + 1);
    // After oldest slides out of the hour, room again.
    assert!(limiter.check_windows("k", 2, 0, t0 + 3_600_001).is_ok());
    // Estimate: Go estimator shape.
    let parsed = router_translator::value::Value::parse(
        r#"{"model":"m","messages":[{"role":"user","content":"hello world"}]}"#,
    )
    .unwrap();
    // chars: role(4)+user(5)+content(7)+hello world(11)=27 -> 7
    assert_eq!(estimate_prompt_tokens(&parsed), 7);
    let bare = router_translator::value::Value::parse(r#"{"model":"m"}"#).unwrap();
    assert!(estimate_prompt_tokens(&bare) >= 1);
}

#[test]
fn gate_tpm_refund_and_rph_denial() {
    let dir = std::env::temp_dir().join(format!("gov-v1-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let limiter = Arc::new(Mutex::new(RateLimiter::new()));
    let activity = Mutex::new(crate::activity::Store::open_with_tz(
        &dir,
        crate::activity::Tz::fixed(0),
    ));
    let now = ms(2026, 12, 24, 12) + 30_000;
    let identity = |gov: KeyPolicy| crate::keys::AuthIdentity {
        id: "key-1".to_string(),
        name: "Gov".to_string(),
        display: "sk-a".to_string(),
        governance: gov,
    };
    let run =
        |gov: KeyPolicy, model: &str| gate(&limiter, &activity, Some(&identity(gov)), model, now);
    // TPM charged, then RPM refuses: charge refunded in
    // full, so a later estimate still fits the bucket.
    let gov = KeyPolicy {
        rate_limit_tpm: 200,
        rate_limit_rpm: 1,
        hard_cutoff: true,
        ..KeyPolicy::default()
    };
    let mut id = identity(gov);
    id.id = "key-tpm".to_string();
    assert!(gate_with_estimate(&limiter, &activity, Some(&id), "big-pickle", now, 100).is_ok());
    let denial = gate_with_estimate(&limiter, &activity, Some(&id), "big-pickle", now, 100)
        .err()
        .expect("rpm denied after tpm charge");
    assert_eq!(denial.code, "rate_limit_exceeded");
    // Bucket was refunded: direct charge of 100 fits.
    assert!(
        limiter
            .lock()
            .unwrap()
            .check_tpm("key-tpm", 200, 100, now)
            .is_ok()
    );
    // RPH denial names requests/hour.
    let gov = KeyPolicy {
        rate_limit_rph: 1,
        hard_cutoff: true,
        ..KeyPolicy::default()
    };
    assert!(run(gov.clone(), "big-pickle").is_ok());
    let denial = run(gov, "big-pickle").err().expect("rph denied");
    assert!(
        denial.message.contains("requests/hour"),
        "{}",
        denial.message
    );
    assert!(denial.retry_after_secs.is_some_and(|s| s > 3000));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn context_limit_trim_refuse_clamp() {
    use router_translator::value::Value;
    let long = |turns: usize, width: usize, extra: &str| {
        let msgs: Vec<String> = (0..turns)
            .map(|i| {
                let role = if i % 2 == 1 { "assistant" } else { "user" };
                format!(r#"{{"role":"{role}","content":"{}"}}"#, "x".repeat(width))
            })
            .collect();
        Value::parse(&format!(
            r#"{{"model":"m","messages":[{}]{extra}}}"#,
            msgs.join(",")
        ))
        .unwrap()
    };
    // Ungoverned (0) and already-fitting: unchanged.
    let body = long(30, 8000, "");
    assert!(
        context::apply_context_limit(&body, 0, 200_000, 4096)
            .unwrap()
            .is_none()
    );
    let small = long(4, 100, r#","max_tokens":1024"#);
    assert!(
        context::apply_context_limit(&small, 20_000, 200_000, 4096)
            .unwrap()
            .is_none()
    );
    // Trim: 30 wide turns fit the 20k ceiling after the
    // middle drops; system + trailing turn survive.
    let mut with_system = long(30, 8000, "");
    if let Value::Object(members) = &mut with_system {
        for (name, value) in members.iter_mut() {
            if name == "messages"
                && let Value::Array(items) = value
            {
                items.insert(
                    0,
                    Value::parse(r#"{"role":"system","content":"keep-me"}"#).unwrap(),
                );
            }
        }
    }
    let out = context::apply_context_limit(&with_system, 20_000, 200_000, 4096)
        .unwrap()
        .expect("trimmed");
    assert!(estimate_prompt_tokens_map(&out) <= 20_000);
    let text = out.to_json_string();
    assert!(text.contains("keep-me"), "system preserved");
    assert!(text.len() < with_system.to_json_string().len());
    // Refuse: one turn wider than the ceiling cannot trim.
    let huge = long(1, 400_000, "");
    let denial = context::apply_context_limit(&huge, 20_000, 200_000, 4096).expect_err("refused");
    assert_eq!(denial.status, 400);
    assert_eq!(denial.code, "context_limit_exceeded");
    assert!(
        denial
            .message
            .contains("above this API key's 20000-token context limit"),
        "{}",
        denial.message
    );
    // Output clamp: declared budget over the room left is
    // clamped, request still served (Go clamp case).
    let clamp = long(4, 4000, r#","max_tokens":128000"#);
    let out = context::apply_context_limit(&clamp, 1024, 200_000, 128_000)
        .unwrap()
        .expect("clamped");
    let max_tokens = out.get("max_tokens").and_then(Value::as_f64).unwrap();
    assert!(max_tokens < 128_000.0, "{max_tokens}");
    assert!(estimate_prompt_tokens_map(&out) <= 1024);
    // Orphaned tool result dropped with its trimmed call.
    let orphan = Value::parse(
        r#"{"model":"m","messages":[
            {"role":"user","content":"hi"},
            {"role":"assistant","tool_calls":[{"id":"c1","type":"function"}]},
            {"role":"tool","tool_call_id":"c1","content":"result"},
            {"role":"user","content":"next"}]}"#,
    )
    .unwrap();
    let repaired = context::apply_context_limit(&orphan, 10, 0, 0);
    // Either trimmed-fit (orphan gone) or refused; never
    // forwarded with the orphan intact over the ceiling.
    if let Ok(Some(out)) = repaired {
        assert!(!out.to_json_string().contains("c1"));
    }
}

#[test]
fn queue_timeout_effective_default() {
    // Go limitsFor: explicit wins; key concurrency cap
    // alone defaults 60s; RPM alone never queues.
    let gov = |conc: i64, queue: i64, rpm: i64| KeyPolicy {
        rate_limit_concurrency: conc,
        queue_timeout_ms: queue,
        rate_limit_rpm: rpm,
        ..KeyPolicy::default()
    };
    assert_eq!(gov(1, 1500, 0).effective_queue_timeout_ms(), 1500);
    assert_eq!(gov(1, 0, 0).effective_queue_timeout_ms(), 60_000);
    assert_eq!(gov(0, 0, 5).effective_queue_timeout_ms(), 0);
    assert_eq!(gov(0, 250, 5).effective_queue_timeout_ms(), 250);
    assert_eq!(gov(0, 0, 0).effective_queue_timeout_ms(), 0);
}

#[tokio::test]
async fn queue_waits_then_admits_and_times_out() {
    let limiter = Arc::new(Mutex::new(RateLimiter::new()));
    let identity = |queue: i64| crate::keys::AuthIdentity {
        id: "key-q".to_string(),
        name: "Q".to_string(),
        display: "sk-q".to_string(),
        governance: KeyPolicy {
            rate_limit_concurrency: 1,
            queue_timeout_ms: queue,
            rate_limit_tpm: 100,
            ..KeyPolicy::default()
        },
    };
    let now = queue::now_ms_for_test();
    // Hold the only slot (TPM charge 10).
    let held = gate_rate_queued(&limiter, Some(&identity(2000)), now, 10)
        .await
        .expect("first admitted");
    // Waiter parks, admitted after release.
    let waiter_limiter = limiter.clone();
    let waiter = tokio::spawn(async move {
        gate_rate_queued(&waiter_limiter, Some(&identity(2000)), now, 10).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(!waiter.is_finished(), "waiter must park, not refuse");
    drop(held);
    let admitted = waiter.await.expect("waiter task").expect("waiter admitted");
    // Timeout: 150ms queue, slot held -> 429 retry 1
    // (Go queueRetryAfter: 0s + 1), TPM charge refunded.
    let started = std::time::Instant::now();
    let denial = gate_rate_queued(&limiter, Some(&identity(150)), now, 10)
        .await
        .err()
        .expect("timed out");
    assert!(started.elapsed() >= std::time::Duration::from_millis(140));
    assert_eq!((denial.status, denial.code), (429, "concurrency_exceeded"));
    assert_eq!(denial.retry_after_secs, Some(1));
    drop(admitted);
    // Refund proof: bucket holds 100-10-10=80 after the
    // refund (70 without); a 75-token charge fits only
    // if the timed-out 10 was refunded.
    let big = gate_rate_queued(&limiter, Some(&identity(150)), now, 75)
        .await
        .expect("refund restored bucket");
    drop(big);
}

#[test]
fn temp_raise_effective_ceiling_go_matrix() {
    // Go budget.ApplyTempRaise matrix @82f140b: now
    // 2026-12-19T12:00:00Z, future/past +-1h.
    let now = crate::keys::rfc3339_ms("2026-12-19T12:00:00Z").expect("now");
    let gov = |base: i64, raise: i64, expiry: &str| KeyPolicy {
        limit_micros: base,
        temp_budget_increase_micros: raise,
        temp_budget_expiry: expiry.to_string(),
        ..KeyPolicy::default()
    };
    let future = "2026-12-19T13:00:00Z";
    assert_eq!(
        gov(1_000_000, 4_000_000, future).effective_limit_micros(now),
        5_000_000
    );
    // Zone-offset spelling of same instant behaves like Z.
    assert_eq!(
        gov(1_000_000, 4_000_000, "2026-12-19T21:00:00+08:00").effective_limit_micros(now),
        5_000_000
    );
    // At expiry instant raise has ended; after, base reverts.
    assert_eq!(
        gov(1_000_000, 4_000_000, "2026-12-19T12:00:00Z").effective_limit_micros(now),
        1_000_000
    );
    assert_eq!(
        gov(1_000_000, 4_000_000, "2026-12-19T11:00:00Z").effective_limit_micros(now),
        1_000_000
    );
    assert_eq!(
        gov(1_000_000, 4_000_000, "").effective_limit_micros(now),
        1_000_000
    );
    assert_eq!(
        gov(1_000_000, 0, future).effective_limit_micros(now),
        1_000_000
    );
    assert_eq!(
        gov(1_000_000, -5, future).effective_limit_micros(now),
        1_000_000
    );
    assert_eq!(
        gov(1_000_000, 4_000_000, "30d").effective_limit_micros(now),
        1_000_000
    );
    // No base budget: raise alone arms the ceiling.
    assert_eq!(
        gov(0, 2_000_000, future).effective_limit_micros(now),
        2_000_000
    );
    // Saturating, never wraps negative.
    assert_eq!(
        gov(i64::MAX - 1, 4_000_000, future).effective_limit_micros(now),
        i64::MAX
    );
}
